//! `GET /v1/projects/:id/search` (#431): text of notebooks, documents, canvases and the graph.

mod common;
#[path = "../../cboard-storage/src/graph/test_seed.rs"]
mod test_seed;

use common::*;
use serde_json::{json, Value};
use test_seed::SeedRow;

async fn owner_app() -> (TestApp, String) {
    let mut app = TestApp::new();
    app.login().await;
    let p = app.project("Search").await;
    (app, p)
}

async fn write(app: &mut TestApp, p: &str, ops: Value) -> Value {
    let r = app.post(&format!("/v1/projects/{p}/scene/ops"), ops).await;
    assert_eq!(r.status, 200, "{}", String::from_utf8_lossy(&r.body));
    r.json()
}

fn made(reply: &Value, client: &str) -> String {
    reply["created"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["client_id"] == client)
        .unwrap()["node_id"]
        .as_str()
        .unwrap()
        .to_owned()
}

async fn search(app: &mut TestApp, p: &str, q: &str) -> Vec<Value> {
    let q: String = q.bytes().map(|b| format!("%{b:02X}")).collect();
    let r = app.get(&format!("/v1/projects/{p}/search?q={q}")).await;
    assert_eq!(r.status, 200, "{}", String::from_utf8_lossy(&r.body));
    r.json()["hits"].as_array().unwrap().clone()
}

fn of<'a>(hits: &'a [Value], group: &str) -> Vec<&'a Value> {
    hits.iter().filter(|h| h["group"] == group).collect()
}

fn marked(hit: &Value) -> &str {
    hit["snippet"]["mark"].as_str().unwrap()
}

fn seed(app: &TestApp, p: &str, nodes: &[(&str, &str, &str)]) -> Vec<String> {
    let rows: Vec<SeedRow> = nodes
        .iter()
        .enumerate()
        .map(|(i, (ty, title, body))| SeedRow {
            id: test_seed::seed_id(7, i),
            ty: (*ty).into(),
            title: (*title).into(),
            aliases: vec![],
            lifecycle: "active".into(),
            body: (*body).into(),
            properties: None,
            namespace: None,
        })
        .collect();
    let ids = rows.iter().map(|r| r.id.clone()).collect();
    let user = app.user.clone();
    app.db
        .write(|c| {
            test_seed::seed_rows(c, p, &user, &rows)?;
            Ok::<_, cboard_storage::DbError>(())
        })
        .unwrap();
    ids
}

#[tokio::test]
async fn a_hit_says_where_it_is() {
    let (mut app, p) = owner_app().await;
    let r = write(
        &mut app,
        &p,
        json!([
            {"op": "create", "kind": "NotebookDoc", "client_id": "nb", "meta": {"title": "Field notes", "format": "notebook"}},
            {"op": "create", "kind": "SpatialCanvas", "client_id": "p1", "parent": "$nb"},
            {"op": "create", "kind": "SpatialCanvas", "client_id": "p2", "parent": "$nb"},
            {"op": "create", "kind": "RichBlock", "client_id": "b", "parent": "$p2", "text": "The heron stood\nin the river", "meta": {"block": "paragraph"}},
            {"op": "create", "kind": "NotebookDoc", "client_id": "doc", "meta": {"title": "Heron report", "format": "document"}},
            {"op": "create", "kind": "SpatialCanvas", "client_id": "dp", "parent": "$doc", "meta": {"template": "doc"}},
            {"op": "create", "kind": "SpatialCanvas", "client_id": "c", "meta": {"title": "Screens", "surface": "design"}},
            {"op": "create", "kind": "Frame", "client_id": "f", "parent": "$c", "meta": {"name": "Heron card", "x": 0, "y": 0, "w": 10, "h": 10}},
            {"op": "create", "kind": "TextNode", "client_id": "t", "parent": "$f", "text": "A grey HERON", "meta": {"x": 0, "y": 0}}
        ]),
    )
    .await;
    let hits = search(&mut app, &p, "heron").await;

    let notes = of(&hits, "notebooks");
    assert_eq!(notes.len(), 1, "{hits:#?}");
    assert_eq!(notes[0]["container"], made(&r, "nb"));
    assert_eq!(notes[0]["title"], "Field notes");
    assert_eq!(notes[0]["page"], made(&r, "p2"));
    assert_eq!(notes[0]["pageNumber"], 2);
    assert_eq!(notes[0]["block"], made(&r, "b"));
    assert_eq!(marked(notes[0]), "heron");
    assert_eq!(notes[0]["snippet"]["before"], "The ");
    assert_eq!(notes[0]["snippet"]["after"], " stood in the river");

    let docs = of(&hits, "documents");
    assert_eq!(docs.len(), 1, "{hits:#?}");
    assert_eq!(docs[0]["container"], made(&r, "doc"));
    assert_eq!(docs[0]["page"], Value::Null);
    assert_eq!(marked(docs[0]), "Heron");

    let canvas = of(&hits, "canvas");
    let layers: Vec<&str> = canvas.iter().filter_map(|h| h["layer"].as_str()).collect();
    assert_eq!(layers, [made(&r, "f"), made(&r, "t")], "{hits:#?}");
    assert!(canvas.iter().all(|h| h["page"] == made(&r, "c").as_str()));
    assert_eq!(canvas[0]["title"], "Screens");
    assert_eq!(marked(canvas[1]), "HERON");

    // The page's own title; two characters.
    let hits = search(&mut app, &p, "sc").await;
    assert_eq!(of(&hits, "canvas")[0]["layer"], Value::Null, "{hits:#?}");
}

#[tokio::test]
async fn places_the_app_cannot_open_are_left_out() {
    let (mut app, p) = owner_app().await;
    let r = write(
        &mut app,
        &p,
        json!([
            {"op": "create", "kind": "NotebookDoc", "client_id": "gone", "meta": {"title": "otter gone", "format": "notebook"}},
            {"op": "create", "kind": "SpatialCanvas", "client_id": "gp", "parent": "$gone"},
            {"op": "create", "kind": "RichBlock", "parent": "$gp", "text": "otter in a deleted notebook", "meta": {"block": "paragraph"}},
            {"op": "create", "kind": "NotebookDoc", "client_id": "old", "meta": {"title": "otter legacy"}},
            {"op": "create", "kind": "NotebookDoc", "client_id": "nb", "meta": {"title": "N", "format": "notebook"}},
            {"op": "create", "kind": "RichBlock", "parent": "$nb", "text": "otter on no page", "meta": {"block": "paragraph"}},
            {"op": "create", "kind": "SpatialCanvas", "client_id": "c", "meta": {"title": "Design", "surface": "design"}},
            {"op": "create", "kind": "SpatialCanvas", "client_id": "plain", "meta": {"title": "otter board"}},
            {"op": "create", "kind": "JournalDay", "client_id": "day", "meta": {"date": "2026-01-01"}},
            {"op": "create", "kind": "JournalEntry", "parent": "$day", "text": "otter diary"}
        ]),
    )
    .await;
    write(
        &mut app,
        &p,
        json!([{"op": "delete", "node": made(&r, "gone")}]),
    )
    .await;
    // Only the import of old boards sets this key.
    let legacy =
        "UPDATE scene_nodes SET meta = json_set(meta, '$.legacy_id', 'board:1') WHERE node_id = ?1";
    app.db
        .write(|c| Ok::<_, cboard_storage::DbError>(c.execute(legacy, [made(&r, "old")])?))
        .unwrap();
    assert_eq!(search(&mut app, &p, "otter").await, Vec::<Value>::new());
}

#[tokio::test]
async fn graph_nodes_are_found_without_the_code() {
    let (mut app, p) = owner_app().await;
    let ids = seed(
        &app,
        &p,
        &[
            ("decision", "Use a ferret", "Because the ferret is small."),
            ("symbol", "crates/x.rs#ferret", ""),
            ("decision", "Unrelated", "Nothing here."),
        ],
    );
    let hits = search(&mut app, &p, "ferret").await;
    let graph = of(&hits, "graph");
    assert_eq!(graph.len(), 1, "{hits:#?}");
    assert_eq!(graph[0]["id"], ids[0].as_str());
    assert_eq!(graph[0]["title"], "Use a ferret");
    assert_eq!(graph[0]["type"], "decision");
    assert_eq!(marked(graph[0]), "ferret");
    // Part of a word: two characters match its start, three or more match anywhere.
    for q in ["fe", "erre"] {
        let hits = search(&mut app, &p, q).await;
        assert_eq!(of(&hits, "graph").len(), 1, "{q}: {hits:#?}");
    }
}

#[tokio::test]
async fn input_is_literal_text() {
    let (mut app, p) = owner_app().await;
    let long = format!("{}漢字テスト{}", "é".repeat(300), "ü".repeat(300));
    write(
        &mut app,
        &p,
        json!([
            {"op": "create", "kind": "NotebookDoc", "client_id": "nb", "meta": {"title": "N", "format": "notebook"}},
            {"op": "create", "kind": "SpatialCanvas", "client_id": "pg", "parent": "$nb"},
            {"op": "create", "kind": "RichBlock", "parent": "$pg", "text": "50% of a_b said \"no*\" -x (y)", "meta": {"block": "paragraph"}},
            {"op": "create", "kind": "RichBlock", "parent": "$pg", "text": long, "meta": {"block": "paragraph"}}
        ]),
    )
    .await;
    seed(&app, &p, &[("decision", "Plain", "nothing to see")]);
    for q in [
        "%", "_", "*", "\"", "-x", "50%", "a_b", "\"no*\"", "(y)", "OR", "NEAR(", "a AND", "\0",
        "😀",
    ] {
        let hits = search(&mut app, &p, q).await;
        // A leading "-" is text, not "everything without it".
        assert!(of(&hits, "graph").is_empty(), "{q}: {hits:#?}");
    }
    assert_eq!(
        marked(of(&search(&mut app, &p, "-x").await, "notebooks")[0]),
        "-x"
    );
    assert_eq!(
        marked(of(&search(&mut app, &p, "\"no*\"").await, "notebooks")[0]),
        "\"no*\""
    );
    let hits = search(&mut app, &p, "漢字テスト").await;
    let s = &of(&hits, "notebooks")[0]["snippet"];
    assert_eq!(s["mark"], "漢字テスト");
    let len: usize = ["before", "mark", "after"]
        .iter()
        .map(|k| s[*k].as_str().unwrap().chars().count())
        .sum();
    assert!((100..=124).contains(&len), "{len}");
    assert!(search(&mut app, &p, &"x".repeat(5000)).await.is_empty());
}

#[tokio::test]
async fn each_group_is_capped_and_the_project_is_checked() {
    let (mut app, p) = owner_app().await;
    let mut ops = vec![
        json!({"op": "create", "kind": "NotebookDoc", "client_id": "nb", "meta": {"title": "N", "format": "notebook"}}),
        json!({"op": "create", "kind": "SpatialCanvas", "client_id": "pg", "parent": "$nb"}),
    ];
    ops.extend((0..60).map(|i| {
        json!({"op": "create", "kind": "RichBlock", "parent": "$pg", "text": format!("badger {i}"), "meta": {"block": "paragraph"}})
    }));
    write(&mut app, &p, Value::Array(ops)).await;
    assert_eq!(search(&mut app, &p, "badger").await.len(), 8);
    let url = format!("/v1/projects/{p}/search?q=badger&limit=100000");
    let r = app.get(&url).await.json();
    assert_eq!(r["hits"].as_array().unwrap().len(), 50);
    assert_eq!(r["truncated"], true);

    let other = app.other_user("Other");
    // Members only, also in a project whose graph is public.
    for visibility in ["private", "public"] {
        let (theirs, _, _) = app.project_of(&other, "Theirs", visibility);
        seed(&app, &theirs, &[("decision", "A badger", "")]);
        let scene = app.get(&format!("/v1/projects/{theirs}/scene")).await;
        let found = app
            .get(&format!("/v1/projects/{theirs}/search?q=badger"))
            .await;
        assert_eq!(found.status, scene.status, "{visibility}");
        assert_ne!(found.status, 200, "{visibility}");
    }
}

#[tokio::test]
async fn named_layers_are_found_and_link_markup_is_not_text() {
    let (mut app, p) = owner_app().await;
    let id = "019a4000-0000-7000-8000-00000000beef";
    let r = write(
        &mut app,
        &p,
        json!([
            {"op": "create", "kind": "SpatialCanvas", "client_id": "c", "meta": {"title": "Screens", "surface": "design"}},
            {"op": "create", "kind": "VectorPath", "client_id": "v", "parent": "$c", "meta": {"name": "Header logo", "x": 0, "y": 0, "w": 10, "h": 10}},
            {"op": "create", "kind": "NotebookDoc", "client_id": "nb", "meta": {"title": "N", "format": "document"}},
            {"op": "create", "kind": "SpatialCanvas", "client_id": "pg", "parent": "$nb", "meta": {"template": "doc"}},
            {"op": "create", "kind": "RichBlock", "parent": "$pg", "text": format!("See the plan [[cite:{id}]] for more"), "meta": {"block": "paragraph"}}
        ]),
    )
    .await;
    let hits = search(&mut app, &p, "header logo").await;
    assert_eq!(hits.len(), 1, "{hits:#?}");
    assert_eq!(hits[0]["layer"], made(&r, "v"));
    let hits = search(&mut app, &p, "plan").await;
    assert_eq!(hits[0]["snippet"]["after"], " for more", "{hits:#?}");
    for q in ["cite", "beef", "ci"] {
        assert!(search(&mut app, &p, q).await.is_empty(), "{q}");
    }
}

/// A common word fills the ranked candidates; the node named after it must still come first.
#[tokio::test]
async fn a_title_match_is_first_among_many() {
    let (mut app, p) = owner_app().await;
    let other = app.project("Other").await;
    let busy = vec![("claim", "Note", "otter otter otter otter"); 2100];
    seed(&app, &other, &busy);
    // Long and first written, so neither index ranks or lists it near the top.
    let long = "otter ".to_owned() + &"filler words here ".repeat(60);
    let title = "Otter plan with a rather long title around it";
    let mut own = vec![("decision", title, long.as_str())];
    own.extend(busy);
    let ids = seed(&app, &p, &own);
    let hits = search(&mut app, &p, "otter").await;
    assert_eq!(of(&hits, "graph")[0]["id"], ids[0].as_str());
}
