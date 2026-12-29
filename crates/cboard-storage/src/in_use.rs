//! Who has the database open. Each process that keeps it open holds `database.lock` shared; a
//! restore holds it alone.

use crate::db::DbError;
use std::{
    fs::{File, OpenOptions, TryLockError},
    io,
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

const LOCK_FILE: &str = "database.lock";
const RETRY: Duration = Duration::from_millis(100);
/// How long an open waits for a restore of a large database to end.
const RESTORE_WAIT: Duration = Duration::from_secs(120);

fn lock_path(db_path: &Path) -> PathBuf {
    db_path.with_file_name(LOCK_FILE)
}

fn open(db_path: &Path) -> io::Result<File> {
    OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(false)
        .open(lock_path(db_path))
}

/// Waits until `lock` works or `wait` is over.
fn retry(wait: Duration, lock: impl Fn() -> Result<(), TryLockError>) -> Result<(), TryLockError> {
    let deadline = Instant::now() + wait;
    loop {
        match lock() {
            Err(TryLockError::WouldBlock) if Instant::now() < deadline => std::thread::sleep(RETRY),
            done => return done,
        }
    }
}

/// Held while the database is open. None where files cannot be locked, as in some network folders:
/// starting is better than refusing to.
pub(crate) fn shared(db_path: &Path) -> Result<Option<File>, DbError> {
    let not_locked = |e: io::Error| {
        cboard_core::log_error!("cboard: cannot lock {}: {e}", lock_path(db_path).display());
        Ok(None)
    };
    let file = match open(db_path) {
        Ok(file) => file,
        Err(e) => return not_locked(e),
    };
    match retry(RESTORE_WAIT, || file.try_lock_shared()) {
        Ok(()) => Ok(Some(file)),
        Err(TryLockError::WouldBlock) => Err(DbError::Setup(
            "a copy of the database is being restored; try again when it is done".into(),
        )),
        Err(TryLockError::Error(e)) => not_locked(e),
    }
}

/// Fails unless no one else has the database open, after waiting `wait` for them to close it.
pub(crate) fn alone(db_path: &Path, wait: Duration) -> Result<File, DbError> {
    let cannot = |e: io::Error| {
        DbError::Setup(format!(
            "cboard cannot check that nothing else uses the database: {e}. Nothing was changed."
        ))
    };
    let file = open(db_path).map_err(cannot)?;
    match retry(wait, || file.try_lock()) {
        Ok(()) => Ok(file),
        Err(TryLockError::WouldBlock) => Err(in_use()),
        Err(TryLockError::Error(e)) => Err(cannot(e)),
    }
}

pub(crate) fn in_use() -> DbError {
    DbError::Setup(
        "the database is in use. Quit the cboard app, stop `cboard serve` and close agents that \
         use `cboard mcp`, then try again. Nothing was changed."
            .into(),
    )
}
