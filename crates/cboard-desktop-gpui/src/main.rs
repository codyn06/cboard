#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

#[path = "../../cboard-desktop/src/startup_error.rs"]
mod startup_error;

use cboard_desktop_gpui::{
    assets::AppAssets,
    model::Surface,
    prefs::{load_prefs, ThemePreference, GPUI_PREFS_FILE},
    runtime::{resolve_config_dir, resolve_data_dir, EmbeddedServer},
    shell_view::{register_keybindings, CboardApp, LaunchConfig},
};
use gpui_kit::{
    component::TitleBar, px, size, AppContext as _, Bounds, TaskExt as _, WindowBounds,
    WindowOptions,
};
use std::{
    path::PathBuf,
    sync::{Arc, Mutex},
};

struct CliArgs {
    server_url: Option<String>,
    data_dir: Option<PathBuf>,
    port: Option<u16>,
    project: Option<String>,
    surface: Option<Surface>,
    theme: Option<ThemePreference>,
    bench_zoom_steps: Option<usize>,
    bench_out: Option<PathBuf>,
}

fn parse_cli_args() -> CliArgs {
    let mut cli = CliArgs {
        server_url: std::env::var("CBOARD_SERVER_URL")
            .ok()
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty()),
        data_dir: None,
        port: None,
        project: None,
        surface: None,
        theme: None,
        bench_zoom_steps: None,
        bench_out: None,
    };

    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--server-url" => {
                if let Some(v) = args.next() {
                    let trimmed = v.trim();
                    if !trimmed.is_empty() {
                        cli.server_url = Some(trimmed.to_owned());
                    }
                }
            }
            "--data-dir" => {
                if let Some(v) = args.next() {
                    cli.data_dir = Some(PathBuf::from(v));
                }
            }
            "--port" => {
                if let Some(v) = args.next() {
                    cli.port = v.parse::<u16>().ok();
                }
            }
            "--project" => {
                if let Some(v) = args.next() {
                    cli.project = Some(v);
                }
            }
            "--surface" => {
                if let Some(v) = args.next() {
                    cli.surface = Surface::parse(&v);
                }
            }
            "--theme" => {
                if let Some(v) = args.next() {
                    cli.theme = ThemePreference::parse(&v);
                }
            }
            "--bench-zoom" => {
                if let Some(v) = args.next() {
                    cli.bench_zoom_steps = v.parse::<usize>().ok().filter(|&n| n > 0);
                }
            }
            "--bench-out" => {
                if let Some(v) = args.next() {
                    cli.bench_out = Some(PathBuf::from(v));
                }
            }
            _ => {}
        }
    }
    cli
}

fn main() {
    let cli = parse_cli_args();
    let custom_data_dir = cli.data_dir.is_some()
        || std::env::var_os("CBOARD_DATA_DIR").is_some_and(|v| !v.is_empty());
    let data_dir = cli.data_dir.unwrap_or_else(resolve_data_dir);
    let prefs_dir = if custom_data_dir {
        data_dir.clone()
    } else {
        resolve_config_dir()
    };
    let prefs_path = prefs_dir.join(GPUI_PREFS_FILE);
    let initial_prefs = load_prefs(&prefs_path);

    let (embedded, server_url, embedded_flag, active_data_dir) = match cli.server_url {
        Some(external) => (None, external, false, None),
        None => match EmbeddedServer::start(&data_dir, cli.port) {
            Ok(srv) => {
                let url = srv.base_url.clone();
                let dir = srv.data_dir.clone();
                (Some(srv), url, true, Some(dir))
            }
            Err(e) => {
                startup_error::show(&e, &data_dir);
                std::process::exit(1);
            }
        },
    };

    let server_guard: Arc<Mutex<Option<EmbeddedServer>>> = Arc::new(Mutex::new(embedded));
    let (win_w, win_h) = initial_prefs.window_size();

    let launch_cfg = LaunchConfig {
        server_url,
        embedded_server: embedded_flag,
        data_dir: active_data_dir,
        prefs_path: Some(prefs_path),
        initial_prefs,
        initial_project: cli.project,
        initial_surface: cli.surface,
        initial_theme_override: cli.theme,
        bench_zoom_steps: cli.bench_zoom_steps,
        bench_out: cli.bench_out,
    };

    let quit_server = Arc::clone(&server_guard);
    gpui_kit::application()
        .with_assets(AppAssets)
        .run(move |cx| {
            gpui_kit::init(cx);
            register_keybindings(cx);

            cx.on_window_closed(|cx, _| {
                if cx.windows().is_empty() {
                    cx.quit();
                }
            })
            .detach();

            let quit_srv = Arc::clone(&quit_server);
            cx.on_app_quit(move |_| {
                let srv = quit_srv.lock().ok().and_then(|mut g| g.take());
                async move {
                    if let Some(mut s) = srv {
                        s.shutdown();
                    }
                }
            })
            .detach();

            let bounds = Bounds::centered(None, size(px(win_w), px(win_h)), cx);
            let mut opts = WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                // Linux finds the window's icon by this: the installer's desktop file is cboard.desktop.
                app_id: Some("cboard".to_owned()),
                ..TitleBar::window_options()
            };

            // Benchmark without taking focus or measuring the inactive-window 30 Hz cap.
            if launch_cfg.bench_zoom_steps.is_some() {
                opts.focus = false;
                opts.inactive_frame_interval = None;
            }
            let cfg = launch_cfg.clone();
            gpui_kit::open_window(opts, cx, move |window, cx| {
                window.set_window_title("cboard");
                cx.new(|cx| CboardApp::new(cfg, true, window, cx))
            })
            .detach_and_log_err(cx);
        });

    if let Ok(mut guard) = server_guard.lock() {
        if let Some(mut s) = guard.take() {
            s.shutdown();
        }
    };
}
