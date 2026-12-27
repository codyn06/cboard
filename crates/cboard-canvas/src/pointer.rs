//! Telling a pen, a finger and a mouse apart: which of them draws, which moves the page, and
//! which does nothing. Plain rules with no platform code, so another client can use them.

use crate::{ink::Sample, Point};

/// The pressure of a stroke where none is reported, as from a mouse.
pub const POINTER_PRESSURE: f32 = 0.5;
/// How long after the pen lifts a finger or palm that lands still does nothing.
pub const PALM_GRACE_MS: u64 = 500;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PointerKind {
    Mouse,
    Pen,
    Finger,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Phase {
    Down,
    Move,
    Up,
    Cancel,
}

/// One report of one pointer. `id` tells the fingers apart.
#[derive(Debug, Clone, Copy)]
pub struct Pointer {
    pub kind: PointerKind,
    pub id: u64,
    pub phase: Phase,
    pub at: Point,
    /// 0 to 1, where the device reports it.
    pub pressure: Option<f32>,
    pub time_ms: u64,
}

/// What a report asks for. A report that asks for nothing is ignored.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Action {
    DrawStart(Sample),
    DrawMove(Sample),
    DrawEnd,
    /// Drop the stroke being drawn.
    DrawCancel,
    Pan {
        dx: f64,
        dy: f64,
    },
    /// Scale by `factor`, keeping the point at `about` where it is.
    Zoom {
        factor: f64,
        about: Point,
    },
}

/// The pressure a stroke records: a pen's own, and the same fixed one for everything else.
pub fn stroke_pressure(kind: PointerKind, reported: Option<f32>) -> f32 {
    match (kind, reported) {
        (PointerKind::Pen, Some(p)) if p > 0.0 => p.min(1.0),
        _ => POINTER_PRESSURE,
    }
}

#[derive(Debug, Default)]
pub struct Router {
    /// For people without a pen.
    pub finger_draws: bool,
    /// The pointer whose stroke is being drawn.
    drawing: Option<(PointerKind, u64)>,
    /// The fingers that move the page (or the one that draws): at most two.
    fingers: Vec<(u64, Point)>,
    pen_lifted_ms: Option<u64>,
}

impl Router {
    pub fn feed(&mut self, pointer: Pointer) -> Vec<Action> {
        match pointer.phase {
            Phase::Down => self.down(pointer),
            Phase::Move => self.moved(pointer),
            Phase::Up | Phase::Cancel => self.up(pointer),
        }
    }

    fn down(&mut self, pointer: Pointer) -> Vec<Action> {
        let mut actions = Vec::new();
        if pointer.kind == PointerKind::Finger {
            // A finger that is not taken on here stays unknown, so it does nothing until lifted.
            if self.tool_is_down() || self.pen_just_lifted(pointer.time_ms) {
                return actions;
            }
            if self.fingers.len() >= 2 {
                return actions;
            }
            self.fingers.push((pointer.id, pointer.at));
            if self.fingers.len() == 2 {
                if self.drawing.take().is_some() {
                    actions.push(Action::DrawCancel);
                }
            } else if self.finger_draws {
                self.draw_start(pointer, &mut actions);
            }
        } else {
            if self.tool_is_down() {
                return actions;
            }
            self.fingers.clear();
            if self.drawing.take().is_some() {
                actions.push(Action::DrawCancel);
            }
            self.draw_start(pointer, &mut actions);
        }
        actions
    }

    fn moved(&mut self, pointer: Pointer) -> Vec<Action> {
        if self.drawing == Some((pointer.kind, pointer.id)) {
            return vec![Action::DrawMove(sample(pointer))];
        }
        if pointer.kind != PointerKind::Finger {
            return Vec::new();
        }
        let Some(ix) = self.fingers.iter().position(|f| f.0 == pointer.id) else {
            return Vec::new();
        };
        let before = self.spread();
        self.fingers[ix].1 = pointer.at;
        let after = self.spread();
        let (dx, dy) = (after.0.x - before.0.x, after.0.y - before.0.y);
        let mut actions = Vec::new();
        if dx != 0.0 || dy != 0.0 {
            actions.push(Action::Pan { dx, dy });
        }
        if before.1 > 0.0 && after.1 > 0.0 && before.1 != after.1 {
            actions.push(Action::Zoom {
                factor: after.1 / before.1,
                about: after.0,
            });
        }
        actions
    }

    fn up(&mut self, pointer: Pointer) -> Vec<Action> {
        if pointer.kind == PointerKind::Pen {
            self.pen_lifted_ms = Some(pointer.time_ms);
        }
        if pointer.kind == PointerKind::Finger {
            self.fingers.retain(|f| f.0 != pointer.id);
        }
        if self.drawing != Some((pointer.kind, pointer.id)) {
            return Vec::new();
        }
        self.drawing = None;
        vec![match pointer.phase {
            Phase::Cancel => Action::DrawCancel,
            _ => Action::DrawEnd,
        }]
    }

    fn draw_start(&mut self, pointer: Pointer, actions: &mut Vec<Action>) {
        self.drawing = Some((pointer.kind, pointer.id));
        actions.push(Action::DrawStart(sample(pointer)));
    }

    /// True while a pen or a mouse draws.
    fn tool_is_down(&self) -> bool {
        self.drawing
            .is_some_and(|(kind, _)| kind != PointerKind::Finger)
    }

    fn pen_just_lifted(&self, now_ms: u64) -> bool {
        self.pen_lifted_ms
            .is_some_and(|at| now_ms.saturating_sub(at) < PALM_GRACE_MS)
    }

    /// The middle of the fingers, and how far apart two of them are (0 for one).
    fn spread(&self) -> (Point, f64) {
        match self.fingers[..] {
            [(_, a), (_, b)] => (
                Point::new((a.x + b.x) / 2.0, (a.y + b.y) / 2.0),
                (a.x - b.x).hypot(a.y - b.y),
            ),
            [(_, a)] => (a, 0.0),
            _ => (Point::new(0.0, 0.0), 0.0),
        }
    }
}

fn sample(pointer: Pointer) -> Sample {
    let pressure = stroke_pressure(pointer.kind, pointer.pressure);
    Sample::new(pointer.at.x, pointer.at.y, pressure)
}

#[cfg(test)]
mod tests {
    use super::*;
    use PointerKind::{Finger, Mouse, Pen};

    fn at(kind: PointerKind, id: u64, phase: Phase, x: f64, y: f64, time_ms: u64) -> Pointer {
        Pointer {
            kind,
            id,
            phase,
            at: Point::new(x, y),
            pressure: (kind == Pen).then_some(0.8),
            time_ms,
        }
    }

    fn down(kind: PointerKind, id: u64, x: f64, y: f64, t: u64) -> Pointer {
        at(kind, id, Phase::Down, x, y, t)
    }

    fn moved(kind: PointerKind, id: u64, x: f64, y: f64, t: u64) -> Pointer {
        at(kind, id, Phase::Move, x, y, t)
    }

    fn up(kind: PointerKind, id: u64, x: f64, y: f64, t: u64) -> Pointer {
        at(kind, id, Phase::Up, x, y, t)
    }

    fn run(router: &mut Router, events: impl IntoIterator<Item = Pointer>) -> Vec<Action> {
        events.into_iter().flat_map(|e| router.feed(e)).collect()
    }

    fn draws(actions: &[Action]) -> bool {
        actions
            .iter()
            .any(|a| matches!(a, Action::DrawStart(_) | Action::DrawMove(_)))
    }

    fn drawer() -> Router {
        Router {
            finger_draws: true,
            ..Router::default()
        }
    }

    #[test]
    fn only_a_pen_brings_its_own_pressure() {
        assert_eq!(stroke_pressure(Pen, Some(0.8)), 0.8);
        assert_eq!(stroke_pressure(Pen, Some(1.7)), 1.0);
        for none in [None, Some(0.0), Some(-1.0), Some(f32::NAN)] {
            assert_eq!(stroke_pressure(Pen, none), POINTER_PRESSURE, "{none:?}");
        }
        assert_eq!(stroke_pressure(Mouse, Some(0.9)), POINTER_PRESSURE);
        assert_eq!(stroke_pressure(Finger, Some(0.9)), POINTER_PRESSURE);
    }

    #[test]
    fn a_pen_and_a_mouse_draw() {
        for (kind, p) in [(Pen, 0.8), (Mouse, POINTER_PRESSURE)] {
            let got = run(
                &mut Router::default(),
                [
                    down(kind, 1, 1.0, 2.0, 0),
                    moved(kind, 1, 3.0, 4.0, 1),
                    up(kind, 1, 3.0, 4.0, 2),
                    moved(kind, 1, 9.0, 9.0, 3),
                ],
            );
            assert_eq!(
                got,
                vec![
                    Action::DrawStart(Sample::new(1.0, 2.0, p)),
                    Action::DrawMove(Sample::new(3.0, 4.0, p)),
                    Action::DrawEnd,
                ]
            );
        }
    }

    #[test]
    fn one_finger_pans_and_does_not_draw() {
        let got = run(
            &mut Router::default(),
            [
                down(Finger, 1, 10.0, 10.0, 0),
                moved(Finger, 1, 15.0, 30.0, 1),
                up(Finger, 1, 15.0, 30.0, 2),
            ],
        );
        assert_eq!(got, vec![Action::Pan { dx: 5.0, dy: 20.0 }]);
    }

    #[test]
    fn two_fingers_pan_and_zoom() {
        let mut router = Router::default();
        run(
            &mut router,
            [down(Finger, 1, 0.0, 0.0, 0), down(Finger, 2, 10.0, 0.0, 1)],
        );
        // Spread to twice as far: the middle moves 5 right, and it zooms about the new middle.
        assert_eq!(
            router.feed(moved(Finger, 2, 20.0, 0.0, 2)),
            vec![
                Action::Pan { dx: 5.0, dy: 0.0 },
                Action::Zoom {
                    factor: 2.0,
                    about: Point::new(10.0, 0.0)
                },
            ]
        );
        // A third finger does nothing.
        let third = run(
            &mut router,
            [
                down(Finger, 3, 50.0, 50.0, 3),
                moved(Finger, 3, 90.0, 90.0, 4),
                up(Finger, 3, 90.0, 90.0, 5),
            ],
        );
        assert_eq!(third, vec![]);
    }

    #[test]
    fn a_second_finger_takes_back_the_stroke_of_the_first() {
        let mut router = drawer();
        let got = run(
            &mut router,
            [
                down(Finger, 1, 0.0, 0.0, 0),
                moved(Finger, 1, 2.0, 0.0, 1),
                down(Finger, 2, 12.0, 0.0, 2),
            ],
        );
        assert_eq!(got.last(), Some(&Action::DrawCancel));
        // The gesture moves the page from here on, also with one finger left.
        let rest = run(
            &mut router,
            [
                moved(Finger, 1, 4.0, 0.0, 3),
                up(Finger, 2, 12.0, 0.0, 4),
                moved(Finger, 1, 4.0, 8.0, 5),
                up(Finger, 1, 4.0, 8.0, 6),
            ],
        );
        assert!(
            !draws(&rest) && !rest.contains(&Action::DrawEnd),
            "{rest:?}"
        );
        assert_eq!(rest.last(), Some(&Action::Pan { dx: 0.0, dy: 8.0 }));
        // The next finger draws again.
        assert!(draws(&router.feed(down(Finger, 1, 0.0, 0.0, 7))));
    }

    #[test]
    fn a_palm_does_nothing_while_the_pen_draws_or_just_after() {
        for mut router in [Router::default(), drawer()] {
            let palm = |router: &mut Router, id, t| {
                run(
                    router,
                    [
                        down(Finger, id, 0.0, 0.0, t),
                        moved(Finger, id, 30.0, 30.0, t + 1),
                    ],
                )
            };
            router.feed(down(Pen, 1, 5.0, 5.0, 1_000));
            assert_eq!(palm(&mut router, 7, 1_001), vec![], "while");
            assert!(draws(&router.feed(moved(Pen, 1, 6.0, 6.0, 1_010))));
            assert_eq!(router.feed(up(Pen, 1, 6.0, 6.0, 1_020)), [Action::DrawEnd]);
            assert_eq!(
                palm(&mut router, 8, 1_020 + PALM_GRACE_MS - 1),
                vec![],
                "after"
            );
            // It stays dead for as long as it stays down.
            assert_eq!(router.feed(moved(Finger, 8, 60.0, 0.0, 9_000)), vec![]);
            run(
                &mut router,
                [
                    up(Finger, 7, 0.0, 0.0, 9_001),
                    up(Finger, 8, 0.0, 0.0, 9_002),
                ],
            );
            assert!(!palm(&mut router, 9, 9_003).is_empty(), "later");
        }
    }

    #[test]
    fn a_pen_takes_over_from_a_finger() {
        let mut router = drawer();
        router.feed(down(Finger, 1, 0.0, 0.0, 0));
        assert_eq!(
            router.feed(down(Pen, 1, 5.0, 5.0, 1)),
            vec![
                Action::DrawCancel,
                Action::DrawStart(Sample::new(5.0, 5.0, 0.8))
            ]
        );
        assert_eq!(router.feed(moved(Finger, 1, 40.0, 0.0, 2)), vec![]);
        assert_eq!(router.feed(up(Finger, 1, 40.0, 0.0, 3)), vec![]);
        assert!(draws(&router.feed(moved(Pen, 1, 6.0, 6.0, 4))));
    }

    #[test]
    fn a_cancelled_stroke_is_dropped() {
        let mut router = Router::default();
        router.feed(down(Pen, 1, 0.0, 0.0, 0));
        assert_eq!(
            router.feed(at(Pen, 1, Phase::Cancel, 0.0, 0.0, 1)),
            vec![Action::DrawCancel]
        );
        assert_eq!(router.feed(down(Finger, 1, 0.0, 0.0, 2)), vec![]);
        assert_eq!(router.feed(moved(Finger, 1, 9.0, 0.0, 3)), vec![], "grace");
    }
}
