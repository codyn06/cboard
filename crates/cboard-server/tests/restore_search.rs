//! Search after a copy of the database is restored (#422): the full-text rows come with it.

mod common;
#[path = "../../cboard-storage/src/graph/test_seed.rs"]
mod test_seed;

use cboard_storage::{
    copies::{self, Env, Kind},
    restore::{restore, Damaged},
    Db,
};
use common::*;
use serde_json::{json, Value};
use std::time::Duration;
use test_seed::SeedRow;

async fn groups(app: &mut TestApp, p: &str, q: &str) -> Vec<String> {
    let r = app.get(&format!("/v1/projects/{p}/search?q={q}")).await;
    assert_eq!(r.status, 200, "{}", String::from_utf8_lossy(&r.body));
    let mut groups: Vec<String> = r.json()["hits"]
        .as_array()
        .unwrap()
        .iter()
        .map(|h| h["group"].as_str().unwrap().to_owned())
        .collect();
    groups.sort();
    groups
}

#[tokio::test]
async fn graph_and_scene_search_find_the_restored_text() {
    let mut app = TestApp::with_config(|c| c.start_background = false);
    app.login().await;
    let p = app.project("Search").await;
    let ops: Value = json!([
        {"op": "create", "kind": "NotebookDoc", "client_id": "nb", "meta": {"title": "Field notes", "format": "notebook"}},
        {"op": "create", "kind": "SpatialCanvas", "client_id": "c", "parent": "$nb"},
        {"op": "create", "kind": "RichBlock", "parent": "$c", "text": "The heron stood", "meta": {"block": "paragraph"}},
    ]);
    let r = app.post(&format!("/v1/projects/{p}/scene/ops"), ops).await;
    assert_eq!(r.status, 200, "{}", String::from_utf8_lossy(&r.body));
    let row = SeedRow {
        id: test_seed::seed_id(7, 0),
        ty: "decision".into(),
        title: "Heron behaviour".into(),
        aliases: vec![],
        lifecycle: "active".into(),
        body: String::new(),
        properties: None,
        namespace: None,
    };
    let user = app.user.clone();
    app.db
        .write(|c| {
            test_seed::seed_rows(c, &p, &user, &[row])?;
            Ok::<_, cboard_storage::DbError>(())
        })
        .unwrap();
    let found = groups(&mut app, &p, "heron").await;
    assert_eq!(found.len(), 2, "{found:?}");

    let path = app.dir.path().join("t.db");
    let made = copies::copy(&path, Kind::Daily, &Env::system()).unwrap();
    // Text written after the copy, which the restore takes away again.
    let r = app
        .post(
            &format!("/v1/projects/{p}/scene/ops"),
            json!([{"op": "create", "kind": "NotebookDoc", "meta": {"title": "Heron later", "format": "notebook"}}]),
        )
        .await;
    assert_eq!(r.status, 200, "{}", String::from_utf8_lossy(&r.body));
    assert_eq!(groups(&mut app, &p, "heron").await.len(), 3);

    let TestApp {
        router,
        state,
        db,
        dir,
        ..
    } = app;
    drop((router, state, db));
    let name = made.file_name().unwrap().to_str().unwrap();
    restore(
        &path,
        name,
        &Env::system(),
        Duration::from_secs(10),
        Damaged::Refuse,
    )
    .unwrap();

    let mut again = TestApp::over(dir, Db::open(&path).unwrap());
    again.login().await;
    assert_eq!(groups(&mut again, &p, "heron").await, found);
}
