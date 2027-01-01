//! Scene persistence: reload, atomic failure, compaction, concurrency, and the legacy import
//! (Phase A inside migration 3, Phase B catch-up). In-memory SQLite, except where a test needs a separate
//! read connection.

use cboard_core::error::DbCode;
use cboard_core::scene::SceneOp;
use cboard_storage::{migrate::migrate_with_hook, Db, DbError};
use cboard_sync::scene::{node_json, prepare_doc, project};
use cboard_sync::scene_store::{migrate_all, migrate_project_legacy, Fault, Origin, SceneStore};
use loro::{ExportMode, LoroDoc};
use rusqlite::params;
use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

const P: &str = "019a4000-0000-7000-8000-0000000000aa";
const BOARD: &str = "019a4000-0000-7000-8000-0000000000bb";

fn base_db() -> Arc<Db> {
    let db = Db::open_in_memory().unwrap();
    migrate_all(&db).unwrap();
    seed_project(&db);
    Arc::new(db)
}

fn seed_project(db: &Db) {
    db.writer()
        .execute_batch(&format!(
            "INSERT INTO users(id, display_name) VALUES ('u1', 'U');
             INSERT INTO projects(id, title, visibility, owner_id) VALUES ('{P}', 'P', 'private', 'u1');"
        ))
        .unwrap();
}

/// Database at schema v2 with legacy whiteboard + journal rows.
fn legacy_db() -> Arc<Db> {
    let db = Db::open_in_memory().unwrap();
    let _ = migrate_with_hook(&db, &|_, v| {
        if v == 3 {
            Err(DbError::coded(DbCode::Internal, "stop"))
        } else {
            Ok(())
        }
    });
    seed_project(&db);
    {
        let c = db.writer();
        c.execute(
            "INSERT INTO whiteboards(id, project_id, surface, name, created_by, created_by_kind) VALUES (?1, ?2, 'human', 'Board', 'u1', 'human')",
            params![BOARD, P],
        )
        .unwrap();
        c.execute(
            "INSERT OR IGNORE INTO whiteboard_seq(board_id, seq) VALUES (?1, 0)",
            [BOARD],
        )
        .unwrap();
        for (i, (eid, data)) in [
            (
                "e1",
                r#"{"type":"text","text":"hello [[wikilink:g-1]]","x":1,"y":2}"#,
            ),
            (
                "e2",
                r#"{"type":"rectangle","x":0,"y":0,"width":3,"height":4}"#,
            ),
        ]
        .iter()
        .enumerate()
        {
            c.execute(
                "UPDATE whiteboard_seq SET seq = seq + 1 WHERE board_id = ?1",
                [BOARD],
            )
            .unwrap();
            c.execute(
                "INSERT INTO whiteboard_elements(board_id, element_id, version, version_nonce, \"index\", data, author_kind, author_id, last_editor_kind, last_editor_id, seq)
                 VALUES (?1, ?2, 1, 1, ?3, ?4, 'human', 'u1', 'human', 'u1', ?5)",
                params![BOARD, eid, format!("a{i}"), data, i as i64 + 1],
            )
            .unwrap();
        }
        add_journal(&c, "j1", "2026-11-02T10:00:00Z");
    }
    Arc::new(db)
}

fn add_journal(c: &rusqlite::Connection, id: &str, at: &str) {
    c.execute(
        "INSERT INTO journal_entries(id, project_id, journal, author_kind, author_id, kind, title, body_md, created_at, updated_at)
         VALUES (?1, ?2, 'human', 'human', 'u1', 'note', ?3, 'body', ?4, ?4)",
        params![id, P, format!("Entry {id}"), at],
    )
    .unwrap();
}

fn ops(json: &str) -> Vec<SceneOp> {
    serde_json::from_str(json).unwrap()
}

fn count(db: &Db, sql: &str) -> i64 {
    db.writer().query_row(sql, [], |r| r.get(0)).unwrap()
}

async fn scene_rows(store: &SceneStore) -> Vec<cboard_sync::scene::SceneRow> {
    store.read(P, |d| project(d).0).await.unwrap()
}

#[tokio::test]
async fn writes_survive_a_reload() {
    let db = base_db();
    let store = SceneStore::new(db.clone());
    let out = store
        .write_ops(
            P,
            &ops(
                r#"[{"op":"create","kind":"NotebookDoc","client_id":"n","meta":{"title":"Notes"}},
            {"op":"create","kind":"RichBlock","parent":"$n","text":"see [[wikilink:x-1]]"}]"#,
            ),
            Origin::Agent,
        )
        .await
        .unwrap();
    let block = out.created[1].node_id.clone();
    store
        .write_ops(
            P,
            &[SceneOp::EditText {
                node: block.clone(),
                pos: 0,
                delete: 3,
                insert: "Saw".into(),
            }],
            Origin::Local,
        )
        .await
        .unwrap();
    let before = scene_rows(&store).await;
    let reopened = SceneStore::new(db.clone());
    assert_eq!(scene_rows(&reopened).await, before);
    let n = reopened
        .read(P, |d| node_json(d, &block).unwrap())
        .await
        .unwrap();
    assert_eq!(n["text"], "Saw [[wikilink:x-1]]");
    assert_eq!(
        count(&db, "SELECT count(*) FROM scene_nodes WHERE valid = 1"),
        2
    );
    assert_eq!(
        count(
            &db,
            "SELECT count(*) FROM scene_links WHERE target = 'x-1' AND target_layer = 'unknown'"
        ),
        1
    );
    assert_eq!(
        count(
            &db,
            "SELECT count(*) FROM scene_nodes_fts WHERE scene_nodes_fts MATCH 'Notes'"
        ),
        1
    );
    // The scene never writes the agent graph
    assert_eq!(count(&db, "SELECT count(*) FROM graph_nodes"), 0);
}

#[tokio::test]
async fn a_failed_write_changes_nothing() {
    let db = base_db();
    let store = SceneStore::new(db.clone());
    store
        .write_ops(
            P,
            &ops(r#"[{"op":"create","kind":"NotebookDoc"}]"#),
            Origin::Local,
        )
        .await
        .unwrap();
    store
        .write_ops(
            P,
            &ops(r#"[{"op":"create","kind":"NotebookDoc"}]"#),
            Origin::Local,
        )
        .await
        .unwrap();
    let vv = store.read(P, |d| d.oplog_vv()).await.unwrap();
    let oplog = count(&db, "SELECT count(*) FROM project_crdt_oplog");
    let rows = scene_rows(&store).await;
    // validation error mid-batch: the first op must not survive
    let err = store
        .write_ops(
            P,
            &ops(r#"[{"op":"create","kind":"NotebookDoc"},{"op":"create","kind":"JournalEntry"}]"#),
            Origin::Agent,
        )
        .await
        .unwrap_err();
    assert_eq!(err.code(), "INVALID_PARENT");
    // storage fault after the oplog row: rolled back, fork dropped
    store.inject_fault(Some(Fault::AfterOplog));
    assert!(store
        .write_ops(
            P,
            &ops(r#"[{"op":"create","kind":"NotebookDoc"}]"#),
            Origin::Local
        )
        .await
        .is_err());
    store.inject_fault(None);
    assert_eq!(store.read(P, |d| d.oplog_vv()).await.unwrap(), vv);
    assert_eq!(count(&db, "SELECT count(*) FROM project_crdt_oplog"), oplog);
    assert_eq!(scene_rows(&store).await, rows);
    assert_eq!(scene_rows(&SceneStore::new(db)).await, rows);
}

#[tokio::test]
async fn compaction_keeps_state_and_is_atomic() {
    let db = base_db();
    let store = SceneStore::new(db.clone()).with_compact_after(2);
    for _ in 0..3 {
        store
            .write_ops(
                P,
                &ops(r#"[{"op":"create","kind":"NotebookDoc"}]"#),
                Origin::Local,
            )
            .await
            .unwrap();
    }
    let rows = scene_rows(&store).await;
    let oplog = count(&db, "SELECT count(*) FROM project_crdt_oplog");
    let snap: Vec<u8> = db
        .writer()
        .query_row("SELECT snapshot FROM project_crdt_state", [], |r| r.get(0))
        .unwrap();
    store.inject_fault(Some(Fault::MidCompaction));
    // The fault fires after the snapshot is rewritten, before the log is cut.
    assert!(store.merge_due(Duration::ZERO).is_err());
    store.inject_fault(None);
    let snap_after: Vec<u8> = db
        .writer()
        .query_row("SELECT snapshot FROM project_crdt_state", [], |r| r.get(0))
        .unwrap();
    assert_eq!(snap_after, snap, "snapshot rewrite rolled back");
    assert_eq!(count(&db, "SELECT count(*) FROM project_crdt_oplog"), oplog);
    // now compaction succeeds and folds the oplog away
    store
        .write_ops(
            P,
            &ops(r#"[{"op":"create","kind":"NotebookDoc"}]"#),
            Origin::Local,
        )
        .await
        .unwrap();
    assert_eq!(store.merge_due(Duration::ZERO).unwrap(), 1);
    assert_eq!(count(&db, "SELECT count(*) FROM project_crdt_oplog"), 0);
    let reopened = scene_rows(&SceneStore::new(db.clone())).await;
    assert_eq!(reopened.len(), rows.len() + 1);
    assert_eq!(reopened, scene_rows(&store).await);
}

#[tokio::test]
async fn concurrent_writes_both_survive() {
    let db = base_db();
    let store = Arc::new(SceneStore::new(db.clone()));
    store
        .write_ops(
            P,
            &ops(r#"[{"op":"create","kind":"NotebookDoc"}]"#),
            Origin::Local,
        )
        .await
        .unwrap();
    let (a, b) = (store.clone(), store.clone());
    let (ra, rb) = tokio::join!(
        tokio::spawn(async move {
            a.write_ops(
                P,
                &ops(r#"[{"op":"create","kind":"SpatialCanvas","meta":{"title":"A"}}]"#),
                Origin::Agent,
            )
            .await
        }),
        tokio::spawn(async move {
            b.write_ops(
                P,
                &ops(r#"[{"op":"create","kind":"SpatialCanvas","meta":{"title":"B"}}]"#),
                Origin::Local,
            )
            .await
        }),
    );
    ra.unwrap().unwrap();
    rb.unwrap().unwrap();
    for s in [&*store, &SceneStore::new(db.clone())] {
        let titles: Vec<String> = scene_rows(s).await.into_iter().map(|r| r.title).collect();
        assert!(
            titles.contains(&"A".to_string()) && titles.contains(&"B".to_string()),
            "{titles:?}"
        );
    }
}

#[tokio::test]
async fn phase_a_imports_legacy_inside_migration_three() {
    let db = legacy_db();
    assert_eq!(migrate_all(&db).unwrap(), vec![3, 4, 5, 6]);
    let (migrated, peer): (i64, i64) = db
        .writer()
        .query_row(
            "SELECT migrated_legacy, peer_id FROM project_crdt_state WHERE project_id = ?1",
            [P],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .unwrap();
    assert_eq!(migrated, 1);
    assert_ne!(
        peer as u64,
        cboard_sync::scene_store::MIGRATION_PEER,
        "local edits never use the migration peer"
    );
    let store = SceneStore::new(db.clone());
    let rows = scene_rows(&store).await;
    let legacy: Vec<_> = rows.iter().filter_map(|r| r.legacy_id.clone()).collect();
    for want in [
        "whiteboard:".to_string() + BOARD,
        format!("whiteboard_element:{BOARD}/e1"),
        format!("whiteboard_element:{BOARD}/e2"),
        "journal:j1".into(),
    ] {
        assert!(legacy.contains(&want), "missing {want} in {legacy:?}");
    }
    assert_eq!(
        count(&db, "SELECT count(*) FROM scene_links WHERE target = 'g-1'"),
        1
    );
    // legacy tables untouched
    assert_eq!(count(&db, "SELECT count(*) FROM whiteboard_elements"), 2);
    assert_eq!(count(&db, "SELECT count(*) FROM journal_entries"), 1);
    // a second Phase A run is a no-op and leaves the bytes alone
    let snap: Vec<u8> = db
        .writer()
        .query_row("SELECT snapshot FROM project_crdt_state", [], |r| r.get(0))
        .unwrap();
    assert_eq!(migrate_project_legacy(&db.writer(), P).unwrap(), 0);
    let again: Vec<u8> = db
        .writer()
        .query_row("SELECT snapshot FROM project_crdt_state", [], |r| r.get(0))
        .unwrap();
    assert_eq!(snap, again);
}

#[tokio::test]
async fn rerunning_the_migration_preserves_later_writes() {
    let db = legacy_db();
    migrate_all(&db).unwrap();
    let store = SceneStore::new(db.clone());
    store
        .write_ops(
            P,
            &ops(r#"[{"op":"create","kind":"NotebookDoc","meta":{"title":"after"}}]"#),
            Origin::Local,
        )
        .await
        .unwrap();
    assert_eq!(migrate_project_legacy(&db.writer(), P).unwrap(), 0);
    let titles: Vec<String> = scene_rows(&SceneStore::new(db))
        .await
        .into_iter()
        .map(|r| r.title)
        .collect();
    assert!(titles.contains(&"after".into()));
}

#[tokio::test]
async fn phase_b_adds_legacy_rows_written_after_migration() {
    let db = legacy_db();
    migrate_all(&db).unwrap();
    add_journal(&db.writer(), "j2", "2026-11-05T10:00:00Z");
    let store = SceneStore::new(db.clone());
    assert_eq!(
        store.catch_up_legacy(P).await.unwrap(),
        2,
        "a new day and its entry"
    );
    assert_eq!(store.catch_up_legacy(P).await.unwrap(), 0);
    let legacy: Vec<_> = scene_rows(&SceneStore::new(db))
        .await
        .into_iter()
        .filter_map(|r| r.legacy_id)
        .collect();
    assert!(legacy.contains(&"journal:j2".to_string()));
}

#[tokio::test]
async fn phase_b_racing_a_remote_import_keeps_both() {
    let db = legacy_db();
    migrate_all(&db).unwrap();
    add_journal(&db.writer(), "j3", "2026-11-06T10:00:00Z");
    let store = Arc::new(SceneStore::new(db.clone()));
    // a remote peer that starts from our state and adds a canvas
    let base = store
        .read(P, |d| d.export(ExportMode::Snapshot).unwrap())
        .await
        .unwrap();
    let remote = LoroDoc::new();
    remote.set_peer_id(424242).unwrap();
    prepare_doc(&remote);
    remote.import(&base).unwrap();
    cboard_sync::scene::apply_ops(
        &remote,
        &ops(r#"[{"op":"create","kind":"SpatialCanvas","meta":{"title":"remote"}}]"#),
    )
    .unwrap();
    let update = remote
        .export(ExportMode::updates(&LoroDoc::new().oplog_vv()))
        .unwrap();
    let (a, b) = (store.clone(), store.clone());
    let (ra, rb) = tokio::join!(
        tokio::spawn(async move { a.catch_up_legacy(P).await }),
        tokio::spawn(async move { b.import_remote(P, &update).await }),
    );
    ra.unwrap().unwrap();
    rb.unwrap().unwrap();
    let rows = scene_rows(&SceneStore::new(db)).await;
    assert!(rows.iter().any(|r| r.title == "remote"));
    assert!(rows
        .iter()
        .any(|r| r.legacy_id.as_deref() == Some("journal:j3")));
}

#[tokio::test]
async fn empty_legacy_tables_create_no_scene_state() {
    let db = base_db();
    assert_eq!(migrate_project_legacy(&db.writer(), P).unwrap(), 0);
    assert_eq!(count(&db, "SELECT count(*) FROM project_crdt_state"), 0);
    let store = SceneStore::new(db.clone());
    assert_eq!(store.catch_up_legacy(P).await.unwrap(), 0);
    assert_eq!(
        count(&db, "SELECT count(*) FROM project_crdt_state"),
        0,
        "no-op writes persist nothing"
    );
    assert!(scene_rows(&store).await.is_empty());
}

// --- #312 PR 3: RepoDoc ink containers -------------------------------------------------------

fn snapshot(db: &Db) -> Vec<u8> {
    db.writer()
        .query_row(
            "SELECT snapshot FROM project_crdt_state WHERE project_id = ?1",
            [P],
            |r| r.get(0),
        )
        .unwrap()
}

/// A remote peer's document (peer `peer`) whose scene `build` fills with raw tree nodes.
fn remote_update(peer: u64, build: impl FnOnce(&loro::LoroTree)) -> Vec<u8> {
    let d = LoroDoc::new();
    d.set_peer_id(peer).unwrap();
    prepare_doc(&d);
    build(&d.get_tree("scene"));
    d.commit();
    d.export(ExportMode::all_updates()).unwrap()
}

fn raw_node(
    tree: &loro::LoroTree,
    parent: loro::TreeParentId,
    meta: &[(&str, &str)],
) -> loro::TreeID {
    let id = tree.create(parent).unwrap();
    let m = tree.get_meta(id).unwrap();
    for (k, v) in meta {
        m.insert(k, *v).unwrap();
    }
    id
}

fn valid_repo_docs(rows: &[cboard_sync::scene::SceneRow]) -> Vec<(String, String)> {
    rows.iter()
        .filter(|r| r.kind == "RepoDoc" && r.valid)
        .map(|r| (r.node_id.clone(), r.title.clone()))
        .collect()
}

#[tokio::test]
async fn ensure_repo_doc_is_idempotent_and_a_hit_writes_nothing() {
    let db = base_db();
    let store = SceneStore::new(db.clone());
    let (id, created) = store.ensure_repo_doc(P, "docs/plan.md").await.unwrap();
    assert!(created);
    let snap = snapshot(&db);
    let oplog = count(&db, "SELECT count(*) FROM project_crdt_oplog");
    assert_eq!(
        store.ensure_repo_doc(P, "docs/plan.md").await.unwrap(),
        (id.clone(), false)
    );
    assert_eq!(snapshot(&db), snap);
    assert_eq!(count(&db, "SELECT count(*) FROM project_crdt_oplog"), oplog);
    let (runs, created) = store
        .ensure_repo_doc(P, ".cboard/runs/egm.md")
        .await
        .unwrap();
    assert!(created);
    assert_ne!(runs, id);
    let rows = scene_rows(&store).await;
    let mut docs = valid_repo_docs(&rows);
    docs.sort_by(|a, b| a.1.cmp(&b.1));
    assert_eq!(
        docs,
        [
            (runs, ".cboard/runs/egm.md".to_owned()),
            (id, "docs/plan.md".to_owned())
        ]
    );
    // A non-canonical path is refused before anything is written.
    let e = store.ensure_repo_doc(P, "docs/../x.md").await.unwrap_err();
    assert_eq!(e.code(), "INVALID_META");
}

#[tokio::test]
async fn generic_ops_never_create_move_delete_or_rekey_a_repo_doc() {
    let db = base_db();
    let store = SceneStore::new(db.clone());
    let (doc, _) = store.ensure_repo_doc(P, "docs/a.md").await.unwrap();
    let nb = store
        .write_ops(
            P,
            &ops(r#"[{"op":"create","kind":"NotebookDoc","client_id":"n"}]"#),
            Origin::Local,
        )
        .await
        .unwrap()
        .created[0]
        .node_id
        .clone();
    let before = scene_rows(&store).await;
    let oplog = count(&db, "SELECT count(*) FROM project_crdt_oplog");
    for bad in [
        r#"[{"op":"create","kind":"RepoDoc","meta":{"path":"docs/b.md"}}]"#.to_owned(),
        // Atomic: the valid first op is dropped with the batch.
        format!(r#"[{{"op":"create","kind":"NotebookDoc"}},{{"op":"delete","node":"{doc}"}}]"#),
        format!(r#"[{{"op":"move","node":"{doc}","parent":"{nb}"}}]"#),
        format!(r#"[{{"op":"move","node":"{doc}","index":0}}]"#),
        format!(r#"[{{"op":"set_meta","node":"{doc}","key":"path","value":"docs/b.md"}}]"#),
        format!(r#"[{{"op":"set_meta","node":"{doc}","key":"path","value":null}}]"#),
    ] {
        let e = store
            .write_ops(P, &ops(&bad), Origin::Agent)
            .await
            .unwrap_err();
        assert_eq!(e.code(), "SERVER_MANAGED", "{bad}");
    }
    assert_eq!(scene_rows(&store).await, before);
    assert_eq!(count(&db, "SELECT count(*) FROM project_crdt_oplog"), oplog);

    // Ink under the RepoDoc is ordinary scene content: create, then erase.
    let out = store
        .write_ops(
            P,
            &ops(&format!(
                r#"[{{"op":"create","kind":"InkLayer","parent":"{doc}","client_id":"l"}},
                    {{"op":"create","kind":"InkStroke","parent":"$l","client_id":"s","meta":{{"v":1}}}}]"#
            )),
            Origin::Local,
        )
        .await
        .unwrap();
    let stroke = out.created[1].node_id.clone();
    store
        .write_ops(
            P,
            &ops(&format!(r#"[{{"op":"delete","node":"{stroke}"}}]"#)),
            Origin::Local,
        )
        .await
        .unwrap();
    // A RichBlock cannot live in a RepoDoc: it holds ink only.
    let e = store
        .write_ops(
            P,
            &ops(&format!(
                r#"[{{"op":"create","kind":"RichBlock","parent":"{doc}"}}]"#
            )),
            Origin::Local,
        )
        .await
        .unwrap_err();
    assert_eq!(e.code(), "INVALID_PARENT");
}

#[tokio::test]
async fn anchored_ink_under_a_repo_doc_survives_a_reload() {
    let db = base_db();
    let (doc, stroke_meta) = {
        let store = SceneStore::new(db.clone()).with_compact_after(2);
        let (doc, _) = store.ensure_repo_doc(P, "docs/plan.md").await.unwrap();
        let meta = serde_json::json!({
            "v": 1, "x": 10.5, "y": 20, "w": 3, "h": 4, "points": [0, 0, 0.5, 3, 4, 0.5],
            "stroke_width": 2, "color": "#112233", "tool": "pen",
            "anchor": "0123456789abcdef~2", "ax": 1.25, "ay": -3
        });
        let batch = serde_json::json!([
            {"op": "create", "kind": "InkLayer", "parent": doc, "client_id": "l"},
            {"op": "create", "kind": "InkStroke", "parent": "$l", "meta": meta}
        ]);
        store
            .write_ops(P, &ops(&batch.to_string()), Origin::Local)
            .await
            .unwrap();
        // The projection's meta also carries the node's kind.
        let mut projected = meta;
        projected["kind"] = serde_json::json!("InkStroke");
        (doc, projected)
    };
    // A new store loads the snapshot and oplog from SQLite.
    let store = SceneStore::new(db.clone());
    assert_eq!(
        store.ensure_repo_doc(P, "docs/plan.md").await.unwrap(),
        (doc.clone(), false)
    );
    let rows = scene_rows(&store).await;
    let layer = rows
        .iter()
        .find(|r| r.kind == "InkLayer" && r.parent_id.as_deref() == Some(doc.as_str()))
        .unwrap();
    assert!(layer.valid);
    let stroke = rows
        .iter()
        .find(|r| r.kind == "InkStroke" && r.parent_id.as_deref() == Some(layer.node_id.as_str()))
        .unwrap();
    assert!(stroke.valid);
    assert_eq!(stroke.meta, stroke_meta);
    // The projection table agrees.
    let projected: String = db
        .writer()
        .query_row(
            "SELECT meta FROM scene_nodes WHERE project_id = ?1 AND node_id = ?2 AND valid = 1",
            params![P, stroke.node_id],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(
        serde_json::from_str::<serde_json::Value>(&projected).unwrap(),
        stroke_meta
    );
}

#[tokio::test]
async fn merged_repo_docs_keep_one_valid_root_per_path() {
    let db = base_db();
    let store = SceneStore::new(db.clone());
    let (local, _) = store.ensure_repo_doc(P, "docs/a.md").await.unwrap();
    // A peer with a lower peer id made its own RepoDoc for the same path, with ink.
    let update = remote_update(1, |t| {
        let d = raw_node(
            t,
            loro::TreeParentId::Root,
            &[("kind", "RepoDoc"), ("path", "docs/a.md")],
        );
        raw_node(t, loro::TreeParentId::Node(d), &[("kind", "InkLayer")]);
    });
    store.import_remote(P, &update).await.unwrap();
    let rows = scene_rows(&store).await;
    let docs = valid_repo_docs(&rows);
    assert_eq!(docs.len(), 1);
    let winner = docs[0].0.clone();
    assert_ne!(winner, local, "the lowest (peer, counter) wins");
    assert!(winner.ends_with("@1"));
    assert!(rows
        .iter()
        .any(|r| r.kind == "InkLayer" && r.valid && r.parent_id.as_deref() == Some(&winner)));
    assert_eq!(
        store.ensure_repo_doc(P, "docs/a.md").await.unwrap(),
        (winner, false)
    );
}

#[tokio::test]
async fn malformed_peer_repo_docs_never_win_or_project() {
    let db = base_db();
    let store = SceneStore::new(db.clone());
    let (root, _) = store.ensure_repo_doc(P, "docs/a.md").await.unwrap();
    // A lower id (peer 1) but nested under a notebook, plus root nodes with bad paths, each with ink.
    let update = remote_update(1, |t| {
        let nb = raw_node(t, loro::TreeParentId::Root, &[("kind", "NotebookDoc")]);
        let nested = raw_node(
            t,
            loro::TreeParentId::Node(nb),
            &[("kind", "RepoDoc"), ("path", "docs/a.md")],
        );
        raw_node(t, loro::TreeParentId::Node(nested), &[("kind", "InkLayer")]);
        for bad in ["../x.md", "docs/con.md", "docs/a.txt", "DOCS/a.md"] {
            let d = raw_node(
                t,
                loro::TreeParentId::Root,
                &[("kind", "RepoDoc"), ("path", bad)],
            );
            raw_node(t, loro::TreeParentId::Node(d), &[("kind", "InkLayer")]);
        }
        raw_node(t, loro::TreeParentId::Root, &[("kind", "RepoDoc")]);
    });
    store.import_remote(P, &update).await.unwrap();
    let rows = scene_rows(&store).await;
    assert_eq!(
        valid_repo_docs(&rows),
        [(root.clone(), "docs/a.md".to_owned())]
    );
    assert_eq!(rows.iter().filter(|r| r.kind == "RepoDoc").count(), 7);
    // Every InkLayer from the peer hangs under an invalid RepoDoc, so none is valid.
    assert!(rows
        .iter()
        .filter(|r| r.kind == "InkLayer")
        .all(|r| !r.valid));
    assert_eq!(
        store.ensure_repo_doc(P, "docs/a.md").await.unwrap(),
        (root, false)
    );
}

// --- #332: differential write_projection -----------------------------------------------------

type Stored = (
    String,
    Option<String>,
    String,
    i64,
    i64,
    String,
    String,
    String,
    Option<String>,
    i64,
);

fn stored_rows(db: &Db) -> Vec<Stored> {
    let conn = db.writer();
    let mut st = conn
        .prepare(
            "SELECT node_id, parent_id, kind, position, depth, title, text, meta, legacy_id, valid
               FROM scene_nodes WHERE project_id = ?1 ORDER BY node_id",
        )
        .unwrap();
    st.query_map([P], |r| {
        Ok((
            r.get(0)?,
            r.get(1)?,
            r.get(2)?,
            r.get(3)?,
            r.get(4)?,
            r.get(5)?,
            r.get(6)?,
            r.get(7)?,
            r.get(8)?,
            r.get(9)?,
        ))
    })
    .unwrap()
    .map(Result::unwrap)
    .collect()
}

fn rowids(db: &Db) -> HashMap<String, i64> {
    let conn = db.writer();
    let mut st = conn
        .prepare("SELECT node_id, rowid FROM scene_nodes WHERE project_id = ?1")
        .unwrap();
    st.query_map([P], |r| Ok((r.get(0)?, r.get(1)?)))
        .unwrap()
        .map(Result::unwrap)
        .collect()
}

fn fts_matches(db: &Db, term: &str) -> Vec<String> {
    let conn = db.writer();
    let mut st = conn
        .prepare(
            "SELECT n.node_id FROM scene_nodes_fts f JOIN scene_nodes n ON n.rowid = f.rowid
              WHERE scene_nodes_fts MATCH ?1 ORDER BY n.node_id",
        )
        .unwrap();
    st.query_map([format!("\"{term}\"")], |r| r.get(0))
        .unwrap()
        .map(Result::unwrap)
        .collect()
}

/// The stored projection equals a from-scratch projection of the document, and the FTS index
/// holds exactly the valid rows.
async fn assert_projection_is_exact(db: &Db, store: &SceneStore) {
    let mut want: Vec<Stored> = scene_rows(store)
        .await
        .into_iter()
        .map(|r| {
            (
                r.node_id,
                r.parent_id,
                r.kind,
                r.position,
                r.depth,
                r.title,
                r.text,
                r.meta.to_string(),
                r.legacy_id,
                r.valid as i64,
            )
        })
        .collect();
    want.sort();
    assert_eq!(stored_rows(db), want);
    let valid = want.iter().filter(|r| r.9 == 1).count() as i64;
    assert_eq!(count(db, "SELECT count(*) FROM scene_nodes_fts"), valid);
    for r in want.iter().filter(|r| r.9 == 1 && r.5.chars().count() >= 3) {
        assert!(
            fts_matches(db, &r.5).contains(&r.0),
            "title {:?} of {} is searchable",
            r.5,
            r.0
        );
    }
}

#[tokio::test]
async fn projection_writes_touch_only_changed_rows_and_match_a_full_rebuild() {
    let db = base_db();
    let store = SceneStore::new(db.clone());
    let out = store
        .write_ops(
            P,
            &ops(
                r#"[{"op":"create","kind":"NotebookDoc","client_id":"n","meta":{"title":"Alpha"}},
                {"op":"create","kind":"SpatialCanvas","client_id":"p1","parent":"$n","meta":{"title":"PageOne"}},
                {"op":"create","kind":"SpatialCanvas","client_id":"p2","parent":"$n","meta":{"title":"PageTwo"}},
                {"op":"create","kind":"RichBlock","client_id":"b","parent":"$p1","text":"hello wiki [[wikilink:x-1]]"},
                {"op":"create","kind":"RichBlock","client_id":"c","parent":"$p2","text":"second block"}]"#,
            ),
            Origin::Local,
        )
        .await
        .unwrap();
    let id = |i: usize| out.created[i].node_id.clone();
    let (nb, p1, p2, b, c) = (id(0), id(1), id(2), id(3), id(4));
    assert_projection_is_exact(&db, &store).await;
    assert_eq!(fts_matches(&db, "Alpha"), std::slice::from_ref(&nb));

    // Every later write keeps the rowid of each row that survives it (no delete + re-insert),
    // and the table still equals a from-scratch projection.
    let mut prev = rowids(&db);
    let steps: Vec<(&str, String)> = vec![
        (
            "insert a page",
            format!(
                r#"[{{"op":"create","kind":"SpatialCanvas","parent":"{nb}","meta":{{"title":"PageThree"}}}}]"#
            ),
        ),
        (
            "edit text",
            format!(r#"[{{"op":"edit_text","node":"{b}","pos":0,"delete":5,"insert":"howdy"}}]"#),
        ),
        (
            "rename (title)",
            format!(r#"[{{"op":"set_meta","node":"{nb}","key":"title","value":"Gamma"}}]"#),
        ),
        (
            "move a block to another page (depth and parent change)",
            format!(r#"[{{"op":"move","node":"{c}","parent":"{p1}","index":0}}]"#),
        ),
        (
            "reorder siblings (position changes)",
            format!(r#"[{{"op":"move","node":"{p2}","parent":"{nb}","index":0}}]"#),
        ),
        (
            "delete a subtree",
            format!(r#"[{{"op":"delete","node":"{p1}"}}]"#),
        ),
    ];
    for (name, json) in steps {
        store
            .write_ops(P, &ops(&json), Origin::Local)
            .await
            .unwrap();
        assert_projection_is_exact(&db, &store).await;
        let now = rowids(&db);
        for (node, rowid) in &now {
            if let Some(old) = prev.get(node) {
                assert_eq!(old, rowid, "{name}: row {node} was rewritten");
            }
        }
        prev = now;
    }
    // FTS follows the edits: the old title and the deleted rows no longer match.
    assert!(fts_matches(&db, "Alpha").is_empty());
    assert_eq!(fts_matches(&db, "Gamma"), std::slice::from_ref(&nb));
    assert!(fts_matches(&db, "PageOne").is_empty());
    assert_eq!(fts_matches(&db, "PageThree").len(), 1);
    // The links of the deleted page's block went with it.
    assert_eq!(count(&db, "SELECT count(*) FROM scene_links"), 0);
}

#[tokio::test]
async fn projection_follows_scene_links_and_survives_a_reload() {
    let db = base_db();
    let store = SceneStore::new(db.clone());
    let out = store
        .write_ops(
            P,
            &ops(
                r#"[{"op":"create","kind":"NotebookDoc","client_id":"n","meta":{"title":"Notes"}},
                {"op":"create","kind":"RichBlock","client_id":"b","parent":"$n","text":"see [[wikilink:x-1]] and [[cite:x-2]]"}]"#,
            ),
            Origin::Local,
        )
        .await
        .unwrap();
    let block = out.created[1].node_id.clone();
    assert_eq!(count(&db, "SELECT count(*) FROM scene_links"), 2);
    // Dropping one link removes only that link row.
    store
        .write_ops(
            P,
            &[SceneOp::EditText {
                node: block.clone(),
                pos: 20,
                delete: 17,
                insert: String::new(),
            }],
            Origin::Local,
        )
        .await
        .unwrap();
    assert_eq!(count(&db, "SELECT count(*) FROM scene_links"), 1);
    assert_eq!(
        count(&db, "SELECT count(*) FROM scene_links WHERE target = 'x-1'"),
        1
    );
    assert_projection_is_exact(&db, &store).await;
    let reopened = SceneStore::new(db.clone());
    reopened
        .write_ops(
            P,
            &ops(&format!(
                r#"[{{"op":"set_meta","node":"{block}","key":"block","value":"paragraph"}}]"#
            )),
            Origin::Local,
        )
        .await
        .unwrap();
    assert_projection_is_exact(&db, &reopened).await;
}

#[tokio::test]
async fn a_remote_import_flipping_validity_updates_rows_and_fts_in_place() {
    let db = base_db();
    let store = SceneStore::new(db.clone());
    let (local, _) = store.ensure_repo_doc(P, "docs/a.md").await.unwrap();
    store
        .write_ops(
            P,
            &ops(r#"[{"op":"create","kind":"NotebookDoc","meta":{"title":"Beta notes"}}]"#),
            Origin::Local,
        )
        .await
        .unwrap();
    assert_eq!(fts_matches(&db, "docs/a.md"), std::slice::from_ref(&local));
    let before = rowids(&db);
    // A lower peer's RepoDoc for the same path wins, so the local one becomes invalid in place.
    let update = remote_update(1, |t| {
        raw_node(
            t,
            loro::TreeParentId::Root,
            &[("kind", "RepoDoc"), ("path", "docs/a.md")],
        );
    });
    store.import_remote(P, &update).await.unwrap();
    assert_projection_is_exact(&db, &store).await;
    let after = rowids(&db);
    for (node, rowid) in &before {
        assert_eq!(after.get(node), Some(rowid), "row {node} kept its rowid");
    }
    let winners = fts_matches(&db, "docs/a.md");
    assert_eq!(winners.len(), 1);
    assert_ne!(winners[0], local, "the invalidated row left the FTS index");
    assert_eq!(fts_matches(&db, "Beta notes").len(), 1);
}

/// Logs every row write to `scene_nodes` (writer connection only) into a temp table.
fn log_row_writes(db: &Db) {
    db.writer()
        .execute_batch(
            "CREATE TEMP TABLE row_log(op TEXT, node TEXT);
             CREATE TEMP TRIGGER log_ins AFTER INSERT ON main.scene_nodes
               BEGIN INSERT INTO row_log VALUES ('insert', NEW.node_id); END;
             CREATE TEMP TRIGGER log_upd AFTER UPDATE ON main.scene_nodes
               BEGIN INSERT INTO row_log VALUES ('update', NEW.node_id); END;
             CREATE TEMP TRIGGER log_del AFTER DELETE ON main.scene_nodes
               BEGIN INSERT INTO row_log VALUES ('delete', OLD.node_id); END;",
        )
        .unwrap();
}

/// The logged row writes since the last call, as sorted (op, node) pairs.
fn take_row_writes(db: &Db) -> Vec<(String, String)> {
    let conn = db.writer();
    let mut st = conn
        .prepare("SELECT op, node FROM row_log ORDER BY op, node")
        .unwrap();
    let rows = st
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
        .unwrap()
        .map(Result::unwrap)
        .collect();
    conn.execute("DELETE FROM row_log", []).unwrap();
    rows
}

#[tokio::test]
async fn a_one_row_change_writes_exactly_that_row() {
    let db = base_db();
    let store = SceneStore::new(db.clone());
    let out = store
        .write_ops(
            P,
            &ops(
                r#"[{"op":"create","kind":"NotebookDoc","client_id":"n","meta":{"title":"Alpha"}},
                {"op":"create","kind":"SpatialCanvas","client_id":"p","parent":"$n"},
                {"op":"create","kind":"RichBlock","client_id":"a","parent":"$p","text":"first"},
                {"op":"create","kind":"RichBlock","client_id":"b","parent":"$p","text":"second"}]"#,
            ),
            Origin::Local,
        )
        .await
        .unwrap();
    let id = |i: usize| out.created[i].node_id.clone();
    let (nb, page, a) = (id(0), id(1), id(2));
    log_row_writes(&db);
    let one = |op: &str, node: &str| vec![(op.to_owned(), node.to_owned())];

    // Appending a page inserts that one row; nothing else is touched.
    let added = store
        .write_ops(
            P,
            &ops(&format!(
                r#"[{{"op":"create","kind":"SpatialCanvas","parent":"{nb}"}}]"#
            )),
            Origin::Local,
        )
        .await
        .unwrap();
    assert_eq!(
        take_row_writes(&db),
        one("insert", &added.created[0].node_id)
    );
    // An edit and a rename each update their own row.
    store
        .write_ops(
            P,
            &[SceneOp::EditText {
                node: a.clone(),
                pos: 0,
                delete: 5,
                insert: "1st".into(),
            }],
            Origin::Local,
        )
        .await
        .unwrap();
    assert_eq!(take_row_writes(&db), one("update", &a));
    let rename = ops(&format!(
        r#"[{{"op":"set_meta","node":"{nb}","key":"title","value":"Beta"}}]"#
    ));
    store.write_ops(P, &rename, Origin::Local).await.unwrap();
    assert_eq!(take_row_writes(&db), one("update", &nb));
    // The same value again changes the document but no projected row.
    let same = ops(&format!(
        r#"[{{"op":"set_meta","node":"{nb}","key":"title","value":"Beta"}}]"#
    ));
    store.write_ops(P, &same, Origin::Local).await.unwrap();
    assert_eq!(take_row_writes(&db), vec![]);
    // Deleting a leaf deletes its row and nothing else (its siblings keep their positions).
    store
        .write_ops(
            P,
            &ops(&format!(r#"[{{"op":"delete","node":"{a}"}}]"#)),
            Origin::Local,
        )
        .await
        .unwrap();
    let writes = take_row_writes(&db);
    assert!(writes.contains(&("delete".into(), a.clone())));
    assert!(
        writes
            .iter()
            .all(|(op, node)| (op == "delete" && *node == a)
                || (op == "update" && !node.is_empty() && *node != page && *node != nb)),
        "only the deleted row and the siblings it shifts: {writes:?}"
    );
    assert_projection_is_exact(&db, &store).await;
}

#[tokio::test]
async fn a_failure_midway_through_the_row_writes_rolls_everything_back() {
    let db = base_db();
    let store = SceneStore::new(db.clone());
    let out = store
        .write_ops(
            P,
            &ops(
                r#"[{"op":"create","kind":"NotebookDoc","client_id":"n","meta":{"title":"Keep"}}]"#,
            ),
            Origin::Local,
        )
        .await
        .unwrap();
    let nb = out.created[0].node_id.clone();
    let (rows, ids) = (stored_rows(&db), rowids(&db));
    let before = scene_rows(&store).await;
    // The update of "Keep" runs first, then the insert of "Boom" aborts the transaction.
    db.writer()
        .execute_batch(
            "CREATE TEMP TRIGGER boom BEFORE INSERT ON main.scene_nodes WHEN NEW.title = 'Boom'
               BEGIN SELECT RAISE(ABORT, 'boom'); END;",
        )
        .unwrap();
    let doomed = ops(&format!(
        r#"[{{"op":"set_meta","node":"{nb}","key":"title","value":"Changed"}},
            {{"op":"create","kind":"NotebookDoc","meta":{{"title":"Boom"}}}}]"#
    ));
    assert!(store.write_ops(P, &doomed, Origin::Local).await.is_err());
    assert_eq!(stored_rows(&db), rows, "the earlier update rolled back");
    assert_eq!(rowids(&db), ids);
    assert!(fts_matches(&db, "Changed").is_empty());
    assert_eq!(fts_matches(&db, "Keep"), std::slice::from_ref(&nb));
    assert_eq!(
        scene_rows(&store).await,
        before,
        "memory did not move either"
    );
    assert_eq!(count(&db, "SELECT count(*) FROM project_crdt_oplog"), 0);
    // The store still works once the fault is gone.
    db.writer().execute_batch("DROP TRIGGER boom").unwrap();
    store.write_ops(P, &doomed, Origin::Local).await.unwrap();
    assert_projection_is_exact(&db, &store).await;
    assert_eq!(fts_matches(&db, "Changed"), std::slice::from_ref(&nb));
}

#[tokio::test]
async fn a_failed_write_leaves_the_differential_projection_untouched() {
    let db = base_db();
    let store = SceneStore::new(db.clone());
    store
        .write_ops(
            P,
            &ops(r#"[{"op":"create","kind":"NotebookDoc","meta":{"title":"Keep"}}]"#),
            Origin::Local,
        )
        .await
        .unwrap();
    let (rows, ids) = (stored_rows(&db), rowids(&db));
    store.inject_fault(Some(Fault::AfterOplog));
    assert!(store
        .write_ops(
            P,
            &ops(r#"[{"op":"create","kind":"NotebookDoc","meta":{"title":"Lost"}}]"#),
            Origin::Local,
        )
        .await
        .is_err());
    store.inject_fault(None);
    assert_eq!(stored_rows(&db), rows);
    assert_eq!(rowids(&db), ids);
    assert!(fts_matches(&db, "Lost").is_empty());
}

/// A write waiting for the database, or computing, must leave the async threads to other tasks.
#[tokio::test(flavor = "multi_thread", worker_threads = 1)]
async fn a_slow_write_does_not_hold_up_other_tasks() {
    let db = base_db();
    let store = Arc::new(SceneStore::new(db.clone()));
    let (locked_tx, locked) = std::sync::mpsc::channel();
    let (release, held) = std::sync::mpsc::channel::<()>();
    let holder = std::thread::spawn({
        let db = db.clone();
        move || {
            let _writer = db.writer();
            locked_tx.send(()).unwrap();
            let _ = held.recv();
        }
    });
    locked.recv().unwrap();
    let write = tokio::spawn({
        let store = store.clone();
        async move {
            let one = ops(r#"[{"op":"create","kind":"NotebookDoc"}]"#);
            store.write_ops(P, &one, Origin::Local).await
        }
    });
    // Queued behind the write on the only worker thread. That thread also runs Tokio's timers, so the
    // test waits without them.
    let (ran_tx, ran) = std::sync::mpsc::channel();
    tokio::spawn(async move { ran_tx.send(()) });
    let ran = ran.recv_timeout(std::time::Duration::from_secs(5));
    assert!(!write.is_finished(), "the write waits for the database");
    release.send(()).unwrap();
    holder.join().unwrap();
    write.await.unwrap().unwrap();
    assert!(ran.is_ok(), "another task ran while the write waited");
}

/// A document that another computer changes, and what it did since `before`.
fn change_since(doc: &LoroDoc, before: &loro::VersionVector) -> Vec<u8> {
    doc.commit();
    doc.export(ExportMode::updates(before)).unwrap()
}

/// Loro keeps a change whose history is missing until that history comes. Such a change is not in
/// SQLite, so it must not stay in the document either.
#[tokio::test]
async fn a_change_with_missing_history_does_not_block_later_writes() {
    let db = base_db();
    let store = SceneStore::new(db.clone());
    let create = ops(r#"[{"op":"create","kind":"NotebookDoc","meta":{"title":"One"}}]"#);
    store.write_ops(P, &create, Origin::Local).await.unwrap();

    // Another computer knows later writes of this one, as after a restored backup.
    let (ahead, peer) = store.read(P, |d| (d.fork(), d.peer_id())).await.unwrap();
    ahead.set_peer_id(peer).unwrap();
    ahead.get_tree("scene").create(None).unwrap();
    ahead.commit();
    ahead.set_peer_id(77).unwrap();
    let known = ahead.oplog_vv();
    ahead.get_tree("scene").create(None).unwrap();
    let update = change_since(&ahead, &known);
    let out = store.import_remote(P, &update).await.unwrap();
    assert!(out.update.is_empty(), "nothing of it can be applied yet");

    store.write_ops(P, &create, Origin::Local).await.unwrap();
    assert_eq!(scene_rows(&store).await.len(), 2);
    assert_projection_is_exact(&db, &store).await;
}

#[tokio::test]
async fn a_refused_change_with_missing_history_does_not_spoil_a_good_one() {
    let db = base_db();
    let store = SceneStore::new(db.clone());
    let create = ops(r#"[{"op":"create","kind":"NotebookDoc","meta":{"title":"One"}}]"#);
    store.write_ops(P, &create, Origin::Local).await.unwrap();

    let peer = store.read(P, |d| d.fork()).await.unwrap();
    peer.set_peer_id(77).unwrap();
    let start = peer.oplog_vv();
    raw_node(
        &peer.get_tree("scene"),
        loro::TreeParentId::Root,
        &[("kind", "NotebookDoc")],
    );
    let good = change_since(&peer, &start);
    let middle = peer.oplog_vv();
    peer.get_map("not a scene").insert("a", 1).unwrap();
    let bad = change_since(&peer, &middle);

    assert!(store.import_remote(P, &bad).await.is_err());
    store.import_remote(P, &good).await.unwrap();
    assert_eq!(scene_rows(&store).await.len(), 2);
    assert_projection_is_exact(&db, &store).await;
}

#[tokio::test]
async fn a_deleted_import_does_not_come_back() {
    let db = legacy_db();
    migrate_all(&db).unwrap();
    let store = SceneStore::new(db.clone()).with_compact_after(2);
    let old = |rows: Vec<cboard_sync::scene::SceneRow>| -> Vec<String> {
        rows.into_iter()
            .filter(|r| r.legacy_id.is_some())
            .map(|r| r.node_id)
            .collect()
    };
    let before = old(scene_rows(&store).await);
    let delete: Vec<SceneOp> = ops(&format!(r#"[{{"op":"delete","node":"{}"}}]"#, before[0]));
    store.write_ops(P, &delete, Origin::Local).await.unwrap();
    let left = old(scene_rows(&store).await).len();
    assert!(left < before.len());
    store.catch_up_legacy(P).await.unwrap();
    assert_eq!(old(scene_rows(&store).await).len(), left);

    // The next start reads the deletion from the log, a later one from the snapshot.
    for round in 0..2 {
        let log: i64 = db
            .writer()
            .query_row("SELECT count(*) FROM project_crdt_oplog", [], |r| r.get(0))
            .unwrap();
        assert_eq!(log == 0, round == 1, "{log}");
        let store = SceneStore::new(db.clone()).with_compact_after(2);
        store.catch_up_legacy(P).await.unwrap();
        assert_eq!(old(scene_rows(&store).await).len(), left, "round {round}");
        store
            .write_ops(P, &title("x"), Origin::Local)
            .await
            .unwrap();
        store.merge_due(Duration::ZERO).unwrap();
    }
}

const Q: &str = "019a4000-0000-7000-8000-0000000000cc";

fn title(t: &str) -> Vec<SceneOp> {
    ops(&format!(
        r#"[{{"op":"create","kind":"NotebookDoc","meta":{{"title":"{t}"}}}}]"#
    ))
}

#[tokio::test]
async fn only_projects_with_new_older_rows_need_a_catch_up() {
    let db = legacy_db();
    migrate_all(&db).unwrap();
    db.writer()
        .execute(
            "INSERT INTO projects(id, title, visibility, owner_id) VALUES (?1, 'Q', 'private', 'u1')",
            [Q],
        )
        .unwrap();
    let store = SceneStore::new(db.clone());
    let none: Vec<String> = Vec::new();
    assert_eq!(store.projects_to_catch_up().unwrap(), none);

    add_journal(&db.writer(), "j9", "2026-11-05T10:00:00Z");
    assert_eq!(store.projects_to_catch_up().unwrap(), [P]);
    store.catch_up_legacy(P).await.unwrap();
    assert_eq!(store.projects_to_catch_up().unwrap(), none);

    let element = |sql: &str| {
        let c = db.writer();
        c.execute("UPDATE whiteboard_seq SET seq = seq + 1", [])
            .unwrap();
        c.execute(sql, []).unwrap();
    };
    element(
        "INSERT INTO whiteboard_elements(board_id, element_id, version, version_nonce, \"index\", data, author_kind, author_id, last_editor_kind, last_editor_id, seq)
         SELECT board_id, 'e9', 1, 1, 'a9', data, 'human', 'u1', 'human', 'u1', seq + 2
           FROM whiteboard_elements WHERE element_id = 'e1'",
    );
    assert_eq!(store.projects_to_catch_up().unwrap(), [P], "a new element");
    element(
        "UPDATE whiteboard_elements SET is_deleted = 1, version = 2, seq = seq + 1
          WHERE element_id = 'e9'",
    );
    assert_eq!(store.projects_to_catch_up().unwrap(), none);
}

#[tokio::test]
async fn a_scene_that_nobody_uses_leaves_memory_and_loads_again() {
    let db = base_db();
    db.writer()
        .execute(
            "INSERT INTO projects(id, title, visibility, owner_id) VALUES (?1, 'Q', 'private', 'u1')",
            [Q],
        )
        .unwrap();
    let store = SceneStore::new(db.clone());
    store
        .write_ops(P, &title("One"), Origin::Local)
        .await
        .unwrap();
    store
        .write_ops(Q, &title("Two"), Origin::Local)
        .await
        .unwrap();
    let peer = store.read(P, |d| d.peer_id()).await.unwrap();
    assert_eq!(store.loaded_projects(), 2);

    drop(store.take_idle(Duration::from_secs(3600), None));
    assert_eq!(store.loaded_projects(), 2, "used a moment ago");
    drop(store.take_idle(Duration::ZERO, Some(&P.to_uppercase())));
    assert_eq!(store.loaded_projects(), 1, "the open project stays");
    drop(store.take_idle(Duration::ZERO, None));
    assert_eq!(store.loaded_projects(), 0);

    store
        .write_ops(P, &title("Three"), Origin::Local)
        .await
        .unwrap();
    assert_eq!(store.read(P, |d| d.peer_id()).await.unwrap(), peer);
    assert_eq!(scene_rows(&store).await.len(), 2);
}

/// Two copies of one scene in memory would give the same number to two writes and lose one.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn writes_lose_nothing_while_scenes_leave_memory() {
    const WRITERS: usize = 4;
    const EACH: usize = 40;
    let db = base_db();
    let store = Arc::new(SceneStore::new(db.clone()));
    let writers: Vec<_> = (0..WRITERS)
        .map(|w| {
            let store = store.clone();
            tokio::spawn(async move {
                for i in 0..EACH {
                    store
                        .write_ops(P, &title("x"), Origin::Local)
                        .await
                        .unwrap();
                    // Uneven pauses, so that the scene is sometimes in use and sometimes not.
                    tokio::time::sleep(Duration::from_millis(((w * 3 + i) % 7) as u64)).await;
                }
            })
        })
        .collect();
    let mut freed = 0;
    while writers.iter().any(|w| !w.is_finished()) {
        freed += store.take_idle(Duration::ZERO, None).len();
        tokio::time::sleep(Duration::from_micros(200)).await;
    }
    for w in writers {
        w.await.unwrap();
    }
    assert!(freed > 0, "no scene was freed between the writes");
    assert_eq!(
        scene_rows(&SceneStore::new(db.clone())).await.len(),
        WRITERS * EACH
    );
    assert_projection_is_exact(&db, &store).await;
}

fn file_db() -> (cboard_testdir::TempDir, Arc<Db>) {
    let dir = cboard_testdir::tempdir().unwrap();
    let db = Db::open(dir.path().join("cboard.db")).unwrap();
    migrate_all(&db).unwrap();
    seed_project(&db);
    (dir, Arc::new(db))
}

#[test]
fn a_load_does_not_wait_for_the_writer() {
    let (_dir, db) = file_db();
    let store = Arc::new(SceneStore::new(db.clone()));
    let runtime = || {
        tokio::runtime::Builder::new_current_thread()
            .build()
            .unwrap()
    };
    let notebook = ops(r#"[{"op":"create","kind":"NotebookDoc"}]"#);
    runtime()
        .block_on(store.write_ops(P, &notebook, Origin::Local))
        .unwrap();
    drop(store.take_idle(Duration::ZERO, None));
    assert_eq!(store.loaded_projects(), 0);

    let (held, is_held) = std::sync::mpsc::channel();
    let (release, released) = std::sync::mpsc::channel::<()>();
    let holder = std::thread::spawn(move || {
        let _writer = db.writer();
        held.send(()).unwrap();
        let _ = released.recv();
    });
    is_held.recv().unwrap();
    let (done, is_done) = std::sync::mpsc::channel();
    let reader = std::thread::spawn(move || {
        let rows = runtime().block_on(store.read(P, |d| project(d).0.len()));
        done.send(rows).unwrap();
    });
    let loaded = is_done.recv_timeout(Duration::from_secs(10));
    release.send(()).unwrap();
    holder.join().unwrap();
    reader.join().unwrap();
    assert_eq!(loaded.expect("the load waited for the writer"), Ok(1));
}

#[tokio::test]
async fn a_load_from_a_read_connection_has_the_snapshot_and_the_oplog() {
    // With the first limit the writes stay in the oplog, with the second they are compacted.
    for (compact_after, oplog) in [(100, 3), (2, 0)] {
        let (_dir, db) = file_db();
        let store = SceneStore::new(db.clone()).with_compact_after(compact_after);
        for _ in 0..4 {
            store
                .write_ops(
                    P,
                    &ops(r#"[{"op":"create","kind":"NotebookDoc"}]"#),
                    Origin::Local,
                )
                .await
                .unwrap();
        }
        store.merge_due(Duration::ZERO).unwrap();
        assert_eq!(count(&db, "SELECT count(*) FROM project_crdt_oplog"), oplog);
        let vv = store.read(P, |d| d.oplog_vv()).await.unwrap();
        let rows = scene_rows(&store).await;
        assert_eq!(rows.len(), 4);
        drop(store.take_idle(Duration::ZERO, None));
        assert_eq!(store.loaded_projects(), 0);
        assert_eq!(store.read(P, |d| d.oplog_vv()).await.unwrap(), vv);
        assert_eq!(scene_rows(&store).await, rows);
    }
}

/// #453: every stored write has a number, so that a client can tell its own write from others.
#[tokio::test]
async fn stored_writes_are_numbered_per_project_and_past_a_restart() {
    let db = base_db();
    let store = SceneStore::new(Arc::clone(&db));
    let start = store.revision(P);
    let page: Vec<SceneOp> =
        serde_json::from_str(r#"[{"op":"create","kind":"SpatialCanvas"}]"#).unwrap();

    let a = store.write_ops(P, &page, Origin::Local).await.unwrap();
    assert_eq!(a.previous_revision, start);
    assert!(a.revision > start);
    assert_eq!(store.revision(&P.to_ascii_uppercase()), a.revision);
    let b = store.write_ops(P, &page, Origin::Agent).await.unwrap();
    assert_eq!(b.previous_revision, a.revision);
    assert!(b.revision > a.revision && b.revision < 1 << 53);

    // Nothing stored, nothing new: a no-op and a refused batch.
    let none = store.write_ops(P, &[], Origin::Local).await.unwrap();
    assert_eq!(
        (none.previous_revision, none.revision),
        (b.revision, b.revision)
    );
    let bad: Vec<SceneOp> = serde_json::from_str(r#"[{"op":"delete","node":"9@9"}]"#).unwrap();
    store.write_ops(P, &bad, Origin::Local).await.unwrap_err();
    assert_eq!(store.revision(P), b.revision);

    // A forgotten project never gets an old number back, nor does a new process.
    store.forget(P);
    let again = store.revision(P);
    assert!(again > b.revision);
    std::thread::sleep(Duration::from_millis(5));
    assert!(SceneStore::new(db).revision(P) > again);
}

/// #460: merging the update log is not part of an edit.
const LOG: &str = "SELECT count(*) FROM project_crdt_oplog";

async fn add(store: &SceneStore, times: usize) {
    for _ in 0..times {
        store
            .write_ops(P, &title("t"), Origin::Local)
            .await
            .unwrap();
    }
}

/// A database opened again has the document that `store` holds.
async fn assert_reloads(db: &Arc<Db>, store: &SceneStore) {
    let vv = store.read(P, |d| d.oplog_vv()).await.unwrap();
    let fresh = SceneStore::new(db.clone());
    assert_eq!(fresh.read(P, |d| d.oplog_vv()).await.unwrap(), vv);
    assert_eq!(scene_rows(&fresh).await, scene_rows(store).await);
}

fn merged_store(compact_after: i64) -> (Arc<Db>, SceneStore) {
    let db = base_db();
    let store = SceneStore::new(db.clone()).with_compact_after(compact_after);
    (db, store)
}

#[tokio::test]
async fn an_edit_past_the_threshold_only_appends_and_the_merge_runs_after_a_quiet_time() {
    let (db, store) = merged_store(3);
    add(&store, 7).await;
    assert_eq!(count(&db, LOG), 6);
    assert_eq!(store.merge_due(Duration::from_secs(3600)).unwrap(), 0);
    assert_eq!(count(&db, LOG), 6);
    assert_eq!(store.merge_due(Duration::ZERO).unwrap(), 1);
    assert_eq!(count(&db, LOG), 0);
    assert_reloads(&db, &store).await;
    // A second round of the same.
    add(&store, 3).await;
    assert_eq!(store.merge_due(Duration::ZERO).unwrap(), 1);
    assert_eq!(count(&db, LOG), 0);
    assert_reloads(&db, &store).await;
}

#[tokio::test]
async fn edits_made_during_a_merge_are_kept() {
    let (db, store) = merged_store(3);
    add(&store, 5).await;
    let merge = store.prepare_merge(P).unwrap().expect("a long log");
    add(&store, 2).await;
    assert!(store.commit_merge(merge).unwrap());
    assert_eq!(count(&db, LOG), 2);
    assert_reloads(&db, &store).await;
    // Numbers go on from the rows that stayed.
    add(&store, 1).await;
    assert_reloads(&db, &store).await;
}

#[tokio::test]
async fn a_merge_cut_off_at_any_point_loses_nothing() {
    let (db, store) = merged_store(3);
    add(&store, 5).await;
    // Before the write: the prepared snapshot is never stored.
    drop(store.prepare_merge(P).unwrap().expect("a long log"));
    assert_eq!(count(&db, LOG), 4);
    assert_reloads(&db, &store).await;
    // Inside the write.
    let merge = store.prepare_merge(P).unwrap().expect("a long log");
    store.inject_fault(Some(Fault::MidCompaction));
    assert!(store.commit_merge(merge).is_err());
    store.inject_fault(None);
    assert_eq!(count(&db, LOG), 4);
    assert_reloads(&db, &store).await;
}

#[tokio::test]
async fn a_merge_that_another_one_overtook_changes_nothing() {
    let (db, store) = merged_store(2);
    add(&store, 4).await;
    let old = store.prepare_merge(P).unwrap().expect("a long log");
    // The log reaches its cap and is merged by the edit, then numbered from 1 again.
    add(&store, 8).await;
    assert!(count(&db, LOG) < 8);
    let left = count(&db, LOG);
    assert!(!store.commit_merge(old).unwrap());
    assert_eq!(count(&db, LOG), left);
    assert_reloads(&db, &store).await;
}

#[tokio::test]
async fn a_log_at_its_cap_is_merged_by_the_edit() {
    let (db, store) = merged_store(2);
    add(&store, 8).await;
    assert_eq!(count(&db, LOG), 7);
    add(&store, 1).await;
    assert_eq!(count(&db, LOG), 0);
    assert_reloads(&db, &store).await;
}

#[tokio::test]
async fn a_waiting_merge_outlives_the_scene_in_memory_but_not_the_project() {
    let (db, store) = merged_store(2);
    add(&store, 4).await;
    drop(store.take_idle(Duration::ZERO, None));
    assert_eq!(store.merge_due(Duration::ZERO).unwrap(), 1);
    assert_eq!(store.loaded_projects(), 0);
    assert_eq!(count(&db, LOG), 0);
    add(&store, 2).await;
    db.writer().execute("DELETE FROM projects", []).unwrap();
    assert_eq!(store.merge_due(Duration::ZERO).unwrap(), 0);
    assert_eq!(count(&db, LOG), 0);
}

/// Numbering starts at 1 again once a merge has emptied the log and the scene is loaded again.
#[tokio::test]
async fn numbers_that_start_again_are_not_taken_for_rows_already_merged() {
    let (db, store) = merged_store(2);
    add(&store, 4).await;
    let old = store.prepare_merge(P).unwrap().expect("a long log");
    assert_eq!(store.merge_due(Duration::ZERO).unwrap(), 1);
    drop(store.take_idle(Duration::ZERO, None));
    add(&store, 3).await;
    let first: i64 = count(&db, "SELECT min(seq) FROM project_crdt_oplog");
    assert_eq!(first, 1);
    assert!(!store.commit_merge(old).unwrap());
    assert_eq!(count(&db, LOG), 3);
    assert_reloads(&db, &store).await;
}

#[tokio::test]
async fn only_one_of_two_merges_of_a_project_is_stored() {
    let (db, store) = merged_store(2);
    add(&store, 4).await;
    let one = store.prepare_merge(P).unwrap().expect("a long log");
    add(&store, 1).await;
    let two = store.prepare_merge(P).unwrap().expect("a long log");
    assert!(store.commit_merge(one).unwrap());
    assert!(!store.commit_merge(two).unwrap());
    assert_eq!(count(&db, LOG), 1);
    assert_reloads(&db, &store).await;
}

/// A restore or a replaced project may keep the snapshot and hold other rows.
#[tokio::test]
async fn a_merge_of_data_that_was_replaced_changes_nothing() {
    for change in [
        "UPDATE project_crdt_oplog SET update_blob = x'00' WHERE seq = 1",
        "DELETE FROM project_crdt_oplog WHERE seq = 2",
        "UPDATE project_crdt_state SET snapshot = x''",
        "DELETE FROM projects",
    ] {
        let (db, store) = merged_store(2);
        add(&store, 4).await;
        let merge = store.prepare_merge(P).unwrap().expect("a long log");
        db.writer().execute(change, []).unwrap();
        let stored = || {
            let sql = "SELECT (SELECT hex(snapshot) FROM project_crdt_state) || ' ' ||
                (SELECT group_concat(seq || ':' || hex(update_blob)) FROM project_crdt_oplog)";
            let read = |r: &rusqlite::Row| r.get::<_, Option<String>>(0);
            db.writer().query_row(sql, [], read).unwrap()
        };
        let before = stored();
        assert!(!store.commit_merge(merge).unwrap(), "{change}");
        assert_eq!(stored(), before, "{change}");
    }
}

#[tokio::test]
async fn a_merged_snapshot_loads_as_the_snapshot_and_log_did() {
    let (db, store) = merged_store(3);
    let block = r#"[{"op":"create","kind":"NotebookDoc","client_id":"n"},
        {"op":"create","kind":"RichBlock","parent":"$n","text":"see [[wikilink:g-1]]"}]"#;
    for _ in 0..3 {
        store
            .write_ops(P, &ops(block), Origin::Local)
            .await
            .unwrap();
        add(&store, 1).await;
    }
    let loaded = || async {
        let fresh = SceneStore::new(db.clone());
        fresh
            .read(P, |d| (d.get_deep_value(), d.oplog_vv(), project(d)))
            .await
            .unwrap()
    };
    let before = loaded().await;
    assert!(!before.2 .1.is_empty(), "links");
    assert_eq!(store.merge_due(Duration::ZERO).unwrap(), 1);
    assert_eq!(count(&db, LOG), 0);
    assert_eq!(loaded().await, before);
}
