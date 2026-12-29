//! Icon layers over MCP (#420): an icon is a `VectorPath` whose meta names a Lucide icon.

mod common;
use base64::Engine as _;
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

fn icon(parent: &str, name: Value) -> Value {
    json!({"op": "create", "kind": "VectorPath", "parent": parent,
           "meta": {"shape": "icon", "icon": name, "x": 0, "y": 0, "w": 24, "h": 24,
                    "fill": "none", "stroke": "#ff0000", "stroke_width": 2}})
}

#[tokio::test]
async fn an_agent_writes_a_known_icon_and_sees_it_drawn_and_an_unknown_one_is_refused() {
    let mut w = world().await;
    let r = tool(
        &mut w,
        "write_scene_ops",
        json!({"ops": [
            {"op": "create", "kind": "SpatialCanvas", "client_id": "p", "meta": {"surface": "design"}},
            {"op": "create", "kind": "Frame", "parent": "$p", "client_id": "f",
             "meta": {"x": 0, "y": 0, "w": 24, "h": 24}},
            icon("$f", json!("minus")),
        ]}),
    )
    .await;
    let created = data(&r)["created"].clone();
    let frame = created
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["client_id"] == "f")
        .unwrap()["node_id"]
        .as_str()
        .unwrap()
        .to_owned();

    let r = tool(
        &mut w,
        "inspect_ui_frame",
        json!({"node_id": frame, "picture": true}),
    )
    .await;
    let png = base64::engine::general_purpose::STANDARD
        .decode(r.json()["result"]["content"][1]["data"].as_str().unwrap())
        .unwrap();
    let image = image::load_from_memory(&png).unwrap().to_rgba8();
    assert_eq!(image.get_pixel(24, 24).0, [255, 0, 0, 255], "the line");
    assert_eq!(image.get_pixel(24, 8).0, [255, 255, 255, 255], "the frame");

    let page = created[0]["node_id"].as_str().unwrap().to_owned();
    for name in [json!("serch"), json!("arrow-nowhere"), json!(7)] {
        let r = tool(
            &mut w,
            "write_scene_ops",
            json!({"ops": [icon(&page, name.clone())]}),
        )
        .await;
        assert_eq!(code(&r), "UNKNOWN_ICON", "{name}");
    }
    let r = tool(
        &mut w,
        "write_scene_ops",
        json!({"ops": [icon(&page, json!("arrow-nowhere"))]}),
    )
    .await;
    let message = fail(&r)["message"].as_str().unwrap().to_owned();
    assert!(message.contains("arrow-left"), "a hint: {message}");
    // Nor can one be renamed to a name there is not.
    let node = data(&tool(&mut w, "query_scene", json!({"kinds": ["VectorPath"]})).await)["nodes"]
        [0]["id"]
        .clone();
    let r = tool(
        &mut w,
        "write_scene_ops",
        json!({"ops": [{"op": "set_meta", "node": node, "key": "icon", "value": "nope"}]}),
    )
    .await;
    assert_eq!(code(&r), "UNKNOWN_ICON");
    // On other layers `icon` is a key like any other.
    let r = tool(
        &mut w,
        "write_scene_ops",
        json!({"ops": [
            {"op": "create", "kind": "Frame", "parent": page, "client_id": "f",
             "meta": {"icon": "rocket-emoji"}},
            {"op": "set_meta", "node": "$f", "key": "icon", "value": "other"},
            {"op": "set_meta", "node": frame, "key": "icon", "value": "nope"},
        ]}),
    )
    .await;
    assert_eq!(data(&r)["created"].as_array().unwrap().len(), 1);
    // Nor when the layer becomes an icon in the same call.
    for ops in [
        json!([{"op": "set_meta", "node": frame, "key": "shape", "value": "icon"},
               {"op": "set_meta", "node": frame, "key": "icon", "value": "nope"}]),
        json!([{"op": "create", "kind": "VectorPath", "parent": page, "client_id": "v", "meta": {}},
               {"op": "set_meta", "node": "$v", "key": "icon", "value": "nope"},
               {"op": "set_meta", "node": "$v", "key": "shape", "value": "icon"}]),
    ] {
        let r = tool(&mut w, "write_scene_ops", json!({"ops": ops})).await;
        assert_eq!(code(&r), "UNKNOWN_ICON");
    }
}
