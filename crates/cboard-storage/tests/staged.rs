//! A project that is written in many short transactions: hidden until it is whole, gone without a
//! trace when it does not get there, and no obstacle to other writes.

use cboard_core::seams::{Clock, SystemClock, SystemIdGen};
use cboard_storage::{
    access::{list_projects, Principal},
    migrate::migrate,
    projects, staged,
    staged::Staged,
    Db, DbError,
};
use std::{
    collections::BTreeMap,
    time::{Duration, Instant},
};

const NEW: &str = "01900000-0000-7000-8000-00000000000a";
const NODE: &str = "01900000-0000-7000-8000-0000000000b1";
const BOARD: &str = "01900000-0000-7000-8000-0000000000b2";

struct World {
    db: Db,
    user: String,
    // Last: Windows deletes it only once the database is closed.
    dir: tempfile::TempDir,
}

/// A database with one project of the user.
fn world() -> World {
    let dir = tempfile::tempdir().unwrap();
    let db = Db::open(dir.path().join("t.db")).unwrap();
    migrate(&db).unwrap();
    let user = "01900000-0000-7000-8000-000000000001".to_owned();
    db.write(|c| c.execute("INSERT INTO users(id) VALUES (?1)", [&user]))
        .unwrap();
    projects::create(
        &db,
        &SystemIdGen,
        SystemClock.now(),
        &user,
        "Old",
        "private",
    )
    .unwrap();
    World { dir, db, user }
}

fn visible(w: &World) -> Vec<String> {
    let person = Principal::Human { id: w.user.clone() };
    list_projects(&w.db.reader().unwrap(), SystemClock.now(), &person)
        .unwrap()
        .into_iter()
        .map(|p| p.title)
        .collect()
}

/// Rows of every table, the search indexes too.
fn counts(db: &Db) -> BTreeMap<String, i64> {
    let conn = db.reader().unwrap();
    let mut st = conn
        .prepare("SELECT name FROM sqlite_master WHERE type = 'table' AND name NOT LIKE '%\\_config' ESCAPE '\\'")
        .unwrap();
    let names: Vec<String> = st
        .query_map([], |r| r.get(0))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap();
    names
        .into_iter()
        // The inner tables of a search index keep their pages.
        .filter(|n| !n.contains("_fts_") && !n.contains("_tri_"))
        .map(|n| {
            let count = conn
                .query_row(&format!("SELECT count(*) FROM \"{n}\""), [], |r| r.get(0))
                .unwrap();
            (n, count)
        })
        .collect()
}

/// One row of the tables with guards, in an order that foreign keys would not allow.
const ROWS: [&str; 9] = [
    "INSERT INTO graph_node_heads(project_id, id, revision) VALUES (:p, :node, 1)",
    "INSERT INTO graph_nodes(project_id, id, revision, type, title, body, aliases, namespace, properties,
       derivation, lifecycle, created_by, contribution_id, graph_revision)
     VALUES (:p, :node, 1, 'claim', 'Zebra', 'striped', '[]', 'n', '{}', 'extracted', 'active', 'u', 'c', 1)",
    "INSERT INTO graph_node_provenance(project_id, id, revision, ordinal, locator) VALUES (:p, :node, 1, 0, '{}')",
    "INSERT INTO graph_contributions(project_id, id, actor_id, digest, receipt, graph_revision)
     VALUES (:p, 'c', 'u', 'd', '{}', 1)",
    "INSERT INTO graph_sequences(project_id, revision) VALUES (:p, 1)",
    "INSERT INTO whiteboards(id, project_id, surface, name, created_by, created_by_kind)
     VALUES (:board, :p, 'human', 'B', 'u', 'system')",
    "UPDATE whiteboard_seq SET seq = 1 WHERE board_id = :board",
    "INSERT INTO whiteboard_elements(board_id, element_id, version, version_nonce, data, author_kind, author_id,
       last_editor_kind, last_editor_id, seq)
     VALUES (:board, 'e', 1, 1, '{}', 'human', 'u', 'human', 'u', 1)",
    "INSERT INTO scene_nodes(project_id, node_id, kind, position, depth, title, meta, valid)
     VALUES (:p, 's', 'NotebookDoc', 0, 0, 'Okapi', '{}', 1)",
];

fn write(staged: &mut Staged, sql: &str) {
    let sql = (sql
        .replace(":p", &format!("'{NEW}'"))
        .replace(":node", &format!("'{NODE}'")))
    .replace(":board", &format!("'{BOARD}'"));
    staged.write(|c| c.execute(&sql, [])).unwrap();
    // Each row in its own transaction, as a slow import would have it.
    staged.commit().unwrap();
}

fn started<'a>(w: &'a World, rows: &[&str]) -> Staged<'a> {
    let mut staged = Staged::new(&w.db).unwrap();
    staged.start(NEW, "New", &w.user).unwrap();
    for sql in rows {
        write(&mut staged, sql);
    }
    staged
}

#[test]
fn a_project_is_hidden_until_it_is_whole() {
    let w = world();
    let staged = started(&w, &ROWS);
    assert_eq!(counts(&w.db)["graph_nodes"], 1, "it is stored");
    assert_eq!(visible(&w), ["Old"]);
    staged.publish(|_| Ok::<_, DbError>(())).unwrap();
    let mut titles = visible(&w);
    titles.sort();
    assert_eq!(titles, ["New", "Old"]);
    assert_eq!(counts(&w.db)["project_delete_guard"], 0);
    let conn = w.db.reader().unwrap();
    let broken = conn.prepare("PRAGMA foreign_key_check").unwrap().exists([]);
    assert!(!broken.unwrap());
}

/// Whatever goes wrong after the last commit, the project is the user's by then.
#[test]
fn a_project_that_is_visible_is_never_deleted() {
    let w = world();
    // Only a scene, whose rows no trigger keeps from being deleted.
    let mut staged = started(&w, &ROWS[8..]);
    write(
        &mut staged,
        "INSERT INTO project_members(project_id, user_id, role)
         SELECT id, owner_id, 'owner' FROM projects WHERE id = :p",
    );
    write(
        &mut staged,
        "DELETE FROM project_delete_guard WHERE project_id = :p",
    );
    let whole = counts(&w.db);
    drop(staged);
    assert_eq!(counts(&w.db), whole);
}

#[test]
fn a_project_that_is_given_up_leaves_nothing() {
    let w = world();
    let before = counts(&w.db);
    drop(started(&w, &ROWS));
    assert_eq!(counts(&w.db), before);

    // Also when the last step fails.
    let failed = started(&w, &ROWS).publish(|_| Err(DbError::Setup("stop".into())));
    assert!(failed.is_err());
    assert_eq!(counts(&w.db), before);
}

#[test]
fn what_a_crash_leaves_is_cleared_up_but_not_while_it_is_being_written() {
    let w = world();
    let before = counts(&w.db);
    let staged = started(&w, &ROWS);
    // As the disk is when the process dies now.
    let after = tempfile::tempdir().unwrap();
    let path = after.path().join("t.db");
    w.db.writer()
        .execute("VACUUM INTO ?1", [path.to_str().unwrap()])
        .unwrap();

    let other = Db::open(w.dir.path().join("t.db")).unwrap();
    let during = counts(&w.db);
    staged::clear_up(&other).unwrap();
    assert_eq!(counts(&w.db), during, "it is still being written");
    drop(staged);

    let crashed = Db::open(&path).unwrap();
    assert_eq!(counts(&crashed), during);
    staged::clear_up(&crashed).unwrap();
    assert_eq!(counts(&crashed), before);
    staged::clear_up(&crashed).unwrap();
    assert_eq!(counts(&crashed), before);
}

#[test]
fn a_row_that_refers_to_nothing_is_refused() {
    let w = world();
    let before = counts(&w.db);
    for left_out in [0, 1, 3] {
        let rows: Vec<&str> = (0..ROWS.len())
            .filter(|i| *i != left_out)
            .map(|i| ROWS[i])
            .collect();
        let done = started(&w, &rows).publish(|_| Ok::<_, DbError>(()));
        let error = done.expect_err(ROWS[left_out]).to_string();
        assert!(error.contains("that is not there"), "{error}");
        assert_eq!(counts(&w.db), before);
        assert_eq!(visible(&w), ["Old"]);
    }
}

#[test]
fn other_writes_get_their_turn() {
    let w = world();
    let other = Db::open(w.dir.path().join("t.db")).unwrap();
    let longest = std::thread::scope(|s| {
        let writers = [&w.db, &other].map(|db| {
            s.spawn(move || {
                std::thread::sleep(Duration::from_millis(100));
                (0..5)
                    .map(|_| {
                        let t = Instant::now();
                        db.write(|c| c.execute("UPDATE users SET display_name = 'x'", []))
                            .unwrap();
                        t.elapsed()
                    })
                    .max()
                    .unwrap()
            })
        });
        let mut staged = started(&w, &ROWS);
        let t = Instant::now();
        while !writers.iter().all(|w| w.is_finished()) {
            assert!(
                t.elapsed() < Duration::from_secs(20),
                "they never got a turn"
            );
            staged
                .write(|c| {
                    std::thread::sleep(Duration::from_millis(10));
                    c.execute("UPDATE projects SET title = title WHERE id = ?1", [NEW])
                })
                .unwrap();
        }
        writers.map(|w| w.join().unwrap())
    });
    assert!(longest.iter().all(|t| t.as_secs() < 5), "{longest:?}");
}
