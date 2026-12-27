use super::*;

struct Node(String, &'static str, Option<String>, i64, Value, String);

fn node(id: &str, kind: &'static str, parent: &str, position: i64, meta: Value) -> Node {
    let parent = (!parent.is_empty()).then(|| parent.to_owned());
    Node(id.into(), kind, parent, position, meta, String::new())
}

fn sources(nodes: &[Node]) -> Vec<Source<'_>> {
    nodes
        .iter()
        .map(|n| Source {
            id: &n.0,
            kind: SceneNodeKind::parse(n.1),
            parent: n.2.as_deref(),
            position: n.3,
            meta: &n.4,
            text: &n.5,
        })
        .collect()
}

fn expand_all(nodes: &[Node], copies: &[&str]) -> Expansion {
    expand(&sources(nodes), copies)
}

fn at(x: f64, y: f64, w: f64, h: f64) -> Value {
    json!({"x": x, "y": y, "w": w, "h": h})
}

/// Main `1@1` (100 x 50): a rectangle `2@1` and a text `3@1` in a group `4@1`.
fn button() -> Vec<Node> {
    let mut label = node("3@1", "TextNode", "4@1", 0, at(10.0, 5.0, 40.0, 20.0));
    label.5 = "OK".into();
    vec![
        node(
            "1@1",
            "ComponentMaster",
            "",
            0,
            json!({"x": 0, "y": 0, "w": 100, "h": 50, "title": "Button", "fill": "#111111"}),
        ),
        node("2@1", "VectorPath", "1@1", 0, at(0.0, 0.0, 100.0, 50.0)),
        node("4@1", "Group", "1@1", 1, json!({"x": 20, "y": 10})),
        label,
    ]
}

fn copy_of(id: &str, main: &str, meta: Value) -> Node {
    let mut all = json!({"component": main, "x": 300, "y": 10});
    all.as_object_mut()
        .unwrap()
        .extend(meta.as_object().unwrap().clone());
    node(id, "ComponentInstance", "9@9", 0, all)
}

fn layer<'a>(e: &'a Expansion, id: &str) -> &'a Virtual {
    e.layers
        .iter()
        .find(|l| l.id == id)
        .unwrap_or_else(|| panic!("{id}: {:?}", e.layers))
}

#[test]
fn a_copy_has_the_layers_of_its_main_under_virtual_ids() {
    let mut nodes = button();
    nodes.push(copy_of("5@1", "1@1", json!({})));
    let e = expand_all(&nodes, &["5@1"]);
    let ids: Vec<(&str, &str)> = e
        .layers
        .iter()
        .map(|l| (l.id.as_str(), l.parent.as_str()))
        .collect();
    assert_eq!(
        ids,
        [
            ("5@1/2@1", "5@1"),
            ("5@1/4@1", "5@1"),
            ("5@1/3@1", "5@1/4@1")
        ]
    );
    let info = &e.copies["5@1"];
    assert_eq!(
        (info.state, info.title.as_str()),
        (CopyState::Ready, "Button")
    );
    assert_eq!(info.shown["w"], json!(100.0));
    assert_eq!(info.shown["h"], json!(50.0));
    assert_eq!(info.shown["fill"], "#111111");
    assert_eq!(layer(&e, "5@1/3@1").text, "OK");
}

#[test]
fn overrides_apply_to_one_layer_and_unknown_ones_are_ignored() {
    let mut nodes = button();
    nodes.push(copy_of(
        "5@1",
        "1@1",
        json!({
            "override:3@1:text": "Save",
            "override:3@1:fill": "#ff0000",
            "override:2@1:stroke": "#00ff00",
            "override:4@1:hidden": true,
            "override:77@1:text": "gone",
            "override:nonsense": 1,
        }),
    ));
    let e = expand_all(&nodes, &["5@1"]);
    assert_eq!(layer(&e, "5@1/3@1").text, "Save");
    assert_eq!(layer(&e, "5@1/3@1").meta["fill"], "#ff0000");
    assert_eq!(layer(&e, "5@1/2@1").meta["stroke"], "#00ff00");
    assert_eq!(layer(&e, "5@1/4@1").meta["hidden"], true);
    assert_eq!(e.layers.len(), 3);
}

#[test]
fn a_resized_copy_scales_like_a_resized_group() {
    let mut nodes = button();
    nodes.push(copy_of("5@1", "1@1", json!({"w": 200, "h": 100})));
    let e = expand_all(&nodes, &["5@1"]);
    let rect = &layer(&e, "5@1/2@1").meta;
    assert_eq!(
        (rect["w"].as_f64(), rect["h"].as_f64()),
        (Some(200.0), Some(100.0))
    );
    assert_eq!(layer(&e, "5@1/4@1").meta["x"].as_f64(), Some(40.0));
    assert_eq!(layer(&e, "5@1/3@1").meta["x"].as_f64(), Some(20.0));
    assert_eq!(layer(&e, "5@1/3@1").meta["w"].as_f64(), Some(80.0));
}

#[test]
fn a_component_inside_another_takes_overrides_from_both() {
    let mut nodes = button();
    let mut inner = copy_of(
        "11@1",
        "1@1",
        json!({"override:3@1:text": "Inner", "override:3@1:fill": "#222222"}),
    );
    inner.2 = Some("10@1".into());
    nodes.push(node(
        "10@1",
        "ComponentMaster",
        "",
        0,
        at(0.0, 0.0, 200.0, 80.0),
    ));
    nodes.push(inner);
    nodes.push(copy_of(
        "5@1",
        "10@1",
        json!({"override:11@1/3@1:text": "Outer"}),
    ));
    let e = expand_all(&nodes, &["5@1"]);
    let label = layer(&e, "5@1/11@1/3@1");
    assert_eq!(label.text, "Outer");
    assert_eq!(label.meta["fill"], "#222222");
    assert_eq!(layer(&e, "5@1/11@1").meta["override:3@1:text"], "Outer");
    assert_eq!(e.copies["5@1/11@1"].state, CopyState::Ready);
}

#[test]
fn a_missing_main_and_a_loop_are_marked_and_end() {
    let mut a_in_b = copy_of("11@1", "20@1", json!({}));
    a_in_b.2 = Some("10@1".into());
    let mut b_in_a = copy_of("21@1", "10@1", json!({}));
    b_in_a.2 = Some("20@1".into());
    let nodes = vec![
        node("10@1", "ComponentMaster", "", 0, json!({})),
        node("20@1", "ComponentMaster", "", 1, json!({})),
        a_in_b,
        b_in_a,
        copy_of("5@1", "10@1", json!({})),
        copy_of("6@1", "99@1", json!({})),
    ];
    let e = expand_all(&nodes, &["5@1", "6@1"]);
    assert_eq!(e.copies["6@1"].state, CopyState::Missing);
    assert_eq!(e.copies["6@1"].shown["w"], json!(160.0));
    assert_eq!(e.copies["5@1/11@1/21@1"].state, CopyState::Loop);
    assert_eq!(e.layers.len(), 2);
}

#[test]
fn the_layer_limit_holds() {
    let mut nodes = vec![node("10@1", "ComponentMaster", "", 0, json!({}))];
    for i in 0..300 {
        nodes.push(node(&format!("{i}@2"), "VectorPath", "10@1", i, json!({})));
    }
    let ids: Vec<String> = (0..100).map(|i| format!("{i}@3")).collect();
    nodes.extend(ids.iter().map(|id| copy_of(id, "10@1", json!({}))));
    let ids: Vec<&str> = ids.iter().map(String::as_str).collect();
    let e = expand_all(&nodes, &ids);
    assert_eq!(e.layers.len(), MAX_COPIED_LAYERS);
    assert_eq!(e.copies["99@3"].state, CopyState::TooLarge);
}

#[test]
fn override_keys_and_values_are_checked() {
    let key = override_key(
        "100000@18446744073709551615/200000@18446744073709551615",
        Prop::Text,
    );
    assert!(key.len() > 64);
    assert!(check_override(&key, &json!("hi")).is_ok());
    assert!(check_override(&key, &Value::Null).is_ok());
    assert!(check_override(&key, &json!(1)).is_err());
    assert!(check_override("override:x:text", &json!("hi")).is_err());
    assert!(check_override("override:1@1:size", &json!("hi")).is_err());
    assert!(check_override("override:1@1:hidden", &json!("yes")).is_err());
    assert!(check_override("override:1@1:fill", &json!("x".repeat(65))).is_err());
}

#[test]
fn reaching_follows_copies_and_ends_on_loops() {
    let uses = |m: &str| match m {
        "a" => vec!["b".to_owned()],
        "b" => vec!["c".to_owned(), "a".to_owned()],
        _ => Vec::new(),
    };
    assert!(reaches("a", "c", uses));
    assert!(reaches("a", "a", uses));
    assert!(!reaches("c", "a", uses));
    assert!(!reaches("a", "z", uses));
}

/// Main `1@1`: a row with padding 10 that fits its label `3@1` (fit) and a 20 x 20 icon `2@1`.
fn hugging_button() -> Vec<Node> {
    let mut label = node(
        "3@1",
        "TextNode",
        "1@1",
        1,
        json!({"x": 30, "y": 10, "w": 1, "h": 1, "layout_w": "fit", "layout_h": "fit"}),
    );
    label.5 = "mm".into();
    vec![
        node(
            "1@1",
            "ComponentMaster",
            "",
            0,
            json!({"x": 0, "y": 0, "w": 1, "h": 1, "layout": "row", "layout_padding": 10,
                "layout_w": "fit", "layout_h": "fit"}),
        ),
        node("2@1", "VectorPath", "1@1", 0, at(10.0, 10.0, 20.0, 20.0)),
        label,
    ]
}

fn wh(meta: &Value) -> (f64, f64) {
    (meta["w"].as_f64().unwrap(), meta["h"].as_f64().unwrap())
}

#[test]
fn a_copy_of_a_stack_grows_with_its_own_text() {
    let mut nodes = hugging_button();
    nodes.push(copy_of("8@1", "1@1", json!({})));
    nodes.push(copy_of("9@1", "1@1", json!({"override:3@1:text": "mmmm"})));
    let e = expand_all(&nodes, &["8@1", "9@1"]);
    // "m" is 0.87 em wide at 16 px: 28 for two and 56 for four, one line is 20 high.
    assert_eq!(wh(&e.copies["8@1"].shown), (68.0, 40.0));
    assert_eq!(wh(&e.copies["9@1"].shown), (96.0, 40.0));
    let label = &layer(&e, "9@1/3@1").meta;
    assert_eq!(
        (label["x"].as_f64(), label["w"].as_f64()),
        (Some(30.0), Some(56.0))
    );
}

#[test]
fn a_resized_copy_of_a_stack_lays_out_again_instead_of_scaling() {
    let mut nodes = hugging_button();
    nodes[0].4["layout_justify"] = json!("end");
    nodes.push(copy_of("8@1", "1@1", json!({"w": 200, "h": 80})));
    let e = expand_all(&nodes, &["8@1"]);
    assert_eq!(wh(&e.copies["8@1"].shown), (200.0, 80.0));
    let icon = &layer(&e, "8@1/2@1").meta;
    assert_eq!(wh(icon), (20.0, 20.0), "a layer in a stack keeps its size");
    assert_eq!(icon["x"].as_f64(), Some(200.0 - 10.0 - 28.0 - 20.0));
}

#[test]
fn a_copy_inside_a_stack_component_is_placed_by_its_real_size() {
    let mut nodes = hugging_button();
    nodes.push(node(
        "5@1",
        "ComponentMaster",
        "",
        0,
        json!({"x": 0, "y": 0, "w": 1, "h": 1, "layout": "row", "layout_gap": 5,
            "layout_w": "fit", "layout_h": "fit"}),
    ));
    let mut inner = copy_of("6@1", "1@1", json!({"x": 0, "y": 0}));
    inner.2 = Some("5@1".into());
    let mut after = node("7@1", "VectorPath", "5@1", 1, at(0.0, 0.0, 10.0, 10.0));
    after.3 = 1;
    nodes.extend([inner, after]);
    nodes.push(copy_of(
        "9@1",
        "5@1",
        json!({"override:6@1/3@1:text": "mmmm"}),
    ));
    let e = expand_all(&nodes, &["9@1"]);
    assert_eq!(wh(&e.copies["9@1/6@1"].shown), (96.0, 40.0));
    assert_eq!(layer(&e, "9@1/7@1").meta["x"].as_f64(), Some(101.0));
    assert_eq!(wh(&e.copies["9@1"].shown), (111.0, 40.0));
}

#[test]
fn copies_that_hold_each_other_have_a_size_that_does_not_feed_on_itself() {
    let hug = |id: &str, w: f64| {
        node(
            id,
            "ComponentMaster",
            "",
            0,
            json!({"w": w, "h": w, "layout": "row", "layout_padding": 10,
                "layout_w": "fit", "layout_h": "fit"}),
        )
    };
    let inside = |id: &str, parent: &str, of: &str| {
        let mut n = copy_of(id, of, json!({}));
        n.2 = Some(parent.into());
        n
    };
    let width = |stored: f64| {
        let nodes = [
            hug("1@1", stored),
            hug("2@1", stored),
            inside("3@1", "1@1", "2@1"),
            inside("4@1", "2@1", "1@1"),
        ];
        wh(&expand_all(&nodes, &["3@1"]).copies["3@1"].shown).0
    };
    assert_eq!(width(50.0), width(5000.0));
}

#[test]
fn a_filling_copy_outside_a_stack_is_measured_by_its_contents() {
    let width = |stored: f64| {
        let mut nodes = hugging_button();
        nodes[0].4["w"] = json!(stored);
        nodes.push(node("8@1", "Group", "", 0, json!({"x": 0, "y": 0})));
        let mut copy = copy_of("9@1", "1@1", json!({"layout_w": "fill"}));
        copy.2 = Some("8@1".into());
        nodes.push(copy);
        measure(&sources(&nodes), &[vec!["9@1"]])["9@1"].0
    };
    assert_eq!(width(50.0), 68.0);
    assert_eq!(width(5000.0), 68.0);
}

#[test]
fn measuring_stops_at_the_layer_limit_of_each_group() {
    let mut nodes = vec![node(
        "1@1",
        "ComponentMaster",
        "",
        0,
        at(0.0, 0.0, 9.0, 9.0),
    )];
    for i in 0..5_000 {
        nodes.push(node(
            &format!("2@{i}"),
            "VectorPath",
            "1@1",
            i,
            at(0.0, 0.0, 9.0, 9.0),
        ));
    }
    let ids: Vec<String> = (0..10).map(|i| format!("3@{i}")).collect();
    for (i, id) in ids.iter().enumerate() {
        nodes.push(copy_of(id, "1@1", json!({"h": i})));
    }
    let ids: Vec<&str> = ids.iter().map(String::as_str).collect();
    let all = sources(&nodes);
    let sizes = measure(&all, std::slice::from_ref(&ids));
    assert_eq!(sizes["3@3"], (9.0, 3.0));
    assert_eq!(sizes["3@4"], (DEFAULT_SIZE.0, 4.0), "past the limit");
    // What other groups hold changes nothing, so every computer gets the same.
    let more = measure(&all, &[ids[5..].to_vec(), ids[..5].to_vec()]);
    assert_eq!(more["3@8"], (9.0, 8.0));
    assert_eq!(more["3@9"], (DEFAULT_SIZE.0, 9.0));
    assert_eq!(more["3@4"], (DEFAULT_SIZE.0, 4.0));
}

#[test]
fn a_very_deep_main_is_cut_off_and_marked() {
    let mut nodes = vec![node(
        "1@1",
        "ComponentMaster",
        "",
        0,
        at(0.0, 0.0, 9.0, 9.0),
    )];
    for i in 2..20_000 {
        nodes.push(node(
            &format!("{i}@1"),
            "Frame",
            &format!("{}@1", i - 1),
            0,
            at(0.0, 0.0, 9.0, 9.0),
        ));
    }
    nodes.push(copy_of("9@9", "1@1", json!({})));
    // Half of what the main thread has on Windows.
    let e = std::thread::Builder::new()
        .stack_size(512 * 1024)
        .spawn(move || expand_all(&nodes, &["9@9"]))
        .unwrap()
        .join()
        .unwrap();
    assert_eq!(e.copies["9@9"].state, CopyState::TooLarge);
    assert!(e.layers.len() < 1000);
}
