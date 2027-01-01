//! One finger moves the canvas. Left to gpui its drag would be a scroll, which the canvas takes
//! as zoom, and along one axis only; so the drag is claimed.

use super::*;
use crate::touch_input::Gesture;

impl CanvasViewportView {
    pub(super) fn finger_gesture(
        &mut self,
        gesture: &Gesture,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if let Some(claims) = self.finger_move(gesture, cx) {
            return claims;
        }
        let (claims, from, to) = match *gesture {
            Gesture::DragStart { from, at } => {
                self.zoom_anim_gen = self.zoom_anim_gen.wrapping_add(1);
                self.finger_at = Some(at);
                (true, Some(from), at)
            }
            Gesture::DragMove(at) => (
                false,
                self.finger_at
                    .as_mut()
                    .map(|last| std::mem::replace(last, at)),
                at,
            ),
            Gesture::DragEnd(at) => (false, self.finger_at.take(), at),
            Gesture::DragCancel => {
                self.finger_at = None;
                return false;
            }
            _ => return false,
        };
        let Some(from) = from.filter(|&from| from != to) else {
            return claims;
        };
        cx.emit(CanvasViewportEvent::UserNavigated);
        let mut cam = self.camera.get();
        cam.pan_by(
            f32::from(to.x - from.x).into(),
            f32::from(to.y - from.y).into(),
        );
        self.camera.set(cam);
        self.eyedropper_hover = None;
        cx.notify();
        claims
    }
}
