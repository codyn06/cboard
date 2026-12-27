//! Whether a newer cboard has been released: asked at start and once a day, or on demand.
//! One [`Updater`] serves the app, so it keeps its answer while the window is closed to the tray.

use cboard_release::{fetch_latest, is_older};
use gpui_kit::{
    assets::IconName as AssetIcon,
    component::{
        button::{Button, ButtonVariants as _},
        Icon, Sizable as _,
    },
    AnyElement, App, AppContext as _, Context, Entity, Global, IntoElement as _,
};
use std::time::Duration;

pub const DOWNLOAD_URL: &str = "https://codyn06.github.io/cboard/";
pub const RELEASE_NOTES_URL: &str = "https://github.com/codyn06/cboard/releases";

const INSTALLED: &str = env!("CARGO_PKG_VERSION");
const CHECK_EVERY: Duration = Duration::from_secs(24 * 60 * 60);
const FETCH_TIMEOUT: Duration = Duration::from_secs(10);

/// The newer release, if there is one. A check that fails leaves it as it was.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum UpdateState {
    #[default]
    Idle,
    Available {
        version: String,
    },
}

/// What Settings says about the last check.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum CheckStatus {
    #[default]
    NotYet,
    Checking,
    UpToDate,
    Found,
    /// Only a check the user asked for reports this.
    Failed,
}

pub struct Updater {
    url: Option<String>,
    auto: bool,
    state: UpdateState,
    status: CheckStatus,
    in_flight: bool,
    /// "Check now" is waiting for the answer.
    asked: bool,
}

struct Shared(Entity<Updater>);

impl Global for Shared {}

impl Updater {
    /// The app's updater, made by the first window. `url` None never asks.
    pub(crate) fn shared(url: Option<String>, auto: bool, cx: &mut App) -> Entity<Self> {
        if let Some(Shared(updater)) = cx.try_global::<Shared>() {
            let updater = updater.clone();
            updater.update(cx, |this, cx| this.set_auto(auto, cx));
            return updater;
        }
        let updater = cx.new(|cx| {
            let mut this = Self {
                url,
                auto,
                state: UpdateState::default(),
                status: CheckStatus::default(),
                in_flight: false,
                asked: false,
            };
            this.check_if_auto(cx);
            cx.spawn(async move |this, cx| loop {
                cx.background_executor().timer(CHECK_EVERY).await;
                if this.update(cx, Self::check_if_auto).is_err() {
                    break;
                }
            })
            .detach();
            this
        });
        cx.set_global(Shared(updater.clone()));
        updater
    }

    pub fn state(&self) -> &UpdateState {
        &self.state
    }

    pub fn status(&self) -> CheckStatus {
        self.status
    }

    /// Whether a request is waiting for its answer.
    pub fn is_busy(&self) -> bool {
        self.in_flight
    }

    pub(crate) fn status_line(&self) -> String {
        let result = match (self.status, &self.state) {
            (CheckStatus::NotYet, _) => return format!("Version {INSTALLED}"),
            (CheckStatus::Checking, _) => "Checking…".to_owned(),
            (CheckStatus::Failed, _) => "Could not check".to_owned(),
            (CheckStatus::Found, UpdateState::Available { version }) => {
                format!("New version {version}")
            }
            (CheckStatus::UpToDate | CheckStatus::Found, _) => "Up to date".to_owned(),
        };
        format!("Version {INSTALLED} · {result}")
    }

    /// Switching the automatic check on asks straight away.
    pub(crate) fn set_auto(&mut self, auto: bool, cx: &mut Context<Self>) {
        if self.auto != auto {
            self.auto = auto;
            self.check_if_auto(cx);
        }
    }

    pub fn check_now(&mut self, cx: &mut Context<Self>) {
        self.status = CheckStatus::Checking;
        self.asked = true;
        self.check(cx);
        cx.notify();
    }

    fn check_if_auto(&mut self, cx: &mut Context<Self>) {
        if self.auto && self.url.is_some() {
            self.check(cx);
        }
    }

    fn check(&mut self, cx: &mut Context<Self>) {
        if self.in_flight {
            return;
        }
        let Some(url) = self.url.clone() else {
            self.finish(None, cx);
            return;
        };
        self.in_flight = true;
        let (answer, latest) = tokio::sync::oneshot::channel();
        // A thread of its own: GPUI's executor cannot drive reqwest, and this is once a day.
        std::thread::spawn(move || {
            let runtime = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build();
            let latest = runtime.ok().and_then(|runtime| {
                runtime.block_on(async {
                    fetch_latest(&reqwest::Client::new(), &url, FETCH_TIMEOUT).await
                })
            });
            let _ = answer.send(latest);
        });
        cx.spawn(async move |this, cx| {
            let latest = latest.await.ok().flatten();
            let _ = this.update(cx, |this, cx| this.finish(latest, cx));
        })
        .detach();
    }

    fn finish(&mut self, latest: Option<String>, cx: &mut Context<Self>) {
        self.in_flight = false;
        let asked = std::mem::take(&mut self.asked);
        match latest {
            Some(version) if is_older(INSTALLED, &version) => {
                self.state = UpdateState::Available { version };
                self.status = CheckStatus::Found;
            }
            Some(_) => {
                self.state = UpdateState::Idle;
                self.status = CheckStatus::UpToDate;
            }
            None if asked => self.status = CheckStatus::Failed,
            None => {}
        }
        cx.notify();
    }

    /// The top bar's button, when there is a newer release.
    pub(crate) fn button(&self, narrow: bool) -> Option<AnyElement> {
        let UpdateState::Available { version } = &self.state else {
            return None;
        };
        let label = if narrow {
            version.clone()
        } else {
            format!("Update {version}")
        };
        Some(
            Button::new("update-btn")
                .primary()
                .small()
                .icon(Icon::new(AssetIcon::Download))
                .label(label)
                .accessibility_label(format!("Update to {version}"))
                .tooltip("Open the download page")
                .on_click(|_, _, cx| cx.open_url(DOWNLOAD_URL))
                .into_any_element(),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        lifecycle,
        model::{ProjectEntry, Surface},
        prefs::{load_prefs, save_prefs, AppPrefs, GPUI_PREFS_FILE},
        shell_view::{register_keybindings, CboardApp, LaunchConfig},
    };
    use gpui_kit::{base::Root, px, size, test::TestWindowExt, TestAppContext, WindowHandle};
    use std::{
        io::{Read, Write},
        net::TcpListener,
        sync::{Arc, Mutex},
        time::{Duration, Instant},
    };

    const DAY: Duration = Duration::from_secs(24 * 60 * 60);

    /// A stand-in for GitHub's `releases/latest`.
    struct Releases {
        url: String,
        reply: Arc<Mutex<(u16, String)>>,
        hits: Arc<Mutex<usize>>,
    }

    impl Releases {
        fn serving(tag: &str) -> Self {
            let listener = TcpListener::bind("127.0.0.1:0").unwrap();
            let url = format!("http://{}/latest", listener.local_addr().unwrap());
            let reply = Arc::new(Mutex::new((200, String::new())));
            let hits = Arc::new(Mutex::new(0));
            let (answer, count) = (Arc::clone(&reply), Arc::clone(&hits));
            std::thread::spawn(move || {
                for stream in listener.incoming() {
                    let Ok(mut stream) = stream else { break };
                    let mut request = Vec::new();
                    let mut buf = [0; 1024];
                    while !request.windows(4).any(|w| w == b"\r\n\r\n") {
                        match stream.read(&mut buf) {
                            Ok(0) | Err(_) => break,
                            Ok(n) => request.extend_from_slice(&buf[..n]),
                        }
                    }
                    *count.lock().unwrap() += 1;
                    let (status, body) = answer.lock().unwrap().clone();
                    let _ = write!(
                        stream,
                        "HTTP/1.1 {status} X\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                        body.len()
                    );
                }
            });
            let releases = Self { url, reply, hits };
            releases.publish(tag);
            releases
        }

        fn publish(&self, tag: &str) {
            self.answer(200, &format!(r#"{{"tag_name":"{tag}"}}"#));
        }

        fn answer(&self, status: u16, body: &str) {
            *self.reply.lock().unwrap() = (status, body.to_owned());
        }

        fn hits(&self) -> usize {
            *self.hits.lock().unwrap()
        }
    }

    fn init(cx: &mut TestAppContext) {
        // The request runs on a thread the test executor does not drive.
        cx.executor().allow_parking();
        cx.update(|cx| {
            gpui_kit::init(cx);
            register_keybindings(cx);
        });
    }

    fn mount_at(
        cx: &mut TestAppContext,
        width: f32,
        config: LaunchConfig,
    ) -> (WindowHandle<Root>, Entity<CboardApp>) {
        init(cx);
        let mut app = None;
        let window = cx.open_window(size(px(width), px(820.0)), |window, cx| {
            let view = cx.new(|cx| CboardApp::new(config, false, window, cx));
            app = Some(view.clone());
            Root::new(view, window, cx)
        });
        cx.run_until_parked();
        (window, app.unwrap())
    }

    fn mount(cx: &mut TestAppContext, url: &str) -> (WindowHandle<Root>, Entity<CboardApp>) {
        mount_at(cx, 1280.0, asking(url))
    }

    fn asking(url: &str) -> LaunchConfig {
        LaunchConfig {
            server_url: "http://127.0.0.1:1".into(),
            update_url: Some(url.to_owned()),
            ..LaunchConfig::default()
        }
    }

    fn updater(cx: &TestAppContext, app: &Entity<CboardApp>) -> Entity<Updater> {
        app.read_with(cx, |app, _| app.updater().clone())
    }

    fn wait_until(cx: &mut TestAppContext, what: &str, mut done: impl FnMut(&mut App) -> bool) {
        let deadline = Instant::now() + Duration::from_secs(20);
        loop {
            cx.run_until_parked();
            if cx.update(&mut done) {
                return;
            }
            assert!(Instant::now() < deadline, "timed out waiting for: {what}");
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    /// Waits for the server to have been asked `hits` times and the answer to be taken in.
    fn answered(cx: &mut TestAppContext, up: &Entity<Updater>, releases: &Releases, hits: usize) {
        wait_until(cx, "the answer", |cx| {
            releases.hits() == hits && !up.read(cx).is_busy()
        });
    }

    fn state(cx: &TestAppContext, up: &Entity<Updater>) -> (UpdateState, CheckStatus) {
        up.read_with(cx, |up, _| (up.state().clone(), up.status()))
    }

    fn available(version: &str) -> UpdateState {
        UpdateState::Available {
            version: version.to_owned(),
        }
    }

    #[gpui_kit::test]
    fn the_app_asks_at_start_and_offers_only_a_newer_release(cx: &mut TestAppContext) {
        let releases = Releases::serving("v999.0.0");
        let (_, app) = mount(cx, &releases.url);
        let up = updater(cx, &app);
        answered(cx, &up, &releases, 1);
        assert_eq!(state(cx, &up).0, available("999.0.0"));

        let installed = format!("v{}", env!("CARGO_PKG_VERSION"));
        for (hits, tag) in [installed.as_str(), "v0.0.1", "v999.0.0-rc.1"]
            .into_iter()
            .enumerate()
        {
            releases.publish("v999.0.0");
            up.update(cx, |up, cx| up.check_now(cx));
            answered(cx, &up, &releases, 2 * hits + 2);
            releases.publish(tag);
            up.update(cx, |up, cx| up.check_now(cx));
            assert_eq!(state(cx, &up).1, CheckStatus::Checking, "{tag}");
            answered(cx, &up, &releases, 2 * hits + 3);
            let got = state(cx, &up);
            if tag.contains('-') {
                // Not a release the app knows how to read, so the last one found stands.
                assert_eq!(got, (available("999.0.0"), CheckStatus::Failed), "{tag}");
            } else {
                assert_eq!(got, (UpdateState::Idle, CheckStatus::UpToDate), "{tag}");
            }
        }
    }

    #[gpui_kit::test]
    fn it_asks_again_a_day_later_while_it_runs(cx: &mut TestAppContext) {
        let releases = Releases::serving("v0.0.1");
        let (_, app) = mount(cx, &releases.url);
        let up = updater(cx, &app);
        answered(cx, &up, &releases, 1);

        releases.publish("v999.0.0");
        cx.executor().advance_clock(DAY / 2);
        cx.run_until_parked();
        assert!(!up.read_with(cx, |up, _| up.is_busy()));
        cx.executor().advance_clock(DAY / 2);
        answered(cx, &up, &releases, 2);
        assert_eq!(state(cx, &up).0, available("999.0.0"));
    }

    #[gpui_kit::test]
    fn a_failed_automatic_check_says_nothing_and_check_now_says_it_could_not(
        cx: &mut TestAppContext,
    ) {
        let releases = Releases::serving("v999.0.0");
        releases.answer(403, r#"{"message":"rate limited"}"#);
        let (_, app) = mount(cx, &releases.url);
        let up = updater(cx, &app);
        answered(cx, &up, &releases, 1);
        assert_eq!(state(cx, &up), (UpdateState::Idle, CheckStatus::NotYet));

        up.update(cx, |up, cx| up.check_now(cx));
        answered(cx, &up, &releases, 2);
        assert_eq!(state(cx, &up), (UpdateState::Idle, CheckStatus::Failed));
    }

    #[gpui_kit::test]
    fn offline_is_silent(cx: &mut TestAppContext) {
        let (_, app) = mount(cx, "http://127.0.0.1:1/latest");
        let up = updater(cx, &app);
        wait_until(cx, "the refusal", |cx| !up.read(cx).is_busy());
        assert_eq!(state(cx, &up), (UpdateState::Idle, CheckStatus::NotYet));
        up.update(cx, |up, cx| up.check_now(cx));
        wait_until(cx, "the refusal", |cx| !up.read(cx).is_busy());
        assert_eq!(state(cx, &up), (UpdateState::Idle, CheckStatus::Failed));
    }

    #[gpui_kit::test]
    fn switched_off_nothing_is_asked_until_check_now(cx: &mut TestAppContext) {
        let releases = Releases::serving("v999.0.0");
        let config = LaunchConfig {
            initial_prefs: AppPrefs {
                check_for_updates: false,
                ..AppPrefs::default()
            },
            ..asking(&releases.url)
        };
        let (_, app) = mount_at(cx, 1280.0, config);
        let up = updater(cx, &app);
        for _ in 0..3 {
            assert!(!up.read_with(cx, |up, _| up.is_busy()));
            cx.executor().advance_clock(DAY);
            cx.run_until_parked();
        }
        assert_eq!(releases.hits(), 0);

        up.update(cx, |up, cx| up.check_now(cx));
        answered(cx, &up, &releases, 1);
        assert_eq!(state(cx, &up).0, available("999.0.0"));
    }

    #[gpui_kit::test]
    fn the_button_shows_the_new_version_and_opens_the_download_page(cx: &mut TestAppContext) {
        let releases = Releases::serving("v999.0.0");
        let (window, app) = mount(cx, &releases.url);
        answered(cx, &updater(cx, &app), &releases, 1);
        cx.update_window(window.into(), |_, window, cx| {
            window.render_frame(cx);
            let button = window.find("update-btn");
            assert_eq!(button.label(), Some("Update to 999.0.0"));
            window.click("update-btn", cx);
        })
        .unwrap();
        assert_eq!(cx.opened_url().as_deref(), Some(DOWNLOAD_URL));
        assert!(app.read_with(cx, |app, _| app.active_modal().is_none()));
    }

    #[gpui_kit::test]
    fn no_button_without_a_newer_release(cx: &mut TestAppContext) {
        let releases = Releases::serving("v0.0.1");
        let (window, app) = mount(cx, &releases.url);
        answered(cx, &updater(cx, &app), &releases, 1);
        cx.update_window(window.into(), |_, window, cx| {
            window.render_frame(cx);
            assert!(window.try_find("update-btn").is_none());
        })
        .unwrap();
    }

    #[gpui_kit::test]
    fn the_button_fits_the_top_bar_at_every_width(cx: &mut TestAppContext) {
        let releases = Releases::serving("v999.0.0");
        let (window, app) = mount(cx, &releases.url);
        answered(cx, &updater(cx, &app), &releases, 1);
        app.update(cx, |app, cx| {
            let project = ProjectEntry {
                id: "p1".into(),
                title: "A project with a name far too long for the bar".into(),
                ..ProjectEntry::default()
            };
            app.seed_for_test(vec![project], Some("p1".into()), None, cx);
        });
        for width in [1280.0, 960.0, 959.0, 800.0, 780.0, 779.0, 700.0] {
            cx.update_window(window.into(), |_, window, _| {
                window.resize(size(px(width), px(820.0)));
            })
            .unwrap();
            cx.run_until_parked();
            for surface in [Surface::Home, Surface::Canvas] {
                cx.update_window(window.into(), |_, window, cx| {
                    app.update(cx, |app, cx| app.switch_surface(surface, Some(window), cx));
                    window.render_frame(cx);
                    window.render_frame(cx);
                    let button = window.find("update-btn").bounds();
                    let before = window
                        .try_find("toggle-left-sidebar-btn")
                        .unwrap_or_else(|| window.find("brand-home-btn"))
                        .bounds()
                        .right();
                    let tabs = window.find("nav-tab-Canvas").bounds().left();
                    assert!(
                        button.left() >= before && button.right() <= tabs,
                        "{width} {surface:?}: {button:?} between {before:?} and {tabs:?}"
                    );
                })
                .unwrap();
            }
        }
    }

    #[gpui_kit::test]
    fn settings_shows_the_version_checks_now_and_saves_the_switch(cx: &mut TestAppContext) {
        let releases = Releases::serving("v0.0.1");
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(GPUI_PREFS_FILE);
        save_prefs(&path, &AppPrefs::default()).unwrap();
        let config = LaunchConfig {
            prefs_path: Some(path.clone()),
            initial_surface: Some(Surface::Settings),
            ..asking(&releases.url)
        };
        let (window, app) = mount_at(cx, 1280.0, config);
        let up = updater(cx, &app);
        answered(cx, &up, &releases, 1);

        let says = |cx: &mut TestAppContext| {
            cx.update_window(window.into(), |_, window, cx| {
                window.render_frame(cx);
                let status = window.find("settings-update-status");
                status.label().unwrap().to_owned()
            })
            .unwrap()
        };
        let click = |cx: &mut TestAppContext, id: &'static str| {
            cx.update_window(window.into(), |_, window, cx| {
                window.render_frame(cx);
                window.click(id, cx);
            })
            .unwrap();
            cx.run_until_parked();
        };
        let installed = env!("CARGO_PKG_VERSION");
        assert_eq!(says(cx), format!("Version {installed} · Up to date"));

        click(cx, "settings-check-now");
        answered(cx, &up, &releases, 2);
        assert_eq!(says(cx), format!("Version {installed} · Up to date"));

        releases.publish("v999.0.0");
        // Read before the executor runs again, so the answer cannot have been taken in yet.
        cx.update_window(window.into(), |_, window, cx| {
            window.render_frame(cx);
            window.click("settings-check-now", cx);
            window.render_frame(cx);
            assert_eq!(
                window.find("settings-update-status").label(),
                Some(format!("Version {installed} · Checking…").as_str())
            );
        })
        .unwrap();
        answered(cx, &up, &releases, 3);
        assert_eq!(
            says(cx),
            format!("Version {installed} · New version 999.0.0")
        );

        releases.answer(500, "");
        click(cx, "settings-check-now");
        answered(cx, &up, &releases, 4);
        assert_eq!(says(cx), format!("Version {installed} · Could not check"));

        click(cx, "settings-release-notes");
        assert_eq!(cx.opened_url().as_deref(), Some(RELEASE_NOTES_URL));

        click(cx, "settings-updates-switch");
        assert!(!load_prefs(&path).check_for_updates);
        cx.executor().advance_clock(DAY * 2);
        cx.run_until_parked();
        assert!(!up.read_with(cx, |up, _| up.is_busy()));
        assert_eq!(releases.hits(), 4);

        // Switched on again, it asks straight away.
        click(cx, "settings-updates-switch");
        assert!(load_prefs(&path).check_for_updates);
        answered(cx, &up, &releases, 5);
    }

    #[gpui_kit::test]
    fn a_reopened_window_keeps_the_answer_without_asking_again(cx: &mut TestAppContext) {
        let releases = Releases::serving("v999.0.0");
        init(cx);
        let (requests, rx) = tokio::sync::mpsc::unbounded_channel();
        let config = LaunchConfig {
            embedded_server: true,
            ..asking(&releases.url)
        };
        cx.update(|cx| lifecycle::start(config, false, || true, rx, cx));
        wait_until(cx, "the first request", |_| releases.hits() == 1);
        let window = |cx: &mut TestAppContext| cx.windows()[0];
        let first = window(cx);
        cx.update_window(first, |_, window, _| window.remove_window())
            .unwrap();
        cx.run_until_parked();
        requests.send(lifecycle::Request::Show).unwrap();
        cx.run_until_parked();
        let second = window(cx);
        wait_until(cx, "the button", |cx| {
            cx.update_window(second, |_, window, cx| {
                window.render_frame(cx);
                window.try_find("update-btn").is_some()
            })
            .unwrap()
        });
        assert_eq!(releases.hits(), 1);
    }
}
