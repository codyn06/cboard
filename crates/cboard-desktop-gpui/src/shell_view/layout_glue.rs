//! Auto layout writes: the inspector settings and wrapping the selection in a stack.

use super::{CanvasWrapStack, CboardApp, Surface, ToastKind};
use gpui_kit::{Context, Window};
use serde_json::Value;

impl CboardApp {
    pub(super) fn set_layer_layout(
        &mut self,
        id: &str,
        key: &str,
        value: Value,
        cx: &mut Context<Self>,
    ) {
        self.flush_pending_canvas_edits(cx);
        if let Some(scene) = self.scene.clone() {
            self.submit_scene_ops(
                scene.layout_setting_ops(id, key, value),
                false,
                false,
                false,
                cx,
            );
        }
    }

    pub(super) fn canvas_wrap_stack(&mut self, cx: &mut Context<Self>) {
        let Some(scene) = self.regroupable_scene(cx) else {
            return;
        };
        let cid = self.next_client_id();
        match scene.wrap_ops(&scene.unlocked(&self.selected_layers), &cid) {
            Some(ops) => self.submit_scene_ops(ops, false, true, false, cx),
            None if !self.selected_layers.is_empty() => {
                self.toast(ToastKind::Warn, "These layers cannot go in a stack", cx);
            }
            None => {}
        }
    }

    pub(super) fn on_canvas_wrap_stack(
        &mut self,
        _: &CanvasWrapStack,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.surface == Surface::Canvas && !self.is_text_input_focused(window, cx) {
            self.canvas_wrap_stack(cx);
        } else {
            cx.propagate();
        }
    }
}
