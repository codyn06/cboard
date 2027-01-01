//! The notebook list and page strip in a narrow window (see [`crate::narrow`]).

use super::*;
use crate::narrow::{backdrop, panel, panel_width, SizeClass};
use crate::shell_view::ResizeSide;

impl NotebooksView {
    pub(super) fn follow_narrow(&mut self, window: &Window) {
        let narrow = SizeClass::of_window(window).is_narrow();
        self.narrow_strip.apply(narrow, &mut self.strip_open);
    }

    /// True when the page strip was lying over the page.
    pub fn close_narrow_overlay(&mut self, cx: &mut Context<Self>) -> bool {
        let open = self.narrow_strip.active() && self.strip_open;
        if open {
            self.strip_open = false;
            cx.notify();
        }
        open
    }

    /// What of the list and the strip takes part of the row, and what lies over the page.
    pub(super) fn narrow_layers(
        &self,
        p: Palette,
        list: AnyElement,
        strip: Option<AnyElement>,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> (Option<AnyElement>, Option<AnyElement>, Vec<AnyElement>) {
        let width = f32::from(window.viewport_size().width);
        if !SizeClass::of_window(window).is_narrow() {
            return (self.sidebar_open.then_some(list), strip, Vec::new());
        }
        // The open list covers the strip, so only one of them lies over the page.
        let strip_over = !self.sidebar_open && self.strip_open && strip.is_some();
        let (strip, over) = if strip_over {
            let room = div()
                .w(px(self.strip_rail_width()))
                .h_full()
                .flex_none()
                .bg(p.surface_2);
            let close = cx.listener(|view, _: &MouseDownEvent, _, cx| {
                view.close_narrow_overlay(cx);
            });
            let over = vec![
                backdrop("nb-strip-backdrop", STRIP_W, 0.0, close),
                panel(
                    ResizeSide::Left,
                    STRIP_W,
                    p,
                    strip.unwrap_or_else(|| div().into_any_element()),
                ),
            ];
            (Some(room.into_any_element()), over)
        } else {
            (strip, Vec::new())
        };
        if self.sidebar_open {
            let w = panel_width(self.sidebar_width, width);
            return (None, strip, vec![panel(ResizeSide::Left, w, p, list)]);
        }
        (None, strip, over)
    }
}
