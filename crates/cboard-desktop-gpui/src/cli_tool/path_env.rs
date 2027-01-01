//! The user's `PATH`.

use std::path::Path;

/// Whether [`add`] is enough for a new terminal.
pub const KNOWN_TO_SHELLS: bool = cfg!(windows);

/// `path` with `folder` at its end; None when it is in there already.
pub fn with_folder(path: &str, folder: &str) -> Option<String> {
    let plain = |s: &str| s.trim_matches('"').trim_end_matches('\\').to_lowercase();
    if path.split(';').any(|entry| plain(entry) == plain(folder)) {
        return None;
    }
    let gap = if path.is_empty() || path.ends_with(';') {
        ""
    } else {
        ";"
    };
    Some(format!("{path}{gap}{folder}"))
}

/// Makes new terminals look in `folder`. Elsewhere than on Windows the shell's own files say that,
/// and Settings shows the line to add.
#[cfg(not(windows))]
pub fn add(_folder: &Path) -> Result<(), String> {
    Ok(())
}

#[cfg(windows)]
pub fn add(folder: &Path) -> Result<(), String> {
    let folder = folder.to_str().ok_or("its name is not valid text")?;
    if add_in("Environment", folder)? {
        tell_windows();
    }
    Ok(())
}

/// The longest environment variable Windows passes on, in UTF-16 units.
#[cfg(windows)]
const MAX_VALUE: usize = 32_767;

/// Adds `folder` to the `Path` value of a key of the current user, keeping the value's type. False
/// when it is there already.
#[cfg(windows)]
fn add_in(key: &str, folder: &str) -> Result<bool, String> {
    use std::{io::Error, ptr::null_mut};
    use windows_sys::Win32::{
        Foundation::{ERROR_FILE_NOT_FOUND, ERROR_SUCCESS},
        System::Registry::{
            RegCloseKey, RegOpenKeyExW, RegQueryValueExW, RegSetValueExW, HKEY, HKEY_CURRENT_USER,
            KEY_QUERY_VALUE, KEY_SET_VALUE, REG_EXPAND_SZ, REG_SZ,
        },
    };

    struct Open(HKEY);
    impl Drop for Open {
        fn drop(&mut self) {
            // SAFETY: the handle came from `RegOpenKeyExW` and is closed once.
            unsafe { RegCloseKey(self.0) };
        }
    }
    let check = |status: u32| match status {
        ERROR_SUCCESS => Ok(()),
        code => Err(Error::from_raw_os_error(code as i32).to_string()),
    };

    let (key, name) = (wide(key), wide("Path"));
    let mut open = Open(null_mut());
    let access = KEY_QUERY_VALUE | KEY_SET_VALUE;
    // SAFETY: `key` ends in zero, and `open` takes the handle.
    check(unsafe { RegOpenKeyExW(HKEY_CURRENT_USER, key.as_ptr(), 0, access, &mut open.0) })?;

    let (mut kind, mut bytes) = (REG_EXPAND_SZ, 0u32);
    let read = |kind: &mut u32, data: *mut u8, bytes: &mut u32| {
        // SAFETY: `name` ends in zero, and `data` is null or has room for `bytes`.
        unsafe { RegQueryValueExW(open.0, name.as_ptr(), null_mut(), kind, data, bytes) }
    };
    let mut old = Vec::new();
    match read(&mut kind, null_mut(), &mut bytes) {
        ERROR_FILE_NOT_FOUND => kind = REG_EXPAND_SZ,
        status => {
            check(status)?;
            old = vec![0u16; (bytes as usize).div_ceil(2)];
            check(read(&mut kind, old.as_mut_ptr().cast(), &mut bytes))?;
            old.truncate(bytes as usize / 2);
        }
    }
    if kind != REG_SZ && kind != REG_EXPAND_SZ {
        return Err("it is not text".to_owned());
    }
    while old.last() == Some(&0) {
        old.pop();
    }
    // Not `from_utf16_lossy`: what cannot be read must not be written back changed.
    let old = String::from_utf16(&old).map_err(|_| "it is not valid text".to_owned())?;
    let Some(new) = with_folder(&old, folder) else {
        return Ok(false);
    };
    let new = wide(&new);
    if new.len() > MAX_VALUE {
        return Err("it is too long".to_owned());
    }
    let bytes = new.len() as u32 * 2;
    // SAFETY: `name` ends in zero, and `new` holds `bytes` bytes with its zero.
    check(unsafe { RegSetValueExW(open.0, name.as_ptr(), 0, kind, new.as_ptr().cast(), bytes) })?;
    Ok(true)
}

#[cfg(windows)]
fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain([0]).collect()
}

/// Lets the desktop take up the new `PATH`, so that a terminal opened next has it.
#[cfg(windows)]
fn tell_windows() {
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        SendMessageTimeoutW, HWND_BROADCAST, SMTO_ABORTIFHUNG, WM_SETTINGCHANGE,
    };
    let what = wide("Environment");
    let mut result = 0;
    // SAFETY: `what` ends in zero and outlives the call.
    unsafe {
        SendMessageTimeoutW(
            HWND_BROADCAST,
            WM_SETTINGCHANGE,
            0,
            what.as_ptr() as isize,
            SMTO_ABORTIFHUNG,
            1000,
            &mut result,
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_folder_is_added_once_at_the_end() {
        for (path, want) in [
            ("", Some(r"C:\new")),
            (r"C:\a", Some(r"C:\a;C:\new")),
            (r"C:\a;", Some(r"C:\a;C:\new")),
            (r"%HOME%\b;C:\a;;", Some(r"%HOME%\b;C:\a;;C:\new")),
            (r"C:\new", None),
            (r"C:\a;c:\NEW\;C:\b", None),
            (r#""C:\new";C:\b"#, None),
            (r"C:\new2", Some(r"C:\new2;C:\new")),
        ] {
            assert_eq!(with_folder(path, r"C:\new").as_deref(), want, "{path}");
        }
    }

    /// On a key of its own: the real `PATH` is never opened.
    #[cfg(windows)]
    mod registry {
        use super::super::*;
        use std::process::Command;
        use windows_sys::Win32::System::Registry::{
            RegGetValueW, HKEY_CURRENT_USER, REG_DWORD, REG_EXPAND_SZ, REG_SZ, RRF_NOEXPAND,
            RRF_RT_ANY,
        };

        struct Key(String);

        impl Key {
            fn new(name: &str) -> Self {
                let key = format!(r"Software\cboard-test-{}-{name}", std::process::id());
                let key = Self(key);
                key.reg(&["add"], &["/f"]);
                key
            }

            fn reg(&self, before: &[&str], after: &[&str]) {
                let status = Command::new("reg")
                    .args(before)
                    .arg(format!(r"HKCU\{}", self.0))
                    .args(after)
                    .stdout(std::process::Stdio::null())
                    .status();
                assert!(status.unwrap().success());
            }

            fn set(&self, kind: &str, value: &str) {
                self.reg(&["add"], &["/v", "Path", "/t", kind, "/d", value, "/f"]);
            }

            /// The type and the text, with its variables as they are.
            fn path(&self) -> (u32, String) {
                let (key, name) = (wide(&self.0), wide("Path"));
                let (mut kind, mut text) = (0, vec![0u16; 16_384]);
                let mut bytes = text.len() as u32 * 2;
                // SAFETY: the names end in zero, and `bytes` is the size of `text`.
                let status = unsafe {
                    RegGetValueW(
                        HKEY_CURRENT_USER,
                        key.as_ptr(),
                        name.as_ptr(),
                        RRF_RT_ANY | RRF_NOEXPAND,
                        &mut kind,
                        text.as_mut_ptr().cast(),
                        &mut bytes,
                    )
                };
                assert_eq!(status, 0);
                text.truncate(bytes as usize / 2);
                let text = String::from_utf16(&text).unwrap();
                (kind, text.trim_end_matches('\0').to_owned())
            }
        }

        impl Drop for Key {
            fn drop(&mut self) {
                self.reg(&["delete"], &["/f"]);
            }
        }

        #[test]
        fn the_value_keeps_its_type_and_its_variables() {
            for (name, kind) in [("REG_SZ", REG_SZ), ("REG_EXPAND_SZ", REG_EXPAND_SZ)] {
                let key = Key::new(name);
                key.set(name, r"%USERPROFILE%\bin;C:\ä");
                let want = (kind, r"%USERPROFILE%\bin;C:\ä;C:\new".to_owned());
                assert_eq!(add_in(&key.0, r"C:\new"), Ok(true));
                assert_eq!(key.path(), want);
                assert_eq!(add_in(&key.0, r"C:\new"), Ok(false));
                assert_eq!(key.path(), want);
            }
        }

        #[test]
        fn a_long_value_is_not_cut() {
            let key = Key::new("long");
            let long = vec![r"C:\some folder"; 400].join(";");
            key.set("REG_EXPAND_SZ", &long);
            assert_eq!(add_in(&key.0, r"C:\new"), Ok(true));
            assert_eq!(key.path().1, format!(r"{long};C:\new"));
        }

        #[test]
        fn a_missing_value_is_made_and_a_strange_one_is_left_alone() {
            let key = Key::new("missing");
            assert_eq!(add_in(&key.0, r"C:\new"), Ok(true));
            assert_eq!(key.path(), (REG_EXPAND_SZ, r"C:\new".to_owned()));
            key.set("REG_DWORD", "7");
            assert!(add_in(&key.0, r"C:\new").is_err());
            assert_eq!(key.path(), (REG_DWORD, "\u{7}".to_owned()));
        }
    }
}
