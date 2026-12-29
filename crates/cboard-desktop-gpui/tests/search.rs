//! Search from the Ctrl+K palette (#431) against the embedded server.

use cboard_desktop_gpui::{
    api::ApiClient,
    model::Surface,
    runtime::EmbeddedServer,
    scene::create_page_ops,
    shell_view::{register_keybindings, CboardApp, LaunchConfig},
};
use gpui_kit::{
    base::Root, px, size, test::TestWindowExt, AppContext as _, Entity, TestAppContext,
    WindowHandle,
};
use serde_json::{json, Value};
use std::time::Duration;

struct Ui {
    window: WindowHandle<Root>,
    app: Entity<CboardApp>,
}

impl Ui {
    fn act(
        &self,
        cx: &mut TestAppContext,
        f: impl FnOnce(&mut gpui_kit::Window, &mut gpui_kit::App),
    ) {
        cx.update_window(self.window.into(), |_, window, cx| {
            window.render_frame(cx);
            f(window, cx);
        })
        .unwrap();
        cx.run_until_parked();
    }

    fn press(&self, cx: &mut TestAppContext, key: &str) {
        self.act(cx, |window, cx| window.press(key, cx));
    }

    /// Replaces the palette's text.
    fn type_query(&self, cx: &mut TestAppContext, text: &str) {
        self.press(cx, "ctrl-a");
        self.act(cx, |window, cx| window.input(text, cx));
    }

    fn shows(&self, cx: &mut TestAppContext, id: &str) -> bool {
        let id = id.to_owned();
        let mut found = false;
        self.act(cx, |window, cx| {
            window.render_frame(cx);
            found = window.try_find(id).is_some();
        });
        found
    }

    fn wait_for(&self, cx: &mut TestAppContext, id: &str) {
        until(cx, id, |cx| self.shows(cx, id));
    }
}

fn until(cx: &mut TestAppContext, what: &str, mut done: impl FnMut(&mut TestAppContext) -> bool) {
    let deadline = std::time::Instant::now() + Duration::from_secs(30);
    loop {
        cx.executor().advance_clock(Duration::from_millis(100));
        cx.run_until_parked();
        if done(cx) {
            return;
        }
        assert!(std::time::Instant::now() < deadline, "timed out: {what}");
        std::thread::sleep(Duration::from_millis(15));
    }
}

#[gpui_kit::test]
fn the_palette_finds_text_and_opens_the_place(cx: &mut TestAppContext) {
    let dirs = tempfile::tempdir().unwrap();
    let mut server = EmbeddedServer::start(&dirs.path().join("data"), Some(0)).unwrap();
    assert_ne!(server.port, 3847);
    cx.executor().allow_parking();

    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let api = ApiClient::new(server.base_url.clone()).unwrap();
    let (project, page, block, canvas, layer) = rt.block_on(async {
        let project = api.create_project("Finding", "private").await.unwrap().id;
        let write = |ops: Value| api.write_scene_ops(&project, ops);
        let reply = write(create_page_ops("Screens")).await.unwrap();
        let canvas = reply.created[0].node_id.clone();
        let reply = write(json!([
            {"op": "create", "kind": "TextNode", "client_id": "t", "parent": canvas,
             "text": "A heron card", "meta": {"x": 10, "y": 10, "w": 200, "h": 40}},
            {"op": "create", "kind": "NotebookDoc", "client_id": "nb",
             "meta": {"title": "Field notes", "format": "notebook"}},
            {"op": "create", "kind": "SpatialCanvas", "client_id": "p1", "parent": "$nb"},
            {"op": "create", "kind": "SpatialCanvas", "client_id": "p2", "parent": "$nb"},
            {"op": "create", "kind": "RichBlock", "client_id": "b", "parent": "$p2",
             "text": "The heron can zoom in css", "meta": {"block": "paragraph"}}
        ]))
        .await
        .unwrap();
        let made = |client: &str| {
            reply
                .created
                .iter()
                .find(|c| c.client_id.as_deref() == Some(client))
                .map(|c| c.node_id.clone())
                .unwrap()
        };
        let (page, block, layer) = (made("p2"), made("b"), made("t"));
        (project, page, block, canvas, layer)
    });

    cx.update(|cx| {
        gpui_kit::init(cx);
        register_keybindings(cx);
    });
    let config = LaunchConfig {
        server_url: server.base_url.clone(),
        prefs_path: Some(dirs.path().join("prefs.json")),
        ..LaunchConfig::default()
    };
    let mut app = None;
    let window = cx.open_window(size(px(640.0), px(480.0)), |window, cx| {
        let view = cx.new(|cx| CboardApp::new(config, true, window, cx));
        app = Some(view.clone());
        Root::new(view, window, cx)
    });
    let ui = Ui {
        window,
        app: app.unwrap(),
    };
    until(cx, "project listed", |cx| {
        cx.read(|cx| ui.app.read(cx).projects().iter().any(|p| p.id == project))
    });
    ui.app
        .update(cx, |app, cx| app.open_project(project.clone(), None, cx));
    until(cx, "canvas loaded", |cx| {
        cx.read(|cx| ui.app.read(cx).active_page_id().is_some())
    });

    let note = format!("pal-hit-notebooks-{block}");
    let design = format!("pal-hit-canvas-{layer}");
    ui.press(cx, "ctrl-k");
    ui.type_query(cx, "heron");
    assert!(ui.shows(cx, "pal-searching"));
    assert!(!ui.shows(cx, &note));
    ui.wait_for(cx, &note);
    ui.wait_for(cx, &design);
    assert!(!ui.shows(cx, "pal-searching"));

    // A new query shows nothing of the old one.
    ui.type_query(cx, "qqqq");
    assert!(!ui.shows(cx, &note));
    ui.wait_for(cx, "pal-no-results");

    // Commands stay first, and the arrival of results leaves the chosen row alone.
    ui.type_query(cx, "zoom");
    ui.press(cx, "down");
    ui.wait_for(cx, &note);
    cx.read(|cx| assert_eq!(ui.app.read(cx).palette_index_for_test(), 1));

    // Down and Enter open a canvas layer; Enter alone opens the first hit.
    ui.type_query(cx, "heron");
    ui.wait_for(cx, &design);
    ui.press(cx, "down");
    ui.press(cx, "enter");
    until(cx, "layer selected", |cx| {
        ui.shows(cx, "canvas-viewport")
            && cx.read(|cx| ui.app.read(cx).selected_layer_id() == Some(layer.as_str()))
    });
    cx.read(|cx| assert_eq!(ui.app.read(cx).active_page_id(), Some(canvas.as_str())));
    cx.read(|cx| assert!(!ui.app.read(cx).is_palette_open()));

    ui.press(cx, "ctrl-k");
    ui.type_query(cx, "heron");
    ui.wait_for(cx, &note);
    ui.press(cx, "enter");
    until(cx, "notebook page open", |cx| {
        ui.shows(cx, "palette-backdrop");
        cx.read(|cx| {
            let app = ui.app.read(cx);
            app.current_surface() == Surface::Notebooks
                && app.notebooks_view().is_some_and(|v| {
                    v.read(cx).state().selection.page.as_deref() == Some(page.as_str())
                })
        })
    });

    // A click opens too.
    ui.press(cx, "ctrl-k");
    ui.type_query(cx, "heron");
    ui.wait_for(cx, &design);
    ui.act(cx, |window, cx| window.click(design.clone(), cx));
    until(cx, "back on the canvas", |cx| {
        ui.shows(cx, "canvas-viewport")
            && cx.read(|cx| ui.app.read(cx).current_surface() == Surface::Canvas)
    });

    // "Copy as CSS" is offered while a layer is selected; the last row is still the hit.
    ui.press(cx, "ctrl-k");
    ui.type_query(cx, "css");
    ui.wait_for(cx, &note);
    ui.press(cx, "up");
    ui.press(cx, "enter");
    until(cx, "the hit below the command opened", |cx| {
        ui.shows(cx, "palette-backdrop");
        cx.read(|cx| ui.app.read(cx).current_surface() == Surface::Notebooks)
    });
    server.shutdown();
}
