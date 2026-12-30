//! What gpui reports of touch, handed to a view. An app gets one finger's drag, claimed before it
//! becomes a scroll, and the mouse events a tap is turned into: no pointer kind, no pressure and no
//! second finger. The rules for more than that are in [`cboard_canvas::pointer`].

use std::rc::Rc;

use gpui_kit::{
    canvas, px, App, Context, DispatchPhase, Global, HitboxBehavior, IntoElement, MouseDownEvent,
    Pixels, Point, Styled, TouchDragEvent, TouchPhase, Window,
};

/// The smallest a control is where the last input was touch.
pub const TARGET: f32 = 44.0;

/// Whether gpui tells a touch from a mouse on this system. No desktop does, so settings about
/// touch are not offered there.
pub const REPORTED: bool = cfg!(any(target_os = "ios", target_os = "android"));

#[derive(Default)]
struct LastInputWasTouch(bool);

impl Global for LastInputWasTouch {}

#[derive(Default)]
struct Stroking(bool);

impl Global for Stroking {}

/// Called as the window draws. gpui draws it again when the kind of input changes. While a finger
/// draws, sizes stay as they are, so that the page does not move under it.
pub fn follow_last_input(window: &Window, cx: &mut App) {
    let touch = window.last_input_was_touch();
    if !touch || !cx.try_global::<Stroking>().is_some_and(|s| s.0) {
        cx.set_global(LastInputWasTouch(touch));
    }
}

pub(crate) fn set_stroking(cx: &mut App, on: bool) {
    cx.set_global(Stroking(on));
}

pub fn last_input_was_touch(cx: &App) -> bool {
    cx.try_global::<LastInputWasTouch>().is_some_and(|t| t.0)
}

/// `control`, at least [`TARGET`] each way for a finger and unchanged for a mouse.
pub fn target<E: Styled>(control: E, cx: &App) -> E {
    sized(control, last_input_was_touch(cx))
}

/// [`target`] where the caller has no context at hand.
pub fn sized<E: Styled>(control: E, touch: bool) -> E {
    if touch {
        control.min_w(px(TARGET)).min_h(px(TARGET))
    } else {
        control
    }
}

/// The "draw with a finger" preference, for the views that draw.
#[derive(Default)]
struct DrawWithFinger(bool);

impl Global for DrawWithFinger {}

pub fn set_draw_with_finger(cx: &mut App, on: bool) {
    cx.set_global(DrawWithFinger(on));
}

pub fn draw_with_finger(cx: &App) -> bool {
    cx.try_global::<DrawWithFinger>().is_some_and(|d| d.0)
}

/// What fingers did on a view, in window coordinates.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Gesture {
    Tap(Point<Pixels>),
    /// Follows the `Tap` of its first tap.
    DoubleTap(Point<Pixels>),
    /// A finger rested in one place. The drag that may follow is not reported.
    Hold(Point<Pixels>),
    /// One finger went down at `from` and moved to `at`.
    DragStart {
        from: Point<Pixels>,
        at: Point<Pixels>,
    },
    DragMove(Point<Pixels>),
    DragEnd(Point<Pixels>),
    /// The system took the drag, or a second finger joined it: undo what it did.
    DragCancel,
    /// Two fingers moved together.
    Pan {
        dx: f32,
        dy: f32,
    },
    /// Two fingers moved apart (`factor` above 1) or together.
    Pinch {
        factor: f32,
        about: Point<Pixels>,
    },
}

/// Who gets one finger's drag.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DragOwner {
    /// A handle, or an object that is selected.
    Object,
    /// The active tool.
    Tool,
    /// The view itself, which moves.
    Pan,
}

/// The one rule for a drag. INV: a handle or a selected object first, then the active tool, then
/// panning.
pub fn drag_owner(on_handle_or_selected: bool, tool_takes_drags: bool) -> DragOwner {
    if on_handle_or_selected {
        DragOwner::Object
    } else if tool_takes_drags {
        DragOwner::Tool
    } else {
        DragOwner::Pan
    }
}

/// Lies over a view and hands it the touches that start there, not those on something that covers
/// it. `drag` claims one with `window.prevent_default()`; `press` hears of a press, a tap or a
/// click, before the view's own elements do.
pub(crate) fn layer<V: 'static>(
    cx: &mut Context<V>,
    drag: impl Fn(&mut V, &TouchDragEvent, &mut Window, &mut Context<V>) + 'static,
    press: fn(&mut V, &mut Window),
) -> impl IntoElement {
    let view = cx.entity();
    let drag = Rc::new(drag);
    canvas(
        |bounds, window, _| window.insert_hitbox(bounds, HitboxBehavior::Normal),
        move |_, hitbox, window, _| {
            let (dragged, pressed) = (view.clone(), view.clone());
            let drag = drag.clone();
            let over = hitbox.clone();
            window.on_mouse_event(move |ev: &TouchDragEvent, phase, window, cx| {
                let starts = ev.phase == TouchPhase::Started;
                if phase == DispatchPhase::Bubble && (!starts || over.is_hovered(window)) {
                    dragged.update(cx, |view, cx| drag(view, ev, window, cx));
                }
            });
            window.on_mouse_event(move |_: &MouseDownEvent, phase, window, cx| {
                if phase == DispatchPhase::Capture && hitbox.is_hovered(window) {
                    pressed.update(cx, |view, _| press(view, window));
                }
            });
        },
    )
    .absolute()
    .size_full()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_drag_goes_to_the_object_then_the_tool_then_the_view() {
        assert_eq!(drag_owner(true, true), DragOwner::Object);
        assert_eq!(drag_owner(true, false), DragOwner::Object);
        assert_eq!(drag_owner(false, true), DragOwner::Tool);
        assert_eq!(drag_owner(false, false), DragOwner::Pan);
    }
}
