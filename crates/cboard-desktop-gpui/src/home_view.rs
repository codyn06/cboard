use crate::{
    model::{
        filter_projects, format_activity_label, project_counts_label, project_scope_count,
        ProjectEntry, ProjectScope, REFRESH_SPIN_PERIOD,
    },
    shell_view::CboardApp,
    theme::{live_on, Palette},
};
use gpui_kit::{
    assets::IconName as AssetIcon,
    component::{
        button::{Button, ButtonVariants as _},
        input::{Input, InputState},
        Icon, IconName, IconNamed as _, Sizable as _,
    },
    div, percentage,
    prelude::FluentBuilder as _,
    px, svg, Animation, AnimationExt as _, AnyElement, AppContext as _, Context, Entity,
    FontWeight, InteractiveElement as _, IntoElement, MouseButton, ParentElement as _,
    StatefulInteractiveElement as _, Styled as _, TestSupportExt as _, Transformation, Window,
};

#[allow(clippy::too_many_arguments)]
pub fn render_home(
    palette: Palette,
    projects: &[ProjectEntry],
    loading: bool,
    refresh_spinning: bool,
    refresh_spin_gen: u64,
    error: Option<&str>,
    server_url: &str,
    scope: ProjectScope,
    viewer: &str,
    last_active_project: Option<&str>,
    search_input: &Entity<InputState>,
    importing: bool,
    cx: &mut Context<CboardApp>,
) -> AnyElement {
    let live_query = search_input.read(cx).value().to_string();
    let visible = filter_projects(projects, &live_query, scope, viewer);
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
                .child(render_header(
                    palette,
                    total,
                    server_url,
                    refresh_spinning,
                    refresh_spin_gen,
                    importing,
                    cx,
                ))
                .child(render_toolbar(
                    palette,
                    projects,
                    scope,
                    viewer,
                    search_input,
                    cx,
                ))
                .when_some(error, |this, err| {
                    this.child(render_error_banner(palette, err, server_url, cx))
                })
                .child(render_project_grid(
                    palette,
                    &visible,
                    loading,
                    &live_query,
                    scope,
                    viewer,
                    last_active_project,
                    cx,
                )),
        )
        .into_any_element()
}

fn render_header(
    palette: Palette,
    total: usize,
    server_url: &str,
    refresh_spinning: bool,
    refresh_spin_gen: u64,
    importing: bool,
    cx: &mut Context<CboardApp>,
) -> AnyElement {
    div()
        .flex()
        .flex_wrap()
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
                .flex_wrap()
                .items_center()
                .gap(px(8.0))
                .child(
                    div()
                        .id("refresh-projects")
                        .test_support()
                        .h(px(28.0))
                        .px(px(10.0))
                        .rounded(px(6.0))
                        .bg(palette.surface_2)
                        .border_1()
                        .border_color(palette.border)
                        .cursor_pointer()
                        .hover(|st| st.bg(palette.surface_3).border_color(palette.border_strong))
                        .flex()
                        .items_center()
                        .gap(px(6.0))
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.refresh_projects(cx);
                        }))
                        .child(if refresh_spinning {
                            Icon::new(AssetIcon::RefreshCw)
                                .xsmall()
                                .text_color(palette.accent_text)
                                .with_animation(
                                    ("projects-refresh-spin", refresh_spin_gen),
                                    Animation::new(REFRESH_SPIN_PERIOD).repeat(),
                                    |this, delta| {
                                        this.transform(Transformation::rotate(percentage(
                                            delta.clamp(0., 1.),
                                        )))
                                    },
                                )
                                .into_any_element()
                        } else {
                            Icon::new(AssetIcon::RefreshCw)
                                .xsmall()
                                .text_color(palette.text_2)
                                .into_any_element()
                        })
                        .child(
                            div()
                                .text_size(px(12.5))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(palette.text_2)
                                .child("Refresh"),
                        ),
                )
                .child(crate::shell_view::import_button(importing, cx))
                .child(
                    Button::new("join-project-btn")
                        .secondary()
                        .small()
                        .label("Join via Invite")
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.open_join_project_modal(Some(window), cx);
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
    projects: &[ProjectEntry],
    scope: ProjectScope,
    viewer: &str,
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
            div().w(px(320.0)).max_w_full().child(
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
        .child(
            div()
                .min_w_0()
                .flex()
                .flex_wrap()
                .items_center()
                .gap(px(6.0))
                .children(ProjectScope::ALL.into_iter().map(|(s, label)| {
                    let active = scope == s;
                    let count = project_scope_count(projects, s, viewer);
                    div()
                        .id(format!("scope-{}", label))
                        .test_support()
                        .px(px(12.0))
                        .py(px(6.0))
                        .rounded(px(6.0))
                        .cursor_pointer()
                        .flex()
                        .items_center()
                        .gap(px(6.0))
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
                        .child(
                            div()
                                .id(format!("scope-count-{label}"))
                                .test_support()
                                .px(px(6.0))
                                .py(px(1.0))
                                .rounded(px(999.0))
                                .bg(if active {
                                    palette.surface
                                } else {
                                    palette.surface_2
                                })
                                .text_size(px(11.0))
                                .text_color(if active {
                                    palette.accent_text
                                } else {
                                    palette.text_3
                                })
                                .child(format!("{count}")),
                        )
                })),
        )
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

#[allow(clippy::too_many_arguments)]
fn render_project_grid(
    palette: Palette,
    visible: &[&ProjectEntry],
    loading: bool,
    query: &str,
    scope: ProjectScope,
    viewer: &str,
    last_active_project: Option<&str>,
    cx: &mut Context<CboardApp>,
) -> AnyElement {
    if visible.is_empty() {
        let message = if loading {
            "Loading projects from cboard-server…"
        } else if !query.trim().is_empty() {
            "No projects match that search."
        } else if scope == ProjectScope::Archived {
            "No archived projects."
        } else if scope == ProjectScope::Shared {
            "Nothing has been shared with you yet."
        } else {
            "No projects yet. Start one to get a canvas, notebooks, documents and a graph."
        };
        let offer_create = !loading
            && query.trim().is_empty()
            && !matches!(scope, ProjectScope::Archived | ProjectScope::Shared);
        return div()
            .id("home-empty")
            .test_support()
            .px(px(24.0))
            .py(px(48.0))
            .flex_col()
            .gap(px(12.0))
            .rounded(px(10.0))
            .bg(palette.surface)
            .border_1()
            .border_color(palette.border)
            .flex()
            .items_center()
            .justify_center()
            .text_size(px(14.0))
            .text_color(palette.text_2)
            .child(
                div()
                    .id("home-empty-text")
                    .test_support()
                    .max_w_full()
                    .text_center()
                    .child(message),
            )
            .when(offer_create, |this| {
                this.child(
                    Button::new("home-empty-create")
                        .primary()
                        .small()
                        .label("New Project")
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.open_new_project_modal(Some(window), cx);
                        })),
                )
            })
            .into_any_element();
    }

    div()
        .flex()
        .flex_wrap()
        .gap(px(14.0))
        .children(visible.iter().map(|project| {
            let pid = project.id.clone();
            let pid_settings = project.id.clone();
            let is_public = project.is_public();
            let archived = project.archived;
            let name = project.name().to_owned();
            let title_for_settings = project.title.clone();
            let short_id = project.short_id().to_owned();
            let shared = !viewer.is_empty() && project.owner_id != viewer;
            let synced = project.synced;
            let last_opened = last_active_project == Some(project.id.as_str());
            let counts_label = project_counts_label(project);
            let activity_label = format_activity_label(project.updated_at.as_deref());
            let pid_card = project.id.clone();

            div()
                .id(format!("project-card-{}", project.id))
                .test_support()
                .w(px(330.0))
                .max_w_full()
                .p(px(16.0))
                .rounded(px(10.0))
                .bg(palette.surface)
                .border_1()
                .border_color(palette.border)
                .cursor_pointer()
                .flex()
                .flex_col()
                .gap(px(10.0))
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
                .when(synced || last_opened, |this| {
                    this.child(
                        div()
                            .flex()
                            .items_center()
                            .flex_wrap()
                            .gap(px(6.0))
                            .when(synced, |row| {
                                row.child(
                                    div()
                                        .id(format!("project-synced-{pid_card}"))
                                        .test_support()
                                        .px(px(7.0))
                                        .py(px(2.0))
                                        .rounded(px(999.0))
                                        .bg(palette.accent_soft)
                                        .border_1()
                                        .border_color(palette.accent)
                                        .text_size(px(11.0))
                                        .font_weight(gpui_kit::FontWeight::MEDIUM)
                                        .text_color(palette.accent_text)
                                        .child("Synced"),
                                )
                            })
                            .when(last_opened, |row| {
                                row.child(
                                    div()
                                        .id(format!("project-last-opened-{pid_card}"))
                                        .test_support()
                                        .px(px(7.0))
                                        .py(px(2.0))
                                        .rounded(px(999.0))
                                        .bg(palette.surface_2)
                                        .border_1()
                                        .border_color(palette.border_strong)
                                        .text_size(px(11.0))
                                        .font_weight(gpui_kit::FontWeight::MEDIUM)
                                        .text_color(palette.text_2)
                                        .child("Last opened"),
                                )
                            }),
                    )
                })
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(2.0))
                        .child(
                            div()
                                .id(format!("project-counts-{pid_card}"))
                                .test_support()
                                .text_size(px(12.0))
                                .text_color(palette.text_2)
                                .child(counts_label),
                        )
                        .when_some(activity_label, |col, ts| {
                            col.child(
                                div()
                                    .id(format!("project-activity-{pid_card}"))
                                    .test_support()
                                    .text_size(px(11.5))
                                    .text_color(palette.text_3)
                                    .child(format!("Updated {ts}")),
                            )
                        }),
                )
                .child(
                    div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap(px(6.0))
                        .text_size(px(12.0))
                        .text_color(palette.text_3)
                        .child(format!(
                            "{}ID {short_id}",
                            if shared { "Shared · " } else { "" }
                        ))
                        .child(
                            div()
                                .id(format!("project-settings-{pid_settings}"))
                                .test_support()
                                .p(px(5.0))
                                .rounded(px(6.0))
                                .cursor_pointer()
                                .bg(palette.surface_2)
                                .border_1()
                                .border_color(palette.border)
                                .hover(|st| {
                                    st.bg(palette.surface_3).border_color(palette.border_strong)
                                })
                                .flex()
                                .items_center()
                                .justify_center()
                                .on_mouse_down(MouseButton::Left, |_, _, cx| {
                                    cx.stop_propagation();
                                })
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    cx.stop_propagation();
                                    this.open_project_settings_modal(
                                        pid_settings.clone(),
                                        title_for_settings.clone(),
                                        archived,
                                        Some(window),
                                        cx,
                                    );
                                }))
                                .child(
                                    Icon::new(AssetIcon::Settings)
                                        .xsmall()
                                        .text_color(palette.text_2),
                                ),
                        ),
                )
        }))
        .into_any_element()
}

fn visibility_badge(palette: Palette, is_public: bool, archived: bool) -> AnyElement {
    let (label, color) = if archived {
        ("Archived", palette.warn)
    } else if is_public {
        ("Public", live_on(palette.live, palette.surface_2))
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
