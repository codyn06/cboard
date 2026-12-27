//! Migration 0003 (unified scene): FTS5 availability, the asset copy from whiteboard_files, and
//! atomicity of the migration hook.

use cboard_storage::{
    migrate::{migrate, migrate_with_hook},
    Db, DbError,
};
use rusqlite::params;

const PROJECT: &str = "019a4000-0000-7000-8000-0000000000aa";
const BOARD: &str = "019a4000-0000-7000-8000-0000000000bb";

/// Runs migrations 1 and 2 only, by failing the hook for version 3.
fn db_at_v2() -> Db {
    let db = Db::open_in_memory().unwrap();
    let err = migrate_with_hook(&db, &|_, v| {
        if v == 3 {
            Err(DbError::coded(
                cboard_core::error::DbCode::Internal,
                "stop at v2",
            ))
        } else {
            Ok(())
        }
    })
    .unwrap_err();
    assert!(err.to_string().contains("stop at v2"), "{err}");
    db
}

fn seed_legacy(db: &Db) {
    let conn = db.writer();
    conn.execute_batch(&format!(
        "INSERT INTO users(id, display_name) VALUES ('u1', 'U');
         INSERT INTO projects(id, title, visibility, owner_id) VALUES ('{PROJECT}', 'P', 'private', 'u1');"
    ))
    .unwrap();
    conn.execute(
        "INSERT INTO whiteboards(id, project_id, surface, name, created_by, created_by_kind) VALUES (?1, ?2, 'human', 'B', 'u1', 'human')",
        params![BOARD, PROJECT],
    )
    .unwrap();
}

fn add_file(db: &Db, byte: u8) -> String {
    let data = vec![byte; 4];
    let sha = {
        use sha2::{Digest, Sha256};
        hex(&Sha256::digest(&data))
    };
    db.writer()
        .execute(
            "INSERT INTO whiteboard_files(board_id, sha256, mime, byte_size, data, created_by, author_kind) VALUES (?1, ?2, 'image/png', 4, ?3, 'u1', 'human')",
            params![BOARD, sha, data],
        )
        .unwrap();
    sha
}

fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

fn version(db: &Db) -> i64 {
    db.writer()
        .query_row("SELECT max(version) FROM schema_migrations", [], |r| {
            r.get(0)
        })
        .unwrap()
}

#[test]
fn fts5_is_available_in_the_bundled_sqlite() {
    let db = Db::open_in_memory().unwrap();
    db.writer()
        .execute_batch(
            "CREATE VIRTUAL TABLE t USING fts5(x); INSERT INTO t VALUES ('hello world');",
        )
        .unwrap();
    let n: i64 = db
        .writer()
        .query_row("SELECT count(*) FROM t WHERE t MATCH 'hello'", [], |r| {
            r.get(0)
        })
        .unwrap();
    assert_eq!(n, 1);
}

#[test]
fn a_failing_hook_rolls_the_migration_back_to_v2() {
    let db = db_at_v2();
    assert_eq!(version(&db), 2);
    let has_scene: i64 = db
        .writer()
        .query_row(
            "SELECT count(*) FROM sqlite_master WHERE name IN ('scene_nodes','project_crdt_state','project_assets')",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(has_scene, 0, "no 0003 table survives a failed hook");
    assert_eq!(migrate(&db).unwrap(), vec![3, 4, 5, 6]);
}

#[test]
fn whiteboard_files_are_copied_to_project_assets_and_kept_in_step() {
    let db = db_at_v2();
    seed_legacy(&db);
    let before = add_file(&db, 1);
    migrate(&db).unwrap();
    let after = add_file(&db, 2);
    let conn = db.writer();
    let mut st = conn
        .prepare(
            "SELECT sha256, project_id, asset_kind, byte_size FROM project_assets ORDER BY sha256",
        )
        .unwrap();
    let rows: Vec<(String, String, String, i64)> = st
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))
        .unwrap()
        .map(Result::unwrap)
        .collect();
    let mut want = vec![before, after];
    want.sort();
    assert_eq!(rows.iter().map(|r| r.0.clone()).collect::<Vec<_>>(), want);
    assert!(rows
        .iter()
        .all(|r| r.1 == PROJECT && r.2 == "image" && r.3 == 4));
    // legacy rows untouched
    let legacy: i64 = conn
        .query_row("SELECT count(*) FROM whiteboard_files", [], |r| r.get(0))
        .unwrap();
    assert_eq!(legacy, 2);
}

#[test]
fn scene_fts_follows_valid_rows_only() {
    let db = Db::open_in_memory().unwrap();
    migrate(&db).unwrap();
    seed_legacy(&db);
    let conn = db.writer();
    let ins = |id: &str, title: &str, valid: i64| {
        conn.execute(
            "INSERT INTO scene_nodes(project_id, node_id, kind, position, depth, title, text, meta, valid) VALUES (?1, ?2, 'RichBlock', 0, 0, ?3, '', '{}', ?4)",
            params![PROJECT, id, title, valid],
        )
        .unwrap();
    };
    let hits = |q: &str| -> i64 {
        conn.query_row(
            "SELECT count(*) FROM scene_nodes_fts WHERE scene_nodes_fts MATCH ?1",
            [q],
            |r| r.get(0),
        )
        .unwrap()
    };
    ins("1@1", "alpha notes", 1);
    ins("2@1", "alpha hidden", 0);
    assert_eq!(hits("alpha"), 1);
    conn.execute(
        "UPDATE scene_nodes SET title = 'beta notes' WHERE node_id = '1@1'",
        [],
    )
    .unwrap();
    assert_eq!(hits("alpha"), 0);
    assert_eq!(hits("beta"), 1);
    conn.execute("UPDATE scene_nodes SET valid = 1 WHERE node_id = '2@1'", [])
        .unwrap();
    assert_eq!(hits("alpha"), 1);
    conn.execute("DELETE FROM scene_nodes WHERE node_id = '1@1'", [])
        .unwrap();
    assert_eq!(hits("beta"), 0);
}
