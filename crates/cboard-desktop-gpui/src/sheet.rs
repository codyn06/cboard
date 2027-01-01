//! A sheet that lies over the lower part of a phone's page, at one of two heights. The shell holds
//! one at most, so two are never open together.

use crate::{narrow::backdrop, theme::Palette, touch_input::TARGET};
use gpui_kit::{
    accesskit::Role, assets::IconName as AssetIcon, component::Icon, div,
    prelude::FluentBuilder as _, px, relative, AnyElement, App, ClickEvent,
    InteractiveElement as _, IntoElement, MouseDownEvent, ParentElement as _, Pixels, SharedString,
    StatefulInteractiveElement as _, Styled as _, TestSupportExt as _, Window,
};

/// How far a finger pulls the handle before the sheet changes.
const PULL: f32 = 40.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Height {
    Half,
    /// Up to the top bar, so that the project's name stays in view.
    Full,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Sheet<K> {
    pub kind: K,
    height: Height,
    /// A modal sheet shades the page behind it; a press on the shade closes it.
    modal: bool,
    /// Where a finger took the handle, and how far down it is from there.
    pull: Option<(Pixels, f32)>,
}

impl<K> Sheet<K> {
    pub fn new(kind: K) -> Self {
        Self {
            kind,
            height: Height::Half,
            modal: true,
            pull: None,
        }
    }

    /// No shade: the page beside the sheet can be used.
    pub fn without_shade(mut self) -> Self {
        self.modal = false;
        self
    }

    pub fn toggle_height(&mut self) {
        self.height = match self.height {
            Height::Half => Height::Full,
            Height::Full => Height::Half,
        };
    }

    pub fn grab(&mut self, y: Pixels) {
        self.pull = Some((y, 0.0));
    }

    pub fn pull_to(&mut self, y: Pixels) {
        if let Some((from, down)) = &mut self.pull {
            *down = f32::from(y - *from);
        }
    }

    pub fn cancel(&mut self) {
        self.pull = None;
    }

    /// The finger let go. False when it pulled the sheet shut.
    pub fn release(&mut self) -> bool {
        let down = self.pull.take().map_or(0.0, |(_, down)| down);
        match self.height {
            _ if down <= -PULL => self.height = Height::Full,
            Height::Full if down >= PULL => self.height = Height::Half,
            Height::Half if down >= PULL => return false,
            _ => {}
        }
        true
    }

    /// The height to draw, and how far below its place the sheet hangs under the finger.
    fn shown(&self) -> (Height, f32) {
        match self.pull {
            Some((_, down)) if down <= -PULL => (Height::Full, 0.0),
            Some((_, down)) => (self.height, down.max(0.0)),
            None => (self.height, 0.0),
        }
    }

    /// The sheet over its `relative` parent, with a shade that closes it if the sheet is modal. `finger` lies on the
    /// handle and tells the sheet of a finger there. A `low` window shows it at full height only.
    #[allow(clippy::too_many_arguments)]
    pub fn render(
        &self,
        low: bool,
        p: Palette,
        title: impl Into<SharedString>,
        finger: impl IntoElement,
        toggle: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
        close: impl Fn(&mut Window, &mut App) + Clone + 'static,
        body: AnyElement,
    ) -> AnyElement {
        let (height, below) = self.shown();
        let shade = close.clone();
        div()
            .absolute()
            .top_0()
            .left_0()
            .size_full()
            .overflow_hidden()
            .when(self.modal, |this| {
                this.child(backdrop(
                    "sheet-backdrop",
                    0.0,
                    0.0,
                    move |_: &MouseDownEvent, window, cx| shade(window, cx),
                ))
            })
            .child(
                div()
                    .id("sheet")
                    .test_support()
                    .absolute()
                    .left_0()
                    .right_0()
                    .bottom(px(-below))
                    .h(relative(if low || height == Height::Full {
                        1.0
                    } else {
                        0.5
                    }))
                    .flex()
                    .flex_col()
                    .occlude()
                    .bg(p.surface)
                    .border_t_1()
                    .border_color(p.border_strong)
                    .rounded_t(px(16.0))
                    .shadow_lg()
                    .child(
                        div()
                            .id("sheet-handle")
                            .test_support()
                            .role(Role::Button)
                            .aria_label("Change the height")
                            .relative()
                            .flex_none()
                            .w_full()
                            .h(px(TARGET))
                            .flex()
                            .justify_center()
                            .pt(px(8.0))
                            .cursor_pointer()
                            .on_click(toggle)
                            .child(
                                div()
                                    .w(px(40.0))
                                    .h(px(5.0))
                                    .rounded(px(3.0))
                                    .bg(p.border_strong),
                            )
                            .child(finger),
                    )
                    .child(
                        div()
                            .flex_none()
                            // Up into the handle's area, which is larger than what shows of it.
                            .mt(px(-20.0))
                            .flex()
                            .items_center()
                            .pl(px(16.0))
                            .pr(px(8.0))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .truncate()
                                    .text_size(px(16.0))
                                    .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                                    .child(title.into()),
                            )
                            .child(
                                div()
                                    .id("sheet-close")
                                    .test_support()
                                    .role(Role::Button)
                                    .aria_label("Close")
                                    .size(px(TARGET))
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .rounded(px(10.0))
                                    .cursor_pointer()
                                    .on_click(move |_, window, cx| close(window, cx))
                                    .child(Icon::new(AssetIcon::X).text_color(p.text_2)),
                            ),
                    )
                    .child(
                        div()
                            .id("sheet-body")
                            .test_support()
                            .flex_1()
                            .min_h_0()
                            .overflow_y_scroll()
                            .px(px(16.0))
                            .pb(px(8.0))
                            .child(body),
                    ),
            )
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A sheet at `height` after a finger moved its handle by `down`; `None` when that closed it.
    fn pulled(height: Height, down: f32) -> Option<Height> {
        let mut sheet = Sheet::new(());
        sheet.height = height;
        sheet.grab(px(500.0));
        sheet.pull_to(px(500.0 + down));
        sheet.release().then_some(sheet.height)
    }

    #[test]
    fn a_pull_goes_one_step_and_a_small_one_goes_nowhere() {
        use Height::*;
        assert_eq!(pulled(Half, -120.0), Some(Full));
        assert_eq!(pulled(Half, 120.0), None);
        assert_eq!(pulled(Full, 120.0), Some(Half));
        assert_eq!(pulled(Full, -120.0), Some(Full));
        for height in [Half, Full] {
            for down in [-20.0, 0.0, 20.0] {
                assert_eq!(pulled(height, down), Some(height), "{down}");
            }
        }
    }

    #[test]
    fn the_sheet_follows_the_finger_down_and_a_cancelled_pull_is_forgotten() {
        let mut sheet = Sheet::new(());
        sheet.pull_to(px(90.0));
        assert_eq!(sheet.shown(), (Height::Half, 0.0), "no finger took it");
        sheet.grab(px(500.0));
        sheet.pull_to(px(560.0));
        assert_eq!(sheet.shown(), (Height::Half, 60.0));
        sheet.cancel();
        assert_eq!(sheet.shown(), (Height::Half, 0.0));
        assert!(sheet.release());
        sheet.toggle_height();
        assert_eq!(sheet.shown(), (Height::Full, 0.0));
    }
}
