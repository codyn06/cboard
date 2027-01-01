//! Settings, the dialogs, sharing and search on a phone (#478).

mod phone;

use cboard_desktop_gpui::{
    model::Surface,
    runtime::CopyStatus,
    shell_view::{register_keybindings, CboardApp, LaunchConfig},
};
use gpui_kit::{
    base::Root, point, px, size, test::TestWindowExt, AppContext as _, Edges, ScrollDelta,
    TestAppContext, WindowInsets,
};
use phone::*;

/// The upright phone and the narrowest window.
const WIDTHS: [(f32, f32); 2] = [(390.0, 844.0), (360.0, 844.0)];
const KEYBOARD: f32 = 300.0;

/// Stands in for the on-screen keyboard.
fn keyboard(cx: &mut TestAppContext, ui: &Ui) {
    ui.app.update(cx, |a, cx| {
        let ime = Edges {
            bottom: px(KEYBOARD),
            ..Edges::default()
        };
        a.set_insets_for_test(
            WindowInsets {
                ime,
                ..WindowInsets::default()
            },
            cx,
        );
    });
    frame(cx, ui);
}

fn act(
    cx: &mut TestAppContext,
    ui: &Ui,
    f: impl FnOnce(&mut CboardApp, &mut gpui_kit::Window, &mut gpui_kit::Context<CboardApp>),
) {
    cx.update_window(ui.window.into(), |_, window, cx| {
        ui.app.update(cx, |a, cx| f(a, window, cx));
    })
    .unwrap();
    cx.run_until_parked();
    frame(cx, ui);
}

fn scroll_down(cx: &mut TestAppContext, ui: &Ui, id: &'static str) {
    cx.update_window(ui.window.into(), |_, window, cx| {
        window.render_frame(cx);
        window.scroll(id, ScrollDelta::Pixels(point(px(0.0), px(-2000.0))), cx);
    })
    .unwrap();
    cx.run_until_parked();
    frame(cx, ui);
}

/// Inside the window from side to side.
#[track_caller]
fn whole(cx: &mut TestAppContext, ui: &Ui, ids: &[&str], width: f32) {
    for id in ids {
        let b = bounds(cx, ui, id);
        assert!(
            b.left() >= px(0.0) && b.right() <= px(width),
            "{id}: {b:?} in {width}"
        );
    }
}

/// Large enough for a finger.
#[track_caller]
fn touchable(cx: &mut TestAppContext, ui: &Ui, ids: &[&str]) {
    for id in ids {
        let b = bounds(cx, ui, id);
        assert!(b.size.height >= px(44.0), "{id}: {b:?}");
    }
}

/// Above the keyboard and below the top of the window.
#[track_caller]
fn above_keyboard(cx: &mut TestAppContext, ui: &Ui, ids: &[&str], height: f32) {
    for id in ids {
        let b = bounds(cx, ui, id);
        assert!(
            b.top() >= px(0.0) && b.bottom() <= px(height - KEYBOARD),
            "{id}: {b:?}"
        );
    }
}

const LEFT_OUT: [&str; 4] = [
    "settings-sec-workspace",
    "settings-sec-lan",
    "settings-sec-keys",
    "settings-sec-server",
];
const ROWS: [&str; 4] = [
    "settings-row-General",
    "settings-row-Appearance",
    "settings-row-Remote / Relay",
    "settings-row-Join",
];

#[gpui_kit::test]
fn settings_is_a_list_whose_rows_open_a_page_and_back_returns(cx: &mut TestAppContext) {
    for (width, height) in WIDTHS {
        let ui = open(cx, width, height);
        go(cx, &ui, Surface::Settings);
        whole(cx, &ui, &ROWS, width);
        for id in ROWS {
            let b = bounds(cx, &ui, id);
            assert!(b.size.height >= px(56.0), "{id}: {b:?}");
        }
        for id in LEFT_OUT {
            assert!(find(cx, &ui, id).is_none(), "{id}");
        }
        for label in ["Workspace", "Keyboard shortcuts", "Server & MCP", "General"] {
            let id = format!("settings-nav-{label}");
            assert!(find(cx, &ui, &id).is_none(), "{id}");
        }

        for (row, section, controls) in [
            (
                "settings-row-General",
                "settings-sec-general",
                &[
                    "settings-updates-line",
                    "settings-check-now",
                    "settings-release-notes",
                ][..],
            ),
            (
                "settings-row-Appearance",
                "settings-sec-appearance",
                &["theme-opt-light", "theme-opt-dark", "theme-opt-system"][..],
            ),
            (
                "settings-row-Remote / Relay",
                "settings-sec-relay",
                &["settings-relay-share"][..],
            ),
        ] {
            click(cx, &ui, row);
            assert!(find(cx, &ui, "settings-row-General").is_none(), "{row}");
            whole(cx, &ui, &[section], width);
            whole(cx, &ui, controls, width);
            touchable(cx, &ui, controls);
            for id in LEFT_OUT {
                assert!(find(cx, &ui, id).is_none(), "{row}: {id}");
            }
            click(cx, &ui, "phone-back");
            assert_eq!(surface(cx, &ui), Surface::Settings, "{row}");
            bounds(cx, &ui, row);

            click(cx, &ui, row);
            swipe_back(cx, &ui);
            assert_eq!(surface(cx, &ui), Surface::Settings, "{row}");
            bounds(cx, &ui, row);
        }

        click(cx, &ui, "settings-row-General");
        go(cx, &ui, Surface::Canvas);
        go(cx, &ui, Surface::Settings);
        bounds(cx, &ui, "settings-row-General");
        click(cx, &ui, "phone-back");
        assert_eq!(surface(cx, &ui), Surface::Canvas, "out of Settings");

        go(cx, &ui, Surface::Settings);
        click(cx, &ui, "settings-row-Join");
        bounds(cx, &ui, "modal-dialog");
    }
}

#[gpui_kit::test]
fn a_wider_window_keeps_the_old_settings_and_dialogs(cx: &mut TestAppContext) {
    for width in [800.0, 1400.0] {
        let ui = open(cx, width, 900.0);
        go(cx, &ui, Surface::Settings);
        assert!(find(cx, &ui, "settings-row-General").is_none(), "{width}");
        for label in ["General", "Keyboard shortcuts", "Server & MCP"] {
            bounds(cx, &ui, &format!("settings-nav-{label}"));
        }
        for id in LEFT_OUT {
            bounds(cx, &ui, id);
        }
        act(cx, &ui, |a, window, cx| {
            a.open_new_project_modal(Some(window), cx)
        });
        assert_eq!(width_of(bounds(cx, &ui, "modal-dialog")), 460.0);
        act(cx, &ui, |a, window, cx| a.close_modal(Some(window), cx));
        act(cx, &ui, |a, _, cx| a.open_share(cx));
        assert_eq!(width_of(bounds(cx, &ui, "share-dialog")), 500.0);
        assert!(find(cx, &ui, "share-sheet-close").is_none());
        act(cx, &ui, |a, _, cx| a.close_share(cx));
        act(cx, &ui, |a, window, cx| a.open_palette(window, cx));
        assert_eq!(width_of(bounds(cx, &ui, "palette-modal")), 540.0);
        assert!(find(cx, &ui, "palette-close").is_none());
    }
}

#[gpui_kit::test]
fn dialogs_are_full_width_sheets_above_the_keyboard(cx: &mut TestAppContext) {
    for (width, height) in WIDTHS {
        let ui = open(cx, width, height);
        keyboard(cx, &ui);
        for which in 0..3 {
            act(cx, &ui, |a, window, cx| match which {
                0 => a.open_new_project_modal(Some(window), cx),
                1 => a.open_join_project_modal(Some(window), cx),
                _ => a.open_delete_project_modal(PROJECT.into(), "Name".into(), Some(window), cx),
            });
            assert_eq!(width_of(bounds(cx, &ui, "modal-dialog")), width);
            let ids = ["modal-input", "modal-cancel-btn", "modal-confirm-btn"];
            whole(cx, &ui, &ids, width);
            touchable(cx, &ui, &ids);
            above_keyboard(cx, &ui, &ids, height);
            if which == 0 {
                touchable(cx, &ui, &["modal-visibility-toggle"]);
            }
            act(cx, &ui, |a, window, cx| a.close_modal(Some(window), cx));
        }

        act(cx, &ui, |a, window, cx| {
            a.open_project_settings_modal(PROJECT.into(), "Name".into(), false, Some(window), cx)
        });
        let ids = ["modal-input", "project-settings-rename-btn"];
        whole(cx, &ui, &ids, width);
        touchable(cx, &ui, &ids);
        above_keyboard(cx, &ui, &ids, height);
        scroll_down(cx, &ui, "modal-dialog");
        let ids = ["project-settings-delete-btn", "modal-close-btn"];
        whole(cx, &ui, &ids, width);
        touchable(cx, &ui, &ids);
        touchable(
            cx,
            &ui,
            &[
                "project-settings-export-btn",
                "project-settings-archive-btn",
            ],
        );
        above_keyboard(cx, &ui, &ids, height);
    }
}

#[gpui_kit::test]
fn share_is_a_sheet_with_its_fields_and_button_above_the_keyboard(cx: &mut TestAppContext) {
    for (width, height) in WIDTHS {
        let ui = open(cx, width, height);
        keyboard(cx, &ui);
        act(cx, &ui, |a, _, cx| a.open_share(cx));
        assert_eq!(width_of(bounds(cx, &ui, "share-dialog")), width);
        let ids = [
            "share-sheet-close",
            "share-relay-url",
            "share-relay-admin-key",
            "share-relay-create",
        ];
        whole(cx, &ui, &ids, width);
        touchable(cx, &ui, &ids);
        above_keyboard(cx, &ui, &ids, height);
        above_keyboard(cx, &ui, &["share-warning"], height);
        // In view without scrolling.
        let body = bounds(cx, &ui, "share-body");
        for id in ["share-relay-url", "share-relay-create"] {
            let b = bounds(cx, &ui, id);
            assert!(
                b.top() >= body.top() && b.bottom() <= body.bottom(),
                "{id}: {b:?} in {body:?}"
            );
        }
        scroll_down(cx, &ui, "share-body");
        whole(cx, &ui, &["share-visibility-toggle"], width);
        touchable(cx, &ui, &["share-visibility-toggle"]);
        above_keyboard(cx, &ui, &["share-planned"], height);
        click(cx, &ui, "share-sheet-close");
        assert!(find(cx, &ui, "share-dialog").is_none());

        act(cx, &ui, |a, _, cx| a.open_share(cx));
        swipe_back(cx, &ui);
        assert!(find(cx, &ui, "share-dialog").is_none());
    }
}

#[gpui_kit::test]
fn the_menu_has_search_which_opens_the_palette_full_screen(cx: &mut TestAppContext) {
    for (width, height) in WIDTHS {
        let ui = open(cx, width, height);
        click(cx, &ui, "phone-menu");
        touchable(cx, &ui, &["phone-menu-search"]);
        click(cx, &ui, "phone-menu-search");
        assert!(find(cx, &ui, "sheet").is_none());
        keyboard(cx, &ui);
        assert_eq!(width_of(bounds(cx, &ui, "palette-modal")), width);
        let ids = ["palette-input", "palette-close", "palette-list"];
        whole(cx, &ui, &ids, width);
        above_keyboard(cx, &ui, &ids, height);
        touchable(
            cx,
            &ui,
            &["palette-input", "palette-close", "pal-cmd-action:theme"],
        );
        click(cx, &ui, "palette-close");
        assert!(find(cx, &ui, "palette-modal").is_none());
    }
}

#[gpui_kit::test]
fn the_restore_dialog_is_a_sheet_above_the_keyboard(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let backups = dir.path().join("backups");
    std::fs::create_dir_all(&backups).unwrap();
    for day in 10..30 {
        let name = format!("cboard-2026-01-{day}T12-00-00.000Z-daily.db");
        std::fs::write(backups.join(name), "x").unwrap();
    }
    for (width, height) in WIDTHS {
        cx.update(|cx| {
            gpui_kit::init(cx);
            register_keybindings(cx);
        });
        let config = LaunchConfig {
            server_url: "http://127.0.0.1:1".into(),
            data_dir: Some(dir.path().to_owned()),
            copies: Some(CopyStatus::default()),
            ..LaunchConfig::default()
        };
        let mut app = None;
        let window = cx.open_window(size(px(width), px(height)), |window, cx| {
            let view = cx.new(|cx| CboardApp::new(config, false, window, cx));
            app = Some(view.clone());
            Root::new(view, window, cx)
        });
        let ui = Ui {
            window,
            app: app.unwrap(),
        };
        go(cx, &ui, Surface::Settings);
        click(cx, &ui, "settings-row-General");
        let ids = ["settings-restore-copy", "settings-open-copies"];
        whole(cx, &ui, &ids, width);
        touchable(cx, &ui, &ids);

        keyboard(cx, &ui);
        act(cx, &ui, |a, window, cx| a.open_restore_dialog(window, cx));
        assert_eq!(width_of(bounds(cx, &ui, "restore-dialog")), width);
        whole(cx, &ui, &["restore-copy-0"], width);
        touchable(cx, &ui, &["restore-copy-0"]);
        above_keyboard(cx, &ui, &["restore-copy-0"], height);
        touchable(cx, &ui, &["restore-close"]);
        click(cx, &ui, "restore-close");
        assert!(find(cx, &ui, "restore-dialog").is_none());
        act(cx, &ui, |a, window, cx| a.open_restore_dialog(window, cx));
        click(cx, &ui, "restore-copy-0");
        let ids = ["restore-back", "restore-confirm"];
        whole(cx, &ui, &ids, width);
        touchable(cx, &ui, &ids);
        above_keyboard(cx, &ui, &ids, height);
    }
}
