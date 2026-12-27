//! The `cboard` command: finding the copy a terminal runs, and replacing it with the one that came
//! with this app.
//!
//! INV: a copy is replaced only after the user turned that on, and never by an older one. Whatever
//! goes wrong, a working copy stays.

pub mod keeper;
pub mod path_env;

use crate::install::scratch_named;
use cboard_release::is_older;
use std::{
    fs,
    io::{self, Read as _},
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::mpsc,
    time::Duration,
};

/// Folders next to a command for the new copy and the old one. A running program can be moved into
/// one on Windows, but not deleted, so an old copy may stay there until a later start.
const WORK: &str = ".cboard-cli-";
/// In such a folder, the copy that was at the command's place. While it has this name, it may be the
/// only one.
const OLD: &str = "old";
/// A virus scanner reads a new program before it runs.
const ANSWER_WAIT: Duration = Duration::from_secs(20);

/// The command's file name.
pub const NAME: &str = if cfg!(windows) {
    "cboard.exe"
} else {
    "cboard"
};
/// What the installers call it, because the app itself is `cboard`.
pub const BUNDLED: &str = if cfg!(windows) {
    "cboard-cli.exe"
} else {
    "cboard-cli"
};

/// Where to look, and what to install.
#[derive(Debug, Clone)]
pub struct Places {
    /// The command that came with this app, and its version.
    pub bundled: PathBuf,
    pub version: String,
    /// The folders a terminal looks in, in order, then those commands are often in.
    pub search: Vec<PathBuf>,
    /// Where the command goes when there is none.
    pub own: PathBuf,
    /// A file that is the app itself, whatever its name.
    pub app: Option<PathBuf>,
    /// The version a program says it has; None when it is not the `cboard` command.
    pub ask: fn(&Path) -> Option<String>,
    /// Makes terminals look in a folder.
    pub add_to_path: fn(&Path) -> Result<(), String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum Status {
    #[default]
    Looking,
    Missing,
    /// There is one, and nobody asked the app to update it.
    Found {
        path: PathBuf,
        version: String,
    },
    /// The app keeps it up to date.
    Kept {
        path: PathBuf,
        version: String,
        /// It was installed or replaced just now.
        changed: bool,
    },
    /// The app does not replace it.
    Fixed {
        path: PathBuf,
        why: &'static str,
    },
    Failed {
        why: String,
    },
}

/// What was found or done.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Outcome {
    pub status: Status,
    /// The copy the app keeps up to date from now on.
    pub kept: Option<PathBuf>,
    /// Other `cboard` commands.
    pub others: Vec<PathBuf>,
}

impl Places {
    /// None when this app came without the command, as a dev build does.
    pub fn detect() -> Option<Self> {
        let exe = std::env::current_exe().ok()?;
        let bundled = exe.parent()?.join(BUNDLED);
        let var = |name| std::env::var_os(name).filter(|v| !v.is_empty());
        let home = PathBuf::from(var(if cfg!(windows) { "USERPROFILE" } else { "HOME" })?);
        let own = match var("LOCALAPPDATA") {
            Some(local) if cfg!(windows) => PathBuf::from(local).join(r"Programs\cboard\bin"),
            _ => home.join(".cboard").join("bin"),
        };
        // An app opened from the desktop may not get the terminal's PATH.
        let mut search: Vec<PathBuf> = var("PATH")
            .map(|path| std::env::split_paths(&path).collect())
            .unwrap_or_default();
        search.extend([home.join(".cargo/bin"), home.join(".local/bin")]);
        if cfg!(target_os = "macos") {
            search.extend(["/opt/homebrew/bin", "/usr/local/bin"].map(PathBuf::from));
        }
        search.push(own.clone());
        bundled.is_file().then(|| Self {
            bundled,
            version: env!("CARGO_PKG_VERSION").to_owned(),
            search,
            own,
            app: var("APPIMAGE").map(PathBuf::from),
            ask,
            add_to_path: path_env::add,
        })
    }

    /// Whether the program at `at` is the app, which is called cboard too and would open.
    fn is_app(&self, at: &Path) -> bool {
        // The app keeps the command next to itself.
        at.with_file_name(BUNDLED).is_file()
            || self.app.as_ref().is_some_and(|app| {
                let real = |path: &Path| path.canonicalize().ok();
                real(app).is_some_and(|app| real(at) == Some(app))
            })
            || is_app_image(at)
    }

    /// Every `cboard` command, in the order a terminal looks.
    fn copies(&self) -> Vec<PathBuf> {
        let mut seen = Vec::new();
        let mut copies = Vec::new();
        for folder in self.search.iter().filter(|f| f.is_absolute()) {
            let Ok(real) = folder.canonicalize() else {
                continue;
            };
            let at = folder.join(NAME);
            if !seen.contains(&real) && at.is_file() && !self.is_app(&at) {
                copies.push(at);
            }
            seen.push(real);
        }
        copies
    }

    fn others(&self, than: &Path) -> Vec<PathBuf> {
        let mut copies = self.copies();
        copies.retain(|at| at != than);
        copies
    }

    /// What there is, changing nothing.
    fn look(&self) -> Outcome {
        let Some(path) = self.copies().into_iter().next() else {
            return Outcome {
                status: Status::Missing,
                ..Outcome::default()
            };
        };
        let others = self.others(&path);
        let status = match replaceable(&path) {
            Err(status) => status,
            Ok(()) => match (self.ask)(&path) {
                Some(version) => Status::Found { path, version },
                None => Status::Fixed {
                    path,
                    why: "it does not answer as the cboard command",
                },
            },
        };
        Outcome {
            status,
            kept: None,
            others,
        }
    }

    /// Brings the copy at `at` up to date. The user chose that, so only the user ends it.
    fn keep(&self, at: &Path) -> Outcome {
        Outcome {
            status: self
                .update(at)
                .and_then(|status| self.seen_to_path(at).map(|()| status))
                .unwrap_or_else(|failed| failed),
            kept: Some(at.to_owned()),
            others: self.others(at),
        }
    }

    fn update(&self, at: &Path) -> Result<Status, Status> {
        if self.is_app(at) {
            return Err(Status::Fixed {
                path: at.to_owned(),
                why: "it is the app itself",
            });
        }
        replaceable(at)?;
        let failed = |why| Status::Failed { why };
        let path = at.to_owned();
        let old = (self.ask)(at).ok_or_else(|| {
            failed(format!(
                "{} does not answer as the cboard command, so it was left alone.",
                at.display()
            ))
        })?;
        let changed = is_older(&old, &self.version);
        if changed {
            put(self, at, move_file)
                .map_err(|why| failed(format!("{why} The version before was {old}.")))?;
        }
        Ok(Status::Kept {
            path,
            version: if changed { self.version.clone() } else { old },
            changed,
        })
    }

    /// Makes terminals find a copy in cboard's own folder. Each time, because it may have failed.
    fn seen_to_path(&self, at: &Path) -> Result<(), Status> {
        if at != self.own.join(NAME) {
            return Ok(());
        }
        (self.add_to_path)(&self.own).map_err(|why| Status::Failed {
            why: format!(
                "It is installed, but {} could not be added to your PATH: {why}.",
                self.own.display()
            ),
        })
    }

    fn install(&self) -> Outcome {
        let at = self.own.join(NAME);
        let put = fs::create_dir_all(&self.own)
            .map_err(not_put)
            .and_then(|()| put(self, &at, move_file));
        match put {
            Ok(()) => {
                let mut outcome = self.keep(&at);
                if let Status::Kept { changed, .. } = &mut outcome.status {
                    *changed = true;
                }
                outcome
            }
            Err(why) => Outcome {
                status: Status::Failed { why },
                ..Outcome::default()
            },
        }
    }
}

/// Looks, and brings the copy the user asked to keep (`kept`) up to date.
pub fn start(places: &Places, kept: Option<&Path>) -> Outcome {
    // Also with nothing kept: the app may have ended before that was saved.
    let own = places.search.iter().map(|folder| folder.join(NAME));
    for at in own.chain(kept.map(Path::to_owned)) {
        tidy(&at);
    }
    match kept {
        Some(at) if !is_removed(at) => places.keep(at),
        _ => places.look(),
    }
}

/// The user removed it, so it does not come back by itself. Not when its folder is gone too: that may
/// be a drive that is away.
fn is_removed(at: &Path) -> bool {
    is_missing(at) && at.parent().is_some_and(Path::is_dir)
}

fn is_missing(at: &Path) -> bool {
    at.symlink_metadata()
        .is_err_and(|e| e.kind() == io::ErrorKind::NotFound)
}

/// The user asked the app to keep the command up to date: takes over the one there is, or installs
/// one.
pub fn turn_on(places: &Places) -> Outcome {
    let found = places.look();
    match &found.status {
        Status::Missing => places.install(),
        Status::Found { path, .. } => places.keep(path),
        _ => found,
    }
}

/// What to say when the copy at `at` cannot be replaced.
fn replaceable(at: &Path) -> Result<(), Status> {
    let fixed = |why| Status::Fixed {
        path: at.to_owned(),
        why,
    };
    let failed = |e: io::Error| Status::Failed {
        why: format!("{} cannot be updated now: {e}.", at.display()),
    };
    if at.symlink_metadata().map_err(failed)?.is_symlink() {
        return Err(fixed("it is a link to another file"));
    }
    let folder = at.parent().unwrap_or(at);
    match scratch_named(folder, WORK).and_then(fs::remove_dir) {
        Ok(()) => Ok(()),
        Err(e) => match e.kind() {
            io::ErrorKind::PermissionDenied | io::ErrorKind::ReadOnlyFilesystem => {
                Err(fixed("its folder is protected"))
            }
            _ => Err(failed(e)),
        },
    }
}

/// An AppImage says so in its first bytes. The `cboard` command never is one.
fn is_app_image(at: &Path) -> bool {
    let mut head = [0; 11];
    let read = fs::File::open(at).and_then(|mut file| file.read_exact(&mut head));
    read.is_ok() && head.starts_with(b"\x7fELF") && head.ends_with(b"AI\x02")
}

/// Ends what an interrupted [`put`] left next to `at`: the old copy goes back.
fn tidy(at: &Path) {
    let Some(entries) = at.parent().and_then(|folder| fs::read_dir(folder).ok()) else {
        return;
    };
    for entry in entries.flatten() {
        if entry.file_name().to_string_lossy().starts_with(WORK) {
            let work = entry.path();
            if is_missing(at) && work.join(OLD).is_file() {
                let _ = move_file(&work.join(OLD), at);
            }
            remove_work(&work, at);
        }
    }
}

/// Removes a work folder, but never the only copy of the command.
fn remove_work(work: &Path, at: &Path) {
    if at.is_file() || is_missing(&work.join(OLD)) {
        let _ = fs::remove_dir_all(work);
    }
}

fn not_put(e: impl std::fmt::Display) -> String {
    format!("The command could not be installed: {e}.")
}

/// Puts a copy of `bundled` at `at`, keeping the old one until that has worked. `rename` does the
/// steps that change what is at `at`.
pub fn put(
    places: &Places,
    at: &Path,
    mut rename: impl FnMut(&Path, &Path) -> io::Result<()>,
) -> Result<(), String> {
    let folder = at.parent().ok_or_else(|| not_put("it has no folder"))?;
    let work = scratch_named(folder, WORK).map_err(not_put)?;
    let (new, old) = (work.join(NAME), work.join(OLD));
    let result = (|| {
        copy_program(&places.bundled, &new).map_err(not_put)?;
        if (places.ask)(&new).as_ref() != Some(&places.version) {
            return Err(not_put("the new version does not run here"));
        }
        // Windows does not replace a running program, but lets it be moved.
        let aside = cfg!(windows) && at.exists();
        if aside {
            rename(at, &old).map_err(not_put)?;
        }
        rename(&new, at).map_err(|e| {
            if aside && move_file(&old, at).is_err() {
                return format!("{} The old one is {}.", not_put(e), old.display());
            }
            not_put(e)
        })?;
        if aside {
            // It stays while it runs. Under this name no later start takes it for the only copy.
            let _ = move_file(&old, &work.join("replaced"));
        }
        Ok(())
    })();
    remove_work(&work, at);
    result
}

/// The contents alone: macOS would refuse a copy that is still marked as downloaded.
fn copy_program(from: &Path, to: &Path) -> io::Result<()> {
    let mut file = fs::File::create_new(to)?;
    io::copy(&mut fs::File::open(from)?, &mut file)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        file.set_permissions(fs::Permissions::from_mode(0o755))?;
    }
    file.sync_all()
}

/// Tries for a second on Windows: a virus scanner may have the file open.
fn move_file(from: &Path, to: &Path) -> io::Result<()> {
    let mut tries = if cfg!(windows) { 10 } else { 0 };
    loop {
        match fs::rename(from, to) {
            Err(_) if tries > 0 => tries -= 1,
            result => return result,
        }
        std::thread::sleep(Duration::from_millis(100));
    }
}

/// The version `program` prints, when it is the `cboard` command.
pub fn ask(program: &Path) -> Option<String> {
    let mut command = Command::new(program);
    command
        .arg("--version")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        command.creation_flags(CREATE_NO_WINDOW);
    }
    let mut tries = 0;
    let mut child = loop {
        match command.spawn() {
            Ok(child) => break child,
            // A process started meanwhile still holds the file that was just written.
            Err(e) if e.kind() == io::ErrorKind::ExecutableFileBusy && tries < 20 => {
                tries += 1;
                std::thread::sleep(Duration::from_millis(50));
            }
            Err(_) => return None,
        }
    };
    let stdout = child.stdout.take()?;
    let (tell, answer) = mpsc::channel();
    std::thread::spawn(move || {
        let mut text = String::new();
        let _ = stdout.take(256).read_to_string(&mut text);
        let _ = tell.send(text);
    });
    let text = answer.recv_timeout(ANSWER_WAIT);
    let _ = child.kill();
    let _ = child.wait();
    let text = text.ok()?;
    let version = text.trim().strip_prefix("cboard ")?;
    let is_version = version.starts_with(|c: char| c.is_ascii_digit()) && !version.contains(' ');
    is_version.then(|| version.to_owned())
}

#[cfg(test)]
mod tests;
