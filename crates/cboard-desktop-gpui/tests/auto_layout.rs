//! UI tests for auto layout (#412).
use cboard_canvas::{Aabb, Point};
use cboard_desktop_gpui::{
    model::ProjectEntry,
    scene::{DesignPage, SceneNode, SceneResponse},
    shell_view::{register_keybindings, CboardApp, LaunchConfig},
};
use gpui_kit::{
    base::Root, point, px, size, test::TestWindowExt, AppContext as _, Entity, Modifiers,
    MouseButton, MouseMoveEvent, TestAppContext, WindowHandle,
};
use serde_json::{json, Value};

const PROJECT: &str = "019a4000-0000-7000-8000-000000000412";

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
        // The list starts with frames closed.
        ui.step(cx, |window, cx| {
            if window.try_find("layer-toggle-hero").is_some() {
                window.click("layer-toggle-hero", cx);
            }
        });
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
            styles: Default::default(),
            nodes,
            truncated: false,
            canvases: vec!["page-1".into()],
            designs: vec!["page-1".into()],
            design_pages: vec![DesignPage {
                id: "page-1".into(),
                title: "Page".into(),
            }],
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

/// A free frame at (40, 40): `b` sits left of `a`, so a row puts `b` first. `c` is on the page.
fn free() -> Vec<SceneNode> {
    vec![
        node(
            "hero",
            "Frame",
            "page-1",
            0,
            json!({"title": "Hero", "x": 40.0, "y": 40.0, "w": 420.0, "h": 280.0}),
        ),
        rect("a", "hero", 0, 220.0, 60.0, 100.0, 80.0),
        rect("b", "hero", 1, 20.0, 20.0, 100.0, 80.0),
        rect("c", "page-1", 1, 560.0, 60.0, 60.0, 60.0),
    ]
}

/// `hero` as a row with a gap of 20 holding `a`, `b` and `d` at x 0, 120 and 240.
fn row() -> Vec<SceneNode> {
    vec![
        node(
            "hero",
            "Frame",
            "page-1",
            0,
            json!({"title": "Hero", "x": 40.0, "y": 40.0, "w": 420.0, "h": 280.0,
                "layout": "row", "layout_gap": 20}),
        ),
        rect("a", "hero", 0, 0.0, 0.0, 100.0, 80.0),
        rect("b", "hero", 1, 120.0, 0.0, 100.0, 80.0),
        rect("d", "hero", 2, 240.0, 0.0, 100.0, 80.0),
        rect("c", "page-1", 1, 560.0, 60.0, 60.0, 60.0),
    ]
}

impl Ui {
    fn xy(&self, cx: &gpui_kit::App, id: &str) -> (f64, f64) {
        let b = self.world(cx, id);
        (b.min.x, b.min.y)
    }

    fn parent(&self, cx: &gpui_kit::App, id: &str) -> String {
        let scene = self.app.read(cx);
        scene.scene().unwrap().get(id).unwrap().parent().to_owned()
    }

    fn click(&self, cx: &mut TestAppContext, id: &'static str) {
        self.step(cx, |window, cx| window.click(id, cx));
    }

    fn press(&self, cx: &mut TestAppContext, key: &str) {
        self.step(cx, |window, cx| window.press(key, cx));
    }

    /// Drags from one world point to another, returning whether an insertion line showed.
    fn drag(&self, cx: &mut TestAppContext, from: (f64, f64), to: (f64, f64)) -> bool {
        let (start, end) = self.step(cx, |window, cx| {
            (
                self.at(window, cx, from.0, from.1),
                self.at(window, cx, to.0, to.1),
            )
        });
        let viewport = self.step(cx, |_, cx| self.app.read(cx).viewport().clone());
        let none = Modifiers::default();
        self.step(cx, |window, cx| {
            viewport.update(cx, |view, cx| {
                view.on_mouse_down(MouseButton::Left, start, none, 1, window, cx);
                view.handle_mouse_move(
                    &MouseMoveEvent {
                        position: end,
                        pressed_button: Some(MouseButton::Left),
                        modifiers: none,
                    },
                    cx,
                );
            });
        });
        let line = self.step(cx, |_, cx| viewport.read(cx).stack_line().is_some());
        self.step(cx, |_, cx| {
            viewport.update(cx, |view, cx| {
                view.handle_mouse_up(MouseButton::Left, end, none, cx)
            });
        });
        line
    }
}

#[gpui_kit::test]
fn turning_a_row_on_orders_children_as_they_stand_and_undo_restores_them(cx: &mut TestAppContext) {
    let ui = Ui::new(cx, free());
    ui.click(cx, "layer-row-hero");
    ui.click(cx, "inspector-layout-row");
    ui.step(cx, |_, cx| {
        // The gap is the one between them, and each keeps its size.
        assert_eq!(ui.xy(cx, "b"), (40.0, 40.0));
        assert_eq!(ui.xy(cx, "a"), (240.0, 40.0));
    });
    ui.press(cx, "ctrl-z");
    ui.step(cx, |_, cx| {
        assert_eq!(ui.xy(cx, "a"), (260.0, 100.0));
        assert_eq!(ui.xy(cx, "b"), (60.0, 60.0));
    });
}

#[gpui_kit::test]
fn dragging_in_a_row_reorders_out_frees_and_in_inserts(cx: &mut TestAppContext) {
    let ui = Ui::new(cx, row());
    ui.click(cx, "layer-row-a");
    // `a` past the middle of `b`.
    assert!(ui.drag(cx, (90.0, 80.0), (240.0, 80.0)));
    ui.step(cx, |_, cx| {
        assert_eq!(ui.xy(cx, "b"), (40.0, 40.0));
        assert_eq!(ui.xy(cx, "a"), (160.0, 40.0));
        assert_eq!(ui.xy(cx, "d"), (280.0, 40.0));
    });
    ui.press(cx, "ctrl-z");
    ui.step(cx, |_, cx| assert_eq!(ui.xy(cx, "a"), (40.0, 40.0)));

    // Out of the frame: it is free, and the others close up.
    assert!(!ui.drag(cx, (90.0, 80.0), (90.0, 500.0)));
    ui.step(cx, |_, cx| {
        assert_eq!(ui.parent(cx, "a"), "page-1");
        assert_eq!(ui.xy(cx, "a"), (40.0, 460.0));
        assert_eq!(ui.xy(cx, "b"), (40.0, 40.0));
    });
    ui.press(cx, "ctrl-z");
    ui.step(cx, |_, cx| {
        assert_eq!(ui.parent(cx, "a"), "hero");
        assert_eq!(ui.xy(cx, "b"), (160.0, 40.0));
    });

    // `c` from the page to before `b`.
    ui.click(cx, "layer-row-c");
    assert!(ui.drag(cx, (590.0, 90.0), (170.0, 80.0)));
    ui.step(cx, |_, cx| {
        assert_eq!(ui.parent(cx, "c"), "hero");
        assert_eq!(ui.xy(cx, "c"), (160.0, 40.0));
        assert_eq!(ui.xy(cx, "b"), (240.0, 40.0));
    });
    ui.press(cx, "ctrl-z");
    ui.step(cx, |_, cx| {
        assert_eq!(ui.parent(cx, "c"), "page-1");
        assert_eq!(ui.xy(cx, "c"), (560.0, 60.0));
    });
}

#[gpui_kit::test]
fn arrows_move_a_child_one_place_along_its_row(cx: &mut TestAppContext) {
    let ui = Ui::new(cx, row());
    ui.click(cx, "layer-row-a");
    ui.press(cx, "right");
    ui.step(cx, |_, cx| {
        assert_eq!(ui.xy(cx, "a"), (160.0, 40.0));
        assert_eq!(ui.xy(cx, "b"), (40.0, 40.0));
    });
    ui.press(cx, "down");
    ui.step(cx, |_, cx| assert_eq!(ui.xy(cx, "a"), (160.0, 40.0)));
    ui.press(cx, "shift-left");
    ui.step(cx, |_, cx| assert_eq!(ui.xy(cx, "a"), (40.0, 40.0)));
}

#[gpui_kit::test]
fn delete_hide_and_duplicate_lay_the_row_out_and_undo_in_one_step(cx: &mut TestAppContext) {
    let keys = [
        ("delete", 40.0),
        ("ctrl-shift-h", 40.0),
        ("ctrl-d", 160.0),
        ("ctrl-g", 160.0),
    ];
    for (key, b_at) in keys {
        let ui = Ui::new(cx, row());
        ui.click(cx, "layer-row-a");
        ui.press(cx, key);
        ui.step(cx, |_, cx| assert_eq!(ui.xy(cx, "b").0, b_at, "{key}"));
        ui.press(cx, "ctrl-z");
        ui.step(cx, |_, cx| {
            // A deleted layer comes back under a new id.
            let app = ui.app.read(cx);
            let layers = app.scene().unwrap().layers();
            let a = layers.iter().find(|l| l.name() == "a").unwrap();
            assert_eq!(a.world.unwrap().min.x, 40.0, "{key}");
            assert_eq!(ui.xy(cx, "b"), (160.0, 40.0), "{key}");
            assert_eq!(ui.xy(cx, "d"), (280.0, 40.0), "{key}");
        });
    }
}

#[gpui_kit::test]
fn the_inspector_sets_stack_and_child_sizes_and_undo_takes_them_back(cx: &mut TestAppContext) {
    let ui = Ui::new(cx, row());
    ui.click(cx, "layer-row-b");
    ui.click(cx, "inspector-layout-width-fill");
    ui.step(cx, |_, cx| {
        assert_eq!(ui.world(cx, "b").width(), 180.0);
        assert_eq!(ui.xy(cx, "d").0, 360.0);
    });
    ui.press(cx, "ctrl-z");
    ui.step(cx, |_, cx| assert_eq!(ui.world(cx, "b").width(), 100.0));

    ui.click(cx, "layer-row-hero");
    ui.click(cx, "inspector-layout-fit-w");
    ui.step(cx, |_, cx| assert_eq!(ui.world(cx, "hero").width(), 340.0));
    ui.click(cx, "inspector-layout-column");
    ui.step(cx, |_, cx| assert_eq!(ui.xy(cx, "b"), (40.0, 140.0)));
    ui.press(cx, "ctrl-z");
    ui.press(cx, "ctrl-z");
    ui.step(cx, |_, cx| {
        assert_eq!(ui.world(cx, "hero").width(), 420.0);
        assert_eq!(ui.xy(cx, "b"), (160.0, 40.0));
    });
}

#[gpui_kit::test]
fn a_resize_of_a_filling_child_fixes_its_width(cx: &mut TestAppContext) {
    let mut nodes = row();
    nodes[2].meta["layout_w"] = json!("fill");
    nodes[2].meta["w"] = json!(180.0);
    nodes[3].meta["x"] = json!(320.0);
    let ui = Ui::new(cx, nodes);
    ui.click(cx, "layer-row-b");
    // The right edge of `b`, pulled in by 80.
    ui.drag(cx, (340.0, 80.0), (260.0, 80.0));
    ui.step(cx, |_, cx| {
        assert_eq!(ui.world(cx, "b").width(), 100.0);
        assert_eq!(ui.xy(cx, "d").0, 280.0);
    });
}

#[gpui_kit::test]
fn shift_a_wraps_the_selection_in_a_row_and_undo_unwraps_it(cx: &mut TestAppContext) {
    let ui = Ui::new(cx, free());
    ui.click(cx, "layer-row-hero");
    ui.press(cx, "shift-a");
    ui.step(cx, |_, cx| {
        let stack = ui.selected(cx).expect("the stack is selected");
        assert_ne!(stack, "hero");
        assert_eq!(ui.parent(cx, "hero"), stack);
        assert_eq!(ui.parent(cx, &stack), "page-1");
        assert_eq!(ui.xy(cx, "hero"), (40.0, 40.0));
    });
    ui.press(cx, "ctrl-z");
    ui.step(cx, |_, cx| {
        assert_eq!(ui.parent(cx, "hero"), "page-1");
        assert_eq!(ui.xy(cx, "a"), (260.0, 100.0));
    });
}
