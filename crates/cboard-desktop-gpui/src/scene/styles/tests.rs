use super::StyleAction;
use crate::scene::{DesignScene, SceneNode};
use cboard_core::{scene::SceneOp, style::StyleSlot};
use serde_json::{json, Value};

fn scene() -> DesignScene {
    let node = |id: &str, kind: &str, meta: Value| SceneNode {
        id: id.into(),
        kind: kind.into(),
        parent: Some("root".into()),
        position: 0,
        title: String::new(),
        text: String::new(),
        meta,
    };
    DesignScene::from_nodes(
        "root",
        false,
        &[
            node("a", "VectorPath", json!({"fill": "blue"})),
            node("b", "VectorPath", json!({})),
        ],
    )
}

fn ops(v: Value) -> Vec<SceneOp> {
    serde_json::from_value(v).unwrap()
}

#[test]
fn a_new_style_stores_the_layer_colour_as_hex_and_refuses_what_it_cannot_store() {
    let s = scene();
    let new = |id, name: &str| s.style_ops(id, StyleSlot::Fill, &StyleAction::New(name.into()));
    assert_eq!(
        new("a", " Sky ").unwrap(),
        ops(json!([
            {"op":"set_style","name":"Sky","value":"#3b82f6"},
            {"op":"set_meta","node":"a","key":"fill","value":"#3b82f6"},
            {"op":"set_meta","node":"a","key":"fill_style",
             "value":{"name":"Sky","value":"#3b82f6"}},
        ]))
    );
    assert!(new("b", "Sky").unwrap_err().contains("colour"));
    assert!(new("a", " ").is_err());
    let taken = s.apply_ops(&new("a", "Sky").unwrap(), &[]);
    let again = taken.style_ops("a", StyleSlot::Fill, &StyleAction::New("Sky".into()));
    assert!(again.unwrap_err().contains("already"));
}

#[test]
fn the_local_scene_follows_styles_as_the_server_does() {
    let linked = scene().apply_ops(
        &ops(json!([
            {"op":"set_style","name":"s","value":"#111111"},
            {"op":"apply_style","node":"a","slot":"fill","name":"s"},
            {"op":"apply_style","node":"b","slot":"stroke","name":"s"},
            {"op":"set_style","name":"s","value":"#222222"},
        ])),
        &[],
    );
    let meta = |s: &DesignScene, id: &str| s.get(id).unwrap().node.meta.clone();
    assert_eq!(meta(&linked, "a")["fill"], "#222222");
    assert_eq!(meta(&linked, "b")["stroke"], "#222222");
    let renamed = linked.apply_ops(
        &ops(json!([{"op":"rename_style","name":"s","to":"r"}])),
        &[],
    );
    assert_eq!(renamed.linked_style("a", StyleSlot::Fill), Some("r"));
    // Deleted, then the name taken by another colour: the layer keeps its own.
    let reused = renamed.apply_ops(
        &ops(json!([
            {"op":"delete_style","name":"r"},
            {"op":"set_style","name":"r","value":"#333333"},
        ])),
        &[],
    );
    assert_eq!(meta(&reused, "a")["fill"], "#222222");
    assert_eq!(reused.linked_style("a", StyleSlot::Fill), None);
}

#[test]
fn a_size_put_back_as_another_kind_of_number_keeps_its_layers() {
    let s = scene().apply_ops(
        &ops(json!([
            {"op":"set_meta","node":"a","key":"font_size","value":24},
            {"op":"set_meta","node":"a","key":"text_style",
             "value":{"name":"s","value":{"font_size":24}}},
            {"op":"set_style","name":"s","value":{"font_size":24.0}},
        ])),
        &[],
    );
    assert_eq!(s.linked_style("a", StyleSlot::Text), Some("s"));
}
