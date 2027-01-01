//! `cboard db copies` and `cboard db restore` (#422).

use cboard_core::seams::{Clock, SystemClock, SystemIdGen};
use cboard_storage::{projects, users};
use std::{
    io::{BufRead, BufReader, Write},
    path::Path,
    process::{Child, Command, Output, Stdio},
};

struct ChildGuard(Child);

impl Drop for ChildGuard {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

const NAME: &str = "cboard-2026-01-10T12-00-00.000Z-daily.db";

fn run(dir: &Path, args: &[&str], answer: &str) -> (Output, String) {
    let mut child = Command::new(env!("CARGO_BIN_EXE_cboard"))
        .args(args)
        .args(["--data-dir", dir.to_str().unwrap()])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut stdin = child.stdin.take().unwrap();
    let _ = stdin.write_all(answer.as_bytes());
    drop(stdin);
    let out = child.wait_with_output().unwrap();
    let text = format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    (out, text)
}

/// A data folder whose one copy is a database with no projects, while the database has one.
fn folder_with_a_copy() -> cboard_testdir::TempDir {
    let dir = cboard_testdir::tempdir().unwrap();
    let (out, text) = run(dir.path(), &["db", "migrate"], "");
    assert!(out.status.success(), "{text}");
    std::fs::create_dir_all(dir.path().join("backups")).unwrap();
    std::fs::copy(
        dir.path().join("cboard.db"),
        dir.path().join("backups").join(NAME),
    )
    .unwrap();
    let db = cboard_storage::Db::open(dir.path().join("cboard.db")).unwrap();
    let now = SystemClock.now();
    let user = "01900000-0000-7000-8000-000000000001";
    db.write(|c| users::create(c, now, user, None, Some("You")))
        .unwrap();
    projects::create(&db, &SystemIdGen, now, user, "Kept", "private").unwrap();
    dir
}

fn has_project(dir: &Path) -> bool {
    let db = cboard_storage::Db::open(dir.join("cboard.db")).unwrap();
    let count: i64 = db
        .writer()
        .query_row("SELECT count(*) FROM projects", [], |r| r.get(0))
        .unwrap();
    count > 0
}

#[test]
fn copies_are_listed_with_date_kind_and_size() {
    let dir = folder_with_a_copy();
    let (out, text) = run(dir.path(), &["db", "copies"], "");
    assert!(out.status.success(), "{text}");
    let line = text.lines().find(|l| l.contains(NAME)).expect(&text);
    for part in ["2026-01-10 12:00 UTC", "daily", " MB"] {
        assert!(line.contains(part), "{line}");
    }
}

#[test]
fn a_restore_asks_first() {
    let dir = folder_with_a_copy();
    for answer in ["", "n\n", "no thanks\n"] {
        let (out, text) = run(dir.path(), &["db", "restore", NAME], answer);
        assert!(!out.status.success(), "{text}");
        assert!(text.contains("2026-01-10 12:00 UTC"), "{text}");
        assert!(text.contains("all projects"), "{text}");
        assert!(text.contains("Nothing was changed"), "{text}");
    }
    assert!(has_project(dir.path()));
    let (out, text) = run(dir.path(), &["db", "restore", NAME], "y\n");
    assert!(out.status.success(), "{text}");
    assert!(!has_project(dir.path()));
}

#[test]
fn yes_restores_without_asking_and_names_the_way_back() {
    let dir = folder_with_a_copy();
    let (out, text) = run(dir.path(), &["db", "restore", NAME, "--yes"], "");
    assert!(out.status.success(), "{text}");
    assert!(text.contains("before-restore.db"), "{text}");
    assert!(!has_project(dir.path()));
}

#[test]
fn a_restore_is_refused_while_a_server_runs() {
    let dir = folder_with_a_copy();
    let mut server = ChildGuard(
        Command::new(env!("CARGO_BIN_EXE_cboard"))
            .args(["serve", "--port", "0", "--data-dir"])
            .arg(dir.path())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .unwrap(),
    );
    let mut line = String::new();
    BufReader::new(server.0.stdout.take().unwrap())
        .read_line(&mut line)
        .unwrap();
    assert!(line.contains("listening"), "{line}");

    let (out, text) = run(dir.path(), &["db", "restore", NAME, "--yes"], "");
    assert!(!out.status.success(), "{text}");
    assert!(text.contains("in use"), "{text}");
    drop(server);
    assert!(has_project(dir.path()));
}

#[test]
fn a_copy_that_is_not_there_is_named() {
    let dir = folder_with_a_copy();
    let (out, text) = run(dir.path(), &["db", "restore", "nothing.db", "--yes"], "");
    assert!(!out.status.success(), "{text}");
    assert!(text.contains("no copy"), "{text}");
}

#[test]
fn a_damaged_database_is_set_aside_only_after_a_second_yes() {
    let dir = folder_with_a_copy();
    let path = dir.path().join("cboard.db");
    std::fs::write(&path, "garbage".repeat(1000)).unwrap();
    let whole = || std::fs::read_to_string(&path).is_ok_and(|t| t == "garbage".repeat(1000));

    for (args, answer) in [(&["--yes"][..], ""), (&[], "y\nn\n"), (&[], "y\n")] {
        let args = [&["db", "restore", NAME][..], args].concat();
        let (out, text) = run(dir.path(), &args, answer);
        assert!(!out.status.success(), "{text}");
        assert!(text.contains("damaged"), "{text}");
        assert!(text.contains("Nothing was changed"), "{text}");
        assert!(whole(), "{text}");
    }
    let (out, text) = run(dir.path(), &["db", "restore", NAME], "y\ny\n");
    assert!(out.status.success(), "{text}");
    assert!(text.contains("the damaged files are in"), "{text}");
    assert!(!has_project(dir.path()));
}
