//! Restoring a copy of the database. The app asks in Settings, quits as usual so typed text is
//! saved, leaves a request in the data folder and starts again; the new process restores before it
//! opens the database.

use crate::{
    install::{self, Restart, Target},
    lifecycle,
    prefs::ThemePreference,
    runtime, startup_error,
    theme::{apply_theme, palette, AppThemeMode, Palette},
    update,
};
use cboard_core::{
    seams::{Clock, SystemClock},
    time::Timestamp,
};
use cboard_release::update::Downloaded;
use gpui_kit::{
    div, px, size, App, AppContext as _, Bounds, Context, Global, IntoElement, ParentElement as _,
    Render, Styled as _, Window, WindowBounds, WindowOptions,
};
use std::{
    fs,
    path::{Path, PathBuf},
    process::Command,
};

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
}

/// Restores the copy called `name`. The server must not have started yet.
pub fn carry_out(data_dir: &Path, name: &str) -> Outcome {
    match runtime::restore_copy(data_dir, name) {
        Ok(at) => Outcome::Restored(format!("Restored the copy from {}.", date_text(at))),
        Err(e) => {
            cboard_core::log_error!("cboard: restoring {name} failed: {e}");
            Outcome::Failed(e)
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

/// The window shown while the copy is restored, before the app has one.
struct Restoring(Palette);

impl Render for Restoring {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let p = self.0;
        div()
            .size_full()
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .gap(px(8.0))
            .p(px(24.0))
            .bg(p.surface)
            .child(
                div()
                    .text_size(px(16.0))
                    .text_color(p.text)
                    .child("Restoring the copy…"),
            )
            .child(
                div()
                    .text_size(px(12.0))
                    .text_color(p.text_2)
                    .child("A large database can take a few minutes. cboard then opens."),
            )
    }
}

/// Restores off the UI thread behind a small window, tells the user when it failed, then `then`.
pub fn run_behind_window(
    data_dir: PathBuf,
    name: String,
    theme: ThemePreference,
    cx: &mut App,
    then: impl FnOnce(Outcome, &mut App) + 'static,
) {
    let options = WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(Bounds::centered(
            None,
            size(px(420.0), px(140.0)),
            cx,
        ))),
        app_id: Some("cboard".to_owned()),
        ..WindowOptions::default()
    };
    let window = gpui_kit::open_window(options, cx, move |window, cx| {
        window.set_window_title("cboard");
        let mode = AppThemeMode::resolve(theme, window.appearance());
        apply_theme(mode, Some(window), cx);
        cx.new(|_| Restoring(palette(mode)))
    });
    cx.spawn(async move |cx| {
        let window = window.await.ok();
        let outcome = cx
            .background_executor()
            .spawn(async move {
                let outcome = carry_out(&data_dir, &name);
                if let Outcome::Failed(why) = &outcome {
                    startup_error::notify(&format!("cboard could not restore the copy.\n\n{why}"));
                }
                outcome
            })
            .await;
        cx.update(|cx| {
            if let Some((window, _)) = window {
                let _ = window.update(cx, |_, window, _| window.remove_window());
            }
            then(outcome, cx);
        });
    })
    .detach();
}
