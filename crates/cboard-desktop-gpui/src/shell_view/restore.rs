//! Settings > Database copies > Restore a copy: the list, then the question. Arrows and Enter
//! choose; Escape closes.

use super::CboardApp;
use crate::{
    restore::{self, date_text},
    runtime::{
        self,
        copies::{self, CopyInfo, Kind},
    },
    theme::Palette,
};
use gpui_kit::{
    component::{
        button::{Button, ButtonVariants as _},
        Sizable as _,
    },
    div,
    prelude::FluentBuilder as _,
    px, rgba, AnyElement, Context, FocusHandle, InteractiveElement as _, IntoElement as _,
    KeyDownEvent, MouseButton, ParentElement as _, StatefulInteractiveElement as _, Styled as _,
    TestSupportExt as _, Window,
};

pub(super) struct RestoreDialog {
    copies: Vec<CopyInfo>,
    /// The row the keyboard is on.
    at: usize,
    /// The copy the question is about, and whether the keyboard is on Restore rather than Back.
    asked: Option<(usize, bool)>,
    focus: FocusHandle,
}

fn row_text(copy: &CopyInfo) -> String {
    let kind = match copy.kind {
        Kind::Daily => "Daily",
        Kind::Migration(_) => "Before an update",
        Kind::Restore => "Before a restore",
    };
    let size = (copy.bytes as f64 / 1_048_576.0).max(0.1);
    format!("{}, {kind}, {size:.1} MB", date_text(copy.at))
}

fn question(copy: &CopyInfo) -> String {
    format!(
        "All projects go back to how they were on {}. Later changes are removed. Your database \
         is copied first, so you can undo this. Shared projects then catch up with what the relay \
         has. cboard restarts.",
        date_text(copy.at)
    )
}

impl CboardApp {
    pub fn open_restore_dialog(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(dir) = &self.data_dir else {
            return;
        };
        let focus = cx.focus_handle();
        focus.focus(window, cx);
        self.restore_dialog = Some(RestoreDialog {
            copies: copies::copies_of(&runtime::database_path(dir)),
            at: 0,
            asked: None,
            focus,
        });
        cx.notify();
    }

    pub(super) fn close_restore_dialog(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.restore_dialog = None;
        self.focus_handle.focus(window, cx);
        cx.notify();
    }

    fn ask_about(&mut self, row: usize, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(dialog) = &mut self.restore_dialog {
            dialog.at = row;
            dialog.asked = Some((row, false));
            dialog.focus.focus(window, cx);
            cx.notify();
        }
    }

    fn back_to_list(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(dialog) = &mut self.restore_dialog {
            dialog.asked = None;
            dialog.focus.focus(window, cx);
            cx.notify();
        }
    }

    fn confirm_restore(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some((dialog, dir)) = self.restore_dialog.as_ref().zip(self.data_dir.clone()) else {
            return;
        };
        let Some(copy) = dialog.asked.and_then(|(row, _)| dialog.copies.get(row)) else {
            return;
        };
        let name = copy.name();
        self.close_restore_dialog(window, cx);
        restore::ask(dir, name, cx);
    }

    fn restore_key(&mut self, ev: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let Some(dialog) = &mut self.restore_dialog else {
            return;
        };
        // A focused button takes its own Enter.
        if !dialog.focus.is_focused(window) {
            return;
        }
        let key = ev.keystroke.key.as_str();
        match (&mut dialog.asked, key) {
            (None, "up") => dialog.at = dialog.at.saturating_sub(1),
            (None, "down") => {
                dialog.at = (dialog.at + 1).min(dialog.copies.len().saturating_sub(1))
            }
            (None, "enter") if !dialog.copies.is_empty() => {
                let row = dialog.at;
                self.ask_about(row, window, cx);
            }
            (Some((_, on_restore)), "left" | "right") => *on_restore = key == "right",
            (Some((_, true)), "enter") => self.confirm_restore(window, cx),
            (Some((_, false)), "enter") => self.back_to_list(window, cx),
            _ => return,
        }
        cx.stop_propagation();
        cx.notify();
    }
}

pub(super) fn render(
    p: Palette,
    dialog: &RestoreDialog,
    cx: &mut Context<CboardApp>,
) -> AnyElement {
    let asked = dialog
        .asked
        .and_then(|(row, on_restore)| Some((dialog.copies.get(row)?, on_restore)));
    let title = if asked.is_some() {
        "Restore this copy?"
    } else {
        "Restore a copy"
    };
    let body =
        match asked {
            Some((copy, on_restore)) => {
                let text = question(copy);
                div()
                    .flex()
                    .flex_col()
                    .gap(px(14.0))
                    .child(
                        div()
                            .id("restore-question")
                            .test_support()
                            .aria_label(text.clone())
                            .text_size(px(13.0))
                            .text_color(p.text_2)
                            .child(text),
                    )
                    .child(
                        div()
                            .flex()
                            .justify_end()
                            .gap(px(8.0))
                            .child(
                                Button::new("restore-back")
                                    .small()
                                    .label("Back")
                                    .map(|b| if on_restore { b.ghost() } else { b.secondary() })
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.back_to_list(window, cx)
                                    })),
                            )
                            .child(
                                Button::new("restore-confirm")
                                    .small()
                                    .label("Restore and restart")
                                    .map(|b| if on_restore { b.danger() } else { b.ghost() })
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.confirm_restore(window, cx)
                                    })),
                            ),
                    )
            }
            None if dialog.copies.is_empty() => div()
                .text_size(px(13.0))
                .text_color(p.text_2)
                .child("No copy yet. The first is made a minute after start."),
            None => div().child(
                div()
                    .id("restore-list")
                    .max_h(px(260.0))
                    .overflow_y_scroll()
                    .flex()
                    .flex_col()
                    .gap(px(4.0))
                    .children(dialog.copies.iter().enumerate().map(|(row, copy)| {
                        let id = format!("restore-copy-{row}");
                        div()
                            .id(id.clone())
                            .test_support()
                            .aria_label(row_text(copy))
                            .flex_none()
                            .px(px(10.0))
                            .py(px(7.0))
                            .rounded(px(6.0))
                            .border_1()
                            .border_color(if row == dialog.at {
                                p.border_strong
                            } else {
                                p.border
                            })
                            .when(row == dialog.at, |d| d.bg(p.surface_2))
                            .hover(|d| d.bg(p.surface_3))
                            .cursor_pointer()
                            .text_size(px(13.0))
                            .text_color(p.text)
                            .child(row_text(copy))
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.ask_about(row, window, cx)
                            }))
                    })),
            ),
        };

    div()
        .id("restore-backdrop")
        .absolute()
        .inset_0()
        .bg(rgba(0x0000_0088))
        .flex()
        .items_center()
        .justify_center()
        .p(px(24.0))
        .occlude()
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(|this, _, window, cx| this.close_restore_dialog(window, cx)),
        )
        .child(
            div()
                .id("restore-dialog")
                .test_support()
                .track_focus(&dialog.focus)
                .on_key_down(cx.listener(CboardApp::restore_key))
                .w(px(460.0))
                .max_w_full()
                .p(px(22.0))
                .rounded(px(12.0))
                .bg(p.surface)
                .border_1()
                .border_color(p.border_strong)
                .shadow_lg()
                .flex()
                .flex_col()
                .gap(px(14.0))
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .child(
                    div()
                        .text_size(px(17.0))
                        .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                        .text_color(p.text)
                        .child(title),
                )
                .child(body),
        )
        .into_any_element()
}
