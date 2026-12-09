//! HTTP + WebSocket sync client for `cboard-relay`.

use crate::{
    doc::{
        apply_pending_archive, capture_project_into_doc, load_doc, project_doc_to_sqlite,
        MissingBlob,
    },
    RoomRecord, SyncError,
};
use cboard_core::seams::{Clock, SystemClock};
use cboard_storage::Db;
use futures_util::{SinkExt, StreamExt};
use loro::{ExportMode, VersionVector};
use rusqlite::params;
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
        Ok(Self {
            relay_url: relay_url
                .ok_or_else(|| SyncError::InvalidInvite("missing `relay` parameter".into()))?,
            room_id: room_id
                .ok_or_else(|| SyncError::InvalidInvite("missing `room` parameter".into()))?,
            share_token: share_token
                .ok_or_else(|| SyncError::InvalidInvite("missing `token` parameter".into()))?,
            scene_room: scene_room_id
                .zip(scene_token)
                .map(|(room_id, share_token)| SceneRoomInvite {
                    room_id,
                    share_token,
                }),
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
    let mut req = http.post(&url);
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
    let share_token = body["share_token"]
        .as_str()
        .ok_or_else(|| SyncError::Protocol("missing share_token".into()))?
        .to_owned();
    Ok((room_id, share_token))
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
        .header("Authorization", format!("Bearer {share_token}"))
        .header("Content-Type", mime)
        .body(data)
        .send()
        .await
        .map_err(|e| SyncError::Http(e.to_string()))?;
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
    let res = http
        .get(&url)
        .header("Authorization", format!("Bearer {share_token}"))
        .send()
        .await
        .map_err(|e| SyncError::Http(e.to_string()))?;
    if !res.status().is_success() {
        return Err(SyncError::Http(format!(
            "GET blob {sha256} failed with HTTP {}",
            res.status()
        )));
    }
    res.bytes()
        .await
        .map(|b| b.to_vec())
        .map_err(|e| SyncError::Http(e.to_string()))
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

/// One-shot push of a Loro snapshot/update to the relay (used during `share_project`).
pub async fn push_update_once(
    relay_url: &str,
    room_id: &str,
    share_token: &str,
    update_bytes: Vec<u8>,
    expected_vv: &VersionVector,
) -> Result<(), SyncError> {
    let req = build_ws_request(relay_url, room_id, share_token)?;
    let (mut ws, _) = connect_async(req)
        .await
        .map_err(|e| SyncError::Ws(e.to_string()))?;
    ws.send(encode_frame(TAG_UPDATE, &update_bytes))
        .await
        .map_err(|e| SyncError::Ws(e.to_string()))?;
    // Send VV and require a relay VV ack covering `expected_vv` so we know the relay committed it.
    ws.send(encode_frame(TAG_VV, &VersionVector::new().encode()))
        .await
        .map_err(|e| SyncError::Ws(e.to_string()))?;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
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
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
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
}

fn persist_room_doc(db: &Db, project_id: &str, doc: &loro::LoroDoc) -> Result<(), SyncError> {
    let snapshot = doc
        .export(ExportMode::Snapshot)
        .map_err(|e| SyncError::Loro(format!("{e:?}")))?;
    let vv = doc.oplog_vv().encode();
    let now = SystemClock.now().to_string();
    db.write(|conn| -> Result<(), SyncError> {
        conn.execute(
            "UPDATE project_sync_rooms
                SET loro_snapshot = ?2, last_synced_vv = ?3, updated_at = ?4
              WHERE project_id = ?1",
            params![project_id, snapshot, vv, now],
        )?;
        Ok(())
    })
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
    mut cmd_rx: mpsc::UnboundedReceiver<RoomCmd>,
    mut shutdown_rx: watch::Receiver<bool>,
    on_board_changed: Option<BoardChangedFn>,
) {
    let mut backoff = Duration::from_millis(250);
    let max_backoff = Duration::from_secs(30);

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
            Ok(pair) => {
                backoff = Duration::from_millis(250);
                pair
            }
            Err(_) => {
                tokio::select! {
                    _ = shutdown_rx.changed() => break,
                    _ = tokio::time::sleep(backoff) => {}
                }
                backoff = (backoff * 2).min(max_backoff);
                continue;
            }
        };

        // Load latest persisted doc and capture any offline local SQLite changes before handshake.
        let doc = {
            let snap: Vec<u8> = db
                .writer()
                .query_row(
                    "SELECT loro_snapshot FROM project_sync_rooms WHERE project_id = ?1",
                    [&room.project_id],
                    |r| r.get(0),
                )
                .unwrap_or_default();
            match load_doc(&snap, room.peer_id as u64) {
                Ok(d) => d,
                Err(_) => break,
            }
        };
        {
            let conn = db.writer();
            let _ = capture_project_into_doc(&conn, &room.project_id, &doc);
        }
        let _ = persist_room_doc(&db, &room.project_id, &doc);

        // Send our VersionVector to initiate bidirectional catch-up.
        let our_vv = doc.oplog_vv().encode();
        if ws.send(encode_frame(TAG_VV, &our_vv)).await.is_err() {
            continue;
        }

        // Upload any local blobs not yet sent in this session before exchanging deltas.
        let mut uploaded_shas: HashSet<String> = HashSet::new();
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

        let mut last_sent_vv = doc.oplog_vv();

        loop {
            tokio::select! {
                _ = shutdown_rx.changed() => {
                    let _ = ws.close(None).await;
                    return;
                }
                Some(_) = cmd_rx.recv() => {
                    while cmd_rx.try_recv().is_ok() {}
                    let changed = {
                        let conn = db.writer();
                        capture_project_into_doc(&conn, &room.project_id, &doc).unwrap_or(false)
                    };
                    if changed {
                        // Persist snapshot and upload any newly added blobs BEFORE broadcasting
                        // TAG_UPDATE so connected peers never race a 404 on blob download.
                        let _ = persist_room_doc(&db, &room.project_id, &doc);
                        let _ = upload_project_blobs(
                            Arc::clone(&db),
                            &http,
                            &room.project_id,
                            &room.relay_url,
                            &room.room_id,
                            &room.share_token,
                            &mut uploaded_shas,
                        ).await;
                        if let Ok(delta) = doc.export(ExportMode::updates(&last_sent_vv)) {
                            if !delta.is_empty() && ws.send(encode_frame(TAG_UPDATE, &delta)).await.is_err() {
                                break;
                            }
                            last_sent_vv = doc.oplog_vv();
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
                                    // Relay told us its VV: send everything we have that relay lacks.
                                    let relay_vv = VersionVector::decode(payload).unwrap_or_default();
                                    if let Ok(missing_for_relay) = doc.export(ExportMode::updates(&relay_vv)) {
                                        if !missing_for_relay.is_empty()
                                            && ws.send(encode_frame(TAG_UPDATE, &missing_for_relay)).await.is_err()
                                        {
                                            break;
                                        }
                                    }
                                    last_sent_vv = doc.oplog_vv();
                                }
                                TAG_UPDATE
                                    if !payload.is_empty() && doc.import(payload).is_ok() =>
                                {
                                    if let Ok(outcome) = project_doc_to_sqlite(&db, &doc, &local_user_id) {
                                        if !outcome.missing_blobs.is_empty() {
                                            fetch_missing_blobs(
                                                &db,
                                                &http,
                                                &room.relay_url,
                                                &room.room_id,
                                                &room.share_token,
                                                &outcome.missing_blobs,
                                            ).await;
                                        }
                                        let _ = apply_pending_archive(&db, &outcome);
                                        if let Some(cb) = &on_board_changed {
                                            for bid in outcome.changed_boards {
                                                cb(bid).await;
                                            }
                                        }
                                    }
                                    last_sent_vv = doc.oplog_vv();
                                    let _ = persist_room_doc(&db, &room.project_id, &doc);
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
    }
}
