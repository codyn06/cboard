//! Embedded, ordered, idempotent migrations tracked in `schema_migrations`.

use crate::{
    copies::{self, Env, Kind},
    db::{Db, DbError},
};
use std::{fs::File, path::Path};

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

/// What this program calls a schema version.
pub(crate) fn name_of(version: i64) -> Option<&'static str> {
    MIGRATIONS
        .iter()
        .find(|m| m.version == version)
        .map(|m| m.name)
}

/// The newest schema this program knows.
pub(crate) fn latest() -> i64 {
    MIGRATIONS.iter().map(|m| m.version).max().unwrap_or(0)
}

/// Work that must commit atomically with a migration's SQL (e.g. the scene layer's legacy
/// import for version 3, which needs Loro and so lives in `cboard-sync`). Called inside the
/// migration's transaction right after its SQL; an error rolls the whole migration back.
pub type MigrationHook<'a> = dyn Fn(&rusqlite::Connection, i64) -> Result<(), DbError> + 'a;

/// The highest version applied, and whether a migration is pending.
fn state(conn: &rusqlite::Connection) -> Result<(Option<i64>, bool), DbError> {
    let done: Vec<i64> = conn
        .prepare("SELECT version FROM schema_migrations")?
        .query_map([], |r| r.get(0))?
        .collect::<Result<_, _>>()?;
    let pending = MIGRATIONS.iter().any(|m| !done.contains(&m.version));
    Ok((done.into_iter().max(), pending))
}

/// Copies an existing database before its first pending migration. The lock it returns is held
/// until the migrations end: a process that starts meanwhile waits, then finds nothing pending.
fn copy_first(
    path: Option<&Path>,
    conn: &rusqlite::Connection,
    env: &Env<'_>,
) -> Result<Option<File>, DbError> {
    let Some(path) = path else { return Ok(None) };
    let (highest, pending) = state(conn)?;
    if !pending {
        return Ok(None);
    }
    let copied = copies::lock(path).and_then(|lock| {
        // Read again: another process may have migrated while this one waited.
        if let (Some(version), true) = state(conn)? {
            copies::copy_locked(path, Kind::Migration(version), env)?;
        }
        Ok(lock)
    });
    match copied {
        Ok(lock) => Ok(Some(lock)),
        // A new database has nothing to lose.
        Err(_) if highest.is_none() => Ok(None),
        Err(e) => Err(DbError::Setup(format!(
            "cboard could not copy the database before updating it: {e}. Nothing was changed. \
             Solve this, then start cboard again. The copies are in {}.",
            copies::dir_for(path).display()
        ))),
    }
}

/// Applies pending migrations, each in its own `BEGIN IMMEDIATE` transaction.
/// Returns the versions applied by this call (empty on a second run).
pub fn migrate(db: &Db) -> Result<Vec<i64>, DbError> {
    migrate_with_hook(db, &|_, _| Ok(()))
}

/// [`migrate`] with a hook that runs inside each newly applied migration's transaction.
pub fn migrate_with_hook(db: &Db, hook: &MigrationHook<'_>) -> Result<Vec<i64>, DbError> {
    migrate_with_env(db, hook, &Env::system())
}

/// [`migrate_with_hook`] with the clock, free space and limits of the copy passed in.
pub fn migrate_with_env(
    db: &Db,
    hook: &MigrationHook<'_>,
    env: &Env<'_>,
) -> Result<Vec<i64>, DbError> {
    let conn = db.writer();
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS schema_migrations (
           version INTEGER PRIMARY KEY,
           name TEXT NOT NULL,
           applied_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ', 'now'))
         )",
    )?;
    let _lock = copy_first(db.path(), &conn, env)?;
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
