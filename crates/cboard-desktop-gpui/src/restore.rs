//! Restoring a copy of the database. The app asks in Settings, quits as usual so typed text is
//! saved, leaves a request in the data folder and starts again; the new process restores before it
//! opens the database.

#[cfg(not(any(target_os = "ios", target_os = "android")))]
use crate::{
    install::{self, Restart, Target},
    update,
};
use crate::{
    lifecycle,
    prefs::ThemePreference,
    runtime::{self, copies::CopyInfo, Damaged, DbError},
    startup_error,
    theme::{apply_theme, palette, AppThemeMode, Palette},
};
#[cfg(not(any(target_os = "ios", target_os = "android")))]
use cboard_core::seams::{Clock, SystemClock};
use cboard_core::time::Timestamp;
#[cfg(not(any(target_os = "ios", target_os = "android")))]
use cboard_release::update::Downloaded;
use gpui_kit::{
    component::{
        button::{Button, ButtonVariants as _},
        Sizable as _,
    },
    div, px, size, AnyWindowHandle, App, AppContext as _, AsyncApp, Bounds, Context, Entity,
    Global, InteractiveElement as _, IntoElement, ParentElement as _, Render,
    StatefulInteractiveElement as _, Styled as _, TestSupportExt as _, Window, WindowBounds,
    WindowOptions,
};
#[cfg(not(any(target_os = "ios", target_os = "android")))]
use std::process::Command;
use std::{
    fs,
    path::{Path, PathBuf},
};
use tokio::sync::oneshot;

const REQUEST_FILE: &str = "restore.request";
/// A request older than this was not followed by a restart. Restoring days later would surprise.
const REQUEST_LIFE_MS: i64 = 10 * 60_000;

/// `2026-01-10 12:00 UTC`.
pub fn date_text(at: Timestamp) -> String {
    let at = at.to_string();
    format!("{} {} UTC", &at[..10], &at[11..16])
}

pub fn write_request(data_dir: &Path, name: &str, now: Timestamp) -> std::io::Result<()> {
    fs::write(
        data_dir.join(REQUEST_FILE),
        format!("{}\n{name}\n", now.unix_ms()),
    )
}

/// The copy a restart was asked to restore. The request is removed first, so it is tried once.
pub fn take_request(data_dir: &Path, now: Timestamp) -> Option<String> {
    let path = data_dir.join(REQUEST_FILE);
    let text = fs::read_to_string(&path).ok()?;
    if let Err(e) = fs::remove_file(&path) {
        cboard_core::log_error!("cboard: cannot remove {}: {e}", path.display());
        return None;
    }
    let (at, name) = text.trim_end().split_once('\n')?;
    let age = now.unix_ms().checked_sub(at.parse().ok()?)?;
    (age.abs() < REQUEST_LIFE_MS).then(|| name.to_owned())
}

#[derive(Debug, Clone, PartialEq)]
pub enum Outcome {
    /// What to tell the user.
    Restored(String),
    /// Why the database is as it was.
    Failed(String),
    /// Nothing was changed: the current database cannot be copied first.
    Damaged,
}

/// Restores the copy called `name`. The server must not have started yet.
pub fn carry_out(data_dir: &Path, name: &str, damaged: Damaged) -> Outcome {
    match runtime::restore_copy(data_dir, name, damaged) {
        Ok(done) => {
            let mut text = format!("Restored the copy from {}.", date_text(done.at));
            if let Some(aside) = &done.set_aside {
                let folder = aside.file_name().unwrap_or_default().to_string_lossy();
                text += &format!(" The damaged files are in backups, in {folder}.");
            }
            Outcome::Restored(text)
        }
        Err(DbError::Damaged(why)) => {
            cboard_core::log_error!("cboard: the database is damaged: {why}");
            Outcome::Damaged
        }
        Err(e) => {
            cboard_core::log_error!("cboard: restoring {name} failed: {e}");
            Outcome::Failed(e.to_string())
        }
    }
}

struct Pending {
    data_dir: PathBuf,
    name: String,
    /// The app is ending because of it.
    confirmed: bool,
}

impl Global for Pending {}

/// The user confirmed: quit the way the menu does, then start again and restore.
pub fn ask(data_dir: PathBuf, name: String, cx: &mut App) {
    cx.set_global(Pending {
        data_dir,
        name,
        confirmed: false,
    });
    // Not from inside the window's own click, where it cannot be asked to close.
    cx.defer(lifecycle::quit);
}

/// The copy asked for and not yet given up on.
pub fn pending(cx: &App) -> Option<&str> {
    cx.try_global::<Pending>().map(|p| p.name.as_str())
}

/// The user kept the app open.
pub(crate) fn cancelled(cx: &mut App) {
    if cx.has_global::<Pending>() {
        cx.remove_global::<Pending>();
    }
}

/// The app is ending as the user asked.
pub(crate) fn confirmed(cx: &mut App) {
    if cx.has_global::<Pending>() {
        cx.global_mut::<Pending>().confirmed = true;
    }
}

/// The data folder and copy to restart for, once.
pub fn take_confirmed(cx: &mut App) -> Option<(PathBuf, String)> {
    if !cx.try_global::<Pending>()?.confirmed {
        return None;
    }
    let pending = cx.remove_global::<Pending>();
    Some((pending.data_dir, pending.name))
}

#[cfg(not(any(target_os = "ios", target_os = "android")))]
/// Runs as the app ends, after the server and the instance lock are gone.
pub fn restart_on_exit(cx: &mut App) {
    let Some((data_dir, name)) = take_confirmed(cx) else {
        return;
    };
    let failed = |why: String| {
        cboard_core::log_error!("cboard: {why}");
        startup_error::notify(&why);
    };
    if let Err(e) = write_request(&data_dir, &name, SystemClock.now()) {
        return failed(format!(
            "cboard could not restore the copy: {e}. Nothing was changed."
        ));
    }
    if let Err(e) = start_again() {
        failed(format!(
            "cboard could not start again: {e}. Start it now to finish restoring the copy."
        ));
    }
}

#[cfg(not(any(target_os = "ios", target_os = "android")))]
fn start_again() -> std::io::Result<()> {
    let exe = std::env::current_exe()?;
    let args = update::restart_args(std::env::args_os().skip(1));
    if cfg!(windows) {
        return Command::new(exe).args(args).spawn().map(drop);
    }
    // An AppImage's own exe goes away with this process, so this waits and opens the image.
    let target = std::env::var_os("APPIMAGE")
        .filter(|v| !v.is_empty())
        .map_or(Target::Msi, |image| Target::AppImage(image.into()));
    // `relaunch` reads only the process, the exe and the arguments.
    let unused = Downloaded {
        path: PathBuf::new(),
        size: 0,
        sha256: String::new(),
    };
    let restart = Restart {
        file: &unused,
        version: "",
        note: Path::new(""),
        pid: std::process::id(),
        exe: &exe,
        args: &args,
    };
    install::relaunch(&restart, &target).start()
}

/// What a start has to restore.
pub enum Job {
    /// The user chose this copy in Settings.
    Asked(String),
    /// The database is damaged and the app cannot start with it. This is the newest copy.
    Offered(CopyInfo),
}

/// The window shown while the copy is restored, before the app has one.
pub struct Restoring {
    palette: Palette,
    asked: Option<Question>,
}

struct Question {
    text: String,
    answer: Option<oneshot::Sender<bool>>,
}

impl Restoring {
    /// Asks whether to set the damaged database aside. Closing the window means no.
    fn ask(&mut self, text: String, cx: &mut Context<Self>) -> oneshot::Receiver<bool> {
        let (answer, answered) = oneshot::channel();
        self.asked = Some(Question {
            text,
            answer: Some(answer),
        });
        cx.notify();
        answered
    }

    fn answer(&mut self, yes: bool, cx: &mut Context<Self>) {
        if let Some(answer) = self.asked.take().and_then(|mut q| q.answer.take()) {
            let _ = answer.send(yes);
        }
        cx.notify();
    }
}

impl Render for Restoring {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = self.palette;
        let page = div()
            .size_full()
            .flex()
            .flex_col()
            .justify_center()
            .gap(px(12.0))
            .p(px(24.0))
            .bg(p.surface);
        let title = |text: &'static str| div().text_size(px(16.0)).text_color(p.text).child(text);
        let Some(question) = &self.asked else {
            return page
                .items_center()
                .child(title("Restoring the copy\u{2026}"))
                .child(
                    div()
                        .text_size(px(12.0))
                        .text_color(p.text_2)
                        .child("This can take a minute. cboard then opens."),
                );
        };
        page.child(title("The database is damaged"))
            .child(
                div()
                    .id("damaged-question")
                    .test_support()
                    .aria_label(question.text.clone())
                    .text_size(px(13.0))
                    .text_color(p.text_2)
                    .child(question.text.clone()),
            )
            .child(
                div()
                    .flex()
                    .justify_end()
                    .gap(px(8.0))
                    .child(
                        Button::new("damaged-cancel")
                            .small()
                            .secondary()
                            .label("Cancel")
                            .on_click(cx.listener(|this, _, _, cx| this.answer(false, cx))),
                    )
                    .child(
                        Button::new("damaged-confirm")
                            .small()
                            .danger()
                            .label("Set aside and restore")
                            .on_click(cx.listener(|this, _, _, cx| this.answer(true, cx))),
                    ),
            )
    }
}

fn damaged_question(job: &Job) -> String {
    let (why, copy) = match job {
        Job::Asked(_) => (
            "Your database is damaged, so it cannot be copied first and you cannot undo this \
             restore.",
            "the copy you chose".to_owned(),
        ),
        Job::Offered(copy) => (
            "cboard cannot start with it.",
            format!("the newest copy, from {}", date_text(copy.at)),
        ),
    };
    format!(
        "{why} cboard can keep the damaged files, as they are, in the backups folder and restore \
         {copy}."
    )
}

/// Set while a restore runs before the app opens; the window it runs behind, once that is there.
struct Running(Option<AnyWindowHandle>);

impl Global for Running {}

/// Brings the window of a running restore to the front. False when there is none and none will be:
/// after a restore the app opens by itself.
pub fn show(cx: &mut App) -> bool {
    let Some(Running(window)) = cx.try_global::<Running>() else {
        return false;
    };
    if let Some(window) = *window {
        let _ = window.update(cx, |_, window, _| window.activate_window());
    }
    true
}

/// Restores off the UI thread behind a small window, asks before a damaged database is set aside,
/// tells the user when it failed, then `then` with what to say in the app. Returns the window's
/// view.
pub fn run_behind_window(
    data_dir: PathBuf,
    job: Job,
    theme: ThemePreference,
    cx: &mut App,
    then: impl FnOnce(Outcome, &mut App) + 'static,
) -> Entity<Restoring> {
    let options = WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(Bounds::centered(
            None,
            size(px(460.0), px(220.0)),
            cx,
        ))),
        app_id: Some("cboard".to_owned()),
        ..WindowOptions::default()
    };
    let view = cx.new(|_| Restoring {
        palette: palette(AppThemeMode::Light),
        asked: None,
    });
    let shown = view.clone();
    cx.set_global(Running(None));
    let window = gpui_kit::open_window(options, cx, {
        let view = view.clone();
        move |window, cx| {
            window.set_window_title("cboard");
            let mode = AppThemeMode::resolve(theme, window.appearance());
            apply_theme(mode, Some(window), cx);
            view.update(cx, |view, _| view.palette = palette(mode));
            view
        }
    });
    cx.spawn(async move |cx| {
        let window = window.await.ok().map(|(window, _)| window);
        cx.update(|cx| cx.set_global(Running(window)));
        let name = match &job {
            Job::Asked(name) => name.clone(),
            Job::Offered(copy) => copy.name(),
        };
        let restore = |damaged, cx: &mut AsyncApp| {
            let (data_dir, name) = (data_dir.clone(), name.clone());
            cx.background_executor()
                .spawn(async move { carry_out(&data_dir, &name, damaged) })
        };
        let mut outcome = match &job {
            Job::Asked(_) => restore(Damaged::Refuse, cx).await,
            Job::Offered(_) => Outcome::Damaged,
        };
        // Without a window there is no one to ask.
        if outcome == Outcome::Damaged {
            let text = damaged_question(&job);
            let answered = cx.update(|cx| {
                // From here on the window alone keeps the view, so closing it drops the question.
                // The user may have closed it before.
                window?
                    .update(cx, |_, _, cx| {
                        view.update(cx, |view, cx| view.ask(text, cx))
                    })
                    .ok()
            });
            cx.update(|_| drop(view));
            if let Some(answered) = answered {
                if answered.await.unwrap_or(false) {
                    outcome = restore(Damaged::SetAside, cx).await;
                }
            }
        }
        if let Outcome::Failed(why) = &outcome {
            let text = format!("cboard could not restore the copy.\n\n{why}");
            cx.background_executor()
                .spawn(async move { startup_error::notify(&text) })
                .await;
        }
        cx.update(|cx| {
            cx.remove_global::<Running>();
            if let Some(window) = window {
                let _ = window.update(cx, |_, window, _| window.remove_window());
            }
            then(outcome, cx);
        });
    })
    .detach();
    shown
}
