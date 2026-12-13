use cboard_core::error::DbCode;
use cboard_storage::{migrate::migrate, Db, DbError};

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
    assert_eq!(migrate(&db).unwrap(), vec![1, 2, 3, 4, 5]);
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
    assert_eq!(n, 5);
    assert!(
        reader.execute("DELETE FROM schema_migrations", []).is_err(),
        "reader must be read-only"
    );
}
