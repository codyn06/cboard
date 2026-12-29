//! The Changes panel against the embedded server, written to over MCP as an agent would.

use super::*;
use crate::{runtime::EmbeddedServer, theme::AppThemeMode};
use gpui_kit::{
    base::Root, size, test::TestWindowExt, AppContext as _, Entity, TestAppContext, WindowHandle,
};
use serde_json::{json, Value};
use std::{
    cell::RefCell,
    rc::Rc,
    sync::Arc,
    time::{Duration, Instant},
};

struct Served {
    server: EmbeddedServer,
    api: ApiClient,
    rt: tokio::runtime::Runtime,
    project: String,
    _data: tempfile::TempDir,
}

impl Served {
    fn start(cx: &mut TestAppContext) -> Self {
        cx.executor().allow_parking();
        cx.update(gpui_kit::init);
        let data = tempfile::tempdir().unwrap();
        let server = EmbeddedServer::start(data.path(), Some(0)).unwrap();
        let api = ApiClient::new(server.base_url.clone()).unwrap();
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let project = rt
            .block_on(api.create_project("Changes", "private"))
            .unwrap()
            .id;
        Self {
            server,
            api,
            rt,
            project,
            _data: data,
        }
    }

    fn submit(&self, id: &str, mut contribution: Value) -> Value {
        contribution["contributionId"] = json!(id);
        let call = json!({"jsonrpc": "2.0", "id": 1, "method": "tools/call",
            "params": {"name": "submit_contribution", "arguments": {"contribution": contribution}}});
        let reply: String = self.rt.block_on(async {
            reqwest::Client::new()
                .post(&self.server.mcp_url)
                .header("x-cboard-project", &self.project)
                .header("accept", "application/json, text/event-stream")
                .header("content-type", "application/json")
                .body(call.to_string())
                .send()
                .await
                .unwrap()
                .text()
                .await
                .unwrap()
        });
        assert!(reply.contains("applied"), "{reply}");
        let at = reply.find('{').unwrap();
        let reply: Value = serde_json::from_str(reply[at..].trim()).unwrap();
        let text = reply["result"]["content"][0]["text"].as_str().unwrap();
        serde_json::from_str::<Value>(text).unwrap()["data"].take()
    }

    /// Adds one decision and returns its id.
    fn decide(&self, title: &str) -> String {
        let receipt = self.submit(
            title,
            json!({"nodes": [{"type": "decision", "title": title,
                "provenance": [{"kind": "url", "ref": "https://example.org/x"}]}]}),
        );
        receipt["nodeIds"][0].as_str().unwrap().to_owned()
    }

    fn view(&self, cx: &mut TestAppContext, seen: Option<i64>, width: f32) -> Shown {
        let saved: Rc<RefCell<Vec<i64>>> = Rc::default();
        let mut view = None;
        let window = cx.open_window(size(px(width), px(700.)), |window, cx| {
            let v = cx.new(|cx| {
                // Its own client: a connection belongs to the runtime that opened it.
                let api = Arc::new(ApiClient::new(self.server.base_url.clone()).unwrap());
                let project = self.project.clone();
                let mut v = GraphView::new(api, project, AppThemeMode::Light, window, cx);
                v.set_seen(seen);
                v
            });
            let record = Rc::clone(&saved);
            cx.subscribe(&v, move |_, _, ev: &GraphSeen, _| {
                record.borrow_mut().push(ev.revision)
            })
            .detach();
            view = Some(v.clone());
            Root::new(v, window, cx)
        });
        Shown {
            window,
            view: view.unwrap(),
            saved,
        }
    }
}

struct Shown {
    window: WindowHandle<Root>,
    view: Entity<GraphView>,
    saved: Rc<RefCell<Vec<i64>>>,
}

impl Shown {
    fn frame<R>(
        &self,
        cx: &mut TestAppContext,
        f: impl FnOnce(&mut gpui_kit::Window, &mut gpui_kit::App) -> R,
    ) -> R {
        cx.update_window(self.window.into(), |_, window, cx| {
            window.render_frame(cx);
            f(window, cx)
        })
        .unwrap()
    }

    fn until(&self, cx: &mut TestAppContext, what: &str, mut done: impl FnMut(&GraphView) -> bool) {
        let start = Instant::now();
        loop {
            cx.run_until_parked();
            if self.view.read_with(cx, |v, _| done(v)) {
                return;
            }
            assert!(start.elapsed() < Duration::from_secs(20), "{what}");
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    fn click(&self, cx: &mut TestAppContext, id: &'static str) {
        self.frame(cx, |window, cx| window.click(id, cx));
        cx.run_until_parked();
    }

    fn has(&self, cx: &mut TestAppContext, id: impl Into<gpui_kit::ElementId>) -> bool {
        let id = id.into();
        self.frame(cx, |window, _| window.try_find(id).is_some())
    }

    fn selected(&self, cx: &mut TestAppContext) -> Option<String> {
        self.view.read_with(cx, |v, _| v.selected.clone())
    }
}

#[gpui_kit::test]
fn the_first_visit_marks_nothing_and_later_changes_are_new_until_read(cx: &mut TestAppContext) {
    let served = Served::start(cx);
    served.decide("Keep one client");
    let first = served.view(cx, None, 1280.);
    first.until(cx, "no list", |v| v.changes.revision == Some(1));
    assert_eq!(*first.saved.borrow(), [1], "the baseline is saved");
    assert!(!first.has(cx, "graph-changes-badge"));
    first.click(cx, "graph-changes-open");
    assert!(first.has(cx, ("graph-change", 0usize)));
    assert!(!first.has(cx, ("graph-change-new", 0usize)));
    first.click(cx, "graph-changes-close");
    assert!(!first.has(cx, "graph-changes"));

    let node = served.decide("Show what changed");
    let later = served.view(cx, Some(1), 1280.);
    later.until(cx, "no list", |v| v.changes.revision == Some(2));
    assert!(later.has(cx, "graph-changes-badge"));
    assert!(
        later.saved.borrow().is_empty(),
        "not seen before it is opened"
    );
    later.click(cx, "graph-changes-open");
    assert_eq!(*later.saved.borrow(), [2]);
    // Marked while it is read, although it counts as seen already.
    assert!(later.has(cx, ("graph-change-new", 0usize)));
    assert!(!later.has(cx, ("graph-change-new", 1usize)));

    // A change that arrives while the panel is open: the list follows the graph's revision.
    served.decide("Arrives while reading");
    later.view.update(cx, |v, cx| v.refresh(cx));
    later.until(cx, "not read again", |v| v.changes.revision == Some(3));
    assert!(later.has(cx, ("graph-change-new", 1usize)));
    assert_eq!(*later.saved.borrow(), [2, 3]);

    later.click(cx, "graph-changes-close");
    assert!(!later.has(cx, "graph-changes-badge"));
    later.click(cx, "graph-changes-open");
    assert!(!later.has(cx, ("graph-change-new", 0usize)));

    later.frame(cx, |window, cx| {
        window.click(("graph-change-node", 1usize), cx)
    });
    later.until(cx, "no jump", |v| v.detail.is_some());
    assert_eq!(later.selected(cx), Some(node));
    assert!(
        later.has(cx, "graph-changes"),
        "a wide window keeps the panel"
    );
}

#[gpui_kit::test]
fn keyboard_load_more_and_escape_work_in_a_narrow_window(cx: &mut TestAppContext) {
    let served = Served::start(cx);
    let oldest = served.decide("Choice number 0");
    for i in 1..22 {
        served.decide(&format!("Choice number {i}"));
    }
    let shown = served.view(cx, Some(0), 640.);
    shown.until(cx, "no list", |v| v.changes.revision == Some(22));
    assert_eq!(
        shown.view.read_with(cx, |v, _| v.changes.badge()),
        Some("20+".into())
    );
    shown.click(cx, "graph-changes-open");
    let (panel, width) = shown.frame(cx, |window, _| {
        let panel = window.find("graph-changes").bounds();
        (panel, window.viewport_size().width)
    });
    assert!(panel.right() <= width, "{panel:?}");
    let row = shown.frame(cx, |window, _| {
        window.find(("graph-change-node", 0usize)).bounds()
    });
    assert!(row.size.height >= px(30.), "both lines fit: {row:?}");

    shown.view.update(cx, |v, cx| v.read_older_changes(cx));
    shown.until(cx, "no older page", |v| v.changes.entries.len() == 22);
    assert!(!shown.has(cx, "graph-changes-more"));

    // Escape closes the panel before it clears a selection.
    assert!(shown.view.update(cx, |v, cx| v.clear_selection(cx)));
    assert!(!shown.has(cx, "graph-changes"));

    // Tab to the button, open with Enter, then Tab to the first node and press Enter.
    let keys = |cx: &mut TestAppContext, key: &'static str| {
        shown.frame(cx, |window, cx| window.press(key, cx));
        cx.run_until_parked();
    };
    let tab_until_open = |cx: &mut TestAppContext| {
        for _ in 0..30 {
            keys(cx, "tab");
            keys(cx, "enter");
            if shown.has(cx, "graph-changes") {
                return true;
            }
        }
        false
    };
    assert!(tab_until_open(cx), "the button takes the keyboard");
    // Past "Close" to the newest entry's node.
    keys(cx, "tab");
    keys(cx, "tab");
    keys(cx, "enter");
    let selected = shown.selected(cx);
    assert!(selected.is_some() && selected != Some(oldest));
    assert!(
        !shown.has(cx, "graph-changes"),
        "narrow: the panel makes room"
    );
}

#[gpui_kit::test]
fn loading_empty_and_error_states(cx: &mut TestAppContext) {
    let served = Served::start(cx);
    let empty = served.view(cx, None, 1280.);
    empty.click(cx, "graph-changes-open");
    empty.until(cx, "no list", |v| v.changes.revision == Some(0));
    assert!(empty.has(cx, "graph-changes-empty"));

    cx.update(gpui_kit::init);
    let mut view = None;
    let window = cx.open_window(size(px(1280.), px(700.)), |window, cx| {
        let v = cx.new(|cx| {
            let api = Arc::new(ApiClient::unanswered());
            GraphView::empty(api, "p".into(), AppThemeMode::Light, window, cx)
        });
        view = Some(v.clone());
        Root::new(v, window, cx)
    });
    let waiting = Shown {
        window,
        view: view.unwrap(),
        saved: Rc::default(),
    };
    waiting.click(cx, "graph-changes-open");
    assert!(waiting.has(cx, "graph-changes-loading"));
    waiting.view.update(cx, |v, cx| {
        v.changes.loading = false;
        v.changes.error = Some("connection refused".into());
        cx.notify();
    });
    assert!(waiting.has(cx, "graph-changes-error"));
    assert!(waiting.has(cx, "graph-changes-retry"));
    assert!(!waiting.has(cx, "graph-changes-loading"));
    drop((served.api, served.project));
}
