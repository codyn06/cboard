//! What dialogs and Settings change on a phone: a sheet at the lower edge, over the whole width,
//! and controls large enough for a finger. The shell is padded by the insets, so a sheet stays
//! above the on-screen keyboard.

use crate::{theme::Palette, touch_input::TARGET};
use gpui_kit::{
    accesskit::Role,
    assets::IconName as AssetIcon,
    component::{button::Button, input::Input, Icon, Sizable as _},
    div,
    prelude::FluentBuilder,
    px, InteractiveElement as _, IntoElement, ParentElement as _, StatefulInteractiveElement,
    Styled, TestSupportExt as _,
};

/// Left clear above a sheet, for the top bar.
const ABOVE: f32 = 56.0;

/// Where a dialog lies in the shade behind it.
pub(crate) fn place<E: Styled + FluentBuilder>(shade: E, phone: bool) -> E {
    shade.flex().map(|this| {
        if phone {
            this.flex_col().justify_end().pt(px(ABOVE))
        } else {
            this.items_center().justify_center().p(px(24.0))
        }
    })
}

/// The dialog's box: `width` wide with `pad` inside, or on a phone a sheet.
pub(crate) fn frame<E: Styled + FluentBuilder>(
    dialog: E,
    phone: bool,
    width: f32,
    pad: f32,
    p: Palette,
) -> E {
    dialog
        .bg(p.surface)
        .border_color(p.border_strong)
        .shadow_lg()
        .flex()
        .flex_col()
        .map(|this| {
            if phone {
                this.w_full()
                    .max_h_full()
                    .min_h_0()
                    .p(px(16.0))
                    .border_t_1()
                    .rounded_t(px(16.0))
            } else {
                this.w(px(width))
                    .max_w_full()
                    .p(px(pad))
                    .border_1()
                    .rounded(px(12.0))
            }
        })
}

pub(crate) fn button(button: Button, phone: bool) -> Button {
    if phone {
        button.h(px(TARGET))
    } else {
        button.small()
    }
}

/// A phone's fields use 16 px text, so that it does not zoom in on them.
pub(crate) fn field(input: Input, phone: bool) -> Input {
    if phone {
        // `Input::h` is for fields of many lines only.
        input.min_h(px(TARGET)).text_size(px(16.0))
    } else {
        input
    }
}

/// Small print, which on a phone is at least 12 px.
pub(crate) fn small_text(phone: bool, size: f32) -> gpui_kit::Pixels {
    px(if phone { size.max(12.0) } else { size })
}

/// For a sheet or page that nothing else on it closes: a phone has no Escape key.
pub(crate) fn close_button(
    id: &'static str,
    p: Palette,
) -> impl StatefulInteractiveElement + IntoElement {
    div()
        .id(id)
        .test_support()
        .role(Role::Button)
        .aria_label("Close")
        .flex_none()
        .size(px(TARGET))
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(10.0))
        .cursor_pointer()
        .child(Icon::new(AssetIcon::X).text_color(p.text_2))
}
