//! UI tests for shared colour and text styles on the canvas (#410).

use cboard_core::style::{StyleSlot, Styles};
use cboard_desktop_gpui::{
    model::ProjectEntry,
    scene::{DesignPage, PaintColor, SceneNode, SceneResponse},
    shell_view::{register_keybindings, CboardApp, LaunchConfig},
};
use gpui_kit::{
    base::Root, px, size, test::TestWindowExt, AppContext as _, Entity, TestAppContext,
    WindowHandle,
};
use serde_json::{json, Value};

const PROJECT: &str = "019a4000-0000-7000-8000-000000000410";

fn node(id: &str, kind: &str, position: i64, meta: Value) -> SceneNode {
    SceneNode {
        id: id.into(),
        kind: kind.into(),
        parent: Some("page-1".into()),
        position,
        title: String::new(),
        text: if kind == "TextNode" {
            "Hi".into()
        } else {
            String::new()
        },
        meta,
    }
}

/// Rectangles `a` (red) and `b` (no fill), and texts `t` (24) and `u`.
fn sample() -> Vec<SceneNode> {
    let at = |x: f64, more: Value| {
        let mut meta = json!({"x": x, "y": 40.0, "w": 100.0, "h": 80.0});
        meta.as_object_mut()
            .unwrap()
            .extend(more.as_object().unwrap().clone());
        meta
    };
    vec![
        node(
            "a",
            "VectorPath",
            0,
            at(40.0, json!({"shape": "rect", "fill": "#ff0000"})),
        ),
        node("b", "VectorPath", 1, at(180.0, json!({"shape": "rect"}))),
        node("t", "TextNode", 2, at(320.0, json!({"font_size": 24}))),
        node("u", "TextNode", 3, at(460.0, json!({}))),
    ]
}

struct Ui {
    window: WindowHandle<Root>,
    app: Entity<CboardApp>,
}

impl Ui {
    fn new(cx: &mut TestAppContext) -> Self {
        cx.update(|cx| {
            gpui_kit::init(cx);
            register_keybindings(cx);
        });
        let mut app_entity = None;
        // Tall, so the whole inspector is on screen.
        let window = cx.open_window(size(px(1280.0), px(2000.0)), |window, cx| {
            let view = cx.new(|cx| CboardApp::new(LaunchConfig::default(), false, window, cx));
            app_entity = Some(view.clone());
            Root::new(view, window, cx)
        });
        let ui = Ui {
            window,
            app: app_entity.expect("app view built"),
        };
        ui.load(cx, sample(), Styles::new());
        ui
    }

    fn load(&self, cx: &mut TestAppContext, nodes: Vec<SceneNode>, styles: Styles) {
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
            styles,
            revision: None,
        };
        cx.update_window(self.window.into(), |_, _, cx| {
            self.app.update(cx, |app, cx| {
                app.seed_for_test(projects, Some(PROJECT.to_owned()), Some(scene), cx);
            });
        })
        .unwrap();
    }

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

    fn click(&self, cx: &mut TestAppContext, id: &'static str) {
        self.step(cx, |window, cx| window.click(id, cx));
    }

    fn type_in(&self, cx: &mut TestAppContext, id: &'static str, text: &str) {
        self.click(cx, id);
        self.step(cx, |window, cx| {
            window.press("ctrl-a", cx);
            window.input(text, cx);
        });
    }

    fn select(&self, cx: &mut TestAppContext, row: &'static str) {
        self.click(cx, row);
    }

    fn undo(&self, cx: &mut TestAppContext) {
        self.step(cx, |_, cx| self.app.update(cx, |a, cx| a.trigger_undo(cx)));
    }

    fn redo(&self, cx: &mut TestAppContext) {
        self.step(cx, |_, cx| self.app.update(cx, |a, cx| a.trigger_redo(cx)));
    }

    fn meta(&self, cx: &mut TestAppContext, id: &str, key: &str) -> Option<Value> {
        self.step(cx, |_, cx| {
            let scene = self.app.read(cx).scene().unwrap().clone();
            scene.get(id).unwrap().node.meta.get(key).cloned()
        })
    }

    fn linked(&self, cx: &mut TestAppContext, id: &str, slot: StyleSlot) -> Option<String> {
        self.step(cx, |_, cx| {
            let scene = self.app.read(cx).scene().unwrap().clone();
            scene.linked_style(id, slot).map(str::to_owned)
        })
    }

    fn styles(&self, cx: &mut TestAppContext) -> Styles {
        self.step(cx, |_, cx| {
            self.app.read(cx).scene().unwrap().styles().clone()
        })
    }

    /// Makes `Brand` from the fill of `a` and applies it to `b`.
    fn two_linked(&self, cx: &mut TestAppContext) {
        self.select(cx, "layer-row-a");
        self.click(cx, "inspector-style-fill");
        self.type_in(cx, "inspector-style-name", "Brand");
        self.click(cx, "inspector-style-new");
        self.select(cx, "layer-row-b");
        self.click(cx, "inspector-style-fill");
        self.click(cx, "inspector-style-pick-0");
    }
}

#[gpui_kit::test]
fn a_style_made_from_a_layer_is_applied_to_another_and_edits_change_both(cx: &mut TestAppContext) {
    let ui = Ui::new(cx);
    ui.two_linked(cx);
    assert_eq!(ui.styles(cx)["Brand"], "#ff0000");
    for id in ["a", "b"] {
        assert_eq!(ui.linked(cx, id, StyleSlot::Fill).as_deref(), Some("Brand"));
        assert_eq!(ui.meta(cx, id, "fill"), Some(json!("#ff0000")));
    }

    ui.type_in(cx, "inspector-style-value", "#00ff00");
    ui.click(cx, "inspector-style-save");
    for id in ["a", "b"] {
        assert_eq!(ui.meta(cx, id, "fill"), Some(json!("#00ff00")));
        let painted = ui.step(cx, |_, cx| {
            ui.app.read(cx).scene().unwrap().get(id).unwrap().style.fill
        });
        assert!(matches!(painted, PaintColor::Fixed(c) if c.g == 1.0 && c.r == 0.0));
    }

    ui.undo(cx);
    assert_eq!(ui.styles(cx)["Brand"], "#ff0000");
    assert_eq!(ui.meta(cx, "a", "fill"), Some(json!("#ff0000")));
    ui.redo(cx);
    assert_eq!(ui.meta(cx, "b", "fill"), Some(json!("#00ff00")));

    // Back through the edit, the apply and the new style.
    ui.undo(cx);
    ui.undo(cx);
    assert_eq!(ui.meta(cx, "b", "fill"), None);
    ui.undo(cx);
    assert!(ui.styles(cx).is_empty());
    assert_eq!(ui.meta(cx, "a", "fill_style"), None);
}

#[gpui_kit::test]
fn a_style_is_renamed_detached_and_deleted_from_the_inspector(cx: &mut TestAppContext) {
    let ui = Ui::new(cx);
    ui.two_linked(cx);
    ui.type_in(cx, "inspector-style-name", "Accent");
    ui.click(cx, "inspector-style-rename");
    assert_eq!(
        ui.linked(cx, "a", StyleSlot::Fill).as_deref(),
        Some("Accent")
    );
    ui.click(cx, "inspector-style-detach");
    assert_eq!(ui.linked(cx, "b", StyleSlot::Fill), None);
    assert_eq!(ui.meta(cx, "b", "fill"), Some(json!("#ff0000")));
    ui.select(cx, "layer-row-a");
    ui.click(cx, "inspector-style-fill");
    ui.click(cx, "inspector-style-delete");
    assert!(ui.styles(cx).is_empty());
    assert_eq!(ui.linked(cx, "a", StyleSlot::Fill), None);
    assert_eq!(ui.meta(cx, "a", "fill"), Some(json!("#ff0000")));
    ui.undo(cx);
    assert_eq!(
        ui.linked(cx, "a", StyleSlot::Fill).as_deref(),
        Some("Accent")
    );
}

#[gpui_kit::test]
fn a_text_style_sets_the_size_of_other_text(cx: &mut TestAppContext) {
    let ui = Ui::new(cx);
    ui.select(cx, "layer-row-t");
    ui.click(cx, "inspector-style-text");
    ui.type_in(cx, "inspector-style-name", "Title");
    ui.click(cx, "inspector-style-new");
    ui.select(cx, "layer-row-u");
    ui.click(cx, "inspector-style-text");
    ui.click(cx, "inspector-style-pick-0");
    assert_eq!(ui.meta(cx, "u", "font_size"), Some(json!(24.0)));
    ui.type_in(cx, "inspector-style-value", "40");
    ui.click(cx, "inspector-style-save");
    for id in ["t", "u"] {
        assert_eq!(ui.meta(cx, id, "font_size"), Some(json!(40.0)));
    }
}

#[gpui_kit::test]
fn copies_stay_linked_and_a_fetched_page_shows_the_current_style(cx: &mut TestAppContext) {
    let ui = Ui::new(cx);
    // Linked on another computer while the style changed here.
    let mut nodes = sample();
    nodes[0].meta["fill_style"] = json!({"name": "Brand", "value": "#ff0000"});
    ui.load(
        cx,
        nodes,
        Styles::from([("Brand".into(), json!("#0000ff"))]),
    );
    assert_eq!(ui.meta(cx, "a", "fill"), Some(json!("#0000ff")));
    ui.select(cx, "layer-row-a");
    ui.step(cx, |window, cx| window.press("ctrl-d", cx));
    let copy = ui.step(cx, |_, cx| {
        ui.app.read(cx).selected_layer_id().unwrap().to_owned()
    });
    assert_ne!(copy, "a");
    assert_eq!(
        ui.linked(cx, &copy, StyleSlot::Fill).as_deref(),
        Some("Brand")
    );
}
