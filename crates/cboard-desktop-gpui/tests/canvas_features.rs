//! UI tests for device sizes, hide and lock, equal spacing and frame grids (#409).

use cboard_canvas::{Aabb, Point};
use cboard_desktop_gpui::{
    model::ProjectEntry,
    scene::{CanvasTool, DesignPage, SceneNode, SceneResponse},
    shell_view::{register_keybindings, CboardApp, LaunchConfig},
};
use gpui_kit::{
    base::Root, point, px, size, test::TestWindowExt, AppContext as _, Entity, Modifiers,
    MouseButton, MouseMoveEvent, TestAppContext, WindowHandle,
};
use serde_json::{json, Value};

const PROJECT: &str = "019a4000-0000-7000-8000-000000000409";

fn node(id: &str, kind: &str, parent: &str, position: i64, meta: Value) -> SceneNode {
    SceneNode {
        id: id.into(),
        kind: kind.into(),
        parent: Some(parent.into()),
        position,
        title: String::new(),
        text: String::new(),
        meta,
    }
}

fn rect(id: &str, parent: &str, position: i64, x: f64, y: f64, w: f64, h: f64) -> SceneNode {
    node(
        id,
        "VectorPath",
        parent,
        position,
        json!({"shape": "rect", "title": id, "x": x, "y": y, "w": w, "h": h}),
    )
}

/// A frame at (40, 40) holding rectangles `a` at world (60, 60) and `b` at world (260, 60).
fn sample() -> Vec<SceneNode> {
    vec![
        node(
            "hero",
            "Frame",
            "page-1",
            0,
            json!({"title": "Hero", "x": 40.0, "y": 40.0, "w": 420.0, "h": 280.0}),
        ),
        rect("a", "hero", 0, 20.0, 20.0, 100.0, 80.0),
        rect("b", "hero", 1, 220.0, 20.0, 100.0, 80.0),
    ]
}

struct Ui {
    window: WindowHandle<Root>,
    app: Entity<CboardApp>,
}

impl Ui {
    fn new(cx: &mut TestAppContext, nodes: Vec<SceneNode>) -> Self {
        cx.update(|cx| {
            gpui_kit::init(cx);
            register_keybindings(cx);
        });
        let mut app_entity = None;
        let window = cx.open_window(size(px(1280.0), px(820.0)), |window, cx| {
            let view = cx.new(|cx| CboardApp::new(LaunchConfig::default(), false, window, cx));
            app_entity = Some(view.clone());
            Root::new(view, window, cx)
        });
        let ui = Ui {
            window,
            app: app_entity.expect("app view built"),
        };
        ui.load(cx, nodes);
        ui.step(cx, |window, cx| window.click("zoom-reset", cx));
        ui
    }

    /// The page as the server sends it, also after another person's edit.
    fn load(&self, cx: &mut TestAppContext, nodes: Vec<SceneNode>) {
        let projects = vec![ProjectEntry {
            id: PROJECT.to_owned(),
            title: "Canvas".into(),
            visibility: "private".into(),
            owner_id: "u-local".into(),
            ..ProjectEntry::default()
        }];
        let scene = SceneResponse {
            nodes,
            truncated: false,
            canvases: vec!["page-1".into()],
            designs: vec!["page-1".into()],
            design_pages: vec![DesignPage {
                id: "page-1".into(),
                title: "Page".into(),
            }],
            styles: Default::default(),
            revision: None,
        };
        cx.update_window(self.window.into(), |_, _, cx| {
            self.app.update(cx, |app, cx| {
                app.seed_for_test(projects, Some(PROJECT.to_owned()), Some(scene), cx);
            });
        })
        .unwrap();
    }

    /// Draws a frame, then runs `f`; the effects of `f` are applied before this returns.
    fn step<R>(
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

    fn at(
        &self,
        window: &gpui_kit::Window,
        cx: &gpui_kit::App,
        x: f64,
        y: f64,
    ) -> gpui_kit::Point<gpui_kit::Pixels> {
        let bounds = window.find("canvas-viewport").bounds();
        let sp = self.app.read(cx).camera().world_to_screen(Point::new(x, y));
        point(
            bounds.origin.x + px(sp.x as f32),
            bounds.origin.y + px(sp.y as f32),
        )
    }

    fn world(&self, cx: &gpui_kit::App, id: &str) -> Aabb {
        self.app
            .read(cx)
            .scene()
            .unwrap()
            .get(id)
            .unwrap()
            .world
            .unwrap()
    }

    fn selected(&self, cx: &gpui_kit::App) -> Option<String> {
        self.app.read(cx).selected_layer_id().map(str::to_owned)
    }
}

#[gpui_kit::test]
fn the_frame_tool_offers_device_sizes_that_place_a_named_frame_in_view(cx: &mut TestAppContext) {
    let ui = Ui::new(cx, sample());
    ui.step(cx, |window, cx| {
        assert!(window.try_find("preset-phone").is_none());
        window.press("f", cx);
    });
    ui.step(cx, |window, cx| window.click("preset-phone", cx));
    ui.step(cx, |window, cx| {
        let id = ui.selected(cx).expect("the new frame is selected");
        let app = ui.app.read(cx);
        let layer = app.scene().unwrap().get(&id).unwrap();
        assert_eq!(layer.name(), "iPhone 16");
        assert_eq!(layer.parent(), "page-1");
        let frame = layer.world.unwrap();
        assert_eq!((frame.width(), frame.height()), (393.0, 852.0));
        let vp = window.find("canvas-viewport").bounds();
        let cam = app.camera();
        let lo = cam.world_to_screen(frame.min);
        let hi = cam.world_to_screen(frame.max);
        assert!(lo.x >= 0.0 && lo.y >= 0.0, "{lo:?}");
        assert!(hi.x <= f64::from(f32::from(vp.size.width)), "{hi:?}");
        assert!(hi.y <= f64::from(f32::from(vp.size.height)), "{hi:?}");
        assert_eq!(app.viewport().read(cx).tool(), CanvasTool::Select);
        assert!(window.try_find("preset-phone").is_none());
    });
}

#[gpui_kit::test]
fn the_inspector_gives_a_frame_a_device_size_and_swaps_its_sides(cx: &mut TestAppContext) {
    let ui = Ui::new(cx, sample());
    ui.step(cx, |window, cx| window.click("layer-row-hero", cx));
    ui.step(cx, |window, cx| window.click("inspector-swap-size", cx));
    ui.step(cx, |_, cx| {
        assert_eq!(
            ui.world(cx, "hero"),
            Aabb::from_xywh(40.0, 40.0, 280.0, 420.0)
        );
        assert_eq!(ui.world(cx, "a"), Aabb::from_xywh(60.0, 60.0, 100.0, 80.0));
    });
    ui.step(cx, |window, cx| {
        window.click("inspector-presets-toggle", cx)
    });
    ui.step(cx, |window, cx| window.click("inspector-preset-tablet", cx));
    ui.step(cx, |window, cx| {
        assert_eq!(
            ui.world(cx, "hero"),
            Aabb::from_xywh(40.0, 40.0, 820.0, 1180.0)
        );
        window.press("ctrl-z", cx);
    });
    ui.step(cx, |_, cx| {
        assert_eq!(
            ui.world(cx, "hero"),
            Aabb::from_xywh(40.0, 40.0, 280.0, 420.0)
        );
    });
}

/// Rectangles `a` at world (60, 60) and `b` at world (260, 60), both on the page.
fn pair(a: Value) -> Vec<SceneNode> {
    let mut first = rect("a", "page-1", 0, 60.0, 60.0, 100.0, 80.0);
    first
        .meta
        .as_object_mut()
        .unwrap()
        .extend(a.as_object().unwrap().clone());
    vec![first, rect("b", "page-1", 1, 260.0, 60.0, 100.0, 80.0)]
}

impl Ui {
    fn drag(&self, cx: &mut TestAppContext, from: (f64, f64), to: (f64, f64)) {
        self.step(cx, |window, cx| {
            let from = self.at(window, cx, from.0, from.1);
            let to = self.at(window, cx, to.0, to.1);
            window.drag(from, to, cx);
        });
    }

    fn click_world(&self, cx: &mut TestAppContext, x: f64, y: f64) {
        self.drag(cx, (x, y), (x, y));
    }

    fn key(&self, cx: &mut TestAppContext, key: &str) {
        self.step(cx, |window, cx| window.press(key, cx));
    }

    fn click_id(&self, cx: &mut TestAppContext, id: &'static str) {
        self.step(cx, |window, cx| window.click(id, cx));
    }

    /// Puts the pointer on the frame's row, which shows its buttons, then clicks one.
    fn row_button(&self, cx: &mut TestAppContext, id: &'static str) {
        self.step(cx, |window, cx| window.hover("layer-row-hero", cx));
        self.click_id(cx, id);
    }

    fn flags(&self, cx: &mut TestAppContext, id: &str) -> (bool, bool) {
        self.step(cx, |_, cx| {
            let layer = self.app.read(cx).scene().unwrap().get(id).unwrap().clone();
            (layer.hidden, layer.locked)
        })
    }

    fn boxed(&self, cx: &mut TestAppContext, id: &str) -> Aabb {
        self.step(cx, |_, cx| self.world(cx, id))
    }

    fn picked(&self, cx: &mut TestAppContext) -> Vec<String> {
        self.step(cx, |_, cx| self.app.read(cx).selected_layer_ids().to_vec())
    }
}

const A: Aabb = Aabb {
    min: Point { x: 60.0, y: 60.0 },
    max: Point { x: 160.0, y: 140.0 },
};

#[gpui_kit::test]
fn the_lock_shortcut_keeps_a_layer_from_the_canvas_until_it_is_taken_off(cx: &mut TestAppContext) {
    let ui = Ui::new(cx, pair(json!({})));
    ui.click_id(cx, "layer-row-a");
    ui.key(cx, "ctrl-shift-l");
    assert_eq!(ui.flags(cx, "a"), (false, true));

    for key in ["right", "shift-down", "delete"] {
        ui.key(cx, key);
    }
    assert_eq!(ui.boxed(cx, "a"), A);
    assert_eq!(ui.picked(cx), ["a"], "still selected in the list");

    ui.click_world(cx, 500.0, 300.0);
    ui.drag(cx, (100.0, 100.0), (140.0, 130.0));
    assert_eq!(ui.boxed(cx, "a"), A);
    assert!(!ui.picked(cx).contains(&"a".to_owned()));
    ui.key(cx, "ctrl-a");
    assert_eq!(ui.picked(cx), ["b"]);

    ui.click_id(cx, "layer-row-a");
    ui.key(cx, "ctrl-shift-l");
    assert_eq!(ui.flags(cx, "a"), (false, false));
    ui.key(cx, "right");
    assert_eq!(ui.boxed(cx, "a").min.x, 61.0);
    // The nudge, then each lock change, is one step.
    for _ in 0..3 {
        ui.key(cx, "ctrl-z");
    }
    assert_eq!(ui.flags(cx, "a"), (false, false));
    assert_eq!(ui.boxed(cx, "a"), A);
}

#[gpui_kit::test]
fn a_hidden_layer_stays_in_the_list_and_off_the_canvas(cx: &mut TestAppContext) {
    let ui = Ui::new(cx, pair(json!({})));
    ui.click_id(cx, "layer-row-a");
    ui.key(cx, "ctrl-shift-h");
    assert_eq!(ui.flags(cx, "a"), (true, false));
    ui.key(cx, "delete");
    ui.step(cx, |window, cx| {
        assert!(window.try_find("layer-row-a").is_some());
        assert!(ui.app.read(cx).scene().unwrap().get("a").is_some());
    });

    ui.click_world(cx, 100.0, 100.0);
    assert!(ui.picked(cx).is_empty());
    ui.drag(cx, (20.0, 20.0), (400.0, 200.0));
    assert_eq!(ui.picked(cx), ["b"]);
}

#[gpui_kit::test]
fn the_layer_list_hides_and_locks_from_its_buttons_and_menu(cx: &mut TestAppContext) {
    let ui = Ui::new(cx, sample());
    ui.row_button(cx, "layer-lock-hero");
    assert_eq!(ui.flags(cx, "hero"), (false, true));
    ui.step(cx, |_, cx| {
        let scene = ui.app.read(cx).scene().unwrap().clone();
        let child = scene.get("a").unwrap();
        assert!(child.locked, "covered by the frame");
        assert_eq!(child.node.meta.get("locked"), None, "and not written to");
    });
    ui.row_button(cx, "layer-lock-hero");
    assert_eq!(ui.flags(cx, "a"), (false, false));
    ui.row_button(cx, "layer-hide-hero");
    assert_eq!(ui.flags(cx, "a"), (true, false));
    ui.row_button(cx, "layer-hide-hero");

    ui.step(cx, |window, cx| window.right_click("layer-row-hero", cx));
    ui.click_id(cx, "rail-ctx-hide");
    assert_eq!(ui.flags(cx, "hero"), (true, false));
    ui.step(cx, |window, cx| window.right_click("layer-row-hero", cx));
    ui.click_id(cx, "rail-ctx-lock");
    assert_eq!(ui.flags(cx, "hero"), (true, true));
}

#[gpui_kit::test]
fn a_locked_layer_keeps_its_place_in_the_inspector_and_can_be_deleted_from_the_list(
    cx: &mut TestAppContext,
) {
    let ui = Ui::new(cx, sample());
    ui.click_id(cx, "layer-row-hero");
    ui.key(cx, "ctrl-shift-l");
    ui.step(cx, |window, _| {
        assert!(window.try_find("inspector-delete-btn").is_none());
        assert!(window.try_find("inspector-swap-size").is_none());
    });
    ui.step(cx, |window, cx| window.right_click("layer-row-hero", cx));
    ui.click_id(cx, "rail-ctx-delete");
    ui.step(cx, |_, cx| {
        assert!(ui.app.read(cx).scene().unwrap().get("hero").is_none());
    });
}

#[gpui_kit::test]
fn a_drag_ends_when_someone_else_locks_the_layer(cx: &mut TestAppContext) {
    let ui = Ui::new(cx, pair(json!({})));
    let viewport = ui.step(cx, |_, cx| ui.app.read(cx).viewport().clone());
    let points = ui.step(cx, |window, cx| {
        (
            ui.at(window, cx, 100.0, 100.0),
            ui.at(window, cx, 140.0, 130.0),
        )
    });
    ui.step(cx, |window, cx| {
        viewport.update(cx, |view, cx| {
            view.on_mouse_down(
                MouseButton::Left,
                points.0,
                Modifiers::default(),
                1,
                window,
                cx,
            );
            view.handle_mouse_move(
                &MouseMoveEvent {
                    position: points.1,
                    pressed_button: Some(MouseButton::Left),
                    modifiers: Modifiers::default(),
                },
                cx,
            );
        });
    });
    assert!(ui.step(cx, |_, cx| viewport.read(cx).preview_box("a").is_some()));
    ui.load(cx, pair(json!({"locked": true})));
    ui.step(cx, |_, cx| {
        assert!(!viewport.read(cx).is_dragging());
        assert_eq!(viewport.read(cx).preview_box("a"), None);
        assert_eq!(ui.world(cx, "a"), A);
    });
}

#[gpui_kit::test]
fn grouping_leaves_a_locked_layer_where_it_is(cx: &mut TestAppContext) {
    let ui = Ui::new(cx, pair(json!({"locked": true})));
    ui.click_id(cx, "layer-row-a");
    ui.step(cx, |window, cx| {
        window.click_with_modifiers("layer-row-b", Modifiers::shift(), cx)
    });
    assert_eq!(ui.picked(cx), ["a", "b"]);
    ui.key(cx, "ctrl-g");
    ui.step(cx, |_, cx| {
        let scene = ui.app.read(cx).scene().unwrap().clone();
        assert_eq!(scene.get("a").unwrap().parent(), "page-1");
        assert!(scene.is_group(scene.get("b").unwrap().parent()));
    });
}

#[gpui_kit::test]
fn moving_and_resizing_snap_to_the_gap_between_neighbours(cx: &mut TestAppContext) {
    let frame = node(
        "hero",
        "Frame",
        "page-1",
        0,
        json!({"x": 40.0, "y": 40.0, "w": 500.0, "h": 280.0}),
    );
    let ui = Ui::new(
        cx,
        vec![
            frame,
            rect("a", "hero", 0, 20.0, 20.0, 50.0, 80.0),
            rect("b", "hero", 1, 90.0, 20.0, 50.0, 80.0),
            rect("c", "hero", 2, 320.0, 20.0, 50.0, 80.0),
        ],
    );
    let viewport = ui.step(cx, |_, cx| ui.app.read(cx).viewport().clone());
    let points = ui.step(cx, |window, cx| {
        (
            ui.at(window, cx, 385.0, 100.0),
            ui.at(window, cx, 228.0, 100.0),
        )
    });
    ui.step(cx, |window, cx| {
        viewport.update(cx, |view, cx| {
            let none = Modifiers::default();
            view.on_mouse_down(MouseButton::Left, points.0, none, 1, window, cx);
            view.handle_mouse_move(
                &MouseMoveEvent {
                    position: points.1,
                    pressed_button: Some(MouseButton::Left),
                    modifiers: none,
                },
                cx,
            );
        });
    });
    ui.step(cx, |window, cx| {
        let view = viewport.read(cx);
        assert_eq!(view.preview_box("c").unwrap().min.x, 200.0);
        let gaps: Vec<_> = view.active_gaps().iter().map(|g| (g.from, g.to)).collect();
        assert_eq!(gaps, [(110.0, 130.0), (180.0, 200.0)]);
        viewport.update(cx, |view, cx| {
            view.handle_mouse_up(MouseButton::Left, points.1, Modifiers::default(), cx)
        });
        let _ = window;
    });
    assert_eq!(ui.boxed(cx, "c"), Aabb::from_xywh(200.0, 60.0, 50.0, 80.0));
    assert!(ui.step(cx, |_, cx| viewport.read(cx).active_gaps().is_empty()));

    // Pull the left edge away, then back to 3 px off the gap.
    ui.drag(cx, (200.0, 100.0), (220.0, 100.0));
    assert_eq!(ui.boxed(cx, "c").min.x, 220.0);
    ui.drag(cx, (220.0, 100.0), (203.0, 100.0));
    assert_eq!(ui.boxed(cx, "c"), Aabb::from_xywh(200.0, 60.0, 50.0, 80.0));
}

#[gpui_kit::test]
fn a_frame_grid_is_set_in_the_inspector_and_snapped_to_while_shown(cx: &mut TestAppContext) {
    let frame = node(
        "hero",
        "Frame",
        "page-1",
        0,
        json!({"x": 43.0, "y": 40.0, "w": 500.0, "h": 280.0, "grid_color": "#ff0000"}),
    );
    let ui = Ui::new(
        cx,
        vec![frame, rect("a", "hero", 0, 20.0, 20.0, 60.0, 60.0)],
    );
    let meta = |cx: &mut TestAppContext, key: &str| {
        ui.step(cx, |_, cx| {
            let scene = ui.app.read(cx).scene().unwrap().clone();
            scene.get("hero").unwrap().node.meta.get(key).cloned()
        })
    };
    ui.click_id(cx, "layer-row-hero");
    ui.click_id(cx, "inspector-grid-toggle");
    assert_eq!(meta(cx, "grid_shown"), Some(json!(true)));
    ui.click_id(cx, "inspector-grid-size");
    ui.step(cx, |window, cx| {
        window.press("ctrl-a", cx);
        window.input("50", cx);
    });
    ui.key(cx, "enter");
    assert_eq!(meta(cx, "grid_size"), Some(json!(50.0)));
    ui.click_id(cx, "inspector-grid-color-clear");
    assert_eq!(meta(cx, "grid_color"), None);

    // Lines run at x = 93, 143, ... from the frame's corner. 2 px short of one snaps.
    ui.click_world(cx, 600.0, 400.0);
    ui.drag(cx, (90.0, 90.0), (118.0, 90.0));
    assert_eq!(ui.boxed(cx, "a").min, Point::new(93.0, 60.0));

    ui.click_id(cx, "layer-row-hero");
    ui.click_id(cx, "inspector-grid-toggle");
    assert_eq!(meta(cx, "grid_shown"), None);
    ui.click_world(cx, 600.0, 400.0);
    ui.drag(cx, (120.0, 90.0), (168.0, 90.0));
    assert_eq!(ui.boxed(cx, "a").min, Point::new(141.0, 60.0));
}
