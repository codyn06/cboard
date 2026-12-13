//! Scene persistence: reload, atomic failure, compaction, concurrency, and the legacy import
//! (Phase A inside migration 3, Phase B catch-up). In-memory SQLite only.

use cboard_core::error::DbCode;
use cboard_core::scene::SceneOp;
use cboard_storage::{migrate::migrate_with_hook, Db, DbError};
use cboard_sync::scene::{node_json, prepare_doc, project};
use cboard_sync::scene_store::{migrate_all, migrate_project_legacy, Fault, Origin, SceneStore};
use loro::{ExportMode, LoroDoc};
use rusqlite::params;
use std::sync::Arc;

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
    // D-17: the scene never writes the agent graph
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
    let store = SceneStore::new(db.clone()).with_compact_after(3);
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
    // seq 3 reaches the threshold: snapshot rewritten, then the fault fires before truncation
    assert!(store
        .write_ops(
            P,
            &ops(r#"[{"op":"create","kind":"NotebookDoc"}]"#),
            Origin::Local
        )
        .await
        .is_err());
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
    assert_eq!(migrate_all(&db).unwrap(), vec![3, 4, 5]);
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
