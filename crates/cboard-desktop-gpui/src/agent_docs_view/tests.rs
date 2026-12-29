use super::*;
use crate::{
    model::{ProjectEntry, Surface},
    runtime::EmbeddedServer,
    shell_view::{CboardApp, LaunchConfig},
};
use gpui_kit::{
    base::Root, px, size, test::TestWindowExt, AppContext as _, Entity, TestAppContext,
};
use serde_json::{json, Value};

const A: &str = "019a4000-0000-7000-8000-00000000000a";
const B: &str = "019a4000-0000-7000-8000-00000000000b";

fn cite(number: u64, id: &str, available: bool) -> Citation {
    Citation {
        number,
        id: id.into(),
        title: format!("Node {number}"),
        available,
    }
}

#[test]
fn citations_become_numbered_links_and_raw_html_is_shown_as_text() {
    let cites = [cite(1, A, true), cite(2, B, false)];
    let body = format!(
        "One.[[cite:{A}]] Two [[cite:{B}]].\n\n`code [[cite:{A}]] <b>`\n\n```\n<i>[[cite:{A}]]\n```\n\n<img src=x> a < b \\<c> <https://example.org>\n"
    );
    let out = linked_body(&body, &cites);
    assert!(out.starts_with(&format!("One.[\\[1\\]](#cboard-cite-{A}) Two \\[2\\].\n\n")));
    assert!(out.contains("`code [1] <b>`"), "{out}");
    let inline = linked_body(&format!("```cargo test``` runs it [[cite:{B}]]"), &cites);
    assert_eq!(inline, "```cargo test``` runs it \\[2\\]");
    assert!(
        out.contains("```\n<i>[[cite:"),
        "a fence is left alone: {out}"
    );
    assert!(
        out.contains("\\<img src=x> a < b \\<c> <https://example.org>"),
        "{out}"
    );
}

/// A real server holding one project with agent-written pages.
struct Served {
    server: EmbeddedServer,
    rt: tokio::runtime::Runtime,
    project: String,
    calls: u32,
    _data: tempfile::TempDir,
}

impl Served {
    fn start(cx: &mut TestAppContext) -> Self {
        cx.executor().allow_parking();
        cx.update(gpui_kit::init);
        let data = tempfile::tempdir().unwrap();
        let server = EmbeddedServer::start(data.path(), Some(0)).unwrap();
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let api = ApiClient::new(server.base_url.clone()).unwrap();
        let project = rt
            .block_on(api.create_project("Agent docs", "private"))
            .unwrap()
            .id;
        Self {
            server,
            rt,
            project,
            calls: 0,
            _data: data,
        }
    }

    /// `submit_contribution` over MCP, as an agent calls it.
    fn contribute(&mut self, mut contribution: Value) -> Value {
        self.calls += 1;
        contribution["contributionId"] = json!(format!("c{}", self.calls));
        let call = json!({"jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": {
            "name": "submit_contribution", "arguments": {"contribution": contribution}}});
        let url = format!("{}/mcp", self.server.base_url);
        let text = self.rt.block_on(async {
            reqwest::Client::new()
                .post(url)
                .header("accept", "application/json, text/event-stream")
                .header("content-type", "application/json")
                .header("x-cboard-project", &self.project)
                .body(call.to_string())
                .send()
                .await
                .unwrap()
                .text()
                .await
                .unwrap()
        });
        let json = text
            .lines()
            .find_map(|l| l.strip_prefix("data:"))
            .unwrap_or(&text);
        let reply: Value = serde_json::from_str(json.trim()).expect(&text);
        let out: Value =
            serde_json::from_str(reply["result"]["content"][0]["text"].as_str().expect(&text))
                .expect(&text);
        assert_eq!(out["data"]["status"], "applied", "{out}");
        out["data"].clone()
    }

    fn claim(&mut self, title: &str) -> String {
        let out = self.contribute(
            json!({"nodes": [{"ref": "c", "type": "claim", "title": title,
            "body": "Body", "provenance": source()}]}),
        );
        out["nodeIds"][0].as_str().unwrap().to_owned()
    }

    fn page(&mut self, doc: &str, title: &str, order: i64, body: &str, cites: &[&str]) -> String {
        let edges: Vec<Value> = cites
            .iter()
            .map(
                |id| json!({"type": "derived_from", "from": "p", "to": id, "provenance": source()}),
            )
            .collect();
        let out = self.contribute(json!({
            "nodes": [{"ref": "p", "type": "document_page", "title": title, "body": body,
                "properties": {"document": doc, "order": order, "overview": order == 0},
                "provenance": source()}],
            "edges": edges,
        }));
        out["nodeIds"][0].as_str().unwrap().to_owned()
    }

    fn nest(&mut self, child: &str, parent: &str) {
        self.contribute(
            json!({"edges": [{"type": "part_of", "from": child, "to": parent,
            "provenance": source()}]}),
        );
    }

    fn revise(&mut self, id: &str, mut change: Value) {
        change["nodeId"] = json!(id);
        change["expectedRevision"] = json!(1);
        change["provenance"] = source();
        self.contribute(json!({"revisions": [change]}));
    }

    fn mount(&self, cx: &mut TestAppContext) -> Mounted {
        mount(cx, &self.server.base_url, &self.project)
    }
}

fn source() -> Value {
    json!([{"kind": "url", "ref": "https://example.org/test"}])
}

struct Mounted {
    window: gpui_kit::WindowHandle<Root>,
    view: Entity<AgentDocsView>,
    places: std::rc::Rc<std::cell::RefCell<Vec<Destination>>>,
}

fn mount(cx: &mut TestAppContext, base_url: &str, project: &str) -> Mounted {
    // The view's own connection: a connection belongs to the runtime that opened it.
    let api = Arc::new(ApiClient::new(base_url.to_owned()).unwrap());
    let project = project.to_owned();
    let mut view = None;
    let window = cx.open_window(size(px(960.), px(640.)), |window, cx| {
        let v = cx.new(|cx| AgentDocsView::new(api, project, cx));
        v.update(cx, |v, cx| v.set_shown(true, cx));
        view = Some(v.clone());
        Root::new(v, window, cx)
    });
    let view = view.unwrap();
    let places = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
    let seen = places.clone();
    cx.update(|cx| {
        cx.subscribe(&view, move |_, ev: &OpenPlace, _| {
            seen.borrow_mut().push(ev.0.clone())
        })
        .detach()
    });
    Mounted {
        window,
        view,
        places,
    }
}

impl Mounted {
    fn frame(&self, cx: &mut TestAppContext, f: impl FnOnce(&mut Window, &mut gpui_kit::App)) {
        cx.update_window(self.window.into(), |_, window, cx| {
            window.render_frame(cx);
            f(window, cx);
        })
        .unwrap();
        cx.run_until_parked();
    }

    fn click(&self, cx: &mut TestAppContext, id: &str) {
        let id = id.to_owned();
        self.frame(cx, |window, cx| window.click(id, cx));
    }

    fn shows(&self, cx: &mut TestAppContext, id: &str) -> bool {
        let mut found = false;
        self.frame(cx, |window, _| {
            found = window.try_find(id.to_owned()).is_some()
        });
        found
    }

    fn wait_for(&self, cx: &mut TestAppContext, id: &str) {
        let started = std::time::Instant::now();
        while !self.shows(cx, id) {
            assert!(started.elapsed().as_secs() < 30, "never showed {id}");
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
    }

    fn selected(&self, cx: &mut TestAppContext) -> Option<String> {
        self.view
            .read_with(cx, |v, _| v.selected_page().map(str::to_owned))
    }
}

#[gpui_kit::test]
fn pages_read_in_order_with_stale_marks_and_links_into_the_graph(cx: &mut TestAppContext) {
    let mut s = Served::start(cx);
    let kept = s.claim("Kept claim");
    let moved = s.claim("Moved claim");
    let overview = s.page(
        "prd",
        "Overview",
        0,
        &format!("## Now\nIt holds.[[cite:{kept}]]\n\n## Later\nMore.[[cite:{moved}]]"),
        &[&kept, &moved],
    );
    let second = s.page("prd", "Decisions", 2, "Text.", &[]);
    let child = s.page("prd", "Risks", 1, "Child text.", &[]);
    s.nest(&child, &overview);
    let plan = s.page("plan", "Plan overview", 0, "Steps.", &[]);
    s.revise(&moved, json!({"title": "Moved claim, revised"}));

    let m = s.mount(cx);
    m.wait_for(cx, "agent-title");
    // The first page of the first document is open.
    assert_eq!(m.selected(cx).as_deref(), Some(overview.as_str()));
    let rows: Vec<String> = [&overview, &child, &second, &plan]
        .iter()
        .map(|id| format!("agent-page-{id}"))
        .collect();
    m.frame(cx, |window, _| {
        let tops: Vec<f32> = rows
            .iter()
            .map(|id| f32::from(window.find(id.clone()).bounds().origin.y))
            .collect();
        assert!(tops.windows(2).all(|w| w[0] < w[1]), "order: {tops:?}");
        let left = |id: &str| f32::from(window.find(format!("{id}-label")).bounds().origin.x);
        assert!(left(&rows[1]) > left(&rows[0]), "a subpage is indented");
        assert_eq!(left(&rows[2]), left(&rows[0]));
    });
    assert!(m.shows(cx, &format!("agent-stale-mark-{overview}")));
    assert!(!m.shows(cx, &format!("agent-stale-mark-{second}")));
    assert!(m.shows(cx, "agent-doc-stale-prd"));
    assert!(!m.shows(cx, "agent-doc-stale-plan"));
    assert!(m.shows(cx, "agent-written"));
    assert!(m.shows(cx, "agent-section-1"));

    // The note names the cited node that changed, and links to it.
    assert!(m.shows(cx, "agent-stale-note"));
    m.click(cx, &format!("agent-stale-{moved}"));
    m.click(cx, "agent-cite-1");
    assert_eq!(
        *m.places.borrow(),
        [
            Destination::Node(moved.clone()),
            Destination::Node(kept.clone())
        ]
    );
    // A citation link in the text goes the same way; other schemes and unknown ids go nowhere.
    m.places.borrow_mut().clear();
    for url in [
        format!("#cboard-cite-{kept}"),
        format!("#cboard-cite-{A}"),
        "file:///etc/passwd".into(),
        "javascript:alert(1)".into(),
        "../../outside.md".into(),
        "docs/guide.md".into(),
    ] {
        m.view.update(cx, |v, cx| v.follow_link(&url, cx));
    }
    assert_eq!(
        *m.places.borrow(),
        [
            Destination::Node(kept.clone()),
            Destination::Workspace("docs/guide.md".into())
        ]
    );

    m.click(cx, "agent-next");
    m.wait_for(cx, "agent-prev");
    assert_eq!(m.selected(cx).as_deref(), Some(child.as_str()));
    m.wait_for(cx, "agent-title");
    assert!(!m.shows(cx, "agent-stale-note"));
    m.click(cx, &format!("agent-page-{plan}"));
    assert_eq!(m.selected(cx).as_deref(), Some(plan.as_str()));
    // The arrow keys walk the rail.
    m.frame(cx, |window, cx| window.press("up", cx));
    assert_eq!(m.selected(cx).as_deref(), Some(second.as_str()));
}

#[gpui_kit::test]
fn an_empty_project_explains_and_a_removed_page_falls_back(cx: &mut TestAppContext) {
    let mut s = Served::start(cx);
    let m = s.mount(cx);
    m.wait_for(cx, "agent-empty");

    let first = s.page("prd", "Overview", 0, "Text.", &[]);
    let gone = s.page("prd", "Decisions", 1, "Other.", &[]);
    // Entering the tab again reads what changed.
    m.view.update(cx, |v, cx| {
        v.set_shown(false, cx);
        v.set_shown(true, cx);
    });
    m.wait_for(cx, "agent-title");
    m.click(cx, &format!("agent-page-{gone}"));
    m.wait_for(cx, "agent-title");

    // While shown, a light check picks the change up.
    s.revise(&gone, json!({"lifecycle": "withdrawn", "reason": "Test"}));
    cx.executor()
        .advance_clock(std::time::Duration::from_secs(13));
    m.wait_for(cx, "agent-notice");
    assert_eq!(m.selected(cx).as_deref(), Some(first.as_str()));
    assert!(!m.shows(cx, &format!("agent-page-{gone}")));
}

#[gpui_kit::test]
fn a_server_that_cannot_be_reached_offers_retry(cx: &mut TestAppContext) {
    cx.executor().allow_parking();
    cx.update(gpui_kit::init);
    let m = mount(cx, "http://127.0.0.1:1", "p");
    m.wait_for(cx, "agent-error");
    m.click(cx, "agent-retry");
    m.wait_for(cx, "agent-error");
}

#[gpui_kit::test]
fn the_documents_tab_keeps_the_open_page_and_opens_cited_nodes(cx: &mut TestAppContext) {
    let mut s = Served::start(cx);
    let claim = s.claim("Cited claim");
    s.page("prd", "Overview", 0, "Text.", &[]);
    let second = s.page(
        "prd",
        "Decisions",
        1,
        &format!("Chosen.[[cite:{claim}]]"),
        &[&claim],
    );

    let mut app = None;
    let window = cx.open_window(size(px(640.), px(480.)), |window, cx| {
        let config = LaunchConfig {
            server_url: s.server.base_url.clone(),
            ..LaunchConfig::default()
        };
        let v = cx.new(|cx| CboardApp::new(config, true, window, cx));
        v.update(cx, |a, cx| {
            let project = ProjectEntry {
                id: s.project.clone(),
                title: "Agent docs".into(),
                ..ProjectEntry::default()
            };
            a.seed_for_test(vec![project], Some(s.project.clone()), None, cx);
            a.switch_surface(Surface::Documents, Some(window), cx);
        });
        app = Some(v.clone());
        Root::new(v, window, cx)
    });
    let app = app.unwrap();
    let frame = |cx: &mut TestAppContext, f: &mut dyn FnMut(&mut Window, &mut gpui_kit::App)| {
        cx.update_window(window.into(), |_, window, cx| {
            window.render_frame(cx);
            f(window, cx);
        })
        .unwrap();
        cx.run_until_parked();
    };
    let wait = |cx: &mut TestAppContext, id: String| {
        let started = std::time::Instant::now();
        let mut found = false;
        while !found {
            frame(cx, &mut |window, _| {
                found = window.try_find(id.clone()).is_some()
            });
            assert!(started.elapsed().as_secs() < 30, "never showed {id}");
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
    };
    let click = |cx: &mut TestAppContext, id: String| {
        wait(cx, id.clone());
        frame(cx, &mut |window, cx| window.click(id.clone(), cx));
    };

    click(cx, "docs-tab-agents".into());
    assert!(app.read_with(cx, |a, _| !a.docs_mine()));
    // Narrow: the page shows alone until the list is asked for, then lies over it.
    wait(cx, "agent-title".into());
    frame(cx, &mut |window, _| {
        assert!(window.try_find("agent-list").is_none());
    });
    app.update(cx, |a, cx| a.toggle_sidebars(None, cx));
    click(cx, format!("agent-page-{second}"));
    wait(cx, "agent-title".into());
    let open = |cx: &mut TestAppContext| {
        app.read_with(cx, |a, cx| {
            let view = a.agent_docs_view().expect("reader").read(cx);
            view.selected_page().map(str::to_owned)
        })
    };
    assert_eq!(open(cx), Some(second.clone()));

    app.update(cx, |a, cx| a.switch_surface(Surface::Canvas, None, cx));
    frame(cx, &mut |window, _| {
        assert!(window.try_find("agent-docs").is_none())
    });
    app.update(cx, |a, cx| a.switch_surface(Surface::Documents, None, cx));
    wait(cx, "agent-title".into());
    assert_eq!(open(cx), Some(second.clone()));

    app.update(cx, |a, cx| {
        let view = a.agent_docs_view().expect("reader").clone();
        view.update(cx, |v, cx| {
            v.follow_link(&format!("#cboard-cite-{claim}"), cx)
        });
    });
    cx.run_until_parked();
    assert_eq!(
        app.read_with(cx, |a, _| a.current_surface()),
        Surface::Graph
    );
}
