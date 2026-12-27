use super::styles_of;
use crate::scene::{apply_ops, design_tokens, node_json, prepare_doc};
use cboard_core::scene::{SceneError, SceneOp};
use loro::{ExportMode, LoroDoc};
use serde_json::{json, Value};

fn doc(peer: u64) -> LoroDoc {
    let d = LoroDoc::new();
    d.set_peer_id(peer).unwrap();
    prepare_doc(&d);
    d
}

fn run(d: &LoroDoc, ops: Value) -> Result<Vec<String>, SceneError> {
    let ops: Vec<SceneOp> = serde_json::from_value(ops).unwrap();
    Ok(apply_ops(d, &ops)?.into_iter().map(|c| c.node_id).collect())
}

/// Two pages, one rectangle on each, and a text layer on the first.
fn pages(d: &LoroDoc) -> (String, String, String) {
    let ids = run(
        d,
        json!([
            {"op":"create","kind":"SpatialCanvas","client_id":"p1"},
            {"op":"create","kind":"SpatialCanvas","client_id":"p2"},
            {"op":"create","kind":"VectorPath","parent":"$p1","client_id":"a"},
            {"op":"create","kind":"VectorPath","parent":"$p2","client_id":"b"},
            {"op":"create","kind":"TextNode","parent":"$p1","client_id":"t","text":"hi"},
        ]),
    )
    .unwrap();
    (ids[2].clone(), ids[3].clone(), ids[4].clone())
}

fn meta(d: &LoroDoc, id: &str) -> Value {
    node_json(d, id).unwrap()["meta"].clone()
}

#[test]
fn editing_a_style_changes_every_linked_layer_on_every_page() {
    let d = doc(1);
    let (a, b, t) = pages(&d);
    run(
        &d,
        json!([
            {"op":"set_style","name":" Brand ","value":"#111111"},
            {"op":"set_style","name":"Title","value":{"font_size":24}},
            {"op":"apply_style","node":a,"slot":"fill","name":"Brand"},
            {"op":"apply_style","node":b,"slot":"stroke","name":"Brand"},
            {"op":"apply_style","node":t,"slot":"text","name":"Title"},
        ]),
    )
    .unwrap();
    assert_eq!(
        meta(&d, &a),
        json!({"kind":"VectorPath","fill":"#111111",
            "fill_style":{"name":"Brand","value":"#111111"}})
    );
    assert_eq!(meta(&d, &t)["font_size"], 24);
    run(
        &d,
        json!([
            {"op":"set_style","name":"Brand","value":"#222222"},
            {"op":"set_style","name":"Title","value":{"font_size":32}},
        ]),
    )
    .unwrap();
    assert_eq!(meta(&d, &a)["fill"], "#222222");
    assert_eq!(meta(&d, &a)["fill_style"]["value"], "#222222");
    assert_eq!(meta(&d, &b)["stroke"], "#222222");
    assert_eq!(meta(&d, &t)["font_size"], 32);
    assert_eq!(meta(&d, &t)["text_style"]["value"], json!({"font_size":32}));
    assert_eq!(styles_of(&d)["Brand"], "#222222");
    assert_eq!(
        design_tokens(&d)["default"]["Brand"]["value"],
        json!("#222222")
    );
}

#[test]
fn a_value_set_directly_detaches_and_a_link_key_set_to_null_does_too() {
    let d = doc(1);
    let (a, b, _) = pages(&d);
    run(
        &d,
        json!([
            {"op":"set_style","name":"Brand","value":"#111111"},
            {"op":"apply_style","node":a,"slot":"fill","name":"Brand"},
            {"op":"apply_style","node":b,"slot":"fill","name":"Brand"},
            {"op":"set_meta","node":a,"key":"fill","value":"#999999"},
            {"op":"set_meta","node":b,"key":"fill_style","value":null},
            {"op":"set_style","name":"Brand","value":"#222222"},
        ]),
    )
    .unwrap();
    assert_eq!(meta(&d, &a)["fill"], "#999999");
    assert_eq!(meta(&d, &b)["fill"], "#111111");
}

#[test]
fn rename_keeps_the_layers_linked_and_delete_leaves_their_last_values() {
    let d = doc(1);
    let (a, b, _) = pages(&d);
    run(
        &d,
        json!([
            {"op":"set_style","name":"Brand","value":"#111111"},
            {"op":"apply_style","node":a,"slot":"fill","name":"Brand"},
            {"op":"rename_style","name":"Brand","to":"Accent"},
            {"op":"apply_style","node":b,"slot":"fill","name":"Accent"},
            {"op":"set_style","name":"Accent","value":"#222222"},
        ]),
    )
    .unwrap();
    assert_eq!(meta(&d, &a)["fill_style"]["name"], "Accent");
    assert_eq!(meta(&d, &a)["fill"], "#222222");
    assert_eq!(meta(&d, &b)["fill"], "#222222");
    assert!(!styles_of(&d).contains_key("Brand"));
    run(&d, json!([{"op":"delete_style","name":"Accent"}])).unwrap();
    assert!(styles_of(&d).is_empty());
    assert_eq!(meta(&d, &a)["fill"], "#222222");
}

#[test]
fn a_new_style_with_an_old_name_does_not_recolour_layers_of_the_deleted_one() {
    let d = doc(1);
    let (a, b, _) = pages(&d);
    run(
        &d,
        json!([
            {"op":"set_style","name":"Brand","value":"#111111"},
            {"op":"apply_style","node":a,"slot":"fill","name":"Brand"},
            {"op":"delete_style","name":"Brand"},
            {"op":"set_style","name":"Brand","value":"#222222"},
            {"op":"set_style","name":"Brand","value":"#333333"},
        ]),
    )
    .unwrap();
    assert_eq!(meta(&d, &a)["fill"], "#111111");
    assert_eq!(meta(&d, &a)["fill_style"], Value::Null);
    // Putting back the same value (an undone delete) finds its layers again.
    run(
        &d,
        json!([
            {"op":"apply_style","node":b,"slot":"fill","name":"Brand"},
            {"op":"delete_style","name":"Brand"},
            {"op":"set_style","name":"Brand","value":"#333333"},
            {"op":"set_style","name":"Brand","value":"#444444"},
        ]),
    )
    .unwrap();
    assert_eq!(meta(&d, &b)["fill"], "#444444");
}

#[test]
fn a_layer_created_or_written_with_a_stale_live_link_takes_the_current_value() {
    let d = doc(1);
    let (a, ..) = pages(&d);
    run(
        &d,
        json!([{"op":"set_style","name":"Brand","value":"#222222"}]),
    )
    .unwrap();
    run(
        &d,
        json!([
            {"op":"set_meta","node":a,"key":"fill","value":"#111111"},
            {"op":"set_meta","node":a,"key":"fill_style",
             "value":{"name":"Brand","value":"#111111"}},
        ]),
    )
    .unwrap();
    assert_eq!(meta(&d, &a)["fill"], "#222222");
    assert_eq!(meta(&d, &a)["fill_style"]["value"], "#222222");
}

#[test]
fn bad_style_operations_fail_with_typed_errors() {
    let d = doc(1);
    let (a, _, t) = pages(&d);
    run(
        &d,
        json!([
            {"op":"set_style","name":"Brand","value":"#111111"},
            {"op":"set_style","name":"Title","value":{"font_size":24}},
        ]),
    )
    .unwrap();
    for (op, code) in [
        (
            json!({"op":"set_style","name":" ","value":"#111111"}),
            "INVALID_STYLE",
        ),
        (
            json!({"op":"set_style","name":"x","value":"red"}),
            "INVALID_STYLE",
        ),
        (
            json!({"op":"set_style","name":"Brand","value":{"font_size":9}}),
            "INVALID_STYLE",
        ),
        (
            json!({"op":"rename_style","name":"Brand","to":"Title"}),
            "INVALID_STYLE",
        ),
        (
            json!({"op":"rename_style","name":"none","to":"x"}),
            "STYLE_NOT_FOUND",
        ),
        (
            json!({"op":"delete_style","name":"none"}),
            "STYLE_NOT_FOUND",
        ),
        (
            json!({"op":"apply_style","node":a,"slot":"fill","name":"none"}),
            "STYLE_NOT_FOUND",
        ),
        (
            json!({"op":"apply_style","node":a,"slot":"fill","name":"Title"}),
            "INVALID_STYLE",
        ),
        (
            json!({"op":"apply_style","node":a,"slot":"text","name":"Title"}),
            "INVALID_STYLE",
        ),
        (
            json!({"op":"apply_style","node":t,"slot":"text","name":"Brand"}),
            "INVALID_STYLE",
        ),
    ] {
        assert_eq!(run(&d, json!([op])).unwrap_err().code(), code, "{op}");
    }
}

#[test]
fn the_number_of_styles_is_limited() {
    let d = doc(1);
    let ops: Vec<Value> = (0..200)
        .map(|i| json!({"op":"set_style","name":format!("s{i}"),"value":"#111111"}))
        .collect();
    run(&d, Value::Array(ops)).unwrap();
    let e = run(
        &d,
        json!([{"op":"set_style","name":"one more","value":"#111111"}]),
    )
    .unwrap_err();
    assert_eq!(e.code(), "INVALID_STYLE");
    run(
        &d,
        json!([{"op":"set_style","name":"s1","value":"#222222"}]),
    )
    .unwrap();
}

#[test]
fn an_alias_keeps_resolving_after_its_target_is_renamed() {
    let d = doc(1);
    run(
        &d,
        json!([{"op":"set_style","name":"Brand","value":"#111111"}]),
    )
    .unwrap();
    let default = d
        .get_map(crate::scene::TOKENS)
        .ensure_mergeable_map("default")
        .unwrap();
    default
        .insert(
            "Link",
            crate::scene::json_to_loro(&json!({"$alias":"Brand"})),
        )
        .unwrap();
    d.commit();
    run(
        &d,
        json!([{"op":"rename_style","name":"Brand","to":"Accent"}]),
    )
    .unwrap();
    assert_eq!(styles_of(&d)["Link"], "#111111");
}

#[test]
fn styles_first_made_on_two_computers_are_both_kept() {
    let (a, b) = (doc(1), doc(2));
    run(&a, json!([{"op":"set_style","name":"A","value":"#111111"}])).unwrap();
    run(&b, json!([{"op":"set_style","name":"B","value":"#222222"}])).unwrap();
    a.import(&b.export(ExportMode::all_updates()).unwrap())
        .unwrap();
    assert_eq!(styles_of(&a).len(), 2);
    assert!(crate::scene::only_scene_roots(&a));
}

#[test]
fn an_edit_reaches_thousands_of_layers_from_one_operation() {
    let d = doc(1);
    let ids = run(
        &d,
        json!([{"op":"create","kind":"SpatialCanvas","client_id":"p"}]),
    )
    .unwrap();
    run(
        &d,
        json!([{"op":"set_style","name":"Brand","value":"#111111"}]),
    )
    .unwrap();
    let mut made = Vec::new();
    for _ in 0..8 {
        let ops: Vec<Value> = (0..500)
            .map(|_| {
                json!({"op":"create","kind":"VectorPath","parent":ids[0],
                    "meta":{"fill":"#111111","fill_style":{"name":"Brand","value":"#111111"}}})
            })
            .collect();
        made.extend(run(&d, Value::Array(ops)).unwrap());
    }
    run(
        &d,
        json!([{"op":"set_style","name":"Brand","value":"#222222"}]),
    )
    .unwrap();
    assert_eq!(made.len(), 4000);
    assert!(made.iter().all(|id| meta(&d, id)["fill"] == "#222222"));
}
