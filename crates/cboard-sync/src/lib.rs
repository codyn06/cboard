//! Local-first Loro CRDT sync engine for cboard projects.

pub mod client;
pub mod doc;
pub mod hub;
pub mod manager;
pub mod scene;
pub mod scene_store;

pub use client::InviteUri;
pub use hub::{SceneHub, SceneHubs};
pub use manager::{join_project, share_project, SyncManager};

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
    #[error("scene error: {0}")]
    Scene(#[from] cboard_core::scene::SceneError),
}

/// `project_sync_rooms.doc_kind` of rooms that carry the project's scene document.
pub const DOC_KIND_SCENE: &str = "scene";
/// Rooms shared before the scene document (cboard 0.3.0 and earlier): never joined, never fed
/// scene updates, kept until the user re-shares the project.
pub const DOC_KIND_LEGACY: &str = "legacy";

#[derive(Debug, Clone)]
pub struct RoomRecord {
    pub project_id: String,
    pub room_id: String,
    pub relay_url: String,
    pub share_token: String,
    pub peer_id: i64,
    pub last_synced_vv: Vec<u8>,
    pub updated_at: String,
    pub doc_kind: String,
    pub title: String,
}

impl RoomRecord {
    pub fn invite_uri(&self) -> String {
        InviteUri {
            relay_url: self.relay_url.clone(),
            room_id: self.room_id.clone(),
            share_token: self.share_token.clone(),
            project_id: Some(self.project_id.clone()),
            title: Some(self.title.clone()),
        }
        .format()
    }

    pub fn is_scene(&self) -> bool {
        self.doc_kind == DOC_KIND_SCENE
    }
}

const ROOM_COLUMNS: &str = "SELECT r.project_id, r.room_id, r.relay_url, r.share_token, r.peer_id,
        r.last_synced_vv, r.updated_at, r.doc_kind, p.title
   FROM project_sync_rooms r JOIN projects p ON p.id = r.project_id";

fn room_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<RoomRecord> {
    Ok(RoomRecord {
        project_id: r.get(0)?,
        room_id: r.get(1)?,
        relay_url: r.get(2)?,
        share_token: r.get(3)?,
        peer_id: r.get(4)?,
        last_synced_vv: r.get(5)?,
        updated_at: r.get(6)?,
        doc_kind: r.get(7)?,
        title: r.get(8)?,
    })
}

pub fn list_sync_rooms(db: &Db) -> Result<Vec<RoomRecord>, SyncError> {
    let conn = db.writer();
    let mut stmt = conn.prepare(&format!(
        "{ROOM_COLUMNS} ORDER BY r.updated_at DESC, r.project_id"
    ))?;
    let rows = stmt.query_map([], room_row)?;
    Ok(rows.collect::<Result<Vec<_>, _>>()?)
}

pub fn get_project_sync(db: &Db, project_id: &str) -> Result<Option<RoomRecord>, SyncError> {
    let conn = db.writer();
    Ok(conn
        .query_row(
            &format!("{ROOM_COLUMNS} WHERE r.project_id = ?1"),
            [project_id],
            room_row,
        )
        .optional()?)
}
