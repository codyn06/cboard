//! Export and import of a project from the app (#422) against the embedded server.

use cboard_desktop_gpui::{
    api::ApiClient,
    model::{Surface, ToastKind},
    runtime::EmbeddedServer,
    shell_view::{register_keybindings, CboardApp, LaunchConfig},
};
use gpui_kit::{
    base::Root, px, size, test::TestWindowExt, AppContext as _, Entity, TestAppContext,
    WindowHandle,
};
use std::{path::Path, time::Duration};

struct Ui {
    window: WindowHandle<Root>,
    app: Entity<CboardApp>,
}

impl Ui {
    fn click(&self, cx: &mut TestAppContext, id: &'static str) {
        cx.update_window(self.window.into(), |_, window, cx| {
            window.render_frame(cx);
            window.click(id, cx);
        })
        .unwrap();
        cx.run_until_parked();
    }

    fn toasts(&self, cx: &mut TestAppContext) -> Vec<(ToastKind, String)> {
        cx.update(|cx| {
            self.app
                .read(cx)
                .toasts()
                .iter()
                .map(|t| (t.kind, t.message.clone()))
                .collect()
        })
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

fn open_app(cx: &mut TestAppContext, server: &EmbeddedServer, dir: &Path) -> Ui {
    cx.update(|cx| {
        gpui_kit::component::init(cx);
        register_keybindings(cx);
    });
    let mut app = None;
    let window = cx.open_window(size(px(640.0), px(480.0)), |window, cx| {
        let config = LaunchConfig {
            prefs_path: Some(dir.join("prefs.json")),
            server_url: server.base_url.clone(),
            ..Default::default()
        };
        let view = cx.new(|cx| CboardApp::new(config, true, window, cx));
        app = Some(view.clone());
        Root::new(view, window, cx)
    });
    Ui {
        window,
        app: app.unwrap(),
    }
}

#[gpui_kit::test]
fn a_project_is_exported_from_its_settings_and_imported_from_home(cx: &mut TestAppContext) {
    let dirs = tempfile::tempdir().unwrap();
    let mut server = EmbeddedServer::start(&dirs.path().join("data"), Some(0)).unwrap();
    assert_ne!(server.port, 3847);
    cx.executor().allow_parking();
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let api = ApiClient::new(server.base_url.clone()).unwrap();
    let first = rt
        .block_on(api.create_project("Roundtrip", "private"))
        .unwrap()
        .id;

    let ui = open_app(cx, &server, dirs.path());
    until(cx, "the project list", |cx| {
        cx.update(|cx| !ui.app.read(cx).projects().is_empty())
    });
    cx.update_window(ui.window.into(), |_, window, cx| {
        ui.app.update(cx, |app, cx| {
            app.open_project_settings_modal(
                first.clone(),
                "Roundtrip".into(),
                false,
                Some(window),
                cx,
            )
        });
    })
    .unwrap();
    cx.run_until_parked();
    // The settings still fit the smallest window.
    cx.update_window(ui.window.into(), |_, window, cx| {
        window.render_frame(cx);
        let dialog = window.find("modal-dialog").bounds();
        let inside = dialog.origin.y >= px(0.0) && dialog.bottom() <= px(480.0);
        assert!(inside, "{dialog:?}");
    })
    .unwrap();
    ui.click(cx, "project-settings-export-btn");
    let file = dirs.path().join("out.cboard");
    cx.simulate_new_path_selection(|_| Some(file.clone()));
    until(cx, "the export", |cx| {
        ui.toasts(cx)
            .iter()
            .any(|(kind, text)| *kind == ToastKind::Success && text.contains("not encrypted"))
    });
    assert!(std::fs::read(&file).unwrap().starts_with(b"PK"));

    // A file that is not one says so and adds nothing.
    let bad = dirs.path().join("bad.cboard");
    std::fs::write(&bad, "no").unwrap();
    ui.click(cx, "import-project-btn");
    cx.simulate_path_prompt_response(|_| Some(vec![bad]));
    until(cx, "the refusal", |cx| {
        ui.toasts(cx).iter().any(|(kind, text)| {
            *kind == ToastKind::Error && text.contains("not a cboard project file")
        })
    });

    ui.click(cx, "import-project-btn");
    cx.simulate_path_prompt_response(|_| Some(vec![file]));
    until(cx, "the imported project to open", |cx| {
        cx.update(|cx| {
            let app = ui.app.read(cx);
            app.projects().len() == 2
                && app.current_surface() == Surface::Canvas
                && app.active_project_id().is_some_and(|id| id != first)
        })
    });
    server.shutdown();
}

/// The restore names the folder of the damaged files at the end of its message.
#[gpui_kit::test]
fn a_long_notice_wraps_inside_its_box(cx: &mut TestAppContext) {
    let dirs = tempfile::tempdir().unwrap();
    let mut server = EmbeddedServer::start(&dirs.path().join("data"), Some(0)).unwrap();
    cx.executor().allow_parking();
    let ui = open_app(cx, &server, dirs.path());
    until(cx, "the connection", |cx| {
        cx.update(|cx| ui.app.read(cx).status_pill_label() == "Local server")
    });
    let long = format!(
        "{} {}",
        "words that need a line ".repeat(12),
        "x".repeat(90)
    );
    for text in [long.as_str(), "Short"] {
        cx.update_window(ui.window.into(), |_, window, cx| {
            let id = ui.app.update(cx, |app, cx| {
                app.toast(ToastKind::Success, text, cx);
                app.toasts().last().unwrap().id
            });
            window.render_frame(cx);
            let toast = window.find(format!("toast-{id}")).bounds();
            let close = window.find(format!("toast-close-{id}")).bounds();
            assert!(toast.size.width <= px(360.0), "{toast:?}");
            assert!(
                close.right() <= toast.right(),
                "{close:?} is outside {toast:?}"
            );
            assert_eq!(toast.size.height > px(60.0), text != "Short", "{toast:?}");
        })
        .unwrap();
    }
    server.shutdown();
}
