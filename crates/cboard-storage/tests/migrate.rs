#[path = "../src/graph/test_seed.rs"]
mod test_seed;

use cboard_core::error::DbCode;
use cboard_storage::{migrate::migrate, Db, DbError};
use rusqlite::StatementStatus;
use test_seed::{seed, seed_id};

const KEPT_TABLES: &[&str] = &[
    "users",
    "auth_identities",
    "projects",
    "project_members",
    "project_lifecycle_events",
    "project_delete_guard",
    "agent_clients",
    "agent_grants",
    "access_tokens",
    "graph_node_types",
    "graph_relation_types",
    "graph_sequences",
    "graph_contributions",
    "graph_node_heads",
    "graph_edge_heads",
    "graph_nodes",
    "graph_edges",
    "graph_node_provenance",
    "graph_edge_provenance",
    "graph_identities",
    "graph_node_public",
    "graph_code_retention",
    "graph_nodes_fts",
    "graph_nodes_tri",
    "whiteboards",
    "whiteboard_seq",
    "whiteboard_elements",
    "whiteboard_element_log",
    "whiteboard_files",
    "journal_entries",
    "project_sync_rooms",
    "project_crdt_state",
    "project_crdt_oplog",
    "scene_nodes",
    "scene_links",
    "scene_nodes_fts",
    "project_assets",
    "project_workspaces",
    "schema_migrations",
];

const DROPPED_TABLES: &[&str] = &[
    "sources",
    "claims",
    "findings",
    "decisions",
    "jobs",
    "operations",
    "boards",
    "strokes",
    "device_grants",
    "oauth_grants",
    "project_invitations",
    "graph_code_compactions",
];

fn table_names(db: &Db) -> Vec<String> {
    let conn = db.writer();
    let mut st = conn
        .prepare("SELECT name FROM sqlite_master WHERE type = 'table'")
        .unwrap();
    st.query_map([], |r| r.get(0))
        .unwrap()
        .map(Result::unwrap)
        .collect()
}

#[test]
fn migrate_is_idempotent_and_creates_every_kept_table() {
    let db = Db::open_in_memory().unwrap();
    assert_eq!(migrate(&db).unwrap(), vec![1, 2, 3, 4, 5, 6]);
    assert!(
        migrate(&db).unwrap().is_empty(),
        "second run must be a no-op"
    );
    let tables = table_names(&db);
    for t in KEPT_TABLES {
        assert!(tables.iter().any(|x| x == t), "missing table {t}");
    }
    for t in DROPPED_TABLES {
        assert!(!tables.iter().any(|x| x == t), "dropped table {t} exists");
    }
    let conn = db.writer();
    let fk: i64 = conn
        .query_row("SELECT count(*) FROM pragma_foreign_key_check", [], |r| {
            r.get(0)
        })
        .unwrap();
    assert_eq!(fk, 0);
}

const PROJECT: &str = "019a4000-0000-7000-8000-0000000000aa";
const ACTOR: &str = "019a4000-0000-7000-8000-0000000000bb";

/// A database at version 5 with `n` graph nodes.
fn version_5(n: usize) -> Db {
    let db = Db::open_in_memory().unwrap();
    migrate(&db).unwrap();
    db.writer()
        .execute_batch(&format!(
            "DROP INDEX graph_nodes_merged_into;
             DELETE FROM schema_migrations WHERE version = 6;
             INSERT INTO projects(id, title, visibility, owner_id)
               VALUES ('{PROJECT}', 'P', 'private', '{ACTOR}')"
        ))
        .unwrap();
    db.write(|conn| seed(conn, PROJECT, ACTOR, n, 6)).unwrap();
    db
}

#[test]
fn migration_6_upgrades_a_version_5_database_once_and_keeps_its_nodes() {
    let db = version_5(50);
    let nodes = || -> Vec<(String, String)> {
        let conn = db.writer();
        let mut st = conn
            .prepare("SELECT id, title FROM graph_nodes ORDER BY row_id")
            .unwrap();
        let rows = st.query_map([], |r| Ok((r.get(0)?, r.get(1)?))).unwrap();
        rows.map(Result::unwrap).collect()
    };
    let before = nodes();
    assert_eq!(before.len(), 50);
    assert_eq!(migrate(&db).unwrap(), [6]);
    assert!(migrate(&db).unwrap().is_empty(), "second run is a no-op");
    assert_eq!(nodes(), before);
}

#[test]
fn a_new_head_does_not_scan_the_projects_nodes() {
    // SQLite steps of inserting one head next to `n` nodes, while its own node is still missing.
    let steps = |db: &Db| {
        db.write(|conn| {
            conn.execute_batch("SAVEPOINT head")?;
            let mut head = conn.prepare(
                "INSERT INTO graph_node_heads(project_id, id, revision) VALUES (?1, ?2, 1)",
            )?;
            head.execute([PROJECT, &seed_id(7, 0)])?;
            let steps = head.get_status(StatementStatus::VmStep);
            conn.execute_batch("ROLLBACK TO head; RELEASE head")?;
            Ok::<_, DbError>(steps)
        })
        .unwrap()
    };
    let (small, large) = (version_5(100), version_5(1_000));
    assert!(steps(&large) > steps(&small) + 900, "version 5 scans");
    migrate(&small).unwrap();
    migrate(&large).unwrap();
    assert_eq!(steps(&large), steps(&small));
}

#[test]
fn bundled_sqlite_has_fts5_and_trigram() {
    let db = Db::open_in_memory().unwrap();
    let conn = db.writer();
    let fts5: i64 = conn
        .query_row("SELECT sqlite_compileoption_used('ENABLE_FTS5')", [], |r| {
            r.get(0)
        })
        .unwrap();
    assert_eq!(fts5, 1);
    conn.execute_batch("CREATE VIRTUAL TABLE t USING fts5(x, tokenize='trigram')")
        .unwrap();
    assert!(rusqlite::version_number() >= 3_044_000);
}

#[test]
fn registered_functions_work_in_sql() {
    let db = Db::open_in_memory().unwrap();
    let conn = db.writer();
    let s: f64 = conn
        .query_row("SELECT similarity('ab', 'abc')", [], |r| r.get(0))
        .unwrap();
    assert_eq!(s, f64::from(2.0_f32 / 5.0));
    let n: String = conn
        .query_row("SELECT norm_title('  Ｈello   World ')", [], |r| r.get(0))
        .unwrap();
    assert_eq!(n, "hello world");
    let null: Option<String> = conn
        .query_row("SELECT norm_title(NULL)", [], |r| r.get(0))
        .unwrap();
    assert_eq!(null, None);
}

#[test]
fn immutable_table_update_and_delete_raise_typed_errors() {
    let db = Db::open_in_memory().unwrap();
    migrate(&db).unwrap();
    let conn = db.writer();
    conn.execute(
        "INSERT INTO project_lifecycle_events (id, project_id, project_name, action, actor_id)
         VALUES ('e1', 'p1', 'Name', 'archive', 'u1')",
        [],
    )
    .unwrap();
    for sql in [
        "UPDATE project_lifecycle_events SET project_name = 'x'",
        "DELETE FROM project_lifecycle_events",
    ] {
        match DbError::from(conn.execute(sql, []).unwrap_err()) {
            DbError::Coded { code, message } => {
                assert_eq!(code, DbCode::Internal, "{sql}");
                assert!(message.contains("append-only"), "{message}");
            }
            other => panic!("{sql}: expected a coded error, got {other:?}"),
        }
    }
}

#[test]
fn file_database_uses_wal_and_separate_reader() {
    let dir = tempfile::tempdir().unwrap();
    let db = Db::open(dir.path().join("cboard.db")).unwrap();
    migrate(&db).unwrap();
    let mode: String = db
        .writer()
        .query_row("PRAGMA journal_mode", [], |r| r.get(0))
        .unwrap();
    assert_eq!(mode, "wal");
    let reader = db.reader().unwrap();
    let n: i64 = reader
        .query_row("SELECT count(*) FROM schema_migrations", [], |r| r.get(0))
        .unwrap();
    assert_eq!(n, 6);
    assert!(
        reader.execute("DELETE FROM schema_migrations", []).is_err(),
        "reader must be read-only"
    );
}
