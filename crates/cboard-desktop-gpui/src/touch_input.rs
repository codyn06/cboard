//! What gpui reports of touch, handed to a view. An app gets one finger's drag, claimed before it
//! becomes a scroll, and the mouse events a tap is turned into: no pointer kind, no pressure and no
//! second finger. The rules for more than that are in [`cboard_canvas::pointer`].

use std::{
    rc::Rc,
    time::{Duration, Instant},
};

use cboard_canvas::pointer::Action;
use gpui_kit::{
    canvas, point, px, App, Context, DispatchPhase, Global, HitboxBehavior, IntoElement,
    LongPressEvent, MouseDownEvent, MouseUpEvent, Pixels, Point, Styled, TouchDragEvent,
    TouchPhase, Window,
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

/// How far a finger may move and still tap, as gpui has it.
pub(crate) const SLOP: f32 = 8.0;
/// Two taps this close in time and place are a double tap, as gpui has it.
const DOUBLE_TAP: Duration = Duration::from_millis(400);
const DOUBLE_TAP_SLOP: f32 = 16.0;

/// The one finger gpui follows. A claimed drag gets no tap from gpui, so it is told here.
#[derive(Default)]
struct Finger {
    claimed: bool,
    /// It moved further than a tap does.
    strayed: bool,
    last_tap: Option<(Instant, Point<Pixels>)>,
}

impl Global for Finger {}

fn distance(a: Point<Pixels>, b: Point<Pixels>) -> f32 {
    f32::from(a.x - b.x).hypot(f32::from(a.y - b.y))
}

/// What a second finger makes of a [`cboard_canvas::pointer::Router`]'s answers. Drawing is left to
/// the caller, which gets one finger as `Drag*`. gpui does not report a second finger yet.
pub fn two_fingers(action: Action) -> Option<Gesture> {
    match action {
        Action::Pan { dx, dy } => Some(Gesture::Pan {
            dx: dx as f32,
            dy: dy as f32,
        }),
        Action::Zoom { factor, about } => Some(Gesture::Pinch {
            factor: factor as f32,
            about: point(px(about.x as f32), px(about.y as f32)),
        }),
        Action::DrawCancel => Some(Gesture::DragCancel),
        Action::DrawStart(_) | Action::DrawMove(_) | Action::DrawEnd => None,
    }
}

/// Lies over a view and tells it what a finger does there, not on something that covers it. A
/// mouse or a trackpad makes no [`Gesture`]. `on` returns true from `DragStart` or `Hold` to claim
/// the finger; an unclaimed drag stays a gpui scroll. The rest of a drag is told also where it
/// did not start, so a view ignores a move it has no start for. A claimed drag that stayed put is
/// a tap too, after its `DragEnd`.
pub(crate) fn gestures<V: 'static>(
    cx: &mut Context<V>,
    on: impl Fn(&mut V, &Gesture, &mut Window, &mut Context<V>) -> bool + 'static,
) -> impl IntoElement {
    let view = cx.entity();
    let send: Rc<dyn Fn(Gesture, &mut Window, &mut App) -> bool> =
        Rc::new(move |gesture, window, cx| {
            view.update(cx, |view, cx| on(view, &gesture, window, cx))
        });
    canvas(
        |bounds, window, _| window.insert_hitbox(bounds, HitboxBehavior::Normal),
        move |_, hitbox, window, _| {
            let (drag, over) = (send.clone(), hitbox.clone());
            window.on_mouse_event(move |ev: &TouchDragEvent, phase, window, cx| {
                if phase != DispatchPhase::Bubble {
                    return;
                }
                let at = ev.position;
                if ev.phase == TouchPhase::Started {
                    let from = ev.start_position;
                    if over.is_hovered(window) && drag(Gesture::DragStart { from, at }, window, cx) {
                        window.prevent_default();
                        let finger = cx.default_global::<Finger>();
                        finger.claimed = true;
                        finger.strayed = false;
                    }
                    return;
                }
                let finger = cx.default_global::<Finger>();
                finger.strayed |= distance(at, ev.start_position) > SLOP;
                match ev.phase {
                    TouchPhase::Cancelled => {
                        finger.claimed = false;
                        drag(Gesture::DragCancel, window, cx);
                    }
                    TouchPhase::Ended => {
                        drag(Gesture::DragEnd(at), window, cx);
                        let finger = cx.default_global::<Finger>();
                        // gpui keeps the pointer where the drag started.
                        if !over.is_hovered(window) || !std::mem::take(&mut finger.claimed) {
                            return;
                        }
                        if finger.strayed {
                            return;
                        }
                        let now = cx.background_executor().now();
                        let finger = cx.default_global::<Finger>();
                        let double = finger.last_tap.take().is_some_and(|(then, there)| {
                            now.duration_since(then) <= DOUBLE_TAP
                                && distance(at, there) <= DOUBLE_TAP_SLOP
                        });
                        if !double {
                            finger.last_tap = Some((now, at));
                        }
                        drag(Gesture::Tap(at), window, cx);
                        if double {
                            drag(Gesture::DoubleTap(at), window, cx);
                        }
                    }
                    _ => {
                        drag(Gesture::DragMove(at), window, cx);
                    }
                }
            });
            let (hold, over) = (send.clone(), hitbox.clone());
            window.on_mouse_event(move |ev: &LongPressEvent, phase, window, cx| {
                if phase == DispatchPhase::Bubble
                    && ev.phase == TouchPhase::Started
                    && over.is_hovered(window)
                    && hold(Gesture::Hold(ev.start_position), window, cx)
                {
                    window.prevent_default();
                }
            });
            // gpui makes a press and a release of a tap. Heard first, and left to go on.
            let tap = send.clone();
            window.on_mouse_event(move |ev: &MouseUpEvent, phase, window, cx| {
                if phase == DispatchPhase::Capture
                    && window.last_input_was_touch()
                    && hitbox.is_hovered(window)
                {
                    tap(Gesture::Tap(ev.position), window, cx);
                    if ev.click_count == 2 {
                        tap(Gesture::DoubleTap(ev.position), window, cx);
                    }
                }
            });
        },
    )
    .absolute()
    .size_full()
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
    use cboard_canvas::pointer::{Phase, Pointer, PointerKind, Router};
    use gpui_kit::{
        div, InteractiveElement as _, Modifiers, MouseButton, ParentElement as _, Render,
        TestAppContext, TouchEvent, TouchId, VisualTestContext,
    };

    #[derive(Default)]
    struct Probe {
        heard: Vec<Gesture>,
        claims_drag: bool,
        claims_hold: bool,
        presses: usize,
        scrolls: usize,
    }

    impl Render for Probe {
        fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            div()
                .size_full()
                .relative()
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|this, _, _, _| this.presses += 1),
                )
                .on_scroll(cx.listener(|this, _, _, _| this.scrolls += 1))
                .child(gestures(cx, |this: &mut Self, g, _, _| {
                    this.heard.push(*g);
                    match g {
                        Gesture::DragStart { .. } => this.claims_drag,
                        Gesture::Hold(_) => this.claims_hold,
                        _ => false,
                    }
                }))
        }
    }

    fn open(
        cx: &mut TestAppContext,
        claims_drag: bool,
        claims_hold: bool,
    ) -> (gpui_kit::Entity<Probe>, &mut VisualTestContext) {
        let (view, vcx) = cx.add_window_view(|_, _| Probe {
            claims_drag,
            claims_hold,
            ..Probe::default()
        });
        vcx.run_until_parked();
        (view, vcx)
    }

    fn at(x: f32, y: f32) -> Point<Pixels> {
        point(px(x), px(y))
    }

    fn touch(cx: &mut VisualTestContext, phase: TouchPhase, position: Point<Pixels>) {
        cx.simulate_event(TouchEvent {
            id: TouchId(1),
            phase,
            position,
            ..TouchEvent::default()
        });
        cx.run_until_parked();
    }

    fn heard(view: &gpui_kit::Entity<Probe>, cx: &mut VisualTestContext) -> Vec<Gesture> {
        view.update(cx, |p, _| std::mem::take(&mut p.heard))
    }

    fn tapped(all: &[Gesture]) -> Vec<Gesture> {
        all.iter()
            .filter(|g| matches!(g, Gesture::Tap(_) | Gesture::DoubleTap(_)))
            .copied()
            .collect()
    }

    #[gpui_kit::test]
    fn a_claimed_drag_is_told_from_start_to_end(cx: &mut TestAppContext) {
        let (view, cx) = open(cx, true, false);
        let (from, to) = (at(100., 100.), at(160., 130.));
        touch(cx, TouchPhase::Started, from);
        touch(cx, TouchPhase::Moved, to);
        touch(cx, TouchPhase::Ended, to);
        assert_eq!(
            heard(&view, cx),
            [
                Gesture::DragStart { from, at: from },
                Gesture::DragMove(to),
                Gesture::DragEnd(to),
            ]
        );
        view.update(cx, |p, _| assert_eq!((p.presses, p.scrolls), (0, 0)));
    }

    #[gpui_kit::test]
    fn an_unclaimed_drag_stays_a_scroll(cx: &mut TestAppContext) {
        let (view, cx) = open(cx, false, false);
        touch(cx, TouchPhase::Started, at(100., 100.));
        touch(cx, TouchPhase::Moved, at(100., 160.));
        touch(cx, TouchPhase::Ended, at(100., 160.));
        assert!(matches!(heard(&view, cx)[..], [Gesture::DragStart { .. }]));
        view.update(cx, |p, _| assert!(p.scrolls > 0));
    }

    #[gpui_kit::test]
    fn taps_and_double_taps_claimed_or_not(cx: &mut TestAppContext) {
        for claims in [false, true] {
            let (view, cx) = open(cx, claims, false);
            let here = at(100., 100.);
            let want: [&[Gesture]; 2] = [
                &[Gesture::Tap(here)],
                &[Gesture::Tap(here), Gesture::DoubleTap(here)],
            ];
            for want in want {
                touch(cx, TouchPhase::Started, here);
                touch(cx, TouchPhase::Ended, here);
                assert_eq!(tapped(&heard(&view, cx)), want, "claimed {claims}");
            }
            view.update(cx, |p, _| {
                assert_eq!(p.presses, if claims { 0 } else { 2 });
            });
        }
    }

    #[gpui_kit::test]
    fn a_claimed_drag_that_strayed_is_no_tap(cx: &mut TestAppContext) {
        let (view, cx) = open(cx, true, false);
        let here = at(100., 100.);
        touch(cx, TouchPhase::Started, here);
        touch(cx, TouchPhase::Moved, at(150., 100.));
        touch(cx, TouchPhase::Ended, here);
        assert_eq!(tapped(&heard(&view, cx)), []);
    }

    #[gpui_kit::test]
    fn a_drag_the_system_takes_is_cancelled(cx: &mut TestAppContext) {
        let (view, cx) = open(cx, true, false);
        let here = at(100., 100.);
        touch(cx, TouchPhase::Started, here);
        touch(cx, TouchPhase::Cancelled, here);
        assert_eq!(
            heard(&view, cx)[1..],
            [Gesture::DragCancel],
            "and no tap"
        );
    }

    #[gpui_kit::test]
    fn a_finger_that_rests_holds(cx: &mut TestAppContext) {
        let (view, cx) = open(cx, false, true);
        let here = at(100., 100.);
        touch(cx, TouchPhase::Started, here);
        cx.executor().advance_clock(Duration::from_secs(1));
        cx.run_until_parked();
        touch(cx, TouchPhase::Moved, at(150., 100.));
        touch(cx, TouchPhase::Ended, at(150., 100.));
        assert_eq!(heard(&view, cx)[1..], [Gesture::Hold(here)]);
        view.update(cx, |p, _| assert_eq!((p.presses, p.scrolls), (0, 0)));
    }

    #[gpui_kit::test]
    fn the_mouse_and_the_trackpad_make_no_gesture(cx: &mut TestAppContext) {
        let (view, cx) = open(cx, true, true);
        // Also after a touch.
        touch(cx, TouchPhase::Started, at(10., 10.));
        touch(cx, TouchPhase::Ended, at(10., 10.));
        heard(&view, cx);
        cx.simulate_mouse_down(at(100., 100.), MouseButton::Left, Modifiers::default());
        cx.simulate_mouse_move(at(140., 120.), MouseButton::Left, Modifiers::default());
        cx.simulate_mouse_up(at(140., 120.), MouseButton::Left, Modifiers::default());
        cx.simulate_click(at(100., 100.), Modifiers::default());
        cx.simulate_event(gpui_kit::ScrollEvent {
            position: at(100., 100.),
            delta: gpui_kit::ScrollDelta::Pixels(at(0., 40.)),
            ..Default::default()
        });
        assert_eq!(heard(&view, cx), []);
    }

    #[test]
    fn two_fingers_become_pan_pinch_and_cancel() {
        let mut router = Router::default();
        router.finger_draws = true;
        let mut feed = |id, phase, x: f64| -> Vec<Gesture> {
            router
                .feed(Pointer {
                    kind: PointerKind::Finger,
                    id,
                    phase,
                    at: cboard_canvas::Point::new(x, 0.0),
                    pressure: None,
                    time_ms: 0,
                })
                .into_iter()
                .filter_map(two_fingers)
                .collect()
        };
        assert_eq!(feed(1, Phase::Down, 0.0), []);
        assert_eq!(feed(2, Phase::Down, 10.0), [Gesture::DragCancel]);
        assert_eq!(
            feed(2, Phase::Move, 20.0),
            [
                Gesture::Pan { dx: 5.0, dy: 0.0 },
                Gesture::Pinch {
                    factor: 2.0,
                    about: at(10., 0.)
                },
            ]
        );
    }

    #[test]
    fn a_drag_goes_to_the_object_then_the_tool_then_the_view() {
        assert_eq!(drag_owner(true, true), DragOwner::Object);
        assert_eq!(drag_owner(true, false), DragOwner::Object);
        assert_eq!(drag_owner(false, true), DragOwner::Tool);
        assert_eq!(drag_owner(false, false), DragOwner::Pan);
    }
}
