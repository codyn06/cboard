//! Narrow windows: the side panels lie over the page, and widening brings the layout back.

use cboard_desktop_gpui::{
    model::{ProjectEntry, SidebarState, Surface},
    scene::{DesignPage, SceneNode, SceneResponse},
    shell_view::{register_keybindings, CboardApp, LaunchConfig},
};
use gpui_kit::{
    base::Root, point, px, size, test::TestWindowExt, AppContext as _, Bounds, Entity, Modifiers,
    MouseButton, Pixels, TestAppContext, VisualTestContext, WindowHandle,
};
use serde_json::json;

const PROJECT: &str = "019a4000-0000-7000-8000-000000000099";

struct Ui {
    window: WindowHandle<Root>,
    app: Entity<CboardApp>,
}

fn scene() -> SceneResponse {
    SceneResponse {
        styles: Default::default(),
        nodes: vec![SceneNode {
            id: "box".into(),
            kind: "Frame".into(),
            parent: Some("page-1".into()),
            position: 0,
            title: "Box".into(),
            text: String::new(),
            meta: json!({"x": 40.0, "y": 40.0, "w": 200.0, "h": 100.0}),
        }],
        truncated: false,
        canvases: vec!["page-1".into()],
        designs: vec!["page-1".into()],
        design_pages: vec![DesignPage {
            id: "page-1".into(),
            title: "One".into(),
        }],
        revision: None,
    }
}

fn notebooks() -> cboard_notes::model::SceneResponse {
    serde_json::from_value(json!({"nodes": [
        {"id": "1@1", "kind": "NotebookDoc", "parent": null, "position": 0, "title": "Alpha", "meta": {"title": "Alpha", "format": "notebook"}},
        {"id": "4@1", "kind": "SpatialCanvas", "parent": "1@1", "position": 0, "meta": {"template": "ruled"}}
    ]}))
    .unwrap()
}

fn open(cx: &mut TestAppContext, width: f32, height: f32) -> Ui {
    open_live(cx, width, height, false)
}

/// `live` gives the app a client, which the Graph tab needs to exist.
fn open_live(cx: &mut TestAppContext, width: f32, height: f32, live: bool) -> Ui {
    if live {
        // The client's requests run on a thread of their own.
        cx.executor().allow_parking();
    }
    cx.update(|cx| {
        gpui_kit::init(cx);
        register_keybindings(cx);
    });
    let mut app = None;
    let window = cx.open_window(size(px(width), px(height)), |window, cx| {
        // Nothing listens on port 1: the default address is a real app's.
        let config = LaunchConfig {
            server_url: "http://127.0.0.1:1".into(),
            ..LaunchConfig::default()
        };
        let view = cx.new(|cx| CboardApp::new(config, live, window, cx));
        app = Some(view.clone());
        Root::new(view, window, cx)
    });
    let ui = Ui {
        window,
        app: app.unwrap(),
    };
    let project = ProjectEntry {
        id: PROJECT.into(),
        title: "A project with a long name".into(),
        visibility: "private".into(),
        owner_id: "u-local".into(),
        ..ProjectEntry::default()
    };
    ui.app.update(cx, |a, cx| {
        a.seed_for_test(vec![project], Some(PROJECT.into()), Some(scene()), cx);
        a.seed_notebooks_for_test(notebooks(), cx);
    });
    frame(cx, &ui);
    ui
}

fn frame(cx: &mut TestAppContext, ui: &Ui) {
    for _ in 0..2 {
        cx.update_window(ui.window.into(), |_, window, cx| window.render_frame(cx))
            .unwrap();
        cx.run_until_parked();
    }
}

fn resize(cx: &mut TestAppContext, ui: &Ui, width: f32) {
    cx.simulate_window_resize(ui.window.into(), size(px(width), px(700.0)));
    cx.run_until_parked();
    frame(cx, ui);
}

fn go(cx: &mut TestAppContext, ui: &Ui, surface: Surface) {
    cx.update_window(ui.window.into(), |_, window, cx| {
        ui.app
            .update(cx, |a, cx| a.switch_surface(surface, Some(window), cx));
    })
    .unwrap();
    frame(cx, ui);
}

fn find(cx: &mut TestAppContext, ui: &Ui, id: &str) -> Option<Bounds<Pixels>> {
    let id = id.to_owned();
    cx.update_window(ui.window.into(), |_, window, cx| {
        window.render_frame(cx);
        window.try_find(id).map(|e| e.bounds())
    })
    .unwrap()
}

#[track_caller]
fn bounds(cx: &mut TestAppContext, ui: &Ui, id: &str) -> Bounds<Pixels> {
    match find(cx, ui, id) {
        Some(b) => b,
        None => panic!("no {id}"),
    }
}

fn click(cx: &mut TestAppContext, ui: &Ui, id: &str) {
    let id = id.to_owned();
    cx.update_window(ui.window.into(), |_, window, cx| {
        window.render_frame(cx);
        window.click(id, cx);
    })
    .unwrap();
    cx.run_until_parked();
    frame(cx, ui);
}

/// A click at a point of the window, on whatever lies on top there.
fn click_at(cx: &mut TestAppContext, ui: &Ui, x: f32, y: f32) {
    let mut vcx = VisualTestContext::from_window(ui.window.into(), cx);
    let at = point(px(x), px(y));
    vcx.simulate_mouse_down(at, MouseButton::Left, Modifiers::default());
    vcx.simulate_mouse_up(at, MouseButton::Left, Modifiers::default());
    cx.run_until_parked();
    frame(cx, ui);
}

fn press(cx: &mut TestAppContext, ui: &Ui, key: &str) {
    let key = key.to_owned();
    cx.update_window(ui.window.into(), |_, window, cx| {
        window.press(&key, cx);
    })
    .unwrap();
    cx.run_until_parked();
    frame(cx, ui);
}

fn saved(cx: &mut TestAppContext, ui: &Ui) -> SidebarState {
    cx.read(|cx| ui.app.read(cx).sidebar_state())
}

fn width_of(b: Bounds<Pixels>) -> f32 {
    f32::from(b.size.width)
}

#[gpui_kit::test]
fn canvas_panels_lie_over_the_page_in_a_narrow_window(cx: &mut TestAppContext) {
    let ui = open(cx, 1400.0, 700.0);
    let before = saved(cx, &ui);
    assert!(before.left_open && before.right_open);
    let wide = width_of(bounds(cx, &ui, "canvas-viewport"));
    assert!(wide >= 800.0, "{wide}");
    assert!(find(cx, &ui, "narrow-panel").is_none());

    for width in [959.0, 800.0, 640.0] {
        resize(cx, &ui, width);
        assert!(find(cx, &ui, "resize-left-rail").is_none(), "{width}");
        assert!(find(cx, &ui, "narrow-panel").is_none(), "{width}");
        let page = bounds(cx, &ui, "canvas-viewport");
        assert_eq!(width_of(page), width, "the page has the whole window");

        for (button, left) in [
            ("toggle-left-sidebar-btn", true),
            ("toggle-right-sidebar-btn", false),
        ] {
            click(cx, &ui, button);
            let panel = bounds(cx, &ui, "narrow-panel");
            assert!(panel.left() >= px(0.0) && panel.right() <= px(width));
            assert_eq!(panel.left() == px(0.0), left, "{button}");
            assert_eq!(width_of(bounds(cx, &ui, "canvas-viewport")), width);

            press(cx, &ui, "escape");
            assert!(find(cx, &ui, "narrow-panel").is_none(), "Escape");

            click(cx, &ui, button);
            let beside = if left { width - 20.0 } else { 20.0 };
            click_at(cx, &ui, beside, 300.0);
            assert!(find(cx, &ui, "narrow-panel").is_none(), "click outside");

            click(cx, &ui, button);
            click_at(cx, &ui, if left { 20.0 } else { width - 20.0 }, 650.0);
            assert!(find(cx, &ui, "narrow-panel").is_some(), "click inside");
            click(cx, &ui, button);
            assert!(find(cx, &ui, "narrow-panel").is_none(), "the button again");
        }
        assert_eq!(saved(cx, &ui), before, "a narrow window saves nothing");
    }

    press(cx, &ui, "ctrl-\\");
    assert!(find(cx, &ui, "narrow-panel").is_some());
    press(cx, &ui, "ctrl-\\");
    assert!(find(cx, &ui, "narrow-panel").is_none());

    click(cx, &ui, "toggle-left-sidebar-btn");
    resize(cx, &ui, 1400.0);
    assert!(find(cx, &ui, "narrow-panel").is_none());
    assert!(find(cx, &ui, "resize-left-rail").is_some());
    assert!(find(cx, &ui, "resize-right-rail").is_some());
    assert_eq!(width_of(bounds(cx, &ui, "canvas-viewport")), wide);
    assert_eq!(saved(cx, &ui), before);
}

#[gpui_kit::test]
fn the_notebook_list_and_page_strip_lie_over_the_page(cx: &mut TestAppContext) {
    let ui = open(cx, 1400.0, 700.0);
    go(cx, &ui, Surface::Notebooks);
    assert_eq!(width_of(bounds(cx, &ui, "nb-strip")), 128.0);
    assert!(find(cx, &ui, "nb-list").is_some());

    for width in [800.0, 640.0] {
        resize(cx, &ui, width);
        assert!(find(cx, &ui, "nb-list").is_none(), "{width}");
        assert_eq!(width_of(bounds(cx, &ui, "nb-strip")), 28.0, "{width}");
        let page = width_of(bounds(cx, &ui, "nb-page-scroll"));
        assert!(page >= width - 40.0, "{width}: page {page}");

        click(cx, &ui, "toggle-left-sidebar-btn");
        let panel = bounds(cx, &ui, "narrow-panel");
        assert!(panel.left() == px(0.0) && panel.right() < px(width));
        assert!(find(cx, &ui, "nb-list").is_some());
        assert_eq!(width_of(bounds(cx, &ui, "nb-page-scroll")), page);
        press(cx, &ui, "escape");
        assert!(find(cx, &ui, "nb-list").is_none(), "Escape");
        click(cx, &ui, "toggle-left-sidebar-btn");
        click_at(cx, &ui, width - 20.0, 300.0);
        assert!(find(cx, &ui, "nb-list").is_none(), "click outside");

        click(cx, &ui, "nb-strip-toggle");
        assert_eq!(width_of(bounds(cx, &ui, "nb-strip")), 128.0);
        assert_eq!(width_of(bounds(cx, &ui, "nb-page-scroll")), page);
        press(cx, &ui, "escape");
        assert_eq!(width_of(bounds(cx, &ui, "nb-strip")), 28.0, "Escape");
        click(cx, &ui, "nb-strip-toggle");
        click_at(cx, &ui, width - 20.0, 300.0);
        assert_eq!(width_of(bounds(cx, &ui, "nb-strip")), 28.0, "click outside");
    }

    resize(cx, &ui, 1400.0);
    assert_eq!(width_of(bounds(cx, &ui, "nb-strip")), 128.0);
    assert!(find(cx, &ui, "nb-list").is_some());
}

#[gpui_kit::test]
fn the_documents_lists_lie_over_the_page(cx: &mut TestAppContext) {
    let ui = open(cx, 800.0, 700.0);
    go(cx, &ui, Surface::Documents);
    for tab in ["docs-tab-workspace", "docs-tab-mine"] {
        click(cx, &ui, tab);
        if tab == "docs-tab-workspace" {
            // The app has no client, so the reader is seeded once its tab shows.
            ui.app.update(cx, |a, cx| {
                a.seed_docs_for_test(&[("a.md", "A")], "a.md", "# A", &[], cx);
                cx.notify();
            });
            // Again, so that the new reader is told which panels show.
            resize(cx, &ui, 1400.0);
            resize(cx, &ui, 800.0);
        }
        assert!(find(cx, &ui, "narrow-panel").is_none(), "{tab}");
        click(cx, &ui, "toggle-left-sidebar-btn");
        let panel = bounds(cx, &ui, "narrow-panel");
        assert!(
            panel.left() == px(0.0) && panel.right() < px(800.0),
            "{tab}"
        );
        press(cx, &ui, "escape");
        assert!(find(cx, &ui, "narrow-panel").is_none(), "{tab}");
    }
}

#[gpui_kit::test]
fn graph_panels_lie_over_the_graph(cx: &mut TestAppContext) {
    let ui = open_live(cx, 1400.0, 700.0, true);
    go(cx, &ui, Surface::Graph);
    assert!(find(cx, &ui, "resize-right-rail").is_some());
    assert!(find(cx, &ui, "graph-drawer").is_some());

    resize(cx, &ui, 640.0);
    assert!(find(cx, &ui, "resize-right-rail").is_none());
    assert!(find(cx, &ui, "graph-drawer").is_none());
    let stage = width_of(bounds(cx, &ui, "graph-stage"));
    assert_eq!(stage, 640.0);

    click(cx, &ui, "toggle-right-sidebar-btn");
    let panel = bounds(cx, &ui, "narrow-panel");
    assert!(panel.right() == px(640.0) && panel.left() > px(0.0));
    assert_eq!(width_of(bounds(cx, &ui, "graph-stage")), stage);
    press(cx, &ui, "escape");
    assert!(find(cx, &ui, "narrow-panel").is_none());

    click(cx, &ui, "graph-drawer-open");
    assert!(find(cx, &ui, "graph-drawer").is_some());
    press(cx, &ui, "escape");
    assert!(find(cx, &ui, "graph-drawer").is_none(), "Escape");
    click(cx, &ui, "graph-drawer-open");
    click_at(cx, &ui, 20.0, 300.0);
    assert!(find(cx, &ui, "graph-drawer").is_none(), "click outside");

    resize(cx, &ui, 1400.0);
    assert!(find(cx, &ui, "resize-right-rail").is_some());
    assert!(find(cx, &ui, "graph-drawer").is_some());
}

#[gpui_kit::test]
fn settings_and_dialogs_fit_the_smallest_window(cx: &mut TestAppContext) {
    let ui = open(cx, 640.0, 480.0);
    let inside = |b: Bounds<Pixels>, what: &str| {
        assert!(
            b.left() >= px(0.0)
                && b.top() >= px(0.0)
                && b.right() <= px(640.0)
                && b.bottom() <= px(480.0),
            "{what}: {b:?}"
        );
    };
    click(cx, &ui, "palette-trigger");
    inside(bounds(cx, &ui, "palette-backdrop"), "palette");
    press(cx, &ui, "escape");
    click(cx, &ui, "share-btn");
    inside(bounds(cx, &ui, "share-dialog"), "share");
    press(cx, &ui, "escape");
    go(cx, &ui, Surface::Settings);
    inside(bounds(cx, &ui, "settings-body"), "settings");
}
