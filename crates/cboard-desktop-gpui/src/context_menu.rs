//! Right-click and press-and-hold context menus for sidebar rows, shared by the Canvas rail, the
//! Notebooks list and its page strip, and the Documents list.

use crate::theme::Palette;
use gpui_kit::{
    anchored,
    component::{Icon, Sizable as _},
    deferred, div,
    prelude::FluentBuilder as _,
    px, AnyElement, Context, Hsla, InteractiveElement as _, IntoElement, MouseButton,
    ParentElement as _, Pixels, Point, StatefulInteractiveElement as _, Styled as _, Task,
    TestSupportExt as _,
};
use std::time::Duration;

/// How long a press must be held before it opens the menu.
pub const LONG_PRESS_MS: u64 = 500;
/// How far (in logical pixels) the pointer may drift during a long press before it is a drag.
pub const LONG_PRESS_SLOP: f32 = 6.0;

/// A press that becomes a long press if it is neither released nor moved first. Dropping it
/// cancels the timer.
pub struct PendingPress<T> {
    pub target: T,
    origin: Point<Pixels>,
    _timer: Task<()>,
}

impl<T> PendingPress<T> {
    /// Starts the timer; `fire` runs on the view when it elapses uncancelled.
    pub fn start<V: 'static>(
        target: T,
        origin: Point<Pixels>,
        cx: &mut Context<V>,
        fire: impl Fn(&mut V, &mut Context<V>) + 'static,
    ) -> Self {
        let executor = cx.background_executor().clone();
        let timer = cx.spawn(async move |this, cx| {
            executor.timer(Duration::from_millis(LONG_PRESS_MS)).await;
            let _ = this.update(cx, |view, cx| fire(view, cx));
        });
        Self {
            target,
            origin,
            _timer: timer,
        }
    }

    /// Whether `to` is far enough from where the press began to cancel it.
    pub fn drifted(&self, to: Point<Pixels>) -> bool {
        let dx: f32 = (to.x - self.origin.x).into();
        let dy: f32 = (to.y - self.origin.y).into();
        dx.hypot(dy) > LONG_PRESS_SLOP
    }

    pub fn origin(&self) -> Point<Pixels> {
        self.origin
    }
}

/// The menu: a click-away overlay holding Rename (when `rename` is set) and Delete. Ids are
/// `{prefix}-context-overlay`, `{prefix}-context-menu`, `{prefix}-ctx-rename` and
/// `{prefix}-ctx-delete`.
#[allow(clippy::too_many_arguments)]
pub fn render_menu<V: 'static>(
    p: Palette,
    prefix: &str,
    position: Point<Pixels>,
    rename: bool,
    cx: &mut Context<V>,
    close: fn(&mut V, &mut Context<V>),
    on_rename: impl Fn(&mut V, &mut Context<V>) + 'static,
    on_delete: impl Fn(&mut V, &mut Context<V>) + 'static,
) -> AnyElement {
    use gpui_kit::assets::IconName as AssetIcon;
    let item = |id: String, icon: AssetIcon, label: &'static str, icon_color: Hsla, color: Hsla| {
        div()
            .id(id)
            .test_support()
            .px(px(8.0))
            .py(px(6.0))
            .rounded(px(5.0))
            .cursor_pointer()
            .hover(|st| st.bg(p.surface_2))
            .flex()
            .items_center()
            .gap(px(8.0))
            .child(Icon::new(icon).xsmall().text_color(icon_color))
            .child(div().text_size(px(12.5)).text_color(color).child(label))
    };
    deferred(
        div()
            .id(format!("{prefix}-context-overlay"))
            .absolute()
            .inset_0()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, _, _, cx| close(this, cx)),
            )
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |this, _, _, cx| close(this, cx)),
            )
            .child(
                anchored().position(position).child(
                    div()
                        .id(format!("{prefix}-context-menu"))
                        .test_support()
                        .w(px(148.0))
                        .p(px(4.0))
                        .rounded(px(8.0))
                        .bg(p.surface)
                        .border_1()
                        .border_color(p.border_strong)
                        .shadow_lg()
                        .flex()
                        .flex_col()
                        .gap(px(2.0))
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .on_mouse_down(MouseButton::Right, |_, _, cx| cx.stop_propagation())
                        .when(rename, |this| {
                            this.child(
                                item(
                                    format!("{prefix}-ctx-rename"),
                                    AssetIcon::Pencil,
                                    "Rename",
                                    p.text_2,
                                    p.text,
                                )
                                .on_click(cx.listener(
                                    move |this, _, _, cx| {
                                        close(this, cx);
                                        on_rename(this, cx);
                                    },
                                )),
                            )
                        })
                        .child(
                            item(
                                format!("{prefix}-ctx-delete"),
                                AssetIcon::Trash,
                                "Delete",
                                p.danger,
                                p.danger,
                            )
                            .on_click(cx.listener(
                                move |this, _, _, cx| {
                                    close(this, cx);
                                    on_delete(this, cx);
                                },
                            )),
                        ),
                ),
            ),
    )
    .into_any_element()
}
