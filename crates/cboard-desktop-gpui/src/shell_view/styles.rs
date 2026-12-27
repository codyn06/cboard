//! Writes for the named colour and text styles.

use super::{CboardApp, ToastKind};
use crate::scene::StyleAction;
use cboard_core::style::StyleSlot;
use gpui_kit::Context;

impl CboardApp {
    pub(super) fn commit_style(
        &mut self,
        id: &str,
        slot: StyleSlot,
        action: &StyleAction,
        cx: &mut Context<Self>,
    ) {
        self.flush_pending_canvas_edits(cx);
        let Some(scene) = self.scene.clone() else {
            return;
        };
        match scene.style_ops(id, slot, action) {
            Ok(ops) => {
                // The picker would go on showing the value from before.
                self.close_color_picker(None, cx);
                self.submit_scene_ops(ops, false, false, false, cx);
            }
            Err(message) => self.toast(ToastKind::Warn, message, cx),
        }
    }
}
