//! The Prototype section: the frame a layer opens when the page is presented.

use super::{prop_section, InspectorEvent, InspectorView};
use crate::{
    scene::{Layer, Link},
    theme::Palette,
};
use gpui_kit::{
    component::{button::Button, Sizable as _},
    div,
    prelude::FluentBuilder as _,
    px, AnyElement, Context, InteractiveElement as _, IntoElement as _, ParentElement as _,
    Styled as _, TestSupportExt as _,
};

impl InspectorView {
    pub(super) fn link_section(
        &self,
        p: Palette,
        layer: &Layer,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let scene = self.scene.as_ref()?;
        let id = layer.node.id.clone();
        let link = scene.link_of(layer);
        let own = scene.screen_of(&id);
        let set = |target: Option<String>| {
            let node_id = id.clone();
            move |this: &mut Self,
                  _: &gpui_kit::ClickEvent,
                  _: &mut gpui_kit::Window,
                  cx: &mut Context<Self>| {
                this.links_open = false;
                cx.emit(InspectorEvent::SetLink {
                    node_id: node_id.clone(),
                    target: target.clone(),
                });
            }
        };
        let line = |text: String| {
            div()
                .text_size(px(12.0))
                .text_color(p.text_2)
                .child(text)
                .into_any_element()
        };
        let status = match &link {
            None => line("No link".to_owned()),
            Some(Link::To(target)) => line(format!(
                "Opens {}",
                scene.get(target).map(Layer::name).unwrap_or_default()
            )),
            Some(Link::Broken) => div()
                .id("inspector-link-broken")
                .test_support()
                .text_size(px(12.0))
                .text_color(p.danger)
                .child("Broken link. Choose another frame or remove it.")
                .into_any_element(),
        };
        let buttons = div()
            .flex()
            .flex_wrap()
            .gap(px(8.0))
            .when(self.editable, |this| {
                this.child(
                    Button::new("inspector-link-choose")
                        .small()
                        .label("Choose frame")
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.links_open = !this.links_open;
                            cx.notify();
                        })),
                )
            })
            .when_some(
                match &link {
                    Some(Link::To(target)) => Some(target.clone()),
                    _ => None,
                },
                |this, target| {
                    this.child(
                        Button::new("inspector-link-go")
                            .small()
                            .label("Go to frame")
                            .on_click(cx.listener(move |_, _, _, cx| {
                                cx.emit(InspectorEvent::ShowFrame { id: target.clone() });
                            })),
                    )
                },
            )
            .when(self.editable && link.is_some(), |this| {
                this.child(
                    Button::new("inspector-link-clear")
                        .small()
                        .label("Remove link")
                        .on_click(cx.listener(set(None))),
                )
            });
        let targets: Vec<&Layer> = scene
            .screens()
            .into_iter()
            .filter(|s| Some(s.node.id.as_str()) != own)
            .collect();
        let body = div()
            .flex()
            .flex_col()
            .gap(px(7.0))
            .child(status)
            .child(buttons)
            .when(self.editable && self.links_open, |this| {
                if targets.is_empty() {
                    return this.child(line("Add another frame to link to.".to_owned()));
                }
                this.children(targets.iter().map(|screen| {
                    let target = screen.node.id.clone();
                    Button::new(gpui_kit::SharedString::from(format!(
                        "inspector-link-target-{target}"
                    )))
                    .small()
                    .label(screen.name())
                    .on_click(cx.listener(set(Some(target))))
                }))
            });
        Some(prop_section(p, "PROTOTYPE", body.into_any_element()))
    }
}
