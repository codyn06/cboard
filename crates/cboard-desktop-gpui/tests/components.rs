//! UI tests for components and the UI kit (#411).

use cboard_canvas::{Aabb, Point};
use cboard_core::scene::SceneNodeKind;
use cboard_desktop_gpui::{
    model::ProjectEntry,
    scene::{DesignPage, SceneNode, SceneResponse},
    shell_view::{register_keybindings, CboardApp, LaunchConfig},
};
use gpui_kit::{
    base::Root, point, px, size, test::TestWindowExt, AppContext as _, Entity, Modifiers,
    MouseButton, TestAppContext, WindowHandle,
};
use serde_json::{json, Value};

const PROJECT: &str = "019a4000-0000-7000-8000-000000000411";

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

    fn double_click_world(&self, cx: &mut TestAppContext, x: f64, y: f64) {
        self.click_world(cx, x, y);
        self.step(cx, |window, cx| {
            let at = self.at(window, cx, x, y);
            let viewport = self.app.read(cx).viewport().clone();
            viewport.update(cx, |vp, cx| {
                vp.on_mouse_down(MouseButton::Left, at, Modifiers::default(), 2, window, cx);
                vp.handle_mouse_up(MouseButton::Left, at, Modifiers::default(), cx);
            });
        });
    }

    fn key(&self, cx: &mut TestAppContext, key: &str) {
        self.step(cx, |window, cx| window.press(key, cx));
    }

    fn click_id(&self, cx: &mut TestAppContext, id: &str) {
        let id = gpui_kit::SharedString::from(id.to_owned());
        self.step(cx, |window, cx| window.click(id, cx));
    }

    /// Replaces what is typed in the Components search box.
    fn search(&self, cx: &mut TestAppContext, text: &str) {
        self.click_id(cx, "components-search");
        self.step(cx, |window, cx| {
            window.press("ctrl-a", cx);
            window.input(text, cx);
        });
    }

    fn picked(&self, cx: &mut TestAppContext) -> Vec<String> {
        self.step(cx, |_, cx| self.app.read(cx).selected_layer_ids().to_vec())
    }

    fn layer(&self, cx: &mut TestAppContext, id: &str) -> cboard_desktop_gpui::scene::Layer {
        self.step(cx, |_, cx| {
            let scene = self.app.read(cx).scene().unwrap();
            scene
                .get(id)
                .unwrap_or_else(|| panic!("no layer {id}"))
                .clone()
        })
    }

    fn has(&self, cx: &mut TestAppContext, id: &str) -> bool {
        self.step(cx, |_, cx| {
            self.app.read(cx).scene().unwrap().get(id).is_some()
        })
    }

    fn shows(&self, cx: &mut TestAppContext, id: &str) -> bool {
        let id = gpui_kit::SharedString::from(id.to_owned());
        self.step(cx, |window, _| window.try_find(id).is_some())
    }
}

/// Rectangle `a` at world (60, 60).
fn one_rect() -> Vec<SceneNode> {
    vec![rect("a", "page-1", 0, 60.0, 60.0, 100.0, 80.0)]
}

/// Main `1@1` "Chip" at (40, 40), holding a rectangle and a text, and its copy `5@1` at
/// (300, 200).
fn chip() -> Vec<SceneNode> {
    let mut label = node(
        "3@1",
        "TextNode",
        "1@1",
        1,
        json!({"x": 10, "y": 10, "w": 80, "h": 20}),
    );
    label.text = "Hi".into();
    vec![
        node(
            "1@1",
            "ComponentMaster",
            "page-1",
            0,
            json!({"title": "Chip", "x": 40, "y": 40, "w": 100, "h": 40}),
        ),
        rect("2@1", "1@1", 0, 0.0, 0.0, 100.0, 40.0),
        label,
        node(
            "5@1",
            "ComponentInstance",
            "page-1",
            1,
            json!({"component": "1@1", "x": 300, "y": 200}),
        ),
    ]
}

#[gpui_kit::test]
fn the_shortcut_makes_the_selection_a_component_and_undo_takes_it_back(cx: &mut TestAppContext) {
    let ui = Ui::new(cx, one_rect());
    ui.click_id(cx, "layer-row-a");
    ui.key(cx, "ctrl-alt-k");
    let main = ui.picked(cx).remove(0);
    assert_eq!(
        ui.layer(cx, &main).kind,
        Some(SceneNodeKind::ComponentMaster)
    );
    assert_eq!(ui.layer(cx, "a").parent(), main);
    assert_eq!(
        ui.layer(cx, "a").world,
        Some(Aabb::from_xywh(60.0, 60.0, 100.0, 80.0))
    );
    ui.key(cx, "ctrl-z");
    assert_eq!(ui.layer(cx, "a").parent(), "page-1");
    assert!(!ui.has(cx, &main));
}

#[gpui_kit::test]
fn the_components_list_searches_and_places_by_click_and_drag(cx: &mut TestAppContext) {
    let ui = Ui::new(cx, chip());
    assert!(!ui.shows(cx, "components-list"));
    ui.click_id(cx, "components-toggle");
    assert!(ui.shows(cx, "component-1@1"));
    ui.search(cx, "badge");
    assert!(!ui.shows(cx, "component-1@1"));
    ui.click_id(cx, "component-kit-badge");
    let placed = ui.picked(cx).remove(0);
    let badge = ui.layer(cx, &placed);
    assert_eq!(badge.name(), "Badge");
    let world = badge.world.unwrap();
    let center = ui.step(cx, |_, cx| ui.app.read(cx).viewport().read(cx).center());
    assert!(
        (world.min.x + 32.0 - center.x).abs() <= 1.0,
        "{world:?} {center:?}"
    );
    assert!(ui.has(cx, &format!("{placed}/kit-badge-1@0")));

    ui.search(cx, "chip");
    assert!(!ui.shows(cx, "component-kit-badge"));
    ui.step(cx, |window, cx| {
        let from = window.find("component-1@1").bounds().center();
        let to = ui.at(window, cx, 500.0, 120.0);
        window.drag(from, to, cx);
    });
    let dropped = ui.picked(cx).remove(0);
    assert_eq!(
        ui.layer(cx, &dropped).world,
        Some(Aabb::from_xywh(450.0, 100.0, 100.0, 40.0))
    );

    ui.click_id(cx, "components-search");
    // Typing here is not a canvas shortcut.
    ui.key(cx, "backspace");
    assert!(ui.has(cx, &dropped));
}

#[gpui_kit::test]
fn a_layer_inside_a_copy_is_overridden_and_reset_in_the_inspector(cx: &mut TestAppContext) {
    let ui = Ui::new(cx, chip());
    ui.click_world(cx, 330.0, 215.0);
    assert_eq!(ui.picked(cx), ["5@1"]);
    ui.double_click_world(cx, 330.0, 215.0);
    assert_eq!(ui.picked(cx), ["5@1/3@1"]);
    assert!(ui.shows(cx, "inspector-inner-layer"));
    assert!(!ui.shows(cx, "inspector-x"));

    ui.click_id(cx, "inspector-text-content");
    ui.step(cx, |window, cx| {
        window.press("ctrl-a", cx);
        window.input("Save", cx);
        window.press("enter", cx);
    });
    assert_eq!(ui.layer(cx, "5@1/3@1").node.text, "Save");
    assert_eq!(ui.layer(cx, "3@1").node.text, "Hi");
    assert_eq!(ui.layer(cx, "5@1").node.meta["override:3@1:text"], "Save");
    ui.click_id(cx, "inspector-inner-hide");
    assert!(ui.layer(cx, "5@1/3@1").hidden);
    assert!(!ui.layer(cx, "3@1").hidden);
    // Delete does nothing to it.
    ui.click_id(cx, "zoom-reset");
    ui.key(cx, "delete");
    assert!(ui.has(cx, "5@1/3@1"));
    ui.click_id(cx, "inspector-reset-overrides");
    let inner = ui.layer(cx, "5@1/3@1");
    assert_eq!((inner.node.text.as_str(), inner.hidden), ("Hi", false));
}

#[gpui_kit::test]
fn a_deleted_main_leaves_its_copy_and_undo_brings_it_back(cx: &mut TestAppContext) {
    let ui = Ui::new(cx, chip());
    ui.click_id(cx, "layer-row-1@1");
    ui.key(cx, "delete");
    assert!(!ui.has(cx, "1@1"));
    assert!(ui.has(cx, "5@1/2@1"));
    ui.click_world(cx, 330.0, 215.0);
    assert!(ui.shows(cx, "inspector-go-to-main"));
    ui.key(cx, "ctrl-z");
    assert!(ui.has(cx, "1@1"));
}

#[gpui_kit::test]
fn detaching_leaves_ordinary_layers_in_one_undo_step(cx: &mut TestAppContext) {
    let ui = Ui::new(cx, chip());
    ui.click_id(cx, "layer-row-5@1");
    ui.click_id(cx, "inspector-detach");
    let group = ui.picked(cx).remove(0);
    assert_eq!(ui.layer(cx, &group).kind, Some(SceneNodeKind::Group));
    assert!(!ui.has(cx, "5@1"));
    ui.key(cx, "ctrl-z");
    assert!(!ui.has(cx, &group));
    ui.step(cx, |_, cx| {
        let scene = ui.app.read(cx).scene().unwrap();
        assert_eq!(
            scene.layers().iter().filter(|l| l.copy.is_some()).count(),
            1
        );
    });
}

#[gpui_kit::test]
fn go_to_main_brings_a_kit_main_onto_the_page(cx: &mut TestAppContext) {
    let ui = Ui::new(cx, one_rect());
    ui.click_id(cx, "components-toggle");
    ui.search(cx, "badge");
    ui.click_id(cx, "component-kit-badge");
    ui.click_id(cx, "inspector-go-to-main");
    let main = ui.picked(cx).remove(0);
    let layer = ui.layer(cx, &main);
    assert_eq!(layer.kind, Some(SceneNodeKind::ComponentMaster));
    assert_eq!(layer.parent(), "page-1");
}

#[gpui_kit::test]
fn the_layer_menu_offers_create_component_and_a_mains_copy_the_rest(cx: &mut TestAppContext) {
    let ui = Ui::new(cx, chip());
    ui.step(cx, |window, cx| window.right_click("layer-row-5@1", cx));
    assert!(ui.shows(cx, "rail-ctx-go-to-main"));
    assert!(ui.shows(cx, "rail-ctx-detach"));
    assert!(!ui.shows(cx, "rail-ctx-component"));
}

#[gpui_kit::test]
fn a_copy_is_duplicated_pasted_and_hidden_as_one_layer(cx: &mut TestAppContext) {
    let ui = Ui::new(cx, chip());
    ui.click_id(cx, "layer-row-5@1");
    ui.key(cx, "ctrl-d");
    let second = ui.picked(cx).remove(0);
    assert_ne!(second, "5@1");
    assert!(ui.has(cx, &format!("{second}/3@1")));
    ui.key(cx, "ctrl-c");
    ui.key(cx, "ctrl-v");
    let third = ui.picked(cx).remove(0);
    assert_ne!(third, second);
    assert!(ui.has(cx, &format!("{third}/3@1")));
    ui.key(cx, "ctrl-shift-h");
    assert!(ui.layer(cx, &format!("{third}/3@1")).hidden);
    assert!(!ui.layer(cx, "5@1/3@1").hidden);
}
