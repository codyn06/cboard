//! HTTP + WebSocket sync client for `cboard-relay`.

use crate::{
    chunk::{export_chunked_updates, MAX_UPDATE_PAYLOAD_BYTES},
    doc::{
        apply_pending_archive, capture_project_into_doc, load_doc, project_doc_in_conn,
        MissingBlob, ProjectionOutcome,
    },
    RoomRecord, SyncError,
};
use cboard_core::seams::{Clock, SystemClock};
use cboard_storage::Db;
use futures_util::{SinkExt, StreamExt};
use loro::{ExportMode, LoroDoc, VersionVector};
use rusqlite::{params, Connection, OptionalExtension};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::{collections::HashSet, future::Future, pin::Pin, sync::Arc, time::Duration};
use tokio::sync::{mpsc, watch};
use tokio_tungstenite::{
    connect_async,
    tungstenite::{client::IntoClientRequest, http::HeaderValue, Message},
};

pub const TAG_VV: u8 = 0x01;
pub const TAG_UPDATE: u8 = 0x02;
/// Presence frames. Room loops deliberately ignore them (the `_ => {}` arms below): they carry no
/// CRDT state and must never trigger an import or a disconnect.
pub const TAG_EPHEMERAL: u8 = 0x03;
pub const TAG_ASSET_NOTIFY: u8 = 0x04;

/// Commands routed into a room loop so `run_room_loop` remains the sole owner of its `LoroDoc`.
#[derive(Debug, Clone)]
pub enum RoomCmd {
    NotifyLocal,
}

pub type BoardChangedFn =
    Arc<dyn Fn(String) -> Pin<Box<dyn Future<Output = ()> + Send>> + Send + Sync>;

/// Callback reporting the current room sync error (`Some(msg)` on error, `None` once healthy).
pub type RoomErrorFn = Arc<dyn Fn(Option<String>) + Send + Sync>;

fn report_error(on_error: &Option<RoomErrorFn>, err: Option<String>) {
    if let Some(cb) = on_error {
        cb(err);
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InviteUri {
    pub relay_url: String,
    pub room_id: String,
    pub share_token: String,
    /// The project's scene room (optional: invites from cboard 0.3.0 and earlier lack it, and
    /// join only the legacy room).
    pub scene_room: Option<SceneRoomInvite>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SceneRoomInvite {
    pub room_id: String,
    pub share_token: String,
}

/// Validates a relay base URL (`http://` or `https://`, non-empty host, no whitespace,
/// no query string or fragment) and returns it trimmed with trailing slashes removed.
pub fn validate_relay_url(raw: &str) -> Result<String, SyncError> {
    let trimmed = raw.trim().trim_end_matches('/');
    if trimmed.is_empty() {
        return Err(SyncError::InvalidInvite("relay_url is required".into()));
    }
    if trimmed.chars().any(char::is_whitespace) {
        return Err(SyncError::InvalidInvite(
            "relay_url must not contain whitespace".into(),
        ));
    }
    let parsed = reqwest::Url::parse(trimmed)
        .map_err(|_| SyncError::InvalidInvite("invalid relay_url".into()))?;
    if !matches!(parsed.scheme(), "http" | "https") {
        return Err(SyncError::InvalidInvite(
            "relay_url must use http:// or https://".into(),
        ));
    }
    if parsed.host_str().is_none_or(str::is_empty) {
        return Err(SyncError::InvalidInvite(
            "relay_url must include a host".into(),
        ));
    }
    if parsed.query().is_some() || parsed.fragment().is_some() {
        return Err(SyncError::InvalidInvite(
            "relay_url must not include a query string or fragment".into(),
        ));
    }
    Ok(trimmed.to_owned())
}

fn validate_room_id(room_id: &str) -> Result<(), SyncError> {
    if room_id.is_empty()
        || room_id == "."
        || room_id == ".."
        || !room_id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
    {
        return Err(SyncError::InvalidInvite(format!(
            "invalid room id: {room_id:?}"
        )));
    }
    Ok(())
}

impl InviteUri {
    pub fn format(&self) -> String {
        let mut qs = form_urlencoded::Serializer::new(String::new());
        qs.append_pair("relay", self.relay_url.trim_end_matches('/'));
        qs.append_pair("room", &self.room_id);
        qs.append_pair("token", &self.share_token);
        if let Some(s) = &self.scene_room {
            qs.append_pair("scene_room", &s.room_id);
            qs.append_pair("scene_token", &s.share_token);
        }
        format!("cboard://join?{}", qs.finish())
    }

    pub fn parse(raw: &str) -> Result<Self, SyncError> {
        let query = raw
            .trim()
            .strip_prefix("cboard://join?")
            .ok_or_else(|| SyncError::InvalidInvite("expected cboard://join?...".into()))?;
        let mut relay_url = None;
        let mut room_id = None;
        let mut share_token = None;
        let mut scene_room_id = None;
        let mut scene_token = None;
        for (k, v) in form_urlencoded::parse(query.as_bytes()) {
            match k.as_ref() {
                "relay" if !v.is_empty() => relay_url = Some(v.trim_end_matches('/').to_owned()),
                "room" if !v.is_empty() => room_id = Some(v.into_owned()),
                "token" if !v.is_empty() => share_token = Some(v.into_owned()),
                "scene_room" if !v.is_empty() => scene_room_id = Some(v.into_owned()),
                "scene_token" if !v.is_empty() => scene_token = Some(v.into_owned()),
                _ => {}
            }
        }
        let relay_url = relay_url
            .ok_or_else(|| SyncError::InvalidInvite("missing `relay` parameter".into()))?;
        let relay_url = validate_relay_url(&relay_url)?;
        let room_id =
            room_id.ok_or_else(|| SyncError::InvalidInvite("missing `room` parameter".into()))?;
        validate_room_id(&room_id)?;
        let scene_room = scene_room_id
            .zip(scene_token)
            .map(|(room_id, share_token)| {
                validate_room_id(&room_id)?;
                Ok::<_, SyncError>(SceneRoomInvite {
                    room_id,
                    share_token,
                })
            })
            .transpose()?;
        Ok(Self {
            relay_url,
            room_id,
            share_token: share_token
                .ok_or_else(|| SyncError::InvalidInvite("missing `token` parameter".into()))?,
            scene_room,
        })
    }
}

pub fn ws_room_url(relay_url: &str, room_id: &str) -> Result<String, SyncError> {
    let base = relay_url.trim_end_matches('/');
    let ws_base = if let Some(rest) = base.strip_prefix("https://") {
        format!("wss://{rest}")
    } else if let Some(rest) = base.strip_prefix("http://") {
        format!("ws://{rest}")
    } else if base.starts_with("wss://") || base.starts_with("ws://") {
        base.to_owned()
    } else {
        return Err(SyncError::InvalidInvite(format!(
            "unsupported relay URL scheme: {relay_url}"
        )));
    };
    Ok(format!("{ws_base}/ws/rooms/{room_id}"))
}

pub async fn create_room(
    http: &reqwest::Client,
    relay_url: &str,
    admin_key: Option<&str>,
) -> Result<(String, String), SyncError> {
    let url = format!("{}/rooms", relay_url.trim_end_matches('/'));
    let mut req = http.post(&url).timeout(Duration::from_secs(10));
    if let Some(key) = admin_key.filter(|k| !k.is_empty()) {
        req = req.header("Authorization", format!("Bearer {key}"));
    }
    let res = req
        .send()
        .await
        .map_err(|e| SyncError::Http(e.to_string()))?;
    if !res.status().is_success() {
        return Err(SyncError::Http(format!(
            "POST /rooms failed with HTTP {}",
            res.status()
        )));
    }
    let body: Value = res
        .json()
        .await
        .map_err(|e| SyncError::Http(e.to_string()))?;
    let room_id = body["room_id"]
        .as_str()
        .ok_or_else(|| SyncError::Protocol("missing room_id".into()))?
        .to_owned();
    validate_room_id(&room_id)?;
    let share_token = body["share_token"]
        .as_str()
        .ok_or_else(|| SyncError::Protocol("missing share_token".into()))?
        .to_owned();
    Ok((room_id, share_token))
}

pub async fn delete_room(
    http: &reqwest::Client,
    relay_url: &str,
    room_id: &str,
    share_token: &str,
) -> Result<(), SyncError> {
    validate_room_id(room_id)?;
    let url = format!("{}/rooms/{room_id}", relay_url.trim_end_matches('/'));
    let res = http
        .delete(&url)
        .header("Authorization", format!("Bearer {share_token}"))
        .timeout(Duration::from_secs(4))
        .send()
        .await
        .map_err(|e| SyncError::Http(e.to_string()))?;
    if res.status().is_success() || res.status() == reqwest::StatusCode::NOT_FOUND {
        Ok(())
    } else {
        Err(SyncError::Http(format!(
            "DELETE /rooms/{room_id} failed with HTTP {}",
            res.status()
        )))
    }
}

/// The largest file a project or a relay keeps.
const MAX_BLOB_BYTES: usize = 50 * 1024 * 1024;
/// A download that brings nothing for this long has failed.
const BLOB_STALL: Duration = Duration::from_secs(60);

/// How long one file may take: slow connections need minutes for the largest.
fn blob_timeout(bytes: usize) -> Duration {
    Duration::from_secs(10 + (bytes / (64 * 1024)) as u64)
}

/// Whether the room already has this file.
pub(crate) async fn has_blob(
    http: &reqwest::Client,
    relay_url: &str,
    room_id: &str,
    share_token: &str,
    sha256: &str,
) -> Result<bool, SyncError> {
    let url = format!(
        "{}/rooms/{room_id}/blobs/{sha256}",
        relay_url.trim_end_matches('/')
    );
    let status = http
        .head(&url)
        .timeout(Duration::from_secs(10))
        .header("Authorization", format!("Bearer {share_token}"))
        .send()
        .await
        .map_err(|e| SyncError::Http(e.to_string()))?
        .status();
    match status {
        reqwest::StatusCode::NOT_FOUND => Ok(false),
        s if s.is_success() => Ok(true),
        s => Err(SyncError::Http(format!(
            "HEAD blob {sha256} failed with HTTP {s}"
        ))),
    }
}

pub async fn upload_blob(
    http: &reqwest::Client,
    relay_url: &str,
    room_id: &str,
    share_token: &str,
    sha256: &str,
    mime: &str,
    data: Vec<u8>,
) -> Result<(), SyncError> {
    let url = format!(
        "{}/rooms/{room_id}/blobs/{sha256}",
        relay_url.trim_end_matches('/')
    );
    let res = http
        .put(&url)
        .timeout(blob_timeout(data.len()))
        .header("Authorization", format!("Bearer {share_token}"))
        .header("Content-Type", mime)
        .body(data)
        .send()
        .await
        .map_err(|e| SyncError::Http(e.to_string()))?;
    if res.status() == reqwest::StatusCode::PAYLOAD_TOO_LARGE {
        return Err(SyncError::PayloadTooLarge(format!(
            "the relay's storage limit refused file {sha256}"
        )));
    }
    if !res.status().is_success() {
        return Err(SyncError::Http(format!(
            "PUT blob {sha256} failed with HTTP {}",
            res.status()
        )));
    }
    Ok(())
}

pub async fn download_blob(
    http: &reqwest::Client,
    relay_url: &str,
    room_id: &str,
    share_token: &str,
    sha256: &str,
) -> Result<Vec<u8>, SyncError> {
    let url = format!(
        "{}/rooms/{room_id}/blobs/{sha256}",
        relay_url.trim_end_matches('/')
    );
    let stalled = |_| SyncError::Http(format!("GET blob {sha256} stalled"));
    let request = http
        .get(&url)
        .header("Authorization", format!("Bearer {share_token}"))
        .send();
    let mut res = tokio::time::timeout(BLOB_STALL, request)
        .await
        .map_err(stalled)?
        .map_err(|e| SyncError::Http(e.to_string()))?;
    if !res.status().is_success() {
        return Err(SyncError::Http(format!(
            "GET blob {sha256} failed with HTTP {}",
            res.status()
        )));
    }
    let mut data = Vec::new();
    while let Some(chunk) = tokio::time::timeout(BLOB_STALL, res.chunk())
        .await
        .map_err(stalled)?
        .map_err(|e| SyncError::Http(e.to_string()))?
    {
        // Anyone can host a relay, so what it says about the size counts for nothing.
        if data.len() + chunk.len() > MAX_BLOB_BYTES {
            return Err(SyncError::PayloadTooLarge(format!(
                "file {sha256} is larger than a file may be"
            )));
        }
        data.extend_from_slice(&chunk);
    }
    Ok(data)
}

pub async fn upload_project_blobs(
    db: Arc<Db>,
    http: &reqwest::Client,
    project_id: &str,
    relay_url: &str,
    room_id: &str,
    share_token: &str,
    uploaded_shas: &mut HashSet<String>,
) -> Result<(), SyncError> {
    let pid = project_id.to_owned();
    let known = uploaded_shas.clone();
    let blobs: Vec<(String, String, Vec<u8>)> = tokio::task::spawn_blocking(move || {
        let conn = db.writer();
        let mut stmt = conn.prepare(
            "SELECT f.sha256, f.mime, f.data
               FROM whiteboard_files f
               JOIN whiteboards b ON b.id = f.board_id
              WHERE b.project_id = ?1",
        )?;
        let rows = stmt.query_map([pid], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, Vec<u8>>(2)?,
            ))
        })?;
        let mut out = Vec::new();
        for row in rows {
            let (sha, mime, data) = row?;
            if !known.contains(&sha) {
                out.push((sha, mime, data));
            }
        }
        Ok::<_, rusqlite::Error>(out)
    })
    .await
    .map_err(|e| SyncError::Protocol(e.to_string()))??;
    for (sha, mime, data) in blobs {
        upload_blob(http, relay_url, room_id, share_token, &sha, &mime, data).await?;
        uploaded_shas.insert(sha);
    }
    Ok(())
}

pub async fn fetch_missing_blobs(
    db: &Db,
    http: &reqwest::Client,
    relay_url: &str,
    room_id: &str,
    share_token: &str,
    missing: &[MissingBlob],
) {
    fetch_missing_blobs_scoped(db, http, None, relay_url, room_id, share_token, missing).await;
}

pub(crate) async fn fetch_missing_blobs_for_project(
    db: &Db,
    http: &reqwest::Client,
    project_id: &str,
    relay_url: &str,
    room_id: &str,
    share_token: &str,
    missing: &[MissingBlob],
) {
    fetch_missing_blobs_scoped(
        db,
        http,
        Some(project_id),
        relay_url,
        room_id,
        share_token,
        missing,
    )
    .await;
}

async fn fetch_missing_blobs_scoped(
    db: &Db,
    http: &reqwest::Client,
    project_id: Option<&str>,
    relay_url: &str,
    room_id: &str,
    share_token: &str,
    missing: &[MissingBlob],
) {
    for blob in missing {
        let Ok(bytes) = download_blob(http, relay_url, room_id, share_token, &blob.sha256).await
        else {
            continue;
        };
        let computed = format!("{:x}", Sha256::digest(&bytes));
        if computed != blob.sha256 {
            continue;
        }
        let byte_size = bytes.len() as i64;
        let _ = db.write(|conn| -> Result<(), crate::SyncError> {
            if let Some(pid) = project_id {
                conn.execute(
                    "INSERT OR IGNORE INTO whiteboard_files
                       (board_id, sha256, mime, byte_size, data, created_by, author_kind, created_at)
                     SELECT ?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8
                      WHERE EXISTS (SELECT 1 FROM whiteboards WHERE id = ?1 AND project_id = ?9)",
                    params![
                        blob.board_id,
                        blob.sha256,
                        blob.mime,
                        byte_size,
                        bytes,
                        blob.created_by,
                        blob.author_kind,
                        blob.created_at,
                        pid
                    ],
                )?;
            } else {
                conn.execute(
                    "INSERT OR IGNORE INTO whiteboard_files
                       (board_id, sha256, mime, byte_size, data, created_by, author_kind, created_at)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
                    params![
                        blob.board_id,
                        blob.sha256,
                        blob.mime,
                        byte_size,
                        bytes,
                        blob.created_by,
                        blob.author_kind,
                        blob.created_at
                    ],
                )?;
            }
            Ok(())
        });
    }
}

pub(crate) fn build_ws_request(
    relay_url: &str,
    room_id: &str,
    share_token: &str,
) -> Result<tokio_tungstenite::tungstenite::http::Request<()>, SyncError> {
    let ws_url = ws_room_url(relay_url, room_id)?;
    let mut req = ws_url
        .into_client_request()
        .map_err(|e| SyncError::Ws(e.to_string()))?;
    let auth = HeaderValue::from_str(&format!("Bearer {share_token}"))
        .map_err(|e| SyncError::InvalidInvite(e.to_string()))?;
    req.headers_mut().insert("Authorization", auth);
    Ok(req)
}

pub(crate) fn encode_frame(tag: u8, payload: &[u8]) -> Message {
    let mut buf = Vec::with_capacity(1 + payload.len());
    buf.push(tag);
    buf.extend_from_slice(payload);
    Message::Binary(buf.into())
}

/// One-shot push of a single Loro snapshot/update to the relay.
pub async fn push_update_once(
    relay_url: &str,
    room_id: &str,
    share_token: &str,
    update_bytes: Vec<u8>,
    expected_vv: &VersionVector,
) -> Result<(), SyncError> {
    push_updates_once(
        relay_url,
        room_id,
        share_token,
        vec![update_bytes],
        expected_vv,
    )
    .await
}

/// One-shot push of one or more causally ordered Loro update chunks to the relay (used during
/// `share_project` and `regenerate`). Rejects any chunk exceeding `MAX_UPDATE_PAYLOAD_BYTES`.
pub async fn push_updates_once(
    relay_url: &str,
    room_id: &str,
    share_token: &str,
    updates: Vec<Vec<u8>>,
    expected_vv: &VersionVector,
) -> Result<(), SyncError> {
    for chunk in &updates {
        if chunk.len() > MAX_UPDATE_PAYLOAD_BYTES {
            return Err(SyncError::PayloadTooLarge(format!(
                "update chunk of {} bytes exceeds frame payload limit of {} bytes",
                chunk.len(),
                MAX_UPDATE_PAYLOAD_BYTES
            )));
        }
    }
    let req = build_ws_request(relay_url, room_id, share_token)?;
    tokio::time::timeout(Duration::from_secs(30), async move {
        let (mut ws, _) = connect_async(req)
            .await
            .map_err(|e| SyncError::Ws(e.to_string()))?;
        for chunk in updates {
            if chunk.is_empty() {
                continue;
            }
            ws.send(encode_frame(TAG_UPDATE, &chunk))
                .await
                .map_err(|e| SyncError::Ws(e.to_string()))?;
        }
        // Send our `expected_vv` so the relay skips re-exporting the entire snapshot back to us,
        // and require a relay TAG_VV ack covering `expected_vv` to confirm commit.
        ws.send(encode_frame(TAG_VV, &expected_vv.encode()))
            .await
            .map_err(|e| SyncError::Ws(e.to_string()))?;
        let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
        let mut acked = false;
        while tokio::time::Instant::now() < deadline {
            let rem = deadline.saturating_duration_since(tokio::time::Instant::now());
            match tokio::time::timeout(rem, ws.next()).await {
                Ok(Some(Ok(Message::Binary(data)))) if data.first() == Some(&TAG_VV) => {
                    if let Ok(relay_vv) = VersionVector::decode(&data[1..]) {
                        if relay_vv.includes_vv(expected_vv) {
                            acked = true;
                            break;
                        }
                    }
                }
                Ok(Some(Ok(Message::Binary(_)))) => {}
                Ok(Some(Ok(Message::Ping(p)))) => {
                    let _ = ws.send(Message::Pong(p)).await;
                }
                Ok(Some(Ok(Message::Text(_)))) | Ok(Some(Ok(Message::Pong(_)))) => {}
                _ => break,
            }
        }
        let _ = ws.close(None).await;
        if !acked {
            return Err(SyncError::Ws(
                "relay did not acknowledge initial snapshot with covering version vector".into(),
            ));
        }
        Ok(())
    })
    .await
    .map_err(|_| SyncError::Ws("relay websocket push timed out".into()))?
}

/// One-shot pull of the current room state from the relay (used during `join_project`).
/// Accumulates `TAG_UPDATE` frames into a temporary `LoroDoc` until the relay's `TAG_VV` has
/// been received and covered, avoiding partial-delta races with live peer broadcasts.
pub async fn pull_initial_snapshot(
    relay_url: &str,
    room_id: &str,
    share_token: &str,
) -> Result<Vec<u8>, SyncError> {
    let req = build_ws_request(relay_url, room_id, share_token)?;
    tokio::time::timeout(Duration::from_secs(30), async move {
        let (mut ws, _) = connect_async(req)
            .await
            .map_err(|e| SyncError::Ws(e.to_string()))?;
        let empty_vv = VersionVector::new().encode();
        ws.send(encode_frame(TAG_VV, &empty_vv))
            .await
            .map_err(|e| SyncError::Ws(e.to_string()))?;

        let doc = loro::LoroDoc::new();
        let mut relay_vv: Option<VersionVector> = None;
        let mut saw_any_update = false;
        let deadline = tokio::time::Instant::now() + Duration::from_secs(15);
        while tokio::time::Instant::now() < deadline {
            if let Some(target_vv) = &relay_vv {
                if doc.oplog_vv().includes_vv(target_vv) {
                    break;
                }
            }
            let rem = deadline.saturating_duration_since(tokio::time::Instant::now());
            match tokio::time::timeout(rem, ws.next()).await {
                Ok(Some(Ok(Message::Binary(data)))) if !data.is_empty() => match data[0] {
                    TAG_VV => {
                        relay_vv = Some(VersionVector::decode(&data[1..]).unwrap_or_default());
                    }
                    TAG_UPDATE if !data[1..].is_empty() && doc.import(&data[1..]).is_ok() => {
                        saw_any_update = true;
                    }
                    _ => {}
                },
                Ok(Some(Ok(Message::Ping(p)))) => {
                    let _ = ws.send(Message::Pong(p)).await;
                }
                Ok(Some(Ok(Message::Text(_)))) | Ok(Some(Ok(Message::Pong(_)))) => {}
                _ => break,
            }
        }
        let _ = ws.close(None).await;
        let covered = relay_vv
            .as_ref()
            .is_some_and(|target| doc.oplog_vv().includes_vv(target));
        if !covered {
            return Err(SyncError::Ws(
                "relay disconnected or timed out before covering initial snapshot".into(),
            ));
        }
        if !saw_any_update {
            return Ok(Vec::new());
        }
        doc.export(ExportMode::Snapshot)
            .map_err(|e| SyncError::Loro(format!("{e:?}")))
    })
    .await
    .map_err(|_| SyncError::Ws("relay snapshot pull timed out".into()))?
}

fn persist_room_doc_in_conn(
    conn: &Connection,
    project_id: &str,
    room_id: &str,
    doc: &loro::LoroDoc,
) -> Result<(), SyncError> {
    let snapshot = doc
        .export(ExportMode::Snapshot)
        .map_err(|e| SyncError::Loro(format!("{e:?}")))?;
    let vv = doc.oplog_vv().encode();
    let now = SystemClock.now().to_string();
    conn.execute(
        "UPDATE project_sync_rooms
            SET loro_snapshot = ?2, last_synced_vv = ?3, updated_at = ?4
          WHERE project_id = ?1 AND room_id = ?5",
        params![project_id, snapshot, vv, now, room_id],
    )?;
    Ok(())
}

#[cfg(test)]
fn persist_room_doc(
    db: &Db,
    project_id: &str,
    room_id: &str,
    doc: &loro::LoroDoc,
) -> Result<(), SyncError> {
    db.write(|conn| persist_room_doc_in_conn(conn, project_id, room_id, doc))
}

enum UpdateApplyError {
    Malformed(String),
    Sync(SyncError),
}

impl From<rusqlite::Error> for UpdateApplyError {
    fn from(e: rusqlite::Error) -> Self {
        Self::Sync(SyncError::Sql(e))
    }
}

pub(crate) struct RoomLoopHooks {
    pub on_board_changed: Option<BoardChangedFn>,
    pub on_error: Option<RoomErrorFn>,
}

/// Persistent background WebSocket sync loop for one linked project.
/// Automatically reconnects with exponential backoff when offline, exchanges `VersionVector`s on
/// connect/reconnect to transfer only missing deltas in both directions, and projects incoming
/// updates into local SQLite.
pub async fn run_room_loop(
    db: Arc<Db>,
    http: reqwest::Client,
    local_user_id: String,
    room: RoomRecord,
    cmd_rx: mpsc::UnboundedReceiver<RoomCmd>,
    shutdown_rx: watch::Receiver<bool>,
    on_board_changed: Option<BoardChangedFn>,
) {
    run_room_loop_with_hooks(
        db,
        http,
        local_user_id,
        room,
        cmd_rx,
        shutdown_rx,
        RoomLoopHooks {
            on_board_changed,
            on_error: None,
        },
    )
    .await;
}

pub(crate) async fn run_room_loop_with_hooks(
    db: Arc<Db>,
    http: reqwest::Client,
    local_user_id: String,
    room: RoomRecord,
    mut cmd_rx: mpsc::UnboundedReceiver<RoomCmd>,
    mut shutdown_rx: watch::Receiver<bool>,
    hooks: RoomLoopHooks,
) {
    let RoomLoopHooks {
        on_board_changed,
        on_error,
    } = hooks;
    let mut backoff = Duration::from_millis(250);
    let max_backoff = Duration::from_secs(30);
    // Once a remote update fails projection, block all local captures until a subsequent update
    // projects cleanly so stale SQLite rows are never pushed over peer work.
    let mut projection_blocked = false;
    let mut projection_error: Option<String> = None;
    let mut send_error: Option<String> = None;
    let publish_error = |proj: &Option<String>, send: &Option<String>| {
        report_error(&on_error, proj.clone().or_else(|| send.clone()));
    };

    loop {
        if *shutdown_rx.borrow() {
            break;
        }
        let req = match build_ws_request(&room.relay_url, &room.room_id, &room.share_token) {
            Ok(r) => r,
            Err(_) => break,
        };

        let conn_res = tokio::select! {
            _ = shutdown_rx.changed() => break,
            res = connect_async(req) => res,
        };

        let (mut ws, _) = match conn_res {
            // Backoff resets only once the relay answers (TAG_VV): a relay that accepts and then
            // drops the socket must not turn this into a hot reconnect loop.
            Ok(pair) => pair,
            Err(_) => {
                tokio::select! {
                    _ = shutdown_rx.changed() => break,
                    _ = tokio::time::sleep(backoff) => {}
                }
                backoff = (backoff * 2).min(max_backoff);
                continue;
            }
        };

        // Load latest persisted doc and capture any offline local SQLite changes before handshake
        // (unless a prior projection failed). `failed_doc` starts fresh per connection so catch-up
        // starts cleanly from the persisted snapshot while keeping `projection_blocked` until a
        // projection succeeds.
        let mut failed_doc: Option<LoroDoc> = None;
        let mut doc = {
            let snap: Option<Vec<u8>> = match db
                .writer()
                .query_row(
                    "SELECT loro_snapshot FROM project_sync_rooms WHERE project_id = ?1 AND room_id = ?2",
                    params![&room.project_id, &room.room_id],
                    |r| r.get(0),
                )
                .optional()
            {
                Ok(s) => s,
                Err(_) => break,
            };
            let Some(snap) = snap else {
                // Room was rotated or revoked; exit cleanly instead of touching the replacement row.
                break;
            };
            match load_doc(&snap, room.peer_id as u64) {
                Ok(d) => d,
                Err(_) => break,
            }
        };
        if !projection_blocked {
            let candidate = doc.fork();
            if candidate.set_peer_id(room.peer_id as u64).is_ok() {
                match db.write(|conn| -> Result<bool, SyncError> {
                    let changed = capture_project_into_doc(conn, &room.project_id, &candidate)?;
                    if changed {
                        persist_room_doc_in_conn(
                            conn,
                            &room.project_id,
                            &room.room_id,
                            &candidate,
                        )?;
                    }
                    Ok(changed)
                }) {
                    Ok(true) => {
                        doc = candidate;
                    }
                    Ok(false) => {}
                    Err(e) => {
                        cboard_core::log_error!(
                            "cboard-sync: capture failed on connect for project {}: {e}",
                            room.project_id
                        );
                        send_error = Some(e.to_string());
                        publish_error(&projection_error, &send_error);
                    }
                }
            }
        }

        // Send our VersionVector to initiate bidirectional catch-up.
        let our_vv = doc.oplog_vv().encode();
        if ws.send(encode_frame(TAG_VV, &our_vv)).await.is_err() {
            tokio::select! {
                _ = shutdown_rx.changed() => break,
                _ = tokio::time::sleep(backoff) => {}
            }
            backoff = (backoff * 2).min(max_backoff);
            continue;
        }

        let mut uploaded_shas: HashSet<String> = HashSet::new();
        let mut last_sent_vv = doc.oplog_vv();

        loop {
            tokio::select! {
                _ = shutdown_rx.changed() => {
                    let _ = ws.close(None).await;
                    return;
                }
                Some(_) = cmd_rx.recv() => {
                    while cmd_rx.try_recv().is_ok() {}
                    if projection_blocked {
                        continue;
                    }
                    let candidate = doc.fork();
                    if candidate.set_peer_id(room.peer_id as u64).is_err() {
                        continue;
                    }
                    let changed = match db.write(|conn| -> Result<bool, SyncError> {
                        let changed = capture_project_into_doc(conn, &room.project_id, &candidate)?;
                        if changed {
                            persist_room_doc_in_conn(conn, &room.project_id, &room.room_id, &candidate)?;
                        }
                        Ok(changed)
                    }) {
                        Ok(true) => {
                            doc = candidate;
                            true
                        }
                        Ok(false) => false,
                        Err(e) => {
                            cboard_core::log_error!(
                                "cboard-sync: capture failed for project {}: {e}",
                                room.project_id
                            );
                            send_error = Some(e.to_string());
                            publish_error(&projection_error, &send_error);
                            false
                        }
                    };
                    if changed {
                        // Upload newly added blobs BEFORE broadcasting TAG_UPDATE so connected
                        // peers never race a 404 on blob download.
                        let _ = upload_project_blobs(
                            Arc::clone(&db),
                            &http,
                            &room.project_id,
                            &room.relay_url,
                            &room.room_id,
                            &room.share_token,
                            &mut uploaded_shas,
                        ).await;
                        match export_chunked_updates(&doc, &last_sent_vv, MAX_UPDATE_PAYLOAD_BYTES) {
                            Ok(chunks) => {
                                let mut send_failed = false;
                                for chunk in chunks {
                                    if ws.send(encode_frame(TAG_UPDATE, &chunk)).await.is_err() {
                                        send_failed = true;
                                        break;
                                    }
                                }
                                if send_failed {
                                    break;
                                }
                                last_sent_vv = doc.oplog_vv();
                                send_error = None;
                                publish_error(&projection_error, &send_error);
                            }
                            Err(SyncError::PayloadTooLarge(msg)) => {
                                cboard_core::log_error!(
                                    "cboard-sync: project {} update too large to sync: {msg}",
                                    room.project_id
                                );
                                send_error = Some(msg);
                                publish_error(&projection_error, &send_error);
                            }
                            Err(e) => {
                                cboard_core::log_error!(
                                    "cboard-sync: export failed for project {}: {e}",
                                    room.project_id
                                );
                                send_error = Some(e.to_string());
                                publish_error(&projection_error, &send_error);
                            }
                        }
                    }
                }
                msg = ws.next() => {
                    match msg {
                        Some(Ok(Message::Binary(data))) if !data.is_empty() => {
                            let tag = data[0];
                            let payload = &data[1..];
                            match tag {
                                TAG_VV => {
                                    backoff = Duration::from_millis(250);
                                    let relay_vv = VersionVector::decode(payload).unwrap_or_default();
                                    if !projection_blocked {
                                        let _ = upload_project_blobs(
                                            Arc::clone(&db),
                                            &http,
                                            &room.project_id,
                                            &room.relay_url,
                                            &room.room_id,
                                            &room.share_token,
                                            &mut uploaded_shas,
                                        )
                                        .await;
                                        match export_chunked_updates(&doc, &relay_vv, MAX_UPDATE_PAYLOAD_BYTES) {
                                            Ok(chunks) => {
                                                let mut send_failed = false;
                                                for chunk in chunks {
                                                    if ws.send(encode_frame(TAG_UPDATE, &chunk)).await.is_err() {
                                                        send_failed = true;
                                                        break;
                                                    }
                                                }
                                                if send_failed {
                                                    break;
                                                }
                                                last_sent_vv = doc.oplog_vv();
                                                send_error = None;
                                                publish_error(&projection_error, &send_error);
                                            }
                                            Err(SyncError::PayloadTooLarge(msg)) => {
                                                cboard_core::log_error!(
                                                    "cboard-sync: project {} backlog too large to sync: {msg}",
                                                    room.project_id
                                                );
                                                send_error = Some(msg);
                                                publish_error(&projection_error, &send_error);
                                            }
                                            Err(e) => {
                                                cboard_core::log_error!(
                                                    "cboard-sync: export failed for project {}: {e}",
                                                    room.project_id
                                                );
                                                send_error = Some(e.to_string());
                                                publish_error(&projection_error, &send_error);
                                            }
                                        }
                                    }
                                }
                                TAG_UPDATE if !payload.is_empty() => {
                                    let base = failed_doc.as_ref().unwrap_or(&doc);
                                    let candidate = base.fork();
                                    if candidate.set_peer_id(room.peer_id as u64).is_err() {
                                        continue;
                                    }
                                    let remote_meta =
                                        LoroDoc::decode_import_blob_meta(payload, false).ok();
                                    let tx_res = db.write(|conn| -> Result<(bool, ProjectionOutcome), UpdateApplyError> {
                                        let captured_local = if projection_blocked {
                                            false
                                        } else {
                                            capture_project_into_doc(conn, &room.project_id, &candidate)
                                                .map_err(UpdateApplyError::Sync)?
                                        };
                                        candidate
                                            .import(payload)
                                            .map_err(|e| UpdateApplyError::Malformed(format!("{e:?}")))?;
                                        let outcome = project_doc_in_conn(
                                            conn,
                                            &candidate,
                                            Some(&room.project_id),
                                            &local_user_id,
                                        )
                                        .map_err(UpdateApplyError::Sync)?;
                                        persist_room_doc_in_conn(
                                            conn,
                                            &room.project_id,
                                            &room.room_id,
                                            &candidate,
                                        )
                                        .map_err(UpdateApplyError::Sync)?;
                                        Ok((captured_local, outcome))
                                    });
                                    match tx_res {
                                        Ok((captured_local, outcome)) => {
                                            doc = candidate;
                                            projection_blocked = false;
                                            failed_doc = None;
                                            projection_error = None;
                                            if !outcome.missing_blobs.is_empty() {
                                                fetch_missing_blobs_for_project(
                                                    &db,
                                                    &http,
                                                    &room.project_id,
                                                    &room.relay_url,
                                                    &room.room_id,
                                                    &room.share_token,
                                                    &outcome.missing_blobs,
                                                )
                                                .await;
                                            }
                                            let _ = apply_pending_archive(&db, &outcome);
                                            if let Some(cb) = &on_board_changed {
                                                for bid in outcome.changed_boards {
                                                    cb(bid).await;
                                                }
                                            }
                                            // Advance `last_sent_vv` ONLY by what the relay already
                                            // sent us so unsent local ops (e.g. a prior PayloadTooLarge)
                                            // are never skipped.
                                            if let Some(meta) = remote_meta {
                                                last_sent_vv.merge(&meta.partial_end_vv);
                                            }
                                            if captured_local {
                                                let _ = upload_project_blobs(
                                                    Arc::clone(&db),
                                                    &http,
                                                    &room.project_id,
                                                    &room.relay_url,
                                                    &room.room_id,
                                                    &room.share_token,
                                                    &mut uploaded_shas,
                                                )
                                                .await;
                                                match export_chunked_updates(
                                                    &doc,
                                                    &last_sent_vv,
                                                    MAX_UPDATE_PAYLOAD_BYTES,
                                                ) {
                                                    Ok(chunks) => {
                                                        let mut send_failed = false;
                                                        for chunk in chunks {
                                                            if ws
                                                                .send(encode_frame(TAG_UPDATE, &chunk))
                                                                .await
                                                                .is_err()
                                                            {
                                                                send_failed = true;
                                                                break;
                                                            }
                                                        }
                                                        if send_failed {
                                                            break;
                                                        }
                                                        last_sent_vv = doc.oplog_vv();
                                                        send_error = None;
                                                    }
                                                    Err(SyncError::PayloadTooLarge(msg)) => {
                                                        cboard_core::log_error!(
                                                            "cboard-sync: project {} update too large to sync: {msg}",
                                                            room.project_id
                                                        );
                                                        send_error = Some(msg);
                                                    }
                                                    Err(e) => {
                                                        cboard_core::log_error!(
                                                            "cboard-sync: export failed for project {}: {e}",
                                                            room.project_id
                                                        );
                                                        send_error = Some(e.to_string());
                                                    }
                                                }
                                            }
                                            publish_error(&projection_error, &send_error);
                                        }
                                        Err(UpdateApplyError::Malformed(msg)) => {
                                            cboard_core::log_error!(
                                                "cboard-sync: ignored malformed update for project {}: {msg}",
                                                room.project_id
                                            );
                                        }
                                        Err(UpdateApplyError::Sync(err)) => {
                                            cboard_core::log_error!(
                                                "cboard-sync: projection failed for project {}: {err}",
                                                room.project_id
                                            );
                                            projection_error = Some(err.to_string());
                                            publish_error(&projection_error, &send_error);
                                            projection_blocked = true;
                                            let next_failed = base.fork();
                                            if next_failed.set_peer_id(room.peer_id as u64).is_ok()
                                                && next_failed.import(payload).is_ok()
                                            {
                                                failed_doc = Some(next_failed);
                                            }
                                        }
                                    }
                                }
                                _ => {}
                            }
                        }
                        Some(Ok(Message::Ping(p))) => {
                            let _ = ws.send(Message::Pong(p)).await;
                        }
                        Some(Ok(Message::Close(_))) | None | Some(Err(_)) => break,
                        _ => {}
                    }
                }
            }
        }
        tokio::select! {
            _ = shutdown_rx.changed() => break,
            _ = tokio::time::sleep(backoff) => {}
        }
        backoff = (backoff * 2).min(max_backoff);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use cboard_core::seams::{IdGen, SystemIdGen};
    use cboard_storage::{projects, users};

    #[test]
    fn persist_room_doc_ignores_stale_room_id() {
        let tmp = cboard_testdir::tempdir().unwrap();
        let db = Db::open(tmp.path().join("sync.db")).unwrap();
        crate::scene_store::migrate_all(&db).unwrap();
        let now = SystemClock.now();
        let user_id = SystemIdGen.new_id().to_string();
        db.write(|conn| users::create(conn, now, &user_id, None, Some("You")))
            .unwrap();
        let proj =
            projects::create(&db, &SystemIdGen, now, &user_id, "Room Guard", "private").unwrap();
        let proj_id = proj["id"].as_str().unwrap().to_owned();
        let active_snap = vec![1u8, 2, 3];
        let active_vv = vec![4u8, 5];
        let active_ts = "2026-04-15T00:00:00.000Z";
        db.write(|conn| {
            conn.execute(
                "INSERT INTO project_sync_rooms
                   (project_id, room_id, relay_url, share_token, peer_id, loro_snapshot, last_synced_vv, updated_at)
                 VALUES (?1, 'room-new', 'http://127.0.0.1:9', 'tok', 1, ?2, ?3, ?4)",
                params![&proj_id, &active_snap, &active_vv, active_ts],
            )?;
            Ok::<_, rusqlite::Error>(())
        })
        .unwrap();

        let doc = load_doc(&[], 7).unwrap();
        doc.get_map("project")
            .insert("id", proj_id.as_str())
            .unwrap();
        persist_room_doc(&db, &proj_id, "room-stale", &doc).unwrap();

        let (got_room, got_snap, got_vv, got_ts): (String, Vec<u8>, Vec<u8>, String) = db
            .writer()
            .query_row(
                "SELECT room_id, loro_snapshot, last_synced_vv, updated_at FROM project_sync_rooms WHERE project_id = ?1",
                [&proj_id],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
            )
            .unwrap();
        assert_eq!(got_room, "room-new");
        assert_eq!(got_snap, active_snap);
        assert_eq!(got_vv, active_vv);
        assert_eq!(got_ts, active_ts);
    }

    #[tokio::test]
    async fn validate_room_id_rejects_traversal_and_special_chars() {
        let http = reqwest::Client::new();
        for bad in [
            "", ".", "..", "../other", "a/b", "a\\b", "a?x=1", "a#frag", "a%2fb", "room 1",
            "room\t1",
        ] {
            let err = delete_room(&http, "http://127.0.0.1:1", bad, "tok")
                .await
                .expect_err("delete_room must reject invalid room id");
            assert!(
                matches!(err, SyncError::InvalidInvite(_)),
                "delete_room({bad:?}) -> {err:?}"
            );

            if !bad.is_empty() {
                let uri = InviteUri {
                    relay_url: "http://127.0.0.1:1".into(),
                    room_id: bad.into(),
                    share_token: "tok".into(),
                    scene_room: None,
                }
                .format();
                assert!(
                    matches!(InviteUri::parse(&uri), Err(SyncError::InvalidInvite(_))),
                    "InviteUri::parse must reject room={bad:?}"
                );

                let scene_uri = InviteUri {
                    relay_url: "http://127.0.0.1:1".into(),
                    room_id: "room-1".into(),
                    share_token: "tok".into(),
                    scene_room: Some(SceneRoomInvite {
                        room_id: bad.into(),
                        share_token: "stok".into(),
                    }),
                }
                .format();
                assert!(
                    matches!(
                        InviteUri::parse(&scene_uri),
                        Err(SyncError::InvalidInvite(_))
                    ),
                    "InviteUri::parse must reject scene_room={bad:?}"
                );
            }
        }

        for good in [
            "0123456789abcdef0123456789abcdef",
            "019a4000-0000-7000-8000-0000000000aa",
            "room-1",
            "room_1.v2",
        ] {
            let uri = InviteUri {
                relay_url: "https://relay.example".into(),
                room_id: good.into(),
                share_token: "tok".into(),
                scene_room: Some(SceneRoomInvite {
                    room_id: good.into(),
                    share_token: "stok".into(),
                }),
            }
            .format();
            let parsed = InviteUri::parse(&uri).expect("valid room id must parse");
            assert_eq!(parsed.room_id, good);
            assert_eq!(parsed.scene_room.unwrap().room_id, good);
        }
    }

    #[test]
    fn validate_relay_url_enforces_clean_http_origin() {
        for bad in [
            "",
            "   ",
            "https://relay.example?x=1",
            "https://relay.example#frag",
            "ftp://relay.example",
            "https://relay.example with space",
            "https://",
        ] {
            assert!(
                matches!(validate_relay_url(bad), Err(SyncError::InvalidInvite(_))),
                "validate_relay_url({bad:?}) must reject"
            );
        }
        assert_eq!(
            validate_relay_url("  https://relay.example/  ").unwrap(),
            "https://relay.example"
        );
        assert_eq!(
            validate_relay_url("http://127.0.0.1:8080/").unwrap(),
            "http://127.0.0.1:8080"
        );
        for bad_relay in [
            "http://evil.example?x=1",
            "https://evil.example#frag",
            "ftp://evil.example",
            "https://evil.example with space",
        ] {
            let uri = InviteUri {
                relay_url: bad_relay.into(),
                room_id: "room-1".into(),
                share_token: "tok".into(),
                scene_room: None,
            }
            .format();
            assert!(
                matches!(InviteUri::parse(&uri), Err(SyncError::InvalidInvite(_))),
                "InviteUri::parse must reject relay={bad_relay:?}"
            );
        }
    }
}
