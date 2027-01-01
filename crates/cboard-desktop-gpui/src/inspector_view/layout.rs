//! Auto layout in the inspector: the settings of a stack and how a layer in one is sized.

use super::{labeled_input, prop_section, InspectorEvent, InspectorView};
use crate::{scene::Layer, theme::Palette};
use cboard_core::{layout, scene::SceneNodeKind};
use gpui_kit::{
    component::{
        button::{Button, ButtonVariants as _},
        Disableable as _, Sizable as _,
    },
    div,
    prelude::FluentBuilder as _,
    px, AnyElement, Context, IntoElement as _, ParentElement as _, Styled as _,
};
use serde_json::{json, Value};

/// One choice: element id, label, the value it stores (`None` removes the key).
type Choice = (&'static str, &'static str, Option<&'static str>);

const DIRECTIONS: [Choice; 3] = [
    ("inspector-layout-none", "None", None),
    ("inspector-layout-row", "Row", Some("row")),
    ("inspector-layout-column", "Column", Some("column")),
];
const ALIGNS: [Choice; 3] = [
    ("inspector-layout-align-start", "Start", None),
    ("inspector-layout-align-center", "Center", Some("center")),
    ("inspector-layout-align-end", "End", Some("end")),
];
const JUSTIFIES: [Choice; 4] = [
    ("inspector-layout-justify-start", "Start", None),
    ("inspector-layout-justify-center", "Center", Some("center")),
    ("inspector-layout-justify-end", "End", Some("end")),
    (
        "inspector-layout-justify-between",
        "Spread",
        Some("space_between"),
    ),
];
const WIDTHS: [Choice; 3] = [
    ("inspector-layout-width-fixed", "Fixed", None),
    ("inspector-layout-width-fit", "Fit", Some("fit")),
    ("inspector-layout-width-fill", "Fill", Some("fill")),
];
const HEIGHTS: [Choice; 3] = [
    ("inspector-layout-height-fixed", "Fixed", None),
    ("inspector-layout-height-fit", "Fit", Some("fit")),
    ("inspector-layout-height-fill", "Fill", Some("fill")),
];

impl InspectorView {
    pub(super) fn layout_sections(
        &self,
        p: Palette,
        layer: &Layer,
        enabled: bool,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let mut out = Vec::new();
        let frame = matches!(
            layer.kind,
            Some(SceneNodeKind::Frame | SceneNodeKind::ComponentMaster)
        );
        let id = layer.node.id.as_str();
        let stack = self.scene.as_ref().is_some_and(|s| s.is_stack(id));
        let child = self.scene.as_ref().is_some_and(|s| s.in_stack(id));
        if frame {
            let mut body = div().flex().flex_col().gap(px(7.0)).child(self.choices(
                layer,
                layout::LAYOUT,
                &DIRECTIONS,
                enabled,
                cx,
            ));
            if stack {
                let fit = |key: &'static str, id: &'static str, label: &'static str| {
                    let on = layer.node.meta.get(key).and_then(Value::as_str) == Some("fit");
                    let next = if on { Value::Null } else { json!("fit") };
                    (key, id, label, on, next)
                };
                let fits = [
                    fit(layout::WIDTH_MODE, "inspector-layout-fit-w", "Fit width"),
                    fit(layout::HEIGHT_MODE, "inspector-layout-fit-h", "Fit height"),
                ];
                body = body
                    .child(
                        div()
                            .flex()
                            .gap(px(8.0))
                            .child(labeled_input(
                                p,
                                "inspector-layout-gap",
                                "Gap",
                                &self.gap_input,
                                enabled,
                            ))
                            .child(labeled_input(
                                p,
                                "inspector-layout-padding",
                                "Pad",
                                &self.padding_input,
                                enabled,
                            )),
                    )
                    .child(caption(p, "Align").child(self.choices(
                        layer,
                        layout::ALIGN,
                        &ALIGNS,
                        enabled,
                        cx,
                    )))
                    .child(caption(p, "Spacing").child(self.choices(
                        layer,
                        layout::JUSTIFY,
                        &JUSTIFIES,
                        enabled,
                        cx,
                    )))
                    .child(div().flex().flex_wrap().gap(px(4.0)).children(fits.map(
                        |(key, button, label, on, next)| {
                            self.choice(layer, key, (button, label, next), on, enabled, cx)
                        },
                    )));
            }
            out.push(prop_section(p, "LAYOUT", body.into_any_element()));
        }
        if child {
            let body = div()
                .flex()
                .flex_col()
                .gap(px(7.0))
                .child(caption(p, "Width").child(self.choices(
                    layer,
                    layout::WIDTH_MODE,
                    &WIDTHS,
                    enabled,
                    cx,
                )))
                .child(caption(p, "Height").child(self.choices(
                    layer,
                    layout::HEIGHT_MODE,
                    &HEIGHTS,
                    enabled,
                    cx,
                )));
            out.push(prop_section(p, "IN STACK", body.into_any_element()));
        }
        out
    }

    fn choices(
        &self,
        layer: &Layer,
        key: &'static str,
        choices: &[Choice],
        enabled: bool,
        cx: &mut Context<Self>,
    ) -> gpui_kit::Div {
        let stored = layer.node.meta.get(key).and_then(Value::as_str);
        // Anything the layout does not know counts as the first choice.
        let known = choices.iter().any(|c| c.2.is_some() && c.2 == stored);
        div()
            .flex()
            .flex_wrap()
            .gap(px(4.0))
            .children(choices.iter().map(|&(id, label, value)| {
                let on = if value.is_some() {
                    value == stored
                } else {
                    !known
                };
                let next = value.map_or(Value::Null, |v| json!(v));
                self.choice(layer, key, (id, label, next), on, enabled, cx)
            }))
    }

    fn choice(
        &self,
        layer: &Layer,
        key: &'static str,
        (id, label, value): (&'static str, &'static str, Value),
        on: bool,
        enabled: bool,
        cx: &mut Context<Self>,
    ) -> Button {
        let node_id = layer.node.id.clone();
        Button::new(id)
            .small()
            .label(label)
            .when(on, |b| b.primary())
            .disabled(!enabled)
            .on_click(cx.listener(move |_, _, _, cx| {
                cx.emit(InspectorEvent::SetLayout {
                    node_id: node_id.clone(),
                    key,
                    value: value.clone(),
                });
            }))
    }
}

fn caption(p: Palette, text: &'static str) -> gpui_kit::Div {
    div()
        .flex()
        .flex_col()
        .gap(px(3.0))
        .child(div().text_size(px(10.5)).text_color(p.text_3).child(text))
}
