//! Zero-token, active-project-scoped `/mcp` scene tools and resources (M2).

mod common;
use common::{mcp::*, world::*, *};
use serde_json::{json, Value};

async fn world() -> World {
    let mut w = World::new().await;
    let p = w.p.clone();
    set_active(&mut w.app, Some(&p)).await;
    w
}

async fn tool(w: &mut World, name: &str, args: Value) -> Resp {
    rpc(&mut w.app, None, call(name, args)).await
}

fn count(w: &World, sql: &str) -> i64 {
    w.app.db.writer().query_row(sql, [], |r| r.get(0)).unwrap()
}

#[tokio::test]
async fn mcp_scene_write_query_read_and_resources() {
    let mut w = world().await;
    let graph_before = count(&w, "SELECT count(*) FROM graph_nodes");

    let r = tool(
        &mut w,
        "write_scene_ops",
        json!({"ops": [
            {"op": "create", "kind": "NotebookDoc", "client_id": "nb", "meta": {"title": "Research notes"}},
            {"op": "create", "kind": "RichBlock", "parent": "$nb", "client_id": "b", "text": "See [[wikilink:node-1]] here"},
            {"op": "mark", "node": "$b", "start": 0, "end": 3, "key": "bold", "value": true},
            {"op": "create", "kind": "JournalDay", "client_id": "d", "meta": {"date": "2026-12-08"}},
            {"op": "create", "kind": "JournalEntry", "parent": "$d", "text": "Shipped scene tools"},
            {"op": "create", "kind": "SpatialCanvas", "client_id": "c", "meta": {"title": "Studio"}},
            {"op": "create", "kind": "Frame", "parent": "$c", "client_id": "f", "meta": {"title": "Login", "x": 0, "y": 0, "width": 320, "height": 200}},
            {"op": "create", "kind": "TextNode", "parent": "$f", "text": "Sign in", "meta": {"x": 16, "y": 16, "color": {"$token": "color.primary"}}}
        ]}),
    )
    .await;
    let d = data(&r);
    assert_eq!(d["applied"], 8);
    let created = d["created"].as_array().unwrap();
    let id_of = |cid: &str| {
        created
            .iter()
            .find(|c| c["client_id"] == cid)
            .and_then(|c| c["node_id"].as_str())
            .unwrap()
            .to_owned()
    };
    let (nb, block, frame) = (id_of("nb"), id_of("b"), id_of("f"));

    // Scene writes never touch the agent graph.
    assert_eq!(count(&w, "SELECT count(*) FROM graph_nodes"), graph_before);

    let r = tool(&mut w, "query_scene", json!({"text": "Research"})).await;
    let nodes = data(&r)["nodes"].as_array().unwrap().clone();
    assert_eq!(nodes.len(), 1);
    assert_eq!(nodes[0]["id"], nb.as_str());

    let r = tool(
        &mut w,
        "query_scene",
        json!({"parent_id": nb, "kinds": ["RichBlock"]}),
    )
    .await;
    assert_eq!(data(&r)["nodes"][0]["id"], block.as_str());

    let r = tool(&mut w, "read_scene_node", json!({"node_id": block})).await;
    let n = data(&r);
    assert_eq!(n["text"], "See [[wikilink:node-1]] here");
    assert_eq!(n["kind"], "RichBlock");
    assert_eq!(n["parent"], nb.as_str());

    let r = tool(&mut w, "inspect_ui_frame", json!({"node_id": frame})).await;
    let f = data(&r);
    assert_eq!(f["nodes"].as_array().unwrap().len(), 2);
    assert_eq!(f["nodes"][0]["geometry"]["width"], 320);
    assert_eq!(f["nodes"][1]["meta"]["color"]["token"], "color.primary");

    let r = tool(&mut w, "get_design_tokens", json!({})).await;
    assert_eq!(data(&r)["modes"], json!({}));

    // Resources.
    let r = rpc(
        &mut w.app,
        None,
        json!({"jsonrpc": "2.0", "id": 9, "method": "resources/list"}),
    )
    .await;
    let uris: Vec<String> = r.json()["result"]["resources"]
        .as_array()
        .unwrap()
        .iter()
        .map(|x| x["uri"].as_str().unwrap().to_owned())
        .collect();
    assert_eq!(
        uris,
        [
            "cboard://project/scene/tree",
            "cboard://project/design/tokens",
            "cboard://project/journal/recent"
        ]
    );
    for (uri, key) in [
        ("cboard://project/scene/tree", "roots"),
        ("cboard://project/journal/recent", "days"),
        ("cboard://project/design/tokens", "modes"),
    ] {
        let r = rpc(
            &mut w.app,
            None,
            json!({"jsonrpc": "2.0", "id": 10, "method": "resources/read", "params": {"uri": uri}}),
        )
        .await;
        let text = r.json()["result"]["contents"][0]["text"]
            .as_str()
            .unwrap()
            .to_owned();
        let v: Value = serde_json::from_str(&text).unwrap();
        assert_eq!(v["untrusted"], true);
        assert!(!v["data"][key].is_null(), "{uri}: {v}");
    }
    let r = rpc(&mut w.app, None, json!({"jsonrpc": "2.0", "id": 11, "method": "resources/read", "params": {"uri": "cboard://project/journal/recent"}})).await;
    let v: Value =
        serde_json::from_str(r.json()["result"]["contents"][0]["text"].as_str().unwrap()).unwrap();
    assert_eq!(v["data"]["days"][0]["title"], "2026-12-08");
    assert_eq!(
        v["data"]["days"][0]["entries"][0]["text"],
        "Shipped scene tools"
    );
    let r = rpc(&mut w.app, None, json!({"jsonrpc": "2.0", "id": 12, "method": "resources/read", "params": {"uri": "cboard://nope"}})).await;
    assert!(r.json()["error"]["message"]
        .as_str()
        .unwrap()
        .contains("RESOURCE_NOT_FOUND"));
}

#[tokio::test]
async fn mcp_scene_rejections_are_atomic() {
    let mut w = world().await;
    let base = count(&w, "SELECT count(*) FROM scene_nodes");

    // Invalid placement in the second op: the first op is not kept.
    let r = tool(
        &mut w,
        "write_scene_ops",
        json!({"ops": [
            {"op": "create", "kind": "NotebookDoc"},
            {"op": "create", "kind": "JournalEntry"}
        ]}),
    )
    .await;
    assert_eq!(code(&r), "INVALID_PARENT");
    let r = tool(
        &mut w,
        "write_scene_ops",
        json!({"ops": [{"op": "create", "kind": "JournalDay", "meta": {"date": "2026-02-30"}}]}),
    )
    .await;
    assert_eq!(code(&r), "INVALID_JOURNAL_DAY");
    let r = tool(
        &mut w,
        "write_scene_ops",
        json!({"ops": [{"op": "delete", "node": "99@99"}]}),
    )
    .await;
    assert_eq!(code(&r), "NODE_NOT_FOUND");
    let r = tool(
        &mut w,
        "write_scene_ops",
        json!({"ops": [{"op": "frobnicate"}]}),
    )
    .await;
    assert_eq!(code(&r), "INVALID_OPS");
    let r = tool(&mut w, "write_scene_ops", json!({"ops": [{"op": "create", "kind": "NotebookDoc", "client_id": "a", "meta": {"kind": "Frame"}}]})).await;
    assert_eq!(code(&r), "PROTECTED_KEY");
    let r = tool(
        &mut w,
        "write_scene_ops",
        json!({"ops": [{"op": "create", "kind": "RepoDoc", "meta": {"path": "docs/a.md"}}]}),
    )
    .await;
    assert_eq!(code(&r), "SERVER_MANAGED");
    let ops: Vec<Value> = (0..501)
        .map(|_| json!({"op": "create", "kind": "NotebookDoc"}))
        .collect();
    let r = tool(&mut w, "write_scene_ops", json!({"ops": ops})).await;
    assert!(r.json()["result"]["isError"] == true);
    let r = tool(&mut w, "read_scene_node", json!({"node_id": "1@1"})).await;
    assert_eq!(code(&r), "NODE_NOT_FOUND");
    assert_eq!(count(&w, "SELECT count(*) FROM scene_nodes"), base);
    assert_eq!(count(&w, "SELECT count(*) FROM project_crdt_oplog"), 0);

    // No open project.
    set_active(&mut w.app, None).await;
    let r = tool(&mut w, "query_scene", json!({})).await;
    assert_eq!(code(&r), "NO_ACTIVE_PROJECT");
}

/// People and agents share the scene: an agent may delete what a person made.
#[tokio::test]
async fn an_agent_may_delete_a_scene_node_a_person_made() {
    let mut w = world().await;
    let path = format!("/v1/projects/{}/scene/ops", w.p);
    let ops = json!([{"op": "create", "kind": "NotebookDoc", "client_id": "nb", "meta": {"title": "Mine"}}]);
    let r = w.app.post(&path, ops).await;
    assert_eq!(r.status, 200, "{}", String::from_utf8_lossy(&r.body));
    let id = r.json()["created"][0]["node_id"].clone();

    let r = tool(
        &mut w,
        "write_scene_ops",
        json!({"ops": [{"op": "delete", "node": id.clone()}]}),
    )
    .await;
    assert_eq!(data(&r)["applied"], 1);
    let r = tool(&mut w, "read_scene_node", json!({"node_id": id})).await;
    assert_eq!(code(&r), "NODE_NOT_FOUND");
}

/// #286: a frame drawn in the app stores `w`/`h` and frame-local child x/y; `inspect_ui_frame`
/// reports that geometry.
#[tokio::test]
async fn inspect_ui_frame_reads_frames_made_over_http() {
    let mut w = world().await;
    let p = w.p.clone();
    let r = w
        .app
        .post(
            &format!("/v1/projects/{p}/scene/ops"),
            json!([
                {"op": "create", "kind": "SpatialCanvas", "client_id": "d", "meta": {"surface": "design"}},
                {"op": "create", "kind": "Frame", "parent": "$d", "client_id": "f", "meta": {"x": 40, "y": 50, "w": 320, "h": 200}},
                {"op": "create", "kind": "VectorPath", "parent": "$f", "meta": {"shape": "ellipse", "x": 8, "y": 9, "w": 30, "h": 20, "fill": "#ff0000"}}
            ]),
        )
        .await;
    assert_eq!(r.status, 200, "{}", String::from_utf8_lossy(&r.body));
    let frame = r.json()["created"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["client_id"] == "f")
        .unwrap()["node_id"]
        .as_str()
        .unwrap()
        .to_owned();
    let r = tool(&mut w, "inspect_ui_frame", json!({"node_id": frame})).await;
    let f = data(&r);
    let nodes = f["nodes"].as_array().unwrap();
    assert_eq!(nodes.len(), 2);
    assert_eq!(
        nodes[0]["geometry"],
        json!({"x": 40, "y": 50, "width": 320, "height": 200})
    );
    assert_eq!(
        nodes[1]["geometry"],
        json!({"x": 8, "y": 9, "width": 30, "height": 20}),
        "child geometry is frame-local"
    );
    assert_eq!(nodes[1]["meta"]["shape"], "ellipse");
    assert_eq!(nodes[1]["meta"]["fill"], "#ff0000");
}

#[tokio::test]
async fn agents_apply_styles_by_name_and_read_them_resolved() {
    let mut w = world().await;
    let r = tool(
        &mut w,
        "write_scene_ops",
        json!({"ops": [
            {"op": "create", "kind": "SpatialCanvas", "client_id": "c"},
            {"op": "create", "kind": "VectorPath", "parent": "$c", "client_id": "r"},
            {"op": "set_style", "name": "Brand", "value": "#111111"},
            {"op": "apply_style", "node": "$r", "slot": "fill", "name": "Brand"},
            {"op": "set_style", "name": "Brand", "value": "#222222"}
        ]}),
    )
    .await;
    let rect = data(&r)["created"][1]["node_id"]
        .as_str()
        .unwrap()
        .to_owned();
    let r = tool(&mut w, "get_design_tokens", json!({})).await;
    assert_eq!(data(&r)["modes"]["default"]["Brand"]["value"], "#222222");
    let r = tool(&mut w, "inspect_ui_frame", json!({"node_id": rect})).await;
    assert_eq!(data(&r)["nodes"][0]["meta"]["fill"], "#222222");

    let r = tool(
        &mut w,
        "write_scene_ops",
        json!({"ops": [{"op": "apply_style", "node": rect, "slot": "fill", "name": "Nope"}]}),
    )
    .await;
    assert!(r.json().to_string().contains("STYLE_NOT_FOUND"));
}
