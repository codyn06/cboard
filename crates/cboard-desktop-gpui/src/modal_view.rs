use crate::{
    shell_view::{phone_dialogs, CboardApp},
    theme::Palette,
    touch_input::TARGET,
};
use gpui_kit::{
    component::{
        button::{Button, ButtonVariants as _},
        input::{Input, InputState},
        Disableable as _,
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
    JoinProject,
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
    RenameLayer {
        id: String,
        current_title: String,
    },
    ProjectSettings {
        id: String,
        title: String,
        archived: bool,
    },
}

impl AppModal {
    pub fn has_input(&self) -> bool {
        matches!(
            self,
            Self::NewProject { .. }
                | Self::JoinProject
                | Self::RenameProject { .. }
                | Self::DeleteProjectConfirm { .. }
                | Self::RenamePage { .. }
                | Self::RenameLayer { .. }
                | Self::ProjectSettings { .. }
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
            Self::NewProject { .. }
            | Self::JoinProject
            | Self::RenameProject { .. }
            | Self::RenamePage { .. }
            | Self::RenameLayer { .. }
            | Self::ProjectSettings { .. } => !input_value.trim().is_empty(),
            Self::DeleteProjectConfirm { title, .. } => input_value == title,
            Self::ArchiveProjectConfirm { .. } | Self::DeletePageConfirm { .. } => true,
        }
    }
}

pub fn new_modal_input(window: &mut Window, cx: &mut Context<CboardApp>) -> Entity<InputState> {
    cx.new(|cx| InputState::new(window, cx).placeholder("Enter name…"))
}

#[allow(clippy::too_many_arguments)]
pub fn render_modal(
    p: Palette,
    modal: &AppModal,
    input: &Entity<InputState>,
    input_value: &str,
    busy: bool,
    error: Option<&str>,
    phone: bool,
    cx: &mut Context<CboardApp>,
) -> AnyElement {
    let (title, subtitle, confirm_label) = match modal {
        AppModal::NewProject { .. } => (
            "New Project",
            "Create a new project in your local cboard workspace.".to_owned(),
            "Create Project",
        ),
        AppModal::JoinProject => (
            "Join Project via Invite",
            "Paste a cboard://join?... invite link shared from another device or relay.".to_owned(),
            "Join Project",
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
        AppModal::RenameLayer { current_title, .. } => (
            "Rename Layer",
            format!("Enter a new name for \"{current_title}\"."),
            "Rename Layer",
        ),
        AppModal::ProjectSettings { title, .. } => (
            "Project Settings",
            format!("Manage settings for \"{title}\"."),
            "Save Name",
        ),
    };

    let can_submit = modal.can_submit(input_value, busy);
    let is_danger = modal.is_danger();
    let show_visibility = matches!(modal, AppModal::NewProject { .. });
    let is_public = matches!(modal, AppModal::NewProject { public: true });
    let settings_target = if let AppModal::ProjectSettings {
        id,
        title,
        archived,
    } = modal
    {
        Some((id.clone(), title.clone(), *archived))
    } else {
        None
    };
    let is_settings = settings_target.is_some();

    let shade = div()
        .id("modal-backdrop")
        .test_support()
        .absolute()
        .inset_0()
        .bg(rgba(0x0000_0088));
    phone_dialogs::place(shade, phone)
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(|this, _, window, cx| {
                this.close_modal(Some(window), cx);
            }),
        )
        .child(
            phone_dialogs::frame(
                div().id("modal-dialog").test_support(),
                phone,
                460.0,
                22.0,
                p,
            )
                // A tall dialog scrolls in a small window.
                .max_h_full()
                .overflow_y_scroll()
                .when(is_danger, |this| this.border_color(p.danger))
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
                .when(modal.has_input() && !is_settings, |this| {
                    let field = Input::new(input).id("modal-input").aria_label(title);
                    this.child(phone_dialogs::field(field, phone))
                })
                .when_some(settings_target, |this, (proj_id, proj_title, proj_archived)| {
                    let export = crate::shell_view::export_row(
                        p,
                        proj_id.clone(),
                        proj_title.clone(),
                        phone,
                        cx,
                    );
                    let archive_id = proj_id.clone();
                    let archive_title = proj_title.clone();
                    let delete_id = proj_id;
                    let delete_title = proj_title;
                    let rename_changed =
                        !input_value.trim().is_empty() && input_value.trim() != delete_title;
                    this.child(
                        div()
                            .flex()
                            .flex_col()
                            .gap(px(10.0))
                            .child(
                                div()
                                    .p(px(12.0))
                                    .rounded(px(8.0))
                                    .bg(p.surface_2)
                                    .border_1()
                                    .border_color(p.border)
                                    .flex()
                                    .flex_col()
                                    .gap(px(8.0))
                                    .child(
                                        div()
                                            .text_size(px(12.0))
                                            .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                                            .text_color(p.text_2)
                                            .child("Project Name"),
                                    )
                                    .child(
                                        div()
                                            .flex()
                                            .items_center()
                                            .gap(px(8.0))
                                            .child(
                                                div().flex_1().min_w_0().child(
                                                    phone_dialogs::field(
                                                        Input::new(input)
                                                            .id("modal-input")
                                                            .aria_label("Project Name"),
                                                        phone,
                                                    ),
                                                ),
                                            )
                                            .child(
                                                phone_dialogs::button(
                                                    Button::new("project-settings-rename-btn"),
                                                    phone,
                                                )
                                                    .primary()
                                                    .label(if busy { "Saving…" } else { "Save" })
                                                    .disabled(busy || !can_submit || !rename_changed)
                                                    .on_click(cx.listener(|this, _, window, cx| {
                                                        this.submit_modal(Some(window), cx);
                                                    })),
                                            ),
                                    ),
                            )
                            .child(export)
                            .child(
                                div()
                                    .p(px(12.0))
                                    .rounded(px(8.0))
                                    .bg(p.surface_2)
                                    .border_1()
                                    .border_color(p.border)
                                    .flex()
                                    .items_center()
                                    .justify_between()
                                    .gap(px(12.0))
                                    .child(
                                        div()
                                            .flex_1()
                                            .min_w_0()
                                            .flex()
                                            .flex_col()
                                            .gap(px(2.0))
                                            .child(
                                                div()
                                                    .text_size(px(12.5))
                                                    .font_weight(gpui_kit::FontWeight::MEDIUM)
                                                    .text_color(p.text)
                                                    .child(if proj_archived {
                                                        "Restore project"
                                                    } else {
                                                        "Archive project"
                                                    }),
                                            )
                                            .child(
                                                div()
                                                    .text_size(phone_dialogs::small_text(phone, 11.5))
                                                    .text_color(p.text_3)
                                                    .child(if proj_archived {
                                                        "Move back to active projects."
                                                    } else {
                                                        "Hide from active projects; restore anytime."
                                                    }),
                                            ),
                                    )
                                    .child(if proj_archived {
                                        div()
                                            .id("project-settings-restore-btn")
                                            .test_support()
                                            .flex_none()
                                            .h(px(if phone { TARGET } else { 28.0 }))
                                            .px(px(12.0))
                                            .rounded(px(6.0))
                                            .bg(p.surface_3)
                                            .border_1()
                                            .border_color(p.border_strong)
                                            .flex()
                                            .items_center()
                                            .justify_center()
                                            .text_size(px(12.0))
                                            .font_weight(gpui_kit::FontWeight::MEDIUM)
                                            .text_color(p.text)
                                            .when(busy, |this| this.opacity(0.5))
                                            .when(!busy, |this| {
                                                this.cursor_pointer()
                                                    .hover(|st| {
                                                        st.bg(p.surface).border_color(p.text_3)
                                                    })
                                                    .on_click(cx.listener(move |this, _, _, cx| {
                                                        this.restore_project(
                                                            archive_id.clone(),
                                                            cx,
                                                        );
                                                    }))
                                            })
                                            .child("Restore")
                                            .into_any_element()
                                    } else {
                                        div()
                                            .id("project-settings-archive-btn")
                                            .test_support()
                                            .flex_none()
                                            .h(px(if phone { TARGET } else { 28.0 }))
                                            .px(px(12.0))
                                            .rounded(px(6.0))
                                            .bg(p.surface_3)
                                            .border_1()
                                            .border_color(p.border_strong)
                                            .flex()
                                            .items_center()
                                            .justify_center()
                                            .text_size(px(12.0))
                                            .font_weight(gpui_kit::FontWeight::MEDIUM)
                                            .text_color(p.text)
                                            .when(busy, |this| this.opacity(0.5))
                                            .when(!busy, |this| {
                                                this.cursor_pointer()
                                                    .hover(|st| {
                                                        st.bg(p.surface).border_color(p.text_3)
                                                    })
                                                    .on_click(cx.listener(
                                                        move |this, _, window, cx| {
                                                            this.open_archive_project_modal(
                                                                archive_id.clone(),
                                                                archive_title.clone(),
                                                                Some(window),
                                                                cx,
                                                            );
                                                        },
                                                    ))
                                            })
                                            .child("Archive")
                                            .into_any_element()
                                    }),
                            )
                            .child(
                                div()
                                    .p(px(12.0))
                                    .rounded(px(8.0))
                                    .bg(p.surface_2)
                                    .border_1()
                                    .border_color(p.border)
                                    .flex()
                                    .items_center()
                                    .justify_between()
                                    .gap(px(12.0))
                                    .child(
                                        div()
                                            .flex_1()
                                            .min_w_0()
                                            .flex()
                                            .flex_col()
                                            .gap(px(2.0))
                                            .child(
                                                div()
                                                    .text_size(px(12.5))
                                                    .font_weight(gpui_kit::FontWeight::MEDIUM)
                                                    .text_color(p.text)
                                                    .child("Delete project"),
                                            )
                                            .child(
                                                div()
                                                    .text_size(phone_dialogs::small_text(phone, 11.5))
                                                    .text_color(p.text_3)
                                                    .child("Permanently remove project and scenes."),
                                            ),
                                    )
                                    .child(
                                        phone_dialogs::button(
                                            Button::new("project-settings-delete-btn"),
                                            phone,
                                        )
                                            .danger()
                                            .label("Delete…")
                                            .disabled(busy)
                                            .on_click(cx.listener(move |this, _, window, cx| {
                                                this.open_delete_project_modal(
                                                    delete_id.clone(),
                                                    delete_title.clone(),
                                                    Some(window),
                                                    cx,
                                                );
                                            })),
                                    ),
                            ),
                    )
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
                                    .when(phone, |this| {
                                        this.min_h(px(TARGET)).flex().items_center()
                                    })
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
                        .when(is_settings, |this| {
                            this.child(
                                phone_dialogs::button(Button::new("modal-close-btn"), phone)
                                    .secondary()
                                    .label("Close")
                                    .disabled(busy)
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.close_modal(Some(window), cx);
                                    })),
                            )
                        })
                        .when(!is_settings, |this| {
                            this.child(
                                phone_dialogs::button(Button::new("modal-cancel-btn"), phone)
                                    .secondary()
                                    .label("Cancel")
                                    .disabled(busy)
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.close_modal(Some(window), cx);
                                    })),
                            )
                            .child({
                                let btn =
                                    phone_dialogs::button(Button::new("modal-confirm-btn"), phone)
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
                            })
                        }),
                ),
        )
        .into_any_element()
}
