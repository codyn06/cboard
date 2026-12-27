//! Keeps the `cboard` command up to date while the app runs. One [`Keeper`] serves the app, so its
//! answer outlives the window.

use super::{path_env, start, turn_on, Outcome, Places, Status, NAME};
use cboard_release::is_older;
use gpui_kit::{App, AppContext as _, Context, Entity, Global};
use std::path::{Path, PathBuf};

/// What Settings shows.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct View {
    pub on: bool,
    /// The switch would do nothing now.
    pub disabled: bool,
    pub lines: Vec<String>,
}

pub struct Keeper {
    places: Places,
    outcome: Outcome,
    /// Looking for the command, or replacing it.
    busy: bool,
}

struct Shared(Entity<Keeper>);

impl Global for Shared {}

impl Keeper {
    /// The app's keeper, made by the first window. None when the app came without the command.
    pub fn shared(
        places: Option<Places>,
        kept: Option<PathBuf>,
        cx: &mut App,
    ) -> Option<Entity<Self>> {
        if let Some(Shared(keeper)) = cx.try_global::<Shared>() {
            return Some(keeper.clone());
        }
        let places = places?;
        let keeper = cx.new(|cx| {
            let mut this = Self {
                places,
                outcome: Outcome {
                    kept: kept.clone(),
                    ..Outcome::default()
                },
                busy: false,
            };
            this.run(cx, move |places| start(places, kept.as_deref()));
            this
        });
        cx.set_global(Shared(keeper.clone()));
        Some(keeper)
    }

    /// The copy to keep up to date from now on. It says so from the click, so that the choice is not
    /// lost when the app ends before the work does.
    pub fn kept(&self) -> Option<&Path> {
        self.outcome.kept.as_deref()
    }

    pub fn set_on(&mut self, on: bool, cx: &mut Context<Self>) {
        if !self.busy {
            self.outcome.kept = match &self.outcome.status {
                Status::Found { path, .. } if on => Some(path.clone()),
                Status::Missing | Status::Failed { .. } if on => Some(self.places.own.join(NAME)),
                _ => None,
            };
            self.run(cx, move |places| match on {
                true => turn_on(places),
                false => start(places, None),
            });
        }
    }

    fn run(
        &mut self,
        cx: &mut Context<Self>,
        work: impl FnOnce(&Places) -> Outcome + Send + 'static,
    ) {
        self.busy = true;
        let places = self.places.clone();
        let (tell, outcome) = tokio::sync::oneshot::channel();
        // It copies a large file and waits for other programs.
        std::thread::spawn(move || {
            let _ = tell.send(work(&places));
        });
        cx.spawn(async move |this, cx| {
            let outcome = outcome.await;
            let _ = this.update(cx, |this, cx| {
                this.busy = false;
                match outcome {
                    Ok(outcome) => this.outcome = outcome,
                    // What to keep stays as it was.
                    Err(_) => {
                        this.outcome.status = Status::Failed {
                            why: "The check stopped.".to_owned(),
                        }
                    }
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    pub fn view(&self) -> View {
        let ours = &self.places.version;
        let on = self.outcome.kept.is_some();
        if self.busy {
            return View {
                on,
                disabled: true,
                lines: vec!["Checking…".to_owned()],
            };
        }
        let mut disabled = false;
        let mut lines = match &self.outcome.status {
            Status::Looking => vec![],
            Status::Missing => {
                vec![format!(
                    "Not installed. Turn this on to install version {ours}."
                )]
            }
            Status::Found { path, version } => {
                let mut lines = vec![at(version, path)];
                if is_older(version, ours) {
                    lines.push(format!(
                        "Turn this on to update it to {ours} now, and with the app from then on."
                    ));
                }
                lines
            }
            Status::Kept {
                path,
                version,
                changed,
            } => {
                let mut lines = vec![at(version, path)];
                if is_older(ours, version) {
                    lines.push("It is newer than this app, so it was left alone.".to_owned());
                }
                if *changed {
                    lines.push(
                        "Updated. Open terminals and agent sessions may need a restart to use it."
                            .to_owned(),
                    );
                }
                lines.extend(self.path_hint(path));
                lines
            }
            Status::Fixed { path, why } => {
                // Switching it off always works.
                disabled = !on;
                vec![
                    path.display().to_string(),
                    format!("cboard cannot update this one: {why}."),
                ]
            }
            Status::Failed { why } => vec![why.clone()],
        };
        if !self.outcome.others.is_empty() {
            let others: Vec<String> = self
                .outcome
                .others
                .iter()
                .map(|path| path.display().to_string())
                .collect();
            lines.push(format!("Not updated by cboard: {}", others.join(", ")));
        }
        View {
            on,
            disabled,
            lines,
        }
    }

    /// The line a shell needs to find the command in cboard's own folder.
    fn path_hint(&self, path: &Path) -> Option<String> {
        let own = path == self.places.own.join(NAME);
        (own && !path_env::KNOWN_TO_SHELLS).then(|| {
            format!(
                "If a terminal does not find it, add this line to your shell's settings: \
                 export PATH=\"{}:$PATH\"",
                self.places.own.display()
            )
        })
    }
}

fn at(version: &str, path: &Path) -> String {
    format!("Version {version} · {}", path.display())
}

#[cfg(test)]
mod tests {
    use super::super::tests::Home;
    use super::*;
    use crate::{
        model::Surface,
        prefs::{load_prefs, save_prefs, AppPrefs, GPUI_PREFS_FILE},
        shell_view::{register_keybindings, CboardApp, LaunchConfig},
    };
    use gpui_kit::{base::Root, px, size, test::TestWindowExt, TestAppContext, WindowHandle};
    use std::time::{Duration, Instant};

    const SWITCH: &str = "settings-cli-switch";

    struct Screen {
        window: WindowHandle<Root>,
        prefs: PathBuf,
    }

    impl Screen {
        /// Settings of an app that keeps `kept` up to date.
        fn open(cx: &mut TestAppContext, home: &Home, kept: Option<PathBuf>) -> Self {
            cx.executor().allow_parking();
            cx.update(|cx| {
                gpui_kit::init(cx);
                register_keybindings(cx);
            });
            let prefs = home.dir.path().join(GPUI_PREFS_FILE);
            let initial_prefs = AppPrefs {
                cli_tool: kept,
                ..AppPrefs::default()
            };
            save_prefs(&prefs, &initial_prefs).unwrap();
            let config = LaunchConfig {
                server_url: "http://127.0.0.1:1".into(),
                prefs_path: Some(prefs.clone()),
                initial_prefs,
                initial_surface: Some(Surface::Settings),
                cli_tool: Some(home.places.clone()),
                ..LaunchConfig::default()
            };
            let window = cx.open_window(size(px(1280.0), px(820.0)), |window, cx| {
                let view = cx.new(|cx| CboardApp::new(config, false, window, cx));
                Root::new(view, window, cx)
            });
            let screen = Self { window, prefs };
            screen.settle(cx);
            screen
        }

        fn settle(&self, cx: &mut TestAppContext) {
            let deadline = Instant::now() + Duration::from_secs(20);
            loop {
                cx.run_until_parked();
                if cx.update(|cx| !cx.global::<Shared>().0.read(cx).busy) {
                    return;
                }
                assert!(Instant::now() < deadline, "still busy");
                std::thread::sleep(Duration::from_millis(5));
            }
        }

        fn says(&self, cx: &mut TestAppContext) -> String {
            cx.update_window(self.window.into(), |_, window, cx| {
                window.render_frame(cx);
                window
                    .find("settings-cli-status")
                    .label()
                    .unwrap()
                    .to_owned()
            })
            .unwrap()
        }

        fn click(&self, cx: &mut TestAppContext) {
            cx.update_window(self.window.into(), |_, window, cx| {
                window.render_frame(cx);
                window.click(SWITCH, cx);
            })
            .unwrap();
            self.settle(cx);
        }

        fn saved(&self) -> Option<PathBuf> {
            load_prefs(&self.prefs).cli_tool
        }
    }

    #[gpui_kit::test]
    fn the_switch_updates_the_command_and_is_remembered(cx: &mut TestAppContext) {
        let home = Home::new().with("a", "0.5.0");
        let screen = Screen::open(cx, &home, None);
        let says = screen.says(cx);
        assert!(says.starts_with(&at("0.5.0", &home.tool("a"))), "{says}");
        assert!(says.contains("update it to 0.6.0"), "{says}");
        assert_eq!(home.version("a").as_deref(), Some("0.5.0"));

        screen.click(cx);
        let says = screen.says(cx);
        assert!(says.starts_with(&at("0.6.0", &home.tool("a"))), "{says}");
        assert_eq!(home.version("a").as_deref(), Some("0.6.0"));
        assert_eq!(screen.saved(), Some(home.tool("a")));

        // Off again leaves the command there.
        screen.click(cx);
        assert_eq!(home.version("a").as_deref(), Some("0.6.0"));
        assert_eq!(screen.saved(), None);
        assert_eq!(screen.says(cx), at("0.6.0", &home.tool("a")));
    }

    #[gpui_kit::test]
    fn a_newer_app_updates_a_kept_command_as_it_opens(cx: &mut TestAppContext) {
        let home = Home::new().with("a", "0.5.0");
        let screen = Screen::open(cx, &home, Some(home.tool("a")));
        assert_eq!(home.version("a").as_deref(), Some("0.6.0"));
        assert_eq!(screen.saved(), Some(home.tool("a")));
        assert!(screen.says(cx).contains("Updated"));
    }

    #[gpui_kit::test]
    fn a_removed_command_turns_the_switch_off(cx: &mut TestAppContext) {
        let home = Home::new();
        let screen = Screen::open(cx, &home, Some(home.tool("a")));
        assert_eq!(screen.saved(), None);
        assert!(screen.says(cx).starts_with("Not installed"));

        screen.click(cx);
        assert_eq!(home.version("own/bin").as_deref(), Some("0.6.0"));
        assert_eq!(screen.saved(), Some(home.tool("own/bin")));
        assert_eq!(
            screen.says(cx).contains("export PATH="),
            !cfg!(windows),
            "{}",
            screen.says(cx)
        );
    }

    #[gpui_kit::test]
    fn a_command_the_app_cannot_replace_disables_the_switch(cx: &mut TestAppContext) {
        let home = Home::new();
        std::fs::write(home.tool("a"), "something else").unwrap();
        let screen = Screen::open(cx, &home, None);
        assert!(screen.says(cx).contains("cannot update"));
        screen.click(cx);
        assert_eq!(screen.saved(), None);
        assert_eq!(
            std::fs::read_to_string(home.tool("a")).unwrap(),
            "something else"
        );
    }

    /// The app may quit before the work ends.
    #[gpui_kit::test]
    fn the_choice_is_saved_at_the_click(cx: &mut TestAppContext) {
        let mut home = Home::new().with("a", "0.5.0");
        home.places.ask = |program| {
            std::thread::sleep(Duration::from_millis(200));
            super::super::tests::read_version(program)
        };
        let screen = Screen::open(cx, &home, None);
        for saved in [Some(home.tool("a")), None] {
            // Read before the executor runs again, so the result cannot have been taken in yet.
            cx.update_window(screen.window.into(), |_, window, cx| {
                window.render_frame(cx);
                window.click(SWITCH, cx);
            })
            .unwrap();
            assert_eq!(screen.saved(), saved);
            assert!(cx.update(|cx| cx.global::<Shared>().0.read(cx).busy));
            screen.settle(cx);
            assert_eq!(screen.saved(), saved);
        }
    }

    #[gpui_kit::test]
    fn a_kept_command_that_became_fixed_can_be_let_go(cx: &mut TestAppContext) {
        let home = Home::new();
        std::fs::write(home.tool("a"), "something else").unwrap();
        let screen = Screen::open(cx, &home, Some(home.tool("a")));
        assert_eq!(screen.saved(), Some(home.tool("a")));
        screen.click(cx);
        assert_eq!(screen.saved(), None);
    }

    #[gpui_kit::test]
    fn an_app_without_the_command_shows_no_switch(cx: &mut TestAppContext) {
        let home = Home::new();
        cx.update(|cx| assert!(Keeper::shared(None, Some(home.tool("a")), cx).is_none()));
    }
}
