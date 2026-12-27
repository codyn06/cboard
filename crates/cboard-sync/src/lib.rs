//! Local-first Loro CRDT sync engine for cboard projects.

mod assets;
pub mod chunk;
pub mod client;
pub mod doc;
pub mod hub;
pub mod manager;
pub mod scene;
pub mod scene_room;
pub mod scene_store;

pub use client::{BoardChangedFn, InviteUri, SceneRoomInvite};
pub use hub::{SceneHub, SceneHubs};
pub use manager::{join_project, share_project, RegenerateOutcome, RevokeOutcome, SyncManager};

use cboard_storage::{Db, DbError};
use rusqlite::OptionalExtension;
use thiserror::Error;

#[derive(Debug, Error)]
pub enum SyncError {
    #[error("database error: {0}")]
    Db(#[from] DbError),
    #[error("sqlite error: {0}")]
    Sql(#[from] rusqlite::Error),
    #[error("loro error: {0}")]
    Loro(String),
    #[error("http error: {0}")]
    Http(String),
    #[error("websocket error: {0}")]
    Ws(String),
    #[error("invalid invite URI: {0}")]
    InvalidInvite(String),
    #[error("not found: {0}")]
    NotFound(String),
    #[error("protocol error: {0}")]
    Protocol(String),
    #[error("conflict: {0}")]
    Conflict(String),
    #[error("payload too large: {0}")]
    PayloadTooLarge(String),
}

#[derive(Debug, Clone)]
pub struct RoomRecord {
    pub project_id: String,
    pub room_id: String,
    pub relay_url: String,
    pub share_token: String,
    pub peer_id: i64,
    pub loro_snapshot: Vec<u8>,
    pub last_synced_vv: Vec<u8>,
    pub updated_at: String,
    /// The project's scene room, when one was created or learned from an invite.
    pub scene_room: Option<SceneRoomInvite>,
}

impl RoomRecord {
    pub fn invite_uri(&self) -> String {
        InviteUri {
            relay_url: self.relay_url.clone(),
            room_id: self.room_id.clone(),
            share_token: self.share_token.clone(),
            scene_room: self.scene_room.clone(),
        }
        .format()
    }
}

fn scene_invite(room_id: Option<String>, share_token: Option<String>) -> Option<SceneRoomInvite> {
    Some(SceneRoomInvite {
        room_id: room_id?,
        share_token: share_token?,
    })
}

pub fn list_sync_rooms(db: &Db) -> Result<Vec<RoomRecord>, SyncError> {
    let conn = db.writer();
    let mut stmt = conn.prepare(
        "SELECT r.project_id, r.room_id, r.relay_url, r.share_token, r.peer_id,
                r.loro_snapshot, r.last_synced_vv, r.updated_at, s.room_id, s.share_token
           FROM project_sync_rooms r
           LEFT JOIN project_scene_rooms s ON s.project_id = r.project_id
          ORDER BY r.updated_at DESC, r.project_id",
    )?;
    let rows = stmt.query_map([], |r| {
        Ok(RoomRecord {
            project_id: r.get(0)?,
            room_id: r.get(1)?,
            relay_url: r.get(2)?,
            share_token: r.get(3)?,
            peer_id: r.get(4)?,
            loro_snapshot: r.get(5)?,
            last_synced_vv: r.get(6)?,
            updated_at: r.get(7)?,
            scene_room: scene_invite(r.get(8)?, r.get(9)?),
        })
    })?;
    Ok(rows.collect::<Result<Vec<_>, _>>()?)
}

pub fn get_project_sync(db: &Db, project_id: &str) -> Result<Option<RoomRecord>, SyncError> {
    let conn = db.writer();
    Ok(conn
        .query_row(
            "SELECT r.project_id, r.room_id, r.relay_url, r.share_token, r.peer_id,
                    r.loro_snapshot, r.last_synced_vv, r.updated_at, s.room_id, s.share_token
               FROM project_sync_rooms r
               LEFT JOIN project_scene_rooms s ON s.project_id = r.project_id
              WHERE r.project_id = ?1",
            [project_id],
            |r| {
                Ok(RoomRecord {
                    project_id: r.get(0)?,
                    room_id: r.get(1)?,
                    relay_url: r.get(2)?,
                    share_token: r.get(3)?,
                    peer_id: r.get(4)?,
                    loro_snapshot: r.get(5)?,
                    last_synced_vv: r.get(6)?,
                    updated_at: r.get(7)?,
                    scene_room: scene_invite(r.get(8)?, r.get(9)?),
                })
            },
        )
        .optional()?)
}

pub fn delete_project_sync(db: &Db, project_id: &str) -> Result<(), SyncError> {
    let project_id = project_id.to_ascii_lowercase();
    db.write(|conn| -> Result<(), SyncError> {
        conn.execute(
            "DELETE FROM project_sync_rooms WHERE project_id = ?1",
            [&project_id],
        )?;
        conn.execute(
            "DELETE FROM project_scene_rooms WHERE project_id = ?1",
            [&project_id],
        )?;
        Ok(())
    })
}
