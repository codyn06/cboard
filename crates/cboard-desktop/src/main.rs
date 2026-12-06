#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

//! CBoard Tauri v2 desktop wrapper around the embedded `cboard-server`.

mod runtime;

use runtime::{open_browser, resolve_data_dir, EmbeddedServer, DEFAULT_MCP_PORT};
use std::sync::{Arc, Mutex};
use tauri::{
    image::Image,
    menu::{Menu, MenuItem},
    tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent},
    AppHandle, Manager, RunEvent, WebviewUrl, WebviewWindowBuilder, WindowEvent,
};
use tauri_plugin_clipboard_manager::ClipboardExt;

const MAIN_WINDOW_LABEL: &str = "main";
const TRAY_ID: &str = "main-tray";
const MENU_OPEN: &str = "open";
const MENU_COPY_MCP: &str = "copy_mcp";
const MENU_OPEN_BROWSER: &str = "open_browser";
const MENU_QUIT: &str = "quit";

fn show_main_window(app: &AppHandle) {
    if let Some(window) = app.get_webview_window(MAIN_WINDOW_LABEL) {
        let _ = window.unminimize();
        let _ = window.show();
        let _ = window.set_focus();
    }
}

fn main() {
    let data_dir = resolve_data_dir();
    let server = match EmbeddedServer::start(&data_dir, DEFAULT_MCP_PORT) {
        Ok(s) => s,
        Err(e) => {
            eprintln!("cboard-desktop: failed to start server: {e}");
            std::process::exit(1);
        }
    };

    let app_url = server.app_url.clone();
    let mcp_url = server.mcp_url.clone();
    let server_handle = Arc::new(Mutex::new(server));

    let setup_app_url = app_url.clone();
    let setup_mcp_url = mcp_url.clone();
    let quit_server = Arc::clone(&server_handle);

    let app = tauri::Builder::default()
        .plugin(tauri_plugin_clipboard_manager::init())
        .setup(move |app| {
            let parsed_url: tauri::Url = setup_app_url
                .parse()
                .map_err(|e| format!("invalid loopback url: {e}"))?;

            let window =
                WebviewWindowBuilder::new(app, MAIN_WINDOW_LABEL, WebviewUrl::External(parsed_url))
                    .title("CBoard")
                    .inner_size(1280.0, 820.0)
                    .center()
                    .build()?;

            // Hide to system tray instead of closing so the local MCP endpoint stays reachable.
            let win_handle = window.clone();
            window.on_window_event(move |event| {
                if let WindowEvent::CloseRequested { api, .. } = event {
                    api.prevent_close();
                    let _ = win_handle.hide();
                }
            });

            let open_item = MenuItem::with_id(app, MENU_OPEN, "Open CBoard", true, None::<&str>)?;
            let copy_mcp_item =
                MenuItem::with_id(app, MENU_COPY_MCP, "Copy MCP URL", true, None::<&str>)?;
            let open_browser_item = MenuItem::with_id(
                app,
                MENU_OPEN_BROWSER,
                "Open in Browser",
                true,
                None::<&str>,
            )?;
            let quit_item = MenuItem::with_id(app, MENU_QUIT, "Quit", true, None::<&str>)?;
            let menu = Menu::with_items(
                app,
                &[&open_item, &copy_mcp_item, &open_browser_item, &quit_item],
            )?;

            let tray_icon = Image::from_bytes(include_bytes!("../icons/32x32.png"))?;
            let menu_app_url = setup_app_url.clone();
            let menu_mcp_url = setup_mcp_url.clone();
            let menu_server = Arc::clone(&quit_server);

            TrayIconBuilder::with_id(TRAY_ID)
                .icon(tray_icon)
                .tooltip("CBoard")
                .menu(&menu)
                .show_menu_on_left_click(false)
                .on_menu_event(move |app, event| match event.id().as_ref() {
                    MENU_OPEN => show_main_window(app),
                    MENU_COPY_MCP => {
                        if let Err(e) = app.clipboard().write_text(menu_mcp_url.clone()) {
                            eprintln!("cboard-desktop: clipboard copy failed: {e}");
                        }
                    }
                    MENU_OPEN_BROWSER => {
                        if let Err(e) = open_browser(&menu_app_url) {
                            eprintln!("cboard-desktop: open browser failed: {e}");
                        }
                    }
                    MENU_QUIT => {
                        if let Ok(mut s) = menu_server.lock() {
                            s.shutdown();
                        }
                        app.exit(0);
                    }
                    _ => {}
                })
                .on_tray_icon_event(|tray, event| {
                    if let TrayIconEvent::Click {
                        button: MouseButton::Left,
                        button_state: MouseButtonState::Up,
                        ..
                    } = event
                    {
                        show_main_window(tray.app_handle());
                    }
                })
                .build(app)?;

            Ok(())
        })
        .build(tauri::generate_context!())
        .expect("failed to build CBoard desktop app");

    app.run(move |app_handle, event| match event {
        RunEvent::ExitRequested { api, code, .. } => {
            if code.is_none() {
                api.prevent_exit();
            }
        }
        RunEvent::Exit => {
            if let Ok(mut s) = server_handle.lock() {
                s.shutdown();
            }
        }
        #[cfg(target_os = "macos")]
        RunEvent::Reopen { .. } => {
            show_main_window(app_handle);
        }
        _ => {
            let _ = app_handle;
        }
    });
}
