//! Puts a copy from `backups` back as the database.
//!
//! The copy is prepared in a file of its own, and then takes the database's name in one rename. So
//! a failure or a crash leaves the old database or the new one, whole.
//!
//! INV: the new database has been checked and has new Loro peer ids, and the old one is in
//! `backups` before it is replaced.

use crate::{
    copies::{self, Env, Kind},
    db::{Db, DbError},
    in_use, migrate,
};
use cboard_core::time::Timestamp;
use rusqlite::{config::DbConfig, Connection, ErrorCode};
use std::{
    ffi::OsString,
    fs::{self, File},
    io,
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

const PEER_TABLES: [&str; 2] = ["project_crdt_state", "project_sync_rooms"];
/// The checked copy that is about to become the database.
const STAGED: &str = "restore.staged";
/// Ends the name of the old database in `backups` until the new one is in place.
const KEPT: &str = ".kept";
/// Ends the name of a damaged database's WAL while the new database takes its place.
const LOG_ASIDE: &str = "-wal.aside";
/// Virus scanners can hold a new file for a moment.
const RENAME_WAIT: Duration = Duration::from_secs(5);

#[derive(Debug, Clone, PartialEq)]
pub struct Restored {
    /// When the copy that is now the database was made.
    pub at: Timestamp,
    /// The copy of what was there before.
    pub before: Option<PathBuf>,
    /// The folder with the files that were there before, when they were damaged.
    pub set_aside: Option<PathBuf>,
}

/// What to do when the database that is replaced is damaged. It cannot be restored later.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Damaged {
    /// Change nothing and fail with [`DbError::Damaged`].
    Refuse,
    /// Keep its files as they are in a folder in `backups`, and go on.
    SetAside,
}

/// How far a restore is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Step {
    /// The copy and the current database are checked.
    Checked,
    /// The current database is in `backups`.
    Kept,
    /// Only for a damaged database: its WAL is out of the way.
    LogAside,
    /// The copy is the database.
    Replaced,
}

/// Replaces the database at `db_path` with the copy called `name`, after waiting up to `wait` for
/// others to close it. The caller runs the migrations afterwards.
pub fn restore(
    db_path: &Path,
    name: &str,
    env: &Env<'_>,
    wait: Duration,
    damaged: Damaged,
) -> Result<Restored, DbError> {
    restore_with_step(db_path, name, env, wait, damaged, &mut |_| Ok(()))
}

/// [`restore`] with a call after each step.
pub fn restore_with_step(
    db_path: &Path,
    name: &str,
    env: &Env<'_>,
    wait: Duration,
    damaged: Damaged,
    step: &mut dyn FnMut(Step) -> Result<(), DbError>,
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
    // Its WAL and its second name would be those of the link.
    if db_path.is_symlink() {
        return Err(copies::failed(format!(
            "{} is a link to another file, which cboard does not replace. Nothing was changed.",
            db_path.display()
        )));
    }
    let _alone = in_use::alone(db_path, wait)?;
    let _copies = copies::lock(db_path)?;
    if !clear_up(db_path) {
        return Err(copies::failed(format!(
            "files of an earlier restore are still in use in {}. Try again. Nothing was changed.",
            dir.display()
        )));
    }
    copies::remove_partials(&dir);

    // The old database only gets a second name, which takes no room.
    let new = fs::metadata(&source).map_or(0, |m| m.len());
    copies::need_space(&dir, new, env)?;

    let staged = dir.join(STAGED);
    let done =
        prepare(&source, &staged).and_then(|()| replace(db_path, &staged, env, damaged, step));
    clear_up(db_path);
    let old = done?;
    if let Old::Copy(made) = &old {
        copies::rotate(&dir, env, made, &[&source]);
    }
    let (before, set_aside) = match old {
        Old::None => (None, None),
        Old::Copy(at) => (Some(at), None),
        Old::SetAside(at) => (None, Some(at)),
    };
    Ok(Restored {
        at,
        before,
        set_aside,
    })
}

/// Ends or undoes a restore that stopped half way, and says whether nothing of it is left. The
/// caller holds the lock of the copies.
///
/// While the staged file is there it has not become the database, so a kept file is another name
/// of the database in use and must go. After that it is the only name of the old database.
pub(crate) fn clear_up(db_path: &Path) -> bool {
    let dir = copies::dir_for(db_path);
    let staged = dir.join(STAGED);
    let replaced = !staged.exists();
    let mut clear = match settle_log(db_path) {
        Ok(()) => true,
        Err(e) => {
            cboard_core::log_error!("cboard: cannot clear up a WAL file: {e}");
            false
        }
    };
    for entry in fs::read_dir(&dir).into_iter().flatten().flatten() {
        let kept = entry.path();
        let name = entry.file_name();
        let Some(name) = name.to_str().and_then(|n| n.strip_suffix(KEPT)) else {
            continue;
        };
        if copies::parse_name(name).is_none() {
            continue;
        }
        let done = if replaced {
            fs::rename(&kept, dir.join(name))
        } else {
            fs::remove_file(&kept)
        };
        if let Err(e) = done {
            cboard_core::log_error!("cboard: cannot clear up {}: {e}", kept.display());
            clear = false;
        }
    }
    // Last, as it says how far the restore was.
    if clear {
        for end in ["-journal", "-wal", "-shm", ""] {
            let _ = fs::remove_file(with_end(&staged, end));
        }
    }
    clear
}

/// Puts the WAL of a damaged database back when the restore that took it away did not end. Every
/// open of the database does this first.
pub(crate) fn settle_log(db_path: &Path) -> io::Result<()> {
    let aside = with_end(db_path, LOG_ASIDE);
    if !aside.exists() {
        return Ok(());
    }
    let done = if copies::dir_for(db_path).join(STAGED).exists() {
        rename(&aside, &with_end(db_path, "-wal"))
    } else {
        // The new database is in place, and the folder with the damaged one has this WAL too.
        fs::remove_file(&aside)
    };
    match done {
        // Another process was faster.
        Err(_) if !aside.exists() => Ok(()),
        done => done,
    }
}

/// Whether SQLite found the content of the file wrong. A full disk, a network folder that went
/// away or a missing permission can happen to a healthy database.
fn is_damage(e: &rusqlite::Error) -> bool {
    matches!(
        e.sqlite_error_code(),
        Some(ErrorCode::DatabaseCorrupt | ErrorCode::NotADatabase)
    ) || e
        .sqlite_error()
        .is_some_and(|e| e.extended_code.get() == rusqlite::ffi::SQLITE_IOERR_CORRUPTFS)
}

fn with_end(path: &Path, end: &str) -> PathBuf {
    let mut name = OsString::from(path);
    name.push(end);
    name.into()
}

/// Copies `source` to `staged`, checks it and gives it new peer ids.
fn prepare(source: &Path, staged: &Path) -> Result<(), DbError> {
    let unread =
        |e: io::Error| copies::failed(format!("cannot read the copy: {e}. Nothing was changed."));
    fs::copy(source, staged).map_err(unread)?;
    check_and_renew(staged).map_err(|e| match e {
        DbError::Sqlite(e) if is_damage(&e) => {
            copies::failed(format!("the copy is damaged: {e}. Nothing was changed."))
        }
        DbError::Sqlite(e) => copies::failed(format!(
            "cboard could not check the copy: {e}. Nothing was changed."
        )),
        e => e,
    })?;
    sync(staged).map_err(unread)
}

fn sync(path: &Path) -> io::Result<()> {
    File::options().write(true).open(path)?.sync_all()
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

/// Where the old database went.
enum Old {
    None,
    Copy(PathBuf),
    SetAside(PathBuf),
}

/// Keeps the database in `backups` and gives its name to `staged`.
fn replace(
    db_path: &Path,
    staged: &Path,
    env: &Env<'_>,
    damaged: Damaged,
    step: &mut dyn FnMut(Step) -> Result<(), DbError>,
) -> Result<Old, DbError> {
    let dir = copies::dir_for(db_path);
    let unchanged = |what: &str, e: &dyn std::fmt::Display| {
        copies::failed(format!(
            "cboard could not {what}: {e}. Nothing was changed."
        ))
    };
    let healthy = match settle(db_path) {
        Ok(()) => true,
        Err(DbError::Damaged(_)) if damaged == Damaged::SetAside => false,
        Err(e) => return Err(e),
    };
    step(Step::Checked)?;

    let old = if !healthy {
        let aside = free_folder(&dir, env.now);
        let kept = keep_damaged(db_path, &aside)
            .map_err(|e| unchanged("set the damaged database aside", &e))
            .and_then(|()| step(Step::Kept))
            .and_then(|()| {
                let e = |e: io::Error| unchanged("put the copy in its place", &e);
                put_log_aside(db_path).map_err(e)?;
                step(Step::LogAside)?;
                rename(staged, db_path).map_err(e)
            });
        if let Err(e) = kept {
            // Not `settle_log`: the staged file may be what is missing.
            let log = with_end(db_path, LOG_ASIDE);
            let back = if log.exists() {
                rename(&log, &with_end(db_path, "-wal"))
            } else {
                Ok(())
            };
            match back {
                Ok(()) => drop(fs::remove_dir_all(&aside)),
                // Then the folder has the only other copy of it.
                Err(e) => cboard_core::log_error!("cboard: cannot put a WAL file back: {e}"),
            }
            return Err(e);
        }
        Old::SetAside(aside)
    } else if db_path.exists() {
        let made = copies::free_name(&dir, env.now, Kind::Restore);
        let kept = with_end(&made, KEPT);
        link(db_path, &kept).map_err(|e| unchanged("copy the current database first", &e))?;
        step(Step::Kept)
            .and_then(|()| {
                rename(staged, db_path).map_err(|e| unchanged("put the copy in its place", &e))
            })
            // Now, as it is only a second name of the database in use.
            .inspect_err(|_| drop(fs::remove_file(&kept)))?;
        Old::Copy(made)
    } else {
        rename(staged, db_path).map_err(|e| unchanged("put the copy in its place", &e))?;
        Old::None
    };
    #[cfg(unix)]
    for folder in [db_path.parent(), Some(dir.as_path())]
        .into_iter()
        .flatten()
    {
        let _ = File::open(folder).and_then(|f| f.sync_all());
    }
    // The database is replaced: from here on nothing may say that it was not.
    let _ = step(Step::Replaced);
    Ok(old)
}

/// Checks that no one uses the database and that it is whole, and moves all of it into its one
/// file. Changes nothing when it fails.
fn settle(db_path: &Path) -> Result<(), DbError> {
    let wal = with_end(db_path, "-wal");
    if !db_path.exists() {
        // SQLite would read a WAL left here into the new database.
        return match wal.exists() {
            true => Err(DbError::Damaged(format!(
                "{} is missing, but its -wal file is there",
                db_path.display()
            ))),
            false => Ok(()),
        };
    }
    let conn = Connection::open(db_path)?;
    let settled = (|| {
        // Otherwise closing would write the WAL into a damaged file.
        conn.set_db_config(DbConfig::SQLITE_DBCONFIG_NO_CKPT_ON_CLOSE, true)?;
        conn.busy_timeout(Duration::from_secs(2))?;
        Db::register_functions(&conn)?;
        // Keeps every other connection out, also one that holds no lock file.
        conn.pragma_update_and_check(None, "locking_mode", "EXCLUSIVE", |_| Ok(()))?;
        conn.execute_batch("BEGIN IMMEDIATE; COMMIT")?;
        let check: String = conn.query_row("PRAGMA quick_check", [], |r| r.get(0))?;
        if check != "ok" {
            return Err(DbError::Damaged(check));
        }
        conn.pragma_update_and_check(None, "journal_mode", "DELETE", |_| Ok(()))?;
        Ok(())
    })();
    drop(conn);
    settled.map_err(|e| match e {
        DbError::Sqlite(e) if is_damage(&e) => DbError::Damaged(e.to_string()),
        DbError::Sqlite(e) => match e.sqlite_error_code() {
            Some(ErrorCode::DatabaseBusy | ErrorCode::DatabaseLocked) => in_use::in_use(),
            _ => copies::failed(format!(
                "cboard could not read the current database: {e}. Nothing was changed."
            )),
        },
        e => e,
    })?;
    if wal.exists() {
        return Err(in_use::in_use());
    }
    Ok(())
}

/// Why the database is damaged; None when it is whole, missing or in use.
pub fn damage(db_path: &Path) -> Option<String> {
    let _alone = in_use::alone(db_path, Duration::ZERO).ok()?;
    settle_log(db_path).ok()?;
    match settle(db_path) {
        Err(DbError::Damaged(why)) => Some(why),
        _ => None,
    }
}

fn free_folder(dir: &Path, mut at: Timestamp) -> PathBuf {
    loop {
        let folder = dir.join(format!("damaged-{}", at.to_string().replace(':', "-")));
        if !folder.exists() {
            return folder;
        }
        at = Timestamp::from_unix_ms(at.unix_ms() + 1);
    }
}

fn keep_damaged(db_path: &Path, aside: &Path) -> io::Result<()> {
    fs::create_dir(aside)?;
    let into = aside.join(db_path.file_name().unwrap_or_default());
    if db_path.exists() {
        link(db_path, &into)?;
    }
    // Copied, not linked: it may be put back and written to.
    let wal = with_end(db_path, "-wal");
    if wal.exists() {
        let kept = with_end(&into, "-wal");
        fs::copy(wal, &kept)?;
        sync(&kept)?;
    }
    Ok(())
}

/// Takes the damaged WAL away, as SQLite would read it into the new database.
fn put_log_aside(db_path: &Path) -> io::Result<()> {
    let wal = with_end(db_path, "-wal");
    if wal.exists() {
        rename(&wal, &with_end(db_path, LOG_ASIDE))?;
    }
    let _ = fs::remove_file(with_end(db_path, "-shm"));
    Ok(())
}

/// Gives a file a second name, or copies it where the disk cannot do that.
fn link(from: &Path, to: &Path) -> io::Result<()> {
    fs::hard_link(from, to).or_else(|_| {
        fs::copy(from, to)
            .and_then(|_| sync(to))
            .inspect_err(|_| drop(fs::remove_file(to)))
    })
}

fn rename(from: &Path, to: &Path) -> io::Result<()> {
    let deadline = Instant::now() + RENAME_WAIT;
    loop {
        match fs::rename(from, to) {
            Err(e) if e.kind() == io::ErrorKind::PermissionDenied && Instant::now() < deadline => {
                std::thread::sleep(Duration::from_millis(100));
            }
            done => return done,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rusqlite::ffi;

    #[test]
    fn only_wrong_content_is_damage() {
        let error = |code| rusqlite::Error::SqliteFailure(ffi::Error::new(code), None);
        for code in [
            ffi::SQLITE_CORRUPT,
            ffi::SQLITE_CORRUPT_INDEX,
            ffi::SQLITE_NOTADB,
            ffi::SQLITE_IOERR_CORRUPTFS,
        ] {
            assert!(is_damage(&error(code)), "{code}");
        }
        for code in [
            ffi::SQLITE_IOERR,
            ffi::SQLITE_IOERR_READ,
            ffi::SQLITE_IOERR_WRITE,
            ffi::SQLITE_IOERR_SHMSIZE,
            ffi::SQLITE_FULL,
            ffi::SQLITE_CANTOPEN,
            ffi::SQLITE_PERM,
            ffi::SQLITE_READONLY,
            ffi::SQLITE_NOMEM,
            ffi::SQLITE_BUSY,
        ] {
            assert!(!is_damage(&error(code)), "{code}");
        }
    }
}
