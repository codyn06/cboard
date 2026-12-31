//! Times of loading a large scene and of the edits after it (#459). Run by hand:
//! `cargo test --release -p cboard-sync --test scene_load_perf -- --ignored --nocapture`.
//! Only the proportions mean something.

use cboard_core::scene::SceneOp;
use cboard_storage::Db;
use cboard_sync::scene_store::{migrate_all, Origin, SceneStore};
use std::sync::Arc;
use std::time::{Duration, Instant};

const P: &str = "019a4000-0000-7000-8000-0000000000aa";
const RUNS: usize = 5;

fn ops(value: serde_json::Value) -> Vec<SceneOp> {
    serde_json::from_value(value).unwrap()
}

/// A notebook with 4,300 blocks of text, and an ink layer with 3,000 strokes.
async fn build(store: &SceneStore) -> usize {
    let top = store
        .write_ops(
            P,
            &ops(serde_json::json!([
                {"op": "create", "kind": "NotebookDoc", "client_id": "n"},
                {"op": "create", "kind": "InkLayer", "parent": "$n"}
            ])),
            Origin::Local,
        )
        .await
        .unwrap()
        .created;
    let (notebook, layer) = (top[0].node_id.clone(), top[1].node_id.clone());
    let blocks: Vec<_> = (0..4300)
        .map(|i| {
            serde_json::json!({"op": "create", "kind": "RichBlock", "parent": notebook,
                "text": format!("block {i} about [[wikilink:x-{}]] and more words", i % 50)})
        })
        .collect();
    let points: Vec<f64> = (0..60).map(|i| f64::from(i) * 1.5).collect();
    let strokes: Vec<_> = (0..3000)
        .map(|i| {
            serde_json::json!({"op": "create", "kind": "InkStroke", "parent": layer, "meta": {
                "v": 1, "x": i, "y": i, "w": 90, "h": 90, "points": points,
                "stroke_width": 2, "color": "#112233", "tool": "pen"
            }})
        })
        .collect();
    for batch in blocks.chunks(500).chain(strokes.chunks(500)) {
        let batch = ops(serde_json::Value::Array(batch.to_vec()));
        store.write_ops(P, &batch, Origin::Local).await.unwrap();
    }
    2 + blocks.len() + strokes.len()
}

fn median(mut times: Vec<Duration>) -> Duration {
    times.sort();
    times[times.len() / 2]
}

#[tokio::test]
#[ignore = "a measurement, not a check"]
async fn load_and_first_edit_of_a_large_scene() {
    let dir = cboard_testdir::tempdir().unwrap();
    let db = Db::open(dir.path().join("cboard.db")).unwrap();
    migrate_all(&db).unwrap();
    db.writer()
        .execute_batch(&format!(
            "INSERT INTO users(id, display_name) VALUES ('u1', 'U');
             INSERT INTO projects(id, title, visibility, owner_id) VALUES ('{P}', 'P', 'private', 'u1');"
        ))
        .unwrap();
    let store = SceneStore::new(Arc::new(db));
    let nodes = build(&store).await;
    let edit = ops(serde_json::json!([{"op": "create", "kind": "NotebookDoc"}]));
    let (mut load, mut first, mut later) = (Vec::new(), Vec::new(), Vec::new());
    for _ in 0..RUNS {
        drop(store.take_idle(Duration::ZERO, None));
        let started = Instant::now();
        store.read(P, |_| ()).await.unwrap();
        load.push(started.elapsed());
        for times in [&mut first, &mut later] {
            let started = Instant::now();
            store.write_ops(P, &edit, Origin::Local).await.unwrap();
            times.push(started.elapsed());
        }
    }
    println!("nodes: {nodes}, medians of {RUNS}");
    println!("load: {:?}", median(load));
    println!("first edit after a load: {:?}", median(first));
    println!("later edit: {:?}", median(later));
}

/// #460: what the slowest of many small edits costs.
#[tokio::test]
#[ignore = "a measurement, not a check"]
async fn many_small_edits_of_a_large_scene() {
    let dir = cboard_testdir::tempdir().unwrap();
    let db = Db::open(dir.path().join("cboard.db")).unwrap();
    migrate_all(&db).unwrap();
    db.writer()
        .execute_batch(&format!(
            "INSERT INTO users(id, display_name) VALUES ('u1', 'U');
             INSERT INTO projects(id, title, visibility, owner_id) VALUES ('{P}', 'P', 'private', 'u1');"
        ))
        .unwrap();
    let db = Arc::new(db);
    let store = SceneStore::new(db.clone());
    let nodes = build(&store).await;
    let stroke = store
        .read(P, |d| {
            let rows = cboard_sync::scene::project(d).0;
            rows.into_iter().find(|r| r.kind == "InkStroke").unwrap()
        })
        .await
        .unwrap()
        .node_id;
    let mut times = Vec::new();
    let mut thousandth = None;
    for i in 0..1100 {
        let last: i64 = db
            .writer()
            .query_row(
                "SELECT coalesce(max(seq), 0) FROM project_crdt_oplog",
                [],
                |r| r.get(0),
            )
            .unwrap();
        let edit = ops(serde_json::json!([
            {"op": "set_meta", "node": stroke, "key": "x", "value": i}
        ]));
        let started = Instant::now();
        store.write_ops(P, &edit, Origin::Local).await.unwrap();
        times.push(started.elapsed());
        if last == 999 {
            thousandth = Some((i, started.elapsed()));
        }
    }
    let slowest = (0..times.len()).max_by_key(|&i| times[i]).unwrap();
    let max = times[slowest];
    times.sort();
    println!("nodes: {nodes}, edits: {}", times.len());
    println!("median: {:?}", times[times.len() / 2]);
    println!("p99: {:?}", times[times.len() * 99 / 100]);
    println!("max: {max:?} at edit {slowest}");
    println!("max: (edit, time) that makes log row 1000: {thousandth:?}");
    // merge:begin
    let started = Instant::now();
    let merge = store.prepare_merge(P).unwrap();
    println!("merged later: built in {:?}", started.elapsed());
    let started = Instant::now();
    let done = merge.map(|m| store.commit_merge(m).unwrap());
    println!(
        "merged later: writer held {:?} ({done:?})",
        started.elapsed()
    );
    // merge:end
}
