#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

//! cboard Tauri v2 desktop wrapper around the embedded `cboard-server`.

mod runtime;
mod updater;

use runtime::{
    load_desktop_prefs, open_browser, resolve_data_dir, save_desktop_prefs, DesktopPrefs,
    EmbeddedServer, DEFAULT_MCP_PORT, DESKTOP_PREFS_FILE,
};
use serde::Serialize;
use std::{
    path::PathBuf,
    sync::{
        atomic::{AtomicBool, AtomicU64, Ordering},
        Arc, Mutex,
    },
};
use tauri::{
    image::Image,
    menu::{CheckMenuItem, Menu, MenuItem},
    tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent},
    AppHandle, Emitter, Manager, RunEvent, WebviewUrl, WebviewWindow, WebviewWindowBuilder,
    WindowEvent, Wry,
};
use tauri_plugin_clipboard_manager::ClipboardExt;
use tauri_plugin_updater::{Update, UpdaterExt};
use updater::{
    interval_from_env, next_due, now_ms, CheckOutcome, UpdateCore, UpdateInfo, UpdateResult,
    UpdateStatus, CHECK_TIMEOUT,
};

const MAIN_WINDOW_LABEL: &str = "main";
const TRAY_ID: &str = "main-tray";
const MENU_OPEN: &str = "open";
const MENU_COPY_MCP: &str = "copy_mcp";
const MENU_OPEN_BROWSER: &str = "open_browser";
const MENU_UNLOAD_UI: &str = "unload_ui";
const MENU_UPDATE: &str = "update";
const MENU_QUIT: &str = "quit";
const LABEL_CHECK_UPDATES: &str = "Check for updates";

const EVENT_PREFS_CHANGED: &str = "desktop-prefs-changed";
const EVENT_UPDATE_PROGRESS: &str = "desktop-update-progress";
const EVENT_UPDATE_STATUS: &str = "update-status";

struct DesktopState {
    unload_ui_on_close: Arc<AtomicBool>,
    quitting: Arc<AtomicBool>,
    updating: Arc<AtomicBool>,
    data_dir: PathBuf,
    prefs_path: PathBuf,
    app_url: String,
    server: Arc<Mutex<EmbeddedServer>>,
    tray_unload_item: CheckMenuItem<Wry>,
    tray_update_item: MenuItem<Wry>,
    update: UpdateCore,
}

#[derive(Debug, Clone, Serialize)]
struct UpdateProgress {
    downloaded: u64,
    total: Option<u64>,
}

fn should_use_low_memory(minimized: bool, visible: bool) -> bool {
    minimized || !visible
}

fn is_missing_release_error(msg: &str) -> bool {
    let lower = msg.to_ascii_lowercase();
    (lower.contains("404") || lower.contains("not found") || lower.contains("no release"))
        && !lower.contains("signature")
        && !lower.contains("certificate")
        && !lower.contains("tls")
}

#[cfg(windows)]
mod webview_mem {
    use std::sync::atomic::{AtomicU8, Ordering};
    use webview2_com::Microsoft::Web::WebView2::Win32::{
        ICoreWebView2_19, COREWEBVIEW2_MEMORY_USAGE_TARGET_LEVEL_LOW,
        COREWEBVIEW2_MEMORY_USAGE_TARGET_LEVEL_NORMAL,
    };
    use windows_core::Interface;

    const STATE_UNKNOWN: u8 = 0;
    const STATE_NORMAL: u8 = 1;
    const STATE_LOW: u8 = 2;

    // Shared across all lifecycle sites and reset whenever the main window is unloaded/rebuilt.
    static LAST_LEVEL: AtomicU8 = AtomicU8::new(STATE_UNKNOWN);

    pub fn reset_webview_memory_state() {
        LAST_LEVEL.store(STATE_UNKNOWN, Ordering::Release);
    }

    pub fn set_webview_low_memory(window: &tauri::WebviewWindow, low: bool) {
        let target_state = if low { STATE_LOW } else { STATE_NORMAL };
        let level = if low {
            COREWEBVIEW2_MEMORY_USAGE_TARGET_LEVEL_LOW
        } else {
            COREWEBVIEW2_MEMORY_USAGE_TARGET_LEVEL_NORMAL
        };

        if let Err(e) = window.with_webview(move |webview| {
            if LAST_LEVEL.load(Ordering::Acquire) == target_state {
                return;
            }
            let result = unsafe { webview.controller().CoreWebView2() }
                .and_then(|wv| wv.cast::<ICoreWebView2_19>())
                .and_then(|wv19| unsafe { wv19.SetMemoryUsageTargetLevel(level) });

            match result {
                Ok(()) => {
                    LAST_LEVEL.store(target_state, Ordering::Release);
                    if std::env::var_os("CBOARD_DEBUG_WEBVIEW_MEM").is_some() {
                        eprintln!(
                            "cboard-desktop: webview memory target -> {}",
                            if low { "LOW" } else { "NORMAL" }
                        );
                    }
                }
                Err(e) => {
                    eprintln!("cboard-desktop: SetMemoryUsageTargetLevel failed: {e}");
                }
            }
        }) {
            eprintln!("cboard-desktop: with_webview failed: {e}");
        }
    }
}

#[cfg(not(windows))]
mod webview_mem {
    pub fn reset_webview_memory_state() {}
    pub fn set_webview_low_memory(_window: &tauri::WebviewWindow, _low: bool) {}
}

use webview_mem::{reset_webview_memory_state, set_webview_low_memory};

fn build_main_window(app: &AppHandle, app_url: &str) -> tauri::Result<WebviewWindow> {
    reset_webview_memory_state();
    let parsed_url: tauri::Url = app_url.parse().map_err(|e| {
        tauri::Error::Io(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            format!("invalid loopback url: {e}"),
        ))
    })?;
    WebviewWindowBuilder::new(app, MAIN_WINDOW_LABEL, WebviewUrl::External(parsed_url))
        .title("cboard")
        .inner_size(1280.0, 820.0)
        .center()
        .build()
}

fn show_main_window(app: &AppHandle) {
    if let Some(window) = app.get_webview_window(MAIN_WINDOW_LABEL) {
        let _ = window.unminimize();
        let _ = window.show();
        let _ = window.set_focus();
        set_webview_low_memory(&window, false);
        return;
    }

    let state = app.state::<DesktopState>();
    match build_main_window(app, &state.app_url) {
        Ok(window) => {
            let _ = window.set_focus();
        }
        Err(e) => {
            eprintln!("cboard-desktop: failed to recreate main window: {e}");
        }
    }
}

#[tauri::command]
fn get_desktop_prefs(state: tauri::State<'_, DesktopState>) -> DesktopPrefs {
    DesktopPrefs {
        unload_ui_on_close: state.unload_ui_on_close.load(Ordering::SeqCst),
    }
}

#[tauri::command]
fn set_desktop_prefs(
    app: AppHandle,
    unload_ui_on_close: bool,
    state: tauri::State<'_, DesktopState>,
) -> Result<DesktopPrefs, String> {
    let prefs = DesktopPrefs { unload_ui_on_close };
    save_desktop_prefs(&state.prefs_path, &prefs)?;
    state
        .unload_ui_on_close
        .store(unload_ui_on_close, Ordering::SeqCst);
    if let Err(e) = state.tray_unload_item.set_checked(unload_ui_on_close) {
        eprintln!("cboard-desktop: failed to sync tray checkmark: {e}");
    }
    let _ = app.emit(EVENT_PREFS_CHANGED, prefs);
    Ok(prefs)
}

#[tauri::command]
fn get_app_version(app: AppHandle) -> String {
    app.package_info().version.to_string()
}

/// Every updater check (timer, manual, tray, install) goes through here so they share one lock,
/// one timeout and one cached status.
async fn shared_check(app: &AppHandle, reuse_fresh: bool) -> CheckOutcome<Update> {
    let state = app.state::<DesktopState>();
    let outcome = state
        .update
        .check(reuse_fresh, CHECK_TIMEOUT, || async {
            let updater = app.updater().map_err(|e| e.to_string())?;
            match updater.check().await {
                Ok(Some(update)) => Ok(Some((
                    UpdateInfo {
                        version: update.version.clone(),
                        body: update.body.clone(),
                    },
                    update,
                ))),
                Ok(None) => Ok(None),
                Err(e) => {
                    let msg = e.to_string();
                    if is_missing_release_error(&msg) {
                        Ok(None)
                    } else {
                        Err(msg)
                    }
                }
            }
        })
        .await;
    if outcome.fresh {
        publish_update_status(app, &outcome.status);
    }
    outcome
}

fn publish_update_status(app: &AppHandle, status: &UpdateStatus) {
    let label = match &status.last_result {
        Some(UpdateResult::Available(info)) => {
            format!("Update available \u{2014} install v{}", info.version)
        }
        _ => LABEL_CHECK_UPDATES.to_owned(),
    };
    if let Err(e) = app.state::<DesktopState>().tray_update_item.set_text(label) {
        eprintln!("cboard-desktop: failed to update tray label: {e}");
    }
    // Emitting with no open webview is a harmless no-op (unload_ui_on_close).
    let _ = app.emit(EVENT_UPDATE_STATUS, status);
}

async fn update_timer(app: AppHandle, interval: std::time::Duration) {
    loop {
        let status = app.state::<DesktopState>().update.status();
        let due = next_due(
            status.last_checked,
            now_ms(),
            interval,
            status.last_error.is_some(),
        );
        if due.is_zero() {
            shared_check(&app, true).await;
        } else {
            tokio::time::sleep(due).await;
        }
    }
}

#[tauri::command]
fn get_update_status(state: tauri::State<'_, DesktopState>) -> UpdateStatus {
    state.update.status()
}

#[tauri::command]
async fn check_for_update(app: AppHandle) -> Result<Option<UpdateInfo>, String> {
    let outcome = shared_check(&app, true).await;
    if let Some(msg) = outcome.error {
        return Err(msg);
    }
    match outcome.status.last_result {
        Some(UpdateResult::Available(info)) => Ok(Some(info)),
        _ => Ok(None),
    }
}

#[tauri::command]
async fn install_update(app: AppHandle) -> Result<(), String> {
    let state = app.state::<DesktopState>();
    if state
        .updating
        .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
        .is_err()
    {
        return Err("An update is already in progress.".to_owned());
    }

    // Forced: we need the `Update` handle, which a cached status does not carry.
    let outcome = shared_check(&app, false).await;
    let Some(update) = outcome.payload else {
        state.updating.store(false, Ordering::SeqCst);
        return outcome.error.map_or(Ok(()), Err);
    };

    let downloaded = Arc::new(AtomicU64::new(0));
    let progress_app = app.clone();
    let progress_downloaded = Arc::clone(&downloaded);

    let finish_quitting = Arc::clone(&state.quitting);
    let finish_server = Arc::clone(&state.server);
    let server_stopped = Arc::new(AtomicBool::new(false));
    let finish_stopped = Arc::clone(&server_stopped);

    let install_result = update
        .download_and_install(
            move |chunk_length, content_length| {
                let total_downloaded = progress_downloaded
                    .fetch_add(chunk_length as u64, Ordering::Relaxed)
                    + chunk_length as u64;
                let _ = progress_app.emit(
                    EVENT_UPDATE_PROGRESS,
                    UpdateProgress {
                        downloaded: total_downloaded,
                        total: content_length,
                    },
                );
            },
            move || {
                // Release port 3847 before Windows passive MSI exits the process.
                finish_quitting.store(true, Ordering::SeqCst);
                if let Ok(mut server) = finish_server.lock() {
                    server.shutdown();
                    finish_stopped.store(true, Ordering::SeqCst);
                }
            },
        )
        .await;

    if let Err(e) = install_result {
        state.updating.store(false, Ordering::SeqCst);
        state.quitting.store(false, Ordering::SeqCst);
        let mut err_msg = e.to_string();
        if server_stopped.load(Ordering::SeqCst) {
            match EmbeddedServer::start(&state.data_dir, DEFAULT_MCP_PORT) {
                Ok(restarted) => {
                    if let Ok(mut server) = state.server.lock() {
                        *server = restarted;
                    }
                }
                Err(restart_err) => {
                    err_msg = format!("{err_msg} (failed to restart local server: {restart_err})");
                }
            }
        }
        return Err(err_msg);
    }

    app.restart();
}

fn main() {
    let data_dir = resolve_data_dir();
    let prefs_path = data_dir.join(DESKTOP_PREFS_FILE);
    let initial_prefs = load_desktop_prefs(&prefs_path);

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
    let quitting = Arc::new(AtomicBool::new(false));
    let unload_ui_on_close = Arc::new(AtomicBool::new(initial_prefs.unload_ui_on_close));

    let setup_app_url = app_url.clone();
    let setup_mcp_url = mcp_url.clone();
    let setup_server = Arc::clone(&server_handle);
    let setup_quitting = Arc::clone(&quitting);
    let setup_unload = Arc::clone(&unload_ui_on_close);
    let setup_data_dir = data_dir.clone();
    let setup_prefs_path = prefs_path.clone();

    let run_quitting = Arc::clone(&quitting);

    let app = tauri::Builder::default()
        .plugin(tauri_plugin_clipboard_manager::init())
        .plugin(tauri_plugin_updater::Builder::new().build())
        .invoke_handler(tauri::generate_handler![
            get_desktop_prefs,
            set_desktop_prefs,
            get_app_version,
            get_update_status,
            check_for_update,
            install_update,
        ])
        .on_window_event(|window, event| {
            if window.label() != MAIN_WINDOW_LABEL {
                return;
            }
            match event {
                WindowEvent::CloseRequested { api, .. } => {
                    let app = window.app_handle();
                    let unload = app
                        .try_state::<DesktopState>()
                        .map(|s| s.unload_ui_on_close.load(Ordering::SeqCst))
                        .unwrap_or(false);
                    if unload {
                        // Allow the window to close so WebView2 processes terminate (0 MB UI).
                        reset_webview_memory_state();
                    } else {
                        api.prevent_close();
                        if let Some(wv) = app.get_webview_window(MAIN_WINDOW_LABEL) {
                            let _ = wv.hide();
                            set_webview_low_memory(&wv, true);
                        }
                    }
                }
                WindowEvent::Resized(_) => {
                    if let Some(wv) = window.app_handle().get_webview_window(MAIN_WINDOW_LABEL) {
                        let minimized = wv.is_minimized().unwrap_or(false);
                        let visible = wv.is_visible().unwrap_or(true);
                        set_webview_low_memory(&wv, should_use_low_memory(minimized, visible));
                    }
                }
                _ => {}
            }
        })
        .setup(move |app| {
            let open_item = MenuItem::with_id(app, MENU_OPEN, "Open cboard", true, None::<&str>)?;
            let copy_mcp_item =
                MenuItem::with_id(app, MENU_COPY_MCP, "Copy MCP URL", true, None::<&str>)?;
            let open_browser_item = MenuItem::with_id(
                app,
                MENU_OPEN_BROWSER,
                "Open in Browser",
                true,
                None::<&str>,
            )?;
            let update_item =
                MenuItem::with_id(app, MENU_UPDATE, LABEL_CHECK_UPDATES, true, None::<&str>)?;
            let unload_item = CheckMenuItem::with_id(
                app,
                MENU_UNLOAD_UI,
                "Unload UI in tray",
                true,
                setup_unload.load(Ordering::SeqCst),
                None::<&str>,
            )?;
            let quit_item = MenuItem::with_id(app, MENU_QUIT, "Quit", true, None::<&str>)?;
            let menu = Menu::with_items(
                app,
                &[
                    &open_item,
                    &copy_mcp_item,
                    &open_browser_item,
                    &update_item,
                    &unload_item,
                    &quit_item,
                ],
            )?;

            app.manage(DesktopState {
                unload_ui_on_close: Arc::clone(&setup_unload),
                quitting: Arc::clone(&setup_quitting),
                updating: Arc::new(AtomicBool::new(false)),
                data_dir: setup_data_dir,
                prefs_path: setup_prefs_path,
                app_url: setup_app_url.clone(),
                server: Arc::clone(&setup_server),
                tray_unload_item: unload_item,
                tray_update_item: update_item,
                update: UpdateCore::default(),
            });

            build_main_window(app.handle(), &setup_app_url)?;

            // Rust-side timer so checks keep running with the webview closed.
            tauri::async_runtime::spawn(update_timer(app.handle().clone(), interval_from_env()));

            let tray_icon = Image::from_bytes(include_bytes!("../icons/32x32.png"))?;
            let menu_app_url = setup_app_url.clone();
            let menu_mcp_url = setup_mcp_url.clone();

            TrayIconBuilder::with_id(TRAY_ID)
                .icon(tray_icon)
                .tooltip("cboard")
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
                    MENU_UPDATE => {
                        let app = app.clone();
                        tauri::async_runtime::spawn(async move {
                            let available = matches!(
                                app.state::<DesktopState>().update.status().last_result,
                                Some(UpdateResult::Available(_))
                            );
                            if available {
                                if let Err(e) = install_update(app.clone()).await {
                                    eprintln!("cboard-desktop: tray install failed: {e}");
                                }
                            } else {
                                shared_check(&app, true).await;
                            }
                        });
                    }
                    MENU_UNLOAD_UI => {
                        let state = app.state::<DesktopState>();
                        let next = state
                            .tray_unload_item
                            .is_checked()
                            .unwrap_or_else(|_| !state.unload_ui_on_close.load(Ordering::SeqCst));
                        state.unload_ui_on_close.store(next, Ordering::SeqCst);
                        let prefs = DesktopPrefs {
                            unload_ui_on_close: next,
                        };
                        if let Err(e) = save_desktop_prefs(&state.prefs_path, &prefs) {
                            eprintln!("cboard-desktop: failed to save desktop prefs: {e}");
                        }
                        let _ = app.emit(EVENT_PREFS_CHANGED, prefs);
                    }
                    MENU_QUIT => {
                        let state = app.state::<DesktopState>();
                        state.quitting.store(true, Ordering::SeqCst);
                        if let Ok(mut s) = state.server.lock() {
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
        .expect("failed to build cboard desktop app");

    app.run(move |app_handle, event| match event {
        RunEvent::ExitRequested { api, code, .. } => {
            if code.is_none() && !run_quitting.load(Ordering::SeqCst) {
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

#[cfg(test)]
mod tests {
    use super::{is_missing_release_error, should_use_low_memory};

    #[test]
    fn low_memory_transition_covers_minimized_and_hidden_states() {
        assert!(!should_use_low_memory(false, true));
        assert!(should_use_low_memory(true, true));
        assert!(should_use_low_memory(false, false));
        assert!(should_use_low_memory(true, false));
    }

    #[test]
    fn missing_release_error_matches_404_without_swallowing_signature_errors() {
        assert!(is_missing_release_error(
            "Could not fetch a valid release JSON from the remote: 404 Not Found"
        ));
        assert!(!is_missing_release_error(
            "signature verification failed: 404"
        ));
        assert!(!is_missing_release_error("TLS certificate error"));
    }
}
