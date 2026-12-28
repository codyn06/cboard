use crate::{
    model::{build_commands, filter_commands, CommandKind, ProjectEntry},
    palette_search::{self, SearchStatus},
    shell_view::CboardApp,
    theme::Palette,
};
use gpui_kit::{
    component::{
        input::{Input, InputState},
        Icon, IconName, Sizable as _,
    },
    div, px, AnyElement, AppContext as _, Context, Entity, InteractiveElement as _, IntoElement,
    MouseButton, ParentElement as _, ScrollHandle, StatefulInteractiveElement as _, Styled as _,
    TestSupportExt as _, Window,
};

pub fn new_palette_input(window: &mut Window, cx: &mut Context<CboardApp>) -> Entity<InputState> {
    cx.new(|cx| InputState::new(window, cx).placeholder("Search this project or run a command…"))
}

#[allow(clippy::too_many_arguments)]
pub fn render_palette(
    palette: Palette,
    projects: &[ProjectEntry],
    has_active_project: bool,
    is_dark: bool,
    input: &Entity<InputState>,
    scroll: &ScrollHandle,
    query: &str,
    selected_idx: usize,
    results: &SearchStatus,
    cx: &mut Context<CboardApp>,
) -> AnyElement {
    let all = build_commands(projects, has_active_project, is_dark);
    let shown = filter_commands(&all, query);
    let rows = shown.len() + results.hits().len();
    let clamped_sel = selected_idx.min(rows.saturating_sub(1));
    let found = palette_search::render(palette, results, clamped_sel.checked_sub(shown.len()), cx);
    let searching = !matches!(results, SearchStatus::Off);

    div()
        .id("palette-backdrop")
        .key_context("CommandPalette")
        .test_support()
        .absolute()
        .inset_0()
        .bg(gpui_kit::rgba(0x0000_0088))
        .flex()
        .flex_col()
        .justify_start()
        .items_center()
        .pt(px(88.0))
        .pb(px(12.0))
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(|this, _, window, cx| {
                this.close_palette(window, cx);
            }),
        )
        .child(
            div()
                .id("palette-modal")
                .w(px(540.0))
                .max_w_full()
                .max_h(px(440.0))
                .min_h_0()
                .rounded(px(12.0))
                .bg(palette.surface)
                .border_1()
                .border_color(palette.border_strong)
                .shadow_lg()
                .flex()
                .flex_col()
                .overflow_hidden()
                .on_mouse_down(MouseButton::Left, |_, _, cx| {
                    cx.stop_propagation();
                })
                .child(
                    div()
                        .p(px(12.0))
                        .border_b_1()
                        .border_color(palette.border)
                        .child(
                            Input::new(input)
                                .id("palette-input")
                                .aria_label("Command palette")
                                .prefix(
                                    Icon::new(IconName::Search)
                                        .small()
                                        .text_color(palette.text_3),
                                ),
                        ),
                )
                .child(
                    div()
                        .id("palette-list")
                        .test_support()
                        .flex_1()
                        .overflow_y_scroll()
                        .track_scroll(scroll)
                        .p(px(6.0))
                        .flex()
                        .flex_col()
                        .gap(px(2.0))
                        .children(if shown.is_empty() && searching {
                            Vec::new()
                        } else if shown.is_empty() {
                            vec![div()
                                .py(px(24.0))
                                .flex()
                                .items_center()
                                .justify_center()
                                .text_size(px(13.0))
                                .text_color(palette.text_3)
                                .child("No matching commands.")
                                .into_any_element()]
                        } else {
                            shown
                                .into_iter()
                                .enumerate()
                                .map(|(idx, cmd)| {
                                    let active = idx == clamped_sel;
                                    let kind = cmd.kind.clone();
                                    let icon = match &cmd.kind {
                                        CommandKind::OpenProject(_) => IconName::Folder,
                                        CommandKind::GoSurface(crate::model::Surface::Settings) => {
                                            IconName::Settings
                                        }
                                        CommandKind::GoSurface(_) => IconName::LayoutDashboard,
                                        CommandKind::NewProject
                                        | CommandKind::NewPage
                                        | CommandKind::NewNotebook
                                        | CommandKind::NewDocument => IconName::Plus,
                                        CommandKind::ExportDocument(_)
                                        | CommandKind::ExportCanvas(_)
                                        | CommandKind::ExportNotebook(_) => IconName::File,
                                        CommandKind::Share => IconName::Globe,
                                        CommandKind::ToggleTheme => IconName::Sun,
                                        CommandKind::ToggleSidebars => IconName::PanelLeft,
                                        CommandKind::ZoomFit
                                        | CommandKind::ZoomReset
                                        | CommandKind::ZoomIn
                                        | CommandKind::ZoomOut => IconName::Maximize,
                                        CommandKind::Undo | CommandKind::Redo => IconName::Redo2,
                                        CommandKind::Group
                                        | CommandKind::Ungroup
                                        | CommandKind::WrapStack
                                        | CommandKind::Present => IconName::Frame,
                                        CommandKind::RefreshProjects => IconName::RefreshCw,
                                        CommandKind::Quit => IconName::Close,
                                    };
                                    div()
                                        .id(format!("pal-cmd-{}", cmd.id))
                                        .test_support()
                                        .px(px(10.0))
                                        .py(px(8.0))
                                        .rounded(px(6.0))
                                        .cursor_pointer()
                                        .bg(if active {
                                            palette.accent_soft
                                        } else {
                                            palette.surface
                                        })
                                        .hover(
                                            move |st| {
                                                if active {
                                                    st
                                                } else {
                                                    st.bg(palette.surface_2)
                                                }
                                            },
                                        )
                                        .flex()
                                        .items_center()
                                        .justify_between()
                                        .gap(px(10.0))
                                        .on_click(cx.listener(move |this, _, window, cx| {
                                            this.execute_command_with_window(
                                                kind.clone(),
                                                Some(window),
                                                cx,
                                            );
                                        }))
                                        .child(
                                            div()
                                                .flex()
                                                .items_center()
                                                .gap(px(8.0))
                                                .min_w_0()
                                                .child(Icon::new(icon).small().text_color(
                                                    if active {
                                                        palette.accent_text
                                                    } else {
                                                        palette.text_3
                                                    },
                                                ))
                                                .child(
                                                    div()
                                                        .text_size(px(13.0))
                                                        .text_color(if active {
                                                            palette.accent_text
                                                        } else {
                                                            palette.text
                                                        })
                                                        .truncate()
                                                        .child(cmd.title.clone()),
                                                ),
                                        )
                                        .child(
                                            div()
                                                .text_size(px(11.0))
                                                .text_color(palette.text_3)
                                                .child(format!("{} · {}", cmd.group, cmd.hint)),
                                        )
                                        .into_any_element()
                                })
                                .collect()
                        })
                        .children(found),
                ),
        )
        .into_any_element()
}
