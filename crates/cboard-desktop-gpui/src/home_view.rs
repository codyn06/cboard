use crate::{
    model::{filter_projects, ProjectEntry, ProjectScope},
    shell_view::CboardApp,
    theme::Palette,
};
use gpui_kit::{
    assets::IconName as AssetIcon,
    component::{
        button::{Button, ButtonVariants as _},
        input::{Input, InputState},
        Icon, IconName, IconNamed as _, Sizable as _,
    },
    div,
    prelude::FluentBuilder as _,
    px, svg, AnyElement, AppContext as _, Context, Entity, InteractiveElement as _, IntoElement,
    MouseButton, ParentElement as _, StatefulInteractiveElement as _, Styled as _,
    TestSupportExt as _, Window,
};

#[allow(clippy::too_many_arguments)]
pub fn render_home(
    palette: Palette,
    projects: &[ProjectEntry],
    loading: bool,
    error: Option<&str>,
    server_url: &str,
    scope: ProjectScope,
    search_input: &Entity<InputState>,
    search_query: &str,
    cx: &mut Context<CboardApp>,
) -> AnyElement {
    let visible = filter_projects(projects, search_query, scope);
    let total = projects.len();

    div()
        .id("home-surface")
        .flex_1()
        .size_full()
        .bg(palette.bg_app)
        .flex()
        .flex_col()
        .overflow_y_scroll()
        .child(
            div()
                .w_full()
                .max_w(px(1080.0))
                .mx_auto()
                .px(px(28.0))
                .py(px(28.0))
                .flex()
                .flex_col()
                .gap(px(20.0))
                .child(render_header(palette, total, server_url, loading, cx))
                .child(render_toolbar(palette, scope, search_input, cx))
                .when_some(error, |this, err| {
                    this.child(render_error_banner(palette, err, server_url, cx))
                })
                .child(render_project_grid(
                    palette,
                    &visible,
                    loading,
                    search_query,
                    scope,
                    cx,
                )),
        )
        .into_any_element()
}

fn render_header(
    palette: Palette,
    total: usize,
    server_url: &str,
    loading: bool,
    cx: &mut Context<CboardApp>,
) -> AnyElement {
    div()
        .flex()
        .items_center()
        .justify_between()
        .gap(px(12.0))
        .child(
            div()
                .flex()
                .flex_col()
                .gap(px(4.0))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(10.0))
                        .child(
                            div()
                                .text_size(px(22.0))
                                .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                                .text_color(palette.text)
                                .child("Projects"),
                        )
                        .child(
                            div()
                                .px(px(8.0))
                                .py(px(2.0))
                                .rounded(px(999.0))
                                .bg(palette.surface_2)
                                .border_1()
                                .border_color(palette.border)
                                .text_size(px(12.0))
                                .text_color(palette.text_2)
                                .child(format!("{total}")),
                        ),
                )
                .child(
                    div()
                        .text_size(px(12.0))
                        .text_color(palette.text_3)
                        .child(format!("Connected via local HTTP/WS · {server_url}")),
                ),
        )
        .child(
            div()
                .flex()
                .items_center()
                .gap(px(8.0))
                .child(
                    Button::new("refresh-projects")
                        .secondary()
                        .small()
                        .icon(IconName::RefreshCw)
                        .label(if loading { "Refreshing…" } else { "Refresh" })
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.refresh_projects(cx);
                        })),
                )
                .child(
                    Button::new("new-project-btn")
                        .primary()
                        .small()
                        .icon(IconName::Plus)
                        .label("New Project")
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.open_new_project_modal(Some(window), cx);
                        })),
                ),
        )
        .into_any_element()
}

fn render_toolbar(
    palette: Palette,
    scope: ProjectScope,
    search_input: &Entity<InputState>,
    cx: &mut Context<CboardApp>,
) -> AnyElement {
    div()
        .flex()
        .items_center()
        .justify_between()
        .gap(px(12.0))
        .flex_wrap()
        .child(
            div().w(px(320.0)).child(
                Input::new(search_input)
                    .id("home-search")
                    .aria_label("Search projects")
                    .prefix(
                        gpui_kit::component::Icon::new(IconName::Search)
                            .small()
                            .text_color(palette.text_3),
                    ),
            ),
        )
        .child(div().flex().items_center().gap(px(6.0)).children(
            ProjectScope::ALL.into_iter().map(|(s, label)| {
                let active = scope == s;
                div()
                    .id(format!("scope-{}", label))
                    .test_support()
                    .px(px(12.0))
                    .py(px(6.0))
                    .rounded(px(6.0))
                    .cursor_pointer()
                    .text_size(px(13.0))
                    .font_weight(if active {
                        gpui_kit::FontWeight::MEDIUM
                    } else {
                        gpui_kit::FontWeight::NORMAL
                    })
                    .bg(if active {
                        palette.accent_soft
                    } else {
                        palette.surface
                    })
                    .border_1()
                    .border_color(if active {
                        palette.accent
                    } else {
                        palette.border
                    })
                    .text_color(if active {
                        palette.accent_text
                    } else {
                        palette.text_2
                    })
                    .hover(|st| {
                        if active {
                            st
                        } else {
                            st.bg(palette.surface_2).border_color(palette.border_strong)
                        }
                    })
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.set_project_scope(s, cx);
                    }))
                    .child(label)
            }),
        ))
        .into_any_element()
}

fn render_error_banner(
    palette: Palette,
    error: &str,
    server_url: &str,
    cx: &mut Context<CboardApp>,
) -> AnyElement {
    div()
        .p(px(14.0))
        .rounded(px(8.0))
        .bg(palette.surface)
        .border_1()
        .border_color(palette.danger)
        .flex()
        .items_center()
        .justify_between()
        .gap(px(12.0))
        .child(
            div()
                .flex()
                .items_center()
                .gap(px(10.0))
                .child(
                    gpui_kit::component::Icon::new(IconName::TriangleAlert)
                        .small()
                        .text_color(palette.danger),
                )
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(2.0))
                        .child(
                            div()
                                .text_size(px(13.0))
                                .font_weight(gpui_kit::FontWeight::MEDIUM)
                                .text_color(palette.text)
                                .child(format!("Could not reach cboard-server at {server_url}")),
                        )
                        .child(
                            div()
                                .text_size(px(12.0))
                                .text_color(palette.text_2)
                                .child(error.to_owned()),
                        ),
                ),
        )
        .child(
            Button::new("retry-projects")
                .secondary()
                .small()
                .label("Retry")
                .on_click(cx.listener(|this, _, _, cx| {
                    this.refresh_projects(cx);
                })),
        )
        .into_any_element()
}

fn render_project_grid(
    palette: Palette,
    visible: &[&ProjectEntry],
    loading: bool,
    query: &str,
    scope: ProjectScope,
    cx: &mut Context<CboardApp>,
) -> AnyElement {
    if visible.is_empty() {
        let message = if loading {
            "Loading projects from cboard-server…"
        } else if !query.trim().is_empty() {
            "No projects match that search."
        } else if scope == ProjectScope::Archived {
            "No archived projects."
        } else {
            "No projects found."
        };
        return div()
            .py(px(48.0))
            .rounded(px(10.0))
            .bg(palette.surface)
            .border_1()
            .border_color(palette.border)
            .flex()
            .items_center()
            .justify_center()
            .text_size(px(14.0))
            .text_color(palette.text_2)
            .child(message)
            .into_any_element();
    }

    div()
        .flex()
        .flex_wrap()
        .gap(px(14.0))
        .children(visible.iter().map(|project| {
            let pid = project.id.clone();
            let pid_rename = project.id.clone();
            let pid_archive = project.id.clone();
            let pid_restore = project.id.clone();
            let pid_delete = project.id.clone();
            let is_public = project.is_public();
            let archived = project.archived;
            let name = project.name().to_owned();
            let title_for_rename = project.title.clone();
            let title_for_archive = name.clone();
            let title_for_delete = project.title.clone();
            let short_id = project.short_id().to_owned();

            div()
                .id(format!("project-card-{}", project.id))
                .test_support()
                .w(px(330.0))
                .p(px(16.0))
                .rounded(px(10.0))
                .bg(palette.surface)
                .border_1()
                .border_color(palette.border)
                .cursor_pointer()
                .flex()
                .flex_col()
                .gap(px(12.0))
                .hover(|st| st.bg(palette.surface_2).border_color(palette.accent))
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.open_project(pid.clone(), Some(window), cx);
                }))
                .child(
                    div()
                        .flex()
                        .items_start()
                        .justify_between()
                        .gap(px(10.0))
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap(px(8.0))
                                .min_w_0()
                                .child(
                                    div()
                                        .size(px(28.0))
                                        .rounded(px(6.0))
                                        .bg(palette.accent_soft)
                                        .flex()
                                        .items_center()
                                        .justify_center()
                                        .child(
                                            gpui_kit::component::Icon::new(IconName::Frame)
                                                .small()
                                                .text_color(palette.accent_text),
                                        ),
                                )
                                .child(
                                    div()
                                        .min_w_0()
                                        .text_size(px(15.0))
                                        .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                                        .text_color(palette.text)
                                        .truncate()
                                        .child(name),
                                ),
                        )
                        .child(visibility_badge(palette, is_public, archived)),
                )
                .child(
                    div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap(px(6.0))
                        .text_size(px(12.0))
                        .text_color(palette.text_3)
                        .child(format!("ID {short_id}"))
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap(px(4.0))
                                .on_mouse_down(MouseButton::Left, |_, _, cx| {
                                    cx.stop_propagation();
                                })
                                .when(!archived, |row| {
                                    row.child(card_action_btn(
                                        format!("project-rename-{pid_rename}"),
                                        palette,
                                        AssetIcon::Pencil,
                                        "Rename",
                                        false,
                                        cx.listener(move |this, _, window, cx| {
                                            cx.stop_propagation();
                                            this.open_rename_project_modal(
                                                pid_rename.clone(),
                                                title_for_rename.clone(),
                                                Some(window),
                                                cx,
                                            );
                                        }),
                                    ))
                                    .child(card_action_btn(
                                        format!("project-archive-{pid_archive}"),
                                        palette,
                                        AssetIcon::Archive,
                                        "Archive",
                                        false,
                                        cx.listener(move |this, _, window, cx| {
                                            cx.stop_propagation();
                                            this.open_archive_project_modal(
                                                pid_archive.clone(),
                                                title_for_archive.clone(),
                                                Some(window),
                                                cx,
                                            );
                                        }),
                                    ))
                                })
                                .when(archived, |row| {
                                    row.child(card_action_btn(
                                        format!("project-restore-{pid_restore}"),
                                        palette,
                                        AssetIcon::ArchiveRestore,
                                        "Restore",
                                        false,
                                        cx.listener(move |this, _, _, cx| {
                                            cx.stop_propagation();
                                            this.restore_project(pid_restore.clone(), cx);
                                        }),
                                    ))
                                    .child(card_action_btn(
                                        format!("project-delete-{pid_delete}"),
                                        palette,
                                        AssetIcon::Trash,
                                        "Delete",
                                        true,
                                        cx.listener(move |this, _, window, cx| {
                                            cx.stop_propagation();
                                            this.open_delete_project_modal(
                                                pid_delete.clone(),
                                                title_for_delete.clone(),
                                                Some(window),
                                                cx,
                                            );
                                        }),
                                    ))
                                }),
                        ),
                )
        }))
        .into_any_element()
}

fn visibility_badge(palette: Palette, is_public: bool, archived: bool) -> AnyElement {
    let (label, color) = if archived {
        ("Archived", palette.warn)
    } else if is_public {
        ("Public", palette.live)
    } else {
        ("Private", palette.text_3)
    };
    let icon_path = if is_public {
        IconName::Globe.path()
    } else {
        gpui_kit::assets::IconName::Lock.path()
    };

    div()
        .px(px(8.0))
        .py(px(3.0))
        .rounded(px(999.0))
        .bg(palette.surface_2)
        .border_1()
        .border_color(palette.border)
        .flex()
        .items_center()
        .gap(px(4.0))
        .when(!archived, |this| {
            this.child(svg().path(icon_path).size(px(11.0)).text_color(color))
        })
        .child(
            div()
                .text_size(px(11.0))
                .font_weight(gpui_kit::FontWeight::MEDIUM)
                .text_color(color)
                .child(label),
        )
        .into_any_element()
}

pub fn new_search_input(window: &mut Window, cx: &mut Context<CboardApp>) -> Entity<InputState> {
    cx.new(|cx| InputState::new(window, cx).placeholder("Filter projects by name or ID…"))
}

fn card_action_btn(
    id: String,
    palette: Palette,
    icon: AssetIcon,
    label: &'static str,
    danger: bool,
    on_click: impl Fn(&gpui_kit::ClickEvent, &mut Window, &mut gpui_kit::App) + 'static,
) -> AnyElement {
    let fg = if danger {
        palette.danger
    } else {
        palette.text_2
    };
    div()
        .id(id)
        .test_support()
        .px(px(7.0))
        .py(px(3.0))
        .rounded(px(5.0))
        .cursor_pointer()
        .bg(palette.surface_2)
        .border_1()
        .border_color(palette.border)
        .hover(|st| st.bg(palette.surface_3).border_color(palette.border_strong))
        .flex()
        .items_center()
        .gap(px(4.0))
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .on_click(on_click)
        .child(Icon::new(icon).xsmall().text_color(fg))
        .child(div().text_size(px(11.0)).text_color(fg).child(label))
        .into_any_element()
}
