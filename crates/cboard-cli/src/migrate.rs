//! `cboard db migrate`: creates the data directory if absent, opens SQLite, and applies any
//! pending embedded migrations idempotently.

use crate::config::MigrateConfig;
use cboard_storage::Db;
use cboard_sync::scene_store::migrate_all as migrate;
use std::path::Path;

pub const DB_FILE: &str = "cboard.db";

/// Ensures `data_dir` exists, opens the database, and runs pending migrations.
/// Returns the migration versions applied during this run.
pub fn run_migrations(data_dir: &Path) -> Result<Vec<i64>, String> {
    std::fs::create_dir_all(data_dir)
        .map_err(|e| format!("cannot create {}: {e}", data_dir.display()))?;
    let db = Db::open(data_dir.join(DB_FILE)).map_err(|e| e.to_string())?;
    migrate(&db).map_err(|e| e.to_string())
}

/// CLI entrypoint for `cboard db migrate`.
pub fn run(cfg: MigrateConfig) -> Result<(), String> {
    let applied = run_migrations(&cfg.data_dir)?;
    if applied.is_empty() {
        println!("database is up to date (0 migrations applied)");
    } else {
        let list = applied
            .iter()
            .map(ToString::to_string)
            .collect::<Vec<_>>()
            .join(", ");
        println!("applied migrations: {list}");
    }
    Ok(())
}
