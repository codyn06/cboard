//! Temporary folders for tests that leave nothing behind on Windows. Only for dev-dependencies.
//!
//! Windows does not delete a file that is open. A server that a test spawned on its Tokio runtime
//! keeps its database open until the runtime ends, which is after the test has dropped its folder,
//! and `tempfile` ignores that the folder could not be deleted. Here such a folder is deleted when
//! the test's thread ends.

use std::{
    cell::RefCell,
    io,
    path::Path,
    time::{Duration, Instant},
};

/// How long the end of a test waits for its files to be closed.
const PATIENCE: Duration = Duration::from_secs(5);

/// A new temporary folder, like `tempfile::tempdir`.
pub fn tempdir() -> io::Result<TempDir> {
    TempDir::new()
}

/// Like `tempfile::TempDir`, but deleted later when a file in it is still open.
#[derive(Debug)]
pub struct TempDir(Option<tempfile::TempDir>);

impl TempDir {
    pub fn new() -> io::Result<Self> {
        tempfile::tempdir().map(|d| Self(Some(d)))
    }

    pub fn path(&self) -> &Path {
        self.0.as_ref().expect("held until dropped").path()
    }
}

impl AsRef<Path> for TempDir {
    fn as_ref(&self) -> &Path {
        self.path()
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let Some(dir) = self.0.take() else { return };
        if !gone(dir.path()) {
            // Without the list the thread is ending already, and `dir` tries once more by itself.
            let _ = LATER.try_with(|l| l.borrow_mut().0.push(dir));
        }
    }
}

thread_local! {
    static LATER: RefCell<Later> = RefCell::default();
}

#[derive(Default)]
struct Later(Vec<tempfile::TempDir>);

impl Drop for Later {
    fn drop(&mut self) {
        let until = Instant::now() + PATIENCE;
        for dir in self.0.drain(..) {
            while !gone(dir.path()) {
                if Instant::now() > until {
                    eprintln!("left behind, still in use: {}", dir.path().display());
                    break;
                }
                std::thread::sleep(Duration::from_millis(10));
            }
        }
    }
}

/// Deletes the folder; `true` when it is not there any more.
fn gone(path: &Path) -> bool {
    match std::fs::remove_dir_all(path) {
        Ok(()) => true,
        Err(e) => e.kind() == io::ErrorKind::NotFound,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{fs::File, path::PathBuf, sync::mpsc};

    #[test]
    fn a_folder_is_deleted_at_once_when_nothing_is_open() {
        let dir = tempdir().unwrap();
        let path = dir.path().to_path_buf();
        File::create(path.join("a")).unwrap();
        drop(dir);
        assert!(!path.exists());
    }

    /// A file nobody can delete while it is open, on Windows; elsewhere nothing prevents it.
    fn in_use(path: &Path) -> File {
        let mut options = File::options();
        options.write(true).create(true);
        #[cfg(windows)]
        std::os::windows::fs::OpenOptionsExt::share_mode(&mut options, 0);
        options.open(path).unwrap()
    }

    /// The file outlives the folder's owner, as a server on a Tokio runtime does.
    #[test]
    fn a_folder_with_an_open_file_is_deleted_when_the_thread_ends() {
        let (tx, rx) = mpsc::channel::<(PathBuf, File)>();
        let test = std::thread::spawn(move || {
            let dir = tempdir().unwrap();
            let file = in_use(&dir.path().join("a"));
            tx.send((dir.path().to_path_buf(), file)).unwrap();
        });
        let (path, file) = rx.recv().unwrap();
        std::thread::sleep(Duration::from_millis(100));
        assert_eq!(
            path.exists(),
            cfg!(windows),
            "deleted too early or kept without need"
        );
        drop(file);
        test.join().unwrap();
        assert!(!path.exists());
    }
}
