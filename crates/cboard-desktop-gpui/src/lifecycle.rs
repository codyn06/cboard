//! When the app's window opens and closes, and when the app ends. The embedded server belongs to
//! the process, not to the window: closing the window keeps the app in the tray, so agents still
//! reach cboard over MCP, until the user quits it.

use crate::narrow::MIN_WINDOW;
#[cfg(not(any(target_os = "ios", target_os = "android")))]
use crate::tray::TrayAction;
use crate::{
    model::Surface,
    prefs::AppPrefs,
    restore,
    shell_view::{CboardApp, LaunchConfig},
    startup_error, update,
};
use gpui_kit::{
    component::TitleBar, px, size, AnyWindowHandle, App, AppContext as _, Bounds, ClipboardItem,
    Entity, Global, WindowBounds, WindowOptions,
};
use std::time::Duration;
use tokio::sync::mpsc;

/// Asked for from outside the window.
#[derive(Debug, Clone)]
pub enum Request {
    /// Bring the window to the front, or open it again.
    Show,
    /// The same for another launch of cboard, which is told whether that will happen.
    ShowForLaunch(std::sync::mpsc::Sender<bool>),
    CopyMcpUrl,
    Quit,
}

#[cfg(not(any(target_os = "ios", target_os = "android")))]
impl From<TrayAction> for Request {
    fn from(action: TrayAction) -> Self {
        match action {
            TrayAction::Open => Self::Show,
            TrayAction::CopyMcpUrl => Self::CopyMcpUrl,
            TrayAction::Quit => Self::Quit,
        }
    }
}

/// Where the user was when the window closed.
#[derive(Debug, Clone, PartialEq)]
pub struct Place {
    pub prefs: AppPrefs,
    pub project: Option<String>,
    pub surface: Surface,
}

struct Lifecycle {
    config: LaunchConfig,
    connect_live: bool,
    /// Whether a closed window could be opened again from the tray.
    tray_shown: Box<dyn Fn() -> bool>,
    window: Option<(AnyWindowHandle, Entity<CboardApp>)>,
    opening: bool,
    /// Set once the window closed to the tray.
    left_at: Option<Place>,
    /// The user asked to quit; the window may still be saving or asking about unsaved changes.
    quitting: bool,
    ended: bool,
}

impl Global for Lifecycle {}

/// Handles `requests` from now on, also while a copy is being restored before [`start`].
pub fn listen(mut requests: mpsc::UnboundedReceiver<Request>, cx: &mut App) {
    cx.spawn(async move |cx| {
        while let Some(request) = requests.recv().await {
            cx.update(|cx| handle(request, cx));
        }
    })
    .detach();
}

/// Opens the window. `connect_live` is false in tests.
pub fn start(
    config: LaunchConfig,
    connect_live: bool,
    tray_shown: impl Fn() -> bool + 'static,
    cx: &mut App,
) {
    cx.set_global(Lifecycle {
        config,
        connect_live,
        tray_shown: Box::new(tray_shown),
        window: None,
        opening: false,
        left_at: None,
        quitting: false,
        ended: false,
    });
    cx.on_window_closed(|cx, _| window_closed(cx)).detach();
    show(cx);
}

fn handle(request: Request, cx: &mut App) {
    match request {
        Request::Show => {
            show(cx);
        }
        Request::ShowForLaunch(reply) => {
            let _ = reply.send(show(cx));
        }
        Request::CopyMcpUrl => {
            let url = mcp_url(&cx.global::<Lifecycle>().config.server_url);
            cx.write_to_clipboard(ClipboardItem::new_string(url));
        }
        Request::Quit => quit(cx),
    }
}

pub fn mcp_url(server_url: &str) -> String {
    format!("{}/mcp", server_url.trim_end_matches('/'))
}

/// Whether closing the window can leave the app in the tray.
pub fn tray_shown(cx: &App) -> bool {
    cx.try_global::<Lifecycle>()
        .is_some_and(|l| (l.tray_shown)())
}

/// Asks the running app to show its window, from another thread. False when it is starting or
/// quitting, or does not answer within `wait`.
pub fn show_for_launch(requests: &mpsc::UnboundedSender<Request>, wait: Duration) -> bool {
    let (reply, shown) = std::sync::mpsc::channel();
    requests.send(Request::ShowForLaunch(reply)).is_ok()
        && shown.recv_timeout(wait).unwrap_or(false)
}

/// Brings the window to the front, or opens it where the user left it. False when the app or its
/// window is going away, so the window will not stay.
pub fn show(cx: &mut App) -> bool {
    if !cx.has_global::<Lifecycle>() {
        return restore::show(cx);
    }
    let life = cx.global_mut::<Lifecycle>();
    let quitting = life.quitting;
    if let Some((window, app)) = life.window.clone() {
        let _ = window.update(cx, |_, window, _| window.activate_window());
        return !quitting && !app.read(cx).is_closing();
    }
    if life.opening || life.ended {
        return life.opening && !quitting;
    }
    life.opening = true;
    let connect_live = life.connect_live;
    let config = match life.left_at.clone() {
        Some(place) => reopen_config(&life.config, place),
        None => life.config.clone(),
    };
    let options = window_options(&config, cx);
    let window = gpui_kit::open_window(options, cx, move |window, cx| {
        window.set_window_title("cboard");
        cx.new(|cx| CboardApp::new(config, connect_live, window, cx))
    });
    cx.spawn(async move |cx| {
        let opened = window.await;
        cx.update(|cx| match opened {
            Ok(window) => {
                let life = cx.global_mut::<Lifecycle>();
                life.opening = false;
                life.window = Some(window);
                if life.quitting {
                    quit(cx);
                }
            }
            Err(e) => open_failed(&e.to_string(), cx),
        });
    })
    .detach();
    true
}

fn open_failed(error: &str, cx: &mut App) {
    let life = cx.global_mut::<Lifecycle>();
    life.opening = false;
    let data_dir = life.config.data_dir.clone().unwrap_or_default();
    // In the tray already: the server goes on, and opening can be tried again.
    let stay = life.left_at.is_some() && !life.quitting;
    startup_error::show(&format!("cannot open a window: {error}"), &data_dir);
    if !stay {
        end(cx);
    }
}

/// The launch config that brings a window back to `place`.
fn reopen_config(first: &LaunchConfig, place: Place) -> LaunchConfig {
    let mut config = first.clone();
    // Said once, in the first window.
    config.restored = None;
    config.initial_prefs = place.prefs;
    config.initial_project = None;
    if place.project.is_some() {
        // Restored like at a start, so a project that was archived or deleted since stays closed.
        config.initial_prefs.last_active_project = place.project;
        config.initial_surface = None;
        config.restore_surface = Some(place.surface);
    } else {
        config.initial_surface = Some(place.surface);
    }
    config
}

fn window_options(config: &LaunchConfig, cx: &App) -> WindowOptions {
    let (width, height) = config.initial_prefs.window_size();
    let bounds = Bounds::centered(None, size(px(width), px(height)), cx);
    let mut options = WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(bounds)),
        // Linux finds the window's icon by this: the installer's desktop file is cboard.desktop.
        app_id: Some("cboard".to_owned()),
        window_min_size: Some(size(px(MIN_WINDOW.0), px(MIN_WINDOW.1))),
        ..TitleBar::window_options()
    };
    // Benchmark without taking focus or measuring the inactive-window 30 Hz cap.
    if config.bench_zoom_steps.is_some() {
        options.focus = false;
        options.inactive_frame_interval = None;
    }
    options
}

fn window_closed(cx: &mut App) {
    if !cx.windows().is_empty() {
        return;
    }
    let place = cx
        .global_mut::<Lifecycle>()
        .window
        .take()
        .map(|(_, app)| app.read(cx).place());
    let life = cx.global_mut::<Lifecycle>();
    let stay = !life.quitting
        && life.config.embedded_server
        && place.as_ref().is_some_and(|p| p.prefs.close_to_tray)
        && (life.tray_shown)();
    if stay {
        life.left_at = place;
    } else {
        end(cx);
    }
}

/// Ends the app. A window with unsaved changes saves them first, and asks when it cannot.
pub fn quit(cx: &mut App) {
    let Some(life) = cx.try_global::<Lifecycle>() else {
        return;
    };
    let window = life.window.clone();
    let opening = life.opening;
    cx.global_mut::<Lifecycle>().quitting = true;
    let Some((window, app)) = window else {
        if !opening {
            end(cx);
        }
        return;
    };
    let asked = window.update(cx, |_, window, cx| {
        if app.update(cx, |app, cx| app.request_close(window, cx)) {
            window.remove_window();
        } else {
            // It may have to ask, and the window can be behind others or minimized.
            window.activate_window();
        }
    });
    if asked.is_err() {
        end(cx);
    }
}

/// The user chose to keep the window open.
pub fn quit_cancelled(cx: &mut App) {
    if cx.has_global::<Lifecycle>() {
        cx.global_mut::<Lifecycle>().quitting = false;
    }
    update::restart_cancelled(cx);
    restore::cancelled(cx);
}

fn end(cx: &mut App) {
    cx.global_mut::<Lifecycle>().ended = true;
    // Only here: the system ending the app is not the user asking to restart.
    update::restart_confirmed(cx);
    restore::confirmed(cx);
    cx.quit();
}

/// Runs last, before the embedded server stops. The window is still there only when the system
/// ends the app (signing out, or an installer replacing it), so this saves what is typed.
pub fn before_exit(cx: &mut App) {
    if !cx.has_global::<Lifecycle>() {
        return;
    }
    let life = cx.global_mut::<Lifecycle>();
    life.ended = true;
    // Takes the icon away.
    life.tray_shown = Box::new(|| false);
    if let Some((_, app)) = life.window.take() {
        app.update(cx, |app, cx| app.save_before_exit(cx));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        model::ProjectEntry,
        shell_view::{register_keybindings, Quit},
    };
    use gpui_kit::TestAppContext;
    use std::{cell::Cell, rc::Rc};

    struct Running {
        requests: mpsc::UnboundedSender<Request>,
        tray: Rc<Cell<bool>>,
    }

    impl Running {
        fn ask(&self, cx: &mut TestAppContext, request: Request) {
            self.requests.send(request).unwrap();
            cx.run_until_parked();
        }
    }

    fn run(cx: &mut TestAppContext, config: LaunchConfig) -> Running {
        let (requests, rx) = mpsc::unbounded_channel();
        let tray = Rc::new(Cell::new(true));
        let shown = Rc::clone(&tray);
        cx.update(|cx| {
            gpui_kit::init(cx);
            register_keybindings(cx);
            listen(rx, cx);
            start(config, false, move || shown.get(), cx);
        });
        cx.run_until_parked();
        Running { requests, tray }
    }

    #[gpui_kit::test]
    fn the_window_has_a_smallest_size(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        let options = cx.update(|cx| window_options(&LaunchConfig::default(), cx));
        assert_eq!(options.window_min_size, Some(size(px(360.0), px(360.0))));
    }

    fn embedded() -> LaunchConfig {
        LaunchConfig {
            embedded_server: true,
            server_url: "http://127.0.0.1:4100/".into(),
            ..LaunchConfig::default()
        }
    }

    fn app(cx: &TestAppContext) -> Option<Entity<CboardApp>> {
        cx.read(|cx| {
            let window = cx.global::<Lifecycle>().window.as_ref();
            window.map(|(_, app)| app.clone())
        })
    }

    fn close(cx: &mut TestAppContext) {
        let (window, app) = cx.read(|cx| cx.global::<Lifecycle>().window.clone().unwrap());
        cx.update_window(window, |_, window, cx| {
            if app.update(cx, |app, cx| app.request_close(window, cx)) {
                window.remove_window();
            }
        })
        .unwrap();
        drop(app);
        cx.run_until_parked();
    }

    fn ended(cx: &TestAppContext) -> bool {
        cx.read(|cx| cx.global::<Lifecycle>().ended)
    }

    #[gpui_kit::test]
    fn closing_goes_to_the_tray_and_opening_comes_back(cx: &mut TestAppContext) {
        let running = run(cx, embedded());
        for _ in 0..2 {
            let first = app(cx).expect("a window").downgrade();
            close(cx);
            assert!(app(cx).is_none() && cx.windows().is_empty());
            assert!(!ended(cx));
            assert!(first.upgrade().is_none(), "the closed window leaks its app");
            running.ask(cx, Request::Show);
            assert_eq!(cx.windows().len(), 1);
        }
        // With the window open, showing it opens no second one.
        running.ask(cx, Request::Show);
        assert_eq!(cx.windows().len(), 1);
        running.ask(cx, Request::Quit);
        assert!(ended(cx) && cx.windows().is_empty());
    }

    #[gpui_kit::test]
    fn quitting_from_the_tray_without_a_window_ends_the_app(cx: &mut TestAppContext) {
        let running = run(cx, embedded());
        close(cx);
        running.ask(cx, Request::Quit);
        assert!(ended(cx));
        // A late click does not open a window in an app that is ending.
        running.ask(cx, Request::Show);
        assert!(cx.windows().is_empty());
    }

    #[gpui_kit::test]
    fn another_launch_is_told_whether_the_window_will_show(cx: &mut TestAppContext) {
        let running = run(cx, embedded());
        let launch = |cx: &mut TestAppContext| {
            let (reply, shown) = std::sync::mpsc::channel();
            running.ask(cx, Request::ShowForLaunch(reply));
            shown.try_recv().unwrap()
        };
        assert!(launch(cx), "the window is open");
        close(cx);
        assert!(launch(cx), "from the tray");
        assert_eq!(cx.windows().len(), 1);
        // Quitting, but still saving or asking.
        cx.update(|cx| cx.global_mut::<Lifecycle>().quitting = true);
        assert!(!launch(cx));
        cx.update(quit_cancelled);
        assert!(launch(cx), "the user kept it open");
        running.ask(cx, Request::Quit);
        assert!(!launch(cx), "the app is ending");
        assert!(cx.windows().is_empty());
    }

    #[gpui_kit::test]
    fn closing_quits_when_the_setting_is_off(cx: &mut TestAppContext) {
        let _running = run(cx, embedded());
        app(cx)
            .unwrap()
            .update(cx, |app, cx| app.set_close_to_tray(false, cx));
        close(cx);
        assert!(ended(cx));
    }

    #[gpui_kit::test]
    fn closing_quits_without_a_tray(cx: &mut TestAppContext) {
        let running = run(cx, embedded());
        running.tray.set(false);
        close(cx);
        assert!(ended(cx));
    }

    #[gpui_kit::test]
    fn closing_quits_when_the_server_is_not_ours(cx: &mut TestAppContext) {
        let _running = run(cx, LaunchConfig::default());
        close(cx);
        assert!(ended(cx));
    }

    #[gpui_kit::test]
    fn the_shortcut_quits_with_the_window_open(cx: &mut TestAppContext) {
        let _running = run(cx, embedded());
        let (window, _) = cx.read(|cx| cx.global::<Lifecycle>().window.clone().unwrap());
        cx.dispatch_action(window, Quit);
        cx.run_until_parked();
        assert!(ended(cx));
    }

    #[gpui_kit::test]
    fn a_restore_restarts_only_when_the_app_really_ends(cx: &mut TestAppContext) {
        let _running = run(cx, embedded());
        let dir = std::path::PathBuf::from("data");
        cx.update(|cx| restore::ask(dir.clone(), "a copy".into(), cx));
        cx.run_until_parked();
        assert!(ended(cx) && cx.windows().is_empty(), "the app quits");
        let asked = cx.update(restore::take_confirmed);
        assert_eq!(asked, Some((dir, "a copy".to_owned())));
        assert_eq!(cx.update(restore::take_confirmed), None);
    }

    #[gpui_kit::test]
    fn a_restore_is_dropped_when_the_user_keeps_the_app_open(cx: &mut TestAppContext) {
        let _running = run(cx, embedded());
        cx.update(|cx| {
            restore::ask("data".into(), "a copy".into(), cx);
            quit_cancelled(cx);
            assert_eq!(restore::pending(cx), None);
            assert_eq!(restore::take_confirmed(cx), None);
        });
    }

    #[gpui_kit::test]
    fn copying_the_mcp_url_works_without_a_window(cx: &mut TestAppContext) {
        let running = run(cx, embedded());
        close(cx);
        running.ask(cx, Request::CopyMcpUrl);
        let copied = cx.read_from_clipboard().and_then(|c| c.text());
        assert_eq!(copied.as_deref(), Some("http://127.0.0.1:4100/mcp"));
    }

    #[gpui_kit::test]
    fn a_reopened_window_remembers_the_place_it_was_closed_at(cx: &mut TestAppContext) {
        let running = run(cx, embedded());
        app(cx).unwrap().update(cx, |app, cx| {
            let project = ProjectEntry {
                id: "p1".into(),
                title: "One".into(),
                ..ProjectEntry::default()
            };
            app.seed_for_test(vec![project], Some("p1".into()), None, cx);
            app.switch_surface(Surface::Graph, None, cx);
        });
        close(cx);
        let config = cx.read(|cx| {
            let life = cx.global::<Lifecycle>();
            reopen_config(&life.config, life.left_at.clone().unwrap())
        });
        assert_eq!(
            config.initial_prefs.last_active_project.as_deref(),
            Some("p1")
        );
        assert_eq!(config.restore_surface, Some(Surface::Graph));

        // Closed on Home or Settings, it comes back there and opens no project.
        running.ask(cx, Request::Show);
        app(cx).unwrap().update(cx, |app, cx| {
            app.switch_surface(Surface::Settings, None, cx);
        });
        close(cx);
        running.ask(cx, Request::Show);
        assert_eq!(
            app(cx)
                .unwrap()
                .read_with(cx, |app, _| app.current_surface()),
            Surface::Settings
        );
    }
}
