//! Embedded, ordered, idempotent migrations tracked in `schema_migrations`.

use crate::db::{Db, DbError};

struct Migration {
    version: i64,
    name: &'static str,
    sql: &'static str,
}

const MIGRATIONS: &[Migration] = &[
    Migration {
        version: 1,
        name: "init",
        sql: include_str!("../migrations/0001_init.sql"),
    },
    Migration {
        version: 2,
        name: "sync",
        sql: include_str!("../migrations/0002_sync.sql"),
    },
    Migration {
        version: 3,
        name: "unified_scene",
        sql: include_str!("../migrations/0003_unified_scene.sql"),
    },
    Migration {
        version: 4,
        name: "scene_rooms",
        sql: include_str!("../migrations/0004_scene_rooms.sql"),
    },
    Migration {
        version: 5,
        name: "project_workspaces",
        sql: include_str!("../migrations/0005_project_workspaces.sql"),
    },
    Migration {
        version: 6,
        name: "merged_into_index",
        sql: include_str!("../migrations/0006_merged_into_index.sql"),
    },
];

/// Work that must commit atomically with a migration's SQL (e.g. the scene layer's legacy
/// import for version 3, which needs Loro and so lives in `cboard-sync`). Called inside the
/// migration's transaction right after its SQL; an error rolls the whole migration back.
pub type MigrationHook<'a> = dyn Fn(&rusqlite::Connection, i64) -> Result<(), DbError> + 'a;

/// Applies pending migrations, each in its own `BEGIN IMMEDIATE` transaction.
/// Returns the versions applied by this call (empty on a second run).
pub fn migrate(db: &Db) -> Result<Vec<i64>, DbError> {
    migrate_with_hook(db, &|_, _| Ok(()))
}

/// [`migrate`] with a hook that runs inside each newly applied migration's transaction.
pub fn migrate_with_hook(db: &Db, hook: &MigrationHook<'_>) -> Result<Vec<i64>, DbError> {
    let conn = db.writer();
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS schema_migrations (
           version INTEGER PRIMARY KEY,
           name TEXT NOT NULL,
           applied_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ', 'now'))
         )",
    )?;
    let mut applied = Vec::new();
    for m in MIGRATIONS {
        conn.execute_batch("BEGIN IMMEDIATE")?;
        let result = (|| -> Result<bool, DbError> {
            let done: bool = conn.query_row(
                "SELECT EXISTS (SELECT 1 FROM schema_migrations WHERE version = ?1)",
                [m.version],
                |r| r.get(0),
            )?;
            if done {
                return Ok(false);
            }
            conn.execute_batch(m.sql)?;
            hook(&conn, m.version)?;
            conn.execute(
                "INSERT INTO schema_migrations (version, name) VALUES (?1, ?2)",
                (m.version, m.name),
            )?;
            Ok(true)
        })();
        match result {
            Ok(ran) => {
                conn.execute_batch("COMMIT")?;
                if ran {
                    applied.push(m.version);
                }
            }
            Err(e) => {
                let _ = conn.execute_batch("ROLLBACK");
                return Err(e);
            }
        }
    }
    Ok(applied)
}
