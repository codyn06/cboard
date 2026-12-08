//! Subprocesses for connect (git, agy, codex): no shell, a timeout, killed on expiry.

use std::io::Read;
use std::path::PathBuf;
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
    let mut exts = vec![String::new()];
    if cfg!(windows) {
        let pathext = std::env::var("PATHEXT").unwrap_or_else(|_| ".EXE;.CMD".into());
        exts.extend(
            pathext
                .split(';')
                .filter(|e| !e.is_empty())
                .map(String::from),
        );
    }
    std::env::split_paths(&path)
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
