//! Scene HTTP for the desktop app: viewport reads (bbox, root, cap flag) and op writes through
//! SceneStore, with the session, CSRF, origin and role rules of the board routes.

mod common;
use axum::{body::Body, http::Request};
use cboard_core::scene::{MAX_OPS_PER_CALL, MAX_READ_ROWS};
use cboard_notes::{
    model::SceneResponse,
    notes::{notebooks, Notebook},
};
use common::*;
use serde_json::{json, Value};

async fn owner_app() -> (TestApp, String) {
    // No start-up catch-up: run late, it adds the two default boards to the counted scene.
    let mut app = TestApp::with_config(|c| c.start_background = false);
    app.login().await;
    let p = app.project("Scene").await;
    (app, p)
}

fn canvas_and_frame(x: i64, y: i64) -> Value {
    json!([
        {"op": "create", "kind": "SpatialCanvas", "client_id": "c", "meta": {"title": "Canvas"}},
        {"op": "create", "kind": "Frame", "parent": "$c", "client_id": "f",
         "meta": {"x": x, "y": y, "w": 100, "h": 50}}
    ])
}

fn ids(v: &Value) -> Vec<String> {
    v["nodes"]
        .as_array()
        .unwrap()
        .iter()
        .map(|n| n["id"].as_str().unwrap().to_owned())
        .collect()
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

#[tokio::test]
async fn scene_ops_then_reads_with_and_without_bbox() {
    let (mut app, p) = owner_app().await;
    let r = app
        .post(
            &format!("/v1/projects/{p}/scene/ops"),
            canvas_and_frame(10, 20),
        )
        .await;
    assert_eq!(r.status, 200, "{}", String::from_utf8_lossy(&r.body));
    assert_eq!(r.json()["applied"], 2);
    let (canvas, frame) = (created(&r, "c"), created(&r, "f"));

    let all = app.get(&format!("/v1/projects/{p}/scene")).await;
    assert_eq!(all.status, 200);
    let all = all.json();
    assert_eq!(ids(&all), [canvas.clone(), frame.clone()]);
    assert_eq!(all["truncated"], false);
    assert_eq!(all["canvases"], json!([canvas]));
    let f = &all["nodes"][1];
    assert_eq!(
        (f["kind"].as_str(), f["parent"].as_str()),
        (Some("Frame"), Some(canvas.as_str()))
    );
    assert_eq!(f["meta"]["w"], 100);

    let q = |bbox: &str| format!("/v1/projects/{p}/scene?bbox={bbox}");
    // Geometry-less nodes (the canvas) are outside every viewport; edges touch inclusively.
    assert_eq!(
        ids(&app.get(&q("0,0,50,50")).await.json()),
        [frame.as_str()]
    );
    assert_eq!(
        ids(&app.get(&q("110,70,200,200")).await.json()),
        [frame.as_str()]
    );
    assert!(ids(&app.get(&q("110.5,0,200,200")).await.json()).is_empty());
    assert!(ids(&app.get(&q("-100,-100,9,19")).await.json()).is_empty());

    let rooted = app
        .get(&format!(
            "/v1/projects/{p}/scene?root={canvas}&bbox=-1e6,-1e6,1e6,1e6"
        ))
        .await
        .json();
    assert_eq!(ids(&rooted), [frame.as_str()]);

    // Moving is a set_meta x/y batch; the viewport query follows.
    let mv = json!([
        {"op": "set_meta", "node": frame, "key": "x", "value": 1000},
        {"op": "set_meta", "node": frame, "key": "y", "value": 1000}
    ]);
    let r = app.post(&format!("/v1/projects/{p}/scene/ops"), mv).await;
    assert_eq!(r.status, 200);
    assert!(ids(&app.get(&q("0,0,50,50")).await.json()).is_empty());
    assert_eq!(
        ids(&app.get(&q("1000,1000,1001,1001")).await.json()),
        [frame]
    );
}

#[tokio::test]
async fn scene_get_rejects_bad_queries() {
    let (mut app, p) = owner_app().await;
    for q in ["bbox=1,2,3", "bbox=5,0,1,1", "root=nope", "limit=10"] {
        let r = app.get(&format!("/v1/projects/{p}/scene?{q}")).await;
        assert_eq!(r.status, 400, "{q}");
    }
    let r = app.get("/v1/projects/not-a-uuid/scene").await;
    assert_eq!(r.status, 400);
}

/// One canvas and 499 frames: a full batch of [`MAX_OPS_PER_CALL`] rows.
async fn post_canvas_batch(app: &mut TestApp, p: &str) {
    let mut ops = vec![json!({"op": "create", "kind": "SpatialCanvas", "client_id": "c"})];
    ops.extend((0..MAX_OPS_PER_CALL - 1).map(|i| {
        json!({"op": "create", "kind": "Frame", "parent": "$c",
        "meta": {"x": i, "y": 0, "w": 1, "h": 1}})
    }));
    let r = app
        .post(&format!("/v1/projects/{p}/scene/ops"), Value::Array(ops))
        .await;
    assert_eq!(r.status, 200, "{}", String::from_utf8_lossy(&r.body));
}

/// #314: a design past the old 2,000-row cap reads whole; only [`MAX_READ_ROWS`] truncates.
#[tokio::test]
async fn scene_get_reads_past_2000_rows_and_caps_at_max_read_rows() {
    let (mut app, p) = owner_app().await;
    for _ in 0..5 {
        post_canvas_batch(&mut app, &p).await;
    }
    let r = app.get(&format!("/v1/projects/{p}/scene")).await.json();
    assert_eq!(r["nodes"].as_array().unwrap().len(), 2500);
    assert_eq!(r["truncated"], false);
    // A rooted read (a design canvas frame) is under the same cap.
    let canvas = r["canvases"][0].as_str().unwrap().to_owned();
    let rooted = app
        .get(&format!("/v1/projects/{p}/scene?root={canvas}"))
        .await
        .json();
    assert_eq!(
        rooted["nodes"].as_array().unwrap().len(),
        MAX_OPS_PER_CALL - 1
    );
    assert_eq!(rooted["truncated"], false);

    // The read only sees the projection: top it up to one row past the cap directly, since
    // ~18,000 more rows through write_ops take over a minute in a debug build.
    app.db
        .write(|c| {
            let mut ins = c.prepare(
                "INSERT INTO scene_nodes(project_id, node_id, parent_id, kind, position, depth, meta, valid)
                 VALUES (?1, ?2, ?3, 'Frame', ?4, 1, '{\"x\":0,\"y\":0,\"w\":1,\"h\":1}', 1)",
            )?;
            for i in 2500..=MAX_READ_ROWS {
                ins.execute((&p, format!("{i}@1"), &canvas, i as i64))?;
            }
            Ok::<_, rusqlite::Error>(())
        })
        .unwrap();
    let r = app.get(&format!("/v1/projects/{p}/scene")).await.json();
    assert_eq!(r["nodes"].as_array().unwrap().len(), MAX_READ_ROWS);
    assert_eq!(r["truncated"], true);
    // #332: the rooted read truncates the same way (the canvas holds 20,000 rows so far).
    app.db
        .write(|c| {
            let mut ins = c.prepare(
                "INSERT INTO scene_nodes(project_id, node_id, parent_id, kind, position, depth, meta, valid)
                 VALUES (?1, ?2, ?3, 'Frame', ?4, 1, '{}', 1)",
            )?;
            for i in 0..=2000 {
                ins.execute((&p, format!("x{i}@1"), &canvas, 30_000 + i as i64))?;
            }
            Ok::<_, rusqlite::Error>(())
        })
        .unwrap();
    let rooted = app
        .get(&format!("/v1/projects/{p}/scene?root={canvas}"))
        .await
        .json();
    assert_eq!(rooted["nodes"].as_array().unwrap().len(), MAX_READ_ROWS);
    assert_eq!(rooted["truncated"], true);
}

/// #332: a rooted read returns exactly the valid descendants (not the root, siblings or their
/// subtrees) in depth then sibling order, and a parent cycle still terminates.
#[tokio::test]
async fn scene_get_rooted_returns_the_valid_subtree_in_order() {
    let (mut app, p) = owner_app().await;
    let r = app
        .post(
            &format!("/v1/projects/{p}/scene/ops"),
            json!([
                {"op": "create", "kind": "SpatialCanvas", "client_id": "c"},
                {"op": "create", "kind": "Frame", "parent": "$c", "client_id": "a"},
                {"op": "create", "kind": "Frame", "parent": "$c", "client_id": "b"},
                {"op": "create", "kind": "Group", "parent": "$a", "client_id": "a1"},
                {"op": "create", "kind": "Frame", "parent": "$a1", "client_id": "a11"},
                {"op": "create", "kind": "Frame", "parent": "$b", "client_id": "b1"},
                {"op": "create", "kind": "SpatialCanvas", "client_id": "other"},
                {"op": "create", "kind": "Frame", "parent": "$other", "client_id": "o1"}
            ]),
        )
        .await;
    assert_eq!(r.status, 200, "{}", String::from_utf8_lossy(&r.body));
    let id = |c: &str| created(&r, c);
    let url = |root: &str| format!("/v1/projects/{p}/scene?root={root}");

    let sub = app.get(&url(&id("c"))).await.json();
    assert_eq!(
        ids(&sub),
        [id("a"), id("b"), id("a1"), id("b1"), id("a11")],
        "depth, then parent and position"
    );
    assert_eq!(sub["truncated"], false);
    let leaf = app.get(&url(&id("a11"))).await.json();
    assert!(ids(&leaf).is_empty());
    let b = app.get(&url(&id("b"))).await.json();
    assert_eq!(ids(&b), [id("b1")]);

    // An invalid row is skipped, but its valid children are still reached through it.
    app.db
        .writer()
        .execute(
            "UPDATE scene_nodes SET valid = 0 WHERE project_id = ?1 AND node_id = ?2",
            (&p, id("a")),
        )
        .unwrap();
    let sub = app.get(&url(&id("c"))).await.json();
    assert_eq!(ids(&sub), [id("b"), id("a1"), id("b1"), id("a11")]);

    // A corrupt parent cycle (a <-> a1) cannot loop the CTE; the cycle puts the root in its own subtree.
    app.db
        .writer()
        .execute(
            "UPDATE scene_nodes SET parent_id = ?3 WHERE project_id = ?1 AND node_id = ?2",
            (&p, id("a"), id("a1")),
        )
        .unwrap();
    let cyc = app.get(&url(&id("a1"))).await.json();
    assert_eq!(ids(&cyc), [id("a1"), id("a11")]);
}

#[tokio::test]
async fn scene_ops_validation() {
    let (mut app, p) = owner_app().await;
    let path = format!("/v1/projects/{p}/scene/ops");
    let too_many = Value::Array(vec![json!({"op": "delete", "node": "1@2"}); 501]);
    let r = app.post(&path, too_many).await;
    assert_eq!((r.status, r.error().0.as_str()), (400, "TOO_MANY_OPS"));
    let r = app.post(&path, json!([{"op": "explode"}])).await;
    assert_eq!((r.status, r.error().0.as_str()), (400, "INVALID_OPS"));
    let r = app.post(&path, json!({"ops": []})).await;
    assert_eq!(r.status, 400);
    let r = app
        .post(&path, json!([{"op": "create", "kind": "Frame"}]))
        .await;
    assert_eq!((r.status, r.error().0.as_str()), (400, "INVALID_PARENT"));
}

#[tokio::test]
async fn scene_ops_auth_matrix() {
    let (mut app, mine) = owner_app().await;
    let other = app.other_user("Other");
    let (theirs, _, _) = app.project_of(&other, "Theirs", "private");
    let ok_ops = canvas_and_frame(0, 0);

    // Member (editor) writes.
    app.set_role(&theirs, &app.user.clone(), Some("editor"));
    let r = app
        .post(&format!("/v1/projects/{theirs}/scene/ops"), ok_ops.clone())
        .await;
    assert_eq!(r.status, 200, "{}", String::from_utf8_lossy(&r.body));

    // Viewer reads but cannot write.
    app.set_role(&theirs, &app.user.clone(), Some("viewer"));
    let r = app
        .post(&format!("/v1/projects/{theirs}/scene/ops"), ok_ops.clone())
        .await;
    assert_eq!((r.status, r.error().0.as_str()), (403, "FORBIDDEN"));
    let r = app.get(&format!("/v1/projects/{theirs}/scene")).await;
    assert_eq!(r.status, 200);
    assert_eq!(ids(&r.json()).len(), 2);

    // Outsider: neither.
    app.set_role(&theirs, &app.user.clone(), None);
    let r = app
        .post(&format!("/v1/projects/{theirs}/scene/ops"), ok_ops.clone())
        .await;
    assert_eq!(r.status, 404);
    let r = app.get(&format!("/v1/projects/{theirs}/scene")).await;
    assert_eq!(r.status, 404);

    // Bad origin and missing CSRF are refused before anything else.
    let path = format!("/v1/projects/{mine}/scene/ops");
    let mut req = app.request("POST", &path, Some(&ok_ops));
    req.headers_mut()
        .insert("origin", "http://evil.example".parse().unwrap());
    let r = app.send(req).await;
    assert_eq!(
        (r.status, r.error().0.as_str()),
        (403, "CROSS_SITE_REJECTED")
    );
    let csrf = app.csrf.take();
    let r = app.post(&path, ok_ops.clone()).await;
    assert_eq!((r.status, r.error().0.as_str()), (403, "CSRF_REJECTED"));
    app.csrf = csrf;

    // Anonymous: no session cookie.
    let anon = Request::builder()
        .method("POST")
        .uri(&path)
        .header("host", HOST)
        .header("origin", ORIGIN)
        .header("content-type", "application/json")
        .body(Body::from(ok_ops.to_string()))
        .unwrap();
    let r = app.send(anon).await;
    assert_eq!(r.status, 401);
}

#[tokio::test]
async fn scene_ops_on_an_archived_project_are_refused() {
    let (mut app, p) = owner_app().await;
    let r = app
        .post(&format!("/v1/projects/{p}/archive"), json!({}))
        .await;
    assert_eq!(r.status, 200, "{}", String::from_utf8_lossy(&r.body));
    let r = app
        .post(
            &format!("/v1/projects/{p}/scene/ops"),
            canvas_and_frame(0, 0),
        )
        .await;
    assert_eq!(r.status, 409);
}

/// #286: the design workspace over HTTP. The bootstrap batch, every style key round-tripping,
/// the `designs` list, reorder by Move (index = final position), text replace and cascading delete.
#[tokio::test]
async fn design_canvas_ops_round_trip() {
    let (mut app, p) = owner_app().await;
    let path = format!("/v1/projects/{p}/scene/ops");
    // A plain canvas and a notebook page are not design canvases.
    let r = app.post(&path, canvas_and_frame(0, 0)).await;
    assert_eq!(r.status, 200);
    let plain = created(&r, "c");
    let r = app
        .post(
            &path,
            json!([
                {"op": "create", "kind": "NotebookDoc", "client_id": "nb"},
                {"op": "create", "kind": "SpatialCanvas", "parent": "$nb", "meta": {"surface": "design"}}
            ]),
        )
        .await;
    assert_eq!(r.status, 200);
    // The web's bootstrap: canvas, then a frame with shapes, in one batch with $ references.
    let r = app
        .post(
            &path,
            json!([
                {"op": "create", "kind": "SpatialCanvas", "client_id": "d", "meta": {"title": "Design", "surface": "design"}},
                {"op": "create", "kind": "Frame", "parent": "$d", "client_id": "f", "meta": {"x": 10, "y": 10, "w": 300, "h": 200, "title": "Frame"}},
                {"op": "create", "kind": "VectorPath", "parent": "$f", "client_id": "r", "meta": {"shape": "rect", "x": 1, "y": 2, "w": 30, "h": 40}},
                {"op": "create", "kind": "VectorPath", "parent": "$f", "client_id": "e", "meta": {"shape": "ellipse", "x": 50, "y": 2, "w": 30, "h": 40}},
                {"op": "create", "kind": "TextNode", "parent": "$f", "client_id": "t", "text": "Hello", "meta": {"x": 0, "y": 100, "w": 80, "h": 20}}
            ]),
        )
        .await;
    assert_eq!(r.status, 200, "{}", String::from_utf8_lossy(&r.body));
    let (design, frame, rect, ellipse, text) = (
        created(&r, "d"),
        created(&r, "f"),
        created(&r, "r"),
        created(&r, "e"),
        created(&r, "t"),
    );
    let all = app.get(&format!("/v1/projects/{p}/scene")).await.json();
    assert_eq!(all["designs"], json!([design]));
    assert_eq!(
        all["design_pages"],
        json!([{"id": design, "title": "Design"}]),
        "#315: the Pages list gets titles"
    );
    // A renamed page shows its new title.
    let r = app
        .post(
            &path,
            json!([{"op": "set_meta", "node": design, "key": "title", "value": "Wireframes"}]),
        )
        .await;
    assert_eq!(r.status, 200);
    let all = app
        .get(&format!("/v1/projects/{p}/scene?root={design}"))
        .await
        .json();
    assert_eq!(all["design_pages"][0]["title"], "Wireframes");
    assert!(all["canvases"].as_array().unwrap().contains(&json!(plain)));

    // Every style key the inspector writes, then null removes one.
    let style = json!({"x": 5, "y": 6, "w": 70, "h": 80, "fill": "#ff0000", "stroke": "#000000",
        "radius": 8, "opacity": 0.5, "shape": "rect"});
    let ops: Vec<Value> = style
        .as_object()
        .unwrap()
        .iter()
        .map(|(k, v)| json!({"op": "set_meta", "node": rect, "key": k, "value": v}))
        .collect();
    assert_eq!(app.post(&path, Value::Array(ops)).await.status, 200);
    let url = format!("/v1/projects/{p}/scene?root={design}");
    let got = app.get(&url).await.json();
    let node = |v: &Value, id: &str| {
        v["nodes"]
            .as_array()
            .unwrap()
            .iter()
            .find(|n| n["id"] == id)
            .cloned()
            .unwrap_or(Value::Null)
    };
    let meta = node(&got, &rect)["meta"].clone();
    for (k, v) in style.as_object().unwrap() {
        assert_eq!(&meta[k], v, "{k}");
    }
    let r = app
        .post(
            &path,
            json!([{"op": "set_meta", "node": rect, "key": "stroke", "value": null}]),
        )
        .await;
    assert_eq!(r.status, 200);
    assert!(node(&app.get(&url).await.json(), &rect)["meta"]
        .get("stroke")
        .is_none());

    // Reorder: children of the frame are [rect, ellipse, text]; index is the final position.
    let order = |v: &Value| -> Vec<String> {
        let mut kids: Vec<&Value> = v["nodes"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|n| n["parent"] == frame.as_str())
            .collect();
        kids.sort_by_key(|n| n["position"].as_i64());
        kids.iter()
            .map(|n| n["id"].as_str().unwrap().to_owned())
            .collect()
    };
    assert_eq!(
        order(&app.get(&url).await.json()),
        [rect.clone(), ellipse.clone(), text.clone()]
    );
    let up = json!([{"op": "move", "node": rect, "parent": frame, "index": 1}]);
    assert_eq!(app.post(&path, up).await.status, 200);
    assert_eq!(
        order(&app.get(&url).await.json()),
        [ellipse.clone(), rect.clone(), text.clone()]
    );
    let down = json!([{"op": "move", "node": text, "parent": frame, "index": 1}]);
    assert_eq!(app.post(&path, down).await.status, 200);
    assert_eq!(
        order(&app.get(&url).await.json()),
        [ellipse.clone(), text.clone(), rect.clone()]
    );

    // Text replace with the minimal diff (scalar positions).
    let r = app
        .post(
            &path,
            json!([{"op": "edit_text", "node": text, "pos": 3, "delete": 2, "insert": "p 😀"}]),
        )
        .await;
    assert_eq!(r.status, 200);
    assert_eq!(node(&app.get(&url).await.json(), &text)["text"], "Help 😀");

    // Deleting the frame removes its descendants from the read.
    let r = app
        .post(&path, json!([{"op": "delete", "node": frame}]))
        .await;
    assert_eq!(r.status, 200);
    assert!(ids(&app.get(&url).await.json()).is_empty());
}

#[tokio::test]
async fn the_scene_reply_lists_the_project_styles() {
    let (mut app, p) = owner_app().await;
    let ops = json!([{"op": "set_style", "name": "Title", "value": {"font_size": 24}}]);
    let r = app.post(&format!("/v1/projects/{p}/scene/ops"), ops).await;
    assert_eq!(r.status, 200, "{}", r.json());
    let r = app.get(&format!("/v1/projects/{p}/scene")).await;
    assert_eq!(r.json()["styles"], json!({"Title": {"font_size": 24}}));
}

// ---- Idempotency-Key (#427) ------------------------------------------------------------------

const KEY: &str = "0193e4a0-0000-7000-8000-000000000001";

fn keyed(app: &TestApp, p: &str, key: &str, ops: &Value) -> Request<Body> {
    let mut r = app.request("POST", &format!("/v1/projects/{p}/scene/ops"), Some(ops));
    r.headers_mut()
        .insert("idempotency-key", key.parse().unwrap());
    r
}

async fn send_keyed(app: &mut TestApp, p: &str, key: &str, ops: &Value) -> Resp {
    let r = keyed(app, p, key, ops);
    app.send(r).await
}

fn page(title: &str) -> Value {
    json!([{"op": "create", "kind": "SpatialCanvas", "client_id": "c", "meta": {"title": title}}])
}

async fn count(app: &mut TestApp, p: &str) -> usize {
    ids(&app.get(&format!("/v1/projects/{p}/scene")).await.json()).len()
}

#[tokio::test]
async fn a_repeated_key_gets_the_first_reply_and_stores_once() {
    let (mut app, p) = owner_app().await;
    let first = send_keyed(&mut app, &p, KEY, &page("A")).await;
    assert_eq!(first.status, 200);
    let again = send_keyed(&mut app, &p, KEY, &page("A")).await;
    assert_eq!((again.status, again.json()), (200, first.json()));
    assert_eq!(count(&mut app, &p).await, 1);

    // Without a key, or with another one, the same ops are a new write.
    let path = format!("/v1/projects/{p}/scene/ops");
    assert_eq!(app.post(&path, page("A")).await.status, 200);
    let other = KEY.replace("0001", "0002");
    let r = send_keyed(&mut app, &p, &other, &page("A")).await;
    assert_eq!(r.status, 200);
    assert_eq!(count(&mut app, &p).await, 3);

    // The reply is forgotten after a while.
    app.advance_secs(16 * 60);
    let late = send_keyed(&mut app, &p, KEY, &page("A")).await;
    assert_eq!(late.status, 200);
    assert_ne!(late.json(), first.json());
}

#[tokio::test]
async fn a_key_is_checked_and_belongs_to_one_body_and_one_project() {
    let (mut app, p) = owner_app().await;
    let r = send_keyed(&mut app, &p, "not-a-uuid", &page("A")).await;
    assert_eq!(r.status, 400);
    assert_eq!(count(&mut app, &p).await, 0);

    let first = send_keyed(&mut app, &p, KEY, &page("A")).await;
    let r = send_keyed(&mut app, &p, KEY, &page("B")).await;
    assert_eq!(r.status, 409);
    assert_eq!(r.error().0, "IDEMPOTENCY_KEY_REUSED");
    assert_eq!(count(&mut app, &p).await, 1);

    let q = app.project("Other").await;
    let r = send_keyed(&mut app, &q, KEY, &page("B")).await;
    assert_eq!(r.status, 200);
    assert_ne!(r.json(), first.json());
    assert_eq!(count(&mut app, &q).await, 1);
}

#[tokio::test]
async fn a_refused_write_is_not_remembered() {
    let (mut app, p) = owner_app().await;
    let bad = json!([{"op": "delete", "node": "7@7"}]);
    let r = send_keyed(&mut app, &p, KEY, &bad).await;
    assert_eq!(r.status, 400);
    let r = send_keyed(&mut app, &p, KEY, &page("A")).await;
    assert_eq!(r.status, 200, "{}", r.json());
    assert_eq!(count(&mut app, &p).await, 1);
}

#[tokio::test]
async fn a_remembered_reply_needs_the_right_to_write() {
    let (mut app, p) = owner_app().await;
    let first = send_keyed(&mut app, &p, KEY, &page("A")).await;
    assert_eq!(first.status, 200);
    let owner = app.other_user("Owner");
    app.set_role(&p, &owner, Some("owner"));
    let user = app.user.clone();
    app.set_role(&p, &user, Some("viewer"));
    let r = send_keyed(&mut app, &p, KEY, &page("A")).await;
    assert_eq!(r.status, 403, "{}", r.json());
}

/// Keeps the project's scene busy, so a write waits, until the result is dropped.
fn hold_scene(app: &TestApp, p: &str) -> std::sync::mpsc::Sender<()> {
    let (hold, wait) = std::sync::mpsc::channel::<()>();
    let (held, is_held) = std::sync::mpsc::channel();
    let (st, p) = (app.state.clone().unwrap(), p.to_owned());
    tokio::spawn(async move {
        let blocked = st.scene.read(&p, move |_| {
            held.send(()).unwrap();
            let _ = wait.recv();
        });
        blocked.await.unwrap();
    });
    is_held.recv().unwrap();
    hold
}

fn send_apart(app: &TestApp, r: Request<Body>) -> tokio::task::JoinHandle<Value> {
    use tower::ServiceExt;
    let router = app.router.clone();
    tokio::spawn(async move {
        let res = router.oneshot(r).await.unwrap();
        assert_eq!(res.status(), 200);
        let body = axum::body::to_bytes(res.into_body(), usize::MAX).await;
        serde_json::from_slice(&body.unwrap()).unwrap()
    })
}

const A_MOMENT: std::time::Duration = std::time::Duration::from_millis(200);

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_repeat_waits_for_the_write_still_running() {
    let (mut app, p) = owner_app().await;
    let hold = hold_scene(&app, &p);
    let first = send_apart(&app, keyed(&app, &p, KEY, &page("A")));
    tokio::time::sleep(A_MOMENT).await;
    let again = send_apart(&app, keyed(&app, &p, KEY, &page("A")));
    tokio::time::sleep(A_MOMENT).await;
    assert!(!first.is_finished() && !again.is_finished());
    drop(hold);
    assert_eq!(first.await.unwrap(), again.await.unwrap());
    assert_eq!(count(&mut app, &p).await, 1);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_write_whose_client_hung_up_is_finished_and_remembered() {
    let (mut app, p) = owner_app().await;
    let hold = hold_scene(&app, &p);
    let first = send_apart(&app, keyed(&app, &p, KEY, &page("A")));
    tokio::time::sleep(A_MOMENT).await;
    first.abort();
    assert!(first.await.unwrap_err().is_cancelled());
    drop(hold);
    let started = std::time::Instant::now();
    while count(&mut app, &p).await == 0 {
        assert!(started.elapsed().as_secs() < 10, "the write was dropped");
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    let again = send_keyed(&mut app, &p, KEY, &page("A")).await;
    assert_eq!(again.status, 200);
    let shown = app.get(&format!("/v1/projects/{p}/scene")).await.json();
    assert_eq!(ids(&shown), [created(&again, "c")]);
}

/// The list as the app reads it from `path`, under `/v1/projects/:p/`.
async fn listed(app: &mut TestApp, p: &str, path: &str) -> (SceneResponse, Vec<Notebook>) {
    let r = app.get(&format!("/v1/projects/{p}/{path}")).await;
    assert_eq!(
        r.status,
        200,
        "{path}: {}",
        String::from_utf8_lossy(&r.body)
    );
    let resp: SceneResponse = serde_json::from_value(r.json()).unwrap();
    let list = notebooks(&resp);
    (resp, list)
}

/// Puts a projection row in place directly, as a remote peer or a legacy import would. A row
/// whose id says `invalid` breaks the scene rules.
fn row(
    app: &TestApp,
    p: &str,
    id: &str,
    kind: &str,
    parent: Option<&str>,
    position: i64,
    meta: Value,
) {
    app.db
        .writer()
        .execute(
            "INSERT INTO scene_nodes(project_id, node_id, parent_id, kind, position, depth, title, text, meta, valid)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?2, 'row text', ?7, instr(?2, 'invalid') = 0)",
            rusqlite::params![
                p,
                id,
                parent,
                kind,
                position,
                i64::from(parent.is_some()),
                meta.to_string()
            ],
        )
        .unwrap();
}

/// #423: the list read gives the same list as the whole-project read, without the content.
#[tokio::test]
async fn the_notebook_list_read_lists_what_the_whole_read_lists() {
    let (mut app, p) = owner_app().await;
    let ops = format!("/v1/projects/{p}/scene/ops");
    let book = |client: &str, meta: Value| json!({"op": "create", "kind": "NotebookDoc", "client_id": client, "meta": meta});
    let page = |book: &str, client: &str, template: &str| {
        json!({"op": "create", "kind": "SpatialCanvas", "client_id": client,
               "parent": format!("${book}"), "meta": {"template": template}})
    };
    let r = app
        .post(
            &ops,
            json!([
                book("a", json!({"title": "Notebook", "format": "notebook"})),
                page("a", "a1", "doc"),
                {"op": "create", "kind": "RichBlock", "parent": "$a1", "text": "secret words",
                 "meta": {"block": "paragraph"}},
                {"op": "create", "kind": "InkLayer", "client_id": "ink", "parent": "$a1"},
                {"op": "create", "kind": "InkStroke", "parent": "$ink",
                 "meta": {"points": [[1.0, 2.0, 0.5]], "color": "#111111", "width": 2}},
                book("b", json!({"title": "Document", "format": "document"})),
                page("b", "b1", "ruled"),
                book("c", json!({"title": "Old document"})),
                page("c", "c1", "doc"),
                page("c", "c2", "ruled"),
                book("d", json!({"title": "Old notebook"})),
                page("d", "d1", "ruled"),
                page("d", "d2", "doc"),
                book("e", json!({})),
                book("f", json!({"title": "Deleted", "format": "notebook"})),
                page("f", "f1", "ruled"),
                book("g", json!({"title": "Moved page"})),
                page("g", "g1", "ruled"),
                page("g", "g2", "doc"),
                book("h", json!({"title": "Block first"})),
                {"op": "create", "kind": "RichBlock", "parent": "$h", "text": "loose words"},
                page("h", "h1", "doc"),
                {"op": "create", "kind": "SpatialCanvas", "client_id": "canvas"}
            ]),
        )
        .await;
    assert_eq!(r.status, 200, "{}", String::from_utf8_lossy(&r.body));
    let (f, g, g2) = (created(&r, "f"), created(&r, "g"), created(&r, "g2"));
    let r = app
        .post(
            &ops,
            json!([
                {"op": "delete", "node": f},
                {"op": "move", "node": g2, "parent": g, "index": 0}
            ]),
        )
        .await;
    assert_eq!(r.status, 200, "{}", String::from_utf8_lossy(&r.body));

    // Rows no write through this server makes.
    let nb = "NotebookDoc";
    let canvas = "SpatialCanvas";
    let doc = json!({"template": "doc"});
    let ruled = json!({"template": "ruled"});
    let legacy = json!({"template": "ruled", "legacy_id": "board-1"});
    row(&app, &p, "invalid-book", nb, None, 100, json!({}));
    row(&app, &p, "legacy-book", nb, None, 101, legacy.clone());
    row(&app, &p, "legacy-board", canvas, None, 102, legacy.clone());
    row(
        &app,
        &p,
        "nested-book",
        nb,
        Some("legacy-board"),
        0,
        json!({}),
    );
    // Hidden or invalid rows before the first page do not count.
    row(
        &app,
        &p,
        "odd",
        nb,
        None,
        103,
        json!({"format": "scroll", "legacy_id": null}),
    );
    row(
        &app,
        &p,
        "odd-invalid",
        canvas,
        Some("odd"),
        0,
        ruled.clone(),
    );
    row(&app, &p, "odd-legacy", canvas, Some("odd"), 1, legacy);
    row(
        &app,
        &p,
        "odd-journal",
        "JournalEntry",
        Some("odd"),
        2,
        json!({}),
    );
    row(&app, &p, "odd-doc", canvas, Some("odd"), 3, doc.clone());
    row(&app, &p, "pdf-first", nb, None, 104, json!({"format": 7}));
    row(
        &app,
        &p,
        "pdf",
        "PdfDocument",
        Some("pdf-first"),
        0,
        doc.clone(),
    );
    row(&app, &p, "pdf-doc", canvas, Some("pdf-first"), 1, doc);

    let (_, whole) = listed(&mut app, &p, "scene").await;
    let (resp, list) = listed(&mut app, &p, "scene/notebooks").await;
    assert_eq!(list, whole);
    assert!(!resp.truncated);
    let found: Vec<(&str, bool)> = list
        .iter()
        .map(|n| (n.title.as_str(), n.document))
        .collect();
    assert_eq!(
        found,
        [
            ("Notebook", false),
            ("Document", true),
            ("Old document", true),
            ("Old notebook", false),
            ("Untitled notebook", false),
            ("Moved page", true),
            ("Block first", false),
            ("odd", true),
            ("pdf-first", false),
        ]
    );
    for n in &resp.nodes {
        assert!(n.text.is_empty() && n.richtext.is_null(), "{n:?}");
        let meta = n.meta.as_object().unwrap();
        assert!(
            meta.keys().all(|k| k == "format" || k == "template"),
            "{n:?}"
        );
        assert!(
            n.kind == "NotebookDoc" || n.parent.is_some(),
            "no other root: {n:?}"
        );
    }
    let raw = app
        .get(&format!("/v1/projects/{p}/scene/notebooks"))
        .await
        .json();
    for key in [
        "richtext",
        "points",
        "secret words",
        "loose words",
        "row text",
    ] {
        assert!(!raw.to_string().contains(key), "{key}: {raw}");
    }
}

/// #423: `truncated` is about the list itself, not the size of the project.
#[tokio::test]
async fn the_notebook_list_read_is_truncated_only_by_its_notebooks() {
    let (mut app, p) = owner_app().await;
    let fill = |app: &TestApp, kind: &str, from: usize, to: usize| {
        app.db
            .write(|c| {
                let mut ins = c.prepare(
                    "INSERT INTO scene_nodes(project_id, node_id, kind, position, depth, meta, valid)
                     VALUES (?1, ?2, ?3, ?4, 0, '{\"format\":\"notebook\"}', 1)",
                )?;
                for i in from..to {
                    ins.execute((&p, format!("{i}@1"), kind, i as i64))?;
                }
                Ok::<_, rusqlite::Error>(())
            })
            .unwrap();
    };
    fill(&app, "Frame", 0, MAX_READ_ROWS + 1);
    fill(&app, "NotebookDoc", 30_000, 30_002);
    let (resp, list) = listed(&mut app, &p, "scene/notebooks").await;
    assert_eq!((list.len(), resp.truncated), (2, false));

    fill(&app, "NotebookDoc", 40_000, 40_000 + MAX_READ_ROWS - 1);
    let (resp, list) = listed(&mut app, &p, "scene/notebooks").await;
    assert_eq!((list.len(), resp.truncated), (MAX_READ_ROWS, true));
}

#[tokio::test]
async fn the_notebook_list_read_needs_what_the_scene_read_needs() {
    let (mut app, _) = owner_app().await;
    let other = app.other_user("Other");
    let (theirs, _, _) = app.project_of(&other, "Theirs", "private");
    let scene = format!("/v1/projects/{theirs}/scene");
    let list = format!("{scene}/notebooks");
    let anon = |path: &str| {
        Request::builder()
            .uri(path)
            .header("host", HOST)
            .header("origin", ORIGIN)
            .body(Body::empty())
            .unwrap()
    };

    for (role, status) in [(Some("viewer"), 200), (None, 404)] {
        app.set_role(&theirs, &app.user.clone(), role);
        assert_eq!(app.get(&scene).await.status, status, "{role:?}");
        assert_eq!(app.get(&list).await.status, status, "{role:?}");
    }
    let refused = app.send(anon(&scene)).await;
    let r = app.send(anon(&list)).await;
    assert_ne!(r.status, 200);
    assert_eq!((r.status, r.error()), (refused.status, refused.error()));
    assert_eq!(
        app.get("/v1/projects/nope/scene/notebooks").await.status,
        400
    );
}

/// #451: the page lists alone, the same as the whole read gives them.
#[tokio::test]
async fn the_page_list_read_lists_what_the_whole_read_lists() {
    let (mut app, p) = owner_app().await;
    let lists = |v: &Value| json!([v["canvases"], v["designs"], v["design_pages"]]);
    let path = format!("/v1/projects/{p}/scene/pages");
    let empty = app.get(&path).await;
    assert_eq!(empty.status, 200);
    assert_eq!(lists(&empty.json()), json!([[], [], []]));

    let design = |title: &str| {
        json!([{"op": "create", "kind": "SpatialCanvas",
            "meta": {"title": title, "surface": "design"}}])
    };
    for ops in [canvas_and_frame(0, 0), design("One"), design("Two")] {
        let r = app.post(&format!("/v1/projects/{p}/scene/ops"), ops).await;
        assert_eq!(r.status, 200);
    }
    let whole = app.get(&format!("/v1/projects/{p}/scene")).await.json();
    let read = app.get(&path).await.json();
    assert_eq!(lists(&read), lists(&whole));
    assert_eq!(read.as_object().unwrap().len(), 4, "no nodes: {read}");
    assert_eq!(read["design_pages"][1]["title"], "Two");

    // The app reads the lists, then one page. A page deleted in between still answers, with no
    // rows and the lists without it, so the app can pick another.
    let gone = read["designs"][0].as_str().unwrap();
    let ops = json!([{"op": "delete", "node": gone}]);
    let r = app.post(&format!("/v1/projects/{p}/scene/ops"), ops).await;
    assert_eq!(r.status, 200);
    let after = app
        .get(&format!("/v1/projects/{p}/scene?root={gone}"))
        .await;
    assert_eq!(after.status, 200);
    let after = after.json();
    assert_eq!(after["nodes"], json!([]));
    assert_eq!(after["designs"], json!([read["designs"][1]]));
    assert_eq!(after["canvases"].as_array().unwrap().len(), 2);
}

#[tokio::test]
async fn the_page_list_read_needs_what_the_scene_read_needs() {
    let (mut app, _) = owner_app().await;
    let other = app.other_user("Other");
    let (theirs, _, _) = app.project_of(&other, "Theirs", "private");
    let scene = format!("/v1/projects/{theirs}/scene");
    let list = format!("{scene}/pages");
    let anon = |path: &str| {
        Request::builder()
            .uri(path)
            .header("host", HOST)
            .header("origin", ORIGIN)
            .body(Body::empty())
            .unwrap()
    };

    for (role, status) in [(Some("viewer"), 200), (None, 404)] {
        app.set_role(&theirs, &app.user.clone(), role);
        assert_eq!(app.get(&scene).await.status, status, "{role:?}");
        assert_eq!(app.get(&list).await.status, status, "{role:?}");
    }
    let refused = app.send(anon(&scene)).await;
    let r = app.send(anon(&list)).await;
    assert_ne!(r.status, 200);
    assert_eq!((r.status, r.error()), (refused.status, refused.error()));
    assert_eq!(app.get("/v1/projects/nope/scene/pages").await.status, 400);
}

/// #453: the write reply numbers the write, and every scene read says which number it has seen.
#[tokio::test]
async fn scene_replies_carry_the_revision() {
    let (mut app, p) = owner_app().await;
    let ops = format!("/v1/projects/{p}/scene/ops");
    let at = |r: &Value, key: &str| r[key].as_u64().unwrap_or_else(|| panic!("{key}: {r}"));
    let first = app.post(&ops, canvas_and_frame(0, 0)).await.json();
    let (before, after) = (at(&first, "previousRevision"), at(&first, "revision"));
    assert!(after > before);
    let canvas = first["created"][0]["node_id"].as_str().unwrap().to_owned();
    for query in ["", &format!("?root={canvas}"), "/pages"] {
        let read = app
            .get(&format!("/v1/projects/{p}/scene{query}"))
            .await
            .json();
        assert_eq!(at(&read, "revision"), after, "{query}");
    }
    let second = app.post(&ops, canvas_and_frame(1, 1)).await.json();
    assert_eq!(at(&second, "previousRevision"), after);
    assert!(at(&second, "revision") > after);
    let none = app.post(&ops, json!([])).await.json();
    assert_eq!(at(&none, "revision"), at(&second, "revision"));
    assert_eq!(at(&none, "previousRevision"), at(&second, "revision"));
}
