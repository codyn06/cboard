//! Copies of the database in `backups`, next to the database file.
//!
//! INV: nothing but a file with a name made here is ever removed, and only under the folder lock.

use crate::db::{Db, DbError};
use cboard_core::{
    seams::{Clock, SystemClock},
    time::Timestamp,
};
use rusqlite::{
    backup::{Backup, StepResult},
    Connection, OpenFlags,
};
use std::{
    fs::{self, File, OpenOptions},
    io,
    path::{Path, PathBuf},
    sync::{mpsc, Arc, Mutex, MutexGuard},
    time::Duration,
};

pub const DIR_NAME: &str = "backups";
const LOCK_FILE: &str = ".lock";
const HOUR_MS: i64 = 3_600_000;
const DAY_MS: i64 = 24 * HOUR_MS;
/// Later than any test or short command runs.
const FIRST_CHECK: Duration = Duration::from_secs(60);
const NEXT_CHECK: Duration = Duration::from_secs(3600);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Daily,
    /// Made before a migration; holds the highest version applied then.
    Migration(i64),
    /// Made before a restore, so that it can be undone.
    Restore,
}

#[derive(Debug, Clone, Copy)]
pub struct Limits {
    pub daily: usize,
    pub migration: usize,
    pub restore: usize,
    pub total_bytes: u64,
    /// Free space needed on top of the size of the database.
    pub spare_bytes: u64,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            daily: 7,
            migration: 2,
            restore: 2,
            total_bytes: 5 << 30,
            spare_bytes: 1 << 30,
        }
    }
}

/// What a copy takes from its surroundings.
pub struct Env<'a> {
    pub now: Timestamp,
    /// Bytes this user can still write in a folder.
    pub free_space: &'a dyn Fn(&Path) -> io::Result<u64>,
    pub limits: Limits,
}

impl Env<'static> {
    pub fn system() -> Self {
        Self {
            now: SystemClock.now(),
            free_space: &free_space,
            limits: Limits::default(),
        }
    }
}

pub fn dir_for(db_path: &Path) -> PathBuf {
    db_path.with_file_name(DIR_NAME)
}

/// Makes a copy now and removes the ones past the limits.
pub fn copy(db_path: &Path, kind: Kind, env: &Env<'_>) -> Result<PathBuf, DbError> {
    let _lock = lock(db_path)?;
    copy_locked(db_path, kind, env)
}

/// Makes a daily copy when the newest copy of any kind is a day old.
pub fn daily_if_due(db_path: &Path, env: &Env<'_>) -> Result<Option<PathBuf>, DbError> {
    let _lock = lock(db_path)?;
    // A copy from ahead of the clock does not count, or a clock set back would stop the copies.
    let fresh = list(&dir_for(db_path)).iter().any(|c| {
        let age = env.now.unix_ms() - c.at.unix_ms();
        age > -HOUR_MS && age < DAY_MS
    });
    if fresh {
        return Ok(None);
    }
    copy_locked(db_path, Kind::Daily, env).map(Some)
}

/// One process at a time copies, removes or migrates. Released when the file is dropped.
pub(crate) fn lock(db_path: &Path) -> Result<File, DbError> {
    let dir = dir_for(db_path);
    create_dir(&dir)
        .and_then(|()| {
            let file = OpenOptions::new()
                .write(true)
                .create(true)
                .truncate(false)
                .open(dir.join(LOCK_FILE))?;
            file.lock()?;
            Ok(file)
        })
        .map_err(|e| failed(format!("cannot use the folder {}: {e}", dir.display())))
}

/// The caller holds [`lock`].
pub(crate) fn copy_locked(db_path: &Path, kind: Kind, env: &Env<'_>) -> Result<PathBuf, DbError> {
    remove_partials(&dir_for(db_path));
    let source = Connection::open_with_flags(db_path, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    source.busy_timeout(Duration::from_secs(5))?;
    copy_from(&source, db_path, kind, env, &[])
}

/// Bytes of the database and what is still in its WAL.
pub(crate) fn size_of(db_path: &Path) -> u64 {
    let wal = db_path.with_file_name(format!(
        "{}-wal",
        db_path.file_name().unwrap_or_default().to_string_lossy()
    ));
    fs::metadata(db_path).map_or(0, |m| m.len()) + fs::metadata(wal).map_or(0, |m| m.len())
}

/// Fails unless `bytes` and the spare room can still be written in `dir`.
pub(crate) fn need_space(dir: &Path, bytes: u64, env: &Env<'_>) -> Result<(), DbError> {
    let need = bytes.saturating_add(env.limits.spare_bytes);
    let free =
        (env.free_space)(dir).map_err(|e| failed(format!("cannot read the free space: {e}")))?;
    if free < need {
        return Err(failed(format!(
            "not enough free space: {} MB needed, {} MB free",
            need.div_ceil(1 << 20),
            free >> 20
        )));
    }
    Ok(())
}

/// Copies what `source` reads. Rotation never removes the copy made, nor one in `keep`.
pub(crate) fn copy_from(
    source: &Connection,
    db_path: &Path,
    kind: Kind,
    env: &Env<'_>,
    keep: &[&Path],
) -> Result<PathBuf, DbError> {
    let dir = dir_for(db_path);
    need_space(&dir, size_of(db_path), env)?;

    let mut at = env.now;
    while dir.join(file_name(at, kind)).exists() {
        at = Timestamp::from_unix_ms(at.unix_ms() + 1);
    }
    let name = file_name(at, kind);
    let made = dir.join(&name);
    let partial = dir.join(format!(
        "{}.{}.partial",
        name.trim_end_matches(".db"),
        std::process::id()
    ));
    let written = write_copy(source, &partial).and_then(|()| {
        fs::rename(&partial, &made).map_err(|e| failed(format!("cannot name the copy: {e}")))
    });
    if let Err(e) = written {
        remove_partials(&dir);
        return Err(e);
    }
    rotate(&dir, env, &made, keep);
    Ok(made)
}

/// SQLite's online backup from its own connection: writers go on, the WAL is included and rowids,
/// which the full-text tables point to, stay.
fn write_copy(source: &Connection, partial: &Path) -> Result<(), DbError> {
    create_file(partial).map_err(|e| failed(format!("cannot create the copy: {e}")))?;
    let mut target = Connection::open(partial)?;
    if Backup::new(source, &mut target)?.step(-1)? != StepResult::Done {
        return Err(failed("the database stayed busy".into()));
    }
    target.close().map_err(|(_, e)| e)?;

    let target = Connection::open(partial)?;
    Db::register_functions(&target)?;
    // The copied header says WAL; a copy has to open without other files.
    target.pragma_update_and_check(None, "journal_mode", "DELETE", |_| Ok(()))?;
    let check: String = target.query_row("PRAGMA quick_check", [], |r| r.get(0))?;
    if check != "ok" {
        return Err(failed(format!(
            "the copy did not pass its check, so the database may be damaged: {check}"
        )));
    }
    target.close().map_err(|(_, e)| e)?;
    Ok(())
}

pub(crate) fn failed(why: String) -> DbError {
    DbError::Setup(why)
}

fn create_dir(dir: &Path) -> io::Result<()> {
    match fs::create_dir(dir) {
        Err(e) if e.kind() != io::ErrorKind::AlreadyExists || !dir.is_dir() => return Err(e),
        _ => {}
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(dir, fs::Permissions::from_mode(0o700))?;
    }
    Ok(())
}

fn create_file(path: &Path) -> io::Result<()> {
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    options.open(path).map(drop)
}

fn file_name(at: Timestamp, kind: Kind) -> String {
    let at = at.to_string().replace(':', "-");
    match kind {
        Kind::Daily => format!("cboard-{at}-daily.db"),
        Kind::Migration(version) => format!("cboard-{at}-v{version}-migration.db"),
        Kind::Restore => format!("cboard-{at}-before-restore.db"),
    }
}

/// None for any name this module does not make.
pub(crate) fn parse_name(name: &str) -> Option<(Timestamp, Kind)> {
    let body = name.strip_prefix("cboard-")?;
    let (stamp, kind) = if let Some(stamp) = body.strip_suffix("-daily.db") {
        (stamp, Kind::Daily)
    } else if let Some(stamp) = body.strip_suffix("-before-restore.db") {
        (stamp, Kind::Restore)
    } else {
        let (stamp, version) = body.strip_suffix("-migration.db")?.rsplit_once("-v")?;
        (stamp, Kind::Migration(version.parse().ok()?))
    };
    let (date, time) = stamp.split_once('T')?;
    let at = Timestamp::parse(&format!("{date}T{}", time.replace('-', ":"))).ok()?;
    (file_name(at, kind) == name).then_some((at, kind))
}

/// A half-written copy, or a file SQLite put beside one.
fn is_partial(name: &str) -> bool {
    let name = ["-journal", "-wal", "-shm"]
        .iter()
        .find_map(|s| name.strip_suffix(s))
        .unwrap_or(name);
    name.strip_suffix(".partial")
        .and_then(|n| n.rsplit_once('.'))
        .is_some_and(|(stem, pid)| {
            pid.parse::<u32>().is_ok() && parse_name(&format!("{stem}.db")).is_some()
        })
}

/// Under the lock no copy is being written, so each partial file was left by a crash.
pub(crate) fn remove_partials(dir: &Path) {
    for entry in fs::read_dir(dir).into_iter().flatten().flatten() {
        if entry.file_name().to_str().is_some_and(is_partial) {
            let _ = fs::remove_file(entry.path());
        }
    }
}

#[derive(Debug, Clone)]
pub struct CopyInfo {
    pub at: Timestamp,
    pub kind: Kind,
    pub bytes: u64,
    pub path: PathBuf,
}

impl CopyInfo {
    /// What a restore is asked for by.
    pub fn name(&self) -> String {
        file_name(self.at, self.kind)
    }
}

/// The copies of the database at `db_path`, the newest first.
pub fn copies_of(db_path: &Path) -> Vec<CopyInfo> {
    let mut copies = list(&dir_for(db_path));
    copies.sort_by_key(|c| std::cmp::Reverse(c.at));
    copies
}

fn list(dir: &Path) -> Vec<CopyInfo> {
    fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|entry| {
            let (at, kind) = parse_name(entry.file_name().to_str()?)?;
            let meta = entry.metadata().ok().filter(|m| m.is_file())?;
            Some(CopyInfo {
                at,
                kind,
                bytes: meta.len(),
                path: entry.path(),
            })
        })
        .collect()
}

/// The time of the newest copy, preferring those not ahead of the clock.
fn newest(dir: &Path, now: Timestamp) -> Option<Timestamp> {
    list(dir)
        .iter()
        .map(|c| c.at)
        .max_by_key(|&at| (at <= now, at))
}

/// Keeps the last copies of each kind, then stays under the size limit. `made` and `keep` are
/// never removed.
fn rotate(dir: &Path, env: &Env<'_>, made: &Path, keep: &[&Path]) {
    let mut copies = list(dir);
    // Oldest first. A time ahead of the clock was written before the clock was set back.
    copies.sort_by_key(|c| (c.path == made, c.at <= env.now, c.at));
    let kept = |c: &CopyInfo| c.path == made || keep.contains(&c.path.as_path());
    let remove = |c: &CopyInfo| match fs::remove_file(&c.path) {
        Ok(()) => true,
        Err(e) => {
            cboard_core::log_error!("cboard: cannot remove {}: {e}", c.path.display());
            false
        }
    };
    // From the newest: a migration copy of a version seen before is replaced by that one, so
    // retries of a failing migration do not push out the copy of an older version.
    let mut versions = Vec::new();
    for i in (0..copies.len()).rev() {
        if let Kind::Migration(version) = copies[i].kind {
            if !versions.contains(&version) {
                versions.push(version);
            } else if !kept(&copies[i]) && remove(&copies[i]) {
                copies.remove(i);
            }
        }
    }
    // Past the size limit they go in this order.
    let class = |c: &CopyInfo| match c.kind {
        Kind::Daily => 0,
        Kind::Restore => 1,
        Kind::Migration(_) => 2,
    };
    let limits = [env.limits.daily, env.limits.restore, env.limits.migration];
    for (kind, limit) in limits.into_iter().enumerate() {
        let mut extra = copies
            .iter()
            .filter(|c| class(c) == kind)
            .count()
            .saturating_sub(limit);
        copies.retain(|c| {
            if extra == 0 || class(c) != kind || kept(c) {
                return true;
            }
            extra -= 1;
            !remove(c)
        });
    }
    let mut total: u64 = copies.iter().map(|c| c.bytes).sum();
    // The oldest first in each.
    copies.sort_by_key(class);
    for c in &copies {
        if total <= env.limits.total_bytes {
            break;
        }
        if !kept(c) && remove(c) {
            total -= c.bytes;
        }
    }
}

/// What the running app shows about the daily copy.
#[derive(Debug, Clone, Default)]
pub struct CopyStatus(Arc<Mutex<State>>);

#[derive(Debug, Default)]
struct State {
    last_copy: Option<Timestamp>,
    error: Option<String>,
    untold: bool,
}

impl CopyStatus {
    fn state(&self) -> MutexGuard<'_, State> {
        self.0.lock().unwrap_or_else(|p| p.into_inner())
    }

    pub fn last_copy(&self) -> Option<Timestamp> {
        self.state().last_copy
    }

    /// Why the last attempt failed; None after one that worked.
    pub fn error(&self) -> Option<String> {
        self.state().error.clone()
    }

    pub fn copied(&self, at: Timestamp) {
        let mut state = self.state();
        state.last_copy = Some(at);
        state.error = None;
        state.untold = false;
    }

    pub fn failed(&self, why: String) {
        let mut state = self.state();
        state.untold |= state.error.is_none();
        state.error = Some(why);
    }

    /// The reason, once for each run of failures.
    pub fn take_new_failure(&self) -> Option<String> {
        let mut state = self.state();
        std::mem::take(&mut state.untold)
            .then(|| state.error.clone())
            .flatten()
    }
}

/// One check of the daily copy.
pub fn tick(db_path: &Path, env: &Env<'_>, status: &CopyStatus) {
    match daily_if_due(db_path, env) {
        Ok(Some(_)) => status.copied(env.now),
        Ok(None) => {
            if let Some(at) = newest(&dir_for(db_path), env.now) {
                status.copied(at);
            }
        }
        Err(e) => {
            cboard_core::log_error!("cboard: the daily database copy failed: {e}");
            status.failed(e.to_string());
        }
    }
}

/// Stops the daily copies when dropped, without waiting for one in progress.
pub struct DailyCopies(#[allow(dead_code)] mpsc::Sender<()>);

/// Checks on its own thread, soon after the start and then each hour.
pub fn start_daily(db_path: PathBuf, status: CopyStatus) -> DailyCopies {
    let (stop, stopped) = mpsc::channel::<()>();
    if let Some(at) = newest(&dir_for(&db_path), SystemClock.now()) {
        status.copied(at);
    }
    let thread = std::thread::Builder::new().name("cboard-copies".into());
    let spawned = thread.spawn(move || {
        let mut wait = FIRST_CHECK;
        while stopped.recv_timeout(wait) == Err(mpsc::RecvTimeoutError::Timeout) {
            tick(&db_path, &Env::system(), &status);
            wait = NEXT_CHECK;
        }
    });
    if let Err(e) = spawned {
        cboard_core::log_error!("cboard: no daily database copies: {e}");
    }
    DailyCopies(stop)
}

#[cfg(windows)]
fn free_space(dir: &Path) -> io::Result<u64> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Storage::FileSystem::GetDiskFreeSpaceExW;
    let wide: Vec<u16> = dir.as_os_str().encode_wide().chain([0]).collect();
    let mut free = 0;
    // SAFETY: `wide` is NUL-terminated and outlives the call, and unused outputs may be null.
    let ok = unsafe {
        GetDiskFreeSpaceExW(
            wide.as_ptr(),
            &mut free,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
        )
    };
    if ok == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(free)
}

#[cfg(unix)]
// The field types differ between systems.
#[allow(clippy::unnecessary_cast)]
fn free_space(dir: &Path) -> io::Result<u64> {
    use std::os::unix::ffi::OsStrExt;
    let path = std::ffi::CString::new(dir.as_os_str().as_bytes())?;
    // SAFETY: an all-zero `statvfs` is valid, and `path` is NUL-terminated.
    let mut stat: libc::statvfs = unsafe { std::mem::zeroed() };
    if unsafe { libc::statvfs(path.as_ptr(), &mut stat) } != 0 {
        return Err(io::Error::last_os_error());
    }
    Ok((stat.f_bavail as u64).saturating_mul(stat.f_frsize as u64))
}
