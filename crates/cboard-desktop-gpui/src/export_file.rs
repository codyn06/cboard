//! Saving an export: asking where, then writing without risking a file it was not asked about.

use gpui_kit::{AppContext as _, Context};
use std::{
    fs::File,
    io::{self, Write as _},
    path::{Path, PathBuf},
};

/// What every message about a failed export starts with.
pub const FAILED: &str = "Could not export";

/// The bytes of a scene file by its hash, for the exports that draw pictures. Nothing in the
/// scene refers to a stored file yet.
pub fn no_files(_: &str) -> Option<Vec<u8>> {
    None
}

/// A file ready to be written, and what the user should know about it.
pub struct Exported {
    pub bytes: Vec<u8>,
    pub note: Option<String>,
}

impl From<cboard_export::Output> for Exported {
    fn from(out: cboard_export::Output) -> Self {
        let note = (!out.missing.is_empty()).then(|| {
            let shown: String = out.missing.iter().take(8).collect();
            format!("Exported, but this computer has no font for: {shown}")
        });
        Self {
            bytes: out.bytes,
            note,
        }
    }
}

/// How an export is going.
pub enum Progress {
    Writing,
    Done(Option<String>),
    Failed(String),
}

/// Asks where to save a file suggested as `name`, then makes its bytes and writes them off the
/// main thread. Nothing is reported when the dialog is cancelled.
pub fn save_export<V: 'static>(
    name: &str,
    extension: &'static str,
    make: impl FnOnce() -> Result<Exported, String> + Send + 'static,
    report: impl Fn(&mut V, Progress, &mut Context<V>) + 'static,
    cx: &mut Context<V>,
) {
    let start = std::env::home_dir().unwrap_or_default();
    let chosen = cx.prompt_for_new_path(&start, Some(name));
    cx.spawn(async move |this, cx| {
        let result = match chosen.await {
            Ok(Ok(Some(chosen))) => {
                let _ = this.update(cx, |view, cx| report(view, Progress::Writing, cx));
                cx.background_spawn(async move { write_export(&chosen, extension, make) })
                    .await
            }
            Ok(Err(e)) => Err(format!("{FAILED}: the save dialog did not open: {e}")),
            // Cancelled.
            Ok(Ok(None)) | Err(_) => return,
        };
        let progress = result.map_or_else(Progress::Failed, Progress::Done);
        let _ = this.update(cx, |view, cx| report(view, progress, cx));
    })
    .detach();
}

fn write_export(
    chosen: &Path,
    extension: &str,
    make: impl FnOnce() -> Result<Exported, String>,
) -> Result<Option<String>, String> {
    let (path, asked) = target_path(chosen, extension);
    let shown = path.file_name().unwrap_or(path.as_os_str());
    let shown = shown.to_string_lossy().into_owned();
    let failed = |why: String| format!("{FAILED} {shown}: {why}");
    let taken = || failed("it already exists; type its full name to replace it".to_owned());
    // Say so before the work of making a large file.
    if !asked && path.symlink_metadata().is_ok() {
        return Err(taken());
    }
    let out = make().map_err(failed)?;
    let write = |file: &mut File| file.write_all(&out.bytes);
    let written = if asked {
        replace_file(&path, write)
    } else {
        create_file(&path, write)
    };
    written.map_err(|e| match e.kind() {
        io::ErrorKind::AlreadyExists if !asked => taken(),
        _ => failed(e.to_string()),
    })?;
    Ok(out.note)
}

/// Where an export of type `extension` chosen as `chosen` goes, and whether the save dialog
/// asked about that exact file. A name without that extension gets it.
pub fn target_path(chosen: &Path, extension: &str) -> (PathBuf, bool) {
    let has = chosen
        .extension()
        .is_some_and(|e| e.eq_ignore_ascii_case(extension));
    if has {
        return (chosen.to_owned(), true);
    }
    let mut name = chosen.file_name().unwrap_or_default().to_owned();
    // "a." and "a" both become "a.md".
    if !name.to_string_lossy().ends_with('.') {
        name.push(".");
    }
    name.push(extension);
    (chosen.with_file_name(name), false)
}

/// Writes into a new file beside `path`, then lets `name_it` give it that name.
fn through_temp(
    path: &Path,
    write: impl FnOnce(&mut File) -> io::Result<()>,
    name_it: impl FnOnce(&Path) -> io::Result<()>,
) -> io::Result<()> {
    let temp = path.with_file_name(format!(".cboard-export-{}.tmp", uuid::Uuid::now_v7()));
    let mut file = File::options().write(true).create_new(true).open(&temp)?;
    let written = write(&mut file).and_then(|()| file.sync_all());
    drop(file);
    let done = written.and_then(|()| name_it(&temp));
    // A hard link leaves the first name behind; a failure leaves the whole file.
    let _ = std::fs::remove_file(&temp);
    done
}

/// Puts what `write` produces at `path`: into a new file beside it, which then takes its name.
/// Until that rename an existing file is untouched.
pub fn replace_file(
    path: &Path,
    write: impl FnOnce(&mut File) -> io::Result<()>,
) -> io::Result<()> {
    through_temp(path, write, |temp| std::fs::rename(temp, path))
}

/// [`replace_file`] that leaves a file already at `path` alone.
pub fn create_file(path: &Path, write: impl FnOnce(&mut File) -> io::Result<()>) -> io::Result<()> {
    through_temp(path, write, |temp| match std::fs::hard_link(temp, path) {
        Err(e) if e.kind() != io::ErrorKind::AlreadyExists => {
            // A file system without hard links: look, then rename.
            if path.symlink_metadata().is_ok() {
                Err(io::ErrorKind::AlreadyExists.into())
            } else {
                std::fs::rename(temp, path)
            }
        }
        linked => linked,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn names(dir: &Path) -> Vec<String> {
        let mut v: Vec<String> = std::fs::read_dir(dir)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        v.sort();
        v
    }

    #[test]
    fn a_new_file_is_written_and_an_old_one_replaced() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a.md");
        for text in ["first, and longer", "second"] {
            replace_file(&path, |f| f.write_all(text.as_bytes())).unwrap();
            assert_eq!(std::fs::read_to_string(&path).unwrap(), text);
        }
        assert_eq!(names(dir.path()), ["a.md"]);
    }

    #[test]
    fn a_write_that_fails_part_way_leaves_the_old_file_and_nothing_else() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a.md");
        std::fs::write(&path, "old").unwrap();
        let err = replace_file(&path, |f| {
            f.write_all(b"half of the new")?;
            Err(io::Error::other("disk full"))
        })
        .unwrap_err();
        assert_eq!(err.to_string(), "disk full");
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "old");
        assert_eq!(names(dir.path()), ["a.md"]);
    }

    #[test]
    fn a_target_that_cannot_be_replaced_leaves_no_temp_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("taken");
        std::fs::create_dir(&path).unwrap();
        assert!(replace_file(&path, |f| f.write_all(b"x")).is_err());
        assert_eq!(names(dir.path()), ["taken"]);
        assert!(replace_file(&dir.path().join("no/such/a.md"), |_| Ok(())).is_err());
    }

    #[test]
    fn a_name_without_the_extension_gets_it_and_is_marked_as_not_asked_about() {
        let at = |name: &str, ext: &str| {
            let (path, asked) = target_path(&Path::new("dir").join(name), ext);
            (
                path.file_name().unwrap().to_string_lossy().into_owned(),
                asked,
            )
        };
        assert_eq!(at("a.pdf", "pdf"), ("a.pdf".into(), true));
        assert_eq!(at("a.PDF", "pdf"), ("a.PDF".into(), true));
        assert_eq!(at("a", "pdf"), ("a.pdf".into(), false));
        assert_eq!(at("Notes v1.2", "docx"), ("Notes v1.2.docx".into(), false));
        assert_eq!(at("a.png", "svg"), ("a.png.svg".into(), false));
        assert_eq!(at("a.", "md"), ("a.md".into(), false));
    }

    #[test]
    fn a_file_nobody_asked_about_is_not_overwritten() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a.md");
        create_file(&path, |f| f.write_all(b"first")).unwrap();
        let err = create_file(&path, |f| f.write_all(b"second")).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::AlreadyExists, "{err}");
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "first");
        assert_eq!(names(dir.path()), ["a.md"]);
    }
}
