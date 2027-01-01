//! An app in a window of any size, and the clicks and fingers that use it.

// Each test file uses a part of this.
#![allow(dead_code)]

use cboard_desktop_gpui::{
    model::{ProjectEntry, SidebarState, Surface},
    narrow::MIN_WINDOW,
    scene::{DesignPage, SceneNode, SceneResponse},
    shell_view::{register_keybindings, CboardApp, LaunchConfig},
};
use gpui_kit::{
    base::Root, point, px, size, test::TestWindowExt, AppContext as _, BackGestureEvent,
    BackGesturePhase, Bounds, Entity, Modifiers, MouseButton, Pixels, TestAppContext, TouchEvent,
    TouchId, TouchPhase, VisualTestContext, WindowHandle,
};
use serde_json::json;

pub const PROJECT: &str = "019a4000-0000-7000-8000-000000000099";

pub struct Ui {
    pub window: WindowHandle<Root>,
    pub app: Entity<CboardApp>,
}

pub fn scene() -> SceneResponse {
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

pub fn notebooks() -> cboard_notes::model::SceneResponse {
    serde_json::from_value(json!({"nodes": [
        {"id": "1@1", "kind": "NotebookDoc", "parent": null, "position": 0, "title": "Alpha", "meta": {"title": "Alpha", "format": "notebook"}},
        {"id": "4@1", "kind": "SpatialCanvas", "parent": "1@1", "position": 0, "meta": {"template": "ruled"}}
    ]}))
    .unwrap()
}

pub fn open(cx: &mut TestAppContext, width: f32, height: f32) -> Ui {
    open_live(cx, width, height, false)
}

/// `live` gives the app a client, which the Graph tab needs to exist.
pub fn open_live(cx: &mut TestAppContext, width: f32, height: f32, live: bool) -> Ui {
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

pub fn frame(cx: &mut TestAppContext, ui: &Ui) {
    for _ in 0..2 {
        cx.update_window(ui.window.into(), |_, window, cx| window.render_frame(cx))
            .unwrap();
        cx.run_until_parked();
    }
}

pub fn resize(cx: &mut TestAppContext, ui: &Ui, width: f32) {
    resize_to(cx, ui, width, 700.0);
}

pub fn resize_to(cx: &mut TestAppContext, ui: &Ui, width: f32, height: f32) {
    cx.simulate_window_resize(ui.window.into(), size(px(width), px(height)));
    cx.run_until_parked();
    frame(cx, ui);
}

pub fn go(cx: &mut TestAppContext, ui: &Ui, surface: Surface) {
    cx.update_window(ui.window.into(), |_, window, cx| {
        ui.app
            .update(cx, |a, cx| a.switch_surface(surface, Some(window), cx));
    })
    .unwrap();
    frame(cx, ui);
}

pub fn find(cx: &mut TestAppContext, ui: &Ui, id: &str) -> Option<Bounds<Pixels>> {
    let id = id.to_owned();
    cx.update_window(ui.window.into(), |_, window, cx| {
        window.render_frame(cx);
        window.try_find(id).map(|e| e.bounds())
    })
    .unwrap()
}

#[track_caller]
pub fn bounds(cx: &mut TestAppContext, ui: &Ui, id: &str) -> Bounds<Pixels> {
    match find(cx, ui, id) {
        Some(b) => b,
        None => panic!("no {id}"),
    }
}

pub fn click(cx: &mut TestAppContext, ui: &Ui, id: &str) {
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
pub fn click_at(cx: &mut TestAppContext, ui: &Ui, x: f32, y: f32) {
    let mut vcx = VisualTestContext::from_window(ui.window.into(), cx);
    let at = point(px(x), px(y));
    vcx.simulate_mouse_down(at, MouseButton::Left, Modifiers::default());
    vcx.simulate_mouse_up(at, MouseButton::Left, Modifiers::default());
    cx.run_until_parked();
    frame(cx, ui);
}

pub fn press(cx: &mut TestAppContext, ui: &Ui, key: &str) {
    let key = key.to_owned();
    cx.update_window(ui.window.into(), |_, window, cx| {
        window.press(&key, cx);
    })
    .unwrap();
    cx.run_until_parked();
    frame(cx, ui);
}

pub fn saved(cx: &mut TestAppContext, ui: &Ui) -> SidebarState {
    cx.read(|cx| ui.app.read(cx).sidebar_state())
}

pub fn width_of(b: Bounds<Pixels>) -> f32 {
    f32::from(b.size.width)
}

pub const TABS: [&str; 4] = [
    "nav-tab-Canvas",
    "nav-tab-Notebooks",
    "nav-tab-Documents",
    "nav-tab-Graph",
];

/// An upright phone, one on its side, and the smallest window.
pub const PHONES: [(f32, f32); 3] = [(390.0, 844.0), (844.0, 390.0), MIN_WINDOW];

pub fn surface(cx: &mut TestAppContext, ui: &Ui) -> Surface {
    cx.read(|cx| ui.app.read(cx).place().surface)
}

/// Moves one finger along `path`, down at its first point and up at its last.
pub fn finger(cx: &mut TestAppContext, ui: &Ui, path: &[(f32, f32)]) {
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

pub fn swipe_back(cx: &mut TestAppContext, ui: &Ui) {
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
