//! Components (#411) over the scene HTTP read and the MCP tools.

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

async fn ops(w: &mut World, ops: Value) -> Value {
    let p = w.p.clone();
    let r = w
        .app
        .post(&format!("/v1/projects/{p}/scene/ops"), ops)
        .await;
    assert_eq!(r.status, 200, "{}", String::from_utf8_lossy(&r.body));
    r.json()
}

fn id_of(reply: &Value, client: &str) -> String {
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

fn ids(list: &Value) -> Vec<&str> {
    list.as_array()
        .unwrap()
        .iter()
        .map(|n| n["id"].as_str().unwrap())
        .collect()
}

#[tokio::test]
async fn a_page_read_brings_the_components_it_and_others_use() {
    let mut w = world().await;
    let r = ops(
        &mut w,
        json!([
            {"op": "create", "kind": "SpatialCanvas", "client_id": "a", "meta": {"surface": "design"}},
            {"op": "create", "kind": "SpatialCanvas", "client_id": "b", "meta": {"surface": "design"}},
            {"op": "create", "kind": "Frame", "parent": "$b", "client_id": "f", "meta": {"x": 5, "y": 5, "w": 100, "h": 100}},
            {"op": "create", "kind": "ComponentMaster", "parent": "$f", "client_id": "m", "meta": {"title": "Chip", "x": 0, "y": 0, "w": 40, "h": 20}},
            {"op": "create", "kind": "TextNode", "parent": "$m", "client_id": "t", "text": "Hi"},
            {"op": "create", "kind": "ComponentInstance", "parent": "$a", "client_id": "c", "meta": {"component": "$m", "x": 1, "y": 2}},
            {"op": "create", "kind": "ComponentInstance", "parent": "$a", "client_id": "k", "meta": {"component": "Badge", "x": 1, "y": 40}}
        ]),
    )
    .await;
    let (a, b) = (id_of(&r, "a"), id_of(&r, "b"));
    let (main, text) = (id_of(&r, "m"), id_of(&r, "t"));
    let p = w.p.clone();
    let scene = w
        .app
        .get(&format!("/v1/projects/{p}/scene?root={a}"))
        .await
        .json();
    assert_eq!(scene["nodes"].as_array().unwrap().len(), 2);
    let extra = ids(&scene["component_nodes"]);
    for id in [&main, &text, &b, &id_of(&r, "f")] {
        assert!(extra.contains(&id.as_str()), "{id} in {extra:?}");
    }
    let components = scene["components"].as_array().unwrap();
    assert_eq!(components.len(), 2);
    let chip = components.iter().find(|c| c["title"] == "Chip").unwrap();
    assert_eq!(
        (chip["id"].as_str(), chip["page"].as_str()),
        (Some(main.as_str()), Some(b.as_str()))
    );
    let badge = components.iter().find(|c| c["title"] == "Badge").unwrap();
    assert_eq!(badge["page"], Value::Null);

    // A deleted main is still sent, for the copies, but is not offered.
    ops(&mut w, json!([{"op": "delete", "node": main}])).await;
    let scene = w
        .app
        .get(&format!("/v1/projects/{p}/scene?root={a}"))
        .await
        .json();
    assert!(ids(&scene["component_nodes"]).contains(&main.as_str()));
    assert_eq!(scene["components"].as_array().unwrap().len(), 1);
}

#[tokio::test]
async fn an_agent_places_by_name_and_reads_the_copy_with_its_contents() {
    let mut w = world().await;
    let r = ops(
        &mut w,
        json!([{"op": "create", "kind": "SpatialCanvas", "client_id": "a", "meta": {"surface": "design"}}]),
    )
    .await;
    let page = id_of(&r, "a");
    let r = tool(
        &mut w,
        "write_scene_ops",
        json!({"ops": [
            {"op": "create", "kind": "ComponentInstance", "parent": page, "client_id": "c",
             "meta": {"component": "Primary button", "x": 10, "y": 20}}
        ]}),
    )
    .await;
    let copy = id_of(&data(&r), "c");
    let p = w.p.clone();
    let scene = w
        .app
        .get(&format!("/v1/projects/{p}/scene?root={page}"))
        .await
        .json();
    let label = scene["component_nodes"]
        .as_array()
        .unwrap()
        .iter()
        .find(|n| n["title"] == "Label")
        .unwrap()["id"]
        .as_str()
        .unwrap()
        .to_owned();
    ops(
        &mut w,
        json!([{"op": "set_meta", "node": copy, "key": format!("override:{label}:text"), "value": "Save"}]),
    )
    .await;

    let r = tool(&mut w, "inspect_ui_frame", json!({"node_id": page})).await;
    let read = data(&r);
    let nodes = read["nodes"].as_array().unwrap();
    let at = nodes.iter().position(|n| n["id"] == copy.as_str()).unwrap();
    let found = &nodes[at];
    assert_eq!(found["component"]["title"], "Primary button");
    assert_eq!(found["component"]["state"], "ready");
    assert_eq!(found["overrides"][&label]["text"], "Save");
    assert_eq!(
        found["geometry"],
        json!({"x": 10, "y": 20, "width": 120.0, "height": 36.0})
    );
    let inside = &nodes[at + 1..];
    assert_eq!(inside.len(), 2);
    assert_eq!(inside[1]["id"], format!("{copy}/{label}"));
    assert_eq!(inside[1]["text"], "Save");
    assert_eq!(inside[1]["depth"], 2);
    // A layer inside a copy is not something ops can change.
    let r = tool(
        &mut w,
        "write_scene_ops",
        json!({"ops": [{"op": "delete", "node": format!("{copy}/{label}")}]}),
    )
    .await;
    assert!(String::from_utf8_lossy(&r.body).contains("MALFORMED_ID"));
}
