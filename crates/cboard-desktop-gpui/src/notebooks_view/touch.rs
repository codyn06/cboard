//! A finger on the page. It draws only for people who asked for it (see [`crate::touch_input`]);
//! otherwise gpui turns its drag into a scroll.

use super::*;
use crate::touch_input::{draw_with_finger, layer, set_stroking};
use cboard_canvas::pointer::{Action, Phase, Pointer, PointerKind, Router};
use gpui_kit::{Modifiers, TouchDragEvent, TouchPhase};

#[derive(Default)]
pub(super) struct Touch {
    /// The page a finger draws on, and the rules that drive its stroke.
    finger: Option<(String, Router)>,
    /// The last press was a tap on a touch screen.
    pressed_by_touch: bool,
    /// The last input was touch, so controls are larger.
    pub(super) big: bool,
}

impl Touch {
    /// A tap leaves no dot unless a finger draws.
    pub(super) fn ignores_press(&self, cx: &gpui_kit::App) -> bool {
        self.pressed_by_touch && !draw_with_finger(cx)
    }
}

impl NotebooksView {
    /// The width of the closed page strip, which holds one button.
    pub(super) fn strip_rail_width(&self) -> f32 {
        if self.touch.big {
            // And the border beside it.
            crate::touch_input::TARGET + 1.0
        } else {
            STRIP_COLLAPSED_W
        }
    }

    pub(super) fn finger_layer(&self, page: String, cx: &mut Context<Self>) -> AnyElement {
        layer(
            cx,
            move |view: &mut Self, ev, window, cx| view.finger_drag(&page, ev, window, cx),
            |view, window| view.touch.pressed_by_touch = window.last_input_was_touch(),
        )
        .into_any_element()
    }

    fn finger_drag(
        &mut self,
        page: &str,
        ev: &TouchDragEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if ev.phase == TouchPhase::Started {
            let inks = self.editable && self.active_tool().inks() && !self.space_down;
            if !inks || !draw_with_finger(cx) {
                return;
            }
            // Claimed, so the page does not scroll under the stroke.
            window.prevent_default();
            self.touch.pressed_by_touch = false;
            let mut router = Router::default();
            router.finger_draws = true;
            self.touch.finger = Some((page.to_owned(), router));
            set_stroking(cx, true);
            self.feed_finger(Phase::Down, ev.start_position, cx);
            self.feed_finger(Phase::Move, ev.position, cx);
            return;
        }
        if self.touch.finger.as_ref().is_none_or(|f| f.0 != page) {
            return;
        }
        match ev.phase {
            TouchPhase::Cancelled => self.feed_finger(Phase::Cancel, ev.position, cx),
            TouchPhase::Ended => {
                self.feed_finger(Phase::Move, ev.position, cx);
                self.feed_finger(Phase::Up, ev.position, cx);
            }
            _ => self.feed_finger(Phase::Move, ev.position, cx),
        }
    }

    fn feed_finger(&mut self, phase: Phase, at: Point<Pixels>, cx: &mut Context<Self>) {
        let Some((page, router)) = self.touch.finger.as_mut() else {
            return;
        };
        let page = page.clone();
        // gpui reports one finger, with no pressure and no time.
        let actions = router.feed(Pointer {
            kind: PointerKind::Finger,
            id: 0,
            phase,
            at: cboard_canvas::Point::new(f32::from(at.x).into(), f32::from(at.y).into()),
            pressure: None,
            time_ms: 0,
        });
        if matches!(phase, Phase::Up | Phase::Cancel) {
            self.touch.finger = None;
            set_stroking(cx, false);
            // The sizes held while it drew.
            cx.defer(|cx| cx.refresh_windows());
        }
        for action in actions {
            match action {
                Action::DrawStart(_) => self.ink_down(&page, at, cx),
                Action::DrawMove(_) => self.pointer_moved(
                    &MouseMoveEvent {
                        position: at,
                        pressed_button: Some(MouseButton::Left),
                        modifiers: Modifiers::default(),
                    },
                    cx,
                ),
                Action::DrawEnd => self.pointer_up(at, cx),
                Action::DrawCancel => {
                    self.gesture = None;
                    cx.notify();
                }
                Action::Pan { .. } | Action::Zoom { .. } => {}
            }
        }
    }
}
