//! Opening a project reads only the page it shows (#451).
use cboard_desktop_gpui::{
    api::ApiClient,
    runtime::EmbeddedServer,
    scene::{create_page_ops, created_page_id, DesignScene},
};
use serde_json::{json, Value};
use std::{
    alloc::{GlobalAlloc, Layout, System},
    sync::atomic::{AtomicUsize, Ordering::Relaxed},
    time::Instant,
};

/// Counts the Rust heap of this process, the embedded server included.
struct Counting;
static LIVE: AtomicUsize = AtomicUsize::new(0);
static PEAK: AtomicUsize = AtomicUsize::new(0);

unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, l: Layout) -> *mut u8 {
        let now = LIVE.fetch_add(l.size(), Relaxed) + l.size();
        PEAK.fetch_max(now, Relaxed);
        System.alloc(l)
    }
    unsafe fn dealloc(&self, p: *mut u8, l: Layout) {
        LIVE.fetch_sub(l.size(), Relaxed);
        System.dealloc(p, l)
    }
}

#[global_allocator]
static HEAP: Counting = Counting;

fn live_mb() -> f64 {
    LIVE.load(Relaxed) as f64 / 1e6
}

struct Live {
    rt: tokio::runtime::Runtime,
    api: ApiClient,
    project: String,
    server: EmbeddedServer,
    _dir: tempfile::TempDir,
}

impl Live {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let server = EmbeddedServer::start_without_background(dir.path(), Some(0)).unwrap();
        let api = ApiClient::new(server.base_url.clone()).unwrap();
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let project = rt
            .block_on(api.create_project("Open", "private"))
            .unwrap()
            .id;
        Self {
            rt,
            api,
            project,
            server,
            _dir: dir,
        }
    }

    /// Writes `ops` and returns the ids they created by client id.
    fn write(&self, ops: Value) -> std::collections::HashMap<String, String> {
        let reply = self
            .rt
            .block_on(self.api.write_scene_ops(&self.project, ops))
            .unwrap();
        reply
            .created
            .into_iter()
            .filter_map(|c| Some((c.client_id?, c.node_id)))
            .collect()
    }

    fn page(&self, title: &str) -> String {
        let reply = self
            .rt
            .block_on(
                self.api
                    .write_scene_ops(&self.project, create_page_ops(title)),
            )
            .unwrap();
        created_page_id(&reply).unwrap()
    }

    fn close(mut self) {
        drop(self.api);
        self.server.shutdown();
    }
}

fn notebook(title: &str) -> Value {
    json!([
        {"op": "create", "kind": "NotebookDoc", "client_id": "nb",
         "meta": {"title": title, "format": "notebook"}},
        {"op": "create", "kind": "SpatialCanvas", "client_id": "p", "parent": "$nb"},
        {"op": "create", "kind": "RichBlock", "client_id": "b", "parent": "$p",
         "meta": {"block": "paragraph"}, "text": "a note"},
        {"op": "create", "kind": "InkLayer", "client_id": "ink", "parent": "$p"}
    ])
}

fn frame(parent: &str, id: &str) -> Value {
    json!({"op": "create", "kind": "Frame", "client_id": id, "parent": parent,
        "meta": {"x": 0, "y": 0, "w": 50, "h": 50}})
}

#[test]
fn opening_a_project_reads_the_shown_page_and_not_the_notebooks() {
    let live = Live::new();
    let note = live.write(notebook("Notes"));
    let first = live.page("One");
    let second = live.page("Two");
    let one = live.write(json!([frame(&first, "a")]));
    let two = live.write(json!([frame(&second, "b")]));

    let open = |wanted: Option<&str>| {
        let (root, resp) = live
            .rt
            .block_on(live.api.fetch_open_scene(&live.project, wanted))
            .unwrap();
        let ids: Vec<String> = resp.nodes.iter().map(|n| n.id.clone()).collect();
        assert_eq!(
            resp.designs,
            [first.clone(), second.clone()],
            "the page list is whole"
        );
        (root, ids)
    };
    let (root, ids) = open(None);
    assert_eq!(root.as_deref(), Some(first.as_str()));
    assert!(ids.contains(&one["a"]));
    for other in [&note["nb"], &note["b"], &two["b"]] {
        assert!(!ids.contains(other), "{other} is not on the shown page");
    }
    // The page asked for wins; one that is gone falls back to the first.
    let (root, ids) = open(Some(&second));
    assert_eq!(root.as_deref(), Some(second.as_str()));
    assert!(ids.contains(&two["b"]) && !ids.contains(&one["a"]));
    let (root, _) = open(Some("9@9"));
    assert_eq!(root.as_deref(), Some(first.as_str()));
    live.close();
}

#[test]
fn a_project_without_a_canvas_opens_without_reading_its_notebooks() {
    let live = Live::new();
    live.write(notebook("Notes"));
    let (root, resp) = live
        .rt
        .block_on(live.api.fetch_open_scene(&live.project, None))
        .unwrap();
    assert_eq!(root, None);
    assert!(resp.nodes.is_empty() && resp.designs.is_empty() && resp.canvases.is_empty());
    live.close();
}

/// `cargo test --release -p cboard-desktop-gpui --test open_scene -- --ignored --nocapture`.
#[test]
#[ignore = "timing report, run with --release --ignored --nocapture"]
fn open_project_timing() {
    let live = Live::new();
    let page = live.page("Design");
    for f in 0..15 {
        let mut ops = vec![frame(&page, "f")];
        for g in 0..11 {
            ops.push(json!({"op": "create", "kind": "Group", "client_id": format!("g{g}"), "parent": "$f"}));
            for l in 0..14 {
                ops.push(
                    json!({"op": "create", "kind": "Frame", "parent": format!("$g{g}"),
                    "meta": {"x": l + f, "y": g, "w": 5, "h": 5}}),
                );
            }
        }
        live.write(Value::Array(ops));
    }
    let mut ink = String::new();
    for n in 0..40 {
        ink = live.write(notebook(&format!("Notebook {n}")))["ink"].clone();
    }
    let points: Vec<Value> = (0..80)
        .map(|i| json!([f64::from(i) * 1.37, f64::from(i) * 0.71, 0.5]))
        .collect();
    let stroke = json!({"op": "create", "kind": "InkStroke", "parent": ink,
        "meta": {"points": points, "color": "#111111", "width": 2}});
    for _ in 0..30 {
        live.write(Value::Array(vec![stroke.clone(); 100]));
    }

    let (mut read, mut build, mut edit) = (vec![], vec![], vec![]);
    let (mut held, mut peak, mut rows) = (0.0, 0.0, 0);
    for _ in 0..7 {
        let before = live_mb();
        PEAK.store(LIVE.load(Relaxed), Relaxed);
        let t = Instant::now();
        let (root, resp) = live
            .rt
            .block_on(live.api.fetch_open_scene(&live.project, None))
            .unwrap();
        read.push(t.elapsed().as_secs_f64() * 1e3);
        rows = resp.nodes.len();
        let t = Instant::now();
        let scene = DesignScene::new(&resp, &root.unwrap());
        build.push(t.elapsed().as_secs_f64() * 1e3);
        drop(resp);
        let target = scene.layers()[0].node.id.clone();
        let op = serde_json::from_value(
            json!([{"op": "set_meta", "node": target, "key": "x", "value": 3}]),
        )
        .unwrap();
        held = live_mb() - before;
        peak = PEAK.load(Relaxed) as f64 / 1e6 - before;
        let ops: Vec<cboard_core::scene::SceneOp> = op;
        let t = Instant::now();
        std::hint::black_box(scene.apply_ops(&ops, &[]));
        edit.push(t.elapsed().as_secs_f64() * 1e3);
    }
    let mid = |v: &mut Vec<f64>| {
        v.sort_by(f64::total_cmp);
        v[v.len() / 2]
    };
    println!(
        "RESULT open rows={rows} read_ms={:.1} build_ms={:.1} first_edit_ms={:.1} held_mb={held:.1} peak_mb={peak:.1}",
        mid(&mut read),
        mid(&mut build),
        mid(&mut edit)
    );
    live.close();
}
