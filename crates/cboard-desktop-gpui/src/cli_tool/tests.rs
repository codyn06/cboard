use super::*;
use std::fs;

/// Programs here are text files: `cboard 1.2.3`.
pub(super) fn read_version(program: &Path) -> Option<String> {
    let text = fs::read_to_string(program).ok()?;
    text.strip_prefix("cboard ").map(str::to_owned)
}

pub(super) struct Home {
    pub dir: tempfile::TempDir,
    pub places: Places,
}

impl Home {
    /// An app that came with 0.6.0; terminals look in `a`, then `b`.
    pub fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let at = |name: &str| dir.path().join(name);
        for folder in ["app", "a", "b"] {
            fs::create_dir(at(folder)).unwrap();
        }
        fs::write(at("app").join(NAME), "the app").unwrap();
        fs::write(at("app").join(BUNDLED), "cboard 0.6.0").unwrap();
        let places = Places {
            bundled: at("app").join(BUNDLED),
            version: "0.6.0".into(),
            search: vec![at("app"), at("a"), at("b"), at("own/bin")],
            own: at("own/bin"),
            app: None,
            ask: read_version,
            add_to_path: |folder| fs::write(folder.join("on-path"), "").map_err(|e| e.to_string()),
        };
        Self { dir, places }
    }

    pub fn tool(&self, folder: &str) -> PathBuf {
        self.dir.path().join(folder).join(NAME)
    }

    pub fn with(self, folder: &str, version: &str) -> Self {
        fs::write(self.tool(folder), format!("cboard {version}")).unwrap();
        self
    }

    pub fn version(&self, folder: &str) -> Option<String> {
        read_version(&self.tool(folder))
    }

    fn names(&self, folder: &str) -> Vec<String> {
        let entries = fs::read_dir(self.dir.path().join(folder)).unwrap();
        let mut names: Vec<String> = entries
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        names.sort();
        names
    }

    fn kept(&self, folder: &str, version: &str, changed: bool) -> Outcome {
        Outcome {
            status: Status::Kept {
                path: self.tool(folder),
                version: version.into(),
                changed,
            },
            kept: Some(self.tool(folder)),
            others: vec![],
        }
    }
}

#[test]
fn a_start_replaces_nothing_the_user_did_not_hand_over() {
    let home = Home::new().with("a", "0.5.0");
    let out = start(&home.places, None);
    let status = Status::Found {
        path: home.tool("a"),
        version: "0.5.0".into(),
    };
    assert_eq!((out.status, out.kept), (status, None));
    assert_eq!(home.version("a").as_deref(), Some("0.5.0"));
}

#[test]
fn the_first_one_on_the_path_counts_and_the_app_does_not() {
    let home = Home::new().with("a", "0.5.0").with("b", "0.4.0");
    let out = start(&home.places, None);
    assert!(matches!(&out.status, Status::Found { path, .. } if *path == home.tool("a")));
    assert_eq!(out.others, [home.tool("b")]);

    // An app installed elsewhere: it has the command next to it.
    fs::write(home.tool("a"), "another app").unwrap();
    fs::write(home.dir.path().join("a").join(BUNDLED), "cboard 0.6.0").unwrap();
    let out = start(&home.places, None);
    assert!(matches!(&out.status, Status::Found { path, .. } if *path == home.tool("b")));
    assert!(out.others.is_empty());

    // An AppImage called cboard.
    let mut places = home.places.clone();
    places.app = Some(home.tool("b"));
    assert_eq!(start(&places, None).status, Status::Missing);
}

#[test]
fn a_kept_one_is_replaced_when_it_is_older() {
    let home = Home::new().with("a", "0.5.0").with("b", "0.4.0");
    let out = start(&home.places, Some(&home.tool("b")));
    let want = Outcome {
        others: vec![home.tool("a")],
        ..home.kept("b", "0.6.0", true)
    };
    assert_eq!(out, want);
    assert_eq!(home.version("b").as_deref(), Some("0.6.0"));
    assert_eq!(home.version("a").as_deref(), Some("0.5.0"));

    // The next start removes what the first one moved aside.
    let out = start(&home.places, Some(&home.tool("b")));
    assert_eq!(out.status, home.kept("b", "0.6.0", false).status);
    assert_eq!(home.names("b"), [NAME]);
}

#[test]
fn a_newer_one_or_a_stranger_is_never_replaced() {
    let home = Home::new().with("a", "0.7.0");
    let kept = home.tool("a");
    assert_eq!(
        start(&home.places, Some(&kept)),
        home.kept("a", "0.7.0", false)
    );
    assert_eq!(turn_on(&home.places), home.kept("a", "0.7.0", false));
    assert_eq!(home.version("a").as_deref(), Some("0.7.0"));

    fs::write(&kept, "something else").unwrap();
    let out = start(&home.places, Some(&kept));
    assert!(matches!(out.status, Status::Failed { .. }), "{out:?}");
    assert_eq!(out.kept, Some(kept.clone()));
    let out = turn_on(&home.places);
    assert!(matches!(out.status, Status::Fixed { .. }), "{out:?}");
    assert_eq!(out.kept, None);
    assert_eq!(fs::read_to_string(&kept).unwrap(), "something else");
}

#[test]
fn one_the_user_removed_does_not_come_back() {
    let home = Home::new();
    let out = start(&home.places, Some(&home.tool("a")));
    assert_eq!((out.status, out.kept), (Status::Missing, None));
    assert!(home.names("a").is_empty());
}

#[test]
fn turning_it_on_takes_over_the_one_there_is() {
    let home = Home::new().with("b", "0.5.0");
    assert_eq!(turn_on(&home.places), home.kept("b", "0.6.0", true));
    assert_eq!(home.version("b").as_deref(), Some("0.6.0"));
    assert!(!home.places.own.exists());
}

#[test]
fn turning_it_on_installs_one_when_there_is_none() {
    let home = Home::new();
    assert_eq!(turn_on(&home.places), home.kept("own/bin", "0.6.0", true));
    assert_eq!(home.names("own/bin"), [NAME, "on-path"]);
}

#[test]
fn one_that_is_not_on_the_path_says_so() {
    let mut home = Home::new();
    home.places.add_to_path = |_| Err("no".into());
    let out = turn_on(&home.places);
    assert!(
        matches!(&out.status, Status::Failed { why } if why.contains("PATH")),
        "{out:?}"
    );
    assert_eq!(out.kept, Some(home.tool("own/bin")));
    assert_eq!(home.version("own/bin").as_deref(), Some("0.6.0"));
}

#[test]
fn a_new_one_that_does_not_run_here_is_not_used() {
    let home = Home::new().with("a", "0.5.0");
    for broken in ["cboard 0.5.9", "garbage"] {
        fs::write(&home.places.bundled, broken).unwrap();
        let out = turn_on(&home.places);
        assert!(matches!(out.status, Status::Failed { .. }), "{out:?}");
        assert_eq!(out.kept, Some(home.tool("a")));
        assert_eq!(home.version("a").as_deref(), Some("0.5.0"));
        assert_eq!(home.names("a"), [NAME]);
    }
    fs::remove_file(home.tool("a")).unwrap();
    let out = turn_on(&home.places);
    assert!(matches!(out.status, Status::Failed { .. }), "{out:?}");
    assert_eq!(out.kept, None);
}

#[test]
fn a_replacement_that_fails_at_any_step_keeps_the_old_one() {
    // Elsewhere than on Windows there is one step.
    for failing in 0..if cfg!(windows) { 2 } else { 1 } {
        let home = Home::new().with("a", "0.5.0");
        let mut step = 0;
        let result = put(&home.places, &home.tool("a"), |from, to| {
            step += 1;
            if step - 1 == failing {
                return Err(io::Error::other("in use"));
            }
            fs::rename(from, to)
        });
        assert!(result.unwrap_err().contains("in use"));
        assert_eq!(home.version("a").as_deref(), Some("0.5.0"), "{failing}");
        assert_eq!(home.names("a"), [NAME], "{failing}");
    }
}

/// Stops [`put`] as if the power went out just before the new copy is in place.
fn cut_short(home: &Home, folder: &str) {
    let at = home.tool(folder);
    let cut = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        put(&home.places, &at, |from, to| {
            assert_ne!(to, at, "the power goes out");
            fs::rename(from, to)
        })
    }));
    assert!(cut.is_err());
    assert_eq!(at.exists(), !cfg!(windows));
}

#[test]
fn a_replacement_that_was_cut_short_is_finished_at_the_next_start() {
    let home = Home::new().with("a", "0.5.0");
    cut_short(&home, "a");
    let out = start(&home.places, Some(&home.tool("a")));
    assert_eq!(out, home.kept("a", "0.6.0", true));
}

#[test]
fn one_that_was_moved_aside_comes_back_even_when_nothing_is_kept() {
    let home = Home::new().with("b", "0.5.0");
    cut_short(&home, "b");
    let out = start(&home.places, None);
    let status = Status::Found {
        path: home.tool("b"),
        version: "0.5.0".into(),
    };
    assert_eq!((out.status, out.kept), (status, None));
    assert_eq!(home.names("b"), [NAME]);
}

/// Something in the way of the restore, as a virus scanner would be.
#[cfg(windows)]
#[test]
fn the_only_copy_is_never_deleted() {
    let home = Home::new().with("a", "0.5.0");
    let at = home.tool("a");
    let mut step = 0;
    let result = put(&home.places, &at, |from, to| {
        step += 1;
        if step == 2 {
            fs::create_dir(&at).unwrap();
            return Err(io::Error::other("in use"));
        }
        fs::rename(from, to)
    });
    assert!(result.unwrap_err().contains("The old one is"));
    tidy(&at);
    fs::remove_dir(&at).unwrap();
    start(&home.places, None);
    assert_eq!(home.version("a").as_deref(), Some("0.5.0"));
}

/// A program that is running can be moved on Windows, but not deleted.
#[cfg(windows)]
#[test]
fn a_copy_that_was_in_use_does_not_come_back_as_an_old_version() {
    let home = Home::new();
    let at = home.tool("a");
    let shell = PathBuf::from(std::env::var_os("SystemRoot").unwrap()).join(r"System32\cmd.exe");
    fs::copy(shell, &at).unwrap();
    // It waits for its input.
    let mut running = Command::new(&at)
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .spawn()
        .unwrap();
    put(&home.places, &at, |from, to| fs::rename(from, to)).unwrap();
    assert_eq!(home.version("a").as_deref(), Some("0.6.0"));
    assert_eq!(home.names("a").len(), 2, "the old one is still there");
    fs::remove_file(&at).unwrap();
    let out = start(&home.places, Some(&at));
    running.kill().unwrap();
    running.wait().unwrap();
    assert_eq!((out.status, out.kept), (Status::Missing, None));
}

#[test]
fn a_problem_that_may_pass_does_not_turn_it_off() {
    // A drive that is not there now.
    let home = Home::new();
    let away = home.dir.path().join("away").join(NAME);
    let out = start(&home.places, Some(&away));
    assert!(matches!(out.status, Status::Failed { .. }), "{out:?}");
    assert_eq!(out.kept, Some(away));
}

#[test]
fn the_path_is_seen_to_at_every_start() {
    let mut home = Home::new();
    let works = home.places.add_to_path;
    home.places.add_to_path = |_| Err("no".into());
    turn_on(&home.places);
    let own = home.tool("own/bin");
    let out = start(&home.places, Some(&own));
    assert!(matches!(out.status, Status::Failed { .. }), "{out:?}");
    home.places.add_to_path = works;
    let out = start(&home.places, Some(&own));
    assert_eq!(out, home.kept("own/bin", "0.6.0", false));
    assert_eq!(home.names("own/bin"), [NAME, "on-path"]);
}

#[test]
fn an_appimage_is_not_asked() {
    let home = Home::new().with("b", "0.5.0");
    let mut image = b"\x7fELF\x02\x01\x01\0AI\x02".to_vec();
    image.extend([0; 64]);
    fs::write(home.tool("a"), image).unwrap();
    let out = start(&home.places, None);
    assert!(matches!(&out.status, Status::Found { path, .. } if *path == home.tool("b")));
    assert!(out.others.is_empty());
    let out = start(&home.places, Some(&home.tool("a")));
    assert!(matches!(&out.status, Status::Fixed { why, .. } if why.contains("app")));
}

#[cfg(unix)]
#[test]
fn a_link_is_left_alone() {
    let home = Home::new().with("b", "0.5.0");
    std::os::unix::fs::symlink(home.tool("b"), home.tool("a")).unwrap();
    let out = turn_on(&home.places);
    assert!(matches!(&out.status, Status::Fixed { path, .. } if *path == home.tool("a")));
    assert_eq!(out.kept, None);
    // One that was replaced by a link since: the choice stays the user's.
    let out = start(&home.places, Some(&home.tool("a")));
    assert!(matches!(out.status, Status::Fixed { .. }), "{out:?}");
    assert_eq!(out.kept, Some(home.tool("a")));
    assert_eq!(home.version("b").as_deref(), Some("0.5.0"));
}

/// A program that prints `line`.
fn script(dir: &Path, name: &str, line: &str) -> PathBuf {
    #[cfg(windows)]
    let (path, text) = (
        dir.join(format!("{name}.bat")),
        format!("@echo off\r\n{line}\r\n"),
    );
    #[cfg(unix)]
    let (path, text) = (dir.join(name), format!("#!/bin/sh\n{line}\n"));
    fs::write(&path, text).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
    }
    path
}

#[test]
fn a_program_is_asked_for_its_version() {
    let dir = tempfile::tempdir().unwrap();
    let says = |name: &str, line: &str| ask(&script(dir.path(), name, line));
    let echo_args = if cfg!(windows) {
        "if \"%1\"==\"--version\" echo cboard 0.5.0"
    } else {
        "[ \"$1\" = --version ] && echo cboard 0.5.0"
    };
    assert_eq!(says("good", echo_args).as_deref(), Some("0.5.0"));
    assert_eq!(says("other", "echo clipboard 0.5.0"), None);
    assert_eq!(says("words", "echo cboard is a tool"), None);
    assert_eq!(says("silent", ""), None);
    assert_eq!(ask(&dir.path().join("missing")), None);
}

#[cfg(unix)]
#[test]
fn the_new_one_can_be_run() {
    let home = Home::new();
    let mut places = home.places.clone();
    places.bundled = script(home.dir.path(), "bundled", "echo cboard 0.6.0");
    places.ask = ask;
    let mode = std::os::unix::fs::PermissionsExt::from_mode(0o644);
    fs::set_permissions(&places.bundled, mode).unwrap();
    let out = turn_on(&places);
    assert_eq!(out.status, home.kept("own/bin", "0.6.0", true).status);
}
