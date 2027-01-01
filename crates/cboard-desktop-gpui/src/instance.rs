//! One running app per data folder. The first one holds a lock on `desktop.lock`; starting cboard
//! again asks that one to show its window, which also brings it back from the tray.

use std::{
    fs::{File, TryLockError},
    io::{Read, Write},
    net::{Ipv4Addr, SocketAddr, TcpListener, TcpStream},
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

const LOCK_FILE: &str = "desktop.lock";
/// `<port> <pid> <token>` of the app that holds the lock.
const ADDRESS_FILE: &str = "desktop.instance";
const REPLY: &[u8] = b"cboard-ok";
const IO_TIMEOUT: Duration = Duration::from_secs(2);
/// How long `on_show` may take: the other launch stops listening after `IO_TIMEOUT`.
pub const SHOW_WAIT: Duration = Duration::from_millis(1500);
const RETRY: Duration = Duration::from_millis(100);

/// INV: while this lives, no other app starts on the same data folder.
pub struct Instance {
    address: PathBuf,
    /// What this app wrote to `address`.
    line: String,
    /// Released by the system when the process ends, however it ends.
    _lock: Option<File>,
}

impl Drop for Instance {
    fn drop(&mut self) {
        // Without a lock another app may have replaced it.
        if std::fs::read_to_string(&self.address).is_ok_and(|line| line == self.line) {
            let _ = std::fs::remove_file(&self.address);
        }
    }
}

pub enum Claim {
    /// This is the app for the data folder.
    First(Instance),
    /// Another one runs and was asked to show its window.
    Shown,
}

/// Becomes the app for `data_dir`, or asks the running one to show itself. `on_show` runs on its
/// own thread each time another launch asks this app to, and returns whether the app will show its
/// window. An app that is still starting or quitting says no; the other launch keeps trying for
/// `wait`, until it is shown or can take over the folder.
pub fn claim(
    data_dir: &Path,
    wait: Duration,
    on_show: impl Fn() -> bool + Send + 'static,
) -> Result<Claim, String> {
    std::fs::create_dir_all(data_dir)
        .map_err(|e| format!("cannot create {}: {e}", data_dir.display()))?;
    let lock_path = data_dir.join(LOCK_FILE);
    let address = data_dir.join(ADDRESS_FILE);
    let lock = File::options()
        .create(true)
        .truncate(false)
        .write(true)
        .open(&lock_path)
        .map_err(|e| format!("cannot open {}: {e}", lock_path.display()))?;
    let deadline = Instant::now() + wait;
    loop {
        match lock.try_lock() {
            Ok(()) => return first(address, Some(lock), on_show),
            Err(TryLockError::WouldBlock) => {
                if ask_to_show(&address) {
                    return Ok(Claim::Shown);
                }
            }
            Err(TryLockError::Error(e)) => {
                // Some network folders have no locks. Starting is better than refusing to.
                if ask_to_show(&address) {
                    return Ok(Claim::Shown);
                }
                cboard_core::log_error!("cboard: cannot lock {}: {e}", lock_path.display());
                return first(address, None, on_show);
            }
        }
        if Instant::now() >= deadline {
            return Err(
                "cboard is already running but does not answer. Quit it and start it again."
                    .to_owned(),
            );
        }
        std::thread::sleep(RETRY);
    }
}

fn first(
    address: PathBuf,
    lock: Option<File>,
    on_show: impl Fn() -> bool + Send + 'static,
) -> Result<Claim, String> {
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))
        .map_err(|e| format!("cannot listen on the loopback address: {e}"))?;
    let port = listener.local_addr().map_err(|e| e.to_string())?.port();
    let mut token = [0u8; 32];
    getrandom::fill(&mut token).map_err(|e| format!("no system randomness: {e}"))?;
    let token: String = token.iter().map(|b| format!("{b:02x}")).collect();
    let line = format!("{port} {} {token}", std::process::id());
    crate::runtime::write_secret_file(&address, line.as_bytes())
        .map_err(|e| format!("cannot write {}: {e}", address.display()))?;
    std::thread::Builder::new()
        .name("cboard-instance".to_owned())
        .spawn(move || {
            for stream in listener.incoming().flatten() {
                let _ = answer(stream, token.as_bytes(), &on_show);
            }
        })
        .map_err(|e| format!("cannot start a thread: {e}"))?;
    Ok(Claim::First(Instance {
        address,
        line,
        _lock: lock,
    }))
}

/// Only a process that can read the data folder knows the token.
fn answer(mut stream: TcpStream, token: &[u8], on_show: &impl Fn() -> bool) -> std::io::Result<()> {
    stream.set_read_timeout(Some(IO_TIMEOUT))?;
    stream.set_write_timeout(Some(IO_TIMEOUT))?;
    let mut sent = vec![0u8; token.len()];
    stream.read_exact(&mut sent)?;
    if sent != token {
        return Err(std::io::ErrorKind::PermissionDenied.into());
    }
    if on_show() {
        stream.write_all(REPLY)?;
    }
    Ok(())
}

fn ask_to_show(address: &Path) -> bool {
    let Ok(line) = std::fs::read_to_string(address) else {
        return false;
    };
    let mut parts = line.split_whitespace();
    let (Some(Ok(port)), Some(Ok(pid)), Some(token)) = (
        parts.next().map(str::parse::<u16>),
        parts.next().map(str::parse::<u32>),
        parts.next(),
    ) else {
        return false;
    };
    allow_foreground(pid);
    let ask = || -> std::io::Result<bool> {
        let to = SocketAddr::from((Ipv4Addr::LOCALHOST, port));
        let mut stream = TcpStream::connect_timeout(&to, IO_TIMEOUT)?;
        stream.set_read_timeout(Some(IO_TIMEOUT))?;
        stream.set_write_timeout(Some(IO_TIMEOUT))?;
        stream.write_all(token.as_bytes())?;
        let mut reply = [0u8; REPLY.len()];
        stream.read_exact(&mut reply)?;
        Ok(reply == REPLY)
    };
    ask().unwrap_or(false)
}

/// Windows lets only the program the user just started bring a window to the front. This hands
/// that right to the app already running.
#[cfg(windows)]
fn allow_foreground(pid: u32) {
    // SAFETY: takes a process id by value; it fails without effect when the id is not valid.
    unsafe { windows_sys::Win32::UI::WindowsAndMessaging::AllowSetForegroundWindow(pid) };
}

#[cfg(not(windows))]
fn allow_foreground(_pid: u32) {}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc;

    const WAIT: Duration = Duration::from_secs(10);

    fn first_of(claim: Claim) -> Instance {
        match claim {
            Claim::First(i) => i,
            Claim::Shown => panic!("another app holds the folder"),
        }
    }

    #[test]
    fn a_second_start_shows_the_first_app() {
        let dir = tempfile::tempdir().unwrap();
        let (tx, rx) = mpsc::channel();
        let _app = first_of(claim(dir.path(), WAIT, move || tx.send(()).is_ok()).unwrap());
        for _ in 0..2 {
            let second = claim(dir.path(), WAIT, || -> bool {
                panic!("the second app must not listen")
            });
            assert!(matches!(second.unwrap(), Claim::Shown));
            rx.recv_timeout(WAIT).expect("the first app was not asked");
        }
    }

    #[test]
    fn the_folder_is_free_again_after_the_app_ends() {
        let dir = tempfile::tempdir().unwrap();
        drop(first_of(claim(dir.path(), WAIT, || true).unwrap()));
        assert!(!dir.path().join(ADDRESS_FILE).exists());
        first_of(claim(dir.path(), WAIT, || true).unwrap());
    }

    #[test]
    fn a_start_waits_for_an_app_that_is_quitting() {
        let dir = tempfile::tempdir().unwrap();
        let old = first_of(claim(dir.path(), WAIT, || true).unwrap());
        // Still holding the lock, but no longer reachable.
        std::fs::remove_file(dir.path().join(ADDRESS_FILE)).unwrap();
        let path = dir.path().to_path_buf();
        let start = std::thread::spawn(move || claim(&path, WAIT, || true).map(first_of));
        std::thread::sleep(RETRY * 2);
        drop(old);
        start.join().unwrap().expect("the folder was let go of");
    }

    #[test]
    fn a_start_during_a_quit_becomes_the_app() {
        let dir = tempfile::tempdir().unwrap();
        let (tx, rx) = mpsc::channel();
        // Quitting: still reachable, but it will not show a window again.
        let refuse = move || {
            let _ = tx.send(());
            false
        };
        let old = first_of(claim(dir.path(), WAIT, refuse).unwrap());
        let path = dir.path().to_path_buf();
        let start = std::thread::spawn(move || claim(&path, WAIT, || true).map(first_of));
        rx.recv_timeout(WAIT).expect("the old app was not asked");
        drop(old);
        start.join().unwrap().expect("the new launch was lost");
    }

    #[test]
    fn an_app_leaves_the_address_of_another_one() {
        let dir = tempfile::tempdir().unwrap();
        let app = first_of(claim(dir.path(), WAIT, || true).unwrap());
        let address = dir.path().join(ADDRESS_FILE);
        std::fs::write(&address, "1 2 other").unwrap();
        drop(app);
        assert_eq!(std::fs::read_to_string(&address).unwrap(), "1 2 other");
    }

    #[test]
    fn an_app_that_does_not_answer_is_an_error() {
        let dir = tempfile::tempdir().unwrap();
        let _app = first_of(claim(dir.path(), WAIT, || true).unwrap());
        std::fs::remove_file(dir.path().join(ADDRESS_FILE)).unwrap();
        let second = claim(dir.path(), Duration::ZERO, || true);
        assert!(matches!(second, Err(e) if e.contains("already running")));
    }

    #[test]
    fn a_wrong_token_shows_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let (tx, rx) = mpsc::channel();
        let _app = first_of(claim(dir.path(), WAIT, move || tx.send(()).is_ok()).unwrap());
        let address = dir.path().join(ADDRESS_FILE);
        let line = std::fs::read_to_string(&address).unwrap();
        let (head, token) = line.rsplit_once(' ').unwrap();
        let wrong = "0".repeat(token.len());
        std::fs::write(&address, format!("{head} {wrong}")).unwrap();
        assert!(!ask_to_show(&address));
        assert!(rx.try_recv().is_err());
    }

    #[test]
    fn apps_on_different_folders_do_not_meet() {
        let (a, b) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let _a = first_of(claim(a.path(), WAIT, || true).unwrap());
        let _b = first_of(claim(b.path(), WAIT, || true).unwrap());
    }
}
