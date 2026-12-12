//! High-level `SyncManager` orchestrating background sync rooms, share, and join flows.

use crate::{
    client::{
        create_room, fetch_missing_blobs, pull_initial_snapshot, push_update_once, run_room_loop,
        upload_project_blobs, BoardChangedFn, InviteUri, RoomCmd,
    },
    doc::{apply_pending_archive, capture_project_into_doc, load_doc, project_doc_to_sqlite},
    get_project_sync,
    hub::{SceneHub, SceneHubs},
    list_sync_rooms,
    scene_room::{
        create_scene_room, get_scene_room, list_scene_rooms, run_scene_room_loop, store_scene_room,
        SceneChangedFn, SceneRoomRecord,
    },
    scene_store::SceneStore,
    RoomRecord, SyncError,
};
use cboard_core::seams::{Clock, SystemClock};
use cboard_storage::Db;
use loro::ExportMode;
use rusqlite::params;
use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
};
use tokio::sync::{mpsc, watch};

struct RoomHandle {
    cmd_tx: mpsc::UnboundedSender<RoomCmd>,
    shutdown_tx: watch::Sender<bool>,
}

pub struct SyncManager {
    db: Arc<Db>,
    http: reqwest::Client,
    local_user_id: String,
    on_board_changed: Option<BoardChangedFn>,
    rooms: Mutex<HashMap<String, RoomHandle>>,
    /// Scene room loops run only when a `SceneStore` is attached ([`Self::with_scene`]).
    scene: Option<Arc<SceneStore>>,
    scene_rooms: Mutex<HashMap<String, RoomHandle>>,
    hubs: SceneHubs,
    on_scene_changed: Option<SceneChangedFn>,
}

/// Registers a new loop for `project_id` in `rooms`, stopping any previous one.
fn replace_handle(
    rooms: &Mutex<HashMap<String, RoomHandle>>,
    project_id: &str,
) -> (mpsc::UnboundedReceiver<RoomCmd>, watch::Receiver<bool>) {
    let (cmd_tx, cmd_rx) = mpsc::unbounded_channel();
    let (shutdown_tx, shutdown_rx) = watch::channel(false);
    let mut rooms = rooms.lock().unwrap_or_else(|p| p.into_inner());
    if let Some(old) = rooms.insert(
        project_id.to_owned(),
        RoomHandle {
            cmd_tx,
            shutdown_tx,
        },
    ) {
        let _ = old.shutdown_tx.send(true);
    }
    (cmd_rx, shutdown_rx)
}

fn send_cmd(rooms: &Mutex<HashMap<String, RoomHandle>>, project_id: &str) {
    let key = project_id.to_ascii_lowercase();
    let rooms = rooms.lock().unwrap_or_else(|p| p.into_inner());
    if let Some(handle) = rooms.get(&key) {
        let _ = handle.cmd_tx.send(RoomCmd::NotifyLocal);
    }
}

fn random_peer_id() -> Result<u64, SyncError> {
    let mut b = [0u8; 8];
    getrandom::fill(&mut b).map_err(|e| SyncError::Protocol(format!("randomness error: {e}")))?;
    // Keep positive i64 range for SQLite INTEGER storage.
    let v = u64::from_le_bytes(b) & 0x7fff_ffff_ffff_ffff;
    Ok(v.max(1))
}

impl SyncManager {
    pub fn new(
        db: Arc<Db>,
        local_user_id: String,
        on_board_changed: Option<BoardChangedFn>,
    ) -> Self {
        Self {
            db,
            http: reqwest::Client::new(),
            local_user_id,
            on_board_changed,
            rooms: Mutex::new(HashMap::new()),
            scene: None,
            scene_rooms: Mutex::new(HashMap::new()),
            hubs: SceneHubs::default(),
            on_scene_changed: None,
        }
    }

    /// Enables scene room sync through `scene` (the same store the app writes to).
    pub fn with_scene(mut self, scene: Arc<SceneStore>) -> Self {
        self.scene = Some(scene);
        self
    }

    /// Calls `cb` with the project id whenever a scene room imports a remote update that changed
    /// the scene. Set before rooms start so restored rooms have it too.
    pub fn with_scene_changed(mut self, cb: SceneChangedFn) -> Self {
        self.on_scene_changed = Some(cb);
        self
    }

    /// The project's ephemeral frame hub, created on first use. Works with or without a room.
    pub fn scene_hub(&self, project_id: &str) -> Arc<SceneHub> {
        self.hubs.get(project_id)
    }

    /// Starts the scene room loop for `room` (no-op without a `SceneStore`).
    pub fn spawn_scene_room(&self, room: SceneRoomRecord) {
        let Some(scene) = self.scene.clone() else {
            return;
        };
        let (cmd_rx, shutdown_rx) = replace_handle(&self.scene_rooms, &room.project_id);
        let hub = self.hubs.get(&room.project_id);
        let on_changed = self.on_scene_changed.clone();
        tokio::spawn(run_scene_room_loop(
            scene,
            hub,
            room,
            cmd_rx,
            shutdown_rx,
            on_changed,
        ));
    }

    /// Signals the scene room loop for `project_id` to push local scene changes.
    pub fn notify_scene_change(&self, project_id: &str) {
        send_cmd(&self.scene_rooms, project_id);
    }

    fn spawn_scene_room_of(&self, project_id: &str) -> Result<(), SyncError> {
        if let Some(room) = get_scene_room(&self.db, project_id)? {
            self.spawn_scene_room(room);
        }
        Ok(())
    }

    /// Spawns background sync tasks for every room stored in `project_sync_rooms`.
    pub fn start_all(&self) {
        let Ok(records) = list_sync_rooms(&self.db) else {
            return;
        };
        for record in records {
            self.spawn_room(record);
        }
        if self.scene.is_some() {
            for room in list_scene_rooms(&self.db).unwrap_or_default() {
                self.spawn_scene_room(room);
            }
        }
    }

    pub fn spawn_room(&self, room: RoomRecord) {
        let mut rooms = self.rooms.lock().unwrap_or_else(|p| p.into_inner());
        // Shut down any stale loop for this project (e.g. after re-join) before replacing it.
        if let Some(old) = rooms.remove(&room.project_id) {
            let _ = old.shutdown_tx.send(true);
        }
        let (cmd_tx, cmd_rx) = mpsc::unbounded_channel();
        let (shutdown_tx, shutdown_rx) = watch::channel(false);
        let project_id = room.project_id.clone();
        rooms.insert(
            project_id,
            RoomHandle {
                cmd_tx,
                shutdown_tx,
            },
        );
        drop(rooms);

        let db = Arc::clone(&self.db);
        let http = self.http.clone();
        let user_id = self.local_user_id.clone();
        let cb = self.on_board_changed.clone();
        tokio::spawn(async move {
            run_room_loop(db, http, user_id, room, cmd_rx, shutdown_rx, cb).await;
        });
    }

    /// Signals the background sync task for `project_id` to capture local SQLite changes and push.
    pub fn notify_local_change(&self, project_id: &str) {
        let key = project_id.to_ascii_lowercase();
        let rooms = self.rooms.lock().unwrap_or_else(|p| p.into_inner());
        if let Some(handle) = rooms.get(&key) {
            let _ = handle.cmd_tx.send(RoomCmd::NotifyLocal);
        }
    }

    /// Stops and removes any active background sync task for `project_id` (e.g. on project delete).
    pub fn stop_room(&self, project_id: &str) {
        let key = project_id.to_ascii_lowercase();
        for rooms in [&self.rooms, &self.scene_rooms] {
            let mut rooms = rooms.lock().unwrap_or_else(|p| p.into_inner());
            if let Some(handle) = rooms.remove(&key) {
                let _ = handle.shutdown_tx.send(true);
            }
        }
    }

    /// Stops all active background room loops cleanly.
    pub fn shutdown(&self) {
        for rooms in [&self.rooms, &self.scene_rooms] {
            let mut rooms = rooms.lock().unwrap_or_else(|p| p.into_inner());
            for (_, handle) in rooms.drain() {
                let _ = handle.shutdown_tx.send(true);
            }
        }
    }

    /// Shares a local project onto `relay_url`, persists the room link, spawns background sync,
    /// and returns the `cboard://join?...` invite URI.
    pub async fn share(
        &self,
        project_id: &str,
        relay_url: &str,
        admin_key: Option<&str>,
    ) -> Result<InviteUri, SyncError> {
        let invite = share_project(&self.db, project_id, relay_url, admin_key).await?;
        let project_id = project_id.to_ascii_lowercase();
        if let Some(room) = get_project_sync(&self.db, &project_id)? {
            self.spawn_room(room);
        }
        self.spawn_scene_room_of(&project_id)?;
        Ok(invite)
    }

    /// Joins a shared project via invite URI, projects it into local SQLite, spawns background
    /// sync, and returns the joined `project_id`.
    pub async fn join(&self, invite_uri: &str) -> Result<String, SyncError> {
        let project_id = join_project(&self.db, invite_uri, &self.local_user_id).await?;
        if let Some(room) = get_project_sync(&self.db, &project_id)? {
            self.spawn_room(room);
        }
        self.spawn_scene_room_of(&project_id)?;
        Ok(project_id)
    }
}

/// Standalone share flow (callable from both CLI and server).
pub async fn share_project(
    db: &Arc<Db>,
    project_id: &str,
    relay_url: &str,
    admin_key: Option<&str>,
) -> Result<InviteUri, SyncError> {
    let project_id = project_id.to_ascii_lowercase();
    let relay_url = relay_url.trim_end_matches('/').to_owned();
    let http = reqwest::Client::new();

    if let Some(existing) = get_project_sync(db, &project_id)? {
        // Shared before scene rooms existed: the scene room is created now, and only invites
        // issued from here on carry it.
        let scene_room = match existing.scene_room {
            Some(s) => Some(s),
            None => create_scene_room(db, &http, &project_id, &existing.relay_url, admin_key).await,
        };
        return Ok(InviteUri {
            relay_url: existing.relay_url,
            room_id: existing.room_id,
            share_token: existing.share_token,
            scene_room,
        });
    }

    let peer_id = random_peer_id()?;
    let doc = load_doc(&[], peer_id)?;
    {
        let conn = db.writer();
        capture_project_into_doc(&conn, &project_id, &doc)?;
    }

    let (room_id, share_token) = create_room(&http, &relay_url, admin_key).await?;
    let snapshot = doc
        .export(ExportMode::Snapshot)
        .map_err(|e| SyncError::Loro(format!("{e:?}")))?;
    let expected_vv = doc.oplog_vv();
    let vv = expected_vv.encode();

    push_update_once(
        &relay_url,
        &room_id,
        &share_token,
        snapshot.clone(),
        &expected_vv,
    )
    .await?;
    let mut uploaded = std::collections::HashSet::new();
    upload_project_blobs(
        Arc::clone(db),
        &http,
        &project_id,
        &relay_url,
        &room_id,
        &share_token,
        &mut uploaded,
    )
    .await?;

    let now = SystemClock.now().to_string();
    db.write(|conn| -> Result<(), SyncError> {
        conn.execute(
            "INSERT INTO project_sync_rooms
               (project_id, room_id, relay_url, share_token, peer_id, loro_snapshot, last_synced_vv, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
            params![
                project_id,
                room_id,
                relay_url,
                share_token,
                peer_id as i64,
                snapshot,
                vv,
                now
            ],
        )?;
        Ok(())
    })?;

    let scene_room = create_scene_room(db, &http, &project_id, &relay_url, admin_key).await;
    Ok(InviteUri {
        relay_url,
        room_id,
        share_token,
        scene_room,
    })
}

/// Standalone join flow (callable from both CLI and server).
pub async fn join_project(
    db: &Db,
    invite_uri: &str,
    local_user_id: &str,
) -> Result<String, SyncError> {
    let invite = InviteUri::parse(invite_uri)?;
    let http = reqwest::Client::new();
    let initial_bytes =
        pull_initial_snapshot(&invite.relay_url, &invite.room_id, &invite.share_token).await?;
    if initial_bytes.is_empty() {
        return Err(SyncError::Protocol(
            "relay room has no snapshot yet; share the project first".into(),
        ));
    }

    let peer_id = random_peer_id()?;
    let doc = load_doc(&initial_bytes, peer_id)?;
    let outcome = project_doc_to_sqlite(db, &doc, local_user_id)?;
    if !outcome.missing_blobs.is_empty() {
        fetch_missing_blobs(
            db,
            &http,
            &invite.relay_url,
            &invite.room_id,
            &invite.share_token,
            &outcome.missing_blobs,
        )
        .await;
    }
    apply_pending_archive(db, &outcome)?;

    let snapshot = doc
        .export(ExportMode::Snapshot)
        .map_err(|e| SyncError::Loro(format!("{e:?}")))?;
    let vv = doc.oplog_vv().encode();
    let now = SystemClock.now().to_string();

    db.write(|conn| -> Result<(), SyncError> {
        conn.execute(
            "INSERT OR REPLACE INTO project_sync_rooms
               (project_id, room_id, relay_url, share_token, peer_id, loro_snapshot, last_synced_vv, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
            params![
                outcome.project_id,
                invite.room_id,
                invite.relay_url,
                invite.share_token,
                peer_id as i64,
                snapshot,
                vv,
                now
            ],
        )?;
        Ok(())
    })?;
    if let Some(scene_room) = &invite.scene_room {
        store_scene_room(db, &outcome.project_id, scene_room)?;
    }

    Ok(outcome.project_id)
}
