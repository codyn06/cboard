//! One finger moves the canvas. Left to gpui its drag would be a scroll, which the canvas takes
//! as zoom, and along one axis only; so the drag is claimed.

use super::*;
use gpui_kit::{TouchDragEvent, TouchPhase};

impl CanvasViewportView {
    pub(super) fn finger_drag(
        &mut self,
        ev: &TouchDragEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let from = match ev.phase {
            TouchPhase::Started => {
                window.prevent_default();
                self.zoom_anim_gen = self.zoom_anim_gen.wrapping_add(1);
                Some(ev.start_position)
            }
            _ => self.finger_at.take(),
        };
        let Some(from) = from else {
            return;
        };
        if matches!(ev.phase, TouchPhase::Started | TouchPhase::Moved) {
            self.finger_at = Some(ev.position);
        }
        if ev.phase == TouchPhase::Cancelled || ev.position == from {
            return;
        }
        cx.emit(CanvasViewportEvent::UserNavigated);
        let mut cam = self.camera.get();
        cam.pan_by(
            f32::from(ev.position.x - from.x).into(),
            f32::from(ev.position.y - from.y).into(),
        );
        self.camera.set(cam);
        self.eyedropper_hover = None;
        cx.notify();
    }
}
