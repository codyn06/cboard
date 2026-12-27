//! The style control under fill, stroke and text: choose, create, edit, rename, delete, detach.

use super::{InspectorEvent, InspectorView};
use crate::{
    scene::{parse_css_color, style_text, Layer, StyleAction},
    theme::Palette,
};
use cboard_core::style::{plain_value, StyleSlot};
use gpui_kit::{
    component::{
        button::Button,
        input::{Input, InputState},
        Disableable as _, Sizable as _,
    },
    div,
    prelude::FluentBuilder as _,
    px, AnyElement, AppContext as _, Context, Entity, Hsla, IntoElement as _, ParentElement as _,
    Styled as _, Subscription, Window,
};

pub(super) struct StylePanel {
    /// The slot whose choices are shown.
    open: Option<StyleSlot>,
    name: Entity<InputState>,
    value: Entity<InputState>,
    /// The linked style the inputs were last filled from: node, name and value.
    synced: Option<(String, String, String)>,
}

impl StylePanel {
    pub fn new(window: &mut Window, cx: &mut Context<InspectorView>) -> Self {
        Self {
            open: None,
            name: cx.new(|cx| InputState::new(window, cx).placeholder("Style name")),
            value: cx.new(|cx| InputState::new(window, cx)),
            synced: None,
        }
    }

    pub fn observe(&self, cx: &mut Context<InspectorView>) -> Vec<Subscription> {
        self.inputs()
            .into_iter()
            .map(|input| cx.observe(input, |_, _, cx| cx.notify()))
            .collect()
    }

    pub fn close(&mut self) {
        self.open = None;
    }

    pub fn inputs(&self) -> [&Entity<InputState>; 2] {
        [&self.name, &self.value]
    }
}

fn slot_id(slot: StyleSlot) -> &'static str {
    match slot {
        StyleSlot::Fill => "inspector-style-fill",
        StyleSlot::Stroke => "inspector-style-stroke",
        StyleSlot::Text => "inspector-style-text",
    }
}

impl InspectorView {
    /// Fills the inputs when the linked style of the open slot changes, not on every frame.
    pub(super) fn sync_style_inputs(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let linked = self.style_panel.open.and_then(|slot| {
            let id = self.primary_selected_id()?;
            let scene = self.scene.as_ref()?;
            let name = scene.linked_style(id, slot)?;
            let value = style_text(scene.styles().get(name)?);
            Some((id.to_owned(), name.to_owned(), value))
        });
        if linked == self.style_panel.synced {
            return;
        }
        let (name, value) = linked
            .as_ref()
            .map(|(_, n, v)| (n.clone(), v.clone()))
            .unwrap_or_default();
        self.style_panel.synced = linked;
        self.style_panel
            .name
            .update(cx, |input, cx| input.set_value(name, window, cx));
        self.style_panel
            .value
            .update(cx, |input, cx| input.set_value(value, window, cx));
    }

    pub(super) fn style_row(
        &self,
        p: Palette,
        layer: &Layer,
        slot: StyleSlot,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let Some(scene) = self.scene.as_ref() else {
            return div().into_any_element();
        };
        let id = layer.node.id.clone();
        let linked = scene.linked_style(&id, slot).map(str::to_owned);
        let open = self.style_panel.open == Some(slot);
        let toggle = Button::new(slot_id(slot))
            .small()
            .label(match &linked {
                Some(name) => format!("Style: {name}"),
                None => "Style: none".to_owned(),
            })
            .on_click(cx.listener(move |this, _, _, cx| {
                this.style_panel.open = (this.style_panel.open != Some(slot)).then_some(slot);
                cx.notify();
            }));
        if !open {
            return div().flex().child(toggle).into_any_element();
        }
        let editable = self.editable;
        // A button that sends what `action` reads from the inputs.
        let act = |button: &'static str,
                   label: &'static str,
                   action: fn(&StylePanel, &gpui_kit::App) -> StyleAction,
                   cx: &mut Context<Self>| {
            let node_id = id.clone();
            Button::new(button)
                .small()
                .label(label)
                .disabled(!editable)
                .on_click(cx.listener(move |this, _, _, cx| {
                    let action = action(&this.style_panel, cx);
                    cx.emit(InspectorEvent::Style {
                        node_id: node_id.clone(),
                        slot,
                        action,
                    });
                }))
        };
        let choices: Vec<_> = scene
            .styles()
            .iter()
            .filter(|(_, v)| plain_value(slot, v).is_some())
            .enumerate()
            .map(|(i, (name, value))| {
                let swatch = value.as_str().and_then(parse_css_color);
                let (node_id, pick) = (id.clone(), name.clone());
                div()
                    .flex()
                    .items_center()
                    .gap(px(6.0))
                    .when_some(swatch, |row, c| {
                        row.child(
                            div()
                                .size(px(12.0))
                                .rounded(px(3.0))
                                .border_1()
                                .border_color(p.border_strong)
                                .bg(Hsla::from(c)),
                        )
                    })
                    .child(
                        Button::new(format!("inspector-style-pick-{i}"))
                            .small()
                            .label(format!("{name}  {}", style_text(value)))
                            .disabled(!editable)
                            .on_click(cx.listener(move |_, _, _, cx| {
                                cx.emit(InspectorEvent::Style {
                                    node_id: node_id.clone(),
                                    slot,
                                    action: StyleAction::Apply(pick.clone()),
                                });
                            })),
                    )
            })
            .collect();
        let input = |state: &Entity<InputState>, id: &'static str, label: &'static str| {
            Input::new(state)
                .id(id)
                .xsmall()
                .disabled(!editable)
                .aria_label(label)
        };
        let buttons = div().flex().flex_wrap().gap(px(6.0));
        let body = div()
            .flex()
            .flex_col()
            .gap(px(6.0))
            .child(toggle)
            .children(choices)
            .child(input(
                &self.style_panel.name,
                "inspector-style-name",
                "Style name",
            ));
        let new = act(
            "inspector-style-new",
            "New style from this",
            |panel, cx| StyleAction::New(panel.name.read(cx).value().to_string()),
            cx,
        );
        if linked.is_none() {
            return body.child(buttons.child(new)).into_any_element();
        }
        body.child(buttons.child(new).child(act(
            "inspector-style-rename",
            "Rename",
            |panel, cx| StyleAction::Rename(panel.name.read(cx).value().to_string()),
            cx,
        )))
        .child(input(
            &self.style_panel.value,
            "inspector-style-value",
            "Style value",
        ))
        .child(
            div()
                .flex()
                .flex_wrap()
                .gap(px(6.0))
                .child(act(
                    "inspector-style-save",
                    "Save value",
                    |panel, cx| StyleAction::SetValue(panel.value.read(cx).value().to_string()),
                    cx,
                ))
                .child(act(
                    "inspector-style-detach",
                    "Detach",
                    |_, _| StyleAction::Detach,
                    cx,
                ))
                .child(act(
                    "inspector-style-delete",
                    "Delete style",
                    |_, _| StyleAction::Delete,
                    cx,
                )),
        )
        .into_any_element()
    }
}
