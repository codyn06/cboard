//! Narrow windows: the side panels lie over the page, and widening brings the layout back.

use cboard_desktop_gpui::{
    model::{ProjectEntry, SidebarState, Surface},
    narrow::{SizeClass, MIN_WINDOW},
    scene::{DesignPage, SceneNode, SceneResponse},
    shell_view::{register_keybindings, CboardApp, LaunchConfig},
};
use gpui_kit::{
    base::Root, point, px, size, test::TestWindowExt, AppContext as _, BackGestureEvent,
    BackGesturePhase, Bounds, Edges, Entity, Modifiers, MouseButton, Pixels, TestAppContext,
    TouchEvent, TouchId, TouchPhase, VisualTestContext, WindowHandle, WindowInsets,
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
    resize_to(cx, ui, width, 700.0);
}

fn resize_to(cx: &mut TestAppContext, ui: &Ui, width: f32, height: f32) {
    cx.simulate_window_resize(ui.window.into(), size(px(width), px(height)));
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

const TABS: [&str; 4] = [
    "nav-tab-Canvas",
    "nav-tab-Notebooks",
    "nav-tab-Documents",
    "nav-tab-Graph",
];

/// An upright phone, one on its side, and the smallest window.
const PHONES: [(f32, f32); 3] = [(390.0, 844.0), (844.0, 390.0), MIN_WINDOW];

fn surface(cx: &mut TestAppContext, ui: &Ui) -> Surface {
    cx.read(|cx| ui.app.read(cx).place().surface)
}

/// Moves one finger along `path`, down at its first point and up at its last.
fn finger(cx: &mut TestAppContext, ui: &Ui, path: &[(f32, f32)]) {
    let last = path.len() - 1;
    for (i, &(x, y)) in path.iter().enumerate() {
        let phase = match i {
            0 => TouchPhase::Started,
            i if i == last => TouchPhase::Ended,
            _ => TouchPhase::Moved,
        };
        let mut vcx = VisualTestContext::from_window(ui.window.into(), cx);
        vcx.simulate_event(TouchEvent {
            id: TouchId(1),
            phase,
            position: point(px(x), px(y)),
            ..TouchEvent::default()
        });
        cx.run_until_parked();
        frame(cx, ui);
    }
}

fn swipe_back(cx: &mut TestAppContext, ui: &Ui) {
    for phase in [BackGesturePhase::Started, BackGesturePhase::Committed] {
        let mut vcx = VisualTestContext::from_window(ui.window.into(), cx);
        vcx.simulate_event(BackGestureEvent {
            phase,
            start_position: point(px(2.0), px(200.0)),
            progress: 1.0,
        });
        cx.run_until_parked();
    }
    frame(cx, ui);
}

#[gpui_kit::test]
fn a_phone_has_its_tabs_in_reach_and_the_page_beside_them(cx: &mut TestAppContext) {
    // Without a client, a graph tab has no graph and notebooks show their seeded page.
    let ui = open(cx, 390.0, 844.0);
    for (width, height) in PHONES {
        resize_to(cx, &ui, width, height);
        let what = format!("{width} by {height}");
        for tab in TABS {
            click(cx, &ui, tab);
            let bar = bounds(cx, &ui, "phone-tabs");
            let top = bounds(cx, &ui, "topbar");
            if height < 480.0 && width > height {
                assert!(
                    bar.left() == px(0.0) && bar.bottom() == px(height),
                    "{what}"
                );
                assert_eq!(top.left(), bar.right(), "{what}");
            } else {
                assert_eq!(bar.bottom(), px(height), "{what} {tab}");
                assert_eq!(width_of(bar), width, "{what}");
            }
            assert!(top.right() <= px(width), "{what}");
            assert!(width_of(bounds(cx, &ui, "phone-title")) >= 100.0, "{what}");
            for id in TABS.into_iter().chain(["phone-menu"]) {
                let b = bounds(cx, &ui, id);
                assert!(
                    b.size.width >= px(44.0) && b.size.height >= px(44.0),
                    "{what} {id}: {b:?}"
                );
                assert!(
                    b.left() >= px(0.0) && b.right() <= px(width) && b.bottom() <= px(height),
                    "{what} {id}: {b:?}"
                );
            }
            let page = match tab {
                "nav-tab-Canvas" => "canvas-viewport",
                "nav-tab-Notebooks" => "nb-page-scroll",
                _ => continue,
            };
            let page = bounds(cx, &ui, page);
            assert!(page.top() >= top.bottom(), "{what} {tab}: {page:?}");
            assert!(!page.intersects(&bar), "{what} {tab}: {page:?}");
            assert!(page.right() <= px(width), "{what} {tab}: {page:?}");
        }
    }
    assert!(find(cx, &ui, "share-btn").is_none(), "it is in the menu");
}

#[gpui_kit::test]
fn a_phones_graph_leaves_room_for_the_tabs(cx: &mut TestAppContext) {
    let ui = open_live(cx, 390.0, 844.0, true);
    go(cx, &ui, Surface::Graph);
    for (width, height) in PHONES {
        resize_to(cx, &ui, width, height);
        let stage = bounds(cx, &ui, "graph-stage");
        assert!(stage.top() >= bounds(cx, &ui, "topbar").bottom());
        assert!(!stage.intersects(&bounds(cx, &ui, "phone-tabs")));
        assert!(stage.right() <= px(width), "{width} by {height}: {stage:?}");
    }
}

#[gpui_kit::test]
fn a_tablet_keeps_the_layout_of_a_narrow_window(cx: &mut TestAppContext) {
    let ui = open(cx, 820.0, 1180.0);
    assert!(find(cx, &ui, "phone-tabs").is_none());
    assert!(find(cx, &ui, "phone-menu").is_none());
    for id in TABS.into_iter().chain(["share-btn", "settings-btn"]) {
        assert!(bounds(cx, &ui, id).bottom() < px(100.0), "{id}");
    }
    assert_eq!(width_of(bounds(cx, &ui, "canvas-viewport")), 820.0);
}

#[gpui_kit::test]
fn the_menu_sheet_has_two_heights_and_closes_every_way(cx: &mut TestAppContext) {
    let ui = open(cx, 390.0, 844.0);
    let bar = bounds(cx, &ui, "topbar");
    let open_menu = |cx: &mut TestAppContext| {
        click(cx, &ui, "phone-menu");
        bounds(cx, &ui, "sheet")
    };
    let half = open_menu(cx);
    assert_eq!(half.bottom(), px(844.0));
    assert!(half.top() > bar.bottom() + px(100.0));
    click(cx, &ui, "sheet-handle");
    assert_eq!(
        bounds(cx, &ui, "sheet").top(),
        bar.bottom(),
        "the name shows"
    );
    click(cx, &ui, "sheet-handle");
    assert_eq!(bounds(cx, &ui, "sheet"), half);

    press(cx, &ui, "escape");
    assert!(find(cx, &ui, "sheet").is_none(), "Escape");
    open_menu(cx);
    click(cx, &ui, "sheet-close");
    assert!(find(cx, &ui, "sheet").is_none(), "the button");
    open_menu(cx);
    click_at(cx, &ui, 200.0, f32::from(bar.bottom()) + 20.0);
    assert!(find(cx, &ui, "sheet").is_none(), "the shade");

    // A panel and a sheet are never open together.
    click(cx, &ui, "toggle-left-sidebar-btn");
    assert!(find(cx, &ui, "narrow-panel").is_some());
    click(cx, &ui, "phone-menu");
    assert!(find(cx, &ui, "narrow-panel").is_none());

    // On its side, the phone's sheet stays under the top bar too.
    resize_to(cx, &ui, 844.0, 390.0);
    let (sheet, bar) = (bounds(cx, &ui, "sheet"), bounds(cx, &ui, "topbar"));
    assert!(sheet.top() >= bar.bottom() && sheet.bottom() == px(390.0));
}

#[gpui_kit::test]
fn a_finger_pulls_the_sheet_up_down_and_shut(cx: &mut TestAppContext) {
    let ui = open(cx, 390.0, 844.0);
    click(cx, &ui, "phone-menu");
    let half = bounds(cx, &ui, "sheet");
    let y = f32::from(half.top()) + 20.0;

    finger(
        cx,
        &ui,
        &[
            (195.0, y),
            (195.0, y - 60.0),
            (195.0, y - 200.0),
            (195.0, y - 200.0),
        ],
    );
    let full = bounds(cx, &ui, "sheet");
    assert_eq!(full.top(), bounds(cx, &ui, "topbar").bottom());

    let y = f32::from(full.top()) + 20.0;
    finger(
        cx,
        &ui,
        &[
            (195.0, y),
            (195.0, y + 60.0),
            (195.0, y + 200.0),
            (195.0, y + 200.0),
        ],
    );
    assert_eq!(bounds(cx, &ui, "sheet"), half);

    let y = f32::from(half.top()) + 20.0;
    finger(
        cx,
        &ui,
        &[
            (195.0, y),
            (195.0, y + 60.0),
            (195.0, y + 200.0),
            (195.0, y + 200.0),
        ],
    );
    assert!(find(cx, &ui, "sheet").is_none());
}

#[gpui_kit::test]
fn the_menu_reaches_what_the_top_bar_has_no_room_for(cx: &mut TestAppContext) {
    let ui = open(cx, 390.0, 844.0);
    click(cx, &ui, "phone-menu");
    assert!(find(cx, &ui, "phone-menu-status").is_some());
    for theme in [
        "phone-theme-Light",
        "phone-theme-Dark",
        "phone-theme-System",
    ] {
        click(cx, &ui, theme);
        let on = cx.read(|cx| ui.app.read(cx).theme_preference());
        assert!(theme.ends_with(&format!("{on:?}")), "{theme}: {on:?}");
    }
    click(cx, &ui, "phone-menu-share");
    assert!(find(cx, &ui, "sheet").is_none());
    let share = bounds(cx, &ui, "share-dialog");
    assert!(
        share.left() >= px(0.0) && share.right() <= px(390.0),
        "{share:?}"
    );
    press(cx, &ui, "escape");

    go(cx, &ui, Surface::Notebooks);
    click(cx, &ui, "phone-menu");
    click(cx, &ui, "phone-menu-settings");
    assert_eq!(surface(cx, &ui), Surface::Settings);
    click(cx, &ui, "phone-back");
    assert_eq!(surface(cx, &ui), Surface::Notebooks, "where it came from");

    click(cx, &ui, "phone-menu");
    click(cx, &ui, "phone-menu-projects");
    assert_eq!(surface(cx, &ui), Surface::Home);
    assert!(find(cx, &ui, "phone-tabs").is_none(), "no project, no tabs");
    click(cx, &ui, "phone-menu");
    assert!(find(cx, &ui, "phone-menu-share").is_none());
    assert!(find(cx, &ui, "phone-menu-settings").is_some());
}

#[gpui_kit::test]
fn a_back_swipe_closes_what_lies_over_the_page_and_then_leaves_it(cx: &mut TestAppContext) {
    let ui = open(cx, 390.0, 844.0);
    click(cx, &ui, "phone-menu");
    swipe_back(cx, &ui);
    assert!(find(cx, &ui, "sheet").is_none());
    assert_eq!(surface(cx, &ui), Surface::Canvas);

    click(cx, &ui, "toggle-left-sidebar-btn");
    swipe_back(cx, &ui);
    assert!(find(cx, &ui, "narrow-panel").is_none());
    assert_eq!(surface(cx, &ui), Surface::Canvas);

    go(cx, &ui, Surface::Settings);
    swipe_back(cx, &ui);
    assert_eq!(surface(cx, &ui), Surface::Canvas);
    swipe_back(cx, &ui);
    assert_eq!(surface(cx, &ui), Surface::Home);
    swipe_back(cx, &ui);
    assert_eq!(surface(cx, &ui), Surface::Home);
}

#[gpui_kit::test]
fn the_notch_and_the_keyboard_cover_nothing(cx: &mut TestAppContext) {
    let ui = open(cx, 390.0, 844.0);
    let edges = |top: f32, right: f32, bottom: f32, left: f32| Edges {
        top: px(top),
        right: px(right),
        bottom: px(bottom),
        left: px(left),
    };
    let set = |cx: &mut TestAppContext, safe_area, ime| {
        let insets = WindowInsets {
            safe_area,
            ime,
            ..WindowInsets::default()
        };
        ui.app.update(cx, |a, cx| a.set_insets_for_test(insets, cx));
        frame(cx, &ui);
    };
    let upright = edges(47.0, 0.0, 34.0, 0.0);
    set(cx, upright, Edges::default());
    assert!(bounds(cx, &ui, "topbar").top() >= px(47.0));
    assert_eq!(bounds(cx, &ui, "phone-tabs").bottom(), px(810.0));
    click(cx, &ui, "phone-menu");
    assert_eq!(bounds(cx, &ui, "sheet").bottom(), px(810.0));
    press(cx, &ui, "escape");

    set(cx, upright, edges(0.0, 0.0, 336.0, 0.0));
    assert!(find(cx, &ui, "phone-tabs").is_none(), "room for the text");
    assert_eq!(bounds(cx, &ui, "canvas-viewport").bottom(), px(508.0));
    ui.app.update(cx, |a, cx| a.open_share(cx));
    frame(cx, &ui);
    assert!(bounds(cx, &ui, "share-dialog").bottom() <= px(508.0));
    press(cx, &ui, "escape");
    set(cx, upright, Edges::default());
    assert!(
        find(cx, &ui, "phone-tabs").is_some(),
        "back with the keyboard gone"
    );

    resize_to(cx, &ui, 844.0, 390.0);
    set(cx, edges(0.0, 47.0, 21.0, 47.0), Edges::default());
    assert_eq!(bounds(cx, &ui, "phone-tabs").left(), px(47.0));
    let page = bounds(cx, &ui, "canvas-viewport");
    assert_eq!((page.right(), page.bottom()), (px(797.0), px(369.0)));
}

#[gpui_kit::test]
fn turning_or_splitting_the_screen_keeps_the_place_and_the_selection(cx: &mut TestAppContext) {
    let ui = open(cx, 1400.0, 900.0);
    let before = saved(cx, &ui);
    ui.app
        .update(cx, |a, cx| a.select_layer(Some("box".into()), cx));
    let page = cx.read(|cx| ui.app.read(cx).active_page_id().map(str::to_owned));
    for (width, height, class) in [
        (820.0, 1180.0, SizeClass::Tablet),
        (390.0, 844.0, SizeClass::Phone),
        (844.0, 390.0, SizeClass::Phone),
        (640.0, 900.0, SizeClass::Tablet),
        (1400.0, 900.0, SizeClass::Desktop),
    ] {
        resize_to(cx, &ui, width, height);
        cx.read(|cx| {
            let app = ui.app.read(cx);
            assert_eq!(app.size_class(), class);
            assert_eq!(app.selected_layer_ids(), ["box"], "{width} by {height}");
            assert_eq!(app.active_page_id(), page.as_deref());
            assert_eq!(app.place().surface, Surface::Canvas);
        });
        assert_eq!(
            find(cx, &ui, "phone-tabs").is_some(),
            class == SizeClass::Phone
        );
        if class == SizeClass::Phone {
            click(cx, &ui, "phone-menu");
        } else {
            assert!(find(cx, &ui, "sheet").is_none(), "a sheet is a phone's");
        }
    }
    assert_eq!(saved(cx, &ui), before);
}

#[gpui_kit::test]
fn a_sheet_over_little_room_keeps_its_buttons_in_reach(cx: &mut TestAppContext) {
    let ui = open(cx, 844.0, 390.0);
    ui.app.update(cx, |a, cx| {
        let ime = Edges {
            bottom: px(200.0),
            ..Edges::default()
        };
        let insets = WindowInsets {
            ime,
            ..WindowInsets::default()
        };
        a.set_insets_for_test(insets, cx);
    });
    frame(cx, &ui);
    click(cx, &ui, "phone-menu");
    let top = bounds(cx, &ui, "topbar").bottom();
    for id in ["sheet-handle", "sheet-close"] {
        let b = bounds(cx, &ui, id);
        assert!(b.top() >= top && b.bottom() <= px(190.0), "{id}: {b:?}");
    }
    click(cx, &ui, "sheet-close");
    assert!(find(cx, &ui, "sheet").is_none());
}

#[gpui_kit::test]
fn a_sheet_makes_way_for_another_tab_or_a_panel(cx: &mut TestAppContext) {
    let ui = open(cx, 844.0, 390.0);
    click(cx, &ui, "phone-menu");
    click(cx, &ui, "nav-tab-Notebooks");
    assert_eq!(surface(cx, &ui), Surface::Notebooks);
    assert!(find(cx, &ui, "sheet").is_none(), "the tabs lie beside it");

    go(cx, &ui, Surface::Canvas);
    for button in ["toggle-left-sidebar-btn", "toggle-right-sidebar-btn"] {
        click(cx, &ui, "phone-menu");
        click(cx, &ui, button);
        assert!(find(cx, &ui, "sheet").is_none(), "{button}");
        assert!(find(cx, &ui, "narrow-panel").is_some(), "{button}");
        press(cx, &ui, "escape");
    }
}

/// The inspector is hidden in the wide layout, so its field goes away with the panel.
#[gpui_kit::test]
fn a_value_typed_over_a_narrow_page_is_kept_when_the_window_widens(cx: &mut TestAppContext) {
    let ui = open(cx, 1400.0, 700.0);
    click(cx, &ui, "toggle-right-sidebar-btn");
    assert!(!saved(cx, &ui).right_open);
    ui.app
        .update(cx, |a, cx| a.select_layer(Some("box".into()), cx));
    resize(cx, &ui, 820.0);
    click(cx, &ui, "toggle-right-sidebar-btn");
    click(cx, &ui, "inspector-x");
    for key in ["ctrl-a", "7", "7"] {
        press(cx, &ui, key);
    }
    resize(cx, &ui, 1400.0);
    assert!(find(cx, &ui, "inspector-x").is_none());
    let x = cx.read(|cx| {
        let scene = ui.app.read(cx).scene().unwrap();
        scene.get("box").unwrap().local.unwrap().min.x
    });
    assert_eq!(x, 77.0);
    // The window has the keyboard again.
    assert!(saved(cx, &ui).left_open);
    press(cx, &ui, "ctrl-\\");
    assert!(!saved(cx, &ui).left_open);
}

#[gpui_kit::test]
fn a_back_swipe_ends_a_presentation_first(cx: &mut TestAppContext) {
    let ui = open(cx, 390.0, 844.0);
    press(cx, &ui, "ctrl-alt-enter");
    assert!(find(cx, &ui, "present-stage").is_some());
    swipe_back(cx, &ui);
    assert!(find(cx, &ui, "present-stage").is_none());
    assert_eq!(surface(cx, &ui), Surface::Canvas);
}

#[gpui_kit::test]
fn the_list_of_projects_fits_a_phone(cx: &mut TestAppContext) {
    let ui = open(cx, 390.0, 844.0);
    go(cx, &ui, Surface::Home);
    let card = format!("project-card-{PROJECT}");
    for width in [390.0, 360.0] {
        resize_to(cx, &ui, width, 844.0);
        for id in [
            "refresh-projects",
            "new-project-btn",
            "home-search",
            "scope-All",
            "scope-Owned",
            "scope-Shared",
            "scope-Public",
            "scope-Archived",
            card.as_str(),
        ] {
            let b = bounds(cx, &ui, id);
            assert!(
                b.left() >= px(16.0) && b.right() <= px(width - 16.0),
                "{width}: {id} at {b:?}"
            );
        }
    }

    ui.app
        .update(cx, |a, cx| a.seed_for_test(Vec::new(), None, None, cx));
    for width in [390.0, 360.0] {
        resize_to(cx, &ui, width, 844.0);
        let empty = bounds(cx, &ui, "home-empty");
        let text = bounds(cx, &ui, "home-empty-text");
        assert!(
            text.left() >= empty.left() + px(16.0) && text.right() <= empty.right() - px(16.0),
            "{width}: {text:?} in {empty:?}"
        );
    }
}
