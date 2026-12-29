//! Settings > Database copies > Restore a copy (#422).

use cboard_core::time::Timestamp;
use cboard_desktop_gpui::{
    model::Surface,
    restore::{self, Outcome},
    runtime::{CopyStatus, EmbeddedServer},
    shell_view::{register_keybindings, CboardApp, LaunchConfig},
};
use gpui_kit::{
    base::Root, point, px, size, test::TestWindowExt, AppContext as _, Entity, ScrollDelta,
    TestAppContext, WindowHandle,
};
use std::path::Path;

const OLD: &str = "cboard-2026-01-10T12-00-00.000Z-daily.db";
const NEW: &str = "cboard-2026-01-12T08-30-00.000Z-before-restore.db";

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

    fn click(&self, cx: &mut TestAppContext, id: &'static str) {
        self.act(cx, |window, cx| window.click(id, cx));
    }

    fn press(&self, cx: &mut TestAppContext, key: &str) {
        self.act(cx, |window, cx| window.press(key, cx));
    }

    fn shows(&self, cx: &mut TestAppContext, id: &'static str) -> bool {
        let mut found = false;
        self.act(cx, |window, cx| {
            window.render_frame(cx);
            found = window.try_find(id).is_some();
        });
        found
    }

    fn label(&self, cx: &mut TestAppContext, id: &'static str) -> String {
        let mut label = None;
        self.act(cx, |window, cx| {
            window.render_frame(cx);
            label = window.find(id).label().map(str::to_owned);
        });
        label.unwrap_or_else(|| panic!("{id} has no label"))
    }

    fn pending(&self, cx: &mut TestAppContext) -> Option<String> {
        cx.read(|cx| restore::pending(cx).map(str::to_owned))
    }
}

/// Settings at the smallest window size, over a data folder with two copies.
fn settings(cx: &mut TestAppContext, data: &Path) -> Ui {
    std::fs::create_dir_all(data.join("backups")).unwrap();
    std::fs::write(data.join("backups").join(OLD), vec![0; 3 << 20]).unwrap();
    std::fs::write(data.join("backups").join(NEW), "x").unwrap();
    cx.update(|cx| {
        gpui_kit::init(cx);
        register_keybindings(cx);
    });
    let config = LaunchConfig {
        data_dir: Some(data.to_owned()),
        copies: Some(CopyStatus::default()),
        ..LaunchConfig::default()
    };
    let mut app = None;
    let window = cx.open_window(size(px(640.0), px(480.0)), |window, cx| {
        let view = cx.new(|cx| CboardApp::new(config, false, window, cx));
        app = Some(view.clone());
        Root::new(view, window, cx)
    });
    let ui = Ui {
        window,
        app: app.unwrap(),
    };
    ui.act(cx, |window, cx| {
        ui.app.update(cx, |app, cx| {
            app.switch_surface(Surface::Settings, Some(window), cx)
        });
    });
    ui
}

fn open_dialog(ui: &Ui, cx: &mut TestAppContext) {
    ui.act(cx, |window, cx| {
        ui.app
            .update(cx, |app, cx| app.open_restore_dialog(window, cx));
    });
}

#[gpui_kit::test]
fn the_copies_are_listed_and_confirming_names_the_date_and_the_cost(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let ui = settings(cx, dir.path());
    open_dialog(&ui, cx);

    // The newest first.
    let first = ui.label(cx, "restore-copy-0");
    let second = ui.label(cx, "restore-copy-1");
    assert_eq!(first, "2026-01-12 08:30 UTC, Before a restore, 0.1 MB");
    assert_eq!(second, "2026-01-10 12:00 UTC, Daily, 3.0 MB");
    assert!(!ui.shows(cx, "restore-confirm"));

    ui.click(cx, "restore-copy-1");
    let question = ui.label(cx, "restore-question");
    for part in [
        "All projects",
        "2026-01-10 12:00 UTC",
        "copied first",
        "Shared projects then catch up with what the relay has.",
    ] {
        assert!(question.contains(part), "{question}");
    }
    ui.click(cx, "restore-back");
    assert!(ui.shows(cx, "restore-copy-0"));
    assert_eq!(ui.pending(cx), None);

    ui.click(cx, "restore-copy-1");
    ui.click(cx, "restore-confirm");
    assert_eq!(ui.pending(cx).as_deref(), Some(OLD));
    assert!(!ui.shows(cx, "restore-dialog"));
}

#[gpui_kit::test]
fn the_keyboard_chooses_and_enter_alone_does_not_restore(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let ui = settings(cx, dir.path());
    open_dialog(&ui, cx);
    ui.press(cx, "down");
    ui.press(cx, "enter");
    assert!(ui.label(cx, "restore-question").contains("2026-01-10"));
    // Back is chosen first, so a second Enter does no harm.
    ui.press(cx, "enter");
    assert!(ui.shows(cx, "restore-copy-0"));
    assert_eq!(ui.pending(cx), None);

    // The highlight stayed on the row that was asked about.
    ui.press(cx, "up");
    ui.press(cx, "enter");
    ui.press(cx, "right");
    ui.press(cx, "enter");
    assert_eq!(ui.pending(cx).as_deref(), Some(NEW));
}

#[gpui_kit::test]
fn escape_closes_the_dialog(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let ui = settings(cx, dir.path());
    open_dialog(&ui, cx);
    ui.press(cx, "escape");
    assert!(!ui.shows(cx, "restore-dialog"));
    assert_eq!(ui.pending(cx), None);
}

#[gpui_kit::test]
fn the_settings_row_opens_the_dialog(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let ui = settings(cx, dir.path());
    // The row may be below the fold at this size.
    ui.act(cx, |window, cx| {
        let down = ScrollDelta::Lines(point(0.0, -8.0));
        window.scroll("settings-sec-general", down, cx)
    });
    ui.click(cx, "settings-restore-copy");
    assert!(ui.shows(cx, "restore-dialog"));
}

#[test]
fn a_request_is_taken_once_and_not_when_it_is_old() {
    let dir = tempfile::tempdir().unwrap();
    let at = Timestamp::from_unix_ms(1_768_046_400_000);
    let later = |minutes: i64| Timestamp::from_unix_ms(at.unix_ms() + minutes * 60_000);
    assert_eq!(restore::take_request(dir.path(), at), None);
    restore::write_request(dir.path(), OLD, at).unwrap();
    assert_eq!(
        restore::take_request(dir.path(), later(1)).as_deref(),
        Some(OLD)
    );
    assert_eq!(restore::take_request(dir.path(), later(1)), None);
    restore::write_request(dir.path(), OLD, at).unwrap();
    assert_eq!(restore::take_request(dir.path(), later(11)), None);
    assert!(!dir.path().join("restore.request").exists());
}

#[test]
fn the_new_process_restores_or_says_why_not() {
    let dir = tempfile::tempdir().unwrap();
    drop(EmbeddedServer::start(dir.path(), Some(0)).unwrap());
    let backups = dir.path().join("backups");
    std::fs::create_dir_all(&backups).unwrap();
    std::fs::copy(dir.path().join("cboard.db"), backups.join(OLD)).unwrap();

    assert_eq!(
        restore::carry_out(dir.path(), OLD),
        Outcome::Restored("Restored the copy from 2026-01-10 12:00 UTC.".to_owned())
    );
    let Outcome::Failed(why) = restore::carry_out(dir.path(), NEW) else {
        panic!("a copy that is not there was restored");
    };
    assert!(why.contains("no copy"), "{why}");
    // The app starts either way.
    drop(EmbeddedServer::start(dir.path(), Some(0)).unwrap());
}
