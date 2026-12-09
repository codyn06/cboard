//! High-level `SyncManager` orchestrating background sync rooms, share, and join flows.

use crate::{
    client::{
        create_room, pull_initial_snapshot, push_update_once, run_room_loop, InviteUri, RoomCmd,
    },
    get_project_sync,
    hub::{SceneHub, SceneHubs},
    list_sync_rooms,
    scene::only_scene_roots,
    scene_store::SceneStore,
    RoomRecord, SyncError,
};
use cboard_core::seams::{Clock, SystemClock};
use cboard_storage::Db;
use loro::{ExportMode, LoroDoc};
use rusqlite::{params, OptionalExtension};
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
    scene: Arc<SceneStore>,
    hubs: SceneHubs,
    local_user_id: String,
    rooms: Mutex<HashMap<String, RoomHandle>>,
}

fn random_peer_id() -> Result<u64, SyncError> {
    let mut b = [0u8; 8];
    getrandom::fill(&mut b).map_err(|e| SyncError::Protocol(format!("randomness error: {e}")))?;
    // Keep positive i64 range for SQLite INTEGER storage.
    let v = u64::from_le_bytes(b) & 0x7fff_ffff_ffff_ffff;
    Ok(v.max(1))
}

impl SyncManager {
    pub fn new(db: Arc<Db>, scene: Arc<SceneStore>, local_user_id: String) -> Self {
        Self {
            db,
            scene,
            hubs: SceneHubs::default(),
            local_user_id,
            rooms: Mutex::new(HashMap::new()),
        }
    }

    /// The project's ephemeral frame hub, created on first use. Works with or without a room.
    pub fn scene_hub(&self, project_id: &str) -> Arc<SceneHub> {
        self.hubs.get(project_id)
    }

    /// Spawns background sync tasks for every scene room in `project_sync_rooms`. Legacy rooms
    /// stay idle until the project is re-shared.
    pub fn start_all(&self) {
        let Ok(records) = list_sync_rooms(&self.db) else {
            return;
        };
        for record in records {
            self.spawn_room(record);
        }
    }

    /// Starts the room's sync loop; a legacy room is ignored.
    pub fn spawn_room(&self, room: RoomRecord) {
        if !room.is_scene() {
            return;
        }
        let mut rooms = self.rooms.lock().unwrap_or_else(|p| p.into_inner());
        // Shut down any stale loop for this project (e.g. after re-join) before replacing it.
        if let Some(old) = rooms.remove(&room.project_id) {
            let _ = old.shutdown_tx.send(true);
        }
        let (cmd_tx, cmd_rx) = mpsc::unbounded_channel();
        let (shutdown_tx, shutdown_rx) = watch::channel(false);
        rooms.insert(
            room.project_id.clone(),
            RoomHandle {
                cmd_tx,
                shutdown_tx,
            },
        );
        drop(rooms);

        let scene = Arc::clone(&self.scene);
        let hub = self.hubs.get(&room.project_id);
        tokio::spawn(run_room_loop(scene, hub, room, cmd_rx, shutdown_rx));
    }

    /// Signals the background sync task for `project_id` to push local scene changes.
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
        let mut rooms = self.rooms.lock().unwrap_or_else(|p| p.into_inner());
        if let Some(handle) = rooms.remove(&key) {
            let _ = handle.shutdown_tx.send(true);
        }
    }

    /// Stops all active background room loops cleanly.
    pub fn shutdown(&self) {
        let mut rooms = self.rooms.lock().unwrap_or_else(|p| p.into_inner());
        for (_, handle) in rooms.drain() {
            let _ = handle.shutdown_tx.send(true);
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
        let invite = share_project(&self.db, &self.scene, project_id, relay_url, admin_key).await?;
        if let Some(room) = get_project_sync(&self.db, &project_id.to_ascii_lowercase())? {
            self.spawn_room(room);
        }
        Ok(invite)
    }

    /// Joins a shared project via invite URI, imports its scene, spawns background sync, and
    /// returns the joined `project_id`.
    pub async fn join(&self, invite_uri: &str) -> Result<String, SyncError> {
        let project_id =
            join_project(&self.db, &self.scene, invite_uri, &self.local_user_id).await?;
        if let Some(room) = get_project_sync(&self.db, &project_id)? {
            self.spawn_room(room);
        }
        Ok(project_id)
    }
}

/// Links `project_id` to a scene room. On conflict the old link (a legacy room being
/// re-shared) is replaced; its `loro_snapshot` is left as it was.
fn upsert_scene_room(
    db: &Db,
    project_id: &str,
    invite: &InviteUri,
    vv: &[u8],
) -> Result<(), SyncError> {
    let peer_id = random_peer_id()?;
    let now = SystemClock.now().to_string();
    db.write(|conn| -> Result<(), SyncError> {
        conn.execute(
            "INSERT INTO project_sync_rooms
               (project_id, room_id, relay_url, share_token, peer_id, loro_snapshot, last_synced_vv, updated_at, doc_kind)
             VALUES (?1, ?2, ?3, ?4, ?5, X'', ?6, ?7, 'scene')
             ON CONFLICT(project_id) DO UPDATE SET
               room_id = excluded.room_id, relay_url = excluded.relay_url,
               share_token = excluded.share_token, peer_id = excluded.peer_id,
               last_synced_vv = excluded.last_synced_vv, updated_at = excluded.updated_at,
               doc_kind = 'scene'",
            params![
                project_id,
                invite.room_id,
                invite.relay_url,
                invite.share_token,
                peer_id as i64,
                vv,
                now
            ],
        )?;
        Ok(())
    })
}

/// Standalone share flow (callable from both CLI and server). A project already linked to a
/// scene room returns that room's invite; a legacy link is replaced by a new scene room.
pub async fn share_project(
    db: &Arc<Db>,
    scene: &SceneStore,
    project_id: &str,
    relay_url: &str,
    admin_key: Option<&str>,
) -> Result<InviteUri, SyncError> {
    let project_id = project_id.to_ascii_lowercase();
    let relay_url = relay_url.trim_end_matches('/').to_owned();

    if let Some(existing) = get_project_sync(db, &project_id)? {
        if existing.is_scene() {
            return InviteUri::parse(&existing.invite_uri());
        }
    }
    let title: String = db
        .writer()
        .query_row(
            "SELECT title FROM projects WHERE id = ?1",
            [&project_id],
            |r| r.get(0),
        )
        .optional()?
        .ok_or_else(|| SyncError::NotFound("project not found".into()))?;

    let (snapshot, vv) = scene
        .read(&project_id, |doc| {
            (doc.export(ExportMode::Snapshot), doc.oplog_vv())
        })
        .await?;
    let snapshot = snapshot.map_err(|e| SyncError::Loro(format!("{e:?}")))?;

    let http = reqwest::Client::new();
    let (room_id, share_token) = create_room(&http, &relay_url, admin_key).await?;
    // An empty scene has nothing for the relay to store; the room starts empty.
    if !vv.is_empty() {
        push_update_once(&relay_url, &room_id, &share_token, snapshot, &vv).await?;
    }

    let invite = InviteUri {
        relay_url,
        room_id,
        share_token,
        project_id: Some(project_id.clone()),
        title: Some(title),
    };
    upsert_scene_room(db, &project_id, &invite, &vv.encode())?;
    Ok(invite)
}

fn valid_project_id(id: &str) -> bool {
    (1..=64).contains(&id.len()) && id.bytes().all(|b| b.is_ascii_hexdigit() || b == b'-')
}

/// Standalone join flow (callable from both CLI and server): pulls the room's scene, creates
/// the project locally when missing, and imports the scene through `SceneStore`.
pub async fn join_project(
    db: &Db,
    scene: &SceneStore,
    invite_uri: &str,
    local_user_id: &str,
) -> Result<String, SyncError> {
    let invite = InviteUri::parse(invite_uri)?;
    let project_id = invite
        .project_id
        .clone()
        .filter(|p| valid_project_id(p))
        .ok_or_else(|| {
            SyncError::InvalidInvite(
                "this invite is from an older cboard share; ask the owner to re-share the project"
                    .into(),
            )
        })?;
    let initial_bytes =
        pull_initial_snapshot(&invite.relay_url, &invite.room_id, &invite.share_token).await?;
    if !initial_bytes.is_empty() {
        let probe = LoroDoc::new();
        probe
            .import(&initial_bytes)
            .map_err(|e| SyncError::Loro(format!("{e:?}")))?;
        if !only_scene_roots(&probe) {
            return Err(SyncError::Protocol(
                "the room does not hold a scene document; ask the owner to re-share the project"
                    .into(),
            ));
        }
    }

    let title = invite
        .title
        .as_deref()
        .map(str::trim)
        .filter(|t| (1..=200).contains(&t.chars().count()))
        .unwrap_or("Shared project");
    db.write(|conn| -> Result<(), SyncError> {
        conn.execute(
            "INSERT OR IGNORE INTO projects(id, title, visibility, owner_id) VALUES (?1, ?2, 'private', ?3)",
            params![project_id, title, local_user_id],
        )?;
        conn.execute(
            "INSERT OR IGNORE INTO project_members(project_id, user_id, role) VALUES (?1, ?2, 'owner')",
            params![project_id, local_user_id],
        )?;
        Ok(())
    })?;
    let vv = if initial_bytes.is_empty() {
        Vec::new()
    } else {
        scene.import_remote(&project_id, &initial_bytes).await?;
        scene
            .read(&project_id, |doc| doc.oplog_vv().encode())
            .await?
    };
    upsert_scene_room(db, &project_id, &invite, &vv)?;
    Ok(project_id)
}
