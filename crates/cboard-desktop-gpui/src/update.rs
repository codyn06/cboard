//! Whether a newer cboard has been released, asked at start and once a day or on demand, and
//! getting it: a click downloads it, another restarts to install it. One [`Updater`] serves the
//! app, so it keeps its answer and its download while the window is closed to the tray.
//!
//! INV: nothing is downloaded or installed without a click, and it is installed only when the app
//! ends because the user chose to restart.

#[cfg(not(any(target_os = "ios", target_os = "android")))]
use crate::install::{Restart, Tools};
use crate::{
    install::{self, Target},
    lifecycle,
};
#[cfg(not(any(target_os = "ios", target_os = "android")))]
use cboard_release::update::{DOWNLOAD_BASE, PUBLIC_KEY};
use cboard_release::{
    fetch_latest, is_older,
    update::{self, Downloaded, Error, Source},
};
use gpui_kit::{
    assets::IconName as AssetIcon,
    component::{
        button::{Button, ButtonVariants as _},
        Icon, Sizable as _,
    },
    div, px, AnyElement, App, AppContext as _, Context, Entity, Global, IntoElement as _,
    ParentElement as _, Styled as _,
};
#[cfg(not(any(target_os = "ios", target_os = "android")))]
use std::{ffi::OsString, path::Path, process::Command};
use std::{path::PathBuf, time::Duration};
use tokio::sync::{mpsc, oneshot};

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

/// What a copy that can replace itself needs.
#[derive(Debug, Clone)]
pub struct SelfUpdate {
    pub source: Source,
    /// Holds downloads and nothing else: it is emptied.
    pub staging: PathBuf,
    /// Where a failed install says why, for the next start.
    pub note: PathBuf,
    pub target: Target,
}

#[cfg(not(any(target_os = "ios", target_os = "android")))]
impl SelfUpdate {
    /// None when only the download page can update this copy.
    pub fn detect(data_dir: &Path) -> Option<Self> {
        let target = install::detect()?;
        // The Windows helper runs in another folder.
        let data_dir = std::path::absolute(data_dir).ok()?;
        Some(Self {
            source: Source {
                base: DOWNLOAD_BASE.to_owned(),
                public_key: PUBLIC_KEY.to_owned(),
                platform: format!("{}-{}", std::env::consts::OS, std::env::consts::ARCH),
                installed: INSTALLED.to_owned(),
            },
            staging: data_dir.join("updates"),
            note: data_dir.join("update-failed"),
            target,
        })
    }
}

/// How far the offered release has got.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
enum Install {
    #[default]
    NotStarted,
    Downloading {
        percent: u64,
    },
    Ready(Downloaded),
    Failed(String),
    /// The release has no signed file for this copy.
    PageOnly,
}

/// What the download thread has to say.
enum News {
    Percent(u64),
    Done(Result<Downloaded, Error>),
}

/// A restart the user asked for.
#[derive(Debug)]
pub struct PendingRestart {
    pub target: Target,
    pub file: Downloaded,
    pub version: String,
    pub note: PathBuf,
}

#[cfg(not(any(target_os = "ios", target_os = "android")))]
impl PendingRestart {
    /// Installs and starts what opens the app again. The server and the instance lock are gone.
    fn run(self) {
        let Ok(exe) = std::env::current_exe() else {
            return;
        };
        let args = restart_args(std::env::args_os().skip(1));
        let restart = Restart {
            file: &self.file,
            version: &self.version,
            note: &self.note,
            pid: std::process::id(),
            exe: &exe,
            args: &args,
        };
        let failed = |why: &str| install::write_note(&self.note, &self.version, why);
        let run = match &self.target {
            Target::Msi => install::windows_helper(&Tools::system(), &restart),
            target => {
                let swapped = match target {
                    Target::AppImage(at) => install::swap_app_image(&self.file, at),
                    Target::MacApp(bundle) => {
                        let rename = |from: &Path, to: &Path| std::fs::rename(from, to);
                        install::swap_bundle(&self.file, bundle, install::unpack, rename)
                    }
                    Target::Msi => Ok(()),
                };
                if let Err(why) = swapped {
                    failed(&why);
                }
                install::relaunch(&restart, target)
            }
        };
        if let Err(e) = run.start() {
            failed(&format!("The installer could not be started: {e}."));
            let _ = Command::new(&exe).args(&args).spawn();
        }
    }
}

#[cfg(not(any(target_os = "ios", target_os = "android")))]
/// The arguments to open the app with again: a relative data folder is resolved from here, because
/// the new process may start in another folder.
pub(crate) fn restart_args(args: impl Iterator<Item = OsString>) -> Vec<OsString> {
    let mut folder = false;
    args.map(|arg| {
        let resolved = folder.then(|| std::path::absolute(&arg).ok()).flatten();
        folder = arg == "--data-dir";
        resolved.map_or(arg, PathBuf::into_os_string)
    })
    .collect()
}

struct Pending {
    restart: PendingRestart,
    /// The app is ending because of it.
    confirmed: bool,
}

impl Global for Pending {}

/// The user kept the app open.
pub(crate) fn restart_cancelled(cx: &mut App) {
    if cx.has_global::<Pending>() {
        cx.remove_global::<Pending>();
    }
}

/// The app is ending as the user asked.
pub(crate) fn restart_confirmed(cx: &mut App) {
    if cx.has_global::<Pending>() {
        cx.global_mut::<Pending>().confirmed = true;
    }
}

/// The restart to carry out as the app ends, once.
pub fn take_confirmed(cx: &mut App) -> Option<PendingRestart> {
    if !cx.try_global::<Pending>()?.confirmed {
        return None;
    }
    Some(cx.remove_global::<Pending>().restart)
}

#[cfg(not(any(target_os = "ios", target_os = "android")))]
/// The last thing the app does.
pub fn install_on_exit(cx: &mut App) {
    if let Some(restart) = take_confirmed(cx) {
        restart.run();
    }
}

/// A restart to update, as the button asks for it.
#[cfg(test)]
pub(crate) fn restart_for_test(cx: &mut App) {
    cx.set_global(Pending {
        restart: PendingRestart {
            target: Target::Msi,
            file: Downloaded {
                path: PathBuf::new(),
                size: 0,
                sha256: String::new(),
            },
            version: String::new(),
            note: PathBuf::new(),
        },
        confirmed: false,
    });
    lifecycle::quit(cx);
}

pub struct Updater {
    url: Option<String>,
    auto: bool,
    state: UpdateState,
    status: CheckStatus,
    in_flight: bool,
    /// "Check now" is waiting for the answer.
    asked: bool,
    self_update: Option<SelfUpdate>,
    install: Install,
    /// Dropped to stop the download.
    cancel: Option<oneshot::Sender<()>>,
    /// Which download `install` is about.
    download: u64,
}

struct Shared(Entity<Updater>);

impl Global for Shared {}

impl Updater {
    /// The app's updater, made by the first window. `url` None never asks.
    pub(crate) fn shared(
        url: Option<String>,
        self_update: Option<SelfUpdate>,
        auto: bool,
        cx: &mut App,
    ) -> Entity<Self> {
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
                self_update,
                install: Install::default(),
                cancel: None,
                download: 0,
            };
            this.start_from_last_time();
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

    /// Removes old downloads, and takes up what a failed install left to say.
    fn start_from_last_time(&mut self) {
        let Some(own) = &self.self_update else {
            return;
        };
        update::clean(&own.staging);
        if let Some((version, why)) = install::read_note(&own.note) {
            if is_older(INSTALLED, &version) {
                self.state = UpdateState::Available { version };
                self.install = Install::Failed(why);
            }
        }
    }

    pub(crate) fn status_line(&self) -> String {
        match (&self.install, &self.state) {
            (Install::Downloading { percent }, UpdateState::Available { version }) => {
                return format!("Version {INSTALLED} · Downloading {version} ({percent}%)")
            }
            (Install::Ready(_), UpdateState::Available { version }) => {
                return format!("Version {INSTALLED} · {version} is ready to install")
            }
            (Install::Failed(why), _) => {
                return format!("Version {INSTALLED} · Update failed: {why}")
            }
            _ => {}
        }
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
        let before = self.state.clone();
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
        if before != self.state && before != UpdateState::Idle {
            // What was downloaded, or failed, is no longer what is offered.
            self.stop();
        } else if asked && self.install == Install::PageOnly {
            self.install = Install::NotStarted;
        }
        cx.notify();
    }

    fn stop(&mut self) {
        self.cancel = None;
        self.download += 1;
        self.install = Install::NotStarted;
    }

    fn cancel_download(&mut self, cx: &mut Context<Self>) {
        self.stop();
        cx.notify();
    }

    fn start_download(&mut self, cx: &mut Context<Self>) {
        let (Some(own), UpdateState::Available { version }) = (&self.self_update, &self.state)
        else {
            return;
        };
        if matches!(
            self.install,
            Install::Downloading { .. } | Install::Ready(_)
        ) {
            return;
        }
        let (source, staging, version) = (own.source.clone(), own.staging.clone(), version.clone());
        let (cancel, cancelled) = oneshot::channel();
        let (tell, mut news) = mpsc::unbounded_channel();
        // Like the check, on a thread of its own.
        std::thread::spawn(move || {
            let Ok(runtime) = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
            else {
                return;
            };
            runtime.block_on(async {
                let mut last = 0;
                let download = update::download(&source, &version, &staging, |done, total| {
                    let percent = done * 100 / total;
                    if percent != last {
                        last = percent;
                        let _ = tell.send(News::Percent(percent));
                    }
                });
                tokio::select! {
                    _ = cancelled => {}
                    done = download => {
                        let _ = tell.send(News::Done(done));
                    }
                }
            });
        });
        self.stop();
        self.cancel = Some(cancel);
        self.install = Install::Downloading { percent: 0 };
        let download = self.download;
        cx.spawn(async move |this, cx| loop {
            let next = news.recv().await;
            let last = !matches!(next, Some(News::Percent(_)));
            let taken = this.update(cx, |this, cx| {
                if this.download == download {
                    this.take(next, cx);
                }
            });
            if last || taken.is_err() {
                break;
            }
        })
        .detach();
        cx.notify();
    }

    fn take(&mut self, news: Option<News>, cx: &mut Context<Self>) {
        self.install = match news {
            Some(News::Percent(percent)) => Install::Downloading { percent },
            Some(News::Done(Ok(file))) => Install::Ready(file),
            Some(News::Done(Err(Error::NoUpdateFile))) => {
                cx.open_url(DOWNLOAD_URL);
                Install::PageOnly
            }
            Some(News::Done(Err(Error::Failed(why)))) => Install::Failed(why),
            None => Install::Failed("The download stopped.".to_owned()),
        };
        cx.notify();
    }

    /// Quits the way the menu does, so unsaved changes are asked about, and installs on the way out.
    fn restart(&mut self, cx: &mut Context<Self>) {
        let (Some(own), Install::Ready(file), UpdateState::Available { version }) =
            (&self.self_update, &self.install, &self.state)
        else {
            return;
        };
        if let Err(why) = file.check() {
            update::clean(&own.staging);
            self.install = Install::Failed(why);
            cx.notify();
            return;
        }
        cx.set_global(Pending {
            restart: PendingRestart {
                target: own.target.clone(),
                file: file.clone(),
                version: version.clone(),
                note: own.note.clone(),
            },
            confirmed: false,
        });
        // Not from inside the window's own click, where it cannot be asked to close.
        cx.defer(lifecycle::quit);
    }

    /// True when the top bar has the update button.
    pub(crate) fn offers_update(&self) -> bool {
        matches!(self.state, UpdateState::Available { .. })
    }

    /// The top bar's button, when there is a newer release.
    /// `tight` leaves the icon alone, with the version in its tooltip and accessible name.
    pub(crate) fn button(&self, narrow: bool, tight: bool) -> Option<AnyElement> {
        let UpdateState::Available { version } = &self.state else {
            return None;
        };
        let label = |wide: String, short: &str| match (tight, narrow) {
            (true, _) => String::new(),
            (false, true) => short.to_owned(),
            (false, false) => wide,
        };
        let base = Button::new("update-btn")
            .small()
            .icon(Icon::new(AssetIcon::Download));
        let offer = label(format!("Update {version}"), version);
        if self.self_update.is_none() || self.install == Install::PageOnly {
            return Some(
                base.primary()
                    .label(offer)
                    .accessibility_label(format!("Update to {version}"))
                    .tooltip("Open the download page")
                    .on_click(|_, _, cx| cx.open_url(DOWNLOAD_URL))
                    .into_any_element(),
            );
        }
        let button = match &self.install {
            Install::NotStarted | Install::PageOnly => base
                .primary()
                .label(offer)
                .accessibility_label(format!("Update to {version}"))
                .tooltip("Download it")
                .on_click(|_, _, cx| act(cx, Self::start_download)),
            Install::Downloading { percent } => base
                .label(label(
                    format!("Downloading {percent}%"),
                    &format!("{percent}%"),
                ))
                .accessibility_label(format!("Downloading {version}, {percent}%. Cancel"))
                .tooltip("Cancel the download")
                .on_click(|_, _, cx| act(cx, Self::cancel_download)),
            Install::Ready(_) => base
                .primary()
                .label(label("Restart to update".to_owned(), "Restart"))
                .accessibility_label(format!("Restart to update to {version}"))
                .tooltip(format!(
                    "Closes cboard, installs {version} and opens it again"
                ))
                .on_click(|_, _, cx| act(cx, Self::restart)),
            Install::Failed(why) => {
                let retry = base
                    .label(label("Retry update".to_owned(), "Retry"))
                    .accessibility_label(format!("Retry the update. {why}"))
                    .tooltip(why.clone())
                    .on_click(|_, _, cx| act(cx, Self::start_download));
                let page = Button::new("update-page-btn")
                    .ghost()
                    .small()
                    .icon(Icon::new(AssetIcon::ExternalLink))
                    .accessibility_label("Open the download page")
                    .tooltip("Open the download page")
                    .on_click(|_, _, cx| cx.open_url(DOWNLOAD_URL));
                return Some(
                    div()
                        .flex()
                        .flex_none()
                        .items_center()
                        .gap(px(4.0))
                        .child(retry)
                        .child(page)
                        .into_any_element(),
                );
            }
        };
        Some(button.into_any_element())
    }
}

/// A click on the top bar's button.
fn act(cx: &mut App, action: fn(&mut Updater, &mut Context<Updater>)) {
    let updater = cx.global::<Shared>().0.clone();
    updater.update(cx, action);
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
    use base64::{engine::general_purpose::STANDARD, Engine as _};
    use gpui_kit::AnyWindowHandle;
    use gpui_kit::{base::Root, px, size, test::TestWindowExt, TestAppContext, WindowHandle};
    use sha2::{Digest as _, Sha256};
    use std::{
        collections::HashMap,
        io::{Cursor, Read, Write},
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

    fn updater_of(cx: &mut TestAppContext) -> Entity<Updater> {
        cx.update(|cx| cx.global::<Shared>().0.clone())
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
    fn everything_in_the_top_bar_stays_in_reach_down_to_the_smallest_window(
        cx: &mut TestAppContext,
    ) {
        use cboard_core::presence::{Ephemeral, ViewState};
        let releases = Releases::serving("v999.0.0");
        let (window, app) = mount(cx, &releases.url);
        answered(cx, &updater(cx, &app), &releases, 1);
        app.update(cx, |app, cx| {
            let project = ProjectEntry {
                id: "p1".into(),
                title: "A project with a name far too long for the bar".into(),
                synced: true,
                ..ProjectEntry::default()
            };
            let scene = crate::scene::SceneResponse {
                styles: Default::default(),
                nodes: Vec::new(),
                truncated: false,
                canvases: vec!["page-1".into()],
                designs: vec!["page-1".into()],
                design_pages: Vec::new(),
                revision: None,
            };
            app.seed_for_test(vec![project], Some("p1".into()), Some(scene), cx);
            for peer in 1..=9 {
                app.receive_presence(
                    Ephemeral::View(ViewState {
                        peer,
                        page_id: "page-1".into(),
                        x: 0.0,
                        y: 0.0,
                        zoom: 1.0,
                        following: 0,
                    }),
                    cx,
                );
            }
        });
        for width in [1400.0, 960.0, 959.0, 800.0, 780.0, 779.0, 640.0] {
            cx.simulate_window_resize(window.into(), size(px(width), px(700.0)));
            for surface in [
                Surface::Canvas,
                Surface::Notebooks,
                Surface::Documents,
                Surface::Graph,
                Surface::Settings,
            ] {
                cx.update_window(window.into(), |_, window, cx| {
                    app.update(cx, |app, cx| app.switch_surface(surface, Some(window), cx));
                    window.render_frame(cx);
                    window.render_frame(cx);
                    let mut right = px(0.0);
                    for id in [
                        "brand-home-btn",
                        "toggle-left-sidebar-btn",
                        "update-btn",
                        "nav-tab-Canvas",
                        "nav-tab-Notebooks",
                        "nav-tab-Documents",
                        "nav-tab-Graph",
                        "toggle-right-sidebar-btn",
                        "palette-trigger",
                        "presence-bar",
                        "share-btn",
                        "live-status-pill",
                        "settings-btn",
                        "theme-toggle-btn",
                    ] {
                        // A toggle is only on the surfaces that have its panel.
                        let Some(found) = window.try_find(id) else {
                            assert!(id.starts_with("toggle-"), "{width} {surface:?}: no {id}");
                            continue;
                        };
                        let b = found.bounds();
                        assert!(
                            b.left() >= right && b.right() <= px(width) && b.size.width > px(0.0),
                            "{width} {surface:?}: {id} at {b:?}, after {right:?}"
                        );
                        right = b.right();
                    }
                })
                .unwrap();
            }
        }
    }

    #[gpui_kit::test]
    fn a_phone_layout_marks_its_menu_and_offers_the_update_there(cx: &mut TestAppContext) {
        let releases = Releases::serving("v999.0.0");
        let (window, app) = mount_at(cx, 390.0, asking(&releases.url));
        let up = updater(cx, &app);
        answered(cx, &up, &releases, 1);
        let show = |cx: &mut TestAppContext| {
            cx.run_until_parked();
            cx.update_window(window.into(), |_, window, cx| {
                window.render_frame(cx);
                window.render_frame(cx);
            })
            .unwrap();
        };
        show(cx);
        cx.update_window(window.into(), |_, window, cx| {
            assert!(window.try_find("phone-menu-mark").is_some());
            assert_eq!(
                window.find("phone-menu").label(),
                Some("Menu, a new version is available")
            );
            window.click("phone-menu", cx);
        })
        .unwrap();
        show(cx);
        cx.update_window(window.into(), |_, window, cx| {
            let button = window.find("update-btn");
            assert_eq!(button.label(), Some("Update to 999.0.0"));
            let b = button.bounds();
            assert!(b.left() >= px(0.0) && b.right() <= px(390.0), "{b:?}");
            window.click("update-btn", cx);
        })
        .unwrap();
        assert_eq!(cx.opened_url().as_deref(), Some(DOWNLOAD_URL));

        // Without a newer release the menu, still open, has neither.
        releases.publish("v0.0.1");
        up.update(cx, |up, cx| up.check_now(cx));
        answered(cx, &up, &releases, 2);
        show(cx);
        cx.update_window(window.into(), |_, window, _| {
            assert!(window.try_find("phone-menu-settings").is_some());
            assert!(window.try_find("update-btn").is_none());
            assert!(window.try_find("phone-menu-mark").is_none());
            assert_eq!(window.find("phone-menu").label(), Some("Menu"));
        })
        .unwrap();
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
        cx.update(|cx| {
            lifecycle::listen(rx, cx);
            lifecycle::start(config, false, || true, cx);
        });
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

    const BODY: &[u8] = b"the next cboard";
    const FILE: &str = "cboard-linux-x86_64.AppImage";

    /// Path to status, body and the length it claims; a short body keeps the connection open.
    type Replies = Arc<Mutex<HashMap<String, (u16, Vec<u8>, usize)>>>;

    /// A stand-in for the release downloads, serving 999.0.0.
    struct Downloads {
        base: String,
        replies: Replies,
        hits: Arc<Mutex<usize>>,
    }

    impl Downloads {
        fn start() -> Self {
            let listener = TcpListener::bind("127.0.0.1:0").unwrap();
            let base = format!("http://{}", listener.local_addr().unwrap());
            let replies: Replies = Arc::default();
            let hits: Arc<Mutex<usize>> = Arc::default();
            let (all, count) = (Arc::clone(&replies), Arc::clone(&hits));
            std::thread::spawn(move || {
                for stream in listener.incoming() {
                    let Ok(mut stream) = stream else { break };
                    let (all, count) = (Arc::clone(&all), Arc::clone(&count));
                    std::thread::spawn(move || {
                        let mut request = Vec::new();
                        let mut buf = [0; 1024];
                        while !request.windows(4).any(|w| w == b"\r\n\r\n") {
                            match stream.read(&mut buf) {
                                Ok(0) | Err(_) => return,
                                Ok(n) => request.extend_from_slice(&buf[..n]),
                            }
                        }
                        *count.lock().unwrap() += 1;
                        let request = String::from_utf8_lossy(&request).into_owned();
                        let path = request.split_whitespace().nth(1).unwrap_or("");
                        let reply = all.lock().unwrap().get(path).cloned();
                        let (status, body, length) = reply.unwrap_or((404, Vec::new(), 0));
                        let _ = write!(
                            stream,
                            "HTTP/1.1 {status} X\r\ncontent-length: {length}\r\nconnection: close\r\n\r\n"
                        );
                        let _ = stream.write_all(&body);
                        if body.len() < length {
                            let _ = stream.flush();
                            std::thread::sleep(Duration::from_secs(60));
                        }
                    });
                }
            });
            Self {
                base,
                replies,
                hits,
            }
        }

        fn put(&self, name: &str, body: &[u8], claim: usize) {
            let path = format!("/v999.0.0/{name}");
            self.replies
                .lock()
                .unwrap()
                .insert(path, (200, body.to_vec(), claim));
        }

        fn hits(&self) -> usize {
            *self.hits.lock().unwrap()
        }
    }

    /// An installed app with 999.0.0 out: GitHub's answer, the signed release and a data folder.
    struct Setup {
        releases: Releases,
        downloads: Downloads,
        data: tempfile::TempDir,
        own: SelfUpdate,
    }

    impl Setup {
        fn new() -> Self {
            let releases = Releases::serving("v999.0.0");
            let downloads = Downloads::start();
            let data = tempfile::tempdir().unwrap();
            let keys = minisign::KeyPair::generate_unencrypted_keypair().unwrap();
            let sha256: String = Sha256::digest(BODY)
                .iter()
                .map(|b| format!("{b:02x}"))
                .collect();
            let manifest = format!(
                r#"{{"format":1,"version":"999.0.0","platforms":{{"linux-x86_64":{{"file":"{FILE}","size":{},"sha256":"{sha256}"}}}}}}"#,
                BODY.len()
            );
            let signature =
                minisign::sign(None, &keys.sk, Cursor::new(manifest.as_bytes()), None, None)
                    .unwrap();
            let signature = STANDARD.encode(signature.into_string());
            downloads.put("update.json", manifest.as_bytes(), manifest.len());
            downloads.put("update.json.sig", signature.as_bytes(), signature.len());
            downloads.put(FILE, BODY, BODY.len());
            let installed = data.path().join("cboard.AppImage");
            std::fs::write(&installed, "old").unwrap();
            let own = SelfUpdate {
                source: Source {
                    base: downloads.base.clone(),
                    public_key: STANDARD.encode(keys.pk.to_box().unwrap().into_string()),
                    platform: "linux-x86_64".into(),
                    installed: env!("CARGO_PKG_VERSION").into(),
                },
                staging: data.path().join("updates"),
                note: data.path().join("update-failed"),
                target: Target::AppImage(installed),
            };
            Self {
                releases,
                downloads,
                data,
                own,
            }
        }

        fn config(&self) -> LaunchConfig {
            LaunchConfig {
                self_update: Some(self.own.clone()),
                ..asking(&self.releases.url)
            }
        }

        /// The app as it runs, so that quitting goes through the lifecycle.
        fn run(&self, cx: &mut TestAppContext) -> AnyWindowHandle {
            init(cx);
            let (requests, rx) = tokio::sync::mpsc::unbounded_channel();
            let config = LaunchConfig {
                embedded_server: true,
                ..self.config()
            };
            cx.update(|cx| {
                lifecycle::listen(rx, cx);
                lifecycle::start(config, false, || true, cx);
            });
            std::mem::forget(requests);
            cx.run_until_parked();
            cx.windows()[0]
        }

        /// Files left in the download folder.
        fn downloaded(&self) -> Vec<PathBuf> {
            let Ok(entries) = std::fs::read_dir(&self.own.staging) else {
                return Vec::new();
            };
            entries
                .flatten()
                .flat_map(|e| std::fs::read_dir(e.path()).into_iter().flatten())
                .flatten()
                .map(|e| e.path())
                .collect()
        }
    }

    fn label(cx: &mut App, window: AnyWindowHandle, id: &'static str) -> Option<String> {
        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            window
                .try_find(id)
                .and_then(|found| found.label().map(str::to_owned))
        })
        .ok()
        .flatten()
    }

    fn shows(cx: &mut TestAppContext, window: AnyWindowHandle, expected: &str) {
        let mut last = None;
        let deadline = Instant::now() + Duration::from_secs(20);
        while last.as_deref() != Some(expected) {
            assert!(
                Instant::now() < deadline,
                "the button says {last:?}, not {expected:?}"
            );
            std::thread::sleep(Duration::from_millis(10));
            cx.run_until_parked();
            last = cx.update(|cx| label(cx, window, "update-btn"));
        }
    }

    fn press(cx: &mut TestAppContext, window: AnyWindowHandle, id: &'static str) {
        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            window.click(id, cx);
        })
        .unwrap();
        cx.run_until_parked();
    }

    const OFFERED: &str = "Update to 999.0.0";
    const READY: &str = "Restart to update to 999.0.0";

    #[gpui_kit::test]
    fn update_downloads_on_a_click_and_then_offers_a_restart(cx: &mut TestAppContext) {
        let setup = Setup::new();
        let window = setup.run(cx);
        shows(cx, window, OFFERED);
        assert_eq!(setup.downloads.hits(), 0, "nothing is fetched unasked");
        press(cx, window, "update-btn");
        shows(cx, window, READY);
        let files = setup.downloaded();
        assert_eq!(files.len(), 1);
        assert_eq!(std::fs::read(&files[0]).unwrap(), BODY);
        assert!(cx.opened_url().is_none());
    }

    #[gpui_kit::test]
    fn a_download_shows_its_progress_and_can_be_cancelled_and_started_again(
        cx: &mut TestAppContext,
    ) {
        let setup = Setup::new();
        setup.downloads.put(FILE, &BODY[..6], BODY.len());
        let window = setup.run(cx);
        shows(cx, window, OFFERED);
        press(cx, window, "update-btn");
        shows(cx, window, "Downloading 999.0.0, 40%. Cancel");
        press(cx, window, "update-btn");
        shows(cx, window, OFFERED);
        wait_until(cx, "the partial file to go", |_| {
            setup.downloaded().is_empty()
        });
        setup.downloads.put(FILE, BODY, BODY.len());
        press(cx, window, "update-btn");
        shows(cx, window, READY);
    }

    #[gpui_kit::test]
    fn a_failed_download_says_why_links_to_the_page_and_can_be_tried_again(
        cx: &mut TestAppContext,
    ) {
        let setup = Setup::new();
        setup.downloads.put(FILE, b"the last cboard", BODY.len());
        let window = setup.run(cx);
        let up = updater_of(cx);
        shows(cx, window, OFFERED);
        press(cx, window, "update-btn");
        let why = "The downloaded file does not match the signed update file.";
        shows(cx, window, &format!("Retry the update. {why}"));
        assert_eq!(
            up.read_with(cx, |up, _| up.status_line()),
            format!(
                "Version {} · Update failed: {why}",
                env!("CARGO_PKG_VERSION")
            )
        );
        assert!(setup.downloaded().is_empty());
        press(cx, window, "update-page-btn");
        assert_eq!(cx.opened_url().as_deref(), Some(DOWNLOAD_URL));
        setup.downloads.put(FILE, BODY, BODY.len());
        press(cx, window, "update-btn");
        shows(cx, window, READY);
    }

    #[gpui_kit::test]
    fn a_release_without_a_signed_file_opens_the_download_page(cx: &mut TestAppContext) {
        let setup = Setup::new();
        setup.downloads.replies.lock().unwrap().clear();
        let window = setup.run(cx);
        shows(cx, window, OFFERED);
        press(cx, window, "update-btn");
        let deadline = Instant::now() + Duration::from_secs(20);
        while cx.opened_url().is_none() {
            assert!(Instant::now() < deadline, "the page never opened");
            std::thread::sleep(Duration::from_millis(10));
            cx.run_until_parked();
        }
        assert_eq!(cx.opened_url().as_deref(), Some(DOWNLOAD_URL));
        shows(cx, window, OFFERED);
        let asked = setup.downloads.hits();
        press(cx, window, "update-btn");
        assert_eq!(setup.downloads.hits(), asked, "the page, not another try");
    }

    #[gpui_kit::test]
    fn a_copy_that_cannot_replace_itself_only_opens_the_page(cx: &mut TestAppContext) {
        let releases = Releases::serving("v999.0.0");
        let (window, app) = mount(cx, &releases.url);
        let up = updater(cx, &app);
        answered(cx, &up, &releases, 1);
        press(cx, window.into(), "update-btn");
        assert_eq!(cx.opened_url().as_deref(), Some(DOWNLOAD_URL));
    }

    #[gpui_kit::test]
    fn restart_quits_and_leaves_the_install_for_the_exit(cx: &mut TestAppContext) {
        let setup = Setup::new();
        let window = setup.run(cx);
        shows(cx, window, OFFERED);
        press(cx, window, "update-btn");
        shows(cx, window, READY);
        assert!(
            cx.update(take_confirmed).is_none(),
            "nothing before a click"
        );
        press(cx, window, "update-btn");
        assert!(cx.windows().is_empty(), "the app quit");
        let restart = cx.update(take_confirmed).expect("a restart");
        assert_eq!(restart.version, "999.0.0");
        assert_eq!(restart.target, setup.own.target);
        assert_eq!(restart.note, setup.own.note);
        assert_eq!(restart.file.check(), Ok(()));
        assert!(cx.update(take_confirmed).is_none());
    }

    #[gpui_kit::test]
    fn a_download_changed_before_the_restart_is_not_installed(cx: &mut TestAppContext) {
        let setup = Setup::new();
        let window = setup.run(cx);
        shows(cx, window, OFFERED);
        press(cx, window, "update-btn");
        shows(cx, window, READY);
        std::fs::write(&setup.downloaded()[0], "swapped").unwrap();
        press(cx, window, "update-btn");
        shows(
            cx,
            window,
            "Retry the update. The downloaded file changed after it was checked.",
        );
        assert_eq!(cx.windows().len(), 1, "the app stays");
        assert!(cx.update(take_confirmed).is_none());
        assert!(setup.downloaded().is_empty());
    }

    #[gpui_kit::test]
    fn an_install_that_failed_is_reported_at_the_next_start(cx: &mut TestAppContext) {
        let setup = Setup::new();
        std::fs::create_dir_all(setup.own.staging.join("old")).unwrap();
        std::fs::write(setup.own.staging.join("old/x.msi"), "old").unwrap();
        std::fs::write(&setup.own.note, "999.0.0\nThe installation was cancelled.").unwrap();
        // Also without a check, as when offline or with the automatic check off.
        let config = LaunchConfig {
            update_url: None,
            ..setup.config()
        };
        let (window, app) = mount_at(cx, 1280.0, config);
        shows(
            cx,
            window.into(),
            "Retry the update. The installation was cancelled.",
        );
        assert!(setup.downloaded().is_empty(), "old downloads are removed");
        assert!(!setup.own.note.exists());
        press(cx, window.into(), "update-btn");
        shows(cx, window.into(), READY);
        drop(app);
    }

    #[gpui_kit::test]
    fn a_note_about_the_installed_version_says_nothing(cx: &mut TestAppContext) {
        let setup = Setup::new();
        let note = format!("{}\nLeft over.", env!("CARGO_PKG_VERSION"));
        std::fs::write(&setup.own.note, note).unwrap();
        let config = LaunchConfig {
            update_url: None,
            ..setup.config()
        };
        let (window, _app) = mount_at(cx, 1280.0, config);
        assert_eq!(cx.update(|cx| label(cx, window.into(), "update-btn")), None);
        assert!(setup.data.path().join("cboard.AppImage").exists());
    }

    #[test]
    fn a_data_folder_given_relatively_still_means_the_same_after_a_restart() {
        let args = |args: &[&str]| restart_args(args.iter().map(Into::into));
        let here = std::env::current_dir().unwrap();
        assert_eq!(
            args(&["--port", "0", "--data-dir", "some folder"]),
            [
                "--port".into(),
                "0".into(),
                "--data-dir".into(),
                here.join("some folder").into_os_string()
            ]
        );
        assert_eq!(args(&["--data-dir"]), ["--data-dir"]);
    }
}
