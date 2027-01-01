//! Writes for the canvas device sizes, layer flags, frame grids and columns.

use super::CboardApp;
use crate::scene::{preset_frame_ops, DevicePreset, Flag, COLUMNS_SHOWN};
use cboard_canvas::Point;
use gpui_kit::Context;

impl CboardApp {
    pub(super) fn commit_canvas_preset(
        &mut self,
        preset: &DevicePreset,
        center: Point,
        cx: &mut Context<Self>,
    ) {
        let Some(page) = self.scene.as_ref().filter(|s| s.can_restructure()) else {
            return;
        };
        let page = page.root.clone();
        let cid = self.next_client_id();
        let ops = preset_frame_ops(preset, &page, center, &cid);
        self.submit_scene_ops(ops, false, true, false, cx);
    }

    pub(super) fn set_frame_size(&mut self, id: &str, w: f64, h: f64, cx: &mut Context<Self>) {
        let Some(ops) = self.scene.as_ref().and_then(|s| s.frame_size_ops(id, w, h)) else {
            return;
        };
        self.flush_pending_canvas_edits(cx);
        self.submit_scene_ops(ops, false, false, false, cx);
    }

    pub(super) fn set_layer_link(
        &mut self,
        id: &str,
        target: Option<&str>,
        cx: &mut Context<Self>,
    ) {
        let Some(scene) = self.scene.clone() else {
            return;
        };
        self.flush_pending_canvas_edits(cx);
        self.submit_scene_ops(scene.link_ops(id, target), false, false, false, cx);
    }

    pub(super) fn toggle_layer_flag(&mut self, ids: &[String], flag: Flag, cx: &mut Context<Self>) {
        let Some(scene) = self.scene.clone() else {
            return;
        };
        self.flush_pending_canvas_edits(cx);
        self.submit_scene_ops(scene.flag_ops(ids, flag), false, false, false, cx);
    }

    /// The shortcut: flags what is selected on the canvas page.
    pub(super) fn toggle_selection_flag(&mut self, flag: Flag, cx: &mut Context<Self>) {
        if !self.viewport.read(cx).is_dragging() {
            self.toggle_layer_flag(&self.selected_layers.clone(), flag, cx);
        }
    }

    pub(super) fn toggle_frame_grid(&mut self, id: &str, cx: &mut Context<Self>) {
        let Some(scene) = self.scene.clone() else {
            return;
        };
        self.flush_pending_canvas_edits(cx);
        self.submit_scene_ops(scene.grid_toggle_ops(id), false, false, false, cx);
    }

    pub(super) fn toggle_frame_columns(&mut self, id: &str, cx: &mut Context<Self>) {
        let Some(scene) = self.scene.clone() else {
            return;
        };
        self.flush_pending_canvas_edits(cx);
        let ops = scene.frame_toggle_ops(id, COLUMNS_SHOWN);
        self.submit_scene_ops(ops, false, false, false, cx);
    }
}
