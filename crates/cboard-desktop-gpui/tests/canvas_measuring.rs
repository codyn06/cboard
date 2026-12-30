//! UI tests for measuring, column guides and copy as CSS (#420).

use cboard_canvas::{measure, Aabb, Point};
use cboard_desktop_gpui::{
    model::ProjectEntry,
    scene::{DesignPage, SceneNode, SceneResponse},
    shell_view::{register_keybindings, CboardApp, LaunchConfig},
};
use gpui_kit::{
    base::Root, point, px, size, test::TestWindowExt, AppContext as _, ClipboardItem, Entity,
    Modifiers, ModifiersChangedEvent, MouseMoveEvent, PlatformInput, TestAppContext,
    VisualTestContext, WindowHandle,
};
use serde_json::{json, Value};

const PROJECT: &str = "019a4000-0000-7000-8000-000000000420";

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

/// A frame at (40, 40) holding `a` at world (60, 60), `b` at (260, 60) and `c` at (60, 200).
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
        rect("c", "hero", 2, 20.0, 160.0, 100.0, 40.0),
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
}

const ALT: Modifiers = Modifiers {
    alt: true,
    control: false,
    shift: false,
    platform: false,
    function: false,
};

impl Ui {
    fn click_id(&self, cx: &mut TestAppContext, id: &'static str) {
        self.step(cx, |window, cx| window.click(id, cx));
    }

    fn move_to(&self, cx: &mut TestAppContext, x: f64, y: f64, modifiers: Modifiers) {
        self.step(cx, |window, cx| {
            let position = self.at(window, cx, x, y);
            window.dispatch_event(
                PlatformInput::MouseMove(MouseMoveEvent {
                    position,
                    pressed_button: None,
                    modifiers,
                }),
                cx,
            );
        });
    }

    fn hold(&self, cx: &mut TestAppContext, modifiers: Modifiers) {
        self.step(cx, |window, cx| {
            window.dispatch_event(
                PlatformInput::ModifiersChanged(ModifiersChangedEvent {
                    modifiers,
                    capslock: Default::default(),
                }),
                cx,
            );
        });
    }

    /// What is measured, as the labels from left to right, then top to bottom.
    fn measured(&self, cx: &mut TestAppContext) -> Vec<String> {
        self.step(cx, |_, cx| {
            let viewport = self.app.read(cx).viewport().clone();
            let shown = viewport
                .read(cx)
                .distances()
                .iter()
                .map(measure::label)
                .collect();
            shown
        })
    }
}

#[gpui_kit::test]
fn alt_shows_distances_from_the_selection_to_what_is_hovered(cx: &mut TestAppContext) {
    let ui = Ui::new(cx, sample());
    ui.click_id(cx, "layer-toggle-hero");
    ui.click_id(cx, "layer-row-a");
    let none: [&str; 0] = [];

    ui.move_to(cx, 300.0, 100.0, Modifiers::default());
    assert_eq!(ui.measured(cx), none);
    // Alt with the pointer still, then off again.
    ui.hold(cx, ALT);
    assert_eq!(ui.measured(cx), ["100"]);
    ui.hold(cx, Modifiers::default());
    assert_eq!(ui.measured(cx), none);

    // Another layer, then empty space in the frame: left, right, top, bottom.
    ui.move_to(cx, 100.0, 220.0, ALT);
    assert_eq!(ui.measured(cx), ["60"]);
    ui.move_to(cx, 400.0, 280.0, ALT);
    assert_eq!(ui.measured(cx), ["20", "300", "20", "180"]);
    // The selection itself and the empty page measure nothing.
    ui.move_to(cx, 100.0, 100.0, ALT);
    assert_eq!(ui.measured(cx), none);
    ui.move_to(cx, 700.0, 500.0, ALT);
    assert_eq!(ui.measured(cx), none);

    // Several layers measure from their outer box.
    ui.step(cx, |window, cx| window.press("ctrl-a", cx));
    ui.click_id(cx, "layer-row-a");
    ui.step(cx, |window, cx| {
        window.click_with_modifiers("layer-row-b", Modifiers::shift(), cx)
    });
    ui.move_to(cx, 100.0, 220.0, ALT);
    assert_eq!(ui.measured(cx), ["60"]);
}

#[gpui_kit::test]
fn distances_are_dropped_in_a_drag_without_the_window_and_in_present(cx: &mut TestAppContext) {
    let ui = Ui::new(cx, sample());
    ui.click_id(cx, "layer-toggle-hero");
    ui.click_id(cx, "layer-row-a");
    let none: [&str; 0] = [];

    ui.move_to(cx, 300.0, 100.0, ALT);
    assert_eq!(ui.measured(cx), ["100"]);
    ui.step(cx, |window, cx| {
        let from = ui.at(window, cx, 100.0, 100.0);
        let viewport = ui.app.read(cx).viewport().clone();
        viewport.update(cx, |view, cx| {
            view.on_mouse_down(gpui_kit::MouseButton::Left, from, ALT, 1, window, cx)
        });
    });
    assert_eq!(ui.measured(cx), none);
    ui.step(cx, |_, cx| {
        let viewport = ui.app.read(cx).viewport().clone();
        viewport.update(cx, |view, cx| view.cancel_drag(cx));
    });

    ui.move_to(cx, 300.0, 100.0, ALT);
    assert_eq!(ui.measured(cx), ["100"]);
    let mut visual = VisualTestContext::from_window(ui.window.into(), cx);
    visual.update(|window, _| window.activate_window());
    visual.run_until_parked();
    visual.deactivate_window();
    visual.run_until_parked();
    assert_eq!(ui.measured(cx), none);

    ui.move_to(cx, 300.0, 100.0, ALT);
    assert_eq!(ui.measured(cx), ["100"]);
    ui.step(cx, |window, cx| window.press("ctrl-alt-enter", cx));
    ui.step(cx, |window, cx| window.press("escape", cx));
    assert_eq!(
        ui.measured(cx),
        none,
        "Alt let go while presenting is not remembered"
    );
}

fn one_in_a_frame() -> Vec<SceneNode> {
    let mut nodes = sample();
    nodes.truncate(2);
    nodes
}

impl Ui {
    fn drag(&self, cx: &mut TestAppContext, from: (f64, f64), to: (f64, f64)) {
        self.step(cx, |window, cx| {
            let from = self.at(window, cx, from.0, from.1);
            let to = self.at(window, cx, to.0, to.1);
            window.drag(from, to, cx);
        });
    }

    fn type_in(&self, cx: &mut TestAppContext, id: &'static str, text: &str) {
        self.click_id(cx, id);
        self.step(cx, |window, cx| {
            window.press("ctrl-a", cx);
            window.input(text, cx);
        });
        self.step(cx, |window, cx| window.press("enter", cx));
    }

    fn meta(&self, cx: &mut TestAppContext, id: &str, key: &str) -> Option<Value> {
        self.step(cx, |_, cx| {
            let scene = self.app.read(cx).scene().unwrap().clone();
            scene.get(id).unwrap().node.meta.get(key).cloned()
        })
    }

    fn boxed(&self, cx: &mut TestAppContext, id: &str) -> Aabb {
        self.step(cx, |_, cx| {
            self.app
                .read(cx)
                .scene()
                .unwrap()
                .get(id)
                .unwrap()
                .world
                .unwrap()
        })
    }
}

#[gpui_kit::test]
fn columns_are_set_in_the_inspector_and_snapped_to_while_shown(cx: &mut TestAppContext) {
    let ui = Ui::new(cx, one_in_a_frame());
    ui.click_id(cx, "layer-row-hero");
    ui.click_id(cx, "inspector-columns-toggle");
    assert_eq!(ui.meta(cx, "hero", "columns_shown"), Some(json!(true)));
    ui.type_in(cx, "inspector-column-count", "4");
    ui.type_in(cx, "inspector-column-margin", "20");
    ui.type_in(cx, "inspector-column-gutter", "20");
    for (key, value) in [
        ("column_count", 4.0),
        ("column_margin", 20.0),
        ("column_gutter", 20.0),
    ] {
        assert_eq!(ui.meta(cx, "hero", key), Some(json!(value)), "{key}");
    }
    ui.type_in(cx, "inspector-column-count", "900");
    assert_eq!(ui.meta(cx, "hero", "column_count"), Some(json!(64.0)));
    ui.type_in(cx, "inspector-column-count", "4");

    // Four columns of 80: 60..140, 160..240, 260..340, 360..440. A move 2 short of one.
    ui.drag(cx, (100.0, 100.0), (198.0, 100.0));
    assert_eq!(ui.boxed(cx, "a"), Aabb::from_xywh(160.0, 60.0, 100.0, 80.0));
    // The right edge, 3 short of the third column's.
    ui.drag(cx, (260.0, 100.0), (337.0, 100.0));
    assert_eq!(ui.boxed(cx, "a"), Aabb::from_xywh(160.0, 60.0, 180.0, 80.0));

    ui.click_id(cx, "layer-row-hero");
    ui.click_id(cx, "inspector-columns-toggle");
    assert_eq!(ui.meta(cx, "hero", "columns_shown"), None);
    ui.drag(cx, (250.0, 100.0), (268.0, 100.0));
    assert_eq!(ui.boxed(cx, "a").min.x, 178.0);
    // The move, then the switch, are each one step.
    ui.step(cx, |window, cx| window.press("ctrl-z", cx));
    ui.step(cx, |window, cx| window.press("ctrl-z", cx));
    assert_eq!(ui.meta(cx, "hero", "columns_shown"), Some(json!(true)));
}

#[gpui_kit::test]
fn a_component_made_of_a_frame_keeps_its_columns(cx: &mut TestAppContext) {
    let mut nodes = one_in_a_frame();
    let meta = nodes[0].meta.as_object_mut().unwrap();
    meta.insert("columns_shown".into(), json!(true));
    meta.insert("column_count".into(), json!(3));
    let ui = Ui::new(cx, nodes);
    ui.click_id(cx, "layer-row-hero");
    ui.step(cx, |window, cx| window.press("ctrl-alt-k", cx));
    assert_eq!(ui.meta(cx, "hero", "column_count"), Some(json!(3)));
}

impl Ui {
    /// The clipboard text and the toasts, both emptied by `copy`.
    fn copied(&self, cx: &mut TestAppContext) -> (String, Vec<String>) {
        self.step(cx, |_, cx| {
            let text = cx.read_from_clipboard().and_then(|item| item.text());
            cx.write_to_clipboard(ClipboardItem::new_string(String::new()));
            let toasts = self.app.read(cx).toasts().iter();
            (
                text.unwrap_or_default(),
                toasts.map(|t| t.message.clone()).collect(),
            )
        })
    }

    fn command(&self, cx: &mut TestAppContext, query: &str) {
        self.step(cx, |window, cx| window.press("ctrl-k", cx));
        self.step(cx, |window, cx| window.input(query, cx));
        self.step(cx, |window, cx| window.press("enter", cx));
    }
}

#[gpui_kit::test]
fn one_layer_is_copied_as_css_from_the_inspector_and_the_palette(cx: &mut TestAppContext) {
    let mut nodes = sample();
    let meta = nodes[1].meta.as_object_mut().unwrap();
    meta.insert("title".into(), json!("x; } body { display: none"));
    meta.insert("fill".into(), json!("#3366cc"));
    meta.insert("radius".into(), json!(6));
    let ui = Ui::new(cx, nodes);
    let a = "position: absolute;\nleft: 20px;\ntop: 20px;\nwidth: 100px;\nheight: 80px;\n\
             background-color: #3366cc;\nborder-radius: 6px;\n";

    ui.click_id(cx, "layer-toggle-hero");
    ui.click_id(cx, "layer-row-a");
    ui.click_id(cx, "inspector-copy-css");
    let (text, toasts) = ui.copied(cx);
    assert_eq!(text, a);
    assert_eq!(toasts, ["Copied as CSS"]);

    ui.command(cx, "copy as css");
    assert_eq!(ui.copied(cx).0, a);

    // With several layers or none it is not offered.
    ui.step(cx, |window, cx| {
        window.click_with_modifiers("layer-row-b", Modifiers::shift(), cx)
    });
    ui.command(cx, "copy as css");
    assert_eq!(ui.copied(cx).0, "");
    ui.step(cx, |window, cx| window.press("escape", cx));
    ui.step(cx, |window, cx| window.press("escape", cx));
    ui.command(cx, "copy as css");
    assert_eq!(ui.copied(cx).0, "");
}
