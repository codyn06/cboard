//! Components on the canvas (#411): the Components list of the left rail, the mark a missing
//! component leaves, and dragging one onto the canvas.

use super::{CanvasViewportEvent, CanvasViewportView, LeftRailEvent, LeftRailView};
use crate::scene::ICON_PREFIX;
use crate::{scene::Layer, theme::Palette};
use cboard_canvas::Point;
use cboard_core::{scene::SceneNodeKind, ui_kit};
use gpui_kit::{
    assets::IconName as ExtraIcon,
    component::{
        input::{Input, InputState},
        Icon, Sizable as _,
    },
    div,
    prelude::FluentBuilder as _,
    px, svg, AnyElement, AppContext as _, Context, Hsla, InteractiveElement as _, IntoElement,
    ParentElement as _, Render, SharedString, StatefulInteractiveElement as _, Styled as _,
    TestSupportExt as _, Window,
};

/// Something to do with components, asked from the rail, a menu or the inspector.
#[derive(Debug, Clone, PartialEq)]
pub enum ComponentAction {
    Create,
    GoToMain(String),
    Reset(String),
    Detach(String),
    ResetSize(String),
    /// Puts a copy of `of` (a main's id or `kit:<key>`) with its middle at `at`, or in view.
    Place {
        of: String,
        at: Option<Point>,
    },
}

/// What is carried while a row of the Components list is dragged.
#[derive(Debug, Clone)]
pub struct ComponentDrag {
    pub of: String,
    pub name: SharedString,
}

impl Render for ComponentDrag {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
            .px(px(8.0))
            .py(px(4.0))
            .rounded(px(6.0))
            .border_1()
            .border_color(gpui_kit::rgba(0x6366_f1ff))
            .bg(gpui_kit::rgba(0x6366_f133))
            .text_size(px(12.0))
            .child(self.name.clone())
    }
}

impl CanvasViewportView {
    /// A row of the Components list was let go over the canvas, at `at` in the window.
    pub fn drop_component(
        &mut self,
        of: &str,
        at: gpui_kit::Point<gpui_kit::Pixels>,
        cx: &mut Context<Self>,
    ) {
        if !self.editable {
            return;
        }
        let world = self
            .camera
            .get()
            .screen_to_world(self.local_canvas_point(at));
        cx.emit(CanvasViewportEvent::Component(ComponentAction::Place {
            of: of.to_owned(),
            at: Some(world),
        }));
    }
}

/// The icon that marks a main or a copy in the layer list, in place of its shape's.
pub(super) fn mark(layer: &Layer, color: Hsla) -> Option<AnyElement> {
    let icon = match layer.kind? {
        SceneNodeKind::ComponentMaster => ExtraIcon::Component,
        SceneNodeKind::ComponentInstance => ExtraIcon::Diamond,
        _ => return None,
    };
    Some(
        svg()
            .path(icon.path())
            .flex_shrink_0()
            .size(px(13.0))
            .text_color(color)
            .into_any_element(),
    )
}

/// The words on the box that stands in for a copy that cannot be shown.
pub(super) fn broken(layer: &Layer) -> Option<&'static str> {
    cboard_export::canvas::broken_words(layer.copy.as_ref()?.state)
}

impl LeftRailView {
    pub fn is_search_focused(&self, window: &Window, cx: &gpui_kit::App) -> bool {
        use gpui_kit::Focusable as _;
        self.component_search
            .as_ref()
            .is_some_and(|input| input.focus_handle(cx).is_focused(window))
    }

    /// The Components section at the foot of the rail: the project's own and the UI kit.
    pub(super) fn components_section(
        &mut self,
        p: Palette,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let open = self.components_open;
        let header = div()
            .id("components-toggle")
            .test_support()
            .px(px(12.0))
            .py(px(8.0))
            .border_t_1()
            .border_color(p.border)
            .flex()
            .items_center()
            .justify_between()
            .cursor_pointer()
            .text_size(px(11.0))
            .font_weight(gpui_kit::FontWeight::SEMIBOLD)
            .text_color(p.text_3)
            .child("COMPONENTS")
            .child(
                Icon::new(if open {
                    ExtraIcon::ChevronDown
                } else {
                    ExtraIcon::ChevronUp
                })
                .xsmall()
                .text_color(p.text_3),
            )
            .on_click(cx.listener(|this, _, _, cx| {
                this.components_open = !this.components_open;
                cx.notify();
            }));
        let section = div().flex_none().flex().flex_col().child(header);
        if !open {
            return section.into_any_element();
        }
        let search = self
            .component_search
            .get_or_insert_with(|| {
                let input =
                    cx.new(|cx| InputState::new(window, cx).placeholder("Search components"));
                cx.observe(&input, |_, _, cx| cx.notify()).detach();
                input
            })
            .clone();
        let wanted = search.read(cx).value().trim().to_lowercase();
        let fits = |name: &str| name.to_lowercase().contains(&wanted);
        let own: Vec<(String, String, String)> = self
            .scene
            .as_ref()
            .map(|s| s.components())
            .unwrap_or_default()
            .into_iter()
            .filter(|c| c.kit.is_none() && fits(&c.title))
            .map(|c| (format!("component-{}", c.id), c.id, c.title))
            .collect();
        let kit: Vec<(String, String, String)> = ui_kit::KIT
            .iter()
            .filter(|k| fits(k.name))
            .map(|k| {
                (
                    format!("component-kit-{}", k.key),
                    format!("{}{}", ui_kit::PREFIX, k.key),
                    k.name.to_owned(),
                )
            })
            .collect();
        let editable = self.editable;
        let mut list = div()
            .id("components-list")
            .h(px(220.0))
            .overflow_y_scroll()
            .p(px(6.0))
            .flex()
            .flex_col()
            .gap(px(2.0));
        let icons = cboard_export::icons::search(&wanted);
        let none = own.is_empty() && kit.is_empty() && icons.is_empty();
        for (title, rows) in [("In this project", own), ("UI kit", kit)] {
            if rows.is_empty() {
                continue;
            }
            list = list.child(
                div()
                    .flex_none()
                    .px(px(8.0))
                    .py(px(2.0))
                    .text_size(px(10.5))
                    .text_color(p.text_3)
                    .child(title),
            );
            for (id, of, name) in rows {
                let drag = ComponentDrag {
                    of: of.clone(),
                    name: name.clone().into(),
                };
                list = list.child(
                    div()
                        .id(SharedString::from(id))
                        .test_support()
                        .flex_none()
                        .px(px(8.0))
                        .py(px(5.0))
                        .rounded(px(5.0))
                        .text_size(px(12.5))
                        .text_color(p.text)
                        .truncate()
                        .child(name)
                        .when(editable, |row| {
                            row.cursor_pointer()
                                .hover(|st| st.bg(p.surface_2))
                                .on_drag(drag, |drag, _, _, cx| cx.new(|_| drag.clone()))
                                .on_click(cx.listener(move |_, _, _, cx| {
                                    cx.emit(LeftRailEvent::Component(ComponentAction::Place {
                                        of: of.clone(),
                                        at: None,
                                    }));
                                }))
                        }),
                );
            }
        }
        if !icons.is_empty() {
            let grid = super::icons::grid("component-icon", &icons, p, |name, cell| {
                if !editable {
                    return cell;
                }
                let of = format!("{ICON_PREFIX}{name}");
                let drag = ComponentDrag {
                    of: of.clone(),
                    name: name.into(),
                };
                cell.cursor_pointer()
                    .on_drag(drag, |drag, _, _, cx| cx.new(|_| drag.clone()))
                    .on_click(cx.listener(move |_, _, _, cx| {
                        cx.emit(LeftRailEvent::Component(ComponentAction::Place {
                            of: of.clone(),
                            at: None,
                        }));
                    }))
            });
            list = list
                .child(
                    div()
                        .flex_none()
                        .px(px(8.0))
                        .py(px(2.0))
                        .text_size(px(10.5))
                        .text_color(p.text_3)
                        .child("Icons"),
                )
                .child(div().flex_none().child(grid))
                .child(self.icon_licence(p, cx));
        }
        if none {
            list = list.child(
                div()
                    .id("components-none")
                    .test_support()
                    .px(px(8.0))
                    .text_size(px(12.0))
                    .text_color(p.text_3)
                    .child("No component has that name."),
            );
        }
        section
            .child(
                div().px(px(8.0)).child(
                    Input::new(&search)
                        .id("components-search")
                        .xsmall()
                        .aria_label("Search components"),
                ),
            )
            .child(list)
            .into_any_element()
    }

    /// Who drew the icons, and under what terms; a press shows the licence in full.
    fn icon_licence(&self, p: Palette, cx: &mut Context<Self>) -> AnyElement {
        div()
            .flex_none()
            .px(px(8.0))
            .py(px(4.0))
            .flex()
            .flex_col()
            .gap(px(4.0))
            .text_size(px(10.5))
            .text_color(p.text_3)
            .child(
                div()
                    .id("icons-licence")
                    .test_support()
                    .cursor_pointer()
                    .child("Icons by Lucide (ISC licence)")
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.licence_open = !this.licence_open;
                        cx.notify();
                    })),
            )
            .when(self.licence_open, |this| {
                this.child(
                    div().id("icons-licence-text").test_support().child(
                        cboard_export::icons::NOTICE
                            .replace("```text\n", "")
                            .replace("```", ""),
                    ),
                )
            })
            .into_any_element()
    }

    /// The component items of a layer row's menu.
    pub(super) fn component_items(
        &self,
        p: Palette,
        id: &str,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let Some(layer) = self.scene.as_ref().and_then(|s| s.get(id)) else {
            return Vec::new();
        };
        let id = id.to_owned();
        let mut items = Vec::new();
        match layer.kind {
            Some(SceneNodeKind::ComponentMaster) => {}
            Some(SceneNodeKind::ComponentInstance) => {
                items.extend([
                    (
                        "rail-ctx-go-to-main",
                        "Go to main",
                        ComponentAction::GoToMain(id.clone()),
                    ),
                    (
                        "rail-ctx-reset",
                        "Reset overrides",
                        ComponentAction::Reset(id.clone()),
                    ),
                    ("rail-ctx-detach", "Detach", ComponentAction::Detach(id)),
                ]);
            }
            _ => items.push((
                "rail-ctx-component",
                "Create component",
                ComponentAction::Create,
            )),
        }
        items
            .into_iter()
            .map(|(id, label, action)| {
                div()
                    .id(id)
                    .test_support()
                    .px(px(8.0))
                    .py(px(6.0))
                    .rounded(px(5.0))
                    .cursor_pointer()
                    .hover(|st| st.bg(p.surface_2))
                    .text_size(px(12.5))
                    .text_color(p.text)
                    .child(label)
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.context_menu = None;
                        cx.notify();
                        cx.emit(LeftRailEvent::Component(action.clone()));
                    }))
                    .into_any_element()
            })
            .collect()
    }
}
