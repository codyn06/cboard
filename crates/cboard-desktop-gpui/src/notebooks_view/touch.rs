//! A finger on the page. It draws only for people who asked for it (see [`crate::touch_input`]);
//! otherwise gpui turns its drag into a scroll.

use super::*;
use crate::touch_input::{draw_with_finger, gestures, set_stroking, Gesture};
use cboard_canvas::pointer::{Action, Phase, Pointer, PointerKind, Router};
use gpui_kit::{canvas, DispatchPhase, HitboxBehavior, Modifiers};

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
        let view = cx.entity();
        // Hears of a press, a tap or a click, before the view's own elements do.
        let presses = canvas(
            |bounds, window, _| window.insert_hitbox(bounds, HitboxBehavior::Normal),
            move |_, hitbox, window, _| {
                window.on_mouse_event(move |_: &MouseDownEvent, phase, window, cx| {
                    if phase == DispatchPhase::Capture && hitbox.is_hovered(window) {
                        view.update(cx, |view, _| {
                            view.touch.pressed_by_touch = window.last_input_was_touch()
                        });
                    }
                });
            },
        )
        .absolute()
        .size_full();
        div()
            .absolute()
            .size_full()
            .child(gestures(cx, move |view: &mut Self, gesture, _, cx| {
                view.finger_gesture(&page, gesture, cx)
            }))
            .child(presses)
            .into_any_element()
    }

    /// Claims the drag it draws with.
    fn finger_gesture(&mut self, page: &str, gesture: &Gesture, cx: &mut Context<Self>) -> bool {
        if let Gesture::DragStart { from, at } = *gesture {
            let inks = self.editable && self.active_tool().inks() && !self.space_down;
            if !inks || !draw_with_finger(cx) {
                return false;
            }
            self.touch.pressed_by_touch = false;
            let mut router = Router::default();
            router.finger_draws = true;
            self.touch.finger = Some((page.to_owned(), router));
            set_stroking(cx, true);
            self.feed_finger(Phase::Down, from, cx);
            self.feed_finger(Phase::Move, at, cx);
            // Claimed, so the page does not scroll under the stroke.
            return true;
        }
        if self.touch.finger.as_ref().is_none_or(|f| f.0 != page) {
            return false;
        }
        match *gesture {
            // A dropped stroke has no use for where it was.
            Gesture::DragCancel => self.feed_finger(Phase::Cancel, Point::default(), cx),
            Gesture::DragEnd(at) => {
                self.feed_finger(Phase::Move, at, cx);
                self.feed_finger(Phase::Up, at, cx);
            }
            Gesture::DragMove(at) => self.feed_finger(Phase::Move, at, cx),
            _ => {}
        }
        false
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
