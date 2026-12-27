//! The inspector's component parts (#411): what a main or a copy offers, and the few things that
//! can be changed on a layer inside a copy.

use super::{labeled_input, prop_section, ColorTarget, InspectorEvent, InspectorView};
use crate::{
    canvas_view::ComponentAction,
    scene::{field_value, parse_css_color, Layer, Shape},
    theme::Palette,
};
use cboard_core::{
    component::{is_virtual, parse_override_key, split_virtual},
    scene::SceneNodeKind,
};
use gpui_kit::{
    component::{button::Button, input::Input, Disableable as _, Sizable as _},
    div, px, AnyElement, Context, InteractiveElement as _, IntoElement as _, ParentElement as _,
    Styled as _, TestSupportExt as _,
};
use serde_json::Value;

impl InspectorView {
    fn component_button(
        &self,
        id: &'static str,
        label: &'static str,
        action: ComponentAction,
        enabled: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        Button::new(id)
            .outline()
            .small()
            .label(label)
            .disabled(!enabled)
            .on_click(cx.listener(move |_, _, _, cx| {
                cx.emit(InspectorEvent::Component(action.clone()));
            }))
            .into_any_element()
    }

    /// The COMPONENT section of a selected layer: a main, a copy, or one that could become one.
    pub(super) fn component_section(
        &self,
        p: Palette,
        layer: &Layer,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let id = layer.node.id.clone();
        let editable = self.editable;
        let note = |text: String| {
            div()
                .id("inspector-component-note")
                .test_support()
                .text_size(px(11.5))
                .text_color(p.text_2)
                .child(text)
        };
        let mut body = div().flex().flex_col().gap(px(6.0));
        if let Some(copy) = &layer.copy {
            let name = match copy.title.as_str() {
                "" => "Missing component".to_owned(),
                title if copy.deleted => format!("Copy of {title} (deleted)"),
                title => format!("Copy of {title}"),
            };
            let overrides = layer
                .node
                .meta
                .as_object()
                .is_some_and(|m| m.keys().any(|k| parse_override_key(k).is_some()));
            let resized = layer.node.meta.get("w").is_some();
            body = body
                .child(note(name))
                .child(self.component_button(
                    "inspector-go-to-main",
                    "Go to main",
                    ComponentAction::GoToMain(id.clone()),
                    !copy.title.is_empty(),
                    cx,
                ))
                .child(self.component_button(
                    "inspector-reset-overrides",
                    "Reset overrides",
                    ComponentAction::Reset(id.clone()),
                    editable && overrides,
                    cx,
                ))
                .child(self.component_button(
                    "inspector-reset-size",
                    "Reset size",
                    ComponentAction::ResetSize(id.clone()),
                    editable && resized,
                    cx,
                ))
                .child(self.component_button(
                    "inspector-detach",
                    "Detach",
                    ComponentAction::Detach(id),
                    editable,
                    cx,
                ));
        } else if layer.kind == Some(SceneNodeKind::ComponentMaster) {
            body = body.child(note(
                "Main component. Changes here update every copy.".into(),
            ));
        } else if layer
            .kind
            .is_none_or(|k| !k.allowed_under(Some(SceneNodeKind::ComponentMaster)))
        {
            return div().into_any_element();
        } else {
            body = body.child(self.component_button(
                "inspector-create-component",
                "Create component",
                ComponentAction::Create,
                editable,
                cx,
            ));
        }
        prop_section(p, "COMPONENT", body.into_any_element())
    }

    /// Whether the selected layer is inside a copy, which has its own short inspector.
    pub(super) fn is_inside_copy(layer: &Layer) -> bool {
        is_virtual(&layer.node.id)
    }

    /// What can be overridden on a layer inside a copy: text, colours and visibility.
    pub(super) fn render_inner_layer(
        &self,
        p: Palette,
        layer: &Layer,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let id = layer.node.id.clone();
        let editable = self.editable;
        let color = |key: &str| {
            let raw = layer.node.meta.get(key).and_then(Value::as_str);
            let shown = field_value(layer, key);
            (raw.map(str::to_owned), parse_css_color(&shown), shown)
        };
        let is_text = layer.shape == Shape::Text;
        let is_copy = layer.copy.is_some();
        let mut body = div()
            .id("inspector-inner-layer")
            .test_support()
            .p(px(12.0))
            .flex()
            .flex_col()
            .gap(px(10.0))
            .child(
                div()
                    .id("inspector-layer-title")
                    .test_support()
                    .text_size(px(13.0))
                    .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                    .text_color(p.text)
                    .truncate()
                    .child(layer.label()),
            )
            .child(
                div()
                    .text_size(px(11.5))
                    .text_color(p.text_3)
                    .child("Inside a copy. Changes here are for this copy only."),
            );
        if is_text {
            body = body.child(prop_section(
                p,
                "TEXT",
                Input::new(&self.text_input)
                    .id("inspector-text-content")
                    .xsmall()
                    .disabled(!editable)
                    .aria_label("Text content")
                    .into_any_element(),
            ));
        }
        if layer.kind != Some(SceneNodeKind::Group) && !is_copy {
            let (raw, swatch, shown) = color("fill");
            let label = if is_text { "Color" } else { "Fill" };
            let fill = self.color_row(p, &id, ColorTarget::Fill, label, &shown, raw, swatch, cx);
            let mut colors = div().flex().flex_col().gap(px(7.0)).child(fill);
            if !is_text {
                let (raw, swatch, shown) = color("stroke");
                colors = colors.child(self.color_row(
                    p,
                    &id,
                    ColorTarget::Stroke,
                    "Stroke",
                    &shown,
                    raw,
                    swatch,
                    cx,
                ));
            }
            body = body.child(prop_section(p, "COLORS", colors.into_any_element()));
        }
        let copy = split_virtual(&id).map(|(copy, _)| copy.to_owned());
        let hide = if layer.hidden { "Show" } else { "Hide" };
        let target = id.clone();
        body = body.child(
            Button::new("inspector-inner-hide")
                .outline()
                .small()
                .label(hide)
                .disabled(!editable)
                .on_click(cx.listener(move |_, _, _, cx| {
                    cx.emit(InspectorEvent::ToggleHidden {
                        node_id: target.clone(),
                    });
                })),
        );
        body.child(self.component_button(
            "inspector-reset-overrides",
            "Reset",
            ComponentAction::Reset(id),
            editable,
            cx,
        ))
        .children(copy.map(|copy| {
            self.component_button(
                "inspector-go-to-main",
                "Go to main",
                ComponentAction::GoToMain(copy),
                true,
                cx,
            )
        }))
        .into_any_element()
    }

    /// A copy: its place, its size and its component.
    pub(super) fn render_copy(
        &self,
        p: Palette,
        layer: &Layer,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let placeable = self.editable && !layer.locked;
        let stacked = self
            .scene
            .as_ref()
            .is_some_and(|s| s.in_stack(&layer.node.id));
        let position = div()
            .flex()
            .gap(px(8.0))
            .child(labeled_input(
                p,
                "inspector-x",
                "X",
                &self.x_input,
                placeable && !stacked,
            ))
            .child(labeled_input(
                p,
                "inspector-y",
                "Y",
                &self.y_input,
                placeable && !stacked,
            ));
        let size = div()
            .flex()
            .gap(px(8.0))
            .child(labeled_input(
                p,
                "inspector-w",
                "W",
                &self.w_input,
                placeable,
            ))
            .child(labeled_input(
                p,
                "inspector-h",
                "H",
                &self.h_input,
                placeable,
            ));
        div()
            .id("inspector-fields")
            .p(px(12.0))
            .flex()
            .flex_col()
            .gap(px(10.0))
            .child(
                div()
                    .id("inspector-layer-title")
                    .test_support()
                    .text_size(px(13.0))
                    .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                    .text_color(p.text)
                    .truncate()
                    .child(layer.label()),
            )
            .child(prop_section(p, "POSITION", position.into_any_element()))
            .child(prop_section(p, "SIZE", size.into_any_element()))
            .children(self.layout_sections(p, layer, placeable, cx))
            .children(self.link_section(p, layer, cx))
            .child(self.component_section(p, layer, cx))
            .into_any_element()
    }
}
