//! The scene relay room: a second room per shared project, next to the legacy room
//! (`project_sync_rooms`, `doc.rs`), carrying only the project's scene document and the
//! ephemeral presence frames. The legacy room is unchanged.
//!
//! The sharer creates the scene room (on share, or on the next share of a project shared before
//! scene rooms existed) and its id and token travel in the invite as optional fields. A peer
//! that joins with an older invite syncs the legacy room only until it joins with a new one.

use crate::{
    assets::AssetSync,
    chunk::{export_chunked_updates, MAX_UPDATE_PAYLOAD_BYTES},
    client::{
        build_ws_request, create_room, encode_frame, RoomCmd, RoomErrorFn, SceneRoomInvite,
        TAG_ASSET_NOTIFY, TAG_EPHEMERAL, TAG_UPDATE, TAG_VV,
    },
    hub::SceneHub,
    scene_store::SceneStore,
    SyncError,
};
use cboard_core::{
    presence::AssetNotify,
    seams::{Clock, SystemClock},
};
use cboard_storage::Db;
use futures_util::{Sink, SinkExt, StreamExt};
use loro::{LoroDoc, VersionVector};
use rusqlite::{params, OptionalExtension};
use std::{sync::Arc, time::Duration};
use tokio::sync::{broadcast::error::RecvError, mpsc, watch};
use tokio_tungstenite::{connect_async, tungstenite::Message};

/// Called with the project id after a remote update changed the local scene.
pub type SceneChangedFn = Arc<dyn Fn(&str) + Send + Sync>;

/// A project's scene room; `relay_url` is the one of its legacy room.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SceneRoomRecord {
    pub project_id: String,
    pub relay_url: String,
    pub room_id: String,
    pub share_token: String,
}

const SCENE_ROOM_SELECT: &str = "SELECT s.project_id, r.relay_url, s.room_id, s.share_token
   FROM project_scene_rooms s JOIN project_sync_rooms r ON r.project_id = s.project_id";

fn scene_room_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<SceneRoomRecord> {
    Ok(SceneRoomRecord {
        project_id: r.get(0)?,
        relay_url: r.get(1)?,
        room_id: r.get(2)?,
        share_token: r.get(3)?,
    })
}

pub fn list_scene_rooms(db: &Db) -> Result<Vec<SceneRoomRecord>, SyncError> {
    let conn = db.writer();
    let mut stmt = conn.prepare(&format!("{SCENE_ROOM_SELECT} ORDER BY s.project_id"))?;
    let rows = stmt.query_map([], scene_room_row)?;
    Ok(rows.collect::<Result<Vec<_>, _>>()?)
}

pub fn get_scene_room(db: &Db, project_id: &str) -> Result<Option<SceneRoomRecord>, SyncError> {
    let conn = db.writer();
    Ok(conn
        .query_row(
            &format!("{SCENE_ROOM_SELECT} WHERE s.project_id = ?1"),
            [project_id],
            scene_room_row,
        )
        .optional()?)
}

pub(crate) fn store_scene_room(
    db: &Db,
    project_id: &str,
    room: &SceneRoomInvite,
) -> Result<(), SyncError> {
    let now = SystemClock.now().to_string();
    db.write(|conn| -> Result<(), SyncError> {
        conn.execute(
            "INSERT INTO project_scene_rooms(project_id, room_id, share_token, updated_at)
             VALUES (?1, ?2, ?3, ?4)
             ON CONFLICT(project_id) DO UPDATE SET
               room_id = excluded.room_id, share_token = excluded.share_token,
               updated_at = excluded.updated_at",
            params![project_id, room.room_id, room.share_token, now],
        )?;
        Ok(())
    })
}

/// Creates and stores the project's scene room. Best effort: on failure the share still
/// succeeds with the legacy room alone, as before scene rooms existed.
pub(crate) async fn create_scene_room(
    db: &Db,
    http: &reqwest::Client,
    project_id: &str,
    relay_url: &str,
    admin_key: Option<&str>,
) -> Option<SceneRoomInvite> {
    let created = async {
        let (room_id, share_token) = create_room(http, relay_url, admin_key).await?;
        let room = SceneRoomInvite {
            room_id,
            share_token,
        };
        store_scene_room(db, project_id, &room)?;
        Ok::<_, SyncError>(room)
    }
    .await;
    match created {
        Ok(room) => Some(room),
        Err(e) => {
            cboard_core::log_error!("cboard-sync: no scene room for project {project_id}: {e}");
            None
        }
    }
}

enum PushResult {
    Ok,
    SocketClosed,
    TooLarge(String),
}

/// Sends the scene changes the relay is not known to have, split below the relay frame cap.
async fn push_local<S>(
    ws: &mut S,
    scene: &SceneStore,
    project: &str,
    relay_vv: &mut VersionVector,
) -> PushResult
where
    S: Sink<Message> + Unpin,
{
    let read = scene
        .read(project, |doc| {
            let vv = doc.oplog_vv();
            if relay_vv.includes_vv(&vv) {
                return Ok(None);
            }
            export_chunked_updates(doc, relay_vv, MAX_UPDATE_PAYLOAD_BYTES)
                .map(|chunks| Some((chunks, vv)))
        })
        .await;
    let (chunks, vv) = match read {
        Ok(Ok(Some(pair))) => pair,
        Ok(Ok(None)) | Err(_) => return PushResult::Ok,
        Ok(Err(SyncError::PayloadTooLarge(msg))) => return PushResult::TooLarge(msg),
        Ok(Err(e)) => {
            cboard_core::log_error!("cboard-sync: scene export failed for project {project}: {e}");
            return PushResult::Ok;
        }
    };
    for chunk in chunks {
        if ws.send(encode_frame(TAG_UPDATE, &chunk)).await.is_err() {
            return PushResult::SocketClosed;
        }
    }
    relay_vv.merge(&vv);
    PushResult::Ok
}

/// Persistent background WebSocket sync loop for a project's scene room.
///
/// Reconnects with exponential backoff. On connect it exchanges version vectors with the relay,
/// so the scene's local backlog is pushed and missing remote updates arrive. Remote updates go
/// through [`SceneStore::import_remote`] (project lock, fork, validate, commit, swap); one that
/// fails validation is dropped and changes nothing. Ephemeral and asset-notify frames are
/// forwarded both ways between the relay and the project's [`SceneHub`], never persisted.
pub async fn run_scene_room_loop(
    scene: Arc<SceneStore>,
    hub: Arc<SceneHub>,
    room: SceneRoomRecord,
    cmd_rx: mpsc::UnboundedReceiver<RoomCmd>,
    shutdown_rx: watch::Receiver<bool>,
    on_scene_changed: Option<SceneChangedFn>,
) {
    run_scene_room_loop_with_errors(
        scene,
        hub,
        room,
        cmd_rx,
        shutdown_rx,
        on_scene_changed,
        None,
    )
    .await;
}

pub(crate) async fn run_scene_room_loop_with_errors(
    scene: Arc<SceneStore>,
    hub: Arc<SceneHub>,
    room: SceneRoomRecord,
    mut cmd_rx: mpsc::UnboundedReceiver<RoomCmd>,
    mut shutdown_rx: watch::Receiver<bool>,
    on_scene_changed: Option<SceneChangedFn>,
    on_error: Option<RoomErrorFn>,
) {
    let project = room.project_id.as_str();
    let hub_id = hub.participant_id();
    let mut backoff = Duration::from_millis(250);
    let max_backoff = Duration::from_secs(30);
    let assets = AssetSync::spawn(
        Arc::clone(scene.db()),
        Arc::clone(&hub),
        room.clone(),
        on_scene_changed.clone(),
    );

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

        let our_vv = match scene.read(project, |doc| doc.oplog_vv()).await {
            Ok(vv) => vv,
            Err(e) => {
                cboard_core::log_error!("cboard-sync: cannot load scene of project {project}: {e}");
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
            tokio::select! {
                _ = shutdown_rx.changed() => break,
                _ = tokio::time::sleep(backoff) => {}
            }
            backoff = (backoff * 2).min(max_backoff);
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
                    assets.scene_changed();
                    if let Some(vv) = relay_vv.as_mut() {
                        match push_local(&mut ws, &scene, project, vv).await {
                            PushResult::Ok => {
                                if let Some(cb) = &on_error {
                                    cb(None);
                                }
                            }
                            PushResult::SocketClosed => break,
                            PushResult::TooLarge(msg) => {
                                cboard_core::log_error!(
                                    "cboard-sync: scene update too large for project {project}: {msg}"
                                );
                                if let Some(cb) = &on_error {
                                    cb(Some(msg));
                                }
                            }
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
                                    backoff = Duration::from_millis(250);
                                    assets.reconnected();
                                    let vv = relay_vv.insert(VersionVector::decode(payload).unwrap_or_default());
                                    match push_local(&mut ws, &scene, project, vv).await {
                                        PushResult::Ok => {
                                            if let Some(cb) = &on_error {
                                                cb(None);
                                            }
                                        }
                                        PushResult::SocketClosed => break,
                                        PushResult::TooLarge(msg) => {
                                            cboard_core::log_error!(
                                                "cboard-sync: scene backlog too large for project {project}: {msg}"
                                            );
                                            if let Some(cb) = &on_error {
                                                cb(Some(msg));
                                            }
                                        }
                                    }
                                }
                                TAG_UPDATE if !payload.is_empty() => {
                                    match scene.import_remote(project, payload).await {
                                        Ok(out) => {
                                            // An empty update is a replay: nothing changed, so no hint.
                                            if !out.update.is_empty() {
                                                assets.scene_changed();
                                                if let Some(cb) = &on_scene_changed {
                                                    cb(project);
                                                }
                                            }
                                            // The relay has what it sent us: never echo it back.
                                            if let (Some(vv), Ok(meta)) = (relay_vv.as_mut(), LoroDoc::decode_import_blob_meta(payload, false)) {
                                                vv.merge(&meta.partial_end_vv);
                                            }
                                            // Stacks laid out after the merge go to the relay at once.
                                            if let Some(vv) = relay_vv.as_mut() {
                                                if let PushResult::SocketClosed = push_local(&mut ws, &scene, project, vv).await {
                                                    break;
                                                }
                                            }
                                        }
                                        Err(e) => cboard_core::log_error!(
                                            "cboard-sync: dropped remote update for project {project}: {e}"
                                        ),
                                    }
                                }
                                TAG_EPHEMERAL | TAG_ASSET_NOTIFY => {
                                    if data[0] == TAG_ASSET_NOTIFY {
                                        if let Ok(notice) = AssetNotify::decode(payload) {
                                            assets.announced(&notice);
                                        }
                                    }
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
        tokio::select! {
            _ = shutdown_rx.changed() => break,
            _ = tokio::time::sleep(backoff) => {}
        }
        backoff = (backoff * 2).min(max_backoff);
    }
}
