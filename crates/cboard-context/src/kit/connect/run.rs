//! Subprocesses for connect (git, agy, codex): no shell, a timeout, killed on expiry.

use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::mpsc;
use std::time::{Duration, Instant};

/// Every subprocess is killed after this long unless the caller asks for more.
pub const COMMAND_TIMEOUT: Duration = Duration::from_secs(120);

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CmdOut {
    pub status: i32,
    pub stdout: String,
    pub stderr: String,
}

#[derive(Debug, Clone)]
pub struct RunOpts {
    pub cwd: Option<PathBuf>,
    /// Hand over the terminal (an interactive sign-in) instead of capturing output.
    pub inherit: bool,
    pub timeout: Duration,
}

impl Default for RunOpts {
    fn default() -> Self {
        Self {
            cwd: None,
            inherit: false,
            timeout: COMMAND_TIMEOUT,
        }
    }
}

/// The executable `cmd` names on PATH (with PATHEXT on Windows), if any.
fn find_program(cmd: &str) -> Option<PathBuf> {
    let path = std::env::var_os("PATH")?;
    let pathext =
        cfg!(windows).then(|| std::env::var("PATHEXT").unwrap_or_else(|_| ".EXE;.CMD".into()));
    find_in(std::env::split_paths(&path), cmd, pathext.as_deref())
}

/// `find_program` in `dirs`. `pathext` is set on Windows only. Windows cannot run a file without an
/// extension, and npm puts a POSIX script `codex` beside `codex.cmd`, so there the plain name counts
/// only when `cmd` already has an extension.
fn find_in(
    dirs: impl IntoIterator<Item = PathBuf>,
    cmd: &str,
    pathext: Option<&str>,
) -> Option<PathBuf> {
    let mut exts: Vec<&str> = pathext
        .unwrap_or_default()
        .split(';')
        .filter(|e| !e.is_empty())
        .collect();
    if pathext.is_none() || Path::new(cmd).extension().is_some() {
        exts.insert(0, "");
    }
    dirs.into_iter()
        .filter(|dir| !dir.as_os_str().is_empty())
        .flat_map(|dir| exts.iter().map(move |ext| dir.join(format!("{cmd}{ext}"))))
        .find(|candidate| candidate.is_file())
}

/// True when `cmd` is an executable on PATH (no process is started).
pub fn on_path(cmd: &str) -> bool {
    find_program(cmd).is_some()
}

fn drain<R: Read + Send + 'static>(mut pipe: R) -> mpsc::Receiver<String> {
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let mut bytes = Vec::new();
        let _ = pipe.read_to_end(&mut bytes);
        let _ = tx.send(String::from_utf8_lossy(&bytes).into_owned());
    });
    rx
}

/// Runs `cmd` with `args` (never through a shell). Failure to start is status 1 with the reason
/// in stderr; a command still running at the timeout is killed.
pub fn run_command(cmd: &str, args: &[String], opts: &RunOpts) -> CmdOut {
    let program = find_program(cmd).unwrap_or_else(|| PathBuf::from(cmd));
    let mut command = Command::new(program);
    command.args(args);
    if let Some(dir) = &opts.cwd {
        command.current_dir(dir);
    }
    if opts.inherit {
        command
            .stdin(Stdio::inherit())
            .stdout(Stdio::inherit())
            .stderr(Stdio::inherit());
    } else {
        command
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            command.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
        }
    }
    let mut child = match command.spawn() {
        Ok(child) => child,
        Err(e) => {
            return CmdOut {
                status: 1,
                stdout: String::new(),
                stderr: e.to_string(),
            }
        }
    };
    let out = child.stdout.take().map(drain);
    let err = child.stderr.take().map(drain);
    let started = Instant::now();
    let mut timed_out = false;
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status.code().unwrap_or(1),
            Ok(None) if started.elapsed() >= opts.timeout => {
                let _ = child.kill();
                let _ = child.wait();
                timed_out = true;
                break 1;
            }
            Ok(None) => std::thread::sleep(Duration::from_millis(20)),
            Err(_) => break 1,
        }
    };
    // A grandchild may keep a pipe open after the kill: do not wait for it forever.
    let take = |rx: Option<mpsc::Receiver<String>>| {
        rx.and_then(|rx| rx.recv_timeout(Duration::from_secs(2)).ok())
            .unwrap_or_default()
    };
    let stdout = take(out);
    let mut stderr = take(err);
    if timed_out {
        stderr = format!("{cmd} timed out after {} s", opts.timeout.as_secs());
    }
    CmdOut {
        status,
        stdout,
        stderr,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A folder as npm fills it on Windows: a POSIX script without an extension beside the `.cmd`.
    fn npm_bin(cmd_body: &str) -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("codex"), "#!/bin/sh\nexit 1\n").unwrap();
        std::fs::write(dir.path().join("codex.cmd"), cmd_body).unwrap();
        dir
    }

    #[test]
    fn windows_lookup_skips_the_posix_script_that_npm_puts_beside_the_cmd() {
        let npm = npm_bin("");
        let only_script = tempfile::tempdir().unwrap();
        std::fs::write(only_script.path().join("codex"), "#!/bin/sh\n").unwrap();
        let find = |dirs: &[&Path], cmd: &str| {
            find_in(dirs.iter().map(|d| d.to_path_buf()), cmd, Some(".exe;.cmd"))
        };
        let shim = npm.path().join("codex.cmd");
        assert_eq!(find(&[npm.path()], "codex"), Some(shim.clone()));
        // Windows cannot run a file without an extension, so one earlier on PATH does not win either.
        assert_eq!(
            find(&[only_script.path(), npm.path()], "codex"),
            Some(shim.clone())
        );
        assert_eq!(find(&[only_script.path()], "codex"), None);
        // A name that already has its extension is taken as it is.
        assert_eq!(find(&[npm.path()], "codex.cmd"), Some(shim));
    }

    #[test]
    fn lookup_without_pathext_takes_the_plain_name() {
        let npm = npm_bin("");
        assert_eq!(
            find_in([npm.path().to_path_buf()], "codex", None),
            Some(npm.path().join("codex"))
        );
    }

    #[cfg(windows)]
    #[test]
    fn runs_the_cmd_shim_and_passes_its_arguments() {
        let npm = npm_bin("@echo off\r\necho args: %*\r\n");
        // Joining an absolute path to a PATH folder gives that path, so PATH stays untouched.
        let codex = npm.path().join("codex");
        let out = run_command(
            codex.to_str().unwrap(),
            &["mcp".into(), "list".into()],
            &RunOpts::default(),
        );
        assert_eq!((out.status, out.stderr.as_str()), (0, ""), "{out:?}");
        assert_eq!(out.stdout.trim(), "args: mcp list");
    }
}
