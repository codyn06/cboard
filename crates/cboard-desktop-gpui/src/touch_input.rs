//! What gpui reports of touch, handed to a view. An app gets one finger's drag, claimed before it
//! becomes a scroll, and the mouse events a tap is turned into: no pointer kind, no pressure and no
//! second finger. The rules for more than that are in [`cboard_canvas::pointer`].

use std::rc::Rc;

use gpui_kit::{
    canvas, px, App, Context, DispatchPhase, Global, HitboxBehavior, IntoElement, MouseDownEvent,
    Styled, TouchDragEvent, TouchPhase, Window,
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
