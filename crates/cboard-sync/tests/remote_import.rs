//! A remote update that is malformed, foreign (a pre-scene Loro document) or fails to commit
//! leaves the scene document's version vector, the oplog and `scene_nodes` unchanged.

use cboard_storage::Db;
use cboard_sync::scene::{apply_ops, prepare_doc};
use cboard_sync::scene_store::{migrate_all, Fault, Origin, SceneStore};
use loro::{ExportMode, LoroDoc};
use std::sync::Arc;

const P: &str = "019a4000-0000-7000-8000-0000000000aa";

type State = (Vec<u8>, i64, Vec<(String, String)>);

async fn state(db: &Db, store: &SceneStore) -> State {
    let vv = store.read(P, |d| d.oplog_vv().encode()).await.unwrap();
    let conn = db.writer();
    let oplog = conn
        .query_row(
            "SELECT count(*) FROM project_crdt_oplog WHERE project_id = ?1",
            [P],
            |r| r.get(0),
        )
        .unwrap();
    let mut st = conn
        .prepare("SELECT node_id, meta FROM scene_nodes WHERE project_id = ?1 ORDER BY node_id")
        .unwrap();
    let rows = st
        .query_map([P], |r| Ok((r.get(0)?, r.get(1)?)))
        .unwrap()
        .map(Result::unwrap)
        .collect();
    (vv, oplog, rows)
}

#[tokio::test]
async fn rejected_remote_updates_change_nothing() {
    let tmp = tempfile::TempDir::new().unwrap();
    let db = Arc::new(Db::open(tmp.path().join("cboard.db")).unwrap());
    migrate_all(&db).unwrap();
    db.writer()
        .execute_batch(&format!(
            "INSERT INTO users(id, display_name) VALUES ('u1', 'U');
             INSERT INTO projects(id, title, visibility, owner_id) VALUES ('{P}', 'P', 'private', 'u1');"
        ))
        .unwrap();
    let store = SceneStore::new(Arc::clone(&db));
    for title in ["One", "Two"] {
        store
            .write_ops(
                P,
                &serde_json::from_str::<Vec<_>>(&format!(
                    r#"[{{"op":"create","kind":"NotebookDoc","meta":{{"title":"{title}"}}}}]"#
                ))
                .unwrap(),
                Origin::Local,
            )
            .await
            .unwrap();
    }
    let before = state(&db, &store).await;
    assert_eq!(before.1, 1, "the second write is in the oplog");

    // Malformed bytes.
    assert!(store
        .import_remote(P, &[0xde, 0xad, 0xbe, 0xef])
        .await
        .is_err());
    assert_eq!(state(&db, &store).await, before);

    // A pre-scene relay document (root maps such as `project` and `boards`).
    let legacy = LoroDoc::new();
    legacy.get_map("project").insert("id", P).unwrap();
    legacy.get_map("boards").insert("b1", "{}").unwrap();
    legacy.commit();
    let err = store
        .import_remote(P, &legacy.export(ExportMode::Snapshot).unwrap())
        .await
        .unwrap_err();
    assert!(err.to_string().contains("not a scene document"), "{err}");
    assert_eq!(state(&db, &store).await, before);

    // A valid scene update from another peer whose commit fails.
    let other = store.read(P, |d| d.fork()).await.unwrap();
    other.set_peer_id(424_242).unwrap();
    prepare_doc(&other);
    let base = other.oplog_vv();
    apply_ops(
        &other,
        &serde_json::from_str::<Vec<_>>(
            r#"[{"op":"create","kind":"NotebookDoc","meta":{"title":"Remote"}}]"#,
        )
        .unwrap(),
    )
    .unwrap();
    other.commit();
    let update = other.export(ExportMode::updates(&base)).unwrap();
    store.inject_fault(Some(Fault::AfterOplog));
    assert!(store.import_remote(P, &update).await.is_err());
    assert_eq!(state(&db, &store).await, before);

    // The same update applies once storage works again.
    store.inject_fault(None);
    store.import_remote(P, &update).await.unwrap();
    let after = state(&db, &store).await;
    assert_ne!(after.0, before.0);
    assert_eq!(after.1, 2);
    assert_eq!(after.2.len(), 3);
}

#[tokio::test]
async fn a_failed_first_import_leaves_no_scene_state() {
    let tmp = tempfile::TempDir::new().unwrap();
    let db = Arc::new(Db::open(tmp.path().join("cboard.db")).unwrap());
    migrate_all(&db).unwrap();
    db.writer()
        .execute_batch(&format!(
            "INSERT INTO users(id, display_name) VALUES ('u1', 'U');
             INSERT INTO projects(id, title, visibility, owner_id) VALUES ('{P}', 'P', 'private', 'u1');"
        ))
        .unwrap();
    let store = SceneStore::new(Arc::clone(&db));
    let empty_vv = store.read(P, |d| d.oplog_vv().encode()).await.unwrap();

    // A remote peer's scene with one notebook.
    let remote = LoroDoc::new();
    remote.set_peer_id(777).unwrap();
    prepare_doc(&remote);
    apply_ops(
        &remote,
        &serde_json::from_str::<Vec<_>>(
            r#"[{"op":"create","kind":"NotebookDoc","meta":{"title":"Remote"}}]"#,
        )
        .unwrap(),
    )
    .unwrap();
    remote.commit();
    let snapshot = remote.export(ExportMode::Snapshot).unwrap();

    let rows = |table: &str| -> i64 {
        db.writer()
            .query_row(
                &format!("SELECT count(*) FROM {table} WHERE project_id = ?1"),
                [P],
                |r| r.get(0),
            )
            .unwrap()
    };
    store.inject_fault(Some(Fault::AfterFirstSnapshot));
    assert!(store.import_remote(P, &snapshot).await.is_err());
    assert_eq!(store.rejected_remote_imports(), 1);
    assert_eq!(rows("project_crdt_state"), 0);
    assert_eq!(rows("scene_nodes"), 0);
    assert_eq!(
        store.read(P, |d| d.oplog_vv().encode()).await.unwrap(),
        empty_vv
    );

    store.inject_fault(None);
    store.import_remote(P, &snapshot).await.unwrap();
    assert_eq!(rows("project_crdt_state"), 1);
    assert_eq!(rows("scene_nodes"), 1);
    assert_ne!(
        store.read(P, |d| d.oplog_vv().encode()).await.unwrap(),
        empty_vv
    );
    // Survives a reload from SQLite.
    assert_eq!(
        SceneStore::new(Arc::clone(&db))
            .read(P, |d| d.oplog_vv().encode())
            .await
            .unwrap(),
        store.read(P, |d| d.oplog_vv().encode()).await.unwrap()
    );
}
