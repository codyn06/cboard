//! The canvas and the graph on a phone (#480), as `docs/design/phone-layout.html` draws them.

mod phone;

use cboard_desktop_gpui::{
    model::Surface,
    scene::{DesignPage, SceneNode, SceneResponse},
};
use gpui_kit::{px, AppContext as _, Bounds, Pixels, TestAppContext};
use phone::*;
use serde_json::{json, Value};
use std::time::Duration;

/// Upright and on its side.
const SIZES: [(f32, f32); 2] = [(390.0, 844.0), (844.0, 390.0)];

const EDITS: [&str; 4] = [
    "phone-move",
    "phone-edit-text",
    "phone-colour",
    "phone-delete",
];

const DRAWING: [&str; 10] = [
    "canvas-toolbar",
    "tool-select",
    "tool-hand",
    "tool-frame",
    "tool-rect",
    "tool-ellipse",
    "tool-text",
    "resize-left-rail",
    "canvas-empty-add-frame",
    "narrow-panel",
];

fn node(id: &str, kind: &str, position: i64, text: &str, meta: Value) -> SceneNode {
    SceneNode {
        id: id.into(),
        kind: kind.into(),
        parent: Some("page-1".into()),
        position,
        title: id.into(),
        text: text.into(),
        meta,
    }
}

fn two_pages() -> SceneResponse {
    SceneResponse {
        nodes: vec![
            node(
                "box",
                "Frame",
                0,
                "",
                json!({"x": 0.0, "y": 0.0, "w": 200.0, "h": 120.0}),
            ),
            node(
                "note",
                "TextNode",
                1,
                "Hello",
                json!({"x": 0.0, "y": 200.0, "w": 200.0, "h": 40.0}),
            ),
        ],
        canvases: vec!["page-1".into(), "page-2".into()],
        designs: vec!["page-1".into(), "page-2".into()],
        design_pages: vec![
            DesignPage {
                id: "page-1".into(),
                title: "Sign-up flow".into(),
            },
            DesignPage {
                id: "page-2".into(),
                title: "Site map".into(),
            },
        ],
        ..scene()
    }
}

fn canvas(cx: &mut TestAppContext, width: f32, height: f32) -> Ui {
    let ui = open(cx, width, height);
    ui.app.update(cx, |a, cx| {
        let projects = a.projects().to_vec();
        a.seed_for_test(projects, Some(PROJECT.into()), Some(two_pages()), cx);
    });
    frame(cx, &ui);
    ui
}

/// Through the chip and the sheet, as a person does.
fn select(cx: &mut TestAppContext, ui: &Ui, id: &str) {
    click(cx, ui, "phone-layers-chip");
    click(cx, ui, &format!("phone-layer-{id}"));
}

fn selected(cx: &mut TestAppContext, ui: &Ui) -> Vec<String> {
    cx.read(|cx| ui.app.read(cx).selected_layer_ids().to_vec())
}

fn at(cx: &mut TestAppContext, ui: &Ui, id: &str) -> Option<(f64, f64)> {
    cx.read(|cx| {
        let scene = ui.app.read(cx).scene().unwrap();
        scene
            .get(id)
            .and_then(|l| l.local)
            .map(|b| (b.min.x, b.min.y))
    })
}

/// How many layers the page has. An undone delete brings a layer back under a new id.
fn layers(cx: &mut TestAppContext, ui: &Ui) -> usize {
    cx.read(|cx| ui.app.read(cx).scene().unwrap().layers().len())
}

fn camera(cx: &mut TestAppContext, ui: &Ui) -> cboard_canvas::Camera {
    cx.read(|cx| ui.app.read(cx).viewport().read(cx).camera())
}

/// The middle of a layer, in the window.
fn middle(cx: &mut TestAppContext, ui: &Ui, id: &str) -> (f32, f32) {
    let page = bounds(cx, ui, "canvas-viewport");
    let world = cx.read(|cx| {
        let scene = ui.app.read(cx).scene().unwrap();
        scene.get(id).unwrap().world.unwrap()
    });
    let center = cboard_canvas::Point::new(
        (world.min.x + world.max.x) / 2.0,
        (world.min.y + world.max.y) / 2.0,
    );
    let on = camera(cx, ui).world_to_screen(center);
    (
        f32::from(page.left()) + on.x as f32,
        f32::from(page.top()) + on.y as f32,
    )
}

fn drag(cx: &mut TestAppContext, ui: &Ui, from: (f32, f32), by: (f32, f32)) {
    let (x, y) = from;
    finger(
        cx,
        ui,
        &[
            from,
            (x + by.0 / 2.0, y + by.1 / 2.0),
            (x + by.0, y + by.1),
            (x + by.0, y + by.1),
        ],
    );
}

fn undo(cx: &mut TestAppContext, ui: &Ui) {
    click(cx, ui, "phone-undo-tool");
}

fn can_undo(cx: &mut TestAppContext, ui: &Ui) -> bool {
    cx.read(|cx| ui.app.read(cx).can_undo())
}

/// Every control is on the screen, large enough, and clear of the others.
#[track_caller]
fn clear_of_each_other(cx: &mut TestAppContext, ui: &Ui, width: f32, height: f32, ids: &[&str]) {
    let all: Vec<(&str, Bounds<Pixels>)> = ids.iter().map(|&id| (id, bounds(cx, ui, id))).collect();
    for (i, &(id, b)) in all.iter().enumerate() {
        assert!(
            b.size.width >= px(44.0) && b.size.height >= px(44.0),
            "{width} by {height}: {id} is small: {b:?}"
        );
        assert!(
            b.left() >= px(0.0)
                && b.top() >= px(0.0)
                && b.right() <= px(width)
                && b.bottom() <= px(height),
            "{width} by {height}: {id} is cut off: {b:?}"
        );
        for &(other, o) in &all[i + 1..] {
            let overlap = b.intersect(&o);
            assert!(
                overlap.size.width <= px(0.5) || overlap.size.height <= px(0.5),
                "{width} by {height}: {id} {b:?} overlaps {other} {o:?}"
            );
        }
    }
}

#[gpui_kit::test]
fn the_chip_opens_a_half_sheet_and_a_tap_selects(cx: &mut TestAppContext) {
    let ui = canvas(cx, 390.0, 844.0);
    for (width, height) in SIZES {
        resize_to(cx, &ui, width, height);
        ui.app.update(cx, |a, cx| a.select_layer(None, cx));
        frame(cx, &ui);
        assert!(
            find(cx, &ui, "phone-edit-bar").is_none(),
            "nothing selected"
        );
        click(cx, &ui, "phone-layers-chip");
        let sheet = bounds(cx, &ui, "sheet");
        assert_eq!(sheet.bottom(), px(height));
        assert!(sheet.top() >= bounds(cx, &ui, "topbar").bottom());
        if height > width {
            assert!(sheet.size.height < px(height / 2.0), "half: {sheet:?}");
        }
        click(cx, &ui, "phone-layer-box");
        assert!(find(cx, &ui, "sheet").is_none(), "the bar is in view");
        assert_eq!(selected(cx, &ui), ["box"]);
        for id in EDITS {
            assert!(find(cx, &ui, id).is_some(), "{id}");
        }
    }
}

#[gpui_kit::test]
fn the_sheet_switches_to_pages_and_opens_one(cx: &mut TestAppContext) {
    let ui = canvas(cx, 390.0, 844.0);
    click(cx, &ui, "phone-layers-chip");
    assert!(find(cx, &ui, "phone-page-page-2").is_none());
    click(cx, &ui, "sheet-tab-pages");
    assert!(find(cx, &ui, "phone-layer-box").is_none());
    for none in ["layer-add-btn", "new-page-btn", "empty-new-page-btn"] {
        assert!(find(cx, &ui, none).is_none(), "{none}");
    }
    click(cx, &ui, "phone-page-page-2");
    assert!(find(cx, &ui, "sheet").is_none());
    cx.read(|cx| assert_eq!(ui.app.read(cx).active_page_id(), Some("page-2")));
}

/// What the last frame drew of resize handles: squares of 8 px, several for each.
fn handles(cx: &mut TestAppContext, ui: &Ui) -> usize {
    cx.update_window(ui.window.into(), |_, window, _| {
        let side = 8.0 * window.scale_factor();
        window
            .painted_quads()
            .iter()
            .filter(|q| {
                let size = q.bounds.size;
                size.width.as_f32() == side && size.height.as_f32() == side
            })
            .count()
    })
    .unwrap()
}

#[gpui_kit::test]
fn nothing_offers_to_draw_resize_or_add(cx: &mut TestAppContext) {
    let ui = canvas(cx, 390.0, 844.0);
    for (width, height) in SIZES {
        resize_to(cx, &ui, width, height);
        select(cx, &ui, "box");
        for none in DRAWING.into_iter().chain([
            "toggle-left-sidebar-btn",
            "toggle-right-sidebar-btn",
            "inspector-x",
        ]) {
            assert!(find(cx, &ui, none).is_none(), "{width}: {none}");
        }
        press(cx, &ui, "ctrl-\\");
        assert!(find(cx, &ui, "narrow-panel").is_none(), "no side panels");
    }
    ui.app
        .update(cx, |a, cx| a.select_layer(Some("box".into()), cx));
    resize_to(cx, &ui, 1400.0, 900.0);
    assert!(handles(cx, &ui) >= 8, "a wide window draws them");
    resize_to(cx, &ui, 390.0, 844.0);
    assert_eq!(handles(cx, &ui), 0);
    // Where a corner handle would be, a drag only pans.
    resize_to(cx, &ui, 390.0, 844.0);
    let page = bounds(cx, &ui, "canvas-viewport");
    let corner = camera(cx, &ui).world_to_screen(cboard_canvas::Point::new(200.0, 120.0));
    let corner = (
        f32::from(page.left()) + corner.x as f32,
        f32::from(page.top()) + corner.y as f32,
    );
    let size = |cx: &mut TestAppContext| {
        cx.read(|cx| ui.app.read(cx).scene().unwrap().get("box").unwrap().local)
    };
    let before = size(cx);
    drag(cx, &ui, corner, (60.0, 60.0));
    assert_eq!(size(cx), before);
    assert!(!can_undo(cx, &ui));
}

#[gpui_kit::test]
fn a_drag_pans_until_move_is_tapped(cx: &mut TestAppContext) {
    let ui = canvas(cx, 390.0, 844.0);
    for (width, height) in SIZES {
        resize_to(cx, &ui, width, height);
        click(cx, &ui, "zoom-fit");
        select(cx, &ui, "box");
        let from = middle(cx, &ui, "box");
        let (place, seen) = (at(cx, &ui, "box"), camera(cx, &ui));
        drag(cx, &ui, from, (60.0, 40.0));
        assert_eq!(at(cx, &ui, "box"), place, "{width}: a drag alone");
        assert_ne!(camera(cx, &ui).origin, seen.origin, "{width}: it pans");

        click(cx, &ui, "phone-move");
        let from = middle(cx, &ui, "box");
        let seen = camera(cx, &ui);
        drag(cx, &ui, from, (60.0, 40.0));
        assert_ne!(at(cx, &ui, "box"), place, "{width}: after Move");
        assert_eq!(camera(cx, &ui).origin, seen.origin, "{width}: it stays");
        assert_eq!(selected(cx, &ui), ["box"]);

        // Move is for one drag.
        let moved = at(cx, &ui, "box");
        let from = middle(cx, &ui, "box");
        drag(cx, &ui, from, (30.0, 30.0));
        assert_eq!(at(cx, &ui, "box"), moved);

        undo(cx, &ui);
        assert_eq!(at(cx, &ui, "box"), place, "one step");
        assert!(!can_undo(cx, &ui));
    }
}

#[gpui_kit::test]
fn edit_text_types_over_a_text_layer_in_one_step(cx: &mut TestAppContext) {
    let ui = canvas(cx, 390.0, 844.0);
    let text = |cx: &mut TestAppContext, ui: &Ui| {
        cx.read(|cx| {
            let scene = ui.app.read(cx).scene().unwrap();
            scene.get("note").unwrap().node.text.clone()
        })
    };
    for (width, height) in SIZES {
        resize_to(cx, &ui, width, height);
        select(cx, &ui, "note");
        click(cx, &ui, "phone-edit-text");
        let field = bounds(cx, &ui, "inline-text-overlay");
        let page = bounds(cx, &ui, "canvas-viewport");
        assert!(field.left() >= page.left() && field.right() <= page.right());
        assert!(field.top() >= page.top() && field.bottom() <= page.bottom());
        assert!(field.size.height >= px(44.0), "{field:?}");
        for key in ["ctrl-a", "y", "o"] {
            press(cx, &ui, key);
        }
        // The same button finishes.
        click(cx, &ui, "phone-edit-text");
        assert!(find(cx, &ui, "inline-text-overlay").is_none());
        assert_eq!(text(cx, &ui), "yo");
        undo(cx, &ui);
        assert_eq!(text(cx, &ui), "Hello");
        assert!(!can_undo(cx, &ui));
    }
    // A shape has no text of its own.
    select(cx, &ui, "box");
    click(cx, &ui, "phone-edit-text");
    assert!(find(cx, &ui, "inline-text-overlay").is_none());
}

#[gpui_kit::test]
fn colour_opens_swatches_and_changes_in_one_step(cx: &mut TestAppContext) {
    let ui = canvas(cx, 390.0, 844.0);
    let fill = |cx: &mut TestAppContext, ui: &Ui| {
        cx.read(|cx| {
            let scene = ui.app.read(cx).scene().unwrap();
            let fill = scene.get("box").unwrap().node.meta.get("fill").cloned();
            fill.filter(|f| !f.is_null())
        })
    };
    for (width, height) in SIZES {
        resize_to(cx, &ui, width, height);
        select(cx, &ui, "box");
        click(cx, &ui, "phone-colour");
        assert!(find(cx, &ui, "color-picker-popover").is_none());
        let sheet = bounds(cx, &ui, "sheet");
        clear_of_each_other(
            cx,
            &ui,
            width,
            height,
            &["phone-swatch-0", "phone-swatch-1", "phone-swatch-8"],
        );
        assert!(bounds(cx, &ui, "phone-swatch-0").top() >= sheet.top());
        click(cx, &ui, "phone-swatch-3");
        assert!(find(cx, &ui, "sheet").is_none());
        assert!(fill(cx, &ui).is_some());
        undo(cx, &ui);
        assert!(fill(cx, &ui).is_none());
        assert!(!can_undo(cx, &ui));
    }
}

#[gpui_kit::test]
fn delete_acts_at_once_and_offers_undo_for_a_while(cx: &mut TestAppContext) {
    let ui = canvas(cx, 390.0, 844.0);
    for (width, height) in SIZES {
        resize_to(cx, &ui, width, height);
        let id = cx.read(|cx| ui.app.read(cx).scene().unwrap().layers()[0].node.id.clone());
        select(cx, &ui, &id);
        click(cx, &ui, "phone-delete");
        assert_eq!(layers(cx, &ui), 1, "at once");
        assert!(find(cx, &ui, "phone-edit-bar").is_none());
        clear_of_each_other(cx, &ui, width, height, &["phone-undo", "zoom-fit"]);
        click(cx, &ui, "phone-undo");
        assert_eq!(layers(cx, &ui), 2, "one step back");
        assert!(!can_undo(cx, &ui));
        assert!(find(cx, &ui, "phone-undo").is_none());
    }
    select(cx, &ui, "note");
    click(cx, &ui, "phone-delete");
    cx.executor().advance_clock(Duration::from_secs(2));
    frame(cx, &ui);
    assert!(find(cx, &ui, "phone-undo").is_some());
    cx.executor().advance_clock(Duration::from_secs(10));
    frame(cx, &ui);
    assert!(find(cx, &ui, "phone-undo").is_none(), "gone after a while");

    // The toolbar's Undo takes the delete back, so the message goes with it.
    click(cx, &ui, "phone-undo-tool");
    let id = cx.read(|cx| {
        let scene = ui.app.read(cx).scene().unwrap();
        scene.layers().last().unwrap().node.id.clone()
    });
    select(cx, &ui, &id);
    click(cx, &ui, "phone-delete");
    click(cx, &ui, "phone-undo-tool");
    assert!(find(cx, &ui, "phone-undo").is_none());
}

#[gpui_kit::test]
fn the_canvas_controls_fit_and_do_not_overlap(cx: &mut TestAppContext) {
    let ui = canvas(cx, 390.0, 844.0);
    for (width, height) in PHONES {
        resize_to(cx, &ui, width, height);
        ui.app
            .update(cx, |a, cx| a.select_layer(Some("box".into()), cx));
        frame(cx, &ui);
        let mut ids = vec![
            "phone-layers-chip",
            "phone-undo-tool",
            "phone-redo-tool",
            "canvas-export",
            "toolbar-present",
            "zoom-out",
            "zoom-reset",
            "zoom-in",
            "zoom-fit",
            "phone-menu",
        ];
        ids.extend(EDITS);
        ids.extend(TABS);
        clear_of_each_other(cx, &ui, width, height, &ids);
        click(cx, &ui, "canvas-export");
        clear_of_each_other(
            cx,
            &ui,
            width,
            height,
            &[
                "canvas-export-svg",
                "canvas-export-png",
                "canvas-export-pdf",
            ],
        );
        click(cx, &ui, "canvas-export");
        let bar = bounds(cx, &ui, "phone-edit-bar");
        let page = bounds(cx, &ui, "canvas-viewport");
        assert!(bar.top() >= page.bottom(), "the bar is under the canvas");
        let chip = bounds(cx, &ui, "phone-layers-chip");
        let top = bounds(cx, &ui, "topbar");
        if width > height && height < 480.0 {
            assert!(chip.bottom() <= top.bottom(), "in the top bar");
            assert!(
                bounds(cx, &ui, "phone-tabs").right() <= page.left(),
                "a rail"
            );
        } else {
            assert!(chip.top() >= page.top() && chip.bottom() <= page.bottom());
        }
    }
}

#[gpui_kit::test]
fn a_presentation_fills_the_screen_and_a_button_leaves_it(cx: &mut TestAppContext) {
    let ui = open(cx, 390.0, 844.0);
    for (width, height) in SIZES {
        resize_to(cx, &ui, width, height);
        click(cx, &ui, "toolbar-present");
        let stage = bounds(cx, &ui, "present-stage");
        assert_eq!(stage.size.width, px(width));
        assert!(find(cx, &ui, "phone-tabs").is_none() && find(cx, &ui, "topbar").is_none());
        clear_of_each_other(
            cx,
            &ui,
            width,
            height,
            &["present-back", "present-forward", "present-exit"],
        );
        assert!(bounds(cx, &ui, "present-exit").top() >= stage.bottom());
        click(cx, &ui, "present-exit");
        assert!(find(cx, &ui, "present-stage").is_none());
    }
}

#[gpui_kit::test]
fn wider_windows_keep_the_old_layout(cx: &mut TestAppContext) {
    let ui = canvas(cx, 390.0, 844.0);
    for width in [800.0, 1400.0] {
        resize_to(cx, &ui, width, 700.0);
        ui.app
            .update(cx, |a, cx| a.select_layer(Some("box".into()), cx));
        frame(cx, &ui);
        for id in ["tool-select", "tool-rect", "toolbar-present", "zoom-fit"] {
            assert!(find(cx, &ui, id).is_some(), "{width}: {id}");
        }
        for none in [
            "phone-layers-chip",
            "phone-edit-bar",
            "phone-undo-tool",
            "phone-tabs",
        ] {
            assert!(find(cx, &ui, none).is_none(), "{width}: {none}");
        }
        // A finger still moves the canvas, and Delete still shows no message.
        press(cx, &ui, "delete");
        assert!(find(cx, &ui, "phone-undo").is_none());
        press(cx, &ui, "ctrl-z");
        assert_eq!(layers(cx, &ui), 2);
        ui.app.update(cx, |a, cx| {
            let projects = a.projects().to_vec();
            a.seed_for_test(projects, Some(PROJECT.into()), Some(two_pages()), cx);
        });
    }
    assert!(find(cx, &ui, "resize-left-rail").is_some());
    assert!(find(cx, &ui, "resize-right-rail").is_some());
}

fn graph(cx: &mut TestAppContext, width: f32, height: f32) -> Ui {
    let ui = open_live(cx, width, height, true);
    go(cx, &ui, Surface::Graph);
    ui.app.update(cx, |a, cx| {
        a.seed_graph_for_test(
            json!([
                {"id": "a", "title": "Lake loop first", "type": "decision", "status": "accepted"},
                {"id": "b", "title": "Bridge check", "type": "task", "status": "doing"}
            ]),
            json!([{"id": "e", "type": "depends_on", "from": "a", "to": "b"}]),
            cx,
        );
    });
    frame(cx, &ui);
    ui
}

fn node_at(cx: &mut TestAppContext, ui: &Ui, id: &str) -> (f32, f32) {
    let at = cx.read(|cx| ui.app.read(cx).graph_node_at_for_test(id, cx));
    let at = at.expect("the node is drawn");
    (at.x.into(), at.y.into())
}

fn graph_pan(cx: &mut TestAppContext, ui: &Ui) -> (f64, f64) {
    let camera = cx.read(|cx| ui.app.read(cx).graph_camera_for_test(cx).unwrap());
    (camera.origin.x, camera.origin.y)
}

fn graph_zoom(cx: &mut TestAppContext, ui: &Ui) -> f64 {
    cx.read(|cx| ui.app.read(cx).graph_camera_for_test(cx).unwrap().zoom())
}

fn graph_selected(cx: &mut TestAppContext, ui: &Ui) -> Option<String> {
    cx.read(|cx| ui.app.read(cx).graph_selection_for_test(cx))
}

fn tap(cx: &mut TestAppContext, ui: &Ui, at: (f32, f32)) {
    finger(cx, ui, &[at, at]);
}

#[gpui_kit::test]
fn a_tap_on_a_node_opens_a_sheet_and_the_graph_still_pans(cx: &mut TestAppContext) {
    let ui = graph(cx, 390.0, 844.0);
    for (width, height) in SIZES {
        resize_to(cx, &ui, width, height);
        click(cx, &ui, "graph-fit");
        assert!(find(cx, &ui, "sheet").is_none());
        let node = node_at(cx, &ui, "a");
        tap(cx, &ui, node);
        let (sheet, bar) = (bounds(cx, &ui, "sheet"), bounds(cx, &ui, "topbar"));
        assert!(find(cx, &ui, "graph-inspector").is_some());
        assert!(find(cx, &ui, "sheet-backdrop").is_none(), "nothing dims");
        assert!(find(cx, &ui, "narrow-panel").is_none());
        assert!(
            find(cx, &ui, "graph-inspector-close").is_none(),
            "one Close"
        );
        assert!(sheet.top() > bar.bottom() + px(40.0), "half: {sheet:?}");
        assert_eq!(sheet.bottom(), px(height));

        // Above the sheet a finger pans, and the buttons zoom.
        let from = (f32::from(bar.left()) + 20.0, f32::from(sheet.top()) - 30.0);
        let before = graph_pan(cx, &ui);
        drag(cx, &ui, from, (80.0, 10.0));
        assert_ne!(graph_pan(cx, &ui), before, "{width}: pans");
        let zoom = graph_zoom(cx, &ui);
        for id in ["graph-zoom-in", "graph-zoom-out", "graph-fit"] {
            assert!(bounds(cx, &ui, id).bottom() <= sheet.top(), "{width}: {id}");
        }
        click(cx, &ui, "graph-zoom-in");
        assert!(graph_zoom(cx, &ui) > zoom);
        assert!(find(cx, &ui, "sheet").is_some(), "it stays");

        click(cx, &ui, "sheet-handle");
        assert_eq!(
            bounds(cx, &ui, "sheet").top(),
            bar.bottom(),
            "the name shows"
        );
        click(cx, &ui, "sheet-close");
        assert!(find(cx, &ui, "sheet").is_none());
        assert!(find(cx, &ui, "graph-inspector").is_none());
    }
}

#[gpui_kit::test]
fn the_filters_open_in_a_sheet_and_there_is_one_sheet_at_a_time(cx: &mut TestAppContext) {
    let ui = graph(cx, 390.0, 844.0);
    for (width, height) in SIZES {
        resize_to(cx, &ui, width, height);
        click(cx, &ui, "graph-drawer-open");
        assert!(find(cx, &ui, "sheet").is_some());
        assert!(find(cx, &ui, "graph-drawer").is_none());
        clear_of_each_other(
            cx,
            &ui,
            width,
            height,
            &["graph-search", "graph-flag-hide-superseded", "sheet-close"],
        );

        // A node takes the filters' place, the menu the node's.
        click(cx, &ui, "sheet-close");
        click(cx, &ui, "graph-fit");
        let node = node_at(cx, &ui, "a");
        tap(cx, &ui, node);
        assert!(find(cx, &ui, "graph-inspector").is_some());
        click(cx, &ui, "graph-drawer-open");
        assert!(find(cx, &ui, "graph-search").is_some());
        assert!(find(cx, &ui, "graph-inspector").is_none(), "one sheet");
        press(cx, &ui, "escape");
        assert!(find(cx, &ui, "sheet").is_none());
        assert_eq!(graph_selected(cx, &ui), None, "no node without its sheet");
        tap(cx, &ui, node);
        click(cx, &ui, "phone-menu");
        assert!(find(cx, &ui, "phone-menu-settings").is_some());
        assert!(find(cx, &ui, "graph-inspector").is_none(), "one sheet");
        press(cx, &ui, "escape");
        assert_eq!(graph_selected(cx, &ui), None, "no node without its sheet");
        tap(cx, &ui, node);
        click(cx, &ui, "graph-changes-open");
        assert!(find(cx, &ui, "sheet").is_none(), "not under the changes");
        click(cx, &ui, "graph-changes-close");

        // A back swipe closes the sheet.
        tap(cx, &ui, node);
        swipe_back(cx, &ui);
        assert!(find(cx, &ui, "sheet").is_none());
        assert_eq!(surface(cx, &ui), Surface::Graph);
    }
}

#[gpui_kit::test]
fn a_node_that_stays_selected_gets_its_sheet_back(cx: &mut TestAppContext) {
    let ui = graph(cx, 1400.0, 700.0);
    let node = node_at(cx, &ui, "a");
    tap(cx, &ui, node);
    assert_eq!(graph_selected(cx, &ui).as_deref(), Some("a"));
    for (width, height) in [(390.0, 844.0), (1400.0, 700.0), (390.0, 844.0)] {
        resize_to(cx, &ui, width, height);
        assert!(find(cx, &ui, "graph-inspector").is_some(), "{width}");
        assert_eq!(find(cx, &ui, "sheet").is_some(), width < 400.0, "{width}");
    }
    go(cx, &ui, Surface::Canvas);
    assert!(find(cx, &ui, "sheet").is_none());
    go(cx, &ui, Surface::Graph);
    assert!(find(cx, &ui, "graph-inspector").is_some());

    // Closed for good.
    click(cx, &ui, "sheet-close");
    frame(cx, &ui);
    assert!(find(cx, &ui, "sheet").is_none());
    assert_eq!(graph_selected(cx, &ui), None);
}

#[gpui_kit::test]
fn a_link_in_the_sheet_opens_its_node_and_rows_fit_a_finger(cx: &mut TestAppContext) {
    let ui = graph(cx, 390.0, 844.0);
    click(cx, &ui, "graph-fit");
    let node = node_at(cx, &ui, "a");
    tap(cx, &ui, node);
    ui.app.update(cx, |a, cx| {
        a.seed_graph_detail_for_test(
            json!({
                "node": {"id": "a", "title": "Lake loop first", "type": "decision", "body": "Open it."},
                "edges": [{"id": "e", "type": "depends_on", "from": "a", "to": "b"}]
            }),
            cx,
        );
    });
    frame(cx, &ui);
    click(cx, &ui, "sheet-handle");
    let full = bounds(cx, &ui, "sheet");
    assert!(bounds(cx, &ui, "graph-edge-0").size.height >= px(44.0));
    click(cx, &ui, "graph-edge-0");
    assert_eq!(bounds(cx, &ui, "sheet"), full, "it keeps its height");
    cx.read(|cx| {
        assert_eq!(
            ui.app.read(cx).graph_selection_for_test(cx).as_deref(),
            Some("b")
        )
    });

    click(cx, &ui, "sheet-close");
    click(cx, &ui, "graph-drawer-open");
    click(cx, &ui, "sheet-handle");
    for id in [
        "graph-sec-filters",
        "graph-sec-groups",
        "graph-sec-display",
        "graph-search",
        "graph-status-select",
        "graph-flag-hide-superseded",
        "graph-flag-hide-archived",
        "graph-flag-include-code",
    ] {
        assert!(bounds(cx, &ui, id).size.height >= px(44.0), "{id}");
    }
}

#[gpui_kit::test]
fn the_search_key_opens_the_filters_sheet(cx: &mut TestAppContext) {
    let ui = graph(cx, 390.0, 844.0);
    press(cx, &ui, "/");
    assert!(find(cx, &ui, "sheet").is_some());
    assert!(find(cx, &ui, "graph-search").is_some());
}

#[gpui_kit::test]
fn the_graph_controls_fit_and_do_not_overlap(cx: &mut TestAppContext) {
    let ui = graph(cx, 390.0, 844.0);
    for (width, height) in PHONES {
        resize_to(cx, &ui, width, height);
        let mut ids = vec![
            "graph-changes-open",
            "graph-drawer-open",
            "graph-zoom-out",
            "graph-zoom-reset",
            "graph-zoom-in",
            "graph-fit",
            "phone-menu",
        ];
        ids.extend(TABS);
        clear_of_each_other(cx, &ui, width, height, &ids);
        assert!(find(cx, &ui, "toggle-right-sidebar-btn").is_none());
    }
}

#[gpui_kit::test]
fn a_wide_graph_keeps_its_panel_and_drawer(cx: &mut TestAppContext) {
    let ui = graph(cx, 1400.0, 700.0);
    resize_to(cx, &ui, 390.0, 844.0);
    resize_to(cx, &ui, 1400.0, 700.0);
    assert!(find(cx, &ui, "resize-right-rail").is_some());
    assert!(find(cx, &ui, "graph-drawer").is_some());
    resize_to(cx, &ui, 800.0, 700.0);
    assert!(find(cx, &ui, "toggle-right-sidebar-btn").is_some());
    click(cx, &ui, "graph-drawer-open");
    assert!(find(cx, &ui, "graph-drawer").is_some());
    assert!(find(cx, &ui, "sheet").is_none());
}
