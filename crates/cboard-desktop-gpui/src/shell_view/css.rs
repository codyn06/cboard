//! Copying the selected layer as CSS, from the inspector and the palette.

use super::CboardApp;
use crate::model::{build_commands, copy_css_command, PaletteCommand, Surface, ToastKind};
use gpui_kit::{ClipboardItem, Context};

impl CboardApp {
    /// The one layer selected on the canvas.
    fn css_layer(&self) -> Option<&str> {
        let [id] = self.selected_layers.as_slice() else {
            return None;
        };
        let here = self.surface == Surface::Canvas;
        (here && self.scene.as_ref()?.get(id).is_some()).then_some(id)
    }

    pub(super) fn palette_commands(&self) -> Vec<PaletteCommand> {
        let mut all = build_commands(
            &self.projects,
            self.active_project_id.is_some(),
            self.theme_mode.is_dark(),
        );
        all.extend(self.css_layer().map(|_| copy_css_command()));
        all
    }

    pub(super) fn copy_layer_css(&mut self, cx: &mut Context<Self>) {
        // What is still in a field counts.
        self.flush_pending_canvas_edits(cx);
        let css = self.css_layer().and_then(|id| self.scene.as_ref()?.css(id));
        if let Some(css) = css {
            cx.write_to_clipboard(ClipboardItem::new_string(css));
            self.toast(ToastKind::Success, "Copied as CSS", cx);
        }
    }
}
