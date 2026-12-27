use super::super::{DesignScene, SceneNode, SceneResponse};
use super::*;
use cboard_core::component::{CopyState, COMPONENT};
use cboard_core::undo::{SceneSnapshot, UndoHistory};
use serde_json::{json, Value};

fn node(id: &str, kind: &str, parent: Option<&str>, position: i64, meta: Value) -> SceneNode {
    SceneNode {
        id: id.into(),
        kind: kind.into(),
        parent: parent.map(str::to_owned),
        position,
        title: meta["title"].as_str().unwrap_or_default().into(),
        text: String::new(),
        meta,
    }
}

fn at(x: f64, y: f64, w: f64, h: f64) -> Value {
    json!({"x": x, "y": y, "w": w, "h": h})
}

/// On page `page`: main `1@1` "Chip" (a rectangle `2@1` and a text `3@1`) at (0, 0) and a copy
/// `5@1` of it at (200, 100). Main `6@1` lies off the page.
fn nodes() -> Vec<SceneNode> {
    let mut label = node("3@1", "TextNode", Some("1@1"), 1, at(5.0, 5.0, 30.0, 10.0));
    label.text = "Hi".into();
    vec![
        node(
            "1@1",
            "ComponentMaster",
            Some("page"),
            0,
            json!({"title": "Chip", "x": 0, "y": 0, "w": 40, "h": 20}),
        ),
        node(
            "2@1",
            "VectorPath",
            Some("1@1"),
            0,
            at(0.0, 0.0, 40.0, 20.0),
        ),
        label,
        node(
            "5@1",
            "ComponentInstance",
            Some("page"),
            1,
            json!({"component": "1@1", "x": 200, "y": 100}),
        ),
        node(
            "6@1",
            "ComponentMaster",
            None,
            0,
            json!({"title": "Badge", "kit": "badge", "w": 64, "h": 22}),
        ),
    ]
}

fn scene() -> DesignScene {
    DesignScene::from_nodes("page", false, &nodes())
}

fn ids(s: &DesignScene) -> Vec<&str> {
    s.layers().iter().map(|l| l.node.id.as_str()).collect()
}

fn world(s: &DesignScene, id: &str) -> Aabb {
    s.get(id).unwrap().world.unwrap()
}

fn set(node: &str, key: &str, value: Value) -> SceneOp {
    SceneOp::SetMeta {
        node: node.into(),
        key: key.into(),
        value,
    }
}

fn sel(ids: &[&str]) -> Vec<String> {
    ids.iter().map(|s| (*s).to_owned()).collect()
}

#[test]
fn a_copy_shows_the_layers_of_its_main_and_follows_edits_to_it() {
    let s = scene();
    assert_eq!(ids(&s), ["1@1", "2@1", "3@1", "5@1", "5@1/2@1", "5@1/3@1"]);
    assert_eq!(world(&s, "5@1"), Aabb::from_xywh(200.0, 100.0, 40.0, 20.0));
    assert_eq!(
        world(&s, "5@1/3@1"),
        Aabb::from_xywh(205.0, 105.0, 30.0, 10.0)
    );
    assert_eq!(s.get("5@1").unwrap().label(), "Copy · Chip");
    assert_eq!(s.get("1@1").unwrap().label(), "Component · Chip");
    let next = s.apply_ops(&[set("2@1", "fill", json!("#ff0000"))], &[]);
    assert_eq!(next.get("5@1/2@1").unwrap().node.meta["fill"], "#ff0000");
}

#[test]
fn the_reply_keeps_mains_from_elsewhere_and_a_missing_one_leaves_a_box() {
    let reply: SceneResponse = serde_json::from_value(json!({
        "nodes": [{"id": "5@1", "kind": "ComponentInstance", "parent": "page", "meta": {"component": "7@1", "x": 1, "y": 2}},
                  {"id": "8@1", "kind": "ComponentInstance", "parent": "page", "position": 1, "meta": {"component": "9@9", "x": 1, "y": 2}}],
        "component_nodes": [{"id": "7@1", "kind": "ComponentMaster", "meta": {"title": "Far", "w": 10, "h": 10}}],
    }))
    .unwrap();
    let s = DesignScene::new(&reply, "page");
    assert_eq!(s.get("5@1").unwrap().name(), "Far");
    assert_eq!(world(&s, "5@1").width(), 10.0);
    let gone = s.get("8@1").unwrap();
    assert_eq!(
        gone.copy.as_ref().map(|c| c.state),
        Some(CopyState::Missing)
    );
    assert_eq!(gone.name(), "Missing component");
    assert_eq!(world(&s, "8@1").width(), 160.0);
}

#[test]
fn a_press_takes_the_copy_and_a_second_goes_inside() {
    let s = scene();
    assert_eq!(s.selection_target("5@1/3@1", &[]), "5@1");
    assert_eq!(s.enter_group("5@1", "5@1/3@1").as_deref(), Some("5@1/3@1"));
    assert_eq!(
        s.at_selection_level(sel(&["5@1", "5@1/2@1", "5@1/3@1"]), &[]),
        sel(&["5@1"])
    );
    assert!(s.is_pickable("5@1"));
    assert!(!s.is_pickable("5@1/3@1"));
    assert!(s
        .move_selection_ops(&s.pickable(&sel(&["5@1/3@1"])), 5.0, 5.0)
        .is_empty());
}

#[test]
fn edits_inside_a_copy_become_overrides_and_reset_removes_them() {
    let s = scene();
    let ops = s.component_ops(vec![
        set("5@1/3@1", "fill", json!("#00ff00")),
        SceneOp::EditText {
            node: "5@1/3@1".into(),
            pos: 2,
            delete: 0,
            insert: "!".into(),
        },
        set("5@1/3@1", "x", json!(9)),
        SceneOp::Delete {
            node: "5@1/2@1".into(),
        },
    ]);
    assert_eq!(
        ops,
        [
            set("5@1", "override:3@1:fill", json!("#00ff00")),
            set("5@1", "override:3@1:text", json!("Hi!")),
        ]
    );
    let next = s.apply_ops(&ops, &[]);
    assert_eq!(next.get("5@1/3@1").unwrap().node.text, "Hi!");
    assert_eq!(next.get("3@1").unwrap().node.text, "Hi");
    let hide = next.component_ops(next.flag_ops(&sel(&["5@1/2@1"]), crate::scene::Flag::Hidden));
    assert_eq!(hide, [set("5@1", "override:2@1:hidden", json!(true))]);
    let hidden = next.apply_ops(&hide, &[]);
    assert!(hidden.get("5@1/2@1").unwrap().hidden);
    assert_eq!(
        hidden.reset_ops(&sel(&["5@1/3@1"])),
        [
            set("5@1", "override:3@1:fill", Value::Null),
            set("5@1", "override:3@1:text", Value::Null),
        ]
    );
    assert_eq!(hidden.reset_ops(&sel(&["5@1"])).len(), 3);
}

#[test]
fn deleting_a_main_takes_it_off_the_page_and_undo_brings_it_back() {
    let s = scene();
    let ops = s.component_ops(s.delete_selection_ops(&sel(&["1@1"])));
    assert_eq!(
        ops,
        [
            SceneOp::Move {
                node: "1@1".into(),
                parent: None,
                index: None
            },
            set("1@1", "component_deleted", json!(true)),
        ]
    );
    let mut history = UndoHistory::default();
    let pending = history.capture(&s, &ops).unwrap();
    history.record(pending, &[]).unwrap();
    let after = s.apply_ops(&ops, &[]);
    assert_eq!(ids(&after), ["5@1", "5@1/2@1", "5@1/3@1"]);
    assert!(after.components().iter().all(|c| c.title != "Chip"));
    let back = history.undo(&after).unwrap().unwrap();
    let again = after.apply_ops(&back.ops, &[]);
    assert!(again.get("1@1").is_some(), "{:?}", back.ops);
    assert!(again
        .get("1@1")
        .unwrap()
        .node
        .meta
        .get("component_deleted")
        .is_none());
}

#[test]
fn undo_and_copy_never_see_the_layers_inside_a_copy() {
    let s = scene();
    assert!(SceneSnapshot::children(&s, Some("5@1")).is_empty());
    assert!(s.node("5@1/3@1").is_none());
    assert_eq!(s.copy_layers(&sel(&["5@1"])).len(), 1);
    assert!(s.copy_layers(&sel(&["5@1/3@1"])).is_empty());
    let paste = s.paste_ops(&s.copy_layers(&sel(&["5@1"])), 10.0, || "c".into());
    let SceneOp::Create { meta, .. } = &paste[0] else {
        panic!("{paste:?}")
    };
    assert_eq!(meta[COMPONENT], "1@1");
    assert!(!meta.contains_key("title"));
}

#[test]
fn a_resized_copy_stores_both_sides() {
    let s = scene();
    let layer = s.get("5@1").unwrap().clone();
    let ops = s.field_ops(&layer, "w", "80").unwrap();
    assert_eq!(
        ops,
        [set("5@1", "w", json!(80.0)), set("5@1", "h", json!(20.0))]
    );
    let next = s.apply_ops(&ops, &[]);
    assert_eq!(world(&next, "5@1/2@1").width(), 80.0);
    assert_eq!(
        s.scaled_copy("5@1", Aabb::from_xywh(200.0, 100.0, 80.0, 40.0))[0].1,
        Aabb::from_xywh(200.0, 100.0, 80.0, 40.0)
    );
}

#[test]
fn a_selection_becomes_a_component_where_one_may_sit() {
    let page = vec![
        node(
            "a",
            "VectorPath",
            Some("page"),
            0,
            at(10.0, 10.0, 20.0, 20.0),
        ),
        node("g", "Group", Some("page"), 1, json!({"x": 0, "y": 0})),
        node("b", "VectorPath", Some("g"), 0, at(50.0, 50.0, 20.0, 20.0)),
    ];
    let s = DesignScene::from_nodes("page", false, &page);
    let ops = s.create_component_ops(&sel(&["a"]), "m").unwrap();
    let SceneOp::Create { kind, meta, .. } = &ops[0] else {
        panic!("{ops:?}")
    };
    assert_eq!(*kind, SceneNodeKind::ComponentMaster);
    assert_eq!(meta["title"], "Component 1");
    assert!(ops
        .iter()
        .any(|o| matches!(o, SceneOp::Move { node, .. } if node == "a")));
    assert_eq!(
        s.create_component_ops(&sel(&["b"]), "m"),
        Err(ComponentRefusal::Placement)
    );
    assert_eq!(
        s.create_component_ops(&[], "m"),
        Err(ComponentRefusal::Nothing)
    );
    assert_eq!(
        scene().create_component_ops(&sel(&["1@1"]), "m"),
        Err(ComponentRefusal::AlreadyMain)
    );
    assert_eq!(
        scene().create_component_ops(&sel(&["5@1/2@1"]), "m"),
        Err(ComponentRefusal::Nothing)
    );
}

#[test]
fn detaching_makes_ordinary_layers_that_look_the_same() {
    let s = scene().apply_ops(&[set("5@1", "override:3@1:text", json!("Yo"))], &[]);
    let mut n = 0;
    let ops = s.detach_ops(&sel(&["5@1"]), || {
        n += 1;
        format!("d{n}")
    });
    assert_eq!(ops.len(), 4);
    let next = s.apply_ops(&ops, &[]);
    let group = next.get("local-tmp-0@0").unwrap();
    assert_eq!(group.kind, Some(SceneNodeKind::Group));
    assert_eq!(group.name(), "Chip");
    assert_eq!(
        world(&next, "local-tmp-0@0"),
        Aabb::from_xywh(200.0, 100.0, 40.0, 20.0)
    );
    assert_eq!(next.get("local-tmp-2@0").unwrap().node.text, "Yo");
    assert!(next.get("5@1").is_none());
}

#[test]
fn a_placed_kit_item_shows_at_once_and_is_listed() {
    let s = scene();
    let ops = s.place_ops("kit:primary-button", Point::new(300.0, 300.0), "p");
    let next = s.apply_ops(&ops, &[]);
    let copy = next.get("local-tmp-0@0").unwrap();
    assert_eq!(copy.name(), "Primary button");
    assert_eq!(
        world(&next, "local-tmp-0@0"),
        Aabb::from_xywh(300.0, 300.0, 120.0, 36.0)
    );
    // A kit item that already has a main names it.
    let again = s.place_ops("kit:badge", Point::new(0.0, 0.0), "q");
    let SceneOp::Create { meta, .. } = &again[0] else {
        panic!("{again:?}")
    };
    assert_eq!(meta[COMPONENT], "6@1");
    let titles: Vec<String> = s.components().into_iter().map(|c| c.title).collect();
    assert_eq!(titles, ["Badge", "Chip"]);
}

#[test]
fn an_export_draws_what_is_inside_a_copy() {
    let sheet = crate::canvas_view::export::canvas_sheet(&scene(), None).unwrap();
    let words = sheet
        .items
        .iter()
        .filter(|i| matches!(i, cboard_export::Item::Text(t) if t.text == "Hi"))
        .count();
    assert_eq!(words, 2, "the main's and the copy's");
}

#[test]
fn a_style_reaches_the_layers_of_a_copy_unless_the_copy_sets_its_own_value() {
    let link = json!({"name": "Sky", "value": "#0000ff"});
    let mut all = nodes();
    all[1].meta["fill"] = json!("#0000ff");
    all[1].meta["fill_style"] = link;
    // It overrides with the very colour the style had when the main was linked.
    all.push(node(
        "7@1",
        "ComponentInstance",
        Some("page"),
        2,
        json!({"component": "1@1", "x": 0, "y": 200, "override:2@1:fill": "#0000ff"}),
    ));
    let resp = SceneResponse {
        nodes: all,
        styles: [("Sky".to_owned(), json!("#00ff00"))].into(),
        ..Default::default()
    };
    let scene = DesignScene::new(&resp, "page");
    let fill = |id: &str| scene.get(id).unwrap().node.meta["fill"].clone();
    assert_eq!(fill("2@1"), json!("#00ff00"));
    assert_eq!(fill("5@1/2@1"), json!("#00ff00"));
    assert_eq!(fill("7@1/2@1"), json!("#0000ff"));

    let edited = scene.apply_ops(
        &[SceneOp::SetStyle {
            name: "Sky".into(),
            value: json!("#ff0000"),
        }],
        &[],
    );
    let fill = |id: &str| edited.get(id).unwrap().node.meta["fill"].clone();
    assert_eq!(fill("5@1/2@1"), json!("#ff0000"));
    assert_eq!(fill("7@1/2@1"), json!("#0000ff"));
}

#[test]
fn a_frame_inside_a_copy_is_not_a_screen_and_its_links_still_open() {
    let mut all = nodes();
    all.push(node(
        "8@1",
        "Frame",
        Some("1@1"),
        2,
        at(0.0, 0.0, 10.0, 10.0),
    ));
    all.push(node(
        "9@1",
        "Frame",
        Some("page"),
        3,
        at(400.0, 0.0, 99.0, 99.0),
    ));
    all[1].meta["link_to"] = json!("9@1");
    let scene = DesignScene::from_nodes("page", false, &all);
    assert!(!scene.is_screen("5@1/8@1"));
    assert!(scene.is_screen("9@1"));
    assert_eq!(
        scene.link_of(scene.get("5@1/2@1").unwrap()),
        Some(crate::scene::Link::To("9@1".into()))
    );
}

/// Page `page`: main `1@1`, a row with padding 10 that fits its label `3@1`; row `4@1` (gap 10)
/// of a copy `5@1` and a 20 x 20 rectangle `6@1`.
fn stacks() -> Vec<SceneNode> {
    let fit = json!({"x": 10, "y": 10, "w": 32, "h": 20, "layout_w": "fit", "layout_h": "fit"});
    let mut label = node("3@1", "TextNode", Some("1@1"), 0, fit);
    label.text = "mm".into();
    let main = json!({"title": "B", "x": 0, "y": 300, "w": 52, "h": 40, "layout": "row",
        "layout_padding": 10, "layout_w": "fit", "layout_h": "fit"});
    let row = json!({"x": 0, "y": 0, "w": 400, "h": 100, "layout": "row", "layout_gap": 10});
    vec![
        node("1@1", "ComponentMaster", Some("page"), 0, main),
        label,
        node("4@1", "Frame", Some("page"), 1, row),
        node(
            "5@1",
            "ComponentInstance",
            Some("4@1"),
            0,
            json!({"component": "1@1", "x": 0, "y": 0}),
        ),
        node(
            "6@1",
            "VectorPath",
            Some("4@1"),
            1,
            at(62.0, 0.0, 20.0, 20.0),
        ),
    ]
}

fn x_of(ops: &[SceneOp], id: &str) -> Option<f64> {
    ops.iter().find_map(|op| match op {
        SceneOp::SetMeta { node, key, value } if node == id && key == "x" => value.as_f64(),
        _ => None,
    })
}

#[test]
fn a_stack_on_the_page_follows_the_copies_in_it() {
    let scene = DesignScene::from_nodes("page", false, &stacks());
    let wide = scene.get("5@1").unwrap().local.unwrap().width();
    assert_eq!(wide, 48.0);
    let insert = |node: &str| {
        scene.with_layout(scene.component_ops(vec![SceneOp::EditText {
            node: node.into(),
            pos: 0,
            delete: 0,
            insert: "mm".into(),
        }]))
    };
    // The main's text, then only this copy's.
    assert_eq!(x_of(&insert("3@1"), "6@1"), Some(86.0));
    let own = insert("5@1/3@1");
    assert_eq!(x_of(&own, "6@1"), Some(86.0));
    assert!(own.iter().all(|op| match op {
        SceneOp::SetMeta { node, .. } => !is_virtual(node) && node != "1@1" && node != "3@1",
        _ => false,
    }));
}

#[test]
fn a_layer_is_never_dropped_into_a_stack_inside_a_copy() {
    let mut all = stacks();
    all.push(node(
        "7@1",
        "ComponentInstance",
        Some("page"),
        2,
        json!({"component": "8@1", "x": 500, "y": 0}),
    ));
    all.push(node(
        "8@1",
        "ComponentMaster",
        None,
        0,
        json!({"w": 100, "h": 100}),
    ));
    let mut inner = at(0.0, 0.0, 100.0, 100.0);
    inner["layout"] = json!("row");
    all.push(node("9@1", "Frame", Some("8@1"), 0, inner));
    let scene = DesignScene::from_nodes("page", false, &all);
    let drop = scene
        .stack_drop(&["6@1".into()], Point::new(550.0, 50.0), 480.0, 40.0)
        .unwrap();
    assert!(drop.line.is_none(), "it leaves its row for the page");
    assert!(
        matches!(&drop.ops[0], SceneOp::Move { parent: Some(p), .. } if p == "page"),
        "{:?}",
        drop.ops
    );
}

#[test]
fn a_copy_placed_over_a_stack_takes_a_place_in_it() {
    let scene = DesignScene::from_nodes("page", false, &stacks());
    let ops = scene.place_ops("1@1", Point::new(1.0, 1.0), "c");
    let SceneOp::Create { parent, index, .. } = &ops[0] else {
        panic!("{ops:?}");
    };
    assert_eq!((parent.as_deref(), *index), (Some("4@1"), Some(0)));
}

#[test]
fn a_component_made_from_a_stack_hugs_it_and_a_detached_copy_stays_a_stack() {
    let scene = DesignScene::from_nodes("page", false, &stacks());
    let ops = scene.create_component_ops(&["4@1".into()], "c").unwrap();
    let SceneOp::Create { meta, .. } = &ops[0] else {
        panic!("{ops:?}");
    };
    let set = ["layout", "layout_w", "layout_h"].map(|k| meta[k].as_str());
    assert_eq!(set, [Some("row"), Some("fit"), Some("fit")]);

    let ops = scene.detach_ops(&["5@1".into()], || "d".into());
    let SceneOp::Create { kind, meta, .. } = &ops[0] else {
        panic!("{ops:?}");
    };
    assert_eq!(*kind, SceneNodeKind::Frame);
    let set = ["layout", "layout_w", "layout_h"].map(|k| meta[k].as_str());
    assert_eq!(set, [Some("row"), Some("fit"), Some("fit")]);
    assert_eq!(meta["layout_padding"], json!(10));
}

#[test]
fn a_detached_copy_keeps_its_link_and_its_styles() {
    let mut all = nodes();
    all[3].meta["link_to"] = json!("9@1");
    all[3].meta["fill"] = json!("#0000ff");
    all[3].meta["fill_style"] = json!({"name": "Sky", "value": "#0000ff"});
    let scene = DesignScene::from_nodes("page", false, &all);
    let ops = scene.detach_ops(&["5@1".into()], || "d".into());
    let SceneOp::Create { meta, .. } = &ops[0] else {
        panic!("{ops:?}");
    };
    assert_eq!(meta["link_to"], json!("9@1"));
    assert_eq!(meta["fill_style"], all[3].meta["fill_style"]);
}
