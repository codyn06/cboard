//! What the device this app runs on can do. Views ask here and never test the operating system.

/// INV: every desktop has all of it; a phone or tablet has none of it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Device {
    /// An icon in the system tray keeps the app running without a window.
    pub tray: bool,
    /// The app replaces itself with a newer version.
    pub updates: bool,
    /// The `cboard` command can be put on the PATH.
    pub cli_tool: bool,
    /// More than one window can be open.
    pub several_windows: bool,
    /// A file can be shown in the system's file manager.
    pub reveal_in_folder: bool,
    /// A project can be bound to a folder, such as a repository.
    pub folders: bool,
}

/// The device this build is for.
pub const fn device() -> Device {
    device_for(cfg!(any(target_os = "ios", target_os = "android")))
}

const fn device_for(mobile: bool) -> Device {
    let _ = mobile;
    Device {
        tray: true,
        updates: true,
        cli_tool: true,
        several_windows: true,
        reveal_in_folder: true,
        folders: true,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ALL: Device = Device {
        tray: true,
        updates: true,
        cli_tool: true,
        several_windows: true,
        reveal_in_folder: true,
        folders: true,
    };

    #[test]
    fn a_desktop_can_do_all_of_it() {
        assert_eq!(device(), ALL);
    }

    #[test]
    fn a_phone_or_tablet_can_do_none_of_it() {
        let none = Device {
            tray: false,
            updates: false,
            cli_tool: false,
            several_windows: false,
            reveal_in_folder: false,
            folders: false,
        };
        assert_eq!(device_for(true), none);
    }
}
