use crate::{shell_view::CboardApp, theme::Palette};
use gpui_kit::{
    component::{
        button::{Button, ButtonVariants as _},
        input::{Input, InputState},
        Disableable as _, Sizable as _,
    },
    div,
    prelude::FluentBuilder as _,
    px, rgba, AnyElement, AppContext as _, Context, Entity, InteractiveElement as _, IntoElement,
    MouseButton, ParentElement as _, StatefulInteractiveElement as _, Styled as _,
    TestSupportExt as _, Window,
};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AppModal {
    NewProject {
        public: bool,
    },
    RenameProject {
        id: String,
        current_title: String,
    },
    ArchiveProjectConfirm {
        id: String,
        title: String,
    },
    DeleteProjectConfirm {
        id: String,
        title: String,
    },
    RenamePage {
        id: String,
        current_title: String,
    },
    DeletePageConfirm {
        id: String,
        title: String,
        is_last_page: bool,
    },
}

impl AppModal {
    pub fn has_input(&self) -> bool {
        matches!(
            self,
            Self::NewProject { .. }
                | Self::RenameProject { .. }
                | Self::DeleteProjectConfirm { .. }
                | Self::RenamePage { .. }
        )
    }

    pub fn is_danger(&self) -> bool {
        matches!(
            self,
            Self::DeleteProjectConfirm { .. } | Self::DeletePageConfirm { .. }
        )
    }

    pub fn can_submit(&self, input_value: &str, busy: bool) -> bool {
        if busy {
            return false;
        }
        match self {
            Self::NewProject { .. } | Self::RenameProject { .. } | Self::RenamePage { .. } => {
                !input_value.trim().is_empty()
            }
            Self::DeleteProjectConfirm { title, .. } => input_value == title,
            Self::ArchiveProjectConfirm { .. } | Self::DeletePageConfirm { .. } => true,
        }
    }
}

pub fn new_modal_input(window: &mut Window, cx: &mut Context<CboardApp>) -> Entity<InputState> {
    cx.new(|cx| InputState::new(window, cx).placeholder("Enter name…"))
}

pub fn render_modal(
    p: Palette,
    modal: &AppModal,
    input: &Entity<InputState>,
    input_value: &str,
    busy: bool,
    error: Option<&str>,
    cx: &mut Context<CboardApp>,
) -> AnyElement {
    let (title, subtitle, confirm_label) = match modal {
        AppModal::NewProject { .. } => (
            "New Project",
            "Create a new project in your local cboard workspace.".to_owned(),
            "Create Project",
        ),
        AppModal::RenameProject { current_title, .. } => (
            "Rename Project",
            format!("Update the title for \"{current_title}\"."),
            "Save Name",
        ),
        AppModal::ArchiveProjectConfirm { title, .. } => (
            "Archive Project",
            format!(
                "Archive \"{title}\"? You can restore it anytime from the Archived tab."
            ),
            "Archive",
        ),
        AppModal::DeleteProjectConfirm { title, .. } => (
            "Delete Project Permanently",
            format!("This permanently deletes \"{title}\" and all its scenes. Type the exact project name below to confirm."),
            "Delete Project",
        ),
        AppModal::RenamePage { current_title, .. } => (
            "Rename Canvas Page",
            format!("Enter a new title for \"{current_title}\"."),
            "Rename Page",
        ),
        AppModal::DeletePageConfirm {
            title,
            is_last_page,
            ..
        } => (
            "Delete Canvas Page",
            if *is_last_page {
                format!(
                    "Delete \"{title}\"? This is the last page in the project; deleting it will show an empty canvas until you create a new page."
                )
            } else {
                format!(
                    "Delete \"{title}\"? Layers on this page will be removed from the scene."
                )
            },
            "Delete Page",
        ),
    };

    let can_submit = modal.can_submit(input_value, busy);
    let is_danger = modal.is_danger();
    let show_visibility = matches!(modal, AppModal::NewProject { .. });
    let is_public = matches!(modal, AppModal::NewProject { public: true });

    div()
        .id("modal-backdrop")
        .test_support()
        .absolute()
        .inset_0()
        .bg(rgba(0x0000_0088))
        .flex()
        .items_center()
        .justify_center()
        .p(px(24.0))
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(|this, _, window, cx| {
                this.close_modal(Some(window), cx);
            }),
        )
        .child(
            div()
                .id("modal-dialog")
                .test_support()
                .w(px(460.0))
                .max_w_full()
                .p(px(22.0))
                .rounded(px(12.0))
                .bg(p.surface)
                .border_1()
                .border_color(if is_danger { p.danger } else { p.border_strong })
                .shadow_lg()
                .flex()
                .flex_col()
                .gap(px(14.0))
                .on_mouse_down(MouseButton::Left, |_, _, cx| {
                    cx.stop_propagation();
                })
                .child(
                    div()
                        .text_size(px(17.0))
                        .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                        .text_color(p.text)
                        .child(title),
                )
                .child(
                    div()
                        .text_size(px(13.0))
                        .text_color(p.text_2)
                        .child(subtitle),
                )
                .when(modal.has_input(), |this| {
                    this.child(Input::new(input).id("modal-input").aria_label(title))
                })
                .when(show_visibility, |this| {
                    this.child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .px(px(10.0))
                            .py(px(8.0))
                            .rounded(px(6.0))
                            .bg(p.surface_2)
                            .border_1()
                            .border_color(p.border)
                            .child(
                                div()
                                    .text_size(px(12.5))
                                    .text_color(p.text_2)
                                    .child("Visibility"),
                            )
                            .child(
                                div()
                                    .id("modal-visibility-toggle")
                                    .test_support()
                                    .px(px(10.0))
                                    .py(px(4.0))
                                    .rounded(px(5.0))
                                    .cursor_pointer()
                                    .bg(if is_public { p.accent_soft } else { p.surface })
                                    .border_1()
                                    .border_color(if is_public { p.accent } else { p.border })
                                    .text_size(px(12.0))
                                    .text_color(if is_public { p.accent_text } else { p.text_2 })
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.toggle_new_project_visibility(cx);
                                    }))
                                    .child(if is_public { "Public" } else { "Private" }),
                            ),
                    )
                })
                .when_some(error, |this, err| {
                    this.child(
                        div()
                            .id("modal-error")
                            .test_support()
                            .px(px(10.0))
                            .py(px(7.0))
                            .rounded(px(6.0))
                            .bg(p.surface_2)
                            .border_1()
                            .border_color(p.danger)
                            .text_size(px(12.0))
                            .text_color(p.danger)
                            .child(err.to_owned()),
                    )
                })
                .child(
                    div()
                        .pt(px(4.0))
                        .flex()
                        .items_center()
                        .justify_end()
                        .gap(px(8.0))
                        .child(
                            Button::new("modal-cancel-btn")
                                .secondary()
                                .small()
                                .label("Cancel")
                                .disabled(busy)
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.close_modal(Some(window), cx);
                                })),
                        )
                        .child({
                            let btn = Button::new("modal-confirm-btn")
                                .small()
                                .label(if busy { "Working…" } else { confirm_label })
                                .disabled(!can_submit);
                            let btn = if is_danger {
                                btn.danger()
                            } else {
                                btn.primary()
                            };
                            btn.on_click(cx.listener(|this, _, window, cx| {
                                this.submit_modal(Some(window), cx);
                            }))
                        }),
                ),
        )
        .into_any_element()
}
