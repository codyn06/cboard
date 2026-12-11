//! Unified Notes over the scene HTTP routes (#283): a notebook with a `doc` page and a `ruled`
//! page, typed blocks with marks and link tokens, read back with rich text and checked in the
//! `scene_links` projection. Also the existing graph query route the `[[` picker uses.

mod common;
use common::*;
use serde_json::{json, Value};

async fn owner_app() -> (TestApp, String) {
    let mut app = TestApp::new();
    app.login().await;
    let p = app.project("Notes").await;
    (app, p)
}

fn created(r: &Resp, client: &str) -> String {
    r.json()["created"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["client_id"] == client)
        .unwrap()["node_id"]
        .as_str()
        .unwrap()
        .to_owned()
}

fn node<'a>(v: &'a Value, id: &str) -> &'a Value {
    v["nodes"]
        .as_array()
        .unwrap()
        .iter()
        .find(|n| n["id"] == id)
        .unwrap_or_else(|| panic!("{id} missing"))
}

#[tokio::test]
async fn notebook_pages_blocks_marks_and_links_round_trip() {
    let (mut app, p) = owner_app().await;
    let ops = format!("/v1/projects/{p}/scene/ops");
    let target = "019a4000-0000-7000-8000-0000000000aa";
    // "😀 see " is 6 scalars (8 UTF-16 units); "see" is scalars 2..5.
    let para = format!("\u{1F600} see [[wikilink:{target}]] and [[cite:src-1]]");
    let r = app
        .post(
            &ops,
            json!([
                {"op": "create", "kind": "NotebookDoc", "client_id": "n", "meta": {"title": "Notebook"}},
                {"op": "create", "kind": "SpatialCanvas", "parent": "$n", "client_id": "doc",
                 "meta": {"template": "doc", "w": 816, "h": 1056}},
                {"op": "create", "kind": "SpatialCanvas", "parent": "$n", "client_id": "ruled",
                 "meta": {"template": "ruled", "w": 816, "h": 1056}},
                {"op": "create", "kind": "RichBlock", "parent": "$doc", "client_id": "h",
                 "meta": {"block": "heading"}, "text": "Title"},
                {"op": "create", "kind": "RichBlock", "parent": "$doc", "client_id": "l",
                 "meta": {"block": "list"}, "text": "item"},
                {"op": "create", "kind": "RichBlock", "parent": "$doc", "client_id": "p",
                 "meta": {"block": "paragraph"}, "text": para},
                {"op": "mark", "node": "$p", "start": 2, "end": 5, "key": "bold", "value": true},
                {"op": "mark", "node": "$h", "start": 0, "end": 5, "key": "italic", "value": true},
                {"op": "create", "kind": "RichBlock", "parent": "$ruled", "client_id": "box",
                 "meta": {"block": "paragraph", "x": 40, "y": 120, "w": 300}, "text": "free box"}
            ]),
        )
        .await;
    assert_eq!(r.status, 200, "{}", String::from_utf8_lossy(&r.body));
    let (nb, doc, ruled) = (created(&r, "n"), created(&r, "doc"), created(&r, "ruled"));
    let (h, l, pid, bx) = (
        created(&r, "h"),
        created(&r, "l"),
        created(&r, "p"),
        created(&r, "box"),
    );

    // An unknown template is refused on create and on set_meta.
    let bad = app
        .post(&ops, json!([{"op": "create", "kind": "SpatialCanvas", "parent": nb, "meta": {"template": "dotted"}}]))
        .await;
    assert_eq!(bad.status, 400);
    assert_eq!(
        bad.json()["error"]["code"],
        "INVALID_META",
        "{}",
        bad.json()
    );
    let bad = app
        .post(
            &ops,
            json!([{"op": "set_meta", "node": ruled, "key": "template", "value": "lined"}]),
        )
        .await;
    assert_eq!(bad.status, 400);

    let tree = app.get(&format!("/v1/projects/{p}/scene?root={nb}")).await;
    assert_eq!(tree.status, 200);
    let tree = tree.json();
    assert_eq!(node(&tree, &doc)["meta"]["template"], "doc");
    assert_eq!(node(&tree, &ruled)["meta"]["template"], "ruled");
    assert_eq!(node(&tree, &l)["meta"]["block"], "list");
    assert_eq!(node(&tree, &bx)["meta"]["x"], 40);
    assert_eq!(node(&tree, &bx)["parent"], ruled.as_str());
    // Pages are not root canvases, so the canvas shell never picks one.
    assert!(!tree["canvases"]
        .as_array()
        .unwrap()
        .iter()
        .any(|c| c == &json!(doc)));
    assert_eq!(
        node(&tree, &h)["richtext"],
        json!([{"insert": "Title", "attributes": {"italic": true}}])
    );
    let rich = &node(&tree, &pid)["richtext"];
    assert_eq!(
        rich[0],
        json!({"insert": "\u{1F600} "}),
        "emoji is one scalar"
    );
    assert_eq!(
        rich[1],
        json!({"insert": "see", "attributes": {"bold": true}})
    );
    assert!(
        node(&tree, &doc).get("richtext").is_none(),
        "pages have no text"
    );

    // Block order on the doc page is the child order.
    let order: Vec<&str> = tree["nodes"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|n| n["parent"] == doc.as_str())
        .map(|n| n["id"].as_str().unwrap())
        .collect();
    assert_eq!(order, [h.as_str(), l.as_str(), pid.as_str()]);

    let links: Vec<(String, String, String)> = {
        let conn = app.db.writer();
        let mut st = conn
            .prepare("SELECT source_node_id, link_kind, target FROM scene_links WHERE project_id = ?1 ORDER BY link_kind")
            .unwrap();
        st.query_map([&p], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap()
    };
    assert_eq!(
        links,
        [
            (pid.clone(), "cite".to_owned(), "src-1".to_owned()),
            (pid.clone(), "wikilink".to_owned(), target.to_owned()),
        ]
    );
}

#[tokio::test]
async fn legacy_canvases_are_not_offered_to_next() {
    let (mut app, p) = owner_app().await;
    let st = app.state.clone().unwrap();
    let added = st.scene.catch_up_legacy(&p).await.unwrap();
    assert!(added > 0, "the new project's boards were imported");
    let r = app
        .post(
            &format!("/v1/projects/{p}/scene/ops"),
            json!([{"op": "create", "kind": "SpatialCanvas", "client_id": "c", "meta": {"title": "Mine"}}]),
        )
        .await;
    let mine = created(&r, "c");
    let all = app.get(&format!("/v1/projects/{p}/scene")).await.json();
    let legacy_roots = all["nodes"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|n| n["kind"] == "SpatialCanvas" && n["meta"]["legacy_id"].is_string())
        .count();
    assert!(legacy_roots > 0);
    assert_eq!(all["canvases"], json!([mine]));
}

#[tokio::test]
async fn picker_reads_the_existing_graph_query_route_with_the_session_cookie() {
    let (mut app, p) = owner_app().await;
    let r = app
        .get(&format!("/v1/graph/projects/{p}/query?text=note&limit=300"))
        .await;
    assert_eq!(r.status, 200, "{}", String::from_utf8_lossy(&r.body));
    assert!(r.json()["nodes"].is_array());
    let r = app
        .get(&format!("/v1/graph/projects/{p}/query?text=note&limit=301"))
        .await;
    assert_eq!(r.status, 400);
}

/// Hand-built stroke meta (Decision 1) with `n` points; decimation is unit-tested in
/// `cboard-canvas`, so the server only has to keep what it is given.
fn stroke_meta(n: usize) -> Value {
    let points: Vec<Value> = (0..n)
        .flat_map(|i| {
            [
                json!(i as f64 * 0.25),
                json!((i % 7) as f64 + 0.5),
                json!(0.5),
            ]
        })
        .collect();
    json!({"v": 1, "x": 10.5, "y": 20.25, "w": n as f64 * 0.25 + 2.0, "h": 8.5,
           "points": points, "stroke_width": 2.0, "color": "#1e293b", "tool": "pen"})
}

/// A notebook page with one layer and one stroke of `n` points, read back.
async fn stroke_round_trip(n: usize) {
    let (mut app, p) = owner_app().await;
    let ops = format!("/v1/projects/{p}/scene/ops");
    let r = app
        .post(
            &ops,
            json!([
                {"op": "create", "kind": "NotebookDoc", "client_id": "n", "meta": {"title": "Ink"}},
                {"op": "create", "kind": "SpatialCanvas", "parent": "$n", "client_id": "pg",
                 "meta": {"template": "ruled", "w": 816, "h": 1056}}
            ]),
        )
        .await;
    assert_eq!(r.status, 200, "{}", String::from_utf8_lossy(&r.body));
    let (nb, page) = (created(&r, "n"), created(&r, "pg"));
    let meta = stroke_meta(n);
    // The pen-up batch of an empty page: the layer and the stroke, `$layer` referencing it.
    let r = app
        .post(
            &ops,
            json!([
                {"op": "create", "kind": "InkLayer", "parent": page, "client_id": "layer"},
                {"op": "create", "kind": "InkStroke", "parent": "$layer", "client_id": "s", "meta": meta}
            ]),
        )
        .await;
    assert_eq!(r.status, 200, "{}", String::from_utf8_lossy(&r.body));
    let (layer, stroke) = (created(&r, "layer"), created(&r, "s"));
    let tree = app
        .get(&format!("/v1/projects/{p}/scene?root={nb}"))
        .await
        .json();
    assert_eq!(tree["truncated"], false);
    assert_eq!(node(&tree, &layer)["parent"], page.as_str());
    let got = node(&tree, &stroke);
    assert_eq!(got["parent"], layer.as_str());
    assert_eq!(got["meta"]["points"].as_array().unwrap().len(), 3 * n);
    for k in ["points", "x", "y", "w", "h", "stroke_width", "color", "v"] {
        assert_eq!(got["meta"][k], meta[k], "{k} is stored as sent");
    }
}

#[tokio::test]
async fn ink_stroke_points_round_trip() {
    stroke_round_trip(300).await;
}

#[tokio::test]
async fn ink_stroke_at_point_cap_round_trips() {
    // MAX_STROKE_POINTS (cboard-canvas::ink).
    stroke_round_trip(4096).await;
}
