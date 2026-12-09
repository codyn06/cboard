//! HTTP + WebSocket sync client for `cboard-relay`.

use crate::{hub::SceneHub, scene_store::SceneStore, RoomRecord, SyncError};
use futures_util::{Sink, SinkExt, StreamExt};
use loro::{ExportMode, LoroDoc, VersionVector};
use serde_json::Value;
use std::{sync::Arc, time::Duration};
use tokio::sync::{broadcast::error::RecvError, mpsc, watch};
use tokio_tungstenite::{
    connect_async,
    tungstenite::{client::IntoClientRequest, http::HeaderValue, Message},
};

pub const TAG_VV: u8 = 0x01;
pub const TAG_UPDATE: u8 = 0x02;
/// Presence frames: forwarded between the relay and the project's [`SceneHub`], never imported
/// or persisted, and never a reason to disconnect.
pub const TAG_EPHEMERAL: u8 = 0x03;
pub const TAG_ASSET_NOTIFY: u8 = 0x04;

/// Commands routed into a room loop.
#[derive(Debug, Clone)]
pub enum RoomCmd {
    /// The scene changed locally: push what the relay lacks.
    NotifyLocal,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InviteUri {
    pub relay_url: String,
    pub room_id: String,
    pub share_token: String,
    /// Set by scene shares; an invite without it comes from a pre-scene (legacy) room.
    pub project_id: Option<String>,
    pub title: Option<String>,
}

impl InviteUri {
    pub fn format(&self) -> String {
        let mut qs = form_urlencoded::Serializer::new(String::new());
        qs.append_pair("relay", self.relay_url.trim_end_matches('/'));
        qs.append_pair("room", &self.room_id);
        qs.append_pair("token", &self.share_token);
        if let Some(p) = &self.project_id {
            qs.append_pair("project", p);
        }
        if let Some(t) = &self.title {
            qs.append_pair("title", t);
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
        let mut project_id = None;
        let mut title = None;
        for (k, v) in form_urlencoded::parse(query.as_bytes()) {
            match k.as_ref() {
                "relay" if !v.is_empty() => relay_url = Some(v.trim_end_matches('/').to_owned()),
                "room" if !v.is_empty() => room_id = Some(v.into_owned()),
                "token" if !v.is_empty() => share_token = Some(v.into_owned()),
                "project" if !v.is_empty() => project_id = Some(v.to_ascii_lowercase()),
                "title" if !v.is_empty() => title = Some(v.into_owned()),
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
            project_id,
            title,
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

fn build_ws_request(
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

fn encode_frame(tag: u8, payload: &[u8]) -> Message {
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

/// Sends the scene changes the relay is not known to have. Returns false when the socket failed.
async fn push_local<S>(
    ws: &mut S,
    scene: &SceneStore,
    project: &str,
    relay_vv: &mut VersionVector,
) -> bool
where
    S: Sink<Message> + Unpin,
{
    let read = scene
        .read(project, |doc| {
            let vv = doc.oplog_vv();
            if relay_vv.includes_vv(&vv) {
                return None;
            }
            doc.export(ExportMode::updates(relay_vv))
                .ok()
                .map(|delta| (delta, vv))
        })
        .await;
    let Ok(Some((delta, vv))) = read else {
        return true;
    };
    if ws.send(encode_frame(TAG_UPDATE, &delta)).await.is_err() {
        return false;
    }
    relay_vv.merge(&vv);
    true
}

/// Persistent background WebSocket sync loop for one `doc_kind = 'scene'` room.
///
/// Reconnects with exponential backoff. On connect it exchanges version vectors with the relay,
/// so the scene's local backlog is pushed and missing remote updates arrive. Remote updates go
/// through [`SceneStore::import_remote`] (project lock, fork, validate, commit, swap); one that
/// fails validation is dropped and changes nothing. Ephemeral and asset-notify frames are
/// forwarded both ways between the relay and the project's [`SceneHub`], never persisted.
pub async fn run_room_loop(
    scene: Arc<SceneStore>,
    hub: Arc<SceneHub>,
    room: RoomRecord,
    mut cmd_rx: mpsc::UnboundedReceiver<RoomCmd>,
    mut shutdown_rx: watch::Receiver<bool>,
) {
    if !room.is_scene() {
        return;
    }
    let project = room.project_id.as_str();
    let hub_id = hub.participant_id();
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

        let our_vv = match scene.read(project, |doc| doc.oplog_vv()).await {
            Ok(vv) => vv,
            Err(e) => {
                eprintln!("cboard-sync: cannot load scene of project {project}: {e}");
                let _ = ws.close(None).await;
                break;
            }
        };
        // The relay answers with its VV and the updates we lack; its VV triggers our backlog push.
        if ws
            .send(encode_frame(TAG_VV, &our_vv.encode()))
            .await
            .is_err()
        {
            continue;
        }
        // Unknown until the relay's TAG_VV arrives; nothing is pushed before then.
        let mut relay_vv: Option<VersionVector> = None;
        let mut hub_rx = hub.subscribe();

        loop {
            tokio::select! {
                _ = shutdown_rx.changed() => {
                    let _ = ws.close(None).await;
                    return;
                }
                Some(_) = cmd_rx.recv() => {
                    while cmd_rx.try_recv().is_ok() {}
                    if let Some(vv) = relay_vv.as_mut() {
                        if !push_local(&mut ws, &scene, project, vv).await {
                            break;
                        }
                    }
                }
                frame = hub_rx.recv() => match frame {
                    Ok(f) if f.from != hub_id => {
                        if ws.send(Message::Binary(f.bytes.to_vec().into())).await.is_err() {
                            break;
                        }
                    }
                    // Own frames, and frames lost to lag: presence is best effort.
                    Ok(_) | Err(RecvError::Lagged(_)) => {}
                    Err(RecvError::Closed) => {}
                },
                msg = ws.next() => {
                    match msg {
                        Some(Ok(Message::Binary(data))) if !data.is_empty() => {
                            let payload = &data[1..];
                            match data[0] {
                                TAG_VV => {
                                    let vv = relay_vv.insert(VersionVector::decode(payload).unwrap_or_default());
                                    if !push_local(&mut ws, &scene, project, vv).await {
                                        break;
                                    }
                                }
                                TAG_UPDATE if !payload.is_empty() => {
                                    match scene.import_remote(project, payload).await {
                                        Ok(_) => {
                                            // The relay has what it sent us: never echo it back.
                                            if let (Some(vv), Ok(meta)) = (relay_vv.as_mut(), LoroDoc::decode_import_blob_meta(payload, false)) {
                                                vv.merge(&meta.partial_end_vv);
                                            }
                                        }
                                        Err(e) => eprintln!(
                                            "cboard-sync: dropped remote update for project {project}: {e}"
                                        ),
                                    }
                                }
                                TAG_EPHEMERAL | TAG_ASSET_NOTIFY => {
                                    hub.publish(hub_id, &data);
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
