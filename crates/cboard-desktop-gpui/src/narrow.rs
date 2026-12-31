//! Narrow windows. The side panels leave the page's row and lie over it, one at a time; which of
//! them is open is forgotten when the window widens, so the saved layout is never touched.

use crate::{model::SidebarState, shell_view::ResizeSide, theme::Palette};
use gpui_kit::{
    div, prelude::FluentBuilder as _, px, rgba, AnyElement, App, InteractiveElement as _,
    IntoElement, MouseButton, MouseDownEvent, ParentElement as _, Styled as _, TestSupportExt as _,
    Window,
};

/// Below this window width the side panels lie over the page.
pub const NARROW_WIDTH: f32 = 960.0;
/// Below this one the window is a phone.
const PHONE_WIDTH: f32 = 600.0;
/// A narrow window below this height is a phone that lies on its side.
const PHONE_HEIGHT: f32 = 480.0;
/// Below this one the top bar keeps only icons where it can.
pub const VERY_NARROW_WIDTH: f32 = 780.0;
/// The smallest window the app allows. A phone's layout can be tried in it.
pub const MIN_WINDOW: (f32, f32) = (360.0, 360.0);
/// Page left uncovered beside an open panel, to click on to close it.
const PANEL_MARGIN: f32 = 48.0;

/// What the layout is made for. Views ask for it and do not compare widths.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SizeClass {
    /// Tabs at the bottom or the left, and sheets.
    Phone,
    /// The desktop's layout, with side panels that lie over the page.
    Tablet,
    #[default]
    Desktop,
}

impl SizeClass {
    /// A window not measured yet, of width 0, is a desktop's.
    pub fn of(width: f32, height: f32) -> Self {
        if width <= 0.0 || width >= NARROW_WIDTH {
            Self::Desktop
        } else if width < PHONE_WIDTH || height < PHONE_HEIGHT {
            Self::Phone
        } else {
            Self::Tablet
        }
    }

    pub fn of_window(window: &Window) -> Self {
        let size = window.viewport_size();
        Self::of(size.width.into(), size.height.into())
    }

    /// The side panels lie over the page.
    pub fn is_narrow(self) -> bool {
        self != Self::Desktop
    }
}

/// Whether the window lacks height, as a phone on its side does.
pub fn is_low(window: &Window) -> bool {
    window.viewport_size().height < px(PHONE_HEIGHT)
}

pub fn panel_width(saved: f32, window_width: f32) -> f32 {
    saved.min(window_width - PANEL_MARGIN).max(0.0)
}

/// A side panel lying over the page, at its left or right edge.
pub fn panel(side: ResizeSide, width: f32, p: Palette, child: AnyElement) -> AnyElement {
    div()
        .id("narrow-panel")
        .test_support()
        .absolute()
        .top_0()
        .bottom_0()
        .map(|this| match side {
            ResizeSide::Left => this.left_0().border_r_1(),
            ResizeSide::Right => this.right_0().border_l_1(),
        })
        .w(px(width))
        .flex()
        .flex_col()
        .occlude()
        .bg(p.surface)
        .border_color(p.border_strong)
        .shadow_lg()
        .child(child)
        .into_any_element()
}

/// A view's left panel: in the page's row when wide, over the page when narrow.
pub fn left_panel(
    open: bool,
    saved_width: f32,
    window: &Window,
    p: Palette,
    child: AnyElement,
) -> (Option<AnyElement>, Option<AnyElement>) {
    match (open, SizeClass::of_window(window).is_narrow()) {
        (false, _) => (None, None),
        (true, false) => (Some(child), None),
        (true, true) => {
            let width = panel_width(saved_width, window.viewport_size().width.into());
            (None, Some(panel(ResizeSide::Left, width, p, child)))
        }
    }
}

/// The shade over the page beside an open panel. A press on it closes the panel.
pub fn backdrop(
    id: &'static str,
    from_left: f32,
    from_right: f32,
    close: impl Fn(&MouseDownEvent, &mut Window, &mut App) + 'static,
) -> AnyElement {
    let close = std::rc::Rc::new(close);
    [MouseButton::Left, MouseButton::Middle, MouseButton::Right]
        .into_iter()
        .fold(
            div()
                .id(id)
                .test_support()
                .absolute()
                .top_0()
                .bottom_0()
                .left(px(from_left))
                .right(px(from_right))
                .occlude()
                .bg(rgba(0x0000_0033)),
            |this, button| {
                let close = close.clone();
                this.on_mouse_down(button, move |ev, window, cx| {
                    cx.stop_propagation();
                    close(ev, window, cx);
                })
            },
        )
        .into_any_element()
}

/// The side panel lying over the page.
#[derive(Debug, Default)]
pub struct Panels {
    class: SizeClass,
    open: Option<ResizeSide>,
}

impl Panels {
    pub fn class(&self) -> SizeClass {
        self.class
    }

    pub fn active(&self) -> bool {
        self.class.is_narrow()
    }

    pub fn open(&self) -> Option<ResizeSide> {
        self.open
    }

    /// Follows the window. True when it crossed between narrow and wide.
    pub fn resize(&mut self, class: SizeClass) -> bool {
        let crossed = class.is_narrow() != self.active();
        self.class = class;
        if crossed {
            self.open = None;
        }
        crossed
    }

    pub fn toggle(&mut self, side: ResizeSide) {
        self.open = (self.open != Some(side)).then_some(side);
    }

    /// True when a panel was open.
    pub fn close(&mut self) -> bool {
        self.open.take().is_some()
    }

    /// Which panels show, inline when wide and over the page when narrow.
    pub fn shown(&self, saved: SidebarState) -> SidebarState {
        if !self.active() {
            return saved;
        }
        SidebarState {
            left_open: self.open == Some(ResizeSide::Left),
            right_open: self.open == Some(ResizeSide::Right),
            ..saved
        }
    }
}

/// A panel a view opens on its own: shut while narrow, and as it was again when wide.
#[derive(Debug, Default)]
pub struct Parked {
    wide: Option<bool>,
}

impl Parked {
    pub fn apply(&mut self, narrow: bool, open: &mut bool) {
        match (narrow, self.wide) {
            (true, None) => self.wide = Some(std::mem::replace(open, false)),
            (false, Some(wide)) => {
                *open = wide;
                self.wide = None;
            }
            _ => {}
        }
    }

    /// True while the window is narrow.
    pub fn active(&self) -> bool {
        self.wide.is_some()
    }

    /// The value the wide layout has.
    pub fn wide(&self, open: bool) -> bool {
        self.wide.unwrap_or(open)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_window_is_a_phone_a_tablet_or_a_desktop() {
        use SizeClass::*;
        for (width, height, class) in [
            (390.0, 844.0, Phone),
            (599.0, 900.0, Phone),
            (844.0, 390.0, Phone),
            (956.0, 440.0, Phone),
            (600.0, 900.0, Tablet),
            (640.0, 480.0, Tablet),
            (820.0, 1180.0, Tablet),
            (959.0, 700.0, Tablet),
            (960.0, 700.0, Desktop),
            (1280.0, 400.0, Desktop),
            (0.0, 0.0, Desktop),
        ] {
            assert_eq!(SizeClass::of(width, height), class, "{width} by {height}");
            assert_eq!(class.is_narrow(), class != Desktop);
        }
    }

    #[test]
    fn a_panel_leaves_page_to_click_on() {
        assert_eq!(panel_width(260.0, 640.0), 260.0);
        assert_eq!(panel_width(420.0, 400.0), 352.0);
    }

    #[test]
    fn a_narrow_window_shows_one_panel_at_a_time_and_keeps_the_saved_layout() {
        let saved = SidebarState::default();
        let mut panels = Panels::default();
        assert_eq!(panels.shown(saved), saved);
        assert!(panels.resize(SizeClass::Tablet));
        assert!(!panels.resize(SizeClass::Phone), "still narrow");
        assert_eq!(panels.class(), SizeClass::Phone);
        let shown = panels.shown(saved);
        assert!(!shown.left_open && !shown.right_open);
        panels.toggle(ResizeSide::Left);
        assert!(panels.shown(saved).left_open);
        panels.toggle(ResizeSide::Right);
        let shown = panels.shown(saved);
        assert!(!shown.left_open && shown.right_open);
        panels.toggle(ResizeSide::Right);
        assert_eq!(panels.open(), None);
        panels.toggle(ResizeSide::Left);
        assert!(panels.close());
        assert!(!panels.close());
        panels.toggle(ResizeSide::Left);
        assert!(!panels.resize(SizeClass::Tablet));
        assert_eq!(panels.open(), Some(ResizeSide::Left), "still narrow");
        assert!(panels.resize(SizeClass::Desktop));
        assert_eq!(panels.shown(saved), saved);
        panels.resize(SizeClass::Tablet);
        assert_eq!(
            panels.open(),
            None,
            "a panel does not stay open for next time"
        );
    }

    #[test]
    fn a_views_own_panel_is_shut_while_narrow_and_comes_back() {
        for start in [true, false] {
            let (mut parked, mut open) = (Parked::default(), start);
            parked.apply(true, &mut open);
            assert!(!open);
            open = true;
            parked.apply(true, &mut open);
            assert!(open, "opened while narrow");
            assert_eq!(parked.wide(open), start);
            parked.apply(false, &mut open);
            assert_eq!(open, start);
        }
    }
}
