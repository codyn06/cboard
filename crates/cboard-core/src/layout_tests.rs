use super::*;
use serde_json::json;

use SceneNodeKind as K;

/// `(kind, parent, meta, text)`.
type Spec = (K, Option<usize>, Value, &'static str);

fn nodes(spec: &[Spec]) -> Vec<Node<'_>> {
    spec.iter()
        .map(|(kind, parent, meta, text)| Node {
            kind: Some(*kind),
            parent: *parent,
            meta,
            text,
            size: None,
        })
        .collect()
}

/// Writes the changes back and returns the boxes; a second pass must change nothing.
fn solve(spec: &mut [Spec]) -> Vec<[f64; 4]> {
    let changed = changes(&nodes(spec));
    for t in changed {
        spec[t.node].2[t.key] = json!(t.value);
    }
    assert_eq!(changes(&nodes(spec)), [], "the layout settles");
    spec.iter()
        .map(|s| ["x", "y", "w", "h"].map(|k| s.2[k].as_f64().unwrap_or(-1.0)))
        .collect()
}

fn frame(meta: Value) -> Spec {
    (K::Frame, None, meta, "")
}

fn rect(parent: usize, mut extra: Value) -> Spec {
    for (k, v) in [("x", 7), ("y", 7), ("w", 10), ("h", 20)] {
        if extra.get(k).is_none() {
            extra[k] = json!(v);
        }
    }
    (K::VectorPath, Some(parent), extra, "")
}

#[test]
fn a_row_places_children_with_padding_gap_alignment_and_justify() {
    let stack = |justify: &str, align: &str| {
        frame(
            json!({"x": 100, "y": 100, "w": 100, "h": 60, "layout": "row", "layout_gap": 4,
            "layout_padding": 8, "layout_align": align, "layout_justify": justify}),
        )
    };
    let at = |justify: &str, align: &str| {
        let mut spec = vec![
            stack(justify, align),
            rect(0, json!({})),
            rect(0, json!({"h": 10})),
        ];
        let boxes = solve(&mut spec);
        assert_eq!(boxes[0], [100.0, 100.0, 100.0, 60.0], "the frame stays");
        [boxes[1], boxes[2]]
    };
    assert_eq!(
        at("start", "start"),
        [[8.0, 8.0, 10.0, 20.0], [22.0, 8.0, 10.0, 10.0]]
    );
    assert_eq!(
        at("center", "center"),
        [[38.0, 20.0, 10.0, 20.0], [52.0, 25.0, 10.0, 10.0]]
    );
    assert_eq!(
        at("end", "end"),
        [[68.0, 32.0, 10.0, 20.0], [82.0, 42.0, 10.0, 10.0]]
    );
    assert_eq!(
        at("space_between", "start"),
        [[8.0, 8.0, 10.0, 20.0], [82.0, 8.0, 10.0, 10.0]]
    );
}

#[test]
fn fit_and_fill_size_a_column() {
    let mut spec = vec![
        frame(json!({"w": 100, "h": 100, "layout": "column", "layout_padding": [1, 2, 3, 4]})),
        rect(0, json!({"layout_w": "fill", "layout_h": "fill"})),
        rect(0, json!({"layout_h": "fill"})),
        rect(0, json!({})),
    ];
    let boxes = solve(&mut spec);
    // 100 - 4 of padding - 20 fixed = 76, shared as 38 and 38.
    assert_eq!(boxes[1], [4.0, 1.0, 94.0, 38.0]);
    assert_eq!(boxes[2], [4.0, 39.0, 10.0, 38.0]);
    assert_eq!(boxes[3], [4.0, 77.0, 10.0, 20.0]);
}

#[test]
fn fill_inside_a_fitting_stack_keeps_its_length_and_takes_the_width() {
    let mut spec = vec![
        frame(json!({"layout": "column", "layout_w": "fit", "layout_h": "fit"})),
        rect(0, json!({"layout_w": "fill", "layout_h": "fill", "w": 500})),
        rect(0, json!({"w": 40})),
    ];
    let boxes = solve(&mut spec);
    assert_eq!(boxes[0][2..], [40.0, 40.0]);
    assert_eq!(boxes[1], [0.0, 0.0, 40.0, 20.0]);

    // When every child fills, their own widths count.
    let mut spec = vec![
        frame(json!({"layout": "column", "layout_w": "fit", "layout_h": "fit"})),
        rect(0, json!({"layout_w": "fill", "w": 30})),
        rect(0, json!({"layout_w": "fill", "w": 50})),
    ];
    assert_eq!(solve(&mut spec)[1][2], 50.0);
}

#[test]
fn nested_stacks_size_bottom_up_and_place_top_down() {
    let mut spec = vec![
        frame(
            json!({"w": 1, "h": 1, "layout": "row", "layout_w": "fit", "layout_h": "fit",
            "layout_gap": 5}),
        ),
        (
            K::Frame,
            Some(0),
            json!({"layout": "column", "layout_w": "fit", "layout_h": "fit", "layout_padding": 2}),
            "",
        ),
        rect(1, json!({})),
        rect(1, json!({"w": 30})),
        rect(0, json!({"layout_h": "fill"})),
    ];
    let boxes = solve(&mut spec);
    assert_eq!(boxes[1], [0.0, 0.0, 34.0, 44.0]);
    assert_eq!(boxes[3], [2.0, 22.0, 30.0, 20.0]);
    assert_eq!(boxes[4], [39.0, 0.0, 10.0, 44.0]);
    assert_eq!(boxes[0][2..], [49.0, 44.0]);
}

#[test]
fn a_filling_stack_in_a_fitting_one_settles() {
    let mut spec = vec![
        frame(json!({"layout": "row", "layout_w": "fit"})),
        (
            K::Frame,
            Some(0),
            json!({"layout": "row", "layout_w": "fill"}),
            "",
        ),
        rect(1, json!({"layout_w": "fill", "w": 10})),
        rect(1, json!({"layout_w": "fill", "w": 31})),
    ];
    let boxes = solve(&mut spec);
    assert_eq!([boxes[2][2], boxes[3][2]], [10.0, 31.0]);
}

#[test]
fn hidden_and_absolute_children_take_no_room_and_a_group_is_one_box() {
    let mut spec = vec![
        frame(json!({"w": 200, "h": 50, "layout": "row", "layout_gap": 1})),
        rect(0, json!({"hidden": true})),
        (K::Group, Some(0), json!({"x": 0, "y": 0}), ""),
        rect(2, json!({"x": -5, "y": 3})),
        rect(2, json!({"x": 20, "y": 9})),
        rect(0, json!({"layout_absolute": true})),
        rect(0, json!({"locked": true})),
    ];
    let boxes = solve(&mut spec);
    assert_eq!(boxes[1][..2], [7.0, 7.0]);
    assert_eq!(boxes[5][..2], [7.0, 7.0]);
    // The group's contents start at (-5, 3) from its origin and are 35 wide.
    assert_eq!(boxes[2][..2], [5.0, -3.0]);
    assert_eq!(boxes[3][..2], [-5.0, 3.0]);
    assert_eq!(boxes[6][..2], [36.0, 0.0]);
}

#[test]
fn text_is_estimated_from_its_characters() {
    assert_eq!(text_size("abcde", &json!({})), (45, 20));
    assert_eq!(text_size("abcde\nab", &json!({"font_size": 32})), (90, 80));
    // Widths measured at 16 px: the wider of Segoe UI and Arial.
    for (label, drawn) in [
        ("Continue", 64.1),
        ("Continue with something longer", 228.0),
        ("Welcome back", 104.9),
        ("Supporting text for this card.", 202.2),
        ("WWW MMM 1234", 131.2),
        ("Search components", 142.3),
        ("illicit fill", 53.2),
    ] {
        let width = text_size(label, &json!({})).0 as f64;
        assert!(width >= drawn && width <= drawn * 1.06, "{label}: {width}");
    }
    let mut spec = vec![
        frame(json!({"layout": "column", "layout_w": "fit", "layout_h": "fit"})),
        (
            K::TextNode,
            Some(0),
            json!({"layout_w": "fit", "layout_h": "fit"}),
            "abcde",
        ),
    ];
    assert_eq!(solve(&mut spec)[1], [0.0, 0.0, 45.0, 20.0]);
}

#[test]
fn hostile_values_are_unset_or_clamped_and_loops_end() {
    let mut spec = vec![
        frame(
            json!({"w": "wide", "h": 1e300, "layout": "row", "layout_gap": -50,
            "layout_padding": {"a": 1}, "layout_align": 7, "layout_justify": [1]}),
        ),
        rect(0, json!({"w": -4, "h": 1e300, "layout_w": 3})),
        (K::Frame, Some(3), json!({"layout": "row"}), ""),
        (K::Frame, Some(2), json!({"layout": "row"}), ""),
        (K::Frame, Some(99), json!({"layout": "diagonal"}), ""),
    ];
    let boxes = solve(&mut spec);
    assert_eq!(boxes[1], [0.0, 0.0, -4.0, 1e300]);
    assert_eq!(boxes[2], [-1.0; 4]);
}

#[test]
fn deep_and_wide_trees_end_quickly() {
    let mut spec = vec![frame(
        json!({"layout": "column", "layout_w": "fit", "layout_h": "fit"}),
    )];
    for i in 0..10_000 {
        spec.push((
            K::Frame,
            Some(i),
            json!({"layout": "column", "layout_w": "fit", "layout_h": "fit"}),
            "",
        ));
    }
    spec.extend((0..10_000).map(|_| rect(10_000, json!({}))));
    let started = std::time::Instant::now();
    let boxes = solve(&mut spec);
    assert_eq!(boxes[0][3], 200_000.0);
    assert!(started.elapsed().as_secs() < 5, "{:?}", started.elapsed());
}

#[test]
fn a_tree_without_stacks_is_left_alone() {
    let spec = [frame(json!({"w": 5})), rect(0, json!({}))];
    assert_eq!(targets(&nodes(&spec)), []);
}

#[test]
fn an_instance_without_a_size_keeps_having_none() {
    let spec = [
        frame(json!({"w": 100, "h": 100, "layout": "row"})),
        (K::ComponentInstance, Some(0), json!({}), ""),
    ];
    // Its size is then its main's, which a stored one would override.
    let keys: Vec<_> = targets(&nodes(&spec)).iter().map(|t| t.key).collect();
    assert_eq!(keys, ["x", "y"]);
}

#[test]
fn any_tree_settles_after_one_write() {
    // Two computers would go on answering each other if a written layout gave another one.
    let mut state = 7u64;
    let mut pick = |n: usize| {
        state = state
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        (state >> 33) as usize % n
    };
    for _ in 0..4000 {
        let mut spec: Vec<Spec> = Vec::new();
        for i in 0..2 + pick(9) {
            let kind = match pick(6) {
                _ if i == 0 => K::Frame,
                0 | 1 => K::Frame,
                2 => K::Group,
                3 => K::TextNode,
                4 => K::ComponentInstance,
                _ => K::VectorPath,
            };
            let holders: Vec<usize> = (0..i)
                .filter(|&p| matches!(spec[p].0, K::Frame | K::Group))
                .collect();
            let parent = (i > 0).then(|| holders[pick(holders.len())]);
            let mut meta = json!({"x": pick(90), "y": pick(90)});
            for key in ["w", "h"] {
                if pick(4) > 0 {
                    meta[key] = json!(pick(200) + 1);
                }
            }
            for key in [WIDTH_MODE, HEIGHT_MODE] {
                meta[key] = json!(["fixed", "fit", "fill"][pick(3)]);
            }
            if kind == K::Frame {
                meta[LAYOUT] = json!(["row", "column", "none"][pick(3)]);
                meta[GAP] = json!(pick(12));
                meta[PADDING] = json!(pick(12));
                meta[ALIGN] = json!(["start", "center", "end"][pick(3)]);
                meta[JUSTIFY] = json!(["start", "center", "end", "space_between"][pick(4)]);
            }
            spec.push((kind, parent, meta, "some words"));
        }
        let shown = format!("{spec:?}");
        for t in changes(&nodes(&spec)) {
            spec[t.node].2[t.key] = json!(t.value);
        }
        assert_eq!(changes(&nodes(&spec)), [], "{shown}");
    }
}
