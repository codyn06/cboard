//! The canvas on a phone: nothing is drawn, resized or added, a drag pans, and Move turns the
//! next drag into one that moves the selection.

use super::*;

impl CanvasViewportView {
    pub fn set_phone(&mut self, phone: bool, cx: &mut Context<Self>) {
        if self.phone == phone {
            return;
        }
        self.phone = phone;
        self.move_armed = false;
        if phone {
            self.tool = CanvasTool::Select;
        }
        cx.notify();
    }

    pub(crate) fn move_armed(&self) -> bool {
        self.move_armed
    }

    pub(crate) fn toggle_move(&mut self, cx: &mut Context<Self>) {
        self.move_armed = !self.move_armed;
        cx.notify();
    }

    /// A press that begins to move the selection. False unless Move is on.
    pub(super) fn begin_armed_move(
        &mut self,
        pos: gpui_kit::Point<Pixels>,
        cx: &mut Context<Self>,
    ) -> bool {
        if !self.move_armed || !self.editable {
            return false;
        }
        let Some(hit_id) = self
            .scene
            .as_ref()
            .and_then(|s| s.pickable(&self.selected_layers).into_iter().next())
        else {
            return false;
        };
        let start_world = self
            .camera
            .get()
            .screen_to_world(self.local_canvas_point(pos));
        self.drag = CanvasDrag::MovePending {
            hit_id,
            was_selected: true,
            start_px: pos,
            start_world,
        };
        cx.notify();
        true
    }

    /// A finger's drag while Move is on. None when it is not moving the selection.
    pub(super) fn finger_move(
        &mut self,
        gesture: &crate::touch_input::Gesture,
        cx: &mut Context<Self>,
    ) -> Option<bool> {
        use crate::touch_input::Gesture;
        let moving = matches!(
            self.drag,
            CanvasDrag::MovePending { .. } | CanvasDrag::Move { .. }
        );
        let at = match *gesture {
            Gesture::DragStart { from, at } => {
                if !self.phone || !self.begin_armed_move(from, cx) {
                    return None;
                }
                at
            }
            Gesture::DragMove(at) if moving => at,
            Gesture::DragEnd(at) if moving => {
                self.handle_mouse_up(MouseButton::Left, at, Modifiers::default(), cx);
                return Some(false);
            }
            Gesture::DragCancel if moving => {
                if self.cancel_drag(cx) {
                    cx.emit(CanvasViewportEvent::DragEnded);
                }
                return Some(false);
            }
            _ => return None,
        };
        let moved = MouseMoveEvent {
            position: at,
            pressed_button: Some(MouseButton::Left),
            modifiers: Modifiers::default(),
        };
        self.handle_mouse_move(&moved, cx);
        Some(matches!(gesture, Gesture::DragStart { .. }))
    }

    /// Undo, Redo, Export and Present, at the top. The drawing tools are not here.
    pub(super) fn phone_toolbar(&self, p: Palette, cx: &mut Context<Self>) -> AnyElement {
        let button = |id: &'static str, label: &'static str, icon: ExtraIcon, enabled: bool| {
            div()
                .id(id)
                .test_support()
                .role(gpui_kit::accesskit::Role::Button)
                .aria_label(label)
                .size(px(crate::touch_input::TARGET))
                .flex()
                .items_center()
                .justify_center()
                .rounded(px(6.0))
                .when(!enabled, |this| this.opacity(0.4))
                .child(Icon::new(icon).text_color(p.text_2))
        };
        let (undo, redo) = (
            self.editable && self.can_undo,
            self.editable && self.can_redo,
        );
        div()
            .absolute()
            .top(px(8.0))
            .left(px(8.0))
            .child(
                div()
                    .id("phone-canvas-tools")
                    .test_support()
                    .p(px(2.0))
                    .rounded(px(9.0))
                    .bg(p.surface)
                    .border_1()
                    .border_color(p.border)
                    .shadow_md()
                    .flex()
                    .items_center()
                    .gap(px(2.0))
                    .occlude()
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .child(
                        button("phone-undo-tool", "Undo", ExtraIcon::Undo2, undo).when(
                            undo,
                            |this| {
                                this.on_click(cx.listener(|_, _, _, cx| {
                                    cx.emit(CanvasViewportEvent::RequestUndo);
                                }))
                            },
                        ),
                    )
                    .child(
                        button("phone-redo-tool", "Redo", ExtraIcon::Redo2, redo).when(
                            redo,
                            |this| {
                                this.on_click(cx.listener(|_, _, _, cx| {
                                    cx.emit(CanvasViewportEvent::RequestRedo);
                                }))
                            },
                        ),
                    )
                    .child(self.export_button(p, cx))
                    .child(
                        div()
                            .id("toolbar-present")
                            .test_support()
                            .role(gpui_kit::accesskit::Role::Button)
                            .aria_label("Present")
                            .h(px(crate::touch_input::TARGET))
                            .min_w(px(crate::touch_input::TARGET))
                            .px(px(8.0))
                            .flex()
                            .items_center()
                            .text_size(px(13.0))
                            .text_color(p.text_2)
                            .child("Present")
                            .on_click(cx.listener(|_, _, _, cx| {
                                cx.emit(CanvasViewportEvent::RequestPresent);
                            })),
                    ),
            )
            .into_any_element()
    }
}
