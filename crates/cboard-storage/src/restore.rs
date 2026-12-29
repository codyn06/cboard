//! Puts a copy from `backups` back as the database.
//!
//! The pages are written into the database file with SQLite's backup, in one transaction, so a
//! failure or a crash leaves the old database whole and other files (the WAL) stay right.
//!
//! INV: what is written has been checked and has new Loro peer ids, and the database it replaces
//! is in `backups`.

use crate::{
    copies::{self, Env, Kind},
    db::{Db, DbError},
    in_use, migrate,
};
use cboard_core::time::Timestamp;
use rusqlite::{
    backup::{Backup, StepResult},
    Connection, ErrorCode, OpenFlags,
};
use std::{
    fs,
    path::{Path, PathBuf},
    time::Duration,
};

/// 256 KiB with SQLite's usual page size.
const PAGES_PER_STEP: i32 = 64;
const PEER_TABLES: [&str; 2] = ["project_crdt_state", "project_sync_rooms"];

#[derive(Debug, Clone, PartialEq)]
pub struct Restored {
    /// When the copy that is now the database was made.
    pub at: Timestamp,
    /// The copy of what was there before; None when there was no database.
    pub before: Option<PathBuf>,
}

/// Replaces the database at `db_path` with the copy called `name`, after waiting up to `wait` for
/// others to close it. The caller runs the migrations afterwards.
pub fn restore(
    db_path: &Path,
    name: &str,
    env: &Env<'_>,
    wait: Duration,
) -> Result<Restored, DbError> {
    restore_with_step(db_path, name, env, wait, &mut || Ok(()))
}

/// [`restore`] with a call after each part written into the database, before the commit.
pub fn restore_with_step(
    db_path: &Path,
    name: &str,
    env: &Env<'_>,
    wait: Duration,
    step: &mut dyn FnMut() -> Result<(), DbError>,
) -> Result<Restored, DbError> {
    let dir = copies::dir_for(db_path);
    let source = dir.join(name);
    // Only names made by this program, so the name cannot lead out of the folder.
    let at = match copies::parse_name(name) {
        Some((at, _)) if source.is_file() => at,
        _ => {
            return Err(copies::failed(format!(
                "there is no copy called \"{name}\" in {}",
                dir.display()
            )))
        }
    };
    let _alone = in_use::alone(db_path, wait)?;
    let _copies = copies::lock(db_path)?;
    copies::remove_partials(&dir);

    // The copy of the database, the checked copy, its WAL and what the database grows by.
    let new = fs::metadata(&source).map_or(0, |m| m.len());
    let current = copies::size_of(db_path);
    copies::need_space(&dir, current + 2 * new + new.saturating_sub(current), env)?;

    // Named like a half-written copy, so that one left by a crash is removed.
    let staged = dir.join(format!(
        "{}.{}.partial",
        name.trim_end_matches(".db"),
        std::process::id()
    ));
    let before =
        prepare(&source, &staged).and_then(|()| replace(db_path, &staged, &source, env, step));
    copies::remove_partials(&dir);
    Ok(Restored {
        at,
        before: before?,
    })
}

/// Copies `source` to `staged`, checks it and gives it new peer ids.
fn prepare(source: &Path, staged: &Path) -> Result<(), DbError> {
    fs::copy(source, staged)
        .map_err(|e| copies::failed(format!("cannot read the copy: {e}. Nothing was changed.")))?;
    check_and_renew(staged).map_err(|e| match e {
        DbError::Sqlite(e) => {
            copies::failed(format!("the copy is damaged: {e}. Nothing was changed."))
        }
        e => e,
    })
}

fn check_and_renew(staged: &Path) -> Result<(), DbError> {
    let conn = Connection::open(staged)?;
    Db::register_functions(&conn)?;
    let check: String = conn.query_row("PRAGMA quick_check", [], |r| r.get(0))?;
    if check != "ok" {
        return Err(copies::failed(format!(
            "the copy is damaged: {check}. Nothing was changed."
        )));
    }

    let has = |table: &str| -> Result<bool, DbError> {
        Ok(conn.query_row(
            "SELECT EXISTS (SELECT 1 FROM sqlite_schema WHERE type = 'table' AND name = ?1)",
            [table],
            |r| r.get(0),
        )?)
    };
    let foreign = || copies::failed("this is not a cboard database. Nothing was changed.".into());
    if !has("schema_migrations")? {
        return Err(foreign());
    }
    let done: Vec<(i64, String)> = conn
        .prepare("SELECT version, name FROM schema_migrations")?
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
        .collect::<Result<_, _>>()?;
    let ours = |(version, name): &(i64, String)| {
        *version > migrate::latest() || migrate::name_of(*version) == Some(name.as_str())
    };
    if !done.iter().any(|(version, _)| *version == 1) || !done.iter().all(ours) {
        return Err(foreign());
    }
    if done.iter().any(|(version, _)| *version > migrate::latest()) {
        return Err(copies::failed(
            "the copy is from a newer version of cboard. Update cboard, then restore it. \
             Nothing was changed."
                .into(),
        ));
    }

    // Writing again under the old ids, after going back in time, would give other computers two
    // different operations with one id, and they could no longer merge.
    for table in PEER_TABLES {
        if !has(table)? {
            continue;
        }
        let projects: Vec<String> = conn
            .prepare(&format!("SELECT project_id FROM {table}"))?
            .query_map([], |r| r.get(0))?
            .collect::<Result<_, _>>()?;
        for project in projects {
            conn.execute(
                &format!("UPDATE {table} SET peer_id = ?2 WHERE project_id = ?1"),
                (project, new_peer_id()?),
            )?;
        }
    }
    conn.close().map_err(|(_, e)| e)?;
    Ok(())
}

/// Random, positive for SQLite, and not one of the small fixed ids.
fn new_peer_id() -> Result<i64, DbError> {
    let mut bytes = [0u8; 8];
    getrandom::fill(&mut bytes)
        .map_err(|e| copies::failed(format!("no system randomness: {e}")))?;
    Ok((i64::from_le_bytes(bytes) & i64::MAX).max(2))
}

/// Copies the database, then writes `staged` over it. Returns where the copy went.
fn replace(
    db_path: &Path,
    staged: &Path,
    source: &Path,
    env: &Env<'_>,
    step: &mut dyn FnMut() -> Result<(), DbError>,
) -> Result<Option<PathBuf>, DbError> {
    let existed = db_path.exists();
    let unchanged = |what: &str, e: DbError| {
        copies::failed(format!(
            "cboard could not {what}: {e}. Nothing was changed."
        ))
    };
    let mut database = Connection::open(db_path)?;
    hold(&database).map_err(|e| match e.sqlite_error_code() {
        Some(ErrorCode::DatabaseBusy | ErrorCode::DatabaseLocked) => in_use::in_use(),
        _ => unchanged("read the current database", e.into()),
    })?;
    let before = existed
        .then(|| copies::copy_from(&database, db_path, Kind::Restore, env, &[source]))
        .transpose()
        .map_err(|e| unchanged("copy the current database first", e))?;

    let written = (|| {
        let from = Connection::open_with_flags(staged, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
        let backup = Backup::new(&from, &mut database)?;
        loop {
            match backup.step(PAGES_PER_STEP)? {
                StepResult::Done => return Ok(()),
                StepResult::More => step()?,
                _ => return Err(in_use::in_use()),
            }
        }
    })();
    written.map_err(|e| unchanged("write the copy into the database", e))?;
    Ok(before)
}

/// Keeps every other connection out until this one closes, also one that holds no lock file.
fn hold(database: &Connection) -> rusqlite::Result<()> {
    database.busy_timeout(Duration::from_secs(2))?;
    database.pragma_update_and_check(None, "locking_mode", "EXCLUSIVE", |_| Ok(()))?;
    database.execute_batch("BEGIN IMMEDIATE; COMMIT")
}
