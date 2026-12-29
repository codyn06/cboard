//! `inspect_ui_frame` with `picture` (#420): what the app draws of a node, as a PNG.

mod common;
use axum::{body::Body, http::header};
use base64::Engine as _;
use common::{mcp::*, world::*, *};
use image::{ImageFormat, Rgba, RgbaImage};
use serde_json::{json, Value};
use std::io::Cursor;

async fn world() -> World {
    let mut w = World::new().await;
    let p = w.p.clone();
    set_active(&mut w.app, Some(&p)).await;
    w
}

async fn tool(w: &mut World, name: &str, args: Value) -> Resp {
    rpc(&mut w.app, None, call(name, args)).await
}

/// Writes `ops` and returns the ids of those with a `client_id`.
async fn write(w: &mut World, ops: Value) -> std::collections::HashMap<String, String> {
    let r = tool(w, "write_scene_ops", json!({"ops": ops})).await;
    data(&r)["created"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|c| {
            Some((
                c["client_id"].as_str()?.to_owned(),
                c["node_id"].as_str()?.to_owned(),
            ))
        })
        .collect()
}

fn page() -> Value {
    json!({"op": "create", "kind": "SpatialCanvas", "client_id": "page", "meta": {"surface": "design"}})
}

fn frame(client: &str, w: f64, h: f64) -> Value {
    json!({"op": "create", "kind": "Frame", "parent": "$page", "client_id": client,
           "meta": {"x": 100, "y": 50, "w": w, "h": h, "title": "Card"}})
}

fn rect(parent: &str, client: &str, at: [f64; 4], more: Value) -> Value {
    let mut meta = json!({"x": at[0], "y": at[1], "w": at[2], "h": at[3]});
    meta.as_object_mut()
        .unwrap()
        .extend(more.as_object().unwrap().clone());
    json!({"op": "create", "kind": "VectorPath", "parent": format!("${parent}"),
           "client_id": client, "meta": meta})
}

struct Reply {
    /// The wrapped data of the text item.
    data: Value,
    image: Option<RgbaImage>,
    base64: usize,
}

async fn picture(w: &mut World, node: &str, mode: Option<&str>) -> Reply {
    let mut args = json!({"node_id": node, "picture": true});
    if let Some(mode) = mode {
        args["mode"] = json!(mode);
    }
    let r = tool(w, "inspect_ui_frame", args).await;
    let j = r.json();
    assert!(j["result"]["isError"].is_null(), "{j}");
    let content = j["result"]["content"].as_array().unwrap().clone();
    let text: Value = serde_json::from_str(content[0]["text"].as_str().unwrap()).unwrap();
    let data = if text["truncated"] == true && text.get("data").is_none() {
        text.clone()
    } else {
        text["data"].clone()
    };
    let item = content.get(1);
    if let Some(item) = item {
        assert_eq!(
            (&item["type"], &item["mimeType"]),
            (&json!("image"), &json!("image/png"))
        );
    }
    let base64 = item.map_or(0, |i| i["data"].as_str().unwrap().len());
    let image = item.map(|i| {
        let png = base64::engine::general_purpose::STANDARD
            .decode(i["data"].as_str().unwrap())
            .unwrap();
        image::load_from_memory_with_format(&png, ImageFormat::Png)
            .unwrap()
            .to_rgba8()
    });
    Reply {
        data,
        image,
        base64,
    }
}

fn pixel(reply: &Reply, x: u32, y: u32) -> [u8; 4] {
    reply.image.as_ref().expect("a picture").get_pixel(x, y).0
}

async fn upload(w: &mut World, color: [u8; 4], side: u32) -> String {
    let mut png = Cursor::new(Vec::new());
    RgbaImage::from_pixel(side, side, Rgba(color))
        .write_to(&mut png, ImageFormat::Png)
        .unwrap();
    let p = w.p.clone();
    let mut req = w
        .app
        .request("POST", &format!("/v1/projects/{p}/images"), None);
    *req.body_mut() = Body::from(png.into_inner());
    req.headers_mut().insert(
        header::CONTENT_TYPE,
        "application/octet-stream".parse().unwrap(),
    );
    let r = w.app.send(req).await;
    assert_eq!(r.status, 201);
    r.json()["asset"].as_str().unwrap().to_owned()
}

#[tokio::test]
async fn without_picture_the_reply_is_as_before_and_with_it_a_png_follows() {
    let mut w = world().await;
    let ids = write(
        &mut w,
        json!([
            page(),
            frame("f", 320.0, 200.0),
            rect(
                "f",
                "r",
                [10.0, 10.0, 100.0, 50.0],
                json!({"fill": "#ff0000"})
            )
        ]),
    )
    .await;
    let f = ids["f"].clone();

    let plain = tool(&mut w, "inspect_ui_frame", json!({"node_id": f})).await;
    let off = tool(
        &mut w,
        "inspect_ui_frame",
        json!({"node_id": f, "picture": false}),
    )
    .await;
    assert_eq!(plain.body, off.body);
    let content = plain.json()["result"]["content"].clone();
    assert_eq!(content.as_array().unwrap().len(), 1);
    assert!(data(&plain).get("picture").is_none());

    let reply = picture(&mut w, &f, None).await;
    // Today's data, and the picture's size beside it.
    let mut with = data(&plain);
    with["picture"] = json!({"width": 640, "height": 400});
    assert_eq!(reply.data, with);
    assert_eq!(reply.image.as_ref().unwrap().dimensions(), (640, 400));
    assert_eq!(pixel(&reply, 100, 60), [255, 0, 0, 255], "the rectangle");
    assert_eq!(pixel(&reply, 500, 300), [255, 255, 255, 255], "the frame");
}

#[tokio::test]
async fn it_shows_pictures_copies_styles_and_tokens_and_leaves_hidden_layers_out() {
    let mut w = world().await;
    let asset = upload(&mut w, [10, 200, 30, 255], 8).await;
    let ids = write(
        &mut w,
        json!([
            page(),
            frame("f", 200.0, 100.0),
            {"op": "create", "kind": "ImageNode", "parent": "$f",
             "meta": {"x": 0, "y": 0, "w": 40, "h": 40, "asset": asset}},
            {"op": "set_style", "name": "brand", "value": "#0000ff"},
            {"op": "set_style", "name": "ink", "value": "#111111"},
            rect("f", "s", [50.0, 0.0, 40.0, 40.0], json!({})),
            {"op": "apply_style", "node": "$s", "slot": "fill", "name": "brand"},
            rect("f", "t", [100.0, 0.0, 40.0, 40.0], json!({"fill": {"$token": "ink"}})),
            rect("f", "h", [150.0, 0.0, 40.0, 40.0], json!({"fill": "#ff0000", "hidden": true})),
            {"op": "create", "kind": "ComponentInstance", "parent": "$f",
             "meta": {"component": "Primary button", "x": 0, "y": 50}},
            {"op": "create", "kind": "Group", "parent": "$f", "client_id": "g", "meta": {"x": 150, "y": 50}},
            rect("g", "in", [0.0, 0.0, 40.0, 40.0], json!({"fill": "#ff00ff"})),
        ]),
    )
    .await;
    // Modes other than the default come from other computers.
    let other = loro::LoroDoc::new();
    let tokens = other.get_map("tokens");
    let dark = tokens
        .insert_container("dark", loro::LoroMap::new())
        .unwrap();
    dark.insert("ink", "#eeee00").unwrap();
    other.commit();
    let update = other.export(loro::ExportMode::all_updates()).unwrap();
    let state = w.app.state.clone().unwrap();
    state.scene.import_remote(&w.p, &update).await.unwrap();

    let reply = picture(&mut w, &ids["f"], None).await;
    assert_eq!(
        pixel(&reply, 40, 40),
        [10, 200, 30, 255],
        "the picture file"
    );
    assert_eq!(pixel(&reply, 140, 40), [0, 0, 255, 255], "the shared style");
    assert_eq!(pixel(&reply, 240, 40), [17, 17, 17, 255], "the token");
    assert_eq!(pixel(&reply, 340, 40), [255, 255, 255, 255], "hidden");
    assert_eq!(pixel(&reply, 20, 136), [31, 41, 55, 255], "the copy");
    assert_eq!(pixel(&reply, 340, 140), [255, 0, 255, 255], "in a group");
    let dark = picture(&mut w, &ids["f"], Some("dark")).await;
    assert_eq!(pixel(&dark, 240, 40), [238, 238, 0, 255]);

    // A group and a layer can be asked for by themselves.
    let group = picture(&mut w, &ids["g"], None).await;
    assert_eq!(group.image.as_ref().unwrap().dimensions(), (80, 80));
    let layer = picture(&mut w, &ids["s"], None).await;
    assert_eq!(pixel(&layer, 40, 40), [0, 0, 255, 255]);
    let whole = picture(&mut w, &ids["page"], None).await;
    assert!(whole.image.is_some(), "{}", whole.data);
}

#[tokio::test]
async fn what_cannot_be_drawn_says_why_and_the_call_still_answers() {
    let mut w = world().await;
    let ids = write(
        &mut w,
        json!([
            page(),
            frame("f", 100.0, 100.0),
            rect("f", "r", [0.0, 0.0, 10.0, 10.0], json!({"hidden": true})),
            {"op": "create", "kind": "Frame", "parent": "$page", "client_id": "off",
             "meta": {"x": 0, "y": 0, "w": 50, "h": 50, "hidden": true}},
            rect("off", "under", [0.0, 0.0, 10.0, 10.0], json!({})),
            {"op": "create", "kind": "Group", "parent": "$page", "client_id": "g"},
            {"op": "create", "kind": "SpatialCanvas", "client_id": "bare"},
            rect("page", "flat", [0.0, 0.0, 0.0, 0.0], json!({})),
            {"op": "create", "kind": "VectorPath", "parent": "$page", "client_id": "nowhere"},
        ]),
    )
    .await;
    for (node, reason) in [
        ("r", "it is hidden"),
        ("off", "it is hidden"),
        ("under", "it is hidden"),
        ("nowhere", "it has no size"),
        ("flat", "it is empty"),
        ("g", "it is empty"),
        ("bare", "it is empty"),
    ] {
        let reply = picture(&mut w, &ids[node], None).await;
        assert!(reply.image.is_none(), "{node}");
        assert_eq!(reply.data["picture"]["reason"], reason, "{node}");
        assert_eq!(reply.data["root"], ids[node].as_str());
    }
    let r = tool(
        &mut w,
        "inspect_ui_frame",
        json!({"node_id": "999@999", "picture": true}),
    )
    .await;
    assert_eq!(code(&r), "NODE_NOT_FOUND");
}

#[tokio::test]
async fn a_large_frame_is_scaled_down() {
    let mut w = world().await;
    let ids = write(
        &mut w,
        json!([
            page(),
            frame("f", 100_000.0, 50_000.0),
            rect(
                "f",
                "r",
                [0.0, 0.0, 50_000.0, 50_000.0],
                json!({"fill": "#ff0000"})
            )
        ]),
    )
    .await;
    let reply = picture(&mut w, &ids["f"], None).await;
    let image = reply.image.as_ref().unwrap();
    assert_eq!(image.dimensions(), (1568, 784));
    assert_eq!(pixel(&reply, 100, 100), [255, 0, 0, 255]);
    assert!(reply.base64 <= 1_000_000);
}

#[tokio::test]
async fn a_hostile_scene_is_refused_with_a_reason() {
    let mut w = world().await;
    // Layers painting over each other, text, and copies of a large component.
    let mut ops = vec![page(), frame("over", 1000.0, 1000.0)];
    ops.extend((0..200).map(|i| {
        rect(
            "over",
            &format!("o{i}"),
            [0.0, 0.0, 1000.0, 1000.0],
            json!({}),
        )
    }));
    ops.push(frame("words", 100.0, 100.0));
    ops.extend((0..3).map(|_| {
        json!({"op": "create", "kind": "TextNode", "parent": "$words",
               "meta": {"x": 0, "y": 0, "w": 90, "h": 20}, "text": "a".repeat(80_000)})
    }));
    ops.push(
        json!({"op": "create", "kind": "ComponentMaster", "client_id": "m",
                    "meta": {"x": 0, "y": 0, "w": 10, "h": 10}}),
    );
    ops.push(json!({"op": "create", "kind": "TextNode", "parent": "$m",
                    "meta": {"x": 0, "y": 0, "w": 10, "h": 10}, "text": "b".repeat(90_000)}));
    let ids = write(&mut w, Value::Array(ops)).await;
    let mut ops = vec![
        json!({"op": "create", "kind": "Frame", "parent": ids["page"], "client_id": "copies",
                              "meta": {"x": 0, "y": 0, "w": 100, "h": 100}}),
    ];
    ops.extend((0..100).map(|_| {
        json!({"op": "create", "kind": "ComponentInstance", "parent": "$copies",
               "meta": {"component": ids["m"], "x": 0, "y": 0}})
    }));
    let copies = write(&mut w, Value::Array(ops)).await;
    for node in [&ids["over"], &ids["words"], &copies["copies"]] {
        let reply = picture(&mut w, node, None).await;
        assert!(reply.image.is_none());
        assert_eq!(reply.data["picture"]["reason"], "it is too large to draw");
    }
}

/// Each layer is a sliver, and the painter needs room for all that the sliver cuts off.
#[tokio::test]
async fn a_scene_that_is_costly_outside_its_boxes_is_refused() {
    let mut w = world().await;
    let words = format!("{}{}", "M".repeat(90), "\n.".repeat(12));
    let mut ops = vec![page(), frame("text", 1568.0, 1568.0)];
    ops.extend((0..60).map(|i| {
        json!({"op": "create", "kind": "TextNode", "parent": "$text",
               "meta": {"x": i, "y": 0, "w": 1, "h": 1568, "font_size": 96}, "text": words})
    }));
    ops.push(frame("lines", 1568.0, 1568.0));
    ops.extend((0..120).map(|i| {
        json!({"op": "create", "kind": "VectorPath", "parent": "$lines",
               "meta": {"shape": "icon", "icon": "house", "x": 500 + i, "y": 500, "w": 480, "h": 480,
                        "stroke": "#ff000080", "stroke_width": 64}})
    }));
    let ids = write(&mut w, Value::Array(ops)).await;
    for node in ["text", "lines"] {
        let reply = picture(&mut w, &ids[node], None).await;
        assert!(reply.image.is_none(), "{node}");
        assert_eq!(reply.data["picture"]["reason"], "it is too large to draw");
    }
}

#[tokio::test]
async fn nothing_but_the_projects_own_files_is_read() {
    let mut w = world().await;
    let secret = tempfile::NamedTempFile::with_suffix(".png").unwrap();
    RgbaImage::from_pixel(4, 4, Rgba([255, 0, 0, 255]))
        .save(secret.path())
        .unwrap();
    let path = secret.path().to_string_lossy().into_owned();
    let names = [
        path.as_str(),
        "../../cboard.db",
        "http://127.0.0.1:3847/x.png",
        "data:image/png;base64,AAAA",
        "\"/><image href=\"C:/x.png",
    ];
    let mut ops = vec![page(), frame("f", 100.0, 100.0)];
    ops.extend(names.iter().map(|asset| {
        json!({"op": "create", "kind": "ImageNode", "parent": "$f",
               "meta": {"x": 0, "y": 0, "w": 100, "h": 100, "asset": asset}})
    }));
    let ids = write(&mut w, Value::Array(ops)).await;
    let reply = picture(&mut w, &ids["f"], None).await;
    // The box that stands for a missing picture.
    assert_eq!(pixel(&reply, 100, 100), [226, 232, 240, 255]);
}

#[tokio::test]
async fn several_pictures_asked_at_once_all_arrive() {
    let mut w = world().await;
    let ids = write(&mut w, json!([page(), frame("f", 400.0, 300.0)])).await;
    let args = json!({"node_id": ids["f"], "picture": true});
    let requests: Vec<_> = (0..6)
        .map(|_| {
            let router = w.app.router.clone();
            let body = call("inspect_ui_frame", args.clone()).to_string();
            tokio::spawn(async move {
                use tower::ServiceExt as _;
                let request = axum::http::Request::builder()
                    .method("POST")
                    .uri("/mcp")
                    .header(header::HOST, HOST)
                    .header(header::ACCEPT, "application/json, text/event-stream")
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(body))
                    .unwrap();
                let response = router.oneshot(request).await.unwrap();
                axum::body::to_bytes(response.into_body(), usize::MAX)
                    .await
                    .unwrap()
            })
        })
        .collect();
    for request in requests {
        let body: Value = serde_json::from_slice(&request.await.unwrap()).unwrap();
        assert_eq!(body["result"]["content"][1]["mimeType"], "image/png");
    }
}
