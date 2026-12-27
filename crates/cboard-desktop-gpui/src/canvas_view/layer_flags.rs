//! The hide and lock controls of the layer list.

use super::{LeftRailEvent, LeftRailView};
use crate::{
    scene::{Flag, Layer},
    theme::Palette,
};
use cboard_canvas::flags::is_set;
use cboard_core::component::is_virtual;
use gpui_kit::{
    assets::IconName, div, px, svg, AnyElement, Context, InteractiveElement as _, IntoElement as _,
    MouseButton, ParentElement as _, SharedString, StatefulInteractiveElement as _, Styled as _,
    TestSupportExt as _,
};

/// What a button or menu item for `flag` would do to `layer`, and its icon.
fn action(layer: &Layer, flag: Flag) -> (&'static str, IconName) {
    match (flag, is_set(&layer.node.meta, flag.key())) {
        (Flag::Hidden, false) => ("Hide", IconName::EyeOff),
        (Flag::Hidden, true) => ("Show", IconName::Eye),
        (Flag::Locked, false) => ("Lock", IconName::Lock),
        (Flag::Locked, true) => ("Unlock", IconName::LockOpen),
    }
}

/// The eye and the lock at the end of a row. Unset ones show while the pointer is on the row.
pub(super) fn row_buttons(
    p: Palette,
    layer: &Layer,
    row: SharedString,
    cx: &mut Context<LeftRailView>,
) -> Vec<AnyElement> {
    [
        (Flag::Hidden, "hide", layer.hidden),
        (Flag::Locked, "lock", layer.locked),
    ]
    .into_iter()
    // Only visibility can be changed on a layer inside a copy.
    .filter(|(flag, ..)| *flag == Flag::Hidden || !is_virtual(&layer.node.id))
    .map(|(flag, name, covered)| {
        let own = is_set(&layer.node.meta, flag.key());
        let icon = match (flag, covered) {
            (Flag::Hidden, false) => IconName::Eye,
            (Flag::Hidden, true) => IconName::EyeOff,
            (Flag::Locked, false) => IconName::LockOpen,
            (Flag::Locked, true) => IconName::Lock,
        };
        let id = layer.node.id.clone();
        let row = row.clone();
        let button = div()
            .id(format!("layer-{name}-{}", layer.node.id))
            .size(px(18.0))
            .flex_none()
            .rounded(px(3.0))
            .flex()
            .items_center()
            .justify_center()
            .cursor_pointer()
            .hover(|st| st.bg(p.surface_3))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_click(cx.listener(move |_, _, _, cx| {
                cx.stop_propagation();
                cx.emit(LeftRailEvent::ToggleFlag {
                    ids: vec![id.clone()],
                    flag,
                });
            }))
            .child(svg().path(icon.path()).size(px(12.0)).text_color(p.text_3));
        // Faded when the flag comes from something around the layer.
        let button = match (own, covered) {
            (true, _) => button,
            (false, true) => button.opacity(0.5),
            (false, false) => button.opacity(0.0).group_hover(row, |st| st.opacity(1.0)),
        };
        button.test_support().into_any_element()
    })
    .collect()
}

/// The Hide and Lock items of a layer's context menu. They act on the whole selection.
pub(super) fn menu_items(
    p: Palette,
    layer: &Layer,
    cx: &mut Context<LeftRailView>,
) -> Vec<AnyElement> {
    [
        (Flag::Hidden, "rail-ctx-hide"),
        (Flag::Locked, "rail-ctx-lock"),
    ]
    .into_iter()
    .filter(|(flag, _)| *flag == Flag::Hidden || !is_virtual(&layer.node.id))
    .map(|(flag, id)| {
        let (label, icon) = action(layer, flag);
        div()
            .id(id)
            .px(px(8.0))
            .py(px(6.0))
            .rounded(px(5.0))
            .cursor_pointer()
            .hover(|st| st.bg(p.surface_2))
            .flex()
            .items_center()
            .gap(px(8.0))
            .child(svg().path(icon.path()).size(px(12.0)).text_color(p.text_2))
            .child(div().text_size(px(12.5)).text_color(p.text).child(label))
            .on_click(cx.listener(move |this, _, _, cx| {
                this.context_menu = None;
                cx.notify();
                cx.emit(LeftRailEvent::ToggleFlag {
                    ids: this.selected_layers.clone(),
                    flag,
                });
            }))
            .test_support()
            .into_any_element()
    })
    .collect()
}
