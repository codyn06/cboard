//! Touch and pen with simulated input. No touch screen or pen has tried any of this.

use cboard_core::presence::{Ephemeral, ViewState};
use cboard_desktop_gpui::{
    model::{ProjectEntry, Surface},
    prefs::{load_prefs, GPUI_PREFS_FILE},
    scene::{DesignPage, SceneResponse},
    shell_view::{register_keybindings, CboardApp, LaunchConfig},
};
use gpui_kit::{
    base::Root, point, px, size, test::TestWindowExt, AppContext as _, Bounds, Entity, Pixels,
    Point, TestAppContext, TouchEvent, TouchId, TouchPhase, VisualTestContext, WindowHandle,
};
use serde_json::json;
use std::time::Duration;

const PROJECT: &str = "019a4000-0000-7000-8000-000000000099";

struct Ui {
    window: WindowHandle<Root>,
    app: Entity<CboardApp>,
}

fn open(cx: &mut TestAppContext, prefs_path: Option<std::path::PathBuf>) -> Ui {
    cx.update(|cx| {
        gpui_kit::init(cx);
        register_keybindings(cx);
    });
    let mut app = None;
    let window = cx.open_window(size(px(1400.0), px(820.0)), |window, cx| {
        let config = LaunchConfig {
            server_url: "http://127.0.0.1:1".into(),
            prefs_path,
            ..LaunchConfig::default()
        };
        let view = cx.new(|cx| CboardApp::new(config, false, window, cx));
        app = Some(view.clone());
        Root::new(view, window, cx)
    });
    let ui = Ui {
        window,
        app: app.unwrap(),
    };
    let project = ProjectEntry {
        id: PROJECT.into(),
        title: "Demo".into(),
        visibility: "private".into(),
        owner_id: "u-local".into(),
        synced: true,
        ..ProjectEntry::default()
    };
    let scene = SceneResponse {
        styles: Default::default(),
        nodes: Vec::new(),
        truncated: false,
        canvases: vec!["page-1".into()],
        designs: vec!["page-1".into()],
        design_pages: vec![DesignPage {
            id: "page-1".into(),
            title: "One".into(),
        }],
        revision: None,
    };
    let notebooks = serde_json::from_value(json!({"nodes": [
        {"id": "1@1", "kind": "NotebookDoc", "parent": null, "position": 0, "title": "Alpha", "meta": {"title": "Alpha", "format": "notebook"}},
        {"id": "4@1", "kind": "SpatialCanvas", "parent": "1@1", "position": 0, "meta": {"template": "ruled"}},
        {"id": "5@1", "kind": "SpatialCanvas", "parent": "1@1", "position": 1, "meta": {"template": "ruled"}}
    ]}))
    .unwrap();
    ui.app.update(cx, |a, cx| {
        a.seed_for_test(vec![project], Some(PROJECT.into()), Some(scene), cx);
        a.seed_notebooks_for_test(notebooks, cx);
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

fn notebooks(cx: &mut TestAppContext) -> Ui {
    let ui = open(cx, None);
    cx.update_window(ui.window.into(), |_, window, cx| {
        ui.app.update(cx, |a, cx| {
            a.switch_surface(Surface::Notebooks, Some(window), cx)
        });
    })
    .unwrap();
    frame(cx, &ui);
    ui
}

fn bounds(cx: &mut TestAppContext, ui: &Ui, id: &str) -> Bounds<Pixels> {
    let id = id.to_owned();
    cx.update_window(ui.window.into(), |_, window, cx| {
        window.render_frame(cx);
        window.find(id).bounds()
    })
    .unwrap()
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

fn touch(cx: &mut TestAppContext, ui: &Ui, id: u64, phase: TouchPhase, at: Point<Pixels>) {
    let mut vcx = VisualTestContext::from_window(ui.window.into(), cx);
    vcx.simulate_event(TouchEvent {
        id: TouchId(id),
        phase,
        position: at,
        ..TouchEvent::default()
    });
    cx.run_until_parked();
    frame(cx, ui);
}

/// One finger down at `from`, across to `to`, and up.
fn swipe(cx: &mut TestAppContext, ui: &Ui, from: Point<Pixels>, to: Point<Pixels>) {
    let half = point((from.x + to.x) / 2.0, (from.y + to.y) / 2.0);
    touch(cx, ui, 1, TouchPhase::Started, from);
    touch(cx, ui, 1, TouchPhase::Moved, half);
    touch(cx, ui, 1, TouchPhase::Moved, to);
    touch(cx, ui, 1, TouchPhase::Ended, to);
}

fn tap(cx: &mut TestAppContext, ui: &Ui, at: Point<Pixels>) {
    touch(cx, ui, 1, TouchPhase::Started, at);
    touch(cx, ui, 1, TouchPhase::Ended, at);
}

/// The pressures of each stroke on the first page.
fn strokes(cx: &mut TestAppContext, ui: &Ui) -> Vec<Vec<f32>> {
    cx.read(|cx| {
        let view = ui.app.read(cx).notebooks_view().unwrap().read(cx);
        view.state().pages[0]
            .strokes
            .iter()
            .map(|s| s.samples.iter().map(|s| s.p).collect())
            .collect()
    })
}

/// Points on the first page.
fn on_page(cx: &mut TestAppContext, ui: &Ui) -> (Point<Pixels>, Point<Pixels>) {
    let card = bounds(cx, ui, "nb-page-4@1").origin;
    (
        card + point(px(80.0), px(300.0)),
        card + point(px(220.0), px(120.0)),
    )
}

fn draw_with_finger(cx: &mut TestAppContext, ui: &Ui, on: bool) {
    ui.app.update(cx, |a, cx| a.set_draw_with_finger(on, cx));
    frame(cx, ui);
}

#[gpui_kit::test]
fn without_the_setting_a_finger_moves_the_page_and_leaves_no_ink(cx: &mut TestAppContext) {
    let ui = notebooks(cx);
    let (from, to) = on_page(cx, &ui);
    let top = bounds(cx, &ui, "nb-page-4@1").top();
    swipe(cx, &ui, from, to);
    assert_eq!(strokes(cx, &ui), Vec::<Vec<f32>>::new());
    assert!(bounds(cx, &ui, "nb-page-4@1").top() < top, "it scrolled");
    cx.executor().advance_clock(Duration::from_secs(2));
    frame(cx, &ui);

    let (from, _) = on_page(cx, &ui);
    tap(cx, &ui, from);
    assert_eq!(strokes(cx, &ui), Vec::<Vec<f32>>::new(), "a tap");
}

#[gpui_kit::test]
fn with_the_setting_a_finger_draws_and_does_not_move_the_page(cx: &mut TestAppContext) {
    let ui = notebooks(cx);
    draw_with_finger(cx, &ui, true);
    let (from, to) = on_page(cx, &ui);
    let top = bounds(cx, &ui, "nb-page-4@1").top();
    // Bent, so that every point of it is kept.
    let corner = point(from.x, to.y);
    touch(cx, &ui, 1, TouchPhase::Started, from);
    touch(cx, &ui, 1, TouchPhase::Moved, corner);
    touch(cx, &ui, 1, TouchPhase::Moved, to);
    assert_eq!(
        bounds(cx, &ui, "nb-page-4@1").top(),
        top,
        "nothing moves under the finger"
    );
    touch(cx, &ui, 1, TouchPhase::Ended, to);
    let drawn = strokes(cx, &ui);
    assert_eq!(drawn.len(), 1);
    assert!(drawn[0].len() >= 3, "{drawn:?}");
    assert!(drawn[0].iter().all(|&p| p == 0.5), "{drawn:?}");
    let (from, _) = on_page(cx, &ui);
    tap(cx, &ui, from);
    assert_eq!(strokes(cx, &ui).len(), 2, "a tap is a dot");
}

#[gpui_kit::test]
fn a_stroke_the_system_takes_back_is_not_kept(cx: &mut TestAppContext) {
    let ui = notebooks(cx);
    draw_with_finger(cx, &ui, true);
    let (from, to) = on_page(cx, &ui);
    touch(cx, &ui, 1, TouchPhase::Started, from);
    touch(cx, &ui, 1, TouchPhase::Moved, to);
    touch(cx, &ui, 1, TouchPhase::Cancelled, to);
    assert_eq!(strokes(cx, &ui), Vec::<Vec<f32>>::new());
}

#[gpui_kit::test]
fn the_mouse_draws_with_the_setting_off_also_after_a_touch(cx: &mut TestAppContext) {
    let ui = notebooks(cx);
    let (from, to) = on_page(cx, &ui);
    tap(cx, &ui, from);
    cx.update_window(ui.window.into(), |_, window, cx| {
        window.drag(from, to, cx);
    })
    .unwrap();
    frame(cx, &ui);
    assert_eq!(strokes(cx, &ui).len(), 1);
}

#[gpui_kit::test]
fn a_finger_that_moves_the_canvas_stops_following(cx: &mut TestAppContext) {
    let ui = open(cx, None);
    ui.app.update(cx, |a, cx| {
        let view = ViewState {
            peer: 42,
            page_id: "page-1".into(),
            x: 0.0,
            y: 0.0,
            zoom: 1.0,
            following: 0,
        };
        a.receive_presence(Ephemeral::View(view), cx);
    });
    frame(cx, &ui);
    click(cx, &ui, "presence-person-42");
    let following = |cx: &mut TestAppContext| cx.read(|cx| ui.app.read(cx).presence_following());
    assert!(following(cx).is_some());
    let camera = cx.read(|cx| ui.app.read(cx).camera());
    let mid = bounds(cx, &ui, "canvas-viewport").center();
    swipe(cx, &ui, mid, mid + point(px(90.0), px(60.0)));
    let moved = cx.read(|cx| ui.app.read(cx).camera());
    assert_eq!(moved.zoom(), camera.zoom(), "it does not zoom");
    // A drag to the right and down brings what is to the left and above into view.
    assert!(moved.origin.x < camera.origin.x, "{moved:?}");
    assert!(moved.origin.y < camera.origin.y, "{moved:?}");
    assert_eq!(following(cx), None);
}

#[gpui_kit::test]
fn the_setting_is_saved_and_not_offered_where_it_does_nothing(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join(GPUI_PREFS_FILE);
    let ui = open(cx, Some(path.clone()));
    assert!(!load_prefs(&path).draw_with_finger);
    draw_with_finger(cx, &ui, true);
    assert!(load_prefs(&path).draw_with_finger);

    let offered = cx
        .update_window(ui.window.into(), |_, window, cx| {
            ui.app.update(cx, |a, cx| {
                a.switch_surface(Surface::Settings, Some(window), cx)
            });
            window.render_frame(cx);
            window.try_find("settings-finger-draws-switch").is_some()
        })
        .unwrap();
    assert_eq!(offered, cboard_desktop_gpui::touch_input::REPORTED);
}

#[gpui_kit::test]
fn a_finger_on_a_panel_over_the_canvas_does_not_move_the_canvas(cx: &mut TestAppContext) {
    let ui = open(cx, None);
    cx.simulate_window_resize(ui.window.into(), size(px(800.0), px(700.0)));
    cx.run_until_parked();
    frame(cx, &ui);
    click(cx, &ui, "toggle-left-sidebar-btn");
    let camera = cx.read(|cx| ui.app.read(cx).camera());
    let panel = bounds(cx, &ui, "narrow-panel").center();
    swipe(cx, &ui, panel, panel + point(px(60.0), px(90.0)));
    assert_eq!(cx.read(|cx| ui.app.read(cx).camera()), camera);
}

#[gpui_kit::test]
fn controls_are_44_px_after_a_touch_and_as_before_after_the_mouse(cx: &mut TestAppContext) {
    const TOP: [&str; 9] = [
        "brand-home-btn",
        "nav-tab-Canvas",
        "nav-tab-Notebooks",
        "nav-tab-Documents",
        "nav-tab-Graph",
        "palette-trigger",
        "share-btn",
        "settings-btn",
        "theme-toggle-btn",
    ];
    let ui = open(cx, None);
    for width in [1400.0, 800.0] {
        cx.simulate_window_resize(ui.window.into(), size(px(width), px(820.0)));
        cx.run_until_parked();
        for (surface, tap_at, own) in [
            (
                Surface::Canvas,
                0.0,
                &[
                    "tool-select",
                    "tool-rect",
                    "toolbar-undo",
                    "zoom-in",
                    "zoom-reset",
                ][..],
            ),
            (
                Surface::Notebooks,
                100.0,
                &["nb-tool-pen", "nb-tool-eraser", "nb-strip-toggle"][..],
            ),
        ] {
            cx.update_window(ui.window.into(), |_, window, cx| {
                ui.app
                    .update(cx, |a, cx| a.switch_surface(surface, Some(window), cx));
            })
            .unwrap();
            frame(cx, &ui);
            let ids: Vec<&str> = TOP.iter().chain(own).copied().collect();
            let sizes = |cx: &mut TestAppContext| -> Vec<(f32, f32)> {
                ids.iter()
                    .map(|id| {
                        let s = bounds(cx, &ui, id).size;
                        (s.width.into(), s.height.into())
                    })
                    .collect()
            };
            let mouse = |cx: &mut TestAppContext| {
                let mut vcx = VisualTestContext::from_window(ui.window.into(), cx);
                vcx.simulate_mouse_move(point(px(2.0), px(2.0)), None, Default::default());
                frame(cx, &ui);
            };
            mouse(cx);
            let with_mouse = sizes(cx);
            assert!(with_mouse.iter().any(|s| s.1 < 44.0), "{with_mouse:?}");

            // A touch on the top edge, where nothing is. Two quick ones in the same place are a
            // double click on the title bar, which maximizes the window on Linux.
            tap(cx, &ui, point(px(width / 2.0 + tap_at), px(2.0)));
            for (id, (w, h)) in ids.iter().zip(sizes(cx)) {
                assert!(w >= 44.0 && h >= 44.0, "{width} {id}: {w} x {h}");
                let b = bounds(cx, &ui, id);
                assert!(
                    b.left() >= px(0.0) && b.right() <= px(width),
                    "{width} {id}: {b:?}"
                );
            }

            mouse(cx);
            assert_eq!(sizes(cx), with_mouse, "{width} {surface:?}");
        }
    }
}
