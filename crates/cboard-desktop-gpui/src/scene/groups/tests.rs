use super::*;
use crate::scene::SceneNode;
use cboard_canvas::{Aabb, Point};
use cboard_core::undo::CreatedNode;
use serde_json::{json, Value};

const PAGE: &str = "page";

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

fn boxed(x: f64, y: f64, w: f64, h: f64) -> Value {
    json!({"x": x, "y": y, "w": w, "h": h})
}

fn scene(nodes: &[SceneNode]) -> DesignScene {
    DesignScene::from_nodes(PAGE, false, nodes)
}

fn ids(list: &[&str]) -> Vec<String> {
    list.iter().map(|s| (*s).to_owned()).collect()
}

/// Applies `ops` as the server would, naming each created node after its client id.
fn apply(s: &DesignScene, ops: &[SceneOp]) -> DesignScene {
    let created: Vec<CreatedNode> = ops
        .iter()
        .filter_map(|op| match op {
            SceneOp::Create {
                client_id: Some(c), ..
            } => Some(CreatedNode {
                client_id: Some(c.clone()),
                node_id: c.clone(),
            }),
            _ => None,
        })
        .collect();
    s.apply_ops(ops, &created)
}

fn world(s: &DesignScene, id: &str) -> Aabb {
    s.get(id).unwrap().world.unwrap()
}

/// What is drawn, bottom to top: every layer but the groups, with its place.
fn drawn(s: &DesignScene) -> Vec<(String, Option<Aabb>)> {
    s.layers()
        .iter()
        .filter(|l| l.node.kind != "Group")
        .map(|l| (l.node.id.clone(), l.world))
        .collect()
}

fn children(s: &DesignScene, id: &str) -> Vec<String> {
    s.layers()
        .iter()
        .filter(|l| l.parent() == id)
        .map(|l| l.node.id.clone())
        .collect()
}

/// A rectangle on the page under a frame with two children, then a rectangle above the frame.
fn sample() -> DesignScene {
    scene(&[
        node("low", "VectorPath", PAGE, 0, boxed(0.0, 0.0, 10.0, 10.0)),
        node("f", "Frame", PAGE, 1, boxed(100.0, 100.0, 200.0, 200.0)),
        node("a", "VectorPath", "f", 0, boxed(10.0, 20.0, 30.0, 30.0)),
        node("b", "TextNode", "f", 1, boxed(50.0, 60.0, 40.0, 20.0)),
        node(
            "high",
            "VectorPath",
            PAGE,
            2,
            boxed(400.0, 50.0, 20.0, 20.0),
        ),
    ])
}

#[test]
fn a_group_takes_the_topmost_layers_place_and_nothing_moves() {
    let s = sample();
    let ops = s.group_ops(&ids(&["high", "a"]), "g").unwrap();
    let after = apply(&s, &ops);
    assert_eq!(children(&after, PAGE), ids(&["low", "f", "g"]));
    assert_eq!(children(&after, "g"), ids(&["a", "high"]), "paint order");
    for id in ["low", "a", "b", "high", "f"] {
        assert_eq!(world(&after, id), world(&s, id), "{id}");
    }
    let union = Aabb::from_xywh(110.0, 50.0, 310.0, 100.0);
    assert_eq!(world(&after, "g"), union);
    assert_eq!(
        after.get("g").unwrap().node.meta,
        json!({"kind": "Group", "x": 110.0, "y": 50.0, "w": 310.0, "h": 100.0}),
        "stored for readers"
    );
}

#[test]
fn ungroup_puts_the_children_where_the_group_was() {
    let s = sample();
    let grouped = apply(&s, &s.group_ops(&ids(&["a", "b"]), "g").unwrap());
    assert_eq!(children(&grouped, "f"), ids(&["g"]));
    let (ops, released) = grouped.ungroup_ops(&ids(&["g", "low"]));
    assert_eq!(released, ids(&["a", "b"]));
    let after = apply(&grouped, &ops);
    assert!(after.get("g").is_none());
    assert_eq!(drawn(&after), drawn(&s));
}

#[test]
fn only_layers_a_group_may_hold_are_grouped() {
    let s = scene(&[
        node("r", "VectorPath", PAGE, 0, boxed(0.0, 0.0, 10.0, 10.0)),
        node("ink", "InkLayer", PAGE, 1, json!({})),
        node("s", "InkStroke", "ink", 0, boxed(0.0, 0.0, 5.0, 5.0)),
        node("none", "VectorPath", PAGE, 2, json!({})),
    ]);
    for bad in ["ink", "s"] {
        assert_eq!(
            s.group_ops(&ids(&["r", bad]), "g").unwrap_err(),
            GroupRefusal::Placement
        );
    }
    for empty in [&[][..], &["none"][..], &["gone"][..]] {
        assert_eq!(
            s.group_ops(&ids(empty), "g").unwrap_err(),
            GroupRefusal::Nothing
        );
    }
}

/// A group as an agent may have made it, with no box, holding a nested one.
fn nested() -> DesignScene {
    scene(&[
        node("g", "Group", PAGE, 0, json!({})),
        node("h", "Group", "g", 0, boxed(100.0, 100.0, 1.0, 1.0)),
        node("a", "VectorPath", "h", 0, boxed(0.0, 0.0, 20.0, 20.0)),
        node("b", "VectorPath", "g", 1, boxed(200.0, 150.0, 20.0, 20.0)),
    ])
}

#[test]
fn a_group_is_measured_from_its_children_whatever_it_stores() {
    let s = nested();
    assert_eq!(world(&s, "a"), Aabb::from_xywh(100.0, 100.0, 20.0, 20.0));
    assert_eq!(world(&s, "h"), world(&s, "a"));
    assert_eq!(world(&s, "g"), Aabb::from_xywh(100.0, 100.0, 120.0, 70.0));
    let empty = scene(&[node("g", "Group", PAGE, 0, boxed(0.0, 0.0, 50.0, 50.0))]);
    assert_eq!(empty.get("g").unwrap().world, None);
}

#[test]
fn moving_a_group_without_a_box_moves_its_contents() {
    let s = nested();
    let after = apply(
        &s,
        &s.tidy_groups(s.move_selection_ops(&ids(&["g"]), 5.0, 7.0)),
    );
    assert_eq!(
        world(&after, "a"),
        Aabb::from_xywh(105.0, 107.0, 20.0, 20.0)
    );
    assert_eq!(
        world(&after, "b"),
        Aabb::from_xywh(205.0, 157.0, 20.0, 20.0)
    );
}

#[test]
fn an_edit_inside_a_group_refits_the_stored_boxes() {
    let s = nested();
    let ops = s.tidy_groups(s.move_selection_ops(&ids(&["a"]), -30.0, 10.0));
    let after = apply(&s, &ops);
    assert_eq!(world(&after, "a"), Aabb::from_xywh(70.0, 110.0, 20.0, 20.0));
    assert_eq!(world(&after, "b"), world(&s, "b"));
    assert_eq!(
        after.get("g").unwrap().node.meta,
        boxed(70.0, 110.0, 150.0, 60.0)
    );
    assert_eq!(
        after.get("h").unwrap().node.meta,
        boxed(0.0, 0.0, 20.0, 20.0)
    );
}

#[test]
fn a_group_left_empty_goes_with_the_edit_that_emptied_it() {
    let s = nested();
    let deletes = |ops: &[SceneOp]| -> Vec<String> {
        ops.iter()
            .filter_map(|op| match op {
                SceneOp::Delete { node } => Some(node.clone()),
                _ => None,
            })
            .collect()
    };
    let one = s.tidy_groups(s.delete_selection_ops(&ids(&["a"])));
    assert_eq!(deletes(&one), ids(&["a", "h"]));
    let all = s.tidy_groups(s.delete_selection_ops(&ids(&["a", "b"])));
    assert_eq!(deletes(&all), ids(&["a", "b", "g"]));
    assert!(apply(&s, &all).is_empty());
}

#[test]
fn a_press_takes_the_group_until_it_is_entered() {
    let s = nested();
    assert_eq!(s.selection_target("a", &[]), "g");
    assert_eq!(s.selection_target("a", &ids(&["g"])), "g");
    assert_eq!(s.enter_group("g", "a"), Some("h".to_owned()));
    assert_eq!(s.selection_target("a", &ids(&["h"])), "h");
    assert_eq!(s.selection_target("a", &ids(&["b"])), "h", "inside g");
    assert_eq!(s.enter_group("h", "a"), Some("a".to_owned()));
    assert_eq!(s.enter_group("a", "a"), None);
    assert_eq!(s.selection_target("a", &ids(&["a"])), "a");
    let all = ids(&["a", "h", "b", "g"]);
    assert_eq!(s.at_selection_level(all, &[]), ids(&["g"]));
    assert_eq!(s.hit_test(Point::new(110.0, 110.0)).unwrap().node.id, "a");
    assert!(
        s.hit_test(Point::new(160.0, 110.0)).is_none(),
        "the gap inside a group draws nothing"
    );
}

#[test]
fn resizing_a_group_scales_what_is_in_it() {
    let s = nested();
    // Twice as wide, twice as high.
    let new = Aabb::from_xywh(100.0, 100.0, 240.0, 140.0);
    let ops = s.tidy_groups(s.geometry_ops_keeping_children("g", &new).unwrap());
    let after = apply(&s, &ops);
    assert_eq!(world(&after, "g"), new);
    assert_eq!(
        world(&after, "a"),
        Aabb::from_xywh(100.0, 100.0, 40.0, 40.0)
    );
    assert_eq!(
        world(&after, "b"),
        Aabb::from_xywh(300.0, 200.0, 40.0, 40.0)
    );
}

#[test]
fn a_copy_from_a_group_or_ink_layer_without_a_size_stays_beside_the_original() {
    let s = scene(&[
        node("g", "Group", PAGE, 0, json!({})),
        node("a", "VectorPath", "g", 0, boxed(10.0, 10.0, 20.0, 20.0)),
        node("ink", "InkLayer", PAGE, 1, json!({})),
        node("s", "InkStroke", "ink", 0, boxed(5.0, 6.0, 5.0, 5.0)),
    ]);
    for (id, parent, x) in [("a", "g", 26.0), ("s", "ink", 21.0)] {
        let ops = s.paste_ops(&s.copy_layers(&ids(&[id])), 16.0, || "c".into());
        let [SceneOp::Create {
            parent: p, meta, ..
        }] = ops.as_slice()
        else {
            panic!("{ops:?}");
        };
        assert_eq!(p.as_deref(), Some(parent), "{id}");
        assert_eq!(meta["x"], json!(x), "{id}");
    }
}

#[test]
fn a_duplicated_group_is_whole_and_a_later_paste_stays_in_a_refitted_group() {
    let s = nested();
    let mut n = 0;
    let mut next = || {
        n += 1;
        format!("c{n}")
    };
    let copy = apply(
        &s,
        &s.paste_ops(&s.copy_layers(&ids(&["g"])), 16.0, &mut next),
    );
    assert_eq!(world(&copy, "g"), world(&s, "g"));
    assert_eq!(
        world(&copy, "c1"),
        Aabb::from_xywh(116.0, 116.0, 120.0, 70.0)
    );

    let clip = s.copy_layers(&ids(&["b"]));
    // Moving `a` left and up moves where the group is measured from.
    let moved = apply(
        &s,
        &s.tidy_groups(s.move_selection_ops(&ids(&["a"]), -50.0, -40.0)),
    );
    let pasted = apply(&moved, &moved.paste_ops(&clip, 16.0, &mut next));
    let new = pasted
        .layers()
        .iter()
        .find(|l| l.node.id.starts_with('c'))
        .unwrap();
    assert_eq!(new.parent(), "g");
    assert_eq!(new.world, Some(Aabb::from_xywh(216.0, 166.0, 20.0, 20.0)));
}

#[test]
fn resizing_a_frame_from_its_corner_leaves_a_group_inside_where_it_was() {
    let s = scene(&[
        node("f", "Frame", PAGE, 0, boxed(0.0, 0.0, 300.0, 300.0)),
        node("g", "Group", "f", 0, json!({})),
        node("a", "VectorPath", "g", 0, boxed(100.0, 100.0, 20.0, 20.0)),
    ]);
    let new = Aabb::from_xywh(50.0, 40.0, 250.0, 260.0);
    let ops = s.tidy_groups(s.geometry_ops_keeping_children("f", &new).unwrap());
    assert_eq!(world(&apply(&s, &ops), "a"), world(&s, "a"));
}

/// A small deterministic generator, so a failure names the seed that made it.
struct Rng(u64);

impl Rng {
    fn below(&mut self, n: u64) -> u64 {
        self.0 = self
            .0
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1);
        (self.0 >> 33) % n
    }

    fn coord(&mut self) -> f64 {
        self.below(801) as f64 - 400.0
    }
}

fn random_tree(rng: &mut Rng) -> Vec<SceneNode> {
    let mut nodes: Vec<SceneNode> = Vec::new();
    let mut containers = vec![PAGE.to_owned()];
    let mut counts = std::collections::HashMap::new();
    for i in 0..3 + rng.below(14) {
        let id = format!("n{i}");
        let parent = containers[rng.below(containers.len() as u64) as usize].clone();
        let position = counts.entry(parent.clone()).or_insert(0);
        let kind = ["Frame", "Group", "VectorPath", "VectorPath"][rng.below(4) as usize];
        let meta = boxed(
            rng.coord(),
            rng.coord(),
            1.0 + rng.below(90) as f64,
            1.0 + rng.below(90) as f64,
        );
        nodes.push(node(&id, kind, &parent, *position, meta));
        *position += 1;
        if kind != "VectorPath" {
            containers.push(id);
        }
    }
    nodes
}

#[test]
fn group_then_ungroup_keeps_every_place_and_the_order_on_random_trees() {
    for seed in 0..600 {
        let mut rng = Rng(seed);
        let s = scene(&random_tree(&mut rng));
        let visible: Vec<String> = s
            .layers()
            .iter()
            .filter(|l| l.world.is_some())
            .map(|l| l.node.id.clone())
            .collect();
        if visible.is_empty() {
            continue;
        }
        let picked: Vec<String> = (0..1 + rng.below(4))
            .map(|_| visible[rng.below(visible.len() as u64) as usize].clone())
            .collect();
        let roots = s.effective_roots(&picked);
        let ops = s.group_ops(&picked, "new").unwrap();
        let grouped = apply(&s, &s.tidy_groups(ops));
        for (id, at) in drawn(&s) {
            // A group this emptied is gone; everything drawn is still there, where it was.
            assert_eq!(
                world(&grouped, &id),
                at.unwrap_or_else(|| panic!()),
                "seed {seed} {id}"
            );
        }
        let order = |s: &DesignScene, of: &[String]| -> Vec<String> {
            drawn(s)
                .into_iter()
                .map(|(id, _)| id)
                .filter(|id| of.contains(id))
                .collect()
        };
        let inside: Vec<String> = roots
            .iter()
            .flat_map(|r| {
                let mut all = s.descendants(r);
                all.push(r.clone());
                all
            })
            .collect();
        let outside: Vec<String> = drawn(&s)
            .into_iter()
            .map(|(id, _)| id)
            .filter(|id| !inside.contains(id))
            .collect();
        assert_eq!(order(&grouped, &inside), order(&s, &inside), "seed {seed}");
        assert_eq!(
            order(&grouped, &outside),
            order(&s, &outside),
            "seed {seed}"
        );

        let (ops, released) = grouped.ungroup_ops(&["new".to_owned()]);
        assert_eq!(released.len(), roots.len(), "seed {seed}");
        let back = apply(&grouped, &grouped.tidy_groups(ops));
        assert!(back.get("new").is_none(), "seed {seed}");
        let by_id = |s: &DesignScene| {
            let mut all = drawn(s);
            all.sort_by(|a, b| a.0.cmp(&b.0));
            all
        };
        assert_eq!(by_id(&back), by_id(&s), "seed {seed}");
        // Neighbours that share a parent go back exactly as they were.
        let parents: Vec<_> = roots.iter().map(|r| s.get(r).unwrap().parent()).collect();
        let same_parent = parents.windows(2).all(|w| w[0] == w[1]);
        let mut at: Vec<usize> = roots
            .iter()
            .map(|r| {
                children(&s, parents[0])
                    .iter()
                    .position(|c| c == r)
                    .unwrap_or(usize::MAX)
            })
            .collect();
        at.sort_unstable();
        if same_parent && at.windows(2).all(|w| w[1] == w[0] + 1) {
            let order = |s: &DesignScene| -> Vec<String> {
                drawn(s).into_iter().map(|(id, _)| id).collect()
            };
            assert_eq!(order(&back), order(&s), "seed {seed}");
        }
    }
}

#[test]
fn a_page_that_is_not_loaded_in_full_keeps_its_groups_as_stored() {
    let mut s = nested();
    let ops = s.delete_selection_ops(&ids(&["a"]));
    assert!(s.tidy_groups(ops.clone()).len() > ops.len());
    // The children that were not loaded would be deleted or moved along.
    s.truncated = true;
    assert_eq!(s.tidy_groups(ops.clone()).len(), ops.len());
}
