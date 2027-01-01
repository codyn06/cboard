//! A restored database goes on editing shared scenes without breaking the merge.

use cboard_core::{
    scene::SceneOp,
    seams::{Clock, SystemClock, SystemIdGen},
    time::Timestamp,
};
use cboard_storage::{
    copies::{self, Env, Kind},
    projects,
    restore::{restore, Damaged},
    users, Db,
};
use cboard_sync::scene_store::{migrate_all, Origin, SceneStore};
use loro::{ExportMode, LoroDoc};
use serde_json::{json, Value};
use std::{sync::Arc, time::Duration};

async fn write(store: &SceneStore, project: &str, title: &str) {
    let ops: Vec<SceneOp> = serde_json::from_value(json!([
        {"op": "create", "kind": "NotebookDoc", "meta": {"title": title, "format": "notebook"}}
    ]))
    .unwrap();
    store.write_ops(project, &ops, Origin::Local).await.unwrap();
}

/// What the relay does: each side gets what the other has and it lacks.
async fn exchange(store: &SceneStore, project: &str, there: &LoroDoc) {
    let here = store.read(project, |d| d.fork()).await.unwrap();
    let to_there = here.export(ExportMode::updates(&there.oplog_vv())).unwrap();
    let to_here = there.export(ExportMode::updates(&here.oplog_vv())).unwrap();
    there.import(&to_there).unwrap();
    store.import_remote(project, &to_here).await.unwrap();
}

fn titles(value: &Value, out: &mut Vec<String>) {
    match value {
        Value::Object(map) => {
            if let Some(Value::String(title)) = map.get("title") {
                out.push(title.clone());
            }
            map.values().for_each(|v| titles(v, out));
        }
        Value::Array(list) => list.iter().for_each(|v| titles(v, out)),
        _ => {}
    }
}

fn content(doc: &LoroDoc) -> (Value, Vec<String>) {
    let value = serde_json::to_value(doc.get_deep_value()).unwrap();
    let mut found = Vec::new();
    titles(&value, &mut found);
    found.sort();
    (value, found)
}

#[tokio::test]
async fn edits_after_a_restore_still_merge() {
    let dir = cboard_testdir::tempdir().unwrap();
    let path = dir.path().join("cboard.db");
    let db = Db::open(&path).unwrap();
    migrate_all(&db).unwrap();
    let user = "01900000-0000-7000-8000-000000000001";
    let now = SystemClock.now();
    db.write(|c| users::create(c, now, user, None, Some("You")))
        .unwrap();
    let project = projects::create(&db, &SystemIdGen, now, user, "Shared", "private").unwrap();
    let project = project["id"].as_str().unwrap().to_owned();

    let store = SceneStore::new(Arc::new(db));
    write(&store, &project, "before the copy").await;
    let made = copies::copy(&path, Kind::Daily, &Env::system()).unwrap();
    write(&store, &project, "after the copy").await;
    // The other computer, which has everything, as the relay does.
    let there = store.read(&project, |d| d.fork()).await.unwrap();
    there.set_peer_id(7).unwrap();
    drop(store);

    let name = made.file_name().unwrap().to_str().unwrap();
    let env = Env {
        now: Timestamp::from_unix_ms(now.unix_ms() + 1000),
        ..Env::system()
    };
    restore(&path, name, &env, Duration::from_secs(5), Damaged::Refuse).unwrap();

    let store = SceneStore::new(Arc::new(Db::open(&path).unwrap()));
    write(&store, &project, "after the restore").await;
    exchange(&store, &project, &there).await;
    write(&store, &project, "later").await;
    exchange(&store, &project, &there).await;

    let here = content(&store.read(&project, |d| d.fork()).await.unwrap());
    let there = content(&there);
    assert_eq!(
        there.1,
        [
            "after the copy",
            "after the restore",
            "before the copy",
            "later"
        ]
    );
    assert_eq!(here, there);
}
