//! Writing an exported file without risking the one it replaces.

use std::{fs::File, io, path::Path};

/// Puts what `write` produces at `path`: into a new file beside it, which then takes its name.
/// Until that rename an existing file is untouched.
pub fn replace_file(
    path: &Path,
    write: impl FnOnce(&mut File) -> io::Result<()>,
) -> io::Result<()> {
    let temp = path.with_file_name(format!(".cboard-export-{}.tmp", uuid::Uuid::now_v7()));
    let mut file = File::options().write(true).create_new(true).open(&temp)?;
    let written = write(&mut file).and_then(|()| file.sync_all());
    drop(file);
    let done = written.and_then(|()| std::fs::rename(&temp, path));
    if done.is_err() {
        let _ = std::fs::remove_file(&temp);
    }
    done
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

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
}
