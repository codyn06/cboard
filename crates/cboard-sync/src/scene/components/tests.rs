use super::super::{apply_ops, node_json, SCENE_TREE};
use cboard_core::scene::{SceneError, SceneOp};
use loro::LoroDoc;
use serde_json::{json, Value};

fn run(doc: &LoroDoc, ops: Value) -> Result<Vec<String>, SceneError> {
    let ops: Vec<SceneOp> = serde_json::from_value(ops).unwrap();
    // As the store does: a refused batch leaves nothing behind.
    let fork = doc.fork();
    super::super::prepare_doc(&fork);
    apply_ops(&fork, &ops)?;
    let update = fork
        .export(loro::ExportMode::updates(&doc.oplog_vv()))
        .unwrap();
    let before: std::collections::HashSet<_> =
        doc.get_tree(SCENE_TREE).nodes().into_iter().collect();
    doc.import(&update).unwrap();
    Ok(doc
        .get_tree(SCENE_TREE)
        .nodes()
        .into_iter()
        .filter(|n| !before.contains(n))
        .map(|n| n.to_string())
        .collect())
}

/// A page with mains `a` and `b`; returns their ids after the page's.
fn page() -> (LoroDoc, String, String, String) {
    let doc = LoroDoc::new();
    super::super::prepare_doc(&doc);
    let made = apply_ops(
        &doc,
        &serde_json::from_value::<Vec<SceneOp>>(json!([
            {"op": "create", "kind": "SpatialCanvas", "client_id": "p", "meta": {"surface": "design"}},
            {"op": "create", "kind": "ComponentMaster", "parent": "$p", "meta": {"title": "A"}},
            {"op": "create", "kind": "ComponentMaster", "parent": "$p", "meta": {"title": "B"}},
        ]))
        .unwrap(),
    )
    .unwrap();
    let id = |i: usize| made[i].node_id.clone();
    let (p, a, b) = (id(0), id(1), id(2));
    (doc, p, a, b)
}

fn copy(parent: &str, of: &str) -> Value {
    json!({"op": "create", "kind": "ComponentInstance", "parent": parent, "meta": {"component": of}})
}

fn meta(doc: &LoroDoc, id: &str) -> Value {
    node_json(doc, id).unwrap()["meta"].clone()
}

fn mains_titled(doc: &LoroDoc, title: &str) -> Vec<Value> {
    doc.get_tree(SCENE_TREE)
        .nodes()
        .into_iter()
        .filter_map(|n| node_json(doc, &n.to_string()).ok())
        .filter(|n| n["kind"] == "ComponentMaster" && n["meta"]["title"] == title)
        .collect()
}

#[test]
fn a_component_cannot_be_put_inside_itself() {
    let (doc, p, a, b) = page();
    let refused = |ops: Value| assert_eq!(run(&doc, ops).unwrap_err().code(), "COMPONENT_LOOP");
    refused(json!([copy(&a, &a)]));
    // In one call, through another component.
    refused(json!([copy(&a, &b), copy(&b, &a)]));
    run(&doc, json!([copy(&a, &b)])).unwrap();
    refused(json!([copy(&b, &a)]));
    let free = run(&doc, json!([copy(&p, &a)])).unwrap().remove(0);
    refused(json!([{"op": "move", "node": free, "parent": b}]));
    let inner = run(&doc, json!([copy(&b, &b)]));
    assert_eq!(inner.unwrap_err().code(), "COMPONENT_LOOP");
    // Retargeting a copy that sits inside a main.
    let c = run(
        &doc,
        json!([{"op": "create", "kind": "ComponentMaster", "parent": p}]),
    )
    .unwrap()
    .remove(0);
    let inside = run(&doc, json!([copy(&b, &c)])).unwrap().remove(0);
    refused(json!([{"op": "set_meta", "node": inside, "key": "component", "value": a}]));
    // A frame carrying a copy, moved into the main.
    let frame = run(
        &doc,
        json!([
            {"op": "create", "kind": "Frame", "parent": p, "client_id": "f"},
            copy("$f", &a),
        ]),
    )
    .unwrap();
    let frame = frame
        .into_iter()
        .find(|id| node_json(&doc, id).unwrap()["kind"] == "Frame")
        .unwrap();
    refused(json!([{"op": "move", "node": frame, "parent": b}]));
}

#[test]
fn deleting_a_main_or_what_holds_it_keeps_it_for_its_copies() {
    let (doc, p, a, b) = page();
    run(
        &doc,
        json!([
            {"op": "create", "kind": "VectorPath", "parent": a},
            {"op": "create", "kind": "VectorPath", "parent": b},
            copy(&p, &a),
            copy(&p, &b),
        ]),
    )
    .unwrap();
    run(&doc, json!([{"op": "delete", "node": a}])).unwrap();
    let kept = node_json(&doc, &a).unwrap();
    assert_eq!(kept["parent"], Value::Null);
    assert_eq!(kept["meta"]["component_deleted"], true);
    assert_eq!(kept["children"].as_array().unwrap().len(), 1);
    // The page around the other main goes; the main stays.
    run(&doc, json!([{"op": "delete", "node": p}])).unwrap();
    assert_eq!(
        node_json(&doc, &b).unwrap()["meta"]["component_deleted"],
        true
    );
    assert!(node_json(&doc, &p).is_err());
    // Deleting it again changes nothing.
    run(&doc, json!([{"op": "delete", "node": b}])).unwrap();
    assert!(node_json(&doc, &b).is_ok());
}

#[test]
fn an_empty_main_with_no_copies_is_really_deleted() {
    let (doc, _, a, _) = page();
    run(&doc, json!([{"op": "delete", "node": a}])).unwrap();
    assert!(node_json(&doc, &a).is_err());
}

#[test]
fn a_copy_names_its_main_by_id_name_or_kit_item() {
    let (doc, p, a, _) = page();
    let by_name = run(&doc, json!([copy(&p, "a")])).unwrap().remove(0);
    assert_eq!(meta(&doc, &by_name)["component"], a.as_str());
    let both = run(
        &doc,
        json!([
            {"op": "create", "kind": "ComponentMaster", "parent": p, "client_id": "m"},
            copy(&p, "$m"),
        ]),
    )
    .unwrap();
    assert_eq!(both.len(), 2);

    let placed = run(&doc, json!([copy(&p, "Primary button")])).unwrap();
    assert_eq!(mains_titled(&doc, "Primary button").len(), 1);
    let main = mains_titled(&doc, "Primary button").remove(0);
    assert_eq!(main["parent"], Value::Null);
    assert_eq!(main["meta"]["kit"], "primary-button");
    assert_eq!(main["children"].as_array().unwrap().len(), 2);
    assert!(placed.len() > 1);
    let again = run(&doc, json!([copy(&p, "kit:primary-button")])).unwrap();
    assert_eq!(again.len(), 1);
    assert_eq!(meta(&doc, &again[0])["component"], main["id"]);

    run(
        &doc,
        json!([{"op": "create", "kind": "ComponentMaster", "parent": p, "meta": {"title": "A"}}]),
    )
    .unwrap();
    let err = run(&doc, json!([copy(&p, "A")])).unwrap_err().to_string();
    assert!(err.contains("several") && err.contains(&a), "{err}");
    for bad in [json!("nothing here"), json!("999@999"), json!(p), json!(7)] {
        let op = json!({"op": "create", "kind": "ComponentInstance", "parent": p, "meta": {"component": bad}});
        assert_eq!(
            run(&doc, json!([op])).unwrap_err().code(),
            "INVALID_META",
            "{bad}"
        );
    }
    // A main that was deleted for good may still be named: undo brings such copies back.
    run(&doc, json!([{"op": "delete", "node": a}])).unwrap();
    run(&doc, json!([copy(&p, &a)])).unwrap();
}

#[test]
fn overrides_are_checked_and_live_only_on_copies() {
    let (doc, p, a, _) = page();
    let c = run(&doc, json!([copy(&p, &a)])).unwrap().remove(0);
    let key = "override:100000@18446744073709551615/200000@18446744073709551615:text";
    let set = |node: &str, key: &str, value: Value| {
        run(
            &doc,
            json!([{"op": "set_meta", "node": node, "key": key, "value": value}]),
        )
    };
    set(&c, key, json!("Save")).unwrap();
    assert_eq!(meta(&doc, &c)[key], "Save");
    set(&c, key, Value::Null).unwrap();
    assert!(meta(&doc, &c).get(key).is_none());
    assert_eq!(
        set(&c, "override:1@1:hidden", json!("no"))
            .unwrap_err()
            .code(),
        "INVALID_META"
    );
    assert_eq!(set(&a, key, json!("x")).unwrap_err().code(), "INVALID_META");
    assert_eq!(
        set(&c, &"k".repeat(65), json!("x")).unwrap_err().code(),
        "INVALID_META"
    );
    let create = json!({"op": "create", "kind": "ComponentInstance", "parent": p,
        "meta": {"component": a, "override:1@1:fill": 5}});
    assert_eq!(
        run(&doc, json!([create])).unwrap_err().code(),
        "INVALID_META"
    );
}
