//! Equal spacing: the gaps of the row (or column) a box sits in, and where the box would repeat one.
//! Everything is linear in the neighbours apart from one sort.

use super::{range, Axis, GapGuide};
use crate::Aabb;

/// Gaps closer in size than this are equal.
const SAME: f64 = 1e-6;

fn other(axis: Axis) -> Axis {
    match axis {
        Axis::X => Axis::Y,
        Axis::Y => Axis::X,
    }
}

/// The space between two boxes that follow each other along the row.
struct Gap {
    from: f64,
    to: f64,
    /// Where to mark it on the other axis.
    at: f64,
}

impl Gap {
    fn size(&self) -> f64 {
        self.to - self.from
    }
}

/// The neighbours that overlap `moving` on the other axis, in order along `axis`, with its own two
/// nearest ones: the last before its centre and the first after.
struct Row<'a> {
    boxes: Vec<&'a Aabb>,
    before: Option<&'a Aabb>,
    after: Option<&'a Aabb>,
}

impl<'a> Row<'a> {
    fn new(moving: &Aabb, neighbours: &'a [Aabb], axis: Axis) -> Self {
        let (lo, hi) = range(moving, other(axis));
        let mut boxes: Vec<&Aabb> = neighbours
            .iter()
            .filter(|b| {
                let (a, z) = range(b, other(axis));
                a < hi && lo < z && super::finite(b)
            })
            .collect();
        boxes.sort_unstable_by(|a, b| range(a, axis).0.total_cmp(&range(b, axis).0));
        let centre = |b: &Aabb| {
            let (lo, hi) = range(b, axis);
            (lo + hi) / 2.0
        };
        let middle = centre(moving);
        let before = boxes
            .iter()
            .copied()
            .filter(|b| centre(b) < middle)
            .max_by(|a, b| range(a, axis).1.total_cmp(&range(b, axis).1));
        let after = boxes.iter().copied().find(|b| centre(b) > middle);
        Self {
            boxes,
            before,
            after,
        }
    }

    /// The gaps between neighbours, leaving out the one the moving box sits in.
    fn gaps(&self, moving: &Aabb, axis: Axis) -> Vec<Gap> {
        let mine = (
            self.before.map(|b| range(b, axis).1),
            self.after.map(|b| range(b, axis).0),
        );
        let mut out = Vec::new();
        let mut last: Option<&Aabb> = None;
        for &next in &self.boxes {
            let (lo, hi) = range(next, axis);
            if let Some(prev) = last {
                let end = range(prev, axis).1;
                if lo > end + SAME && mine != (Some(end), Some(lo)) {
                    out.push(Gap {
                        from: end,
                        to: lo,
                        at: mark_at(moving, prev, next, axis),
                    });
                }
                if hi <= end {
                    continue;
                }
            }
            last = Some(next);
        }
        out
    }
}

/// The middle of what two boxes share on the other axis, or the moving box's middle.
fn mark_at(moving: &Aabb, a: &Aabb, b: &Aabb, axis: Axis) -> f64 {
    let (a, b) = (range(a, other(axis)), range(b, other(axis)));
    let (lo, hi) = (a.0.max(b.0), a.1.min(b.1));
    if lo <= hi {
        (lo + hi) / 2.0
    } else {
        let (lo, hi) = range(moving, other(axis));
        (lo + hi) / 2.0
    }
}

fn nearest(shifts: impl Iterator<Item = f64>, thr: f64) -> Option<f64> {
    shifts
        .filter(|d| d.abs() <= thr)
        .min_by(|a, b| a.abs().total_cmp(&b.abs()).then(a.total_cmp(b)))
}

/// The smallest shift within `thr` that gives `moving` an equal gap along `axis`.
pub(super) fn move_shift(moving: &Aabb, neighbours: &[Aabb], axis: Axis, thr: f64) -> Option<f64> {
    let row = Row::new(moving, neighbours, axis);
    let (lo, hi) = range(moving, axis);
    let before = row.before.map(|b| range(b, axis).1);
    let after = row.after.map(|b| range(b, axis).0);
    let centred = before
        .zip(after)
        .filter(|(a, b)| b - a >= hi - lo)
        .map(|(a, b)| (a + b - (hi - lo)) / 2.0 - lo);
    let repeated = row.gaps(moving, axis).into_iter().flat_map(|g| {
        let after_it = before.map(|end| end + g.size() - lo);
        let before_it = after.map(|start| start - g.size() - hi);
        after_it.into_iter().chain(before_it)
    });
    nearest(centred.into_iter().chain(repeated), thr)
}

/// The smallest shift of the dragged edge (`low` or high) of `raw` that gives it an equal gap.
pub(super) fn resize_shift(
    raw: &Aabb,
    neighbours: &[Aabb],
    axis: Axis,
    low: bool,
    thr: f64,
) -> Option<f64> {
    let row = Row::new(raw, neighbours, axis);
    let (lo, hi) = range(raw, axis);
    let before = row.before.map(|b| range(b, axis).1);
    let after = row.after.map(|b| range(b, axis).0);
    let (edge, next, fixed_gap) = if low {
        (lo, before, after.map(|a| a - hi))
    } else {
        (hi, after, before.map(|b| lo - b))
    };
    let next = next?;
    let sizes = row.gaps(raw, axis);
    let shifts = sizes
        .iter()
        .map(Gap::size)
        .chain(fixed_gap.filter(|g| *g > SAME))
        .map(|size| {
            if low {
                next + size - edge
            } else {
                next - size - edge
            }
        });
    nearest(shifts, thr)
}

/// Marks for every gap equal to one beside `rect`, along `axis`.
pub(super) fn guides(rect: &Aabb, neighbours: &[Aabb], axis: Axis, out: &mut Vec<GapGuide>) {
    let row = Row::new(rect, neighbours, axis);
    let (lo, hi) = range(rect, axis);
    let beside: Vec<Gap> = [
        row.before.map(|b| Gap {
            from: range(b, axis).1,
            to: lo,
            at: mark_at(rect, b, rect, axis),
        }),
        row.after.map(|b| Gap {
            from: hi,
            to: range(b, axis).0,
            at: mark_at(rect, rect, b, axis),
        }),
    ]
    .into_iter()
    .flatten()
    .filter(|g| g.size() > SAME)
    .collect();
    if beside.is_empty() {
        return;
    }
    let others = row.gaps(rect, axis);
    let equal = |a: &Gap, b: &Gap| (a.size() - b.size()).abs() <= SAME;
    let mine = beside
        .iter()
        .filter(|g| beside.iter().chain(&others).filter(|o| equal(g, o)).count() > 1);
    let theirs = others.iter().filter(|o| beside.iter().any(|g| equal(g, o)));
    out.extend(mine.chain(theirs).map(|g| GapGuide {
        axis,
        from: g.from,
        to: g.to,
        at: g.at,
    }));
}
