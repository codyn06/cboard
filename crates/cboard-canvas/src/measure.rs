//! The distances shown from the selected box to another one (#420).

use crate::snap::{Axis, GapGuide};
use crate::Aabb;

/// Shorter than this would read as 0 and is left out.
const NOTHING: f64 = 0.05;

fn line(axis: Axis, a: f64, b: f64, at: f64) -> Option<GapGuide> {
    let (from, to) = (a.min(b), a.max(b));
    let length = to - from;
    (length.is_finite() && length >= NOTHING && at.is_finite()).then_some(GapGuide {
        axis,
        from,
        to,
        at,
    })
}

/// The length of `d` in page units with at most one decimal.
pub fn label(d: &GapGuide) -> String {
    let text = format!("{:.1}", d.to - d.from);
    text.strip_suffix(".0").unwrap_or(&text).to_owned()
}

fn span(b: &Aabb, axis: Axis) -> (f64, f64) {
    match axis {
        Axis::X => (b.min.x, b.max.x),
        Axis::Y => (b.min.y, b.max.y),
    }
}

fn mid(b: &Aabb, axis: Axis) -> f64 {
    let (lo, hi) = span(b, axis);
    (lo + hi) / 2.0
}

fn other(axis: Axis) -> Axis {
    match axis {
        Axis::X => Axis::Y,
        Axis::Y => Axis::X,
    }
}

/// From the edges of `selected` to the same edges of `around`, a box holding it.
pub fn to_edges(selected: &Aabb, around: &Aabb) -> Vec<GapGuide> {
    let mut out = Vec::new();
    for axis in [Axis::X, Axis::Y] {
        let ((a, b), (lo, hi)) = (span(selected, axis), span(around, axis));
        let at = mid(selected, other(axis));
        out.extend(line(axis, lo, a, at));
        out.extend(line(axis, b, hi, at));
    }
    out
}

/// Boxes apart: the gap on each axis that separates them. Boxes that overlap or nest: the space
/// between their matching edges.
pub fn between(selected: &Aabb, hovered: &Aabb) -> Vec<GapGuide> {
    let apart = |axis| {
        let ((a, b), (lo, hi)) = (span(selected, axis), span(hovered, axis));
        if b <= lo {
            Some((b, lo))
        } else if hi <= a {
            Some((hi, a))
        } else {
            None
        }
    };
    let gaps = [(Axis::X, apart(Axis::X)), (Axis::Y, apart(Axis::Y))];
    if gaps.iter().all(|(_, gap)| gap.is_none()) {
        return overlapping(selected, hovered);
    }
    gaps.into_iter()
        .filter_map(|(axis, gap)| {
            let (from, to) = gap?;
            let cross = other(axis);
            let ((a, b), (lo, hi)) = (span(selected, cross), span(hovered, cross));
            // Through what the two share, else level with the selection.
            let at = if a.max(lo) < b.min(hi) {
                (a.max(lo) + b.min(hi)) / 2.0
            } else {
                mid(selected, cross)
            };
            line(axis, from, to, at)
        })
        .collect()
}

fn overlapping(selected: &Aabb, hovered: &Aabb) -> Vec<GapGuide> {
    let shared = |axis| {
        let ((a, b), (lo, hi)) = (span(selected, axis), span(hovered, axis));
        (a.max(lo) + b.min(hi)) / 2.0
    };
    let mut out = Vec::new();
    for axis in [Axis::X, Axis::Y] {
        let ((a, b), (lo, hi)) = (span(selected, axis), span(hovered, axis));
        let at = shared(other(axis));
        out.extend(line(axis, a, lo, at));
        out.extend(line(axis, b, hi, at));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bx(x: f64, y: f64, w: f64, h: f64) -> Aabb {
        Aabb::from_xywh(x, y, w, h)
    }

    fn lines(all: &[GapGuide]) -> Vec<(Axis, f64, f64, f64)> {
        all.iter().map(|d| (d.axis, d.from, d.to, d.at)).collect()
    }

    #[test]
    fn boxes_apart_show_the_gap_on_each_separated_axis() {
        let a = bx(0.0, 0.0, 100.0, 100.0);
        // Side by side: one line, through the shared height.
        assert_eq!(
            lines(&between(&a, &bx(150.0, 40.0, 50.0, 200.0))),
            [(Axis::X, 100.0, 150.0, 70.0)]
        );
        assert_eq!(
            lines(&between(&a, &bx(-80.0, 0.0, 50.0, 100.0))),
            [(Axis::X, -30.0, 0.0, 50.0)]
        );
        // Diagonal: both, level with the selection.
        assert_eq!(
            lines(&between(&a, &bx(130.0, 160.0, 10.0, 10.0))),
            [(Axis::X, 100.0, 130.0, 50.0), (Axis::Y, 100.0, 160.0, 50.0)]
        );
        // Touching boxes have no distance to show.
        assert!(between(&a, &bx(100.0, 0.0, 50.0, 100.0)).is_empty());
    }

    #[test]
    fn overlapping_and_nested_boxes_show_inside_distances() {
        let outer = bx(0.0, 0.0, 300.0, 200.0);
        let inner = bx(20.0, 30.0, 100.0, 50.0);
        let inside = [
            (Axis::X, 0.0, 20.0, 55.0),
            (Axis::X, 120.0, 300.0, 55.0),
            (Axis::Y, 0.0, 30.0, 70.0),
            (Axis::Y, 80.0, 200.0, 70.0),
        ];
        assert_eq!(lines(&to_edges(&inner, &outer)), inside);
        assert_eq!(lines(&between(&inner, &outer)), inside);
        // Hovering the inner box from the outer one measures the same spaces.
        assert_eq!(between(&outer, &inner).len(), 4);
        let over = between(&inner, &bx(70.0, 30.0, 100.0, 50.0));
        assert_eq!(
            lines(&over),
            [(Axis::X, 20.0, 70.0, 55.0), (Axis::X, 120.0, 170.0, 55.0)]
        );
    }

    #[test]
    fn a_label_has_at_most_one_decimal_and_bad_numbers_show_nothing() {
        for (length, text) in [(12.0, "12"), (12.34, "12.3"), (12.96, "13"), (0.05, "0.1")] {
            assert_eq!(label(&line(Axis::X, 0.0, length, 0.0).unwrap()), text);
        }
        assert!(line(Axis::X, 0.0, 0.01, 0.0).is_none());
        let wild = bx(f64::NAN, 0.0, f64::INFINITY, 1.0);
        for d in between(&bx(0.0, 0.0, 1.0, 1.0), &wild) {
            assert!((d.to - d.from).is_finite());
        }
    }
}
