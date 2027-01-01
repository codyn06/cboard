//! UI tests for icons on the canvas (#420).

use cboard_desktop_gpui::{
    model::ProjectEntry,
    scene::{DesignPage, SceneNode, SceneResponse, Shape},
    shell_view::{register_keybindings, CboardApp, LaunchConfig},
};
use gpui_kit::{
    base::Root, px, size, test::TestWindowExt, AppContext as _, Entity, TestAppContext,
    WindowHandle,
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

    fn click_id(&self, cx: &mut TestAppContext, id: &str) {
        let id = gpui_kit::SharedString::from(id.to_owned());
        self.step(cx, |window, cx| window.click(id, cx));
    }

    fn picked(&self, cx: &mut TestAppContext) -> Vec<String> {
        self.step(cx, |_, cx| self.app.read(cx).selected_layer_ids().to_vec())
    }

    /// Replaces what is typed in the box `id`.
    fn type_in(&self, cx: &mut TestAppContext, id: &str, text: &str) {
        self.click_id(cx, id);
        self.step(cx, |window, cx| {
            window.press("ctrl-a", cx);
            window.input(text, cx);
        });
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

    fn shows(&self, cx: &mut TestAppContext, id: &str) -> bool {
        let id = gpui_kit::SharedString::from(id.to_owned());
        self.step(cx, |window, _| window.try_find(id).is_some())
    }
}

/// A search icon at world (60, 60), twice as wide as it is high.
fn one_icon() -> Vec<SceneNode> {
    vec![node(
        "i",
        "VectorPath",
        "page-1",
        0,
        json!({"shape": "icon", "icon": "search", "x": 60, "y": 60, "w": 96, "h": 48,
               "fill": "none", "stroke": "#112233", "stroke_width": 2}),
    )]
}

#[gpui_kit::test]
fn an_icon_is_found_in_the_ui_kit_panel_and_inserted(cx: &mut TestAppContext) {
    let ui = Ui::new(cx, Vec::new());
    ui.click_id(cx, "components-toggle");
    ui.type_in(cx, "components-search", "lens");
    assert!(ui.shows(cx, "component-icon-search"));
    assert!(!ui.shows(cx, "component-icon-house"));
    ui.click_id(cx, "component-icon-search");
    let placed = ui.picked(cx).remove(0);
    let icon = ui.layer(cx, &placed);
    assert_eq!((icon.shape, icon.name().as_str()), (Shape::Icon, "search"));
    let world = icon.world.unwrap();
    assert_eq!((world.width(), world.height()), (24.0, 24.0));
    let meta = &icon.node.meta;
    // On the page itself it takes the colour of the theme, as text does.
    assert!(meta.get("fill").is_none() && meta.get("stroke").is_none());
    assert_eq!(meta["stroke_width"], 2.0);

    assert!(!ui.shows(cx, "icons-licence-text"));
    ui.click_id(cx, "icons-licence");
    assert!(ui.shows(cx, "icons-licence-text"));
}

#[gpui_kit::test]
fn the_inspector_changes_the_icon_its_colour_and_its_line_width(cx: &mut TestAppContext) {
    let ui = Ui::new(cx, one_icon());
    ui.click_id(cx, "layer-row-i");
    assert!(ui.shows(cx, "inspector-icon-name"));
    assert!(ui.shows(cx, "inspector-stroke-trigger"));
    assert!(!ui.shows(cx, "inspector-fill-trigger"));

    ui.click_id(cx, "inspector-icon-change");
    ui.type_in(cx, "inspector-icon-search", "house");
    // Typing here is not a canvas shortcut.
    ui.step(cx, |window, cx| window.press("backspace", cx));
    ui.step(cx, |window, cx| window.input("e", cx));
    ui.click_id(cx, "inspector-pick-house");
    assert_eq!(ui.layer(cx, "i").node.meta["icon"], "house");
    assert!(!ui.shows(cx, "inspector-icon-grid"));

    ui.type_in(cx, "inspector-stroke-width", "1.5");
    ui.step(cx, |window, cx| window.press("enter", cx));
    assert_eq!(ui.layer(cx, "i").node.meta["stroke_width"], 1.5);
}

#[gpui_kit::test]
fn copy_as_css_says_what_it_can_of_an_icon(cx: &mut TestAppContext) {
    let ui = Ui::new(cx, one_icon());
    ui.click_id(cx, "layer-row-i");
    ui.click_id(cx, "inspector-copy-css");
    let css = cx.read_from_clipboard().and_then(|c| c.text()).unwrap();
    assert_eq!(
        css,
        "/* Lucide icon: search */\nposition: absolute;\nleft: 60px;\ntop: 60px;\n\
         width: 96px;\nheight: 48px;\ncolor: #112233;\nstroke-width: 2;\n"
    );
}

#[gpui_kit::test]
fn the_kits_search_field_has_a_real_lens(cx: &mut TestAppContext) {
    let ui = Ui::new(cx, Vec::new());
    ui.click_id(cx, "components-toggle");
    ui.click_id(cx, "component-kit-search-field");
    let placed = ui.picked(cx).remove(0);
    let lens = ui.layer(cx, &format!("{placed}/kit-search-field-2@0"));
    assert_eq!((lens.shape, lens.name().as_str()), (Shape::Icon, "Lens"));
}

/// What an older cboard draws of it: an outlined box.
#[gpui_kit::test]
fn an_icon_in_a_frame_is_dark_as_frames_are_light(cx: &mut TestAppContext) {
    let frame = node(
        "f",
        "Frame",
        "page-1",
        0,
        json!({"x": -4000, "y": -4000, "w": 8000, "h": 8000}),
    );
    let ui = Ui::new(cx, vec![frame]);
    ui.click_id(cx, "components-toggle");
    ui.type_in(cx, "components-search", "lens");
    ui.click_id(cx, "component-icon-search");
    let placed = ui.picked(cx).remove(0);
    let icon = ui.layer(cx, &placed);
    assert_eq!(icon.node.parent.as_deref(), Some("f"));
    assert_eq!(icon.node.meta["fill"], "none");
    assert_eq!(icon.node.meta["stroke"], "#111827");
}
