//! How the app starts and ends on a desktop.

use crate::{
    assets::AppAssets,
    cli_tool,
    instance::{claim, Claim, Instance, SHOW_WAIT},
    lifecycle,
    model::Surface,
    prefs::{load_prefs, ThemePreference, GPUI_PREFS_FILE},
    restore::{self, Job, Outcome},
    runtime::{copy_for_damaged, resolve_config_dir, resolve_data_dir, CopyStatus, EmbeddedServer},
    shell_view::{register_keybindings, LaunchConfig},
    startup_error,
    tray::Tray,
    update::{self, SelfUpdate},
};
use cboard_core::seams::{Clock, SystemClock};
use cboard_release::RELEASE_URL;
use gpui_kit::{App, QuitMode};
use std::{
    path::PathBuf,
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::sync::mpsc;

/// How long a start waits for a cboard that is itself starting or quitting.
const INSTANCE_WAIT: Duration = Duration::from_secs(10);

/// INV: dropped in this order, so the next start finds the port and the database free.
struct Running {
    _server: EmbeddedServer,
    _instance: Option<Instance>,
}

/// The server is running already, or a copy is restored first.
enum Start<F> {
    Now((String, Option<CopyStatus>)),
    AfterRestore(Job, F),
}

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

/// Starts the app and returns when it has ended.
pub fn run() {
    // Not in the words of the `cboard` command, which is looked for by its answer.
    if std::env::args().nth(1).as_deref() == Some("--version") {
        println!("cboard-desktop {}", env!("CARGO_PKG_VERSION"));
        return;
    }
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

    let folder = data_dir.clone();
    let fail = |error: &str| -> ! {
        startup_error::show(error, &folder);
        std::process::exit(1);
    };
    let (request_tx, request_rx) = mpsc::unbounded_channel();
    let bench = cli.bench_zoom_steps.is_some();

    let embedded_server = cli.server_url.is_none();
    let mut instance = None;
    if embedded_server && !bench {
        // A benchmark run is its own app.
        let show = request_tx.clone();
        let on_show = move || lifecycle::show_for_launch(&show, SHOW_WAIT);
        match claim(&data_dir, INSTANCE_WAIT, on_show) {
            Ok(Claim::First(first)) => {
                // Only the first instance, so two processes never rotate one file.
                cboard_core::log::start(&data_dir.join("logs"), env!("CARGO_PKG_VERSION"));
                instance = Some(first);
            }
            Ok(Claim::Shown) => return,
            Err(e) => fail(&e),
        }
    }
    let request = instance
        .is_some()
        .then(|| restore::take_request(&data_dir, SystemClock.now()))
        .flatten();

    let running = Arc::new(Mutex::new(None));
    let theme = cli.theme.unwrap_or(initial_prefs.theme);
    let restore_dir = data_dir.clone();

    // Starts the server, unless one was named. A restore comes before this.
    let mut start_server = {
        let running = Arc::clone(&running);
        let data_dir = data_dir.clone();
        let port = cli.port;
        let external = cli.server_url.clone();
        move || -> Result<(String, Option<CopyStatus>), String> {
            if let Some(external) = &external {
                return Ok((external.clone(), None));
            }
            let server = EmbeddedServer::start(&data_dir, port)?;
            let started = (server.base_url.clone(), Some(server.copies.clone()));
            if let Ok(mut running) = running.lock() {
                *running = Some(Running {
                    _server: server,
                    _instance: instance.take(),
                });
            }
            Ok(started)
        }
    };
    let launch_config = move |(server_url, copies), restored| LaunchConfig {
        server_url,
        embedded_server,
        data_dir: embedded_server.then(|| data_dir.clone()),
        prefs_path: Some(prefs_path),
        initial_prefs,
        initial_project: cli.project,
        initial_surface: cli.surface,
        restore_surface: None,
        initial_theme_override: cli.theme,
        bench_zoom_steps: cli.bench_zoom_steps,
        bench_out: cli.bench_out,
        update_url: (!bench).then(|| RELEASE_URL.to_owned()),
        self_update: (!bench && embedded_server)
            .then(|| SelfUpdate::detect(&data_dir))
            .flatten(),
        cli_tool: (!bench && embedded_server)
            .then(cli_tool::Places::detect)
            .flatten(),
        copies,
        restored,
    };
    // Without a restore the server starts before the windowing system, as it did.
    let start = match request {
        Some(name) => Start::AfterRestore(Job::Asked(name), start_server),
        None => match start_server() {
            Ok(started) => Start::Now(started),
            Err(e) if bench => fail(&e),
            Err(e) => match copy_for_damaged(&restore_dir) {
                Some(copy) => Start::AfterRestore(Job::Offered(copy), start_server),
                None => fail(&e),
            },
        },
    };

    let stop = Arc::clone(&running);
    let app = gpui_kit::application()
        .with_assets(AppAssets)
        .with_quit_mode(QuitMode::Explicit);
    // Clicking the Dock icon on macOS.
    app.on_reopen(|cx| {
        lifecycle::show(cx);
    });
    app.run(move |cx| {
        gpui_kit::init(cx);
        register_keybindings(cx);
        cx.on_app_quit(move |cx| {
            lifecycle::before_exit(cx);
            drop(stop.lock().ok().and_then(|mut running| running.take()));
            // Last, so the database and the port are free for the new version.
            update::install_on_exit(cx);
            restore::restart_on_exit(cx);
            async {}
        })
        .detach();

        lifecycle::listen(request_rx, cx);
        let open = move |started, restored: Option<String>, cx: &mut App| {
            let tray = (embedded_server && !bench)
                .then(|| {
                    let actions = request_tx.clone();
                    Tray::new(move |action| {
                        let _ = actions.send(action.into());
                    })
                })
                .and_then(|tray| {
                    tray.map_err(|e| cboard_core::log_error!("cboard: no tray icon: {e}"))
                        .ok()
                });
            let tray_shown = move || tray.as_ref().is_some_and(Tray::is_shown);
            let config = launch_config(started, restored);
            lifecycle::start(config, true, tray_shown, cx);
        };
        match start {
            Start::Now(started) => open(started, None, cx),
            Start::AfterRestore(job, mut start_server) => {
                let offered = matches!(job, Job::Offered(_));
                let dir = restore_dir.clone();
                restore::run_behind_window(restore_dir, job, theme, cx, move |outcome, cx| {
                    let restored = match outcome {
                        Outcome::Restored(message) => Some(message),
                        // It is known not to start.
                        _ if offered => std::process::exit(1),
                        _ => None,
                    };
                    match start_server() {
                        Ok(started) => open(started, restored, cx),
                        Err(e) => {
                            startup_error::show(&e, &dir);
                            std::process::exit(1);
                        }
                    }
                });
            }
        }
    });

    drop(running.lock().ok().and_then(|mut running| running.take()));
}
