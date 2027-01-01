//! Frame settings in the inspector: device sizes and swapping the sides.

use super::{labeled_input, prop_section, ColorTarget, InspectorEvent, InspectorView};
use crate::{
    scene::{
        columns_shown, field_value, grid_shown, parse_css_color, Layer, DEVICE_PRESETS, GRID_COLOR,
    },
    theme::Palette,
};
use gpui_kit::{
    component::{button::Button, Disableable as _, Sizable as _},
    div,
    prelude::FluentBuilder as _,
    px, AnyElement, Context, IntoElement as _, ParentElement as _, Styled as _,
};
use serde_json::Value;

impl InspectorView {
    pub(super) fn frame_sections(
        &self,
        p: Palette,
        layer: &Layer,
        enabled: bool,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let Some(size) = layer.local.map(|b| (b.width(), b.height())) else {
            return Vec::new();
        };
        if !enabled {
            return Vec::new();
        }
        let id = layer.node.id.clone();
        let resize = move |w: f64, h: f64| {
            let node_id = id.clone();
            move |_: &mut Self,
                  _: &gpui_kit::ClickEvent,
                  _: &mut gpui_kit::Window,
                  cx: &mut Context<Self>| {
                cx.emit(InspectorEvent::SetFrameSize {
                    node_id: node_id.clone(),
                    w,
                    h,
                });
            }
        };
        let body = div()
            .flex()
            .flex_col()
            .gap(px(6.0))
            .child(
                div()
                    .flex()
                    .gap(px(8.0))
                    .child(
                        Button::new("inspector-presets-toggle")
                            .small()
                            .label("Device sizes")
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.presets_open = !this.presets_open;
                                cx.notify();
                            })),
                    )
                    .child(
                        Button::new("inspector-swap-size")
                            .small()
                            .label("Swap W / H")
                            .on_click(cx.listener(resize(size.1, size.0))),
                    ),
            )
            .when(self.presets_open, |this| {
                this.children(DEVICE_PRESETS.iter().map(|preset| {
                    let pick = cx.listener(resize(preset.w, preset.h));
                    let id = format!("inspector-preset-{}", preset.id);
                    crate::canvas_view::preset_row(p, id, preset, pick)
                }))
            });
        vec![prop_section(p, "DEVICE", body.into_any_element())]
    }

    pub(super) fn grid_section(
        &self,
        p: Palette,
        layer: &Layer,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let id = layer.node.id.clone();
        let editable = self.editable;
        let shown = grid_shown(&layer.node.meta);
        let color = field_value(layer, GRID_COLOR);
        let raw = layer.node.meta.get(GRID_COLOR).and_then(Value::as_str);
        let body = div()
            .flex()
            .flex_col()
            .gap(px(7.0))
            .child(
                Button::new("inspector-grid-toggle")
                    .small()
                    .label(if shown { "Hide grid" } else { "Show grid" })
                    .disabled(!editable)
                    .on_click(cx.listener({
                        let node_id = id.clone();
                        move |_, _, _, cx| {
                            cx.emit(InspectorEvent::ToggleGrid {
                                node_id: node_id.clone(),
                            });
                        }
                    })),
            )
            .child(labeled_input(
                p,
                "inspector-grid-size",
                "Size",
                &self.grid_size_input,
                editable,
            ))
            .child(self.color_row(
                p,
                &id,
                ColorTarget::Grid,
                "Color",
                &color,
                raw.map(str::to_owned),
                parse_css_color(&color),
                cx,
            ))
            .child(
                Button::new("inspector-columns-toggle")
                    .small()
                    .label(if columns_shown(&layer.node.meta) {
                        "Hide columns"
                    } else {
                        "Show columns"
                    })
                    .disabled(!editable)
                    .on_click(cx.listener({
                        let node_id = id.clone();
                        move |_, _, _, cx| {
                            cx.emit(InspectorEvent::ToggleColumns {
                                node_id: node_id.clone(),
                            });
                        }
                    })),
            )
            .children(
                [
                    ("inspector-column-count", "Count"),
                    ("inspector-column-margin", "Margin"),
                    ("inspector-column-gutter", "Gutter"),
                ]
                .into_iter()
                .zip(&self.column_inputs)
                .map(|((id, label), input)| labeled_input(p, id, label, input, editable)),
            );
        prop_section(p, "GRID", body.into_any_element())
    }
}
