//! `cboard db import <path> [--data-dir PATH]`: imports a Postgres export bundle into local SQLite.

use crate::config::ImportConfig;
use cboard_storage::{import::import_bundle, Db};
use cboard_sync::scene_store::migrate_all as migrate;
use serde_json::Value;

const DB_FILE: &str = "cboard.db";

pub fn run(cfg: ImportConfig) -> Result<(), String> {
    let raw = std::fs::read_to_string(&cfg.input_path)
        .map_err(|e| format!("cannot read {}: {e}", cfg.input_path.display()))?;
    let bundle: Value = serde_json::from_str(&raw)
        .map_err(|e| format!("invalid JSON in {}: {e}", cfg.input_path.display()))?;

    std::fs::create_dir_all(&cfg.data_dir)
        .map_err(|e| format!("cannot create {}: {e}", cfg.data_dir.display()))?;
    let db_path = cfg.data_dir.join(DB_FILE);
    let db = Db::open(&db_path).map_err(|e| format!("cannot open {}: {e}", db_path.display()))?;
    migrate(&db).map_err(|e| format!("migration failed: {e}"))?;

    let report = import_bundle(&db, &bundle).map_err(|e| format!("import failed: {e}"))?;
    println!(
        "Import complete into {} (owner: {}{})",
        db_path.display(),
        report.owner_id,
        if report.remapped_owner {
            ", remapped to existing local user"
        } else {
            ""
        }
    );
    println!("  {:<28} {:>10} {:>10}", "table", "imported", "skipped");
    for (table, counts) in &report.tables {
        println!(
            "  {:<28} {:>10} {:>10}",
            table, counts.imported, counts.skipped
        );
    }
    Ok(())
}
