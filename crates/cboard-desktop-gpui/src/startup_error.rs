//! The dialog shown when the app cannot start. A release build has no console on Windows, so
//! stderr alone tells the user nothing.

use std::path::Path;

fn message(error: &str, data_dir: &Path) -> String {
    format!(
        "cboard could not start.\n\n{error}\n\nData folder: {}",
        data_dir.display()
    )
}

/// Prints the error and shows it in a dialog. Returns when the dialog is closed, or at once when
/// the system has none to show.
pub fn show(error: &str, data_dir: &Path) {
    let text = message(error, data_dir);
    cboard_core::log_error!("{text}");
    dialog(&text);
}

/// The same dialog for something else the user has to know.
pub(crate) fn notify(text: &str) {
    dialog(text);
}

#[cfg(windows)]
fn dialog(text: &str) {
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        MessageBoxW, MB_ICONERROR, MB_OK, MB_SETFOREGROUND,
    };
    // An inner NUL would cut the text short.
    let wide = |s: &str| -> Vec<u16> {
        s.encode_utf16()
            .filter(|&c| c != 0)
            .chain(std::iter::once(0))
            .collect()
    };
    let (text, title) = (wide(text), wide("cboard"));
    // SAFETY: both strings are NUL-terminated and outlive the call, and a null owner is allowed.
    unsafe {
        MessageBoxW(
            std::ptr::null_mut(),
            text.as_ptr(),
            title.as_ptr(),
            MB_OK | MB_ICONERROR | MB_SETFOREGROUND,
        );
    }
}

#[cfg(target_os = "macos")]
fn dialog(text: &str) {
    // The text is an argument, not part of the script, so nothing in it needs escaping.
    let _ = std::process::Command::new("osascript")
        .args(["-e", "on run argv"])
        .args([
            "-e",
            "display alert \"cboard\" message (item 1 of argv) as critical",
        ])
        .args(["-e", "end run", text])
        .status();
}

#[cfg(not(any(windows, target_os = "macos")))]
fn dialog(text: &str) {
    let tools: [(&str, &[&str]); 2] = [
        (
            "zenity",
            &["--error", "--no-markup", "--title=cboard", "--text"],
        ),
        ("kdialog", &["--title", "cboard", "--error"]),
    ];
    for (tool, args) in tools {
        if std::process::Command::new(tool)
            .args(args)
            .arg(text)
            .status()
            .is_ok()
        {
            return;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::message;
    use std::path::Path;

    #[test]
    fn the_message_names_the_error_and_the_data_folder() {
        let text = message("file is not a database", Path::new("some-dir"));
        assert!(text.contains("file is not a database"), "{text}");
        assert!(text.contains("some-dir"), "{text}");
    }
}
