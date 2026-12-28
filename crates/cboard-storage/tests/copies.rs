use cboard_core::{error::DbCode, time::Timestamp};
use cboard_storage::{
    copies::{self, CopyStatus, Env, Kind, Limits},
    migrate::{migrate, migrate_with_env, migrate_with_hook},
    Db, DbError,
};
use rusqlite::Connection;
use std::{
    fs, io,
    path::{Path, PathBuf},
    sync::atomic::{AtomicBool, Ordering},
};

const HOUR: i64 = 3_600_000;
const DAY: i64 = 24 * HOUR;
/// 2026-01-10T12:00:00Z.
const NOON: i64 = 1_768_046_400_000;

fn plenty(_: &Path) -> io::Result<u64> {
    Ok(u64::MAX)
}

fn env(ms: i64) -> Env<'static> {
    Env {
        now: Timestamp::from_unix_ms(ms),
        free_space: &plenty,
        limits: Limits::default(),
    }
}

fn open(dir: &Path) -> (PathBuf, Db) {
    let path = dir.join("cboard.db");
    let db = Db::open(&path).unwrap();
    (path, db)
}

/// A database with a table of `rows` rows and a full-text index over it.
fn with_notes(dir: &Path, rows: usize) -> (PathBuf, Db) {
    let (path, db) = open(dir);
    db.write(|c| {
        c.execute_batch(
            "CREATE TABLE note (body TEXT NOT NULL);
             CREATE VIRTUAL TABLE note_fts USING fts5(body, content='note', content_rowid='rowid');",
        )?;
        for i in 0..rows {
            c.execute("INSERT INTO note (body) VALUES (?1)", [format!("word{} lamp", i % 7)])?;
        }
        // A gap, so that a rebuilt table would number its rows differently.
        c.execute("DELETE FROM note WHERE rowid % 3 = 0", [])?;
        c.execute_batch("INSERT INTO note_fts (note_fts) VALUES ('rebuild')")
    })
    .unwrap();
    (path, db)
}

fn hits(c: &Connection) -> Vec<(i64, String)> {
    c.prepare(
        "SELECT note.rowid, note.body FROM note_fts JOIN note ON note.rowid = note_fts.rowid
         WHERE note_fts MATCH 'word3' ORDER BY note.rowid",
    )
    .unwrap()
    .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
    .unwrap()
    .map(Result::unwrap)
    .collect()
}

fn count(c: &Connection, sql: &str) -> i64 {
    c.query_row(sql, [], |r| r.get(0)).unwrap()
}

/// The names in `backups`, without the lock file.
fn names(db_path: &Path) -> Vec<String> {
    let Ok(entries) = fs::read_dir(copies::dir_for(db_path)) else {
        return Vec::new();
    };
    let mut names: Vec<String> = entries
        .map(|e| e.unwrap().file_name().into_string().unwrap())
        .filter(|n| n != ".lock")
        .collect();
    names.sort();
    names
}

fn name(day: u32, kind: &str) -> String {
    format!("cboard-2026-01-{day:02}T12-00-00.000Z-{kind}.db")
}

#[test]
fn a_copy_has_the_rows_still_in_the_wal_and_search_finds_the_same() {
    let dir = tempfile::tempdir().unwrap();
    let (path, db) = with_notes(dir.path(), 100);
    assert!(dir.path().join("cboard.db-wal").metadata().unwrap().len() > 0);

    let made = copies::copy(&path, Kind::Daily, &env(NOON)).unwrap();

    assert_eq!(made, copies::dir_for(&path).join(name(10, "daily")));
    assert_eq!(names(&path), [name(10, "daily")]);
    // Opened on its own, from another folder.
    let alone = tempfile::tempdir().unwrap();
    let moved = alone.path().join("c.db");
    fs::copy(&made, &moved).unwrap();
    let copy = Connection::open(&moved).unwrap();
    assert_eq!(count(&copy, "SELECT count(*) FROM note"), 67);
    assert_eq!(hits(&copy), hits(&db.writer()));
    assert!(!hits(&copy).is_empty());
    let mode: String = copy
        .query_row("PRAGMA journal_mode", [], |r| r.get(0))
        .unwrap();
    assert_eq!(mode, "delete");
}

#[test]
fn a_copy_does_not_wait_for_an_open_write_and_leaves_it_out() {
    let dir = tempfile::tempdir().unwrap();
    let (path, db) = with_notes(dir.path(), 10);
    let writer = db.writer();
    writer
        .execute_batch("BEGIN IMMEDIATE; INSERT INTO note (body) VALUES ('uncommitted')")
        .unwrap();

    let made = copies::copy(&path, Kind::Daily, &env(NOON)).unwrap();

    writer.execute_batch("COMMIT").unwrap();
    let copy = Connection::open(made).unwrap();
    assert_eq!(count(&copy, "SELECT count(*) FROM note"), 7);
}

#[test]
fn writes_go_on_while_copies_are_made() {
    let dir = tempfile::tempdir().unwrap();
    let (path, db) = with_notes(dir.path(), 20_000);
    let done = AtomicBool::new(false);
    std::thread::scope(|s| {
        let writes = s.spawn(|| {
            let mut n = 0;
            while !done.load(Ordering::Relaxed) {
                db.write(|c| c.execute("INSERT INTO note (body) VALUES ('x')", []))
                    .unwrap();
                n += 1;
                std::thread::sleep(std::time::Duration::from_millis(1));
            }
            n
        });
        let made: Vec<_> = (0..5)
            .map(|i| copies::copy(&path, Kind::Daily, &env(NOON + i * DAY)))
            .collect();
        // Before any unwrap: a panic here would leave the writer running for good.
        done.store(true, Ordering::Relaxed);
        made.into_iter().for_each(|m| drop(m.unwrap()));
        assert!(writes.join().unwrap() > 0);
    });
}

#[test]
fn seven_daily_and_two_migration_copies_are_kept_and_other_files_stay() {
    let dir = tempfile::tempdir().unwrap();
    let (path, _db) = with_notes(dir.path(), 5);
    let folder = copies::dir_for(&path);
    fs::create_dir_all(&folder).unwrap();
    let foreign = [
        "cboard.db",
        "cboard-2025-01-01T00-00-00.000Z-manual.db",
        "cboard-2025-01-01T00-00-00.000Z-daily.db.bak",
        "cboard-yesterday-daily.db",
        "cboard-2025-01-01T00-00-00.000Z-migration.db",
        "cboard-2025-01-01T00-00-00.000Z-v06-migration.db",
        "cboard-2025-01-01T00-00-00.000Z-v+6-migration.db",
        "notes.partial",
    ];
    for f in foreign {
        fs::write(folder.join(f), "mine").unwrap();
    }
    // Left by a crash.
    let left = [
        "cboard-2026-01-01T00-00-00.000Z-daily.77.partial",
        "cboard-2026-01-01T00-00-00.000Z-daily.77.partial-journal",
        "cboard-2026-01-01T00-00-00.000Z-v3-migration.8.partial-wal",
    ];
    for f in left {
        fs::write(folder.join(f), "half").unwrap();
    }

    for day in 1..=4 {
        copies::copy(&path, Kind::Migration(day), &env(NOON + (day - 10) * DAY)).unwrap();
    }
    for day in 5..=14 {
        copies::copy(&path, Kind::Daily, &env(NOON + (day - 10) * DAY)).unwrap();
    }

    let mut want: Vec<String> = foreign.iter().map(|f| f.to_string()).collect();
    want.extend([name(3, "v3-migration"), name(4, "v4-migration")]);
    want.extend((8..=14).map(|d| name(d, "daily")));
    want.sort();
    assert_eq!(names(&path), want);
}

#[test]
fn past_the_size_limit_daily_copies_go_before_migration_copies() {
    let dir = tempfile::tempdir().unwrap();
    let (path, _db) = with_notes(dir.path(), 500);
    let first = copies::copy(&path, Kind::Migration(3), &env(NOON)).unwrap();
    let one = fs::metadata(first).unwrap().len();
    let mut e = env(NOON);
    let mut make = |day: i64, kind, room: u64| {
        e.now = Timestamp::from_unix_ms(NOON + day * DAY);
        e.limits.total_bytes = room;
        copies::copy(&path, kind, &e).unwrap();
        names(&path)
    };
    let v3 = name(10, "v3-migration");
    assert_eq!(
        make(1, Kind::Daily, one * 2),
        [v3.clone(), name(11, "daily")]
    );
    // The older migration copy stays; the daily one goes.
    assert_eq!(
        make(2, Kind::Daily, one * 2),
        [v3.clone(), name(12, "daily")]
    );
    // Among daily copies the oldest goes first.
    assert_eq!(
        make(3, Kind::Daily, one * 3),
        [v3.clone(), name(12, "daily"), name(13, "daily")]
    );
    assert_eq!(
        make(4, Kind::Migration(4), one * 3),
        [v3.clone(), name(13, "daily"), name(14, "v4-migration")]
    );
    // With no daily copy left to remove, the oldest migration copy goes.
    assert_eq!(
        make(5, Kind::Daily, one * 2),
        [name(14, "v4-migration"), name(15, "daily")]
    );
    // The copy just made always stays.
    assert_eq!(make(6, Kind::Daily, 1), [name(16, "daily")]);
}

#[test]
fn a_migration_that_keeps_failing_keeps_the_copy_of_the_first_version() {
    let dir = tempfile::tempdir().unwrap();
    let (path, db) = half_migrated(dir.path());
    let stop = |_: &Connection, v: i64| match v {
        5 => Err(DbError::coded(DbCode::Internal, "stop")),
        _ => Ok(()),
    };
    // Version 4 works the first time; version 5 fails each time.
    for day in 0..3 {
        assert!(migrate_with_env(&db, &stop, &env(NOON + day * DAY)).is_err());
    }
    assert_eq!(applied(&db.writer()), 4);
    let made = names(&path);
    assert_eq!(made, [name(10, "v3-migration"), name(12, "v4-migration")]);
    for (name, version) in made.iter().zip([3, 4]) {
        let copy = Connection::open(copies::dir_for(&path).join(name)).unwrap();
        assert_eq!(applied(&copy), version);
    }
}

#[test]
fn a_daily_copy_is_made_once_a_day() {
    let dir = tempfile::tempdir().unwrap();
    let (path, _db) = with_notes(dir.path(), 5);
    let due = |ms| copies::daily_if_due(&path, &env(ms)).unwrap().is_some();
    assert!(due(NOON));
    assert!(!due(NOON + 23 * HOUR));
    assert!(due(NOON + 24 * HOUR));
    // A migration copy is that day's copy: under the size limit a daily one could push it out.
    copies::copy(&path, Kind::Migration(6), &env(NOON + 3 * DAY)).unwrap();
    assert!(!due(NOON + 3 * DAY + HOUR));
    assert!(due(NOON + 4 * DAY));
}

#[test]
fn a_clock_set_back_neither_stops_copies_nor_removes_the_new_ones() {
    let dir = tempfile::tempdir().unwrap();
    let (path, _db) = with_notes(dir.path(), 5);
    // Seven copies from a clock that was a year ahead.
    for i in 0..7 {
        copies::copy(&path, Kind::Daily, &env(NOON + (365 + i) * DAY)).unwrap();
    }
    for i in 0..3 {
        let made = copies::daily_if_due(&path, &env(NOON + i * DAY)).unwrap();
        assert!(made.is_some(), "day {i}");
        assert!(copies::daily_if_due(&path, &env(NOON + i * DAY + HOUR))
            .unwrap()
            .is_none());
    }
    let left = names(&path);
    assert_eq!(left.len(), 7);
    for d in 10..=12 {
        assert!(left.contains(&name(d, "daily")), "{left:?}");
    }
    // The oldest of the copies from ahead went first.
    assert!(left[3].starts_with("cboard-2027-01-13"), "{left:?}");
}

#[test]
fn too_little_space_makes_no_copy() {
    let dir = tempfile::tempdir().unwrap();
    let (path, _db) = with_notes(dir.path(), 500);
    let size = fs::metadata(&path).unwrap().len()
        + fs::metadata(dir.path().join("cboard.db-wal"))
            .unwrap()
            .len();
    let short = move |_: &Path| Ok(size + (1 << 30) - 1);
    let mut e = env(NOON);
    e.free_space = &short;
    let why = copies::copy(&path, Kind::Daily, &e)
        .unwrap_err()
        .to_string();
    assert!(why.contains("free space"), "{why}");
    assert_eq!(names(&path), [""; 0]);
    let enough = move |_: &Path| Ok(size + (1 << 30));
    e.free_space = &enough;
    copies::copy(&path, Kind::Daily, &e).unwrap();
}

/// A database that copies well but does not pass the check of the copy.
fn damage(db: &Db) {
    db.writer()
        .execute_batch(
            "CREATE TABLE bad (x INTEGER CHECK (x > 0));
             PRAGMA ignore_check_constraints = ON;
             INSERT INTO bad VALUES (-1);
             PRAGMA ignore_check_constraints = OFF;",
        )
        .unwrap();
}

#[test]
fn a_copy_that_fails_its_check_is_removed() {
    let dir = tempfile::tempdir().unwrap();
    let (path, db) = with_notes(dir.path(), 5);
    damage(&db);
    let why = copies::copy(&path, Kind::Daily, &env(NOON))
        .unwrap_err()
        .to_string();
    assert!(why.contains("the database may be damaged"), "{why}");
    assert_eq!(names(&path), [""; 0]);
}

/// Migrations 1 to 3 applied, the rest pending.
fn half_migrated(dir: &Path) -> (PathBuf, Db) {
    let (path, db) = open(dir);
    let stop = |_: &Connection, v: i64| match v {
        4 => Err(DbError::coded(DbCode::Internal, "stop")),
        _ => Ok(()),
    };
    assert!(migrate_with_hook(&db, &stop).is_err());
    (path, db)
}

fn applied(c: &Connection) -> i64 {
    count(c, "SELECT max(version) FROM schema_migrations")
}

#[test]
fn the_copy_before_a_migration_holds_the_old_schema() {
    let dir = tempfile::tempdir().unwrap();
    let (path, db) = half_migrated(dir.path());
    // A new database makes none.
    assert_eq!(names(&path), [""; 0]);

    assert_eq!(
        migrate_with_env(&db, &|_, _| Ok(()), &env(NOON)).unwrap(),
        [4, 5, 6]
    );

    assert_eq!(names(&path), [name(10, "v3-migration")]);
    let copy = Connection::open(copies::dir_for(&path).join(name(10, "v3-migration"))).unwrap();
    assert_eq!(applied(&copy), 3);
    assert_eq!(applied(&db.writer()), 6);
    // Nothing pending.
    migrate_with_env(&db, &|_, _| Ok(()), &env(NOON + DAY)).unwrap();
    assert_eq!(names(&path), [name(10, "v3-migration")]);
}

#[test]
fn new_and_in_memory_databases_make_no_copy() {
    let dir = tempfile::tempdir().unwrap();
    let (path, db) = open(dir.path());
    let none = |_: &Path| Ok(0);
    let mut e = env(NOON);
    e.free_space = &none;
    assert_eq!(migrate_with_env(&db, &|_, _| Ok(()), &e).unwrap().len(), 6);
    assert_eq!(names(&path), [""; 0]);
    let memory = Db::open_in_memory().unwrap();
    migrate_with_env(&memory, &|_, _| Ok(()), &e).unwrap();
}

#[test]
fn a_failed_copy_stops_the_migration_and_changes_nothing() {
    type Break = fn(&Db, &Path);
    let cases: [(Break, u64); 3] = [
        (|_, _| {}, 0),
        (|db, _| damage(db), u64::MAX),
        // A file where the folder should be.
        (
            |_, path| fs::write(copies::dir_for(path), "not a folder").unwrap(),
            u64::MAX,
        ),
    ];
    for (breaking, free) in cases {
        let dir = tempfile::tempdir().unwrap();
        let (path, db) = half_migrated(dir.path());
        // The folder is only there for the last case.
        let _ = fs::remove_dir_all(copies::dir_for(&path));
        breaking(&db, &path);
        let space = move |_: &Path| Ok(free);
        let mut e = env(NOON);
        e.free_space = &space;
        let schema = "SELECT count(*) FROM sqlite_master";
        let before = count(&db.writer(), schema);

        let why = migrate_with_env(&db, &|_, _| Ok(()), &e)
            .unwrap_err()
            .to_string();

        for part in ["could not copy", "Nothing was changed", "backups"] {
            assert!(why.contains(part), "no {part:?} in {why}");
        }
        assert_eq!(applied(&db.writer()), 3);
        assert_eq!(count(&db.writer(), schema), before);
        assert!(names(&path).iter().all(|n| !n.contains("cboard-")));
    }
}

#[test]
fn two_processes_that_start_together_make_one_copy() {
    let dir = tempfile::tempdir().unwrap();
    let (path, db) = half_migrated(dir.path());
    drop(db);
    let start = std::sync::Barrier::new(4);
    let mut ran: Vec<i64> = std::thread::scope(|s| {
        let all: Vec<_> = (0..4)
            .map(|i| {
                let (path, start) = (&path, &start);
                s.spawn(move || {
                    let db = Db::open(path).unwrap();
                    start.wait();
                    migrate_with_env(&db, &|_, _| Ok(()), &env(NOON + i)).unwrap()
                })
            })
            .collect();
        all.into_iter().flat_map(|t| t.join().unwrap()).collect()
    });
    ran.sort();
    assert_eq!(ran, [4, 5, 6]);
    let made = names(&path);
    assert_eq!(made.len(), 1, "{made:?}");
    let copy = Connection::open(copies::dir_for(&path).join(&made[0])).unwrap();
    assert_eq!(applied(&copy), 3);
}

#[test]
fn migrate_makes_a_copy_too() {
    let dir = tempfile::tempdir().unwrap();
    let (path, db) = half_migrated(dir.path());
    migrate(&db).unwrap();
    assert_eq!(names(&path).len(), 1);
}

#[test]
fn the_status_reports_the_last_copy_and_tells_of_a_failure_once() {
    let dir = tempfile::tempdir().unwrap();
    let (path, _db) = with_notes(dir.path(), 5);
    let status = CopyStatus::default();
    copies::tick(&path, &env(NOON), &status);
    assert_eq!(status.last_copy(), Some(Timestamp::from_unix_ms(NOON)));
    assert_eq!(status.error(), None);

    let none = |_: &Path| Ok(0);
    let mut full = env(NOON + DAY);
    full.free_space = &none;
    copies::tick(&path, &full, &status);
    assert!(status.take_new_failure().unwrap().contains("free space"));
    copies::tick(&path, &full, &status);
    assert_eq!(status.take_new_failure(), None);
    assert!(status.error().unwrap().contains("free space"));
    assert_eq!(status.last_copy(), Some(Timestamp::from_unix_ms(NOON)));

    copies::tick(&path, &env(NOON + DAY + HOUR), &status);
    assert_eq!(status.error(), None);
    full.now = Timestamp::from_unix_ms(NOON + 3 * DAY);
    copies::tick(&path, &full, &status);
    assert!(status.take_new_failure().is_some());
}

#[cfg(unix)]
#[test]
fn only_the_owner_can_read_the_copies() {
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::tempdir().unwrap();
    let (path, _db) = with_notes(dir.path(), 5);
    let made = copies::copy(&path, Kind::Daily, &env(NOON)).unwrap();
    let mode = |p: &Path| fs::metadata(p).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode(&copies::dir_for(&path)), 0o700);
    assert_eq!(mode(&made), 0o600);
}
