//! The Icon section: which icon the layer shows.

use super::{prop_section, InspectorEvent, InspectorView};
use crate::{
    canvas_view::icons,
    scene::{Layer, Shape},
    theme::Palette,
};
use cboard_core::component::is_virtual;
use gpui_kit::{
    component::{
        button::Button,
        input::{Input, InputState},
        Sizable as _,
    },
    div, px, AnyElement, AppContext as _, Context, InteractiveElement as _, IntoElement as _,
    ParentElement as _, StatefulInteractiveElement as _, Styled as _, TestSupportExt as _, Window,
};
use serde_json::{json, Value};

impl InspectorView {
    pub(super) fn icon_section(
        &mut self,
        p: Palette,
        layer: &Layer,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        if layer.shape != Shape::Icon {
            return None;
        }
        let name = layer
            .node
            .meta
            .get("icon")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned();
        // A layer inside a copy takes its icon from the main.
        let changes = self.editable && !is_virtual(&layer.node.id);
        let mut body = div().flex().flex_col().gap(px(7.0)).child(
            div()
                .id("inspector-icon-name")
                .test_support()
                .text_size(px(12.0))
                .text_color(p.text_2)
                .child(name),
        );
        if changes {
            body = body.child(
                Button::new("inspector-icon-change")
                    .small()
                    .label("Change icon")
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.icons_open = !this.icons_open;
                        cx.notify();
                    })),
            );
        }
        if changes && self.icons_open {
            let search = self
                .icon_search
                .get_or_insert_with(|| {
                    let input =
                        cx.new(|cx| InputState::new(window, cx).placeholder("Search icons"));
                    cx.observe(&input, |_, _, cx| cx.notify()).detach();
                    input
                })
                .clone();
            let names = cboard_export::icons::search(&search.read(cx).value());
            let id = layer.node.id.clone();
            let grid = icons::grid("inspector-pick", &names, p, |name, cell| {
                let node_id = id.clone();
                cell.cursor_pointer()
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.icons_open = false;
                        cx.emit(InspectorEvent::SetLayout {
                            node_id: node_id.clone(),
                            key: "icon",
                            value: json!(name),
                        });
                        cx.notify();
                    }))
            });
            body = body
                .child(
                    Input::new(&search)
                        .id("inspector-icon-search")
                        .xsmall()
                        .aria_label("Search icons"),
                )
                .child(
                    div()
                        .id("inspector-icon-grid")
                        .h(px(200.0))
                        .overflow_y_scroll()
                        .child(grid),
                );
        }
        Some(prop_section(p, "ICON", body.into_any_element()))
    }
}
