use super::*;
use crate::scene::SceneNode;
use serde_json::{json, Value};

fn node(id: &str, kind: &str, parent: &str, position: i64, meta: Value) -> SceneNode {
    SceneNode {
        id: id.into(),
        kind: kind.into(),
        parent: Some(parent.into()),
        position,
        title: String::new(),
        text: String::new(),
        meta,
    }
}

fn boxed(x: f64, y: f64, w: f64, h: f64, mut extra: Value) -> Value {
    let meta = extra.as_object_mut().unwrap();
    for (key, v) in [("x", x), ("y", y), ("w", w), ("h", h)] {
        meta.insert(key.into(), json!(v));
    }
    extra
}

fn frame(id: &str, parent: &str, position: i64, x: f64, extra: Value) -> SceneNode {
    node(
        id,
        "Frame",
        parent,
        position,
        boxed(x, 0.0, 200.0, 200.0, extra),
    )
}

fn rect(id: &str, parent: &str, position: i64, x: f64, extra: Value) -> SceneNode {
    node(
        id,
        "VectorPath",
        parent,
        position,
        boxed(x, 10.0, 50.0, 50.0, extra),
    )
}

fn to(id: &str) -> Value {
    json!({ "link_to": id })
}

fn scene(nodes: &[SceneNode]) -> DesignScene {
    DesignScene::from_nodes("page", false, nodes)
}

fn sample() -> DesignScene {
    scene(&[
        frame("home", "page", 0, 0.0, json!({})),
        rect("go", "home", 0, 10.0, to("next")),
        rect("gone", "home", 1, 70.0, to("deleted")),
        rect("number", "home", 2, 130.0, json!({"link_to": 7})),
        frame("next", "page", 1, 300.0, json!({})),
        frame("inner", "next", 0, 10.0, json!({})),
        rect("loose", "page", 2, 600.0, to("home")),
        node("g", "Group", "page", 3, json!({"x": 900.0, "y": 0.0})),
        frame("grouped", "g", 0, 0.0, json!({})),
        frame("secret", "page", 4, 1200.0, json!({"hidden": true})),
    ])
}

fn link(s: &DesignScene, id: &str) -> Option<Link> {
    s.link_of(s.get(id).unwrap())
}

fn to_link(id: &str) -> Option<Link> {
    Some(Link::To(id.into()))
}

#[test]
fn screens_are_the_shown_frames_with_no_frame_around_them() {
    let s = sample();
    let ids: Vec<_> = s.screens().iter().map(|l| l.node.id.as_str()).collect();
    assert_eq!(ids, ["home", "next", "grouped"]);
    assert_eq!(s.screen_of("go"), Some("home"));
    assert_eq!(s.screen_of("inner"), Some("next"));
    assert_eq!(s.screen_of("loose"), None);
}

#[test]
fn a_link_works_only_when_it_names_a_screen_of_the_page() {
    let s = sample();
    assert_eq!(link(&s, "go"), to_link("next"));
    assert_eq!(link(&s, "gone"), Some(Link::Broken));
    assert_eq!(link(&s, "number"), Some(Link::Broken));
    assert_eq!(link(&s, "home"), None);
    for target in ["go", "inner", "secret", "page", ""] {
        let s = scene(&[
            frame("f", "page", 0, 0.0, to(target)),
            rect("go", "f", 0, 0.0, json!({})),
            frame("inner", "f", 1, 0.0, json!({})),
            frame("secret", "page", 1, 0.0, json!({"hidden": true})),
        ]);
        assert_eq!(link(&s, "f"), Some(Link::Broken), "{target:?}");
    }
    let none = scene(&[frame("f", "page", 0, 0.0, json!({"link_to": null}))]);
    assert_eq!(link(&none, "f"), None);
}

#[test]
fn presenting_starts_at_the_screen_of_the_selection_or_the_first() {
    let s = sample();
    let start = |ids: &[&str]| {
        let ids: Vec<String> = ids.iter().map(|i| (*i).to_owned()).collect();
        s.start_screen(&ids)
    };
    assert_eq!(start(&["next"]).as_deref(), Some("next"));
    assert_eq!(start(&["inner"]).as_deref(), Some("next"));
    assert_eq!(start(&["loose", "go"]).as_deref(), Some("home"));
    assert_eq!(start(&[]).as_deref(), Some("home"));
    assert_eq!(
        scene(&[rect("r", "page", 0, 0.0, json!({}))]).start_screen(&[]),
        None
    );
}

#[test]
fn a_click_takes_the_topmost_linked_layer_or_the_nearest_linked_one_around_it() {
    let s = scene(&[
        frame("a", "page", 0, 0.0, to("b")),
        rect("under", "a", 0, 10.0, to("c")),
        rect("over", "a", 1, 10.0, json!({})),
        node("g", "Group", "a", 2, boxed(100.0, 10.0, 0.0, 0.0, to("d"))),
        rect("in-group", "g", 0, 0.0, json!({})),
        rect(
            "locked",
            "a",
            3,
            10.0,
            json!({"link_to": "d", "locked": true, "y": 0.0}),
        ),
        rect(
            "hidden",
            "a",
            4,
            10.0,
            json!({"link_to": "c", "hidden": true}),
        ),
        frame("b", "page", 1, 300.0, json!({})),
        frame("c", "page", 2, 600.0, json!({})),
        frame("d", "page", 3, 900.0, json!({})),
        rect("outside", "page", 4, 10.0, to("c")),
    ]);
    let at = |x, y| s.link_at("a", Point::new(x, y));
    assert_eq!(at(20.0, 20.0), to_link("d"), "the locked layer is on top");
    assert_eq!(
        s.link_at("a", Point::new(125.0, 30.0)),
        to_link("d"),
        "its group"
    );
    assert_eq!(at(20.0, 150.0), to_link("b"), "the frame itself");
    assert_eq!(at(400.0, 20.0), None, "outside the shown frame");
    assert_eq!(s.link_at("b", Point::new(320.0, 20.0)), None);
    let plain = scene(&[
        frame("a", "page", 0, 0.0, json!({})),
        rect("under", "a", 0, 10.0, to("b")),
        rect("over", "a", 1, 10.0, json!({})),
        frame("b", "page", 1, 300.0, json!({})),
    ]);
    assert_eq!(plain.link_at("a", Point::new(20.0, 20.0)), to_link("b"));
    assert_eq!(
        plain.linked_boxes("a"),
        [Aabb::from_xywh(10.0, 10.0, 50.0, 50.0)]
    );
}

#[test]
fn arrows_are_those_of_the_selection_and_its_contents_and_no_more_than_the_cap() {
    let s = sample();
    let from = |ids: &[&str]| {
        let ids: Vec<String> = ids.iter().map(|i| (*i).to_owned()).collect();
        s.arrows(&ids)
            .into_iter()
            .map(|a| a.from)
            .collect::<Vec<_>>()
    };
    assert!(from(&[]).is_empty());
    assert_eq!(from(&["home"]), ["go", "gone", "number"]);
    assert_eq!(from(&["go", "home"]), ["go", "gone", "number"]);
    assert_eq!(from(&["loose"]), ["loose"]);
    assert!(from(&["next"]).is_empty());

    let mut nodes = vec![frame("f", "page", 0, 0.0, json!({}))];
    nodes.extend((0..200).map(|i| rect(&format!("r{i}"), "f", i, 0.0, to("f"))));
    assert_eq!(scene(&nodes).arrows(&["f".into()]).len(), MAX_ARROWS);
}

#[test]
fn linking_writes_the_key_and_unlinking_removes_it() {
    let s = sample();
    let set = |id: &str, value: Value| {
        vec![SceneOp::SetMeta {
            node: id.into(),
            key: LINK_TO.into(),
            value,
        }]
    };
    assert_eq!(
        s.link_ops("number", Some("next")),
        set("number", json!("next"))
    );
    assert_eq!(s.link_ops("go", None), set("go", Value::Null));
    assert!(s.link_ops("go", Some("next")).is_empty(), "no change");
    assert!(s.link_ops("go", Some("inner")).is_empty(), "not a screen");
    assert!(s.link_ops("home", None).is_empty(), "nothing to remove");
}

#[test]
fn a_copy_keeps_its_link() {
    let s = sample();
    let ops = s.paste_ops(&s.copy_layers(&["go".into()]), 16.0, || "c".into());
    let [SceneOp::Create { meta, .. }] = ops.as_slice() else {
        panic!("one create, got {ops:?}");
    };
    assert_eq!(meta.get(LINK_TO), Some(&json!("next")));
}

#[test]
fn history_goes_back_forward_and_to_the_start() {
    let mut h = History::new("a".into());
    h.back();
    h.forward();
    assert_eq!((h.current(), h.position()), ("a", (1, 1)));
    h.open("b");
    h.open("b");
    h.open("c");
    assert_eq!((h.current(), h.position()), ("c", (3, 3)));
    h.back();
    assert_eq!((h.current(), h.position()), ("b", (2, 3)));
    h.forward();
    h.first();
    assert_eq!((h.current(), h.position()), ("a", (1, 3)));
    h.open("d");
    assert_eq!((h.current(), h.position()), ("d", (2, 2)), "a new path");
    for i in 0..600 {
        h.open(&format!("s{i}"));
    }
    assert!(h.position().1 <= 200);
}

#[test]
fn a_screen_that_is_gone_leaves_history_for_the_one_before() {
    let mut h = History::new("a".into());
    h.open("b");
    h.open("c");
    assert!(h.retain(|id| id != "c"));
    assert_eq!((h.current(), h.position()), ("b", (2, 2)));
    assert!(h.retain(|id| id != "a"));
    assert_eq!((h.current(), h.position()), ("b", (1, 1)));
    let mut h = History::new("a".into());
    h.open("b");
    h.back();
    assert!(h.retain(|id| id != "a"));
    assert_eq!((h.current(), h.position()), ("b", (1, 1)));
    assert!(!h.retain(|_| false));
}

#[test]
fn a_screen_fills_the_area_centred() {
    let screen = Aabb::from_xywh(100.0, 100.0, 200.0, 100.0);
    let camera = screen_camera(screen, 1048.0, 848.0);
    assert_eq!(camera.zoom(), 5.0);
    let at = camera.world_to_screen(screen.min);
    assert!(
        (at.x - 24.0).abs() < 1e-9 && (at.y - 174.0).abs() < 1e-9,
        "{at:?}"
    );
}
