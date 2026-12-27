use super::*;
use crate::scene::SceneNode;
use cboard_canvas::Aabb;
use serde_json::json;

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

fn boxed(x: f64, y: f64, extra: Value) -> Value {
    let mut meta = json!({"x": x, "y": y, "w": 50.0, "h": 50.0});
    meta.as_object_mut()
        .unwrap()
        .extend(extra.as_object().unwrap().clone());
    meta
}

/// A frame with `low`, `top` over it at the same place, and `side`; `meta` adds to each.
fn sample(frame: Value, low: Value, top: Value) -> DesignScene {
    let mut hero = json!({"x": 0.0, "y": 0.0, "w": 400.0, "h": 300.0});
    hero.as_object_mut()
        .unwrap()
        .extend(frame.as_object().unwrap().clone());
    DesignScene::from_nodes(
        "page",
        false,
        &[
            node("frame", "Frame", "page", 0, hero),
            node("low", "VectorPath", "frame", 0, boxed(10.0, 10.0, low)),
            node("top", "VectorPath", "frame", 1, boxed(10.0, 10.0, top)),
            node(
                "side",
                "VectorPath",
                "frame",
                2,
                boxed(200.0, 10.0, json!({})),
            ),
        ],
    )
}

fn ids(list: &[&str]) -> Vec<String> {
    list.iter().map(|s| (*s).to_owned()).collect()
}

fn at() -> Point {
    Point::new(20.0, 20.0)
}

fn hit(scene: &DesignScene) -> Option<&str> {
    scene.hit_test(at()).map(|l| l.node.id.as_str())
}

fn pick(scene: &DesignScene) -> Option<&str> {
    scene.pick_at(at()).map(|l| l.node.id.as_str())
}

#[test]
fn a_hidden_layer_is_not_hit_indexed_marqueed_or_counted_in_the_bounds() {
    let s = sample(json!({}), json!({}), json!({"hidden": true}));
    assert_eq!(hit(&s), Some("low"));
    assert!(!s.is_pickable("top"));
    let all = Aabb::from_xywh(-100.0, -100.0, 900.0, 900.0);
    assert!(s.index.visible(&all).iter().all(|i| i.id != "top"));
    assert_eq!(s.layers_in_rect(&all), ids(&["frame", "low", "side"]));
    assert!(s.get("top").is_some(), "still listed");

    let gone = sample(json!({"hidden": true}), json!({}), json!({}));
    assert_eq!(hit(&gone), None);
    assert!(gone.layers_in_rect(&all).is_empty());
    assert_eq!(gone.bounds(), None);
    assert_eq!(gone.parent_at(at()).0, "page");
}

#[test]
fn a_locked_layer_is_drawn_and_lets_a_press_through() {
    let s = sample(json!({}), json!({}), json!({"locked": true}));
    assert_eq!(hit(&s), Some("top"), "still drawn and sampled");
    assert_eq!(pick(&s), Some("low"));
    let all = Aabb::from_xywh(-100.0, -100.0, 900.0, 900.0);
    assert_eq!(s.layers_in_rect(&all), ids(&["frame", "low", "side"]));
    assert_eq!(s.pickable(&ids(&["top", "side"])), ids(&["side"]));

    let shut = sample(json!({"locked": true}), json!({}), json!({}));
    assert_eq!(pick(&shut), None);
    assert!(shut.layers_in_rect(&all).is_empty());
    assert_eq!(shut.parent_at(at()).0, "page", "new shapes stay editable");
}

#[test]
fn a_group_box_counts_only_what_is_shown() {
    let s = DesignScene::from_nodes(
        "page",
        false,
        &[
            node("g", "Group", "page", 0, json!({"x": 0.0, "y": 0.0})),
            node("near", "VectorPath", "g", 0, boxed(0.0, 0.0, json!({}))),
            node(
                "far",
                "VectorPath",
                "g",
                1,
                boxed(500.0, 0.0, json!({"hidden": true})),
            ),
        ],
    );
    let all = Aabb::from_xywh(-100.0, -100.0, 900.0, 900.0);
    let group = s
        .index
        .visible(&all)
        .into_iter()
        .find(|i| i.id == "g")
        .unwrap();
    assert_eq!(group.bounds, Aabb::from_xywh(0.0, 0.0, 50.0, 50.0));
}

fn flags(ops: &[SceneOp]) -> Vec<(String, String, Value)> {
    ops.iter()
        .map(|op| match op {
            SceneOp::SetMeta { node, key, value } => (node.clone(), key.clone(), value.clone()),
            other => panic!("unexpected {other:?}"),
        })
        .collect()
}

#[test]
fn toggling_writes_the_parent_only_and_takes_the_key_off_again() {
    let s = sample(json!({}), json!({"locked": true}), json!({}));
    assert_eq!(
        flags(&s.flag_ops(&ids(&["frame", "side"]), Flag::Hidden)),
        [("frame".into(), "hidden".into(), json!(true))]
    );
    assert_eq!(
        flags(&s.flag_ops(&ids(&["low", "side"]), Flag::Locked)),
        [("side".into(), "locked".into(), json!(true))]
    );
    assert_eq!(
        flags(&s.flag_ops(&ids(&["low"]), Flag::Locked)),
        [("low".into(), "locked".into(), Value::Null)]
    );
}

#[test]
fn a_copy_keeps_its_flags_and_leaves_a_parent_that_has_been_shut() {
    let mut n = 0;
    let mut id = || {
        n += 1;
        format!("c{n}")
    };
    let open = sample(json!({}), json!({"locked": true}), json!({}));
    let clip = open.copy_layers(&ids(&["low"]));
    let placed = |scene: &DesignScene, clip, id: &mut dyn FnMut() -> String| match scene
        .paste_ops(clip, 0.0, id)
        .remove(0)
    {
        SceneOp::Create { parent, meta, .. } => (parent.unwrap(), Value::Object(meta)),
        other => panic!("unexpected {other:?}"),
    };
    let (parent, meta) = placed(&open, &clip, &mut id);
    assert_eq!((parent.as_str(), &meta["locked"]), ("frame", &json!(true)));

    let clip = open.copy_layers(&ids(&["side"]));
    let shut = sample(json!({"locked": true}), json!({}), json!({}));
    let (parent, meta) = placed(&shut, &clip, &mut id);
    assert_eq!(parent, "page");
    assert_eq!(meta.get("locked"), None);

    // Copied out of a locked frame, so it is still locked where it lands.
    let clip = shut.copy_layers(&ids(&["side"]));
    let (parent, meta) = placed(&shut, &clip, &mut id);
    assert_eq!((parent.as_str(), &meta["locked"]), ("page", &json!(true)));
}
