use cboard_core::{seams::SystemIdGen, time::Timestamp};
use cboard_storage::{
    copies::{self, Env, Kind, Limits},
    migrate::migrate,
    projects,
    restore::{restore, restore_with_step, Restored},
    users, Db, DbError,
};
use rusqlite::Connection;
use std::{
    fs, io,
    path::{Path, PathBuf},
    time::Duration,
};

const DAY: i64 = 86_400_000;
/// 2026-01-10T12:00:00Z.
const NOON: i64 = 1_768_046_400_000;
const NOW: Duration = Duration::ZERO;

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

fn at(ms: i64) -> Timestamp {
    Timestamp::from_unix_ms(ms)
}

fn open(path: &Path) -> Db {
    let db = Db::open(path).unwrap();
    migrate(&db).unwrap();
    db
}

fn add_project(db: &Db, title: &str) -> String {
    let user = "01900000-0000-7000-8000-000000000001";
    db.write(|c| {
        c.execute(
            "INSERT OR IGNORE INTO users (id, display_name, created_at) VALUES (?1, 'You', 'x')",
            [user],
        )
    })
    .map(drop)
    .or_else(|_| db.write(|c| users::create(c, at(NOON), user, None, Some("You"))))
    .unwrap();
    let p = projects::create(db, &SystemIdGen, at(NOON), user, title, "private").unwrap();
    p["id"].as_str().unwrap().to_owned()
}

fn titles(db_path: &Path) -> Vec<String> {
    let c = Connection::open(db_path).unwrap();
    let mut st = c
        .prepare("SELECT title FROM projects ORDER BY title")
        .unwrap();
    let rows = st.query_map([], |r| r.get(0)).unwrap();
    rows.map(Result::unwrap).collect()
}

/// A database that had the project "old" when the returned copy was made and has "new" too now.
fn old_and_new(dir: &Path) -> (PathBuf, String) {
    let path = dir.join("cboard.db");
    let db = open(&path);
    add_project(&db, "old");
    let copy = copies::copy(&path, Kind::Daily, &env(NOON)).unwrap();
    add_project(&db, "new");
    (path, file_name(&copy))
}

fn file_name(path: &Path) -> String {
    path.file_name().unwrap().to_str().unwrap().to_owned()
}

fn names(db_path: &Path) -> Vec<String> {
    let mut names: Vec<String> = fs::read_dir(copies::dir_for(db_path))
        .unwrap()
        .map(|e| e.unwrap().file_name().into_string().unwrap())
        .filter(|n| n != ".lock")
        .collect();
    names.sort();
    names
}

fn refused(result: Result<Restored, DbError>) -> String {
    result.expect_err("the restore went through").to_string()
}

#[test]
fn a_restore_brings_the_copy_back_and_keeps_what_was_there() {
    let dir = tempfile::tempdir().unwrap();
    let (path, name) = old_and_new(dir.path());

    let done = restore(&path, &name, &env(NOON + DAY), NOW).unwrap();

    assert_eq!(done.at, at(NOON));
    assert_eq!(titles(&path), ["old"]);
    let before = done.before.unwrap();
    assert_eq!(titles(&before), ["new", "old"]);
    assert_eq!(names(&path).len(), 2, "{:?}", names(&path));
    let listed = copies::copies_of(&path);
    assert_eq!(listed[0].kind, Kind::Restore);
    assert_eq!(listed[0].name(), file_name(&before));
    assert_eq!(listed[1].name(), name);

    // The database opens as usual, and the restore can be undone.
    drop(open(&path));
    restore(&path, &file_name(&before), &env(NOON + 2 * DAY), NOW).unwrap();
    assert_eq!(titles(&path), ["new", "old"]);
}

#[test]
fn every_peer_id_is_new_after_a_restore() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("cboard.db");
    let db = open(&path);
    for (i, title) in ["one", "two"].iter().enumerate() {
        let id = add_project(&db, title);
        db.write(|c| {
            c.execute(
                "INSERT INTO project_crdt_state (project_id, snapshot, peer_id) VALUES (?1, x'', ?2)",
                (&id, 100 + i as i64),
            )?;
            c.execute(
                "INSERT INTO project_sync_rooms (project_id, room_id, relay_url, share_token,
                   peer_id, loro_snapshot, last_synced_vv)
                 VALUES (?1, ?1, 'http://127.0.0.1:9', 't', ?2, x'', x'')",
                (&id, 200 + i as i64),
            )
        })
        .unwrap();
    }
    let copy = copies::copy(&path, Kind::Daily, &env(NOON)).unwrap();
    drop(db);
    let peers = |path: &Path| -> Vec<i64> {
        let c = Connection::open(path).unwrap();
        let mut st = c
            .prepare(
                "SELECT peer_id FROM project_crdt_state
                 UNION ALL SELECT peer_id FROM project_sync_rooms",
            )
            .unwrap();
        let rows = st.query_map([], |r| r.get(0)).unwrap();
        rows.map(Result::unwrap).collect()
    };
    let old = peers(&copy);

    restore(&path, &file_name(&copy), &env(NOON + DAY), NOW).unwrap();

    let new = peers(&path);
    assert_eq!(new.len(), 4);
    let mut all = [old.clone(), new.clone()].concat();
    all.sort();
    all.dedup();
    assert_eq!(all.len(), 8, "{old:?} {new:?}");
    assert!(new.iter().all(|&p| p > 1));
    assert_eq!(peers(&copy), old, "the copy was changed");
}

#[test]
fn a_database_in_use_is_not_restored() {
    let dir = tempfile::tempdir().unwrap();
    let (path, name) = old_and_new(dir.path());
    let other = Db::open(&path).unwrap();
    let why = refused(restore(&path, &name, &env(NOON + DAY), NOW));
    assert!(why.contains("in use"), "{why}");
    assert_eq!(names(&path), std::slice::from_ref(&name));
    assert_eq!(titles(&path), ["new", "old"]);
    drop(other);
    restore(&path, &name, &env(NOON + DAY), NOW).unwrap();
}

#[test]
fn a_restore_waits_for_a_database_that_is_being_closed() {
    let dir = tempfile::tempdir().unwrap();
    let (path, name) = old_and_new(dir.path());
    let other = Db::open(&path).unwrap();
    let closing = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(300));
        drop(other);
    });
    restore(&path, &name, &env(NOON + DAY), Duration::from_secs(30)).unwrap();
    closing.join().unwrap();
}

/// An older cboard, or another program, takes no lock file.
#[test]
fn a_connection_that_holds_no_lock_file_is_noticed() {
    let dir = tempfile::tempdir().unwrap();
    let (path, name) = old_and_new(dir.path());
    let other = Connection::open(&path).unwrap();
    other
        .query_row("SELECT count(*) FROM projects", [], |_| Ok(()))
        .unwrap();
    let why = refused(restore(&path, &name, &env(NOON + DAY), NOW));
    assert!(why.contains("in use"), "{why}");
    assert_eq!(titles(&path), ["new", "old"]);
}

#[test]
fn a_copy_that_is_damaged_foreign_or_newer_changes_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let (path, good) = old_and_new(dir.path());
    let folder = copies::dir_for(&path);
    let bad = |day: i64| format!("cboard-2026-01-{day:02}T12-00-00.000Z-daily.db");

    fs::write(folder.join(bad(1)), "not a database at all").unwrap();
    let cut = fs::read(folder.join(&good)).unwrap();
    fs::write(folder.join(bad(2)), &cut[..cut.len() / 2]).unwrap();
    fs::write(folder.join(bad(3)), "").unwrap();
    Connection::open(folder.join(bad(4)))
        .unwrap()
        .execute_batch("CREATE TABLE projects (title TEXT)")
        .unwrap();
    fs::copy(folder.join(&good), folder.join(bad(5))).unwrap();
    Connection::open(folder.join(bad(5)))
        .unwrap()
        .execute_batch("INSERT INTO schema_migrations (version, name) VALUES (999, 'later')")
        .unwrap();
    // Right version numbers, another program's names.
    fs::copy(folder.join(&good), folder.join(bad(6))).unwrap();
    Connection::open(folder.join(bad(6)))
        .unwrap()
        .execute_batch("UPDATE schema_migrations SET name = 'theirs' WHERE version = 1")
        .unwrap();

    let before = names(&path);
    for (day, part) in [
        (1, "damaged"),
        (2, "damaged"),
        (3, "not a cboard database"),
        (4, "not a cboard database"),
        (5, "newer version"),
        (6, "not a cboard database"),
        (7, "no copy"),
    ] {
        let why = refused(restore(&path, &bad(day), &env(NOON + DAY), NOW));
        assert!(why.contains(part), "{day}: {why}");
        assert_eq!(names(&path), before, "{day}");
    }
    for name in ["../cboard.db", "cboard.db", ""] {
        let why = refused(restore(&path, name, &env(NOON + DAY), NOW));
        assert!(why.contains("no copy"), "{name}: {why}");
    }
    assert_eq!(titles(&path), ["new", "old"]);
}

#[test]
fn too_little_space_changes_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let (path, name) = old_and_new(dir.path());
    // Room for one more copy of the database, not for all a restore writes.
    let size = fs::metadata(&path).unwrap().len();
    let free = move |_: &Path| Ok(size * 2);
    let mut e = env(NOON + DAY);
    e.free_space = &free;
    e.limits.spare_bytes = 0;
    let why = refused(restore(&path, &name, &e, NOW));
    assert!(why.contains("not enough free space"), "{why}");
    assert_eq!(names(&path), [name]);
    assert_eq!(titles(&path), ["new", "old"]);
}

#[test]
fn a_current_database_that_cannot_be_copied_is_left_alone() {
    let dir = tempfile::tempdir().unwrap();
    let (path, name) = old_and_new(dir.path());
    fs::write(&path, "garbage".repeat(1000)).unwrap();
    for side in ["cboard.db-wal", "cboard.db-shm"] {
        let _ = fs::remove_file(dir.path().join(side));
    }
    let why = refused(restore(&path, &name, &env(NOON + DAY), NOW));
    assert!(why.contains("Nothing was changed"), "{why}");
    assert_eq!(fs::read_to_string(&path).unwrap(), "garbage".repeat(1000));
    assert_eq!(names(&path), [name]);
}

#[test]
fn a_missing_database_is_put_back() {
    let dir = tempfile::tempdir().unwrap();
    let (path, name) = old_and_new(dir.path());
    fs::remove_file(&path).unwrap();
    let done = restore(&path, &name, &env(NOON + DAY), NOW).unwrap();
    assert_eq!(done.before, None);
    assert_eq!(titles(&path), ["old"]);
}

/// A copy of a few MB, so that SQLite writes to the WAL before the commit.
fn big_old_and_new(dir: &Path) -> (PathBuf, String) {
    let path = dir.join("cboard.db");
    let db = open(&path);
    db.write(|c| {
        c.execute_batch(
            "CREATE TABLE filler (body BLOB);
             WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n WHERE i < 8000)
             INSERT INTO filler SELECT randomblob(1000) FROM n;",
        )
    })
    .unwrap();
    add_project(&db, "old");
    let copy = copies::copy(&path, Kind::Daily, &env(NOON)).unwrap();
    db.write(|c| c.execute_batch("UPDATE filler SET body = zeroblob(1000)"))
        .unwrap();
    add_project(&db, "new");
    (path, file_name(&copy))
}

fn assert_still_current(path: &Path) {
    assert_eq!(titles(path), ["new", "old"]);
    let c = Connection::open(path).unwrap();
    let (check, zeros): (String, i64) = c
        .query_row(
            "SELECT (SELECT * FROM pragma_quick_check),
                    (SELECT count(*) FROM filler WHERE body = zeroblob(1000))",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .unwrap();
    assert_eq!((check.as_str(), zeros), ("ok", 8000));
}

#[test]
fn a_restore_that_fails_half_way_leaves_the_database_whole() {
    let dir = tempfile::tempdir().unwrap();
    let (path, name) = big_old_and_new(dir.path());
    let mut steps = 0;
    let why = refused(restore_with_step(
        &path,
        &name,
        &env(NOON + DAY),
        NOW,
        &mut || {
            steps += 1;
            match steps {
                20 => Err(DbError::Setup("the disk is full".into())),
                _ => Ok(()),
            }
        },
    ));
    assert!(why.contains("the disk is full"), "{why}");
    assert_still_current(&path);
    // Only the copy made first and the one asked for.
    assert_eq!(names(&path).len(), 2, "{:?}", names(&path));
    restore(&path, &name, &env(NOON + 2 * DAY), NOW).unwrap();
    assert_eq!(titles(&path), ["old"]);
}

/// The test runs itself again as the process that dies.
#[test]
fn a_crash_half_way_leaves_the_database_whole() {
    const CHILD: &str = "CBOARD_TEST_CRASH_IN";
    if let Ok(dir) = std::env::var(CHILD) {
        let dir = PathBuf::from(dir);
        let path = dir.join("cboard.db");
        let name = copies::copies_of(&path)[0].name();
        let mut steps = 0;
        let _ = restore_with_step(&path, &name, &env(NOON + DAY), NOW, &mut || {
            steps += 1;
            if steps == 20 {
                let wal = fs::metadata(dir.join("cboard.db-wal")).map_or(0, |m| m.len());
                fs::write(dir.join("wal-bytes"), wal.to_string()).unwrap();
                std::process::abort();
            }
            Ok(())
        });
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let (path, name) = big_old_and_new(dir.path());
    let child = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "a_crash_half_way_leaves_the_database_whole"])
        .env(CHILD, dir.path())
        .output()
        .unwrap();
    assert!(!child.status.success());
    let wal: u64 = fs::read_to_string(dir.path().join("wal-bytes"))
        .expect("the child did not reach the step")
        .parse()
        .unwrap();
    assert!(wal > 1 << 20, "nothing had been written: {wal}");
    assert_still_current(&path);
    restore(&path, &name, &env(NOON + 2 * DAY), NOW).unwrap();
    assert_eq!(titles(&path), ["old"]);
}

#[test]
fn the_last_two_copies_before_a_restore_stay_and_never_the_one_restored() {
    let dir = tempfile::tempdir().unwrap();
    let (path, daily) = old_and_new(dir.path());
    let mut befores = Vec::new();
    for day in 1..=3 {
        let done = restore(&path, &daily, &env(NOON + day * DAY), NOW).unwrap();
        befores.push(file_name(&done.before.unwrap()));
    }
    assert_eq!(
        names(&path),
        [daily.clone(), befores[1].clone(), befores[2].clone()]
    );
    // The older one is restored: it stays, though it is the one rotation would take.
    let done = restore(&path, &befores[1], &env(NOON + 4 * DAY), NOW).unwrap();
    let newest = file_name(&done.before.unwrap());
    assert_eq!(names(&path), [daily.clone(), befores[1].clone(), newest]);

    // Past the size limit the daily copy goes first, and the one restored still stays.
    let mut e = env(NOON + 5 * DAY);
    e.limits.total_bytes = 1;
    let done = restore(&path, &befores[1], &e, NOW).unwrap();
    assert_eq!(
        names(&path),
        [befores[1].clone(), file_name(&done.before.unwrap())]
    );
}
