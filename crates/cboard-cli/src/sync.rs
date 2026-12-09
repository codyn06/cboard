//! `cboard sync share|join|status`: CLI commands for local-first CRDT project sync.

use crate::config::{SyncJoinConfig, SyncShareConfig, SyncStatusConfig};
use cboard_core::seams::{Clock, IdGen, SystemClock, SystemIdGen};
use cboard_server::ensure_local_user;
use cboard_storage::Db;
use cboard_sync::scene_store::{migrate_all as migrate, SceneStore};
use cboard_sync::{join_project, list_sync_rooms, share_project};

use std::sync::Arc;

const DB_FILE: &str = "cboard.db";

fn open_db(data_dir: &std::path::Path) -> Result<Arc<Db>, String> {
    std::fs::create_dir_all(data_dir)
        .map_err(|e| format!("cannot create {}: {e}", data_dir.display()))?;
    let db_path = data_dir.join(DB_FILE);
    let db = Db::open(&db_path).map_err(|e| format!("cannot open {}: {e}", db_path.display()))?;
    migrate(&db).map_err(|e| format!("migration failed: {e}"))?;
    Ok(Arc::new(db))
}

pub async fn run_share(cfg: SyncShareConfig) -> Result<(), String> {
    let db = open_db(&cfg.data_dir)?;
    let admin_key = cfg.admin_key.or_else(|| {
        std::env::var("CBOARD_RELAY_ADMIN_KEY")
            .ok()
            .filter(|v| !v.is_empty())
    });
    let scene = SceneStore::new(Arc::clone(&db));
    let invite = share_project(
        &db,
        &scene,
        &cfg.project_id,
        &cfg.relay_url,
        admin_key.as_deref(),
    )
    .await
    .map_err(|e| format!("sync share failed: {e}"))?;
    println!("Shared project {} via {}", cfg.project_id, invite.relay_url);
    println!("Invite URI:\n  {}", invite.format());
    Ok(())
}

pub async fn run_join(cfg: SyncJoinConfig) -> Result<(), String> {
    let db = open_db(&cfg.data_dir)?;
    let user = ensure_local_user(&db, &SystemIdGen as &dyn IdGen, SystemClock.now())
        .map_err(|e| format!("cannot ensure local user: {e}"))?;
    let scene = SceneStore::new(Arc::clone(&db));
    let project_id = join_project(&db, &scene, &cfg.invite_uri, &user)
        .await
        .map_err(|e| format!("sync join failed: {e}"))?;
    println!("Joined project {project_id}");
    Ok(())
}

pub fn run_status(cfg: SyncStatusConfig) -> Result<(), String> {
    let db = open_db(&cfg.data_dir)?;
    let rooms = list_sync_rooms(&db).map_err(|e| format!("sync status failed: {e}"))?;
    if rooms.is_empty() {
        println!("No projects are linked to a sync relay.");
        return Ok(());
    }
    println!(
        "  {:<36}  {:<32}  {:<30}  updated_at",
        "project_id", "room_id", "relay_url"
    );
    for r in rooms {
        let note = if r.is_scene() {
            ""
        } else {
            "  (legacy room: re-share required)"
        };
        println!(
            "  {:<36}  {:<32}  {:<30}  {}{note}",
            r.project_id, r.room_id, r.relay_url, r.updated_at
        );
    }
    Ok(())
}
