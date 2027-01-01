//! Fewer points for the path of a finished stroke, with a bound on how far the line may move.

use std::borrow::Cow;

/// Points looked at together. Bounds the work to `CHUNK / 2` distances a point for any shape, at
/// the price of keeping one point in `CHUNK`.
const CHUNK: usize = 64;

/// INV: every point of `pts` is within `eps` of the returned polyline; the first and last point are
/// kept; the output is a subsequence of `pts`. `eps <= 0` returns `pts` itself, and so does a stroke
/// that would shrink to nothing.
pub(super) fn simplify(pts: &[(f32, f32)], eps: f32) -> Cow<'_, [(f32, f32)]> {
    if pts.len() <= 2 || eps.is_nan() || eps <= 0.0 {
        return Cow::Borrowed(pts);
    }
    let limit = f64::from(eps) * f64::from(eps);
    let last = pts.len() - 1;
    let mut keep = vec![false; pts.len()];
    keep[0] = true;
    // Ramer-Douglas-Peucker with its own stack: split at the farthest point until all are near.
    let mut spans = Vec::new();
    for start in (0..last).step_by(CHUNK) {
        spans.push((start, last.min(start + CHUNK)));
        while let Some((a, b)) = spans.pop() {
            let far = (a + 1..b)
                .map(|i| (i, off2(pts[i], pts[a], pts[b])))
                .max_by(|x, y| x.1.total_cmp(&y.1));
            match far {
                Some((i, d)) if d > limit => spans.extend([(a, i), (i, b)]),
                _ => keep[b] = true,
            }
        }
    }
    let out: Vec<(f32, f32)> = pts
        .iter()
        .zip(&keep)
        .filter_map(|(&p, &k)| k.then_some(p))
        .collect();
    // Two ends on top of each other make a line of no length, which may paint nothing.
    if out.len() == 2 && off2(out[1], out[0], out[0]) <= limit {
        return Cow::Borrowed(pts);
    }
    Cow::Owned(out)
}

/// The squared distance from `p` to the segment `a`-`b`.
fn off2(p: (f32, f32), a: (f32, f32), b: (f32, f32)) -> f64 {
    let (px, py) = (
        f64::from(p.0) - f64::from(a.0),
        f64::from(p.1) - f64::from(a.1),
    );
    let (bx, by) = (
        f64::from(b.0) - f64::from(a.0),
        f64::from(b.1) - f64::from(a.1),
    );
    let len = bx * bx + by * by;
    let t = if len > 0.0 {
        ((px * bx + py * by) / len).clamp(0.0, 1.0)
    } else {
        0.0
    };
    let (dx, dy) = (px - t * bx, py - t * by);
    dx * dx + dy * dy
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The distance from `p` to the segment `a`-`b`, worked out apart from the code under test.
    fn off(p: (f32, f32), a: (f32, f32), b: (f32, f32)) -> f64 {
        let d = |a: (f32, f32), b: (f32, f32)| {
            (f64::from(a.0) - f64::from(b.0)).hypot(f64::from(a.1) - f64::from(b.1))
        };
        let (abx, aby) = (
            f64::from(b.0) - f64::from(a.0),
            f64::from(b.1) - f64::from(a.1),
        );
        let len = abx * abx + aby * aby;
        if len == 0.0 {
            return d(p, a);
        }
        let t = (((f64::from(p.0) - f64::from(a.0)) * abx
            + (f64::from(p.1) - f64::from(a.1)) * aby)
            / len)
            .clamp(0.0, 1.0);
        (f64::from(p.0) - f64::from(a.0) - t * abx).hypot(f64::from(p.1) - f64::from(a.1) - t * aby)
    }

    fn walk(mut seed: u64, n: usize, step: f32) -> Vec<(f32, f32)> {
        let mut unit = move || {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            (seed % 2001) as f32 / 1000.0 - 1.0
        };
        let mut at = (100.0, 100.0);
        (0..n)
            .map(|_| {
                at = (at.0 + unit() * step, at.1 + unit() * step);
                at
            })
            .collect()
    }

    fn adversarial() -> Vec<(&'static str, Vec<(f32, f32)>)> {
        let ring = |n: usize, r: f32| -> Vec<(f32, f32)> {
            (0..=n)
                .map(|i| {
                    let a = (i % n) as f32 / n as f32 * std::f32::consts::TAU;
                    (r * a.cos(), r * a.sin())
                })
                .collect()
        };
        let retraced: Vec<(f32, f32)> = (0..50)
            .chain((0..50).rev())
            .chain(0..20)
            .map(|i| (i as f32, 0.0))
            .collect();
        vec![
            ("empty", vec![]),
            ("one", vec![(3.0, 4.0)]),
            ("two", vec![(0.0, 0.0), (10.0, 0.0)]),
            ("all equal", vec![(5.0, 5.0); 200]),
            (
                "zigzag",
                (0..300).map(|i| (i as f32, (i % 2) as f32 * 9.0)).collect(),
            ),
            ("loop", ring(100, 30.0)),
            ("tiny loop", ring(12, 0.05)),
            ("retraced", retraced),
            (
                "corners",
                vec![
                    (0.0, 0.0),
                    (40.0, 0.0),
                    (40.0, 40.0),
                    (0.0, 40.0),
                    (0.0, 1.0),
                ],
            ),
            (
                "duplicates",
                (0..90).map(|i| ((i / 9) as f32, (i / 30) as f32)).collect(),
            ),
            ("5000 walk", walk(7, 5000, 1.5)),
            (
                "5000 zigzag",
                (0..5000)
                    .map(|i| (i as f32, (i % 2) as f32 * 9.0))
                    .collect(),
            ),
            (
                "huge",
                walk(11, 400, 5.0)
                    .iter()
                    .map(|p| (p.0 * 1e6, p.1 * -1e6))
                    .collect(),
            ),
            ("walk a", walk(1, 500, 0.3)),
            ("walk b", walk(2, 500, 4.0)),
            ("walk c", walk(3, 65, 2.0)),
        ]
    }

    #[test]
    fn every_point_stays_within_eps_and_the_ends_are_kept() {
        for (name, pts) in adversarial() {
            for eps in [0.0, 0.1, 0.5, 1.0, 5.0] {
                let got = simplify(&pts, eps);
                assert!(got.len() <= pts.len(), "{name} {eps}: longer");
                assert_eq!(got.first(), pts.first(), "{name} {eps}: first");
                assert_eq!(got.last(), pts.last(), "{name} {eps}: last");
                // A subsequence, so nothing is moved or reordered.
                let mut rest = pts.iter();
                assert!(got.iter().all(|g| rest.any(|p| p == g)), "{name} {eps}");
                let scale = pts.iter().fold(1.0_f64, |m, p| {
                    m.max(f64::from(p.0.abs())).max(f64::from(p.1.abs()))
                });
                let slack = scale * 1e-6;
                for &p in &pts {
                    let near = if got.len() == 1 {
                        off(p, got[0], got[0])
                    } else {
                        got.windows(2)
                            .map(|w| off(p, w[0], w[1]))
                            .fold(f64::MAX, f64::min)
                    };
                    assert!(
                        near <= f64::from(eps) + slack,
                        "{name} {eps}: {p:?} is {near} away"
                    );
                }
            }
        }
    }

    #[test]
    fn a_stroke_that_would_collapse_keeps_its_points() {
        for pts in [
            vec![(5.0, 5.0); 8],
            vec![(5.0, 5.0), (5.2, 5.1), (5.0, 5.3), (5.0, 5.0)],
        ] {
            assert_eq!(&*simplify(&pts, 1.0), &pts[..]);
        }
    }

    #[test]
    fn a_straight_line_keeps_only_a_few_points() {
        let pts: Vec<(f32, f32)> = (0..1000).map(|i| (i as f32, 0.0)).collect();
        assert!(simplify(&pts, 0.5).len() <= 20);
    }
}
