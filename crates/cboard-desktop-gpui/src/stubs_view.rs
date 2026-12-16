use crate::{model::Surface, shell_view::CboardApp, theme::Palette};
use gpui_kit::{
    component::{
        button::{Button, ButtonVariants as _},
        Icon, IconName, Sizable as _,
    },
    div, px, AnyElement, Context, InteractiveElement as _, IntoElement, ParentElement as _,
    Styled as _,
};

pub fn render_stub_surface(
    palette: Palette,
    surface: Surface,
    project_title: Option<&str>,
    cx: &mut Context<CboardApp>,
) -> AnyElement {
    let (icon, accent, summary) = match surface {
        Surface::Notebooks => (
            IconName::BookOpen,
            palette.notebooks,
            "Handwritten pages, ink strokes, and spatial notebooks are out of scope for the native GPUI spike.",
        ),
        Surface::Documents => (
            IconName::FileText,
            palette.documents,
            "Rich-text document pages and workspace Markdown views are out of scope for the native GPUI spike.",
        ),
        Surface::Graph => (
            IconName::Network,
            palette.graph,
            "The interactive read-only knowledge graph explorer is out of scope for the native GPUI spike.",
        ),
        Surface::Home | Surface::Canvas | Surface::Settings => {
            (IconName::Frame, palette.canvas, "")
        }
    };

    let project_line = project_title
        .filter(|t| !t.trim().is_empty())
        .map(|t| format!("Active project: {t}"))
        .unwrap_or_else(|| "No project open".to_owned());

    div()
        .id(format!("stub-{}", surface.label()))
        .flex_1()
        .size_full()
        .bg(palette.bg_app)
        .flex()
        .items_center()
        .justify_center()
        .p(px(24.0))
        .child(
            div()
                .w(px(460.0))
                .p(px(28.0))
                .rounded(px(12.0))
                .bg(palette.surface)
                .border_1()
                .border_color(palette.border)
                .flex()
                .flex_col()
                .items_center()
                .gap(px(14.0))
                .child(
                    div()
                        .size(px(48.0))
                        .rounded(px(10.0))
                        .bg(palette.surface_2)
                        .border_1()
                        .border_color(palette.border)
                        .flex()
                        .items_center()
                        .justify_center()
                        .child(Icon::new(icon).large().text_color(accent)),
                )
                .child(
                    div()
                        .text_size(px(18.0))
                        .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                        .text_color(palette.text)
                        .child(format!("{} (Spike Stub)", surface.label())),
                )
                .child(
                    div()
                        .text_size(px(12.0))
                        .text_color(palette.text_3)
                        .child(project_line),
                )
                .child(
                    div()
                        .text_size(px(13.0))
                        .text_color(palette.text_2)
                        .text_center()
                        .child(summary),
                )
                .child(
                    div()
                        .pt(px(6.0))
                        .flex()
                        .items_center()
                        .gap(px(10.0))
                        .child(
                            Button::new("stub-open-canvas")
                                .primary()
                                .small()
                                .icon(IconName::Frame)
                                .label("Open Canvas")
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.switch_surface(Surface::Canvas, Some(window), cx);
                                })),
                        )
                        .child(
                            Button::new("stub-go-home")
                                .secondary()
                                .small()
                                .label("Back to Home")
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.switch_surface(Surface::Home, Some(window), cx);
                                })),
                        ),
                ),
        )
        .into_any_element()
}
