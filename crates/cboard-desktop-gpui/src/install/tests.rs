use super::*;
use std::{fs, io};

fn facts<'a>(os: &'a str, exe: &'a Path) -> Facts<'a> {
    Facts {
        os,
        debug: false,
        exe,
        msi_folders: &[],
        appimage: None,
        appdir: None,
    }
}

fn writable(_: &Path) -> bool {
    true
}

#[test]
fn windows_replaces_only_the_copy_the_installer_made() {
    let folders = [PathBuf::from("/programs/My Apps/cboard")];
    let installed = Path::new("/programs/My Apps/cboard/cboard.exe");
    let ask = |exe: &Path, debug: bool| {
        let f = Facts {
            debug,
            msi_folders: &folders,
            ..facts("windows", exe)
        };
        // The installer asks for approval itself, so the folder need not be writable.
        target(&f, |_| false)
    };
    assert_eq!(ask(installed, false), Some(Target::Msi));
    assert_eq!(ask(installed, true), None, "a dev build");
    for other in [
        "/downloads/cboard/cboard.exe",
        "/programs/My Apps/cboard/cboard-desktop-gpui.exe",
    ] {
        assert_eq!(ask(Path::new(other), false), None, "{other}");
    }
}

#[test]
fn macos_replaces_an_app_bundle_it_can_write_next_to() {
    let exe = Path::new("/Applications/cboard.app/Contents/MacOS/cboard");
    assert_eq!(
        target(&facts("macos", exe), writable),
        Some(Target::MacApp("/Applications/cboard.app".into()))
    );
    assert_eq!(target(&facts("macos", exe), |_| false), None);
    for exe in [
        "/Volumes/cboard/cboard.app/Contents/MacOS/cboard",
        "/private/var/folders/x/AppTranslocation/1234/d/cboard.app/Contents/MacOS/cboard",
        "/usr/local/bin/cboard",
        "/opt/cboard.app/cboard",
    ] {
        let f = facts("macos", Path::new(exe));
        assert_eq!(target(&f, writable), None, "{exe}");
    }
}

#[test]
fn linux_replaces_only_the_appimage_it_runs_from() {
    let exe = Path::new("/tmp/.mount_cbXY/usr/bin/cboard");
    let image = Path::new("/home/me/My Apps/cboard.AppImage");
    let appdir = Path::new("/tmp/.mount_cbXY");
    let base = || Facts {
        appimage: Some(image),
        appdir: Some(appdir),
        ..facts("linux", exe)
    };
    assert_eq!(
        target(&base(), writable),
        Some(Target::AppImage(image.to_owned()))
    );
    assert_eq!(target(&base(), |_| false), None);
    // A .deb or tar.gz copy started from another program's AppImage inherits these variables.
    let deb = Facts {
        exe: Path::new("/usr/bin/cboard"),
        ..base()
    };
    assert_eq!(target(&deb, writable), None);
    for f in [
        Facts {
            appimage: None,
            ..base()
        },
        Facts {
            appdir: None,
            ..base()
        },
        Facts {
            debug: true,
            ..base()
        },
    ] {
        assert_eq!(target(&f, writable), None);
    }
}

fn downloaded(dir: &Path, name: &str, body: &str) -> Downloaded {
    use sha2::Digest as _;
    let path = dir.join(name);
    fs::write(&path, body).unwrap();
    Downloaded {
        path,
        size: body.len() as u64,
        sha256: sha2::Sha256::digest(body)
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect(),
    }
}

fn names(dir: &Path) -> Vec<String> {
    let mut names: Vec<_> = fs::read_dir(dir)
        .unwrap()
        .map(|e| e.unwrap().file_name().into_string().unwrap())
        .collect();
    names.sort();
    names
}

#[test]
fn the_appimage_is_replaced_in_place() {
    let (downloads, apps) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let file = downloaded(downloads.path(), "new.AppImage", "new");
    let at = apps.path().join("cboard.AppImage");
    fs::write(&at, "old").unwrap();
    swap_app_image(&file, &at).unwrap();
    assert_eq!(fs::read_to_string(&at).unwrap(), "new");
    assert_eq!(names(apps.path()), ["cboard.AppImage"]);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = fs::metadata(&at).unwrap().permissions().mode();
        assert_eq!(mode & 0o111, 0o111);
    }
}

#[test]
fn a_changed_download_leaves_the_appimage_alone() {
    let (downloads, apps) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let file = downloaded(downloads.path(), "new.AppImage", "new");
    fs::write(&file.path, "bad").unwrap();
    let at = apps.path().join("cboard.AppImage");
    fs::write(&at, "old").unwrap();
    assert!(swap_app_image(&file, &at).is_err());
    assert_eq!(fs::read_to_string(&at).unwrap(), "old");
    assert_eq!(names(apps.path()), ["cboard.AppImage"]);
}

fn bundle(at: &Path, version: &str) {
    fs::create_dir_all(at.join("Contents/MacOS")).unwrap();
    fs::write(at.join("Contents/MacOS/cboard"), version).unwrap();
}

fn binary(at: &Path) -> String {
    fs::read_to_string(at.join("Contents/MacOS/cboard")).unwrap()
}

/// What `tar` would leave behind.
fn unpacked(_: &Path, into: &Path) -> Result<(), String> {
    bundle(&into.join("cboard.app"), "new");
    Ok(())
}

fn rename(from: &Path, to: &Path) -> io::Result<()> {
    fs::rename(from, to)
}

struct Bundled {
    _downloads: tempfile::TempDir,
    apps: tempfile::TempDir,
    file: Downloaded,
    at: PathBuf,
}

fn bundled() -> Bundled {
    let (downloads, apps) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let file = downloaded(downloads.path(), "new.app.tar.gz", "archive");
    // The user may have renamed it.
    let at = apps.path().join("My cboard.app");
    bundle(&at, "old");
    Bundled {
        _downloads: downloads,
        apps,
        file,
        at,
    }
}

#[test]
fn the_bundle_is_replaced_and_nothing_is_left_next_to_it() {
    let b = bundled();
    swap_bundle(&b.file, &b.at, unpacked, rename).unwrap();
    assert_eq!(binary(&b.at), "new");
    assert_eq!(names(b.apps.path()), ["My cboard.app"]);
}

#[test]
fn a_bundle_swap_that_fails_keeps_the_old_app() {
    let b = bundled();
    let untouched = |b: &Bundled| {
        assert_eq!(binary(&b.at), "old");
        assert_eq!(names(b.apps.path()), ["My cboard.app"]);
    };
    let broken = |_: &Path, _: &Path| Err("tar failed".to_owned());
    assert!(swap_bundle(&b.file, &b.at, broken, rename).is_err());
    untouched(&b);
    let empty = |_: &Path, _: &Path| Ok(());
    assert!(swap_bundle(&b.file, &b.at, empty, rename).is_err());
    untouched(&b);
    // The old app is out of the way and the new one cannot take its place.
    let mut calls = 0;
    let second_fails = |from: &Path, to: &Path| {
        calls += 1;
        if calls == 2 {
            Err(io::Error::other("no"))
        } else {
            fs::rename(from, to)
        }
    };
    assert!(swap_bundle(&b.file, &b.at, unpacked, second_fails).is_err());
    untouched(&b);
    fs::write(&b.file.path, "changed").unwrap();
    assert!(swap_bundle(&b.file, &b.at, unpacked, rename).is_err());
    untouched(&b);
}

#[cfg(unix)]
#[test]
fn a_real_archive_unpacks() {
    let dir = tempfile::tempdir().unwrap();
    bundle(&dir.path().join("cboard.app"), "packed");
    let archive = dir.path().join("a.tar.gz");
    let packed = std::process::Command::new("tar")
        .args(["-czf".as_ref(), archive.as_os_str(), "-C".as_ref()])
        .arg(dir.path())
        .arg("cboard.app")
        .status()
        .unwrap();
    assert!(packed.success());
    let into = tempfile::tempdir().unwrap();
    unpack(&archive, into.path()).unwrap();
    assert_eq!(binary(&into.path().join("cboard.app")), "packed");
    assert!(unpack(&dir.path().join("missing"), into.path()).is_err());
}

#[test]
fn a_failure_note_is_read_once() {
    let dir = tempfile::tempdir().unwrap();
    let note = dir.path().join("update-failed");
    assert_eq!(read_note(&note), None);
    write_note(&note, "2.0.0", "No room on the disk.");
    assert_eq!(
        read_note(&note),
        Some(("2.0.0".into(), "No room on the disk.".into()))
    );
    assert_eq!(read_note(&note), None);
}

#[test]
fn arguments_are_quoted_as_windows_reads_them() {
    for (arg, quoted) in [
        ("--port", "--port"),
        (r"C:\plain", r"C:\plain"),
        (r"C:\My Data", r#""C:\My Data""#),
        (r"C:\My Data\", r#""C:\My Data\\""#),
        (r#"a "b""#, r#""a \"b\"""#),
        ("", r#""""#),
    ] {
        assert_eq!(windows_quote(arg), quoted, "{arg}");
    }
}

fn restart<'a>(
    file: &'a Downloaded,
    note: &'a Path,
    exe: &'a Path,
    args: &'a [OsString],
) -> Restart<'a> {
    Restart {
        file,
        version: "2.0.0",
        note,
        pid: 4242,
        exe,
        args,
    }
}

fn env_of<'a>(run: &'a Run, name: &str) -> &'a OsString {
    &run.envs.iter().find(|(n, _)| *n == name).unwrap().1
}

#[test]
fn the_windows_helper_takes_every_path_as_data() {
    let dir = tempfile::tempdir().unwrap();
    let file = downloaded(dir.path(), "a'; b.msi", "x");
    let exe = Path::new("/it's here/cboard.exe");
    let tools = Tools {
        powershell: "ps".into(),
        msiexec: "msi".into(),
    };
    let args = [OsString::from("--data-dir"), OsString::from("a b")];
    let run = windows_helper(
        &tools,
        &restart(&file, &dir.path().join("note"), exe, &args),
    );
    assert_eq!(run.program, Path::new("ps"));
    let line: Vec<_> = run.args.iter().map(|a| a.to_string_lossy()).collect();
    let script = line.last().unwrap();
    // The script is the same for every path, so none of them can become part of it.
    assert!(!script.contains("it's here") && !script.contains("b.msi"));
    assert!(!script.contains('"'), "a double quote would not survive");
    assert_eq!(env_of(&run, "CBOARD_UPDATE_PID"), "4242");
    assert_eq!(env_of(&run, "CBOARD_UPDATE_FILE"), file.path.as_os_str());
    assert_eq!(env_of(&run, "CBOARD_UPDATE_APP"), exe.as_os_str());
    assert_eq!(env_of(&run, "CBOARD_UPDATE_ARGS"), "--data-dir \"a b\"");
}

#[test]
fn linux_and_macos_open_the_app_again_only_once_it_has_ended() {
    let dir = tempfile::tempdir().unwrap();
    let file = downloaded(dir.path(), "f", "x");
    let note = dir.path().join("note");
    let exe = Path::new("/old/exe");
    let args = [OsString::from("--port"), OsString::from("0")];
    let restart = restart(&file, &note, exe, &args);
    let tail = |run: &Run| {
        assert_eq!(run.program, Path::new("/bin/sh"));
        let line: Vec<_> = run
            .args
            .iter()
            .map(|a| a.to_string_lossy().into_owned())
            .collect();
        assert!(line[1].contains("kill -0") && line[1].contains("exec \"$@\""));
        line[2..].to_vec()
    };
    let run = relaunch(&restart, &Target::AppImage("/a/my cboard.AppImage".into()));
    assert_eq!(
        tail(&run),
        ["sh", "4242", "/a/my cboard.AppImage", "--port", "0"]
    );
    // The new AppImage sets these for itself.
    assert!(run.env_remove.contains(&"APPIMAGE") && run.env_remove.contains(&"APPDIR"));
    let run = relaunch(&restart, &Target::MacApp("/A/cboard.app".into()));
    assert_eq!(
        tail(&run),
        [
            "sh",
            "4242",
            "/usr/bin/open",
            "-n",
            "/A/cboard.app",
            "--args",
            "--port",
            "0"
        ]
    );
}

/// The real helper script, run by PowerShell, with stand-ins for the installer and the app. Nothing
/// is installed.
#[cfg(windows)]
mod helper {
    use super::*;
    use std::process::Command;

    struct Ran {
        dir: tempfile::TempDir,
    }

    impl Ran {
        fn read(&self, name: &str) -> Option<String> {
            fs::read_to_string(self.dir.path().join("a folder").join(name))
                .ok()
                .map(|s| s.trim().to_owned())
        }

        fn note(&self) -> Option<(String, String)> {
            read_note(&self.dir.path().join("a folder/note"))
        }
    }

    fn run(exit: u32, change_file: bool) -> Ran {
        let dir = tempfile::tempdir().unwrap();
        let folder = dir.path().join("a folder");
        fs::create_dir(&folder).unwrap();
        let script = |name: &str, text: String| {
            let path = folder.join(name);
            fs::write(&path, format!("@echo off\r\n{text}")).unwrap();
            path
        };
        let msiexec = script(
            "fake msiexec.cmd",
            format!(">\"%~dp0installer.txt\" echo %*\r\nexit /b {exit}\r\n"),
        );
        let app = script(
            "fake app.cmd",
            ">\"%~dp0app.part\" echo started %*\r\nren \"%~dp0app.part\" app.txt\r\n".into(),
        );
        let file = downloaded(&folder, "cboard new.msi", "an installer");
        if change_file {
            fs::write(&file.path, "something else").unwrap();
        }
        let root = PathBuf::from(std::env::var_os("SystemRoot").unwrap());
        let tools = Tools {
            powershell: root.join(r"System32\WindowsPowerShell\v1.0\powershell.exe"),
            msiexec,
        };
        // A process that has ended.
        let mut old = Command::new("cmd").args(["/c", "exit"]).spawn().unwrap();
        old.wait().unwrap();
        let args = [OsString::from("--data-dir"), OsString::from("a b")];
        let note = folder.join("note");
        let restart = Restart {
            pid: old.id(),
            ..restart(&file, &note, &app, &args)
        };
        let plan = windows_helper(&tools, &restart);
        let mut command = Command::new(&plan.program);
        command.args(&plan.args).envs(plan.envs.iter().cloned());
        assert!(command.status().unwrap().success());
        let ran = Ran { dir };
        for _ in 0..200 {
            if ran.read("app.txt").is_some() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
        ran
    }

    #[test]
    fn it_installs_then_opens_the_app() {
        for (exit, note) in [
            (0, None),
            (3010, Some("Restart Windows to finish the update.")),
        ] {
            let ran = run(exit, false);
            let asked = ran.read("installer.txt").expect("the installer was run");
            assert!(asked.starts_with("/i \""), "{asked}");
            assert!(
                asked.ends_with("cboard new.msi\" /passive /norestart"),
                "{asked}"
            );
            let app = ran.read("app.txt").expect("the app was opened");
            assert_eq!(app, "started --data-dir \"a b\"");
            assert_eq!(ran.note().map(|(_, why)| why).as_deref(), note);
        }
    }

    #[test]
    fn a_declined_or_failed_install_opens_the_app_again_and_says_why() {
        for (exit, why) in [(1602, "cancelled"), (1603, "1603")] {
            let ran = run(exit, false);
            assert!(ran.read("app.txt").is_some());
            let (version, reason) = ran.note().expect("a note");
            assert_eq!(version, "2.0.0");
            assert!(reason.contains(why), "{reason}");
        }
    }

    #[test]
    fn a_changed_file_is_never_started() {
        let ran = run(0, true);
        assert_eq!(ran.read("installer.txt"), None);
        assert!(ran.read("app.txt").is_some());
        let (_, reason) = ran.note().expect("a note");
        assert!(reason.contains("changed"), "{reason}");
    }
}
