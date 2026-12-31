//! `apply_ops` against what the server stores (#453): after a batch that `needs_read_back`
//! lets through, the scene built locally must be the scene a read would build.
use super::*;
use crate::{api::ApiClient, runtime::EmbeddedServer};
use cboard_core::scene::MAX_READ_ROWS;
use std::collections::{BTreeMap, BTreeSet};

struct Live {
    rt: tokio::runtime::Runtime,
    api: ApiClient,
    project: String,
    page: String,
    next: u64,
    seed: u64,
    differs: BTreeSet<String>,
    broken: Vec<String>,
    proven: usize,
    _server: EmbeddedServer,
    _dir: tempfile::TempDir,
}

fn op(v: Value) -> SceneOp {
    serde_json::from_value(v).unwrap()
}

fn label(op: &SceneOp) -> String {
    let v = serde_json::to_value(op).unwrap();
    let name = v["op"].as_str().unwrap().to_owned();
    match op {
        SceneOp::Create { kind, .. } => format!("{name} {}", kind.as_str()),
        SceneOp::SetMeta { key, .. } => format!("{name} {key}"),
        _ => name,
    }
}

/// `meta` with its keys in order.
fn sorted(meta: &Value) -> BTreeMap<&String, &Value> {
    meta.as_object().into_iter().flatten().collect()
}

/// Everything the app shows of a scene, one line a thing.
fn shown_of(s: &DesignScene) -> Vec<String> {
    let mut out: Vec<String> = s
        .layers()
        .iter()
        .map(|l| {
            let n = &l.node;
            format!(
                "{} {} {:?} {} {:?} {:?} {:?} {} {} {} {:?} {:?}",
                n.id,
                n.kind,
                n.parent,
                n.position,
                n.title,
                n.text,
                sorted(&n.meta),
                l.depth,
                l.hidden,
                l.locked,
                l.local,
                l.world
            )
        })
        .collect();
    let mut library: Vec<String> = s
        .library
        .nodes
        .iter()
        .map(|n| {
            format!(
                "library {} {} {:?} {:?} {:?} {:?}",
                n.id,
                n.kind,
                n.parent,
                n.title,
                n.text,
                sorted(&n.meta)
            )
        })
        .collect();
    library.sort();
    out.extend(library);
    out.push(format!("styles {:?}", s.styles));
    out.push(format!("components {:?}", s.components()));
    out
}

impl Live {
    fn new(seed: u64) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let server = EmbeddedServer::start_without_background(dir.path(), Some(0)).unwrap();
        let api = ApiClient::new(server.base_url.clone()).unwrap();
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let (project, page) = rt.block_on(async {
            let project = api.create_project("Proof", "private").await.unwrap().id;
            let reply = api
                .write_scene_ops(&project, create_page_ops("One"))
                .await
                .unwrap();
            (project, created_page_id(&reply).unwrap())
        });
        Self {
            rt,
            api,
            project,
            page,
            next: 0,
            seed,
            differs: BTreeSet::new(),
            broken: Vec::new(),
            proven: 0,
            _server: server,
            _dir: dir,
        }
    }

    fn read(&self) -> SceneResponse {
        self.rt
            .block_on(self.api.fetch_scene(&self.project, Some(&self.page)))
            .unwrap()
    }

    fn scene(&self) -> DesignScene {
        DesignScene::new(&self.read(), &self.page)
    }

    fn cid(&mut self) -> String {
        self.next += 1;
        format!("c{}", self.next)
    }

    fn pick(&mut self, n: usize) -> usize {
        self.seed ^= self.seed << 13;
        self.seed ^= self.seed >> 7;
        self.seed ^= self.seed << 17;
        (self.seed % n.max(1) as u64) as usize
    }

    /// Writes `ops` and compares. Returns the ids created, or `None` for a refused batch.
    fn step(&mut self, ops: Vec<SceneOp>) -> Option<Vec<String>> {
        let before = self.scene();
        let pages = self.read().design_pages;
        let provable = !before.needs_read_back(&ops);
        let payload = serde_json::to_value(&ops).unwrap();
        let reply = self
            .rt
            .block_on(self.api.write_scene_ops(&self.project, payload))
            .map_err(|e| eprintln!("refused {}: {e}", label(&ops[0])))
            .ok()?;
        let created = created_nodes_from_reply(&reply);
        let local = shown_of(&before.apply_ops(&ops, &created));
        let after = self.read();
        let server = shown_of(&DesignScene::new(&after, &self.page));
        let same = local == server && pages == after.design_pages;
        if provable {
            self.proven += 1;
        }
        if !same {
            let what = ops.iter().map(label).collect::<Vec<_>>().join(" + ");
            self.differs.insert(what.clone());
            if provable {
                let ours = local.iter().find(|l| !server.contains(l));
                let theirs = server.iter().find(|l| !local.contains(l));
                self.broken
                    .push(format!("{what}\n  local {ours:?}\n  server {theirs:?}"));
            }
        }
        Some(created.into_iter().map(|c| c.node_id).collect())
    }

    fn make(&mut self, kind: &str, parent: &str, index: Option<usize>, meta: Value) -> String {
        let cid = self.cid();
        let ids = self.step(vec![op(
            json!({"op": "create", "kind": kind, "parent": parent,
            "index": index, "client_id": cid, "meta": meta}),
        )]);
        ids.unwrap_or_else(|| panic!("{kind} refused"))[0].clone()
    }

    fn set(&mut self, node: &str, key: &str, value: Value) {
        self.step(vec![op(
            json!({"op": "set_meta", "node": node, "key": key, "value": value}),
        )]);
    }
}

fn at(x: f64, y: f64) -> Value {
    json!({"x": x, "y": y, "w": 40.0, "h": 30.0})
}

fn fixed_cases(t: &mut Live) {
    let page = t.page.clone();
    let frame = t.make("Frame", &page, None, at(0.0, 0.0));
    let other = t.make("Frame", &page, Some(0), at(100.0, 0.0));
    let rect = t.make("VectorPath", &frame, Some(99), at(1.0, 1.0));
    let text = t.make("TextNode", &frame, Some(0), at(2.0, 2.0));
    let third = t.make("VectorPath", &frame, None, at(3.0, 3.0));

    // Meta: titles from every source, nulls, unknown keys, odd values.
    t.set(&text, "title", json!("Named"));
    t.set(&text, "title", Value::Null);
    t.set(&text, "title", json!(7));
    t.set(&text, "title", Value::Null);
    t.set(&frame, "name", json!("By name"));
    t.set(&frame, "title", json!("Over name"));
    t.set(&frame, "title", Value::Null);
    t.set(&frame, "name", Value::Null);
    t.set(&rect, "title", json!("é 漢 🦀".repeat(60)));
    t.set(&rect, "unknown_key", json!({"a": [1, null, -0.0]}));
    t.set(&rect, "unknown_key", Value::Null);
    t.set(&rect, "missing", Value::Null);
    for v in [json!(1e300), json!(-5), json!(u64::MAX), json!(0.1 + 0.2)] {
        t.set(&rect, "x", v);
    }
    t.set(&rect, "x", json!(4));
    t.set(&rect, "fill", json!("#ff0000"));
    t.set(&rect, "hidden", json!(true));
    t.set(&frame, "locked", json!(true));
    t.set(&rect, "text", json!("protected"));

    // Text.
    for (pos, delete, insert) in [
        (0, 0, "Hello\nworld"),
        (5, 1, " 🦀 "),
        (0, 3, ""),
        (99, 0, "x"),
        (0, 999, ""),
        (0, 0, "a\r\nb"),
    ] {
        t.step(vec![op(
            json!({"op": "edit_text", "node": text, "pos": pos,
            "delete": delete, "insert": insert}),
        )]);
    }
    t.step(vec![op(
        json!({"op": "mark", "node": text, "start": 0, "end": 1,
        "key": "bold", "value": true}),
    )]);
    let cid = t.cid();
    t.step(vec![op(
        json!({"op": "create", "kind": "TextNode", "parent": frame,
        "client_id": cid, "meta": {}, "text": "first\nsecond"}),
    )]);

    // Moves and reorders.
    for (node, parent, index) in [
        (&third, &frame, Some(0)),
        (&third, &frame, Some(1)),
        (&third, &frame, Some(2)),
        (&third, &frame, Some(50)),
        (&third, &frame, None),
        (&text, &other, Some(0)),
        (&text, &frame, Some(50)),
        (&rect, &page, Some(0)),
        (&rect, &frame, None),
        (&frame, &frame, None),
    ] {
        t.step(vec![op(
            json!({"op": "move", "node": node, "parent": parent, "index": index}),
        )]);
    }
    let first = t.make("VectorPath", &other, None, at(0.0, 0.0));
    t.make("VectorPath", &other, None, at(1.0, 0.0));
    t.make("VectorPath", &other, None, at(2.0, 0.0));
    t.step(vec![op(json!({"op": "delete", "node": first}))]);

    // Nested creates by client id, then a delete of the subtree.
    let (a, b, c) = (t.cid(), t.cid(), t.cid());
    let ids = t
        .step(vec![
            op(
                json!({"op": "create", "kind": "Group", "parent": page, "client_id": a,
                "meta": {"x": 5, "y": 5}}),
            ),
            op(
                json!({"op": "create", "kind": "Frame", "parent": format!("${a}"),
                "client_id": b, "meta": at(0.0, 0.0)}),
            ),
            op(
                json!({"op": "create", "kind": "VectorPath", "parent": format!("${b}"),
                "client_id": c, "meta": at(1.0, 1.0)}),
            ),
            op(
                json!({"op": "set_meta", "node": format!("${c}"), "key": "fill",
                "value": "#00ff00"}),
            ),
        ])
        .unwrap();
    t.set(&ids[0], "x", json!(30));
    t.step(vec![op(json!({"op": "delete", "node": ids[0]}))]);
    t.step(Vec::new());

    // Components, copies and overrides.
    let main = t.make("ComponentMaster", &page, None, at(200.0, 0.0));
    let part = t.make("VectorPath", &main, None, at(1.0, 1.0));
    let copy = t.make(
        "ComponentInstance",
        &page,
        None,
        json!({"component": main, "x": 300, "y": 0}),
    );
    t.make(
        "ComponentInstance",
        &frame,
        None,
        json!({"component": "kit:primary-button", "x": 0, "y": 0}),
    );
    t.set(&part, "fill", json!("#123456"));
    let inner = t
        .scene()
        .layers()
        .iter()
        .find(|l| l.node.id.contains('/'))
        .and_then(|l| cboard_core::component::split_virtual(&l.node.id).map(|(_, p)| p.to_owned()));
    let inner = inner.expect("a layer inside the copy");
    let key = cboard_core::component::override_key(&inner, cboard_core::component::Prop::Fill);
    t.set(&copy, &key, json!("#654321"));
    t.set(&copy, "x", json!(310));
    t.set(&copy, "component", json!(main));
    t.step(vec![op(json!({"op": "delete", "node": main}))]);
    t.step(vec![op(json!({"op": "delete", "node": copy}))]);

    // Auto layout.
    let stack = t.make(
        "Frame",
        &page,
        None,
        json!({"x": 0, "y": 200, "w": 200, "h": 100, "layout": "row"}),
    );
    let in_stack = t.make("VectorPath", &stack, None, at(90.0, 90.0));
    t.make("VectorPath", &stack, Some(0), at(80.0, 80.0));
    t.set(&in_stack, "w", json!(77));
    t.step(vec![op(
        json!({"op": "move", "node": in_stack, "parent": stack, "index": 0}),
    )]);
    t.step(vec![op(json!({"op": "delete", "node": in_stack}))]);
    t.set(&other, "layout", json!("column"));
    t.set(&other, "layout", Value::Null);

    // Styles.
    t.step(vec![op(
        json!({"op": "set_style", "name": "brand", "value": "#111111"}),
    )]);
    t.step(vec![op(
        json!({"op": "apply_style", "node": rect, "slot": "fill", "name": "brand"}),
    )]);
    t.step(vec![op(
        json!({"op": "set_style", "name": "brand", "value": "#222222"}),
    )]);
    t.set(&rect, "fill", json!("#333333"));
    t.step(vec![op(
        json!({"op": "rename_style", "name": "brand", "to": "ink"}),
    )]);
    t.step(vec![op(json!({"op": "delete_style", "name": "ink"}))]);

    // Pages.
    let pages: Vec<SceneOp> = serde_json::from_value(create_page_ops("Two")).unwrap();
    let two = t.step(pages).unwrap()[0].clone();
    t.set(&two, "title", json!("Renamed"));
    t.set(&page, "title", json!("Shown, renamed"));
    t.set(&page, "grid", json!(true));
    t.step(vec![op(json!({"op": "delete", "node": two}))]);
}

fn random_cases(t: &mut Live, steps: usize) {
    for _ in 0..steps {
        let s = t.scene();
        let real: Vec<(String, String, String)> = s
            .layers()
            .iter()
            .filter(|l| !is_virtual(&l.node.id))
            .map(|l| {
                (
                    l.node.id.clone(),
                    l.node.kind.clone(),
                    l.parent().to_owned(),
                )
            })
            .collect();
        if real.is_empty() {
            break;
        }
        let (id, kind, parent) = real[t.pick(real.len())].clone();
        let mut homes: Vec<String> = real
            .iter()
            .filter(|(_, k, _)| k == "Frame" || k == "Group")
            .map(|(i, ..)| i.clone())
            .collect();
        homes.push(t.page.clone());
        let home = homes[t.pick(homes.len())].clone();
        let index = [None, Some(0), Some(1), Some(2), Some(99)][t.pick(5)];
        let cid = t.cid();
        let value = [
            Value::Null,
            json!(3),
            json!(2.5),
            json!(-1000000),
            json!("Ünï"),
            json!("#abcdef"),
            json!(true),
        ][t.pick(7)]
        .clone();
        let key = [
            "x", "y", "w", "h", "title", "name", "fill", "opacity", "hidden", "locked", "zz",
        ][t.pick(11)];
        let made = ["Frame", "VectorPath", "TextNode", "Group"][t.pick(4)];
        let next = match t.pick(10) {
            0 | 1 => json!({"op": "create", "kind": made, "parent": home, "index": index,
                "client_id": cid, "meta": at(t.pick(500) as f64, 7.0)}),
            2 => json!({"op": "move", "node": id, "parent": home, "index": index}),
            3 => json!({"op": "move", "node": id, "parent": parent, "index": index}),
            4 if real.len() > 6 => json!({"op": "delete", "node": id}),
            5 if kind == "TextNode" => json!({"op": "edit_text", "node": id, "pos": t.pick(3),
                "delete": t.pick(2), "insert": "é\nz"}),
            _ => json!({"op": "set_meta", "node": id, "key": key, "value": value}),
        };
        t.step(vec![op(next)]);
    }
}

#[test]
fn what_apply_ops_builds_is_what_a_read_builds() {
    let mut fixed = Live::new(1);
    fixed_cases(&mut fixed);
    let mut random = Live::new(0x9e37_79b9_7f4a_7c15);
    let page = random.page.clone();
    random.make("Frame", &page, None, at(0.0, 0.0));
    random.make("VectorPath", &page, None, at(50.0, 0.0));
    random.make("TextNode", &page, None, at(90.0, 0.0));
    random_cases(&mut random, 400);
    for d in fixed.differs.iter().chain(&random.differs) {
        eprintln!("differs: {d}");
    }
    eprintln!("proven batches: {} and {}", fixed.proven, random.proven);
    let broken: Vec<&String> = fixed.broken.iter().chain(&random.broken).collect();
    assert!(
        broken.is_empty(),
        "{} provable batches differ\n{broken:#?}",
        broken.len()
    );
    assert!(
        fixed.proven > 40 && random.proven > 200,
        "most edits are proven"
    );
}

/// A read stops at [`MAX_READ_ROWS`] and says so, which makes the page read-only.
#[test]
fn a_page_that_outgrows_one_read_is_read_again() {
    let create = [op(json!({"op": "create", "kind": "Frame", "parent": "p",
        "meta": at(0.0, 0.0)}))];
    for (layers, outgrows) in [(MAX_READ_ROWS - 1, false), (MAX_READ_ROWS, true)] {
        let nodes: Vec<SceneNode> = (0..layers)
            .map(|i| SceneNode {
                id: format!("{i}@1"),
                kind: "Frame".into(),
                parent: Some("p".into()),
                position: i as i64,
                title: String::new(),
                text: String::new(),
                meta: json!({}),
            })
            .collect();
        let scene = DesignScene::from_nodes("p", false, &nodes);
        assert_eq!(scene.needs_read_back(&create), outgrows, "{layers} layers");
    }
}
