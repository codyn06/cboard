use cboard_core::{seams::SystemIdGen, time::Timestamp};
use cboard_storage::{
    copies::{self, Env, Kind, Limits},
    migrate::migrate,
    projects,
    restore::{restore, restore_with_step, Damaged, Restored, Step},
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

    let done = restore(&path, &name, &env(NOON + DAY), NOW, Damaged::Refuse).unwrap();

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
    restore(
        &path,
        &file_name(&before),
        &env(NOON + 2 * DAY),
        NOW,
        Damaged::Refuse,
    )
    .unwrap();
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

    restore(
        &path,
        &file_name(&copy),
        &env(NOON + DAY),
        NOW,
        Damaged::Refuse,
    )
    .unwrap();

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
    let why = refused(restore(
        &path,
        &name,
        &env(NOON + DAY),
        NOW,
        Damaged::Refuse,
    ));
    assert!(why.contains("in use"), "{why}");
    assert_eq!(names(&path), std::slice::from_ref(&name));
    assert_eq!(titles(&path), ["new", "old"]);
    drop(other);
    restore(&path, &name, &env(NOON + DAY), NOW, Damaged::Refuse).unwrap();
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
    restore(
        &path,
        &name,
        &env(NOON + DAY),
        Duration::from_secs(30),
        Damaged::Refuse,
    )
    .unwrap();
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
    let why = refused(restore(
        &path,
        &name,
        &env(NOON + DAY),
        NOW,
        Damaged::Refuse,
    ));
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
        let why = refused(restore(
            &path,
            &bad(day),
            &env(NOON + DAY),
            NOW,
            Damaged::Refuse,
        ));
        assert!(why.contains(part), "{day}: {why}");
        assert_eq!(names(&path), before, "{day}");
    }
    for name in ["../cboard.db", "cboard.db", ""] {
        let why = refused(restore(&path, name, &env(NOON + DAY), NOW, Damaged::Refuse));
        assert!(why.contains("no copy"), "{name}: {why}");
    }
    assert_eq!(titles(&path), ["new", "old"]);
}

#[test]
fn too_little_space_changes_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let (path, name) = old_and_new(dir.path());
    let size = fs::metadata(copies::dir_for(&path).join(&name))
        .unwrap()
        .len();
    let free = move |_: &Path| Ok(size - 1);
    let mut e = env(NOON + DAY);
    e.free_space = &free;
    e.limits.spare_bytes = 0;
    let why = refused(restore(&path, &name, &e, NOW, Damaged::Refuse));
    assert!(why.contains("not enough free space"), "{why}");
    assert_eq!(names(&path), [name]);
    assert_eq!(titles(&path), ["new", "old"]);
}

/// The files of a damaged database, and what they held.
type Files = Vec<(&'static str, Vec<u8>)>;

fn files(dir: &Path) -> Files {
    ["cboard.db", "cboard.db-wal"]
        .into_iter()
        .filter_map(|n| Some((n, fs::read(dir.join(n)).ok()?)))
        .collect()
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum Harm {
    /// Nonsense from the first byte.
    Everything,
    /// The second half of the file.
    Half,
    /// One page of an index.
    OnePage,
}

/// Damages the database and leaves the WAL of a crash beside it.
fn damage(dir: &Path, path: &Path, harm: Harm) -> Files {
    if harm == Harm::Everything {
        fs::write(path, "garbage".repeat(1000)).unwrap();
        fs::write(dir.join("cboard.db-wal"), "also garbage").unwrap();
        return files(dir);
    }
    let live = Connection::open(path).unwrap();
    live.execute_batch("PRAGMA wal_checkpoint(TRUNCATE); CREATE TABLE late (x);")
        .unwrap();
    let (page, size): (usize, usize) = live
        .query_row(
            "SELECT rootpage, page_size FROM sqlite_schema, pragma_page_size
              WHERE name = 'projects_owner'",
            [],
            |r| Ok((r.get::<_, i64>(0)? as usize, r.get::<_, i64>(1)? as usize)),
        )
        .unwrap();
    let wal = fs::read(dir.join("cboard.db-wal")).unwrap();
    let mut bytes = fs::read(path).unwrap();
    drop(live);
    assert!(!wal.is_empty());
    match harm {
        Harm::OnePage => bytes[(page - 1) * size..page * size].fill(0xA5),
        _ => {
            let middle = bytes.len() / 2;
            bytes[middle..].fill(0xA5);
        }
    }
    fs::write(path, &bytes).unwrap();
    fs::write(dir.join("cboard.db-wal"), &wal).unwrap();
    files(dir)
}

#[test]
fn a_damaged_database_is_replaced_only_when_asked_and_its_files_are_kept_as_they_were() {
    for harm in [Harm::Everything, Harm::Half, Harm::OnePage] {
        let dir = tempfile::tempdir().unwrap();
        let (path, name) = old_and_new(dir.path());
        let was = damage(dir.path(), &path, harm);

        let e = restore(&path, &name, &env(NOON + DAY), NOW, Damaged::Refuse).unwrap_err();
        assert!(matches!(e, DbError::Damaged(_)), "{harm:?}: {e}");
        assert_eq!(files(dir.path()), was, "refusing changed the files");
        assert_eq!(names(&path), std::slice::from_ref(&name));

        let done = restore(&path, &name, &env(NOON + DAY), NOW, Damaged::SetAside).unwrap();
        assert_eq!(titles(&path), ["old"]);
        // Nothing of the old WAL got into the new database.
        let (check, late): (String, bool) = Connection::open(&path)
            .unwrap()
            .query_row(
                "SELECT (SELECT * FROM pragma_quick_check),
                        EXISTS (SELECT 1 FROM sqlite_schema WHERE name = 'late')",
                [],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .unwrap();
        assert_eq!((check.as_str(), late), ("ok", false), "{harm:?}");
        assert_eq!(done.before, None);
        let aside = done.set_aside.expect("the folder with the damaged files");
        assert_eq!(aside.parent().unwrap(), copies::dir_for(&path));
        assert_eq!(files(&aside), was);
        // Not offered as a copy, and not counted or removed as one.
        assert_eq!(copies::copies_of(&path).len(), 1);
        drop(open(&path));
        copies::copy(&path, Kind::Daily, &env(NOON + 9 * DAY)).unwrap();
        assert_eq!(files(&aside), was);
    }
}

#[test]
fn a_healthy_database_is_kept_as_a_copy_also_when_a_damaged_one_would_be_set_aside() {
    let dir = tempfile::tempdir().unwrap();
    let (path, name) = old_and_new(dir.path());
    let done = restore(&path, &name, &env(NOON + DAY), NOW, Damaged::SetAside).unwrap();
    assert_eq!(done.set_aside, None);
    assert_eq!(titles(&done.before.unwrap()), ["new", "old"]);
}

#[test]
fn a_damaged_database_in_use_is_not_replaced() {
    let dir = tempfile::tempdir().unwrap();
    let (path, name) = old_and_new(dir.path());
    let other = Db::open(&path).unwrap();
    let why = refused(restore(
        &path,
        &name,
        &env(NOON + DAY),
        NOW,
        Damaged::SetAside,
    ));
    assert!(why.contains("in use"), "{why}");
    drop(other);
}

/// The copy made of the database is not a second name of the file now in use.
#[test]
fn writing_after_a_restore_does_not_change_the_copies() {
    let dir = tempfile::tempdir().unwrap();
    let (path, name) = old_and_new(dir.path());
    let done = restore(&path, &name, &env(NOON + DAY), NOW, Damaged::Refuse).unwrap();
    let db = open(&path);
    add_project(&db, "later");
    drop(db);
    assert_eq!(titles(&path), ["later", "old"]);
    assert_eq!(titles(&done.before.unwrap()), ["new", "old"]);
    assert_eq!(titles(&copies::dir_for(&path).join(&name)), ["old"]);
}

#[test]
fn a_missing_database_is_put_back() {
    let dir = tempfile::tempdir().unwrap();
    let (path, name) = old_and_new(dir.path());
    fs::remove_file(&path).unwrap();
    let done = restore(&path, &name, &env(NOON + DAY), NOW, Damaged::Refuse).unwrap();
    assert_eq!(done.before, None);
    assert_eq!(titles(&path), ["old"]);
}

const STEPS: [Step; 3] = [Step::Checked, Step::Kept, Step::Replaced];

#[test]
fn a_restore_that_fails_half_way_leaves_the_database_whole() {
    for (healthy, at) in [
        (true, Step::Checked),
        (true, Step::Kept),
        (false, Step::Checked),
        (false, Step::Kept),
        (false, Step::LogAside),
    ] {
        let dir = tempfile::tempdir().unwrap();
        let (path, name) = old_and_new(dir.path());
        let was = (!healthy).then(|| damage(dir.path(), &path, Harm::Half));
        let why = refused(restore_with_step(
            &path,
            &name,
            &env(NOON + DAY),
            NOW,
            Damaged::SetAside,
            &mut |step| match step == at {
                true => Err(DbError::Setup("the disk is full".into())),
                false => Ok(()),
            },
        ));
        assert!(why.contains("the disk is full"), "{why}");
        match was {
            Some(was) => assert_eq!(files(dir.path()), was, "{at:?}"),
            None => assert_eq!(titles(&path), ["new", "old"], "{at:?}"),
        }
        assert_eq!(names(&path), std::slice::from_ref(&name), "{at:?}");
        restore(&path, &name, &env(NOON + DAY), NOW, Damaged::SetAside).unwrap();
        assert_eq!(titles(&path), ["old"]);
    }
}

/// The test runs itself again as the process that dies.
#[test]
fn a_crash_half_way_leaves_the_old_or_the_new_database_whole() {
    const DIR: &str = "CBOARD_TEST_CRASH_IN";
    const AT: &str = "CBOARD_TEST_CRASH_AT";
    if let Ok(dir) = std::env::var(DIR) {
        let at = STEPS[std::env::var(AT).unwrap().parse::<usize>().unwrap()];
        let path = PathBuf::from(dir).join("cboard.db");
        let name = copies::copies_of(&path)[0].name();
        let _ = restore_with_step(
            &path,
            &name,
            &env(NOON + DAY),
            NOW,
            Damaged::Refuse,
            &mut |step| match step == at {
                true => std::process::abort(),
                false => Ok(()),
            },
        );
        return;
    }
    for (i, step) in STEPS.into_iter().enumerate() {
        let dir = tempfile::tempdir().unwrap();
        let (path, name) = old_and_new(dir.path());
        let child = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "a_crash_half_way_leaves_the_old_or_the_new_database_whole",
            ])
            .env(DIR, dir.path())
            .env(AT, i.to_string())
            .output()
            .unwrap();
        assert!(!child.status.success(), "{step:?} was not reached");

        let replaced = step == Step::Replaced;
        let expected: &[&str] = if replaced { &["old"] } else { &["new", "old"] };
        assert_eq!(titles(&path), expected, "{step:?}");
        // The next thing done with the copies clears up. What is written meanwhile stays out of them.
        let db = open(&path);
        add_project(&db, "after the crash");
        copies::copy(&path, Kind::Daily, &env(NOON + 2 * DAY)).unwrap();
        drop(db);
        let befores: Vec<_> = copies::copies_of(&path)
            .into_iter()
            .filter(|c| c.kind == Kind::Restore)
            .collect();
        assert_eq!(befores.len(), usize::from(replaced), "{step:?}");
        for before in &befores {
            assert_eq!(titles(&before.path), ["new", "old"]);
        }
        assert_eq!(names(&path).len(), 2 + befores.len(), "{:?}", names(&path));
        restore(&path, &name, &env(NOON + 3 * DAY), NOW, Damaged::Refuse).unwrap();
        assert_eq!(titles(&path), ["old"]);
    }
}

/// A virus scanner may take the prepared copy away at any moment.
#[test]
fn nothing_is_lost_when_the_prepared_copy_disappears() {
    for healthy in [true, false] {
        let dir = tempfile::tempdir().unwrap();
        let (path, name) = old_and_new(dir.path());
        let was = (!healthy).then(|| damage(dir.path(), &path, Harm::OnePage));
        let last = if healthy { Step::Kept } else { Step::LogAside };
        let staged = copies::dir_for(&path).join("restore.staged");
        let why = refused(restore_with_step(
            &path,
            &name,
            &env(NOON + DAY),
            NOW,
            Damaged::SetAside,
            &mut |step| {
                if step == last {
                    fs::remove_file(&staged).unwrap();
                }
                Ok(())
            },
        ));
        assert!(why.contains("Nothing was changed"), "{why}");
        match was {
            Some(was) => assert_eq!(files(dir.path()), was),
            None => assert_eq!(titles(&path), ["new", "old"]),
        }
        // No second name of the database in use is left as a copy.
        assert_eq!(names(&path), [name]);
    }
}

/// Between the two renames the damaged database lies there without its WAL.
#[test]
fn a_crash_while_a_damaged_database_is_set_aside_loses_nothing_of_it() {
    const DIR: &str = "CBOARD_TEST_CRASH_DAMAGED_IN";
    if let Ok(dir) = std::env::var(DIR) {
        let path = PathBuf::from(dir).join("cboard.db");
        let name = copies::copies_of(&path)[0].name();
        let _ = restore_with_step(
            &path,
            &name,
            &env(NOON + DAY),
            NOW,
            Damaged::SetAside,
            &mut |step| match step == Step::LogAside {
                true => std::process::abort(),
                false => Ok(()),
            },
        );
        return;
    }
    let crashed = || {
        let dir = tempfile::tempdir().unwrap();
        let (path, name) = old_and_new(dir.path());
        let was = damage(dir.path(), &path, Harm::OnePage);
        let child = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "a_crash_while_a_damaged_database_is_set_aside_loses_nothing_of_it",
            ])
            .env(DIR, dir.path())
            .output()
            .unwrap();
        assert!(!child.status.success(), "the step was not reached");
        assert!(!dir.path().join("cboard.db-wal").exists());
        (dir, path, name, was)
    };

    // The next start opens it with everything that was committed.
    let (_dir, path, ..) = crashed();
    let db = Db::open(&path).unwrap();
    let late: bool = db
        .writer()
        .query_row(
            "SELECT EXISTS (SELECT 1 FROM sqlite_schema WHERE name = 'late')",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert!(late, "what was only in the WAL is gone");
    drop(db);

    // Another restore finds the files as they were.
    let (dir, path, name, was) = crashed();
    let e = restore(&path, &name, &env(NOON + 2 * DAY), NOW, Damaged::Refuse).unwrap_err();
    assert!(matches!(e, DbError::Damaged(_)), "{e}");
    assert_eq!(files(dir.path()), was);
    let done = restore(&path, &name, &env(NOON + 2 * DAY), NOW, Damaged::SetAside).unwrap();
    assert_eq!(files(&done.set_aside.unwrap()), was);
    assert_eq!(titles(&path), ["old"]);
    let left: Vec<_> = fs::read_dir(dir.path())
        .unwrap()
        .map(|e| e.unwrap().file_name().into_string().unwrap())
        .filter(|n| n.contains("-wal"))
        .collect();
    assert!(left.is_empty(), "{left:?}");
}

/// The only copy of the old database could not get its name yet.
#[test]
fn a_restore_waits_until_the_one_before_has_ended() {
    let dir = tempfile::tempdir().unwrap();
    let (path, name) = old_and_new(dir.path());
    let done = restore(&path, &name, &env(NOON + DAY), NOW, Damaged::Refuse).unwrap();
    let before = done.before.unwrap();
    let kept = before.with_file_name(format!("{}.kept", file_name(&before)));
    fs::rename(&before, &kept).unwrap();
    // Nothing can be renamed over a folder that holds something.
    fs::create_dir(&before).unwrap();
    fs::write(before.join("x"), "x").unwrap();

    let why = refused(restore(
        &path,
        &name,
        &env(NOON + 2 * DAY),
        NOW,
        Damaged::Refuse,
    ));
    assert!(why.contains("earlier restore"), "{why}");
    assert_eq!(titles(&kept), ["new", "old"]);

    fs::remove_dir_all(&before).unwrap();
    restore(&path, &name, &env(NOON + 2 * DAY), NOW, Damaged::Refuse).unwrap();
    assert_eq!(titles(&before), ["new", "old"]);
}

#[cfg(unix)]
#[test]
fn a_database_that_is_a_link_is_left_alone() {
    let dir = tempfile::tempdir().unwrap();
    let (path, name) = old_and_new(dir.path());
    let real = dir.path().join("elsewhere.db");
    fs::rename(&path, &real).unwrap();
    std::os::unix::fs::symlink(&real, &path).unwrap();
    let why = refused(restore(
        &path,
        &name,
        &env(NOON + DAY),
        NOW,
        Damaged::Refuse,
    ));
    assert!(why.contains("link"), "{why}");
    assert_eq!(titles(&real), ["new", "old"]);
}

#[test]
fn the_last_two_copies_before_a_restore_stay_and_never_the_one_restored() {
    let dir = tempfile::tempdir().unwrap();
    let (path, daily) = old_and_new(dir.path());
    let mut befores = Vec::new();
    for day in 1..=3 {
        let done = restore(&path, &daily, &env(NOON + day * DAY), NOW, Damaged::Refuse).unwrap();
        befores.push(file_name(&done.before.unwrap()));
    }
    assert_eq!(
        names(&path),
        [daily.clone(), befores[1].clone(), befores[2].clone()]
    );
    // The older one is restored: it stays, though it is the one rotation would take.
    let done = restore(
        &path,
        &befores[1],
        &env(NOON + 4 * DAY),
        NOW,
        Damaged::Refuse,
    )
    .unwrap();
    let newest = file_name(&done.before.unwrap());
    assert_eq!(names(&path), [daily.clone(), befores[1].clone(), newest]);

    // Past the size limit the daily copy goes first, and the one restored still stays.
    let mut e = env(NOON + 5 * DAY);
    e.limits.total_bytes = 1;
    let done = restore(&path, &befores[1], &e, NOW, Damaged::Refuse).unwrap();
    assert_eq!(
        names(&path),
        [befores[1].clone(), file_name(&done.before.unwrap())]
    );
}
