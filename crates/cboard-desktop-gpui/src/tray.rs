//! The system tray icon, which keeps cboard reachable while it has no window.
//!
//! Windows and macOS go through `tray-icon`. Linux talks to `ksni` itself, because it must know
//! whether the desktop shows tray icons at all: without one, a closed window could not come back.

/// What the user chose in the tray.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TrayAction {
    Open,
    CopyMcpUrl,
    Quit,
}

impl TrayAction {
    /// The menu, top to bottom.
    pub const MENU: [(TrayAction, &'static str); 3] = [
        (TrayAction::Open, "Open cboard"),
        (TrayAction::CopyMcpUrl, "Copy MCP URL"),
        (TrayAction::Quit, "Quit cboard"),
    ];
}

/// INV: the icon is gone once this is dropped.
pub struct Tray(platform::Tray);

impl Tray {
    /// Adds the icon. Call it on the main thread, inside the app's event loop. `on_action` may run
    /// on any thread and while the app handles another event, so it must only pass the action on.
    pub fn new(on_action: impl Fn(TrayAction) + Send + Sync + 'static) -> Result<Self, String> {
        platform::Tray::new(on_action).map(Self)
    }

    /// Whether the desktop shows the icon now. On Linux this changes as tray hosts come and go.
    pub fn is_shown(&self) -> bool {
        self.0.is_shown()
    }
}

/// Width, height and RGBA bytes of the app icon.
#[cfg(any(not(windows), test))]
fn icon_rgba() -> Result<(u32, u32, Vec<u8>), String> {
    let bytes: &[u8] = include_bytes!("../packaging/icons/32x32.png");
    let mut reader = png::Decoder::new(std::io::Cursor::new(bytes))
        .read_info()
        .map_err(|e| e.to_string())?;
    let size = reader
        .output_buffer_size()
        .ok_or("the tray icon is too large")?;
    let mut data = vec![0; size];
    let info = reader.next_frame(&mut data).map_err(|e| e.to_string())?;
    if (info.color_type, info.bit_depth) != (png::ColorType::Rgba, png::BitDepth::Eight) {
        return Err("the tray icon must be an 8-bit RGBA PNG".to_owned());
    }
    data.truncate(info.buffer_size());
    Ok((info.width, info.height, data))
}

#[cfg(any(windows, target_os = "macos"))]
mod platform {
    use super::TrayAction;
    use std::sync::Arc;
    use tray_icon::{
        menu::{Menu, MenuEvent, MenuItem},
        Icon, MouseButton, MouseButtonState, TrayIcon, TrayIconBuilder, TrayIconEvent,
    };

    pub struct Tray(#[allow(dead_code)] TrayIcon);

    /// `build.rs` puts the app icon into the exe as resource 1.
    #[cfg(windows)]
    fn icon() -> Result<Icon, String> {
        Icon::from_resource(1, None).map_err(|e| e.to_string())
    }

    #[cfg(target_os = "macos")]
    fn icon() -> Result<Icon, String> {
        let (width, height, rgba) = super::icon_rgba()?;
        Icon::from_rgba(rgba, width, height).map_err(|e| e.to_string())
    }

    fn menu_id(action: TrayAction) -> String {
        format!("{action:?}")
    }

    impl Tray {
        pub fn new(on_action: impl Fn(TrayAction) + Send + Sync + 'static) -> Result<Self, String> {
            let on_action = Arc::new(on_action);
            let menu = Menu::new();
            for (action, label) in TrayAction::MENU {
                menu.append(&MenuItem::with_id(menu_id(action), label, true, None))
                    .map_err(|e| e.to_string())?;
            }
            let from_menu = Arc::clone(&on_action);
            MenuEvent::set_event_handler(Some(Arc::new(move |event: MenuEvent| {
                let chosen = TrayAction::MENU
                    .into_iter()
                    .find(|(action, _)| event.id.as_ref() == menu_id(*action));
                if let Some((action, _)) = chosen {
                    from_menu(action);
                }
            })));
            TrayIconEvent::set_event_handler(Some(move |event| {
                if let TrayIconEvent::Click {
                    button: MouseButton::Left,
                    button_state: MouseButtonState::Up,
                    ..
                } = event
                {
                    on_action(TrayAction::Open);
                }
            }));
            TrayIconBuilder::new()
                .with_icon(icon()?)
                .with_tooltip("cboard")
                .with_menu(Box::new(menu))
                .with_menu_on_left_click(false)
                .build()
                .map(Self)
                .map_err(|e| e.to_string())
        }

        pub fn is_shown(&self) -> bool {
            true
        }
    }
}

#[cfg(not(any(windows, target_os = "macos")))]
mod platform {
    use super::TrayAction;
    use ksni::blocking::{Handle, TrayMethods as _};
    use std::sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    };

    struct Item {
        on_action: Box<dyn Fn(TrayAction) + Send + Sync>,
        icon: Vec<ksni::Icon>,
        shown: Arc<AtomicBool>,
    }

    impl ksni::Tray for Item {
        fn id(&self) -> String {
            "cboard".into()
        }

        fn title(&self) -> String {
            "cboard".into()
        }

        fn icon_pixmap(&self) -> Vec<ksni::Icon> {
            self.icon.clone()
        }

        fn activate(&mut self, _x: i32, _y: i32, _token: Option<String>) {
            (self.on_action)(TrayAction::Open);
        }

        fn menu(&self) -> Vec<ksni::MenuItem<Self>> {
            TrayAction::MENU
                .into_iter()
                .map(|(action, label)| {
                    ksni::menu::StandardItem {
                        label: label.into(),
                        activate: Box::new(move |item: &mut Self, _| (item.on_action)(action)),
                        ..Default::default()
                    }
                    .into()
                })
                .collect()
        }

        fn tray_available(&self) {
            self.shown.store(true, Ordering::SeqCst);
        }

        fn tray_unavailable(&self, _reason: ksni::Error) -> bool {
            self.shown.store(false, Ordering::SeqCst);
            // Keep waiting: a panel that restarts takes the icon back.
            true
        }
    }

    pub struct Tray {
        handle: Handle<Item>,
        shown: Arc<AtomicBool>,
    }

    impl Tray {
        pub fn new(on_action: impl Fn(TrayAction) + Send + Sync + 'static) -> Result<Self, String> {
            let (width, height, mut data) = super::icon_rgba()?;
            for pixel in data.as_chunks_mut::<4>().0 {
                pixel.rotate_right(1); // RGBA to ARGB
            }
            let shown = Arc::new(AtomicBool::new(true));
            let handle = Item {
                on_action: Box::new(on_action),
                icon: vec![ksni::Icon {
                    width: width as i32,
                    height: height as i32,
                    data,
                }],
                shown: Arc::clone(&shown),
            }
            // A desktop without a tray calls `tray_unavailable` instead of failing here.
            .assume_sni_available(true)
            .spawn()
            .map_err(|e| e.to_string())?;
            Ok(Self { handle, shown })
        }

        pub fn is_shown(&self) -> bool {
            self.shown.load(Ordering::SeqCst) && !self.handle.is_stopped()
        }
    }

    impl Drop for Tray {
        fn drop(&mut self) {
            self.handle.shutdown().wait();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_tray_icon_decodes() {
        let (width, height, rgba) = icon_rgba().unwrap();
        assert_eq!((width, height), (32, 32));
        assert_eq!(rgba.len(), 32 * 32 * 4);
        assert!(
            rgba.as_chunks::<4>().0.iter().any(|p| p[3] == 255),
            "all transparent"
        );
    }

    #[test]
    fn the_menu_can_always_open_and_quit() {
        let actions = TrayAction::MENU.map(|(action, _)| action);
        assert!(actions.contains(&TrayAction::Open));
        assert!(actions.contains(&TrayAction::Quit));
    }
}
