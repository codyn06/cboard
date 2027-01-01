//! High-level `SyncManager` orchestrating background sync rooms, share, and join flows.

use crate::{
    chunk::{export_chunked_updates, MAX_UPDATE_PAYLOAD_BYTES},
    client::{
        create_room, delete_room, fetch_missing_blobs_for_project, pull_initial_snapshot,
        push_updates_once, run_room_loop_with_hooks, upload_project_blobs, validate_relay_url,
        BoardChangedFn, InviteUri, RoomCmd, RoomErrorFn, RoomLoopHooks, SceneRoomInvite,
    },
    delete_project_sync,
    doc::{
        apply_pending_archive, capture_project_into_doc, doc_project_id, load_doc,
        project_doc_in_conn, ProjectionOutcome,
    },
    get_project_sync,
    hub::{SceneHub, SceneHubs},
    list_sync_rooms,
    scene_room::{
        create_scene_room, get_scene_room, list_scene_rooms, run_scene_room_loop_with_errors,
        SceneChangedFn, SceneRoomRecord,
    },
    scene_store::SceneStore,
    RoomRecord, SyncError,
};
use cboard_core::seams::{Clock, SystemClock};
use cboard_storage::Db;
use loro::{ExportMode, VersionVector};
use rusqlite::{params, OptionalExtension};
use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
};
use tokio::sync::{mpsc, watch};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RevokeOutcome {
    pub revoked: bool,
    pub remote_revoked: bool,
    pub warning: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RegenerateOutcome {
    pub invite: InviteUri,
    pub updated_at: String,
    pub old_revoked: bool,
    pub warning: Option<String>,
}

struct RoomHandle {
    cmd_tx: mpsc::UnboundedSender<RoomCmd>,
    shutdown_tx: watch::Sender<bool>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RoomErrorSlot {
    Legacy,
    Scene,
}

#[derive(Debug, Default)]
struct ProjectRoomErrors {
    legacy: Option<String>,
    scene: Option<String>,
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
    room_errors: Arc<Mutex<HashMap<String, ProjectRoomErrors>>>,
    project_locks: Mutex<HashMap<String, std::sync::Weak<tokio::sync::Mutex<()>>>>,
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
            http: reqwest::Client::builder()
                .timeout(std::time::Duration::from_secs(15))
                .build()
                .unwrap_or_else(|_| reqwest::Client::new()),
            local_user_id,
            on_board_changed,
            rooms: Mutex::new(HashMap::new()),
            scene: None,
            scene_rooms: Mutex::new(HashMap::new()),
            hubs: SceneHubs::default(),
            on_scene_changed: None,
            room_errors: Arc::new(Mutex::new(HashMap::new())),
            project_locks: Mutex::new(HashMap::new()),
        }
    }

    fn error_callback(&self, project_id: &str, slot: RoomErrorSlot) -> RoomErrorFn {
        let key = project_id.to_ascii_lowercase();
        let errors = Arc::clone(&self.room_errors);
        Arc::new(move |err: Option<String>| {
            let mut map = errors.lock().unwrap_or_else(|p| p.into_inner());
            let entry = map.entry(key.clone()).or_default();
            match slot {
                RoomErrorSlot::Legacy => entry.legacy = err,
                RoomErrorSlot::Scene => entry.scene = err,
            }
            if entry.legacy.is_none() && entry.scene.is_none() {
                map.remove(&key);
            }
        })
    }

    fn project_lock(&self, project_id: &str) -> Arc<tokio::sync::Mutex<()>> {
        let key = project_id.to_ascii_lowercase();
        let mut locks = self.project_locks.lock().unwrap_or_else(|p| p.into_inner());
        locks.retain(|_, v| v.strong_count() > 0);
        if let Some(existing) = locks.get(&key).and_then(std::sync::Weak::upgrade) {
            return existing;
        }
        let lock = Arc::new(tokio::sync::Mutex::new(()));
        locks.insert(key, Arc::downgrade(&lock));
        lock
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
        let on_error = Some(self.error_callback(&room.project_id, RoomErrorSlot::Scene));
        tokio::spawn(run_scene_room_loop_with_errors(
            scene,
            hub,
            room,
            cmd_rx,
            shutdown_rx,
            on_changed,
            on_error,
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
        let hooks = RoomLoopHooks {
            on_board_changed: self.on_board_changed.clone(),
            on_error: Some(self.error_callback(&room.project_id, RoomErrorSlot::Legacy)),
        };
        tokio::spawn(async move {
            run_room_loop_with_hooks(db, http, user_id, room, cmd_rx, shutdown_rx, hooks).await;
        });
    }

    /// Returns the most recent sync error recorded for `project_id`, if any.
    pub fn last_error(&self, project_id: &str) -> Option<String> {
        let key = project_id.to_ascii_lowercase();
        self.room_errors
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .get(&key)
            .and_then(|e| e.legacy.clone().or_else(|| e.scene.clone()))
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
        self.room_errors
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .remove(&key);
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
        let project_id = project_id.to_ascii_lowercase();
        let _guard = self.project_lock(&project_id).lock_owned().await;
        let invite = share_project(&self.db, &project_id, relay_url, admin_key).await?;
        if let Some(room) = get_project_sync(&self.db, &project_id)? {
            self.spawn_room(room);
        }
        self.spawn_scene_room_of(&project_id)?;
        Ok(invite)
    }

    /// Joins a shared project via invite URI, projects it into local SQLite, spawns background
    /// sync, and returns the joined `project_id`.
    pub async fn join(&self, invite_uri: &str) -> Result<String, SyncError> {
        let invite = InviteUri::parse(invite_uri)?;
        let initial_bytes =
            pull_initial_snapshot(&invite.relay_url, &invite.room_id, &invite.share_token).await?;
        if initial_bytes.is_empty() {
            return Err(SyncError::Protocol(
                "relay room has no snapshot yet; share the project first".into(),
            ));
        }

        let peer_id = random_peer_id()?;
        let doc = load_doc(&initial_bytes, peer_id)?;
        let project_id = doc_project_id(&doc)?;

        let _guard = self.project_lock(&project_id).lock_owned().await;
        let project_id = finish_join_project(
            &self.db,
            &self.http,
            &invite,
            peer_id,
            &doc,
            &self.local_user_id,
        )
        .await?;
        if let Some(room) = get_project_sync(&self.db, &project_id)? {
            self.spawn_room(room);
        }
        self.spawn_scene_room_of(&project_id)?;
        Ok(project_id)
    }

    fn ensure_project_exists(&self, project_id: &str) -> Result<(), SyncError> {
        let exists: bool = self.db.writer().query_row(
            "SELECT EXISTS (SELECT 1 FROM projects WHERE id = ?1)",
            [project_id],
            |r| r.get(0),
        )?;
        if !exists {
            return Err(SyncError::NotFound(format!("project {project_id}")));
        }
        Ok(())
    }

    /// Revokes sync sharing for `project_id`: stops local sync loops, attempts remote room
    /// deletion on the relay, and removes local sync room rows.
    pub async fn revoke(&self, project_id: &str) -> Result<RevokeOutcome, SyncError> {
        let project_id = project_id.to_ascii_lowercase();
        let _guard = self.project_lock(&project_id).lock_owned().await;
        self.ensure_project_exists(&project_id)?;

        let Some(existing) = get_project_sync(&self.db, &project_id)? else {
            return Ok(RevokeOutcome {
                revoked: false,
                remote_revoked: false,
                warning: None,
            });
        };

        self.stop_room(&project_id);

        let mut warnings = Vec::new();
        let mut remote_revoked = true;
        if let Some(scene_room) = &existing.scene_room {
            let (leg_res, scene_res) = tokio::join!(
                delete_room(
                    &self.http,
                    &existing.relay_url,
                    &existing.room_id,
                    &existing.share_token,
                ),
                delete_room(
                    &self.http,
                    &existing.relay_url,
                    &scene_room.room_id,
                    &scene_room.share_token,
                ),
            );
            if let Err(e) = leg_res {
                remote_revoked = false;
                warnings.push(format!("legacy room: {e}"));
            }
            if let Err(e) = scene_res {
                remote_revoked = false;
                warnings.push(format!("scene room: {e}"));
            }
        } else if let Err(e) = delete_room(
            &self.http,
            &existing.relay_url,
            &existing.room_id,
            &existing.share_token,
        )
        .await
        {
            remote_revoked = false;
            warnings.push(format!("legacy room: {e}"));
        }

        delete_project_sync(&self.db, &project_id)?;

        let warning = if warnings.is_empty() {
            None
        } else {
            Some(format!(
                "Local sync link removed, but relay revocation failed ({})",
                warnings.join("; ")
            ))
        };

        Ok(RevokeOutcome {
            revoked: true,
            remote_revoked,
            warning,
        })
    }

    /// Rotates relay rooms using create-before-revoke so any failure preserves existing sync links.
    pub async fn regenerate(
        &self,
        project_id: &str,
        relay_url: Option<&str>,
        admin_key: Option<&str>,
    ) -> Result<RegenerateOutcome, SyncError> {
        let project_id = project_id.to_ascii_lowercase();
        let _guard = self.project_lock(&project_id).lock_owned().await;
        self.ensure_project_exists(&project_id)?;

        let existing = get_project_sync(&self.db, &project_id)?;
        let target_relay = match relay_url.map(str::trim).filter(|s| !s.is_empty()) {
            Some(u) => validate_relay_url(u)?,
            None => match &existing {
                Some(old) => validate_relay_url(&old.relay_url)?,
                None => {
                    return Err(SyncError::InvalidInvite("relay_url is required".into()));
                }
            },
        };

        let peer_id = random_peer_id()?;
        let doc = load_doc(&[], peer_id)?;
        {
            let conn = self.db.writer();
            capture_project_into_doc(&conn, &project_id, &doc)?;
        }
        let chunks = export_chunked_updates(&doc, &VersionVector::new(), MAX_UPDATE_PAYLOAD_BYTES)?;

        let (room_id, share_token) = create_room(&self.http, &target_relay, admin_key).await?;
        struct CommittedRoom {
            scene_room: Option<SceneRoomInvite>,
            snapshot: Vec<u8>,
            vv: Vec<u8>,
            updated_at: String,
        }
        let commit_res: Result<CommittedRoom, SyncError> = async {
            let snapshot = doc
                .export(ExportMode::Snapshot)
                .map_err(|e| SyncError::Loro(format!("{e:?}")))?;
            let expected_vv = doc.oplog_vv();
            let vv = expected_vv.encode();

            push_updates_once(
                &target_relay,
                &room_id,
                &share_token,
                chunks,
                &expected_vv,
            )
            .await?;

            let mut uploaded = std::collections::HashSet::new();
            upload_project_blobs(
                Arc::clone(&self.db),
                &self.http,
                &project_id,
                &target_relay,
                &room_id,
                &share_token,
                &mut uploaded,
            )
            .await?;

            let scene_room = match create_room(&self.http, &target_relay, admin_key).await {
                Ok((scene_room_id, scene_share_token)) => Some(SceneRoomInvite {
                    room_id: scene_room_id,
                    share_token: scene_share_token,
                }),
                Err(e) => {
                    if existing
                        .as_ref()
                        .and_then(|e| e.scene_room.as_ref())
                        .is_some()
                    {
                        return Err(e);
                    }
                    cboard_core::log_error!("cboard-sync: no scene room for project {project_id}: {e}");
                    None
                }
            };

            let now = SystemClock.now().to_string();
            if let Err(e) = self.db.write(|conn| -> Result<(), SyncError> {
                conn.execute(
                    "INSERT OR REPLACE INTO project_sync_rooms
                       (project_id, room_id, relay_url, share_token, peer_id, loro_snapshot, last_synced_vv, updated_at)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
                    params![
                        project_id,
                        room_id,
                        target_relay,
                        share_token,
                        peer_id as i64,
                        snapshot,
                        vv,
                        now
                    ],
                )?;
                if let Some(sr) = &scene_room {
                    conn.execute(
                        "INSERT INTO project_scene_rooms(project_id, room_id, share_token, updated_at)
                         VALUES (?1, ?2, ?3, ?4)
                         ON CONFLICT(project_id) DO UPDATE SET
                           room_id = excluded.room_id, share_token = excluded.share_token,
                           updated_at = excluded.updated_at",
                        params![project_id, sr.room_id, sr.share_token, now],
                    )?;
                } else {
                    conn.execute(
                        "DELETE FROM project_scene_rooms WHERE project_id = ?1",
                        [&project_id],
                    )?;
                }
                Ok(())
            }) {
                if let Some(sr) = &scene_room {
                    let _ =
                        delete_room(&self.http, &target_relay, &sr.room_id, &sr.share_token).await;
                }
                return Err(e);
            }

            Ok(CommittedRoom {
                scene_room,
                snapshot,
                vv,
                updated_at: now,
            })
        }
        .await;

        let CommittedRoom {
            scene_room,
            snapshot,
            vv,
            updated_at,
        } = match commit_res {
            Ok(committed) => committed,
            Err(e) => {
                let _ = delete_room(&self.http, &target_relay, &room_id, &share_token).await;
                return Err(e);
            }
        };

        self.spawn_room(RoomRecord {
            project_id: project_id.clone(),
            room_id: room_id.clone(),
            relay_url: target_relay.clone(),
            share_token: share_token.clone(),
            peer_id: peer_id as i64,
            loro_snapshot: snapshot,
            last_synced_vv: vv,
            updated_at: updated_at.clone(),
            scene_room: scene_room.clone(),
        });
        if let Some(sr) = &scene_room {
            self.spawn_scene_room(SceneRoomRecord {
                project_id: project_id.clone(),
                relay_url: target_relay.clone(),
                room_id: sr.room_id.clone(),
                share_token: sr.share_token.clone(),
            });
        } else {
            let mut rooms = self.scene_rooms.lock().unwrap_or_else(|p| p.into_inner());
            if let Some(handle) = rooms.remove(&project_id) {
                let _ = handle.shutdown_tx.send(true);
            }
        }

        let mut old_revoked = existing.is_some();
        let mut warnings = Vec::new();
        if let Some(old) = existing {
            if let Some(old_scene) = old.scene_room {
                let (leg_res, scene_res) = tokio::join!(
                    delete_room(&self.http, &old.relay_url, &old.room_id, &old.share_token),
                    delete_room(
                        &self.http,
                        &old.relay_url,
                        &old_scene.room_id,
                        &old_scene.share_token,
                    ),
                );
                if let Err(e) = leg_res {
                    old_revoked = false;
                    warnings.push(format!("legacy room: {e}"));
                }
                if let Err(e) = scene_res {
                    old_revoked = false;
                    warnings.push(format!("scene room: {e}"));
                }
            } else if let Err(e) =
                delete_room(&self.http, &old.relay_url, &old.room_id, &old.share_token).await
            {
                old_revoked = false;
                warnings.push(format!("legacy room: {e}"));
            }
        }
        let warning = if warnings.is_empty() {
            None
        } else {
            Some(format!(
                "New share link created, but revoking old relay room failed ({})",
                warnings.join("; ")
            ))
        };

        Ok(RegenerateOutcome {
            invite: InviteUri {
                relay_url: target_relay,
                room_id,
                share_token,
                scene_room,
            },
            updated_at,
            old_revoked,
            warning,
        })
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
    let relay_url = validate_relay_url(relay_url)?;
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
    let chunks = export_chunked_updates(&doc, &VersionVector::new(), MAX_UPDATE_PAYLOAD_BYTES)?;

    let (room_id, share_token) = create_room(&http, &relay_url, admin_key).await?;
    let snapshot = doc
        .export(ExportMode::Snapshot)
        .map_err(|e| SyncError::Loro(format!("{e:?}")))?;
    let expected_vv = doc.oplog_vv();
    let vv = expected_vv.encode();

    push_updates_once(&relay_url, &room_id, &share_token, chunks, &expected_vv).await?;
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

async fn finish_join_project(
    db: &Db,
    http: &reqwest::Client,
    invite: &InviteUri,
    peer_id: u64,
    doc: &loro::LoroDoc,
    local_user_id: &str,
) -> Result<String, SyncError> {
    let project_id = doc_project_id(doc)?.to_ascii_lowercase();
    let snapshot = doc
        .export(ExportMode::Snapshot)
        .map_err(|e| SyncError::Loro(format!("{e:?}")))?;
    let vv = doc.oplog_vv().encode();
    let now = SystemClock.now().to_string();

    // Atomically refuse taking over an existing project not already linked to this exact room,
    // project the doc confined to `project_id`, and persist the room link in one transaction.
    let outcome = db.write(|conn| -> Result<ProjectionOutcome, SyncError> {
        let project_exists: bool = conn.query_row(
            "SELECT EXISTS (SELECT 1 FROM projects WHERE id = ?1)",
            [&project_id],
            |r| r.get(0),
        )?;
        if project_exists {
            let linked: Option<(String, String)> = conn
                .query_row(
                    "SELECT relay_url, room_id FROM project_sync_rooms WHERE project_id = ?1",
                    [&project_id],
                    |r| Ok((r.get(0)?, r.get(1)?)),
                )
                .optional()?;
            match linked {
                Some((ref relay, ref room))
                    if relay == &invite.relay_url && room == &invite.room_id => {}
                _ => {
                    return Err(SyncError::Conflict(format!(
                        "project {project_id} already exists locally and is not linked to this room"
                    )));
                }
            }
        }
        let outcome = project_doc_in_conn(conn, doc, Some(&project_id), local_user_id)?;
        conn.execute(
            "INSERT INTO project_sync_rooms
               (project_id, room_id, relay_url, share_token, peer_id, loro_snapshot, last_synced_vv, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)
             ON CONFLICT(project_id) DO UPDATE SET
               share_token = excluded.share_token,
               peer_id = excluded.peer_id,
               loro_snapshot = excluded.loro_snapshot,
               last_synced_vv = excluded.last_synced_vv,
               updated_at = excluded.updated_at
             WHERE project_sync_rooms.room_id = excluded.room_id
               AND project_sync_rooms.relay_url = excluded.relay_url",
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
        if let Some(scene_room) = &invite.scene_room {
            conn.execute(
                "INSERT INTO project_scene_rooms(project_id, room_id, share_token, updated_at)
                 VALUES (?1, ?2, ?3, ?4)
                 ON CONFLICT(project_id) DO UPDATE SET
                   room_id = excluded.room_id, share_token = excluded.share_token,
                   updated_at = excluded.updated_at",
                params![outcome.project_id, scene_room.room_id, scene_room.share_token, now],
            )?;
        }
        Ok(outcome)
    })?;

    if !outcome.missing_blobs.is_empty() {
        fetch_missing_blobs_for_project(
            db,
            http,
            &outcome.project_id,
            &invite.relay_url,
            &invite.room_id,
            &invite.share_token,
            &outcome.missing_blobs,
        )
        .await;
    }
    apply_pending_archive(db, &outcome)?;

    Ok(outcome.project_id)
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
    finish_join_project(db, &http, &invite, peer_id, &doc, local_user_id).await
}
