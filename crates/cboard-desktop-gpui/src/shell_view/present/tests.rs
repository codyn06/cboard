use crate::{
    api::WsEvent,
    model::{CommandKind, ConnState, ProjectEntry, Surface},
    scene::{screen_camera, CanvasTool, DesignPage, Link, SceneNode, SceneResponse},
    shell_view::{register_keybindings, AppEvent, CboardApp, LaunchConfig},
};
use cboard_canvas::Point;
use gpui_kit::{
    base::Root, point, px, size, test::TestWindowExt, AppContext as _, Entity, Modifiers,
    MouseMoveEvent, PlatformInput, TestAppContext, WindowHandle,
};
use serde_json::{json, Value};

const PROJECT: &str = "019a4000-0000-7000-8000-000000000413";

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

fn frame(id: &str, position: i64, x: f64) -> SceneNode {
    node(
        id,
        "Frame",
        "page-1",
        position,
        json!({"title": id, "x": x, "y": 40.0, "w": 200.0, "h": 200.0}),
    )
}

/// A 50 by 50 rectangle at (20, 20) of `parent`.
fn button(id: &str, parent: &str, target: &str) -> SceneNode {
    node(
        id,
        "VectorPath",
        parent,
        0,
        json!({"shape": "rect", "x": 20.0, "y": 20.0, "w": 50.0, "h": 50.0, "link_to": target}),
    )
}

/// Frames `home`, `menu` and `end`, each but the last linking to the next.
fn sample() -> Vec<SceneNode> {
    vec![
        frame("home", 0, 40.0),
        button("go", "home", "menu"),
        frame("menu", 1, 300.0),
        button("on", "menu", "end"),
        frame("end", 2, 560.0),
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
        ui.click(cx, "zoom-reset");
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

    fn key(&self, cx: &mut TestAppContext, key: &str) {
        self.step(cx, |window, cx| window.press(key, cx));
    }

    fn shows(&self, cx: &mut TestAppContext, id: &'static str) -> bool {
        self.step(cx, |window, _| window.try_find(id).is_some())
    }

    /// The frame being presented and its place in the history.
    fn shown(&self, cx: &mut TestAppContext) -> Option<(String, (usize, usize))> {
        self.step(cx, |_, cx| {
            self.app.read(cx).presented().map(|p| (p.frame, p.position))
        })
    }

    fn assert_shown(&self, cx: &mut TestAppContext, frame: &str, at: usize, of: usize) {
        assert_eq!(self.shown(cx), Some((frame.to_owned(), (at, of))));
    }

    fn select(&self, cx: &mut TestAppContext, ids: &[&str]) {
        let ids = ids.iter().map(|i| (*i).to_owned()).collect();
        self.step(cx, |_, cx| {
            self.app
                .update(cx, |app, cx| app.select_layers(ids, false, cx));
        });
    }

    /// Where world (x, y) of the shown frame is in the window.
    fn on_stage(
        &self,
        window: &gpui_kit::Window,
        cx: &gpui_kit::App,
        x: f64,
        y: f64,
    ) -> gpui_kit::Point<gpui_kit::Pixels> {
        let area = window.find("present-stage").bounds();
        let app = self.app.read(cx);
        let frame = app.presented().unwrap().frame;
        let world = app.scene().unwrap().get(&frame).unwrap().world.unwrap();
        let camera = screen_camera(
            world,
            f64::from(f32::from(area.size.width)),
            f64::from(f32::from(area.size.height)),
        );
        let at = camera.world_to_screen(Point::new(x, y));
        point(
            area.origin.x + px(at.x as f32),
            area.origin.y + px(at.y as f32),
        )
    }

    fn click_stage(&self, cx: &mut TestAppContext, x: f64, y: f64) {
        self.step(cx, |window, cx| {
            let at = self.on_stage(window, cx, x, y);
            window.drag(at, at, cx);
        });
    }

    fn hover_stage(&self, cx: &mut TestAppContext, x: f64, y: f64) -> bool {
        self.step(cx, |window, cx| {
            let at = self.on_stage(window, cx, x, y);
            window.dispatch_event(
                PlatformInput::MouseMove(MouseMoveEvent {
                    position: at,
                    pressed_button: None,
                    modifiers: Modifiers::default(),
                }),
                cx,
            );
        });
        self.step(cx, |_, cx| self.app.read(cx).presented().unwrap().hand)
    }

    fn link(&self, cx: &mut TestAppContext, id: &str) -> Option<Link> {
        self.step(cx, |_, cx| {
            let scene = self.app.read(cx).scene().unwrap();
            scene.link_of(scene.get(id).unwrap())
        })
    }

    fn toasts(&self, cx: &mut TestAppContext) -> Vec<String> {
        self.step(cx, |_, cx| {
            self.app
                .read(cx)
                .toasts()
                .iter()
                .map(|t| t.message.clone())
                .collect()
        })
    }

    fn command(&self, cx: &mut TestAppContext, kind: CommandKind) {
        self.step(cx, |window, cx| {
            self.app.update(cx, |app, cx| {
                app.execute_command_with_window(kind, Some(window), cx)
            });
        });
    }
}

#[gpui_kit::test]
fn the_shortcut_presents_the_frame_around_the_selection_and_escape_leaves(cx: &mut TestAppContext) {
    let ui = Ui::new(cx, sample());
    ui.key(cx, "ctrl-alt-enter");
    ui.assert_shown(cx, "home", 1, 1);
    assert!(ui.shows(cx, "present-bar"));
    assert!(!ui.shows(cx, "canvas-viewport"));
    ui.key(cx, "escape");
    assert_eq!(ui.shown(cx), None);
    assert!(ui.shows(cx, "canvas-viewport"));

    ui.select(cx, &["on"]);
    ui.key(cx, "ctrl-alt-enter");
    ui.assert_shown(cx, "menu", 1, 1);
    ui.click(cx, "present-exit");
    assert_eq!(ui.shown(cx), None);
}

#[gpui_kit::test]
fn the_toolbar_and_the_palette_present_too(cx: &mut TestAppContext) {
    let ui = Ui::new(cx, sample());
    ui.click(cx, "toolbar-present");
    ui.assert_shown(cx, "home", 1, 1);
    ui.key(cx, "escape");
    ui.command(cx, CommandKind::Present);
    ui.assert_shown(cx, "home", 1, 1);
}

#[gpui_kit::test]
fn a_page_without_a_frame_says_so(cx: &mut TestAppContext) {
    let ui = Ui::new(cx, vec![button("go", "page-1", "menu")]);
    ui.key(cx, "ctrl-alt-enter");
    assert_eq!(ui.shown(cx), None);
    assert_eq!(ui.toasts(cx), ["Add a frame first, then present it"]);
}

#[gpui_kit::test]
fn linked_layers_keys_and_buttons_move_through_the_frames(cx: &mut TestAppContext) {
    let ui = Ui::new(cx, sample());
    ui.key(cx, "ctrl-alt-enter");
    ui.click_stage(cx, 70.0, 70.0);
    ui.assert_shown(cx, "menu", 2, 2);
    ui.click_stage(cx, 330.0, 70.0);
    ui.assert_shown(cx, "end", 3, 3);
    ui.key(cx, "left");
    ui.assert_shown(cx, "menu", 2, 3);
    ui.key(cx, "right");
    ui.assert_shown(cx, "end", 3, 3);
    ui.key(cx, "backspace");
    ui.assert_shown(cx, "menu", 2, 3);
    ui.key(cx, "home");
    ui.assert_shown(cx, "home", 1, 3);
    ui.click(cx, "present-forward");
    ui.assert_shown(cx, "menu", 2, 3);
    ui.click(cx, "present-back");
    ui.assert_shown(cx, "home", 1, 3);
    // Keys still arrive after a button.
    ui.key(cx, "right");
    ui.assert_shown(cx, "menu", 2, 3);
}

#[gpui_kit::test]
fn a_linked_layer_shows_a_hand_and_a_click_elsewhere_outlines_the_links(cx: &mut TestAppContext) {
    let ui = Ui::new(cx, sample());
    ui.key(cx, "ctrl-alt-enter");
    assert!(ui.hover_stage(cx, 70.0, 70.0));
    assert!(!ui.hover_stage(cx, 200.0, 200.0));
    let outlined = |ui: &Ui, cx: &mut TestAppContext| {
        ui.step(cx, |_, cx| ui.app.read(cx).presented().unwrap().outlined)
    };
    assert!(!outlined(&ui, cx));
    ui.click_stage(cx, 200.0, 200.0);
    ui.assert_shown(cx, "home", 1, 1);
    assert!(outlined(&ui, cx));
    cx.executor()
        .advance_clock(std::time::Duration::from_secs(2));
    cx.run_until_parked();
    assert!(!outlined(&ui, cx));
}

#[gpui_kit::test]
fn a_link_to_a_deleted_frame_does_nothing(cx: &mut TestAppContext) {
    let ui = Ui::new(
        cx,
        vec![frame("home", 0, 40.0), button("go", "home", "gone")],
    );
    assert_eq!(ui.link(cx, "go"), Some(Link::Broken));
    ui.key(cx, "ctrl-alt-enter");
    assert!(!ui.hover_stage(cx, 70.0, 70.0));
    ui.click_stage(cx, 70.0, 70.0);
    ui.assert_shown(cx, "home", 1, 1);
}

#[gpui_kit::test]
fn nothing_else_reacts_while_presenting_and_the_canvas_has_the_keys_after(cx: &mut TestAppContext) {
    let ui = Ui::new(cx, sample());
    ui.select(cx, &["go"]);
    let before = ui.step(cx, |_, cx| {
        ui.app.read(cx).scene().unwrap().get("go").unwrap().world
    });
    ui.key(cx, "ctrl-alt-enter");
    for key in [
        "delete",
        "backspace",
        "down",
        "shift-left",
        "r",
        "v",
        "i",
        "ctrl-a",
        "ctrl-d",
        "ctrl-c",
        "ctrl-v",
        "ctrl-g",
        "ctrl-z",
        "ctrl-k",
        "ctrl-\\",
        "ctrl-shift-h",
        "shift-1",
        "ctrl-2",
    ] {
        ui.key(cx, key);
    }
    ui.assert_shown(cx, "home", 1, 1);
    ui.step(cx, |_, cx| {
        let app = ui.app.read(cx);
        assert_eq!(app.selected_layer_ids(), ["go"]);
        assert_eq!(app.scene().unwrap().layers().len(), 5);
        assert_eq!(app.scene().unwrap().get("go").unwrap().world, before);
        assert!(!app.can_undo());
        assert!(!app.is_palette_open());
        assert_eq!(app.current_surface(), Surface::Canvas);
        assert_eq!(app.viewport().read(cx).tool(), CanvasTool::Select);
    });
    ui.key(cx, "escape");
    ui.key(cx, "r");
    ui.step(cx, |_, cx| {
        let app = ui.app.read(cx);
        assert_eq!(app.viewport().read(cx).tool(), CanvasTool::Rect);
        assert_eq!(app.selected_layer_ids(), ["go"]);
    });
}

#[gpui_kit::test]
fn a_read_only_project_presents(cx: &mut TestAppContext) {
    let ui = Ui::new(cx, sample());
    ui.step(cx, |_, cx| {
        ui.app.update(cx, |app, cx| {
            app.handle_event(
                AppEvent::Ws(app.ws_generation, WsEvent::Conn(ConnState::ReadOnly)),
                cx,
            );
        });
    });
    ui.click(cx, "toolbar-present");
    ui.click_stage(cx, 70.0, 70.0);
    ui.assert_shown(cx, "menu", 2, 2);
    ui.step(cx, |_, cx| {
        assert!(!ui.app.read(cx).can_undo());
        assert_eq!(ui.app.read(cx).scene().unwrap().layers().len(), 5);
    });
}

#[gpui_kit::test]
fn a_change_from_elsewhere_shows_and_a_deleted_frame_is_left(cx: &mut TestAppContext) {
    let ui = Ui::new(cx, sample());
    ui.key(cx, "ctrl-alt-enter");
    ui.click_stage(cx, 70.0, 70.0);

    let mut nodes = sample();
    nodes[3] = button("on", "menu", "home");
    ui.load(cx, nodes);
    ui.click_stage(cx, 330.0, 70.0);
    ui.assert_shown(cx, "home", 3, 3);
    ui.key(cx, "left");
    ui.assert_shown(cx, "menu", 2, 3);

    let without_menu: Vec<_> = sample()
        .into_iter()
        .filter(|n| n.id != "menu" && n.id != "on")
        .collect();
    ui.load(cx, without_menu);
    ui.assert_shown(cx, "home", 1, 1);

    ui.load(cx, Vec::new());
    assert_eq!(ui.shown(cx), None);
    assert!(ui.shows(cx, "canvas-viewport"));
    assert_eq!(ui.toasts(cx), ["The frame you were presenting is gone"]);
}

#[gpui_kit::test]
fn the_inspector_links_a_layer_and_clears_it_with_undo(cx: &mut TestAppContext) {
    let ui = Ui::new(cx, sample());
    ui.select(cx, &["go"]);
    ui.click(cx, "inspector-link-clear");
    assert_eq!(ui.link(cx, "go"), None);
    assert!(!ui.shows(cx, "inspector-link-clear"));
    ui.key(cx, "ctrl-z");
    assert_eq!(ui.link(cx, "go"), Some(Link::To("menu".into())));

    ui.click(cx, "inspector-link-choose");
    assert!(!ui.shows(cx, "inspector-link-target-home"), "its own frame");
    ui.click(cx, "inspector-link-target-end");
    assert_eq!(ui.link(cx, "go"), Some(Link::To("end".into())));
    ui.key(cx, "ctrl-z");
    assert_eq!(ui.link(cx, "go"), Some(Link::To("menu".into())));

    ui.click(cx, "inspector-link-go");
    ui.step(cx, |_, cx| {
        assert_eq!(ui.app.read(cx).selected_layer_ids(), ["menu"]);
    });
}

#[gpui_kit::test]
fn the_inspector_says_when_a_link_is_broken(cx: &mut TestAppContext) {
    let ui = Ui::new(cx, sample());
    ui.select(cx, &["go"]);
    assert!(!ui.shows(cx, "inspector-link-broken"));
    let without_menu: Vec<_> = sample()
        .into_iter()
        .filter(|n| n.id != "menu" && n.id != "on")
        .collect();
    ui.load(cx, without_menu);
    assert!(ui.shows(cx, "inspector-link-broken"));
    assert!(!ui.shows(cx, "inspector-link-go"));
    ui.click(cx, "inspector-link-clear");
    assert_eq!(ui.link(cx, "go"), None);
}
