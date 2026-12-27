//! Component actions of the canvas (#411).

use super::{CboardApp, Surface, ToastKind};
use crate::{canvas_view::ComponentAction, scene::ComponentRefusal};
use cboard_canvas::Point;
use cboard_core::{
    component::{is_virtual, COMPONENT},
    scene::{SceneOp, MAX_OPS_PER_CALL},
};
use gpui_kit::Context;
use serde_json::Value;

impl CboardApp {
    pub(super) fn run_component_action(&mut self, action: ComponentAction, cx: &mut Context<Self>) {
        match action {
            ComponentAction::Create => self.create_component(cx),
            ComponentAction::GoToMain(copy) => self.go_to_main(&copy, cx),
            ComponentAction::Reset(id) => {
                let Some(scene) = self.scene.as_ref() else {
                    return;
                };
                let ops = scene.reset_ops(&[id]);
                self.inspector
                    .update(cx, |insp, cx| insp.force_sync_all(cx));
                self.submit_scene_ops(ops, false, false, false, cx);
            }
            ComponentAction::Detach(id) => self.detach_copy(id, cx),
            ComponentAction::ResetSize(id) => {
                let ops = ["w", "h"].map(|key| SceneOp::SetMeta {
                    node: id.clone(),
                    key: key.to_owned(),
                    value: Value::Null,
                });
                self.submit_scene_ops(ops.to_vec(), false, false, false, cx);
            }
            ComponentAction::Place { of, at } => self.place_component(&of, at, cx),
        }
    }

    pub(super) fn create_component(&mut self, cx: &mut Context<Self>) {
        let Some(scene) = self.regroupable_scene(cx) else {
            return;
        };
        let cid = self.next_client_id();
        let refused = match scene.create_component_ops(&scene.unlocked(&self.selected_layers), &cid)
        {
            Ok(ops) if ops.len() > MAX_OPS_PER_CALL => {
                format!("Too many layers for one component (limit {MAX_OPS_PER_CALL})")
            }
            Ok(ops) => return self.submit_scene_ops(ops, false, true, false, cx),
            Err(ComponentRefusal::Placement) => {
                "Select layers on the page or in a frame to make a component".to_owned()
            }
            Err(ComponentRefusal::AlreadyMain) => "This is already a component".to_owned(),
            Err(ComponentRefusal::Nothing) => return,
        };
        self.toast(ToastKind::Warn, refused, cx);
    }

    fn detach_copy(&mut self, id: String, cx: &mut Context<Self>) {
        let Some(scene) = self.regroupable_scene(cx) else {
            return;
        };
        let ops = scene.detach_ops(&[id], || self.next_client_id());
        if ops.len() > MAX_OPS_PER_CALL {
            self.toast(
                ToastKind::Warn,
                format!("Too many layers to detach at once (limit {MAX_OPS_PER_CALL})"),
                cx,
            );
            return;
        }
        self.submit_scene_ops(ops, false, true, false, cx);
    }

    /// Puts a copy of `of` with its middle at `at`, or in the middle of the view.
    fn place_component(&mut self, of: &str, at: Option<Point>, cx: &mut Context<Self>) {
        if self.surface != Surface::Canvas || self.is_create_pending() {
            return;
        }
        let Some(scene) = self.scene.clone().filter(|s| s.can_restructure()) else {
            return;
        };
        let at = at.unwrap_or_else(|| self.viewport.read(cx).center());
        let (w, h) = scene.component_size(of);
        let corner = Point::new(at.x - w / 2.0, at.y - h / 2.0);
        let cid = self.next_client_id();
        let ops = scene.place_ops(of, corner, &cid);
        self.submit_scene_ops(ops, false, true, false, cx);
    }

    /// Shows the main of `copy`: selects it here or on its page. One that is on no page (from
    /// the UI kit, or deleted) is first put on this page beside the copy.
    fn go_to_main(&mut self, copy: &str, cx: &mut Context<Self>) {
        let Some(scene) = self.scene.clone() else {
            return;
        };
        let Some(layer) = scene.get(copy) else {
            return;
        };
        let Some(main) = layer.copy.as_ref().map(|c| c.main.clone()) else {
            return;
        };
        if scene.get(&main).is_some() {
            self.select_layers(vec![main.clone()], true, cx);
            self.zoom_to_layer_from_rail(&main, cx);
        } else if let Some(page) = scene.page_of(&main) {
            self.pending_main = Some(main);
            self.switch_page_from_rail(page, cx);
        } else {
            let Some(beside) = layer.world.filter(|_| !is_virtual(copy)) else {
                return;
            };
            let ops = scene.bring_main_ops(&main, Point::new(beside.max.x + 40.0, beside.min.y));
            if ops.is_empty() || !self.is_canvas_editable() {
                self.toast(ToastKind::Warn, "The main component is not on a page", cx);
                return;
            }
            self.submit_scene_ops(ops, false, false, false, cx);
            self.select_layers(vec![main], true, cx);
            self.toast(
                ToastKind::Info,
                "The main component is now on this page",
                cx,
            );
        }
    }
}

pub(super) fn places_kit_item(ops: &[SceneOp]) -> bool {
    ops.iter().any(|op| {
        matches!(op, SceneOp::Create { meta, .. } if meta
            .get(COMPONENT)
            .and_then(Value::as_str)
            .is_some_and(|c| c.starts_with(cboard_core::ui_kit::PREFIX)))
    })
}
