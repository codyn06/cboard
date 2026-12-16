#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use cboard_desktop_gpui::{
    assets::AppAssets,
    shell_view::{register_keybindings, CboardApp, LaunchConfig},
    theme::AppThemeMode,
};
use gpui_kit::{px, size, AppContext as _, Bounds, TaskExt as _, WindowBounds, WindowOptions};

fn parse_launch_config() -> LaunchConfig {
    let mut cfg = LaunchConfig::default();
    if let Ok(url) = std::env::var("CBOARD_SERVER_URL") {
        if !url.trim().is_empty() {
            cfg.server_url = url;
        }
    }
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--server-url" => {
                if let Some(v) = args.next() {
                    cfg.server_url = v;
                }
            }
            "--project" => {
                if let Some(v) = args.next() {
                    cfg.initial_project = Some(v);
                }
            }
            "--theme" => {
                if let Some(v) = args.next() {
                    if let Some(mode) = AppThemeMode::parse(&v) {
                        cfg.initial_theme = mode;
                    }
                }
            }
            "--bench-zoom" => {
                if let Some(v) = args.next() {
                    cfg.bench_zoom_steps = v.parse::<usize>().ok().filter(|&n| n > 0);
                }
            }
            "--bench-out" => {
                if let Some(v) = args.next() {
                    cfg.bench_out = Some(std::path::PathBuf::from(v));
                }
            }
            _ => {}
        }
    }
    cfg
}

fn main() {
    let config = parse_launch_config();
    gpui_kit::application()
        .with_assets(AppAssets)
        .run(move |cx| {
            gpui_kit::init(cx);
            register_keybindings(cx);

            let bounds = Bounds::centered(None, size(px(1280.0), px(820.0)), cx);
            let opts = WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                ..Default::default()
            };

            let cfg = config.clone();
            gpui_kit::open_window(opts, cx, move |window, cx| {
                window.set_window_title("cboard (GPUI Spike)");
                cx.new(|cx| CboardApp::new(cfg, true, window, cx))
            })
            .detach_and_log_err(cx);
        });
}
