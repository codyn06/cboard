//! Pen strokes for `/next` notebooks (#284): smoothing, decimation, pressure widths, hit tests,
//! paragraph anchors and live-frame pacing. Pure, so it builds for wasm32 and is tested natively.
//! Coordinates are page-local world px (1 world px = 1 CSS px at zoom 1).

use crate::{Aabb, Point};

/// One input point; `p` is pressure 0..1.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Sample {
    pub x: f64,
    pub y: f64,
    pub p: f32,
}

impl Sample {
    pub const fn new(x: f64, y: f64, p: f32) -> Self {
        Self { x, y, p }
    }

    fn finite(&self) -> bool {
        self.x.is_finite() && self.y.is_finite()
    }
}

/// Most points one saved stroke keeps (Decision 1).
pub const MAX_STROKE_POINTS: usize = 4096;
/// Most points in one live frame (the `LiveStrokeChunk` limit).
pub const MAX_LIVE_POINTS: usize = cboard_core::presence::MAX_LIVE_POINTS;
/// Least time between two live frames: at most 62.5 a second, under the server's 120.
pub const LIVE_EVERY_MS: f64 = 16.0;
/// Curve points per input segment when smoothing at pen-up.
pub const SMOOTH_STEPS: usize = 4;
/// Pen base width (world px) and colour; there is no picker yet.
pub const PEN_WIDTH: f64 = 2.0;
pub const PEN_COLOR: &str = "#1e293b";
/// Extra eraser reach beyond a stroke's half width, in world px.
pub const ERASER_TOL: f64 = 6.0;

/// Centripetal Catmull-Rom (alpha 0.5) through `samples`, `steps` points per segment. The ends
/// are repeated as control points, so the curve starts and ends at the input endpoints.
/// Consecutive coincident points are skipped; pressure is interpolated linearly.
pub fn smooth(samples: &[Sample], steps: usize) -> Vec<Sample> {
    let mut pts: Vec<Sample> = Vec::with_capacity(samples.len());
    for s in samples.iter().filter(|s| s.finite()) {
        if pts.last().is_none_or(|l: &Sample| l.x != s.x || l.y != s.y) {
            pts.push(*s);
        }
    }
    let steps = steps.max(1);
    if pts.len() < 3 {
        return pts;
    }
    let knot = |a: &Sample, b: &Sample| {
        let d = ((b.x - a.x).powi(2) + (b.y - a.y).powi(2)).sqrt().sqrt();
        if d > 1e-12 {
            d
        } else {
            1.0 // Only the repeated end controls coincide; any interval works there.
        }
    };
    let mut out = Vec::with_capacity((pts.len() - 1) * steps + 1);
    for i in 0..pts.len() - 1 {
        let p0 = pts[i.saturating_sub(1)];
        let (p1, p2) = (pts[i], pts[i + 1]);
        let p3 = pts[(i + 2).min(pts.len() - 1)];
        let t1 = knot(&p0, &p1);
        let t2 = t1 + knot(&p1, &p2);
        let t3 = t2 + knot(&p2, &p3);
        let lerp = |a: (f64, f64), b: (f64, f64), ta: f64, tb: f64, t: f64| {
            let (u, v) = ((tb - t) / (tb - ta), (t - ta) / (tb - ta));
            (a.0 * u + b.0 * v, a.1 * u + b.1 * v)
        };
        for k in 0..steps {
            let f = k as f64 / steps as f64;
            let t = t1 + (t2 - t1) * f;
            let (q0, q1, q2, q3) = ((p0.x, p0.y), (p1.x, p1.y), (p2.x, p2.y), (p3.x, p3.y));
            let a1 = lerp(q0, q1, 0.0, t1, t);
            let a2 = lerp(q1, q2, t1, t2, t);
            let a3 = lerp(q2, q3, t2, t3, t);
            let b1 = lerp(a1, a2, 0.0, t2, t);
            let b2 = lerp(a2, a3, t1, t3, t);
            let c = lerp(b1, b2, t1, t2, t);
            let p = p1.p + (p2.p - p1.p) * f as f32;
            out.push(Sample::new(c.0, c.1, p));
        }
    }
    out.push(*pts.last().expect("at least 3 points"));
    out
}

/// RDP tolerance for `zoom`: 0.5 world px at zoom 1. A zoom that is not finite or not above 0
/// counts as 1.
pub fn epsilon(zoom: f64) -> f64 {
    let z = if zoom.is_finite() && zoom > 0.0 {
        zoom
    } else {
        1.0
    };
    0.5 / z
}

fn seg_dist(p: (f64, f64), a: (f64, f64), b: (f64, f64)) -> f64 {
    let (dx, dy) = (b.0 - a.0, b.1 - a.1);
    let len2 = dx * dx + dy * dy;
    let t = if len2 > 0.0 {
        (((p.0 - a.0) * dx + (p.1 - a.1) * dy) / len2).clamp(0.0, 1.0)
    } else {
        0.0
    };
    ((p.0 - a.0 - t * dx).powi(2) + (p.1 - a.1 - t * dy).powi(2)).sqrt()
}

/// Ramer-Douglas-Peucker (iterative, so no recursion depth limit); keeps both endpoints.
pub fn decimate(samples: &[Sample], eps: f64) -> Vec<Sample> {
    if samples.len() < 3 {
        return samples.to_vec();
    }
    let mut keep = vec![false; samples.len()];
    keep[0] = true;
    keep[samples.len() - 1] = true;
    let mut stack = vec![(0, samples.len() - 1)];
    while let Some((a, b)) = stack.pop() {
        let (pa, pb) = ((samples[a].x, samples[a].y), (samples[b].x, samples[b].y));
        let mid = (a + b) / 2;
        let mut best: (f64, usize) = (0.0, 0);
        for (i, s) in samples.iter().enumerate().take(b).skip(a + 1) {
            let d = seg_dist((s.x, s.y), pa, pb);
            // Equal distances split near the middle, so a zigzag stays O(n log n), not O(n²).
            if d > best.0 || (d == best.0 && d > 0.0 && i.abs_diff(mid) < best.1.abs_diff(mid)) {
                best = (d, i);
            }
        }
        if best.0 > eps {
            keep[best.1] = true;
            stack.push((a, best.1));
            stack.push((best.1, b));
        }
    }
    samples
        .iter()
        .zip(keep)
        .filter_map(|(s, k)| k.then_some(*s))
        .collect()
}

/// Decimates with `eps`, doubling it until at most [`MAX_STROKE_POINTS`] remain. Points that are
/// not finite are dropped first; an `eps` that is not finite or not above 0 counts as
/// `epsilon(1.0)` (doubling 0 would never end).
pub fn cap_points(samples: &[Sample], eps: f64) -> Vec<Sample> {
    let clean: Vec<Sample> = samples.iter().copied().filter(Sample::finite).collect();
    let mut e = if eps.is_finite() && eps > 0.0 {
        eps
    } else {
        epsilon(1.0)
    };
    loop {
        let d = decimate(&clean, e);
        if d.len() <= MAX_STROKE_POINTS {
            return d;
        }
        e *= 2.0;
    }
}

/// Width at pressure `p`: a quarter of `base` at no pressure, all of it at full pressure.
pub fn width_at(base: f64, p: f32) -> f64 {
    let p = if p.is_nan() { 0.0 } else { p.clamp(0.0, 1.0) };
    base * (0.25 + 0.75 * f64::from(p))
}

fn max_width(samples: &[Sample], base: f64) -> f64 {
    samples
        .iter()
        .map(|s| width_at(base, s.p))
        .fold(0.0, f64::max)
}

/// The stroke's box, widened by half its largest width; `None` for no points.
pub fn stroke_box(samples: &[Sample], base_width: f64) -> Option<Aabb> {
    let first = samples.first()?;
    let mut b = Aabb::from_xywh(first.x, first.y, 0.0, 0.0);
    for s in samples {
        b = Aabb::from_corners(
            Point::new(b.min.x.min(s.x), b.min.y.min(s.y)),
            Point::new(b.max.x.max(s.x), b.max.y.max(s.y)),
        );
    }
    Some(b.inflate(max_width(samples, base_width) / 2.0))
}

/// Whether `point` is within half the stroke width plus `tol` of the stroke. A one-point stroke
/// is a disc.
pub fn hit_stroke(samples: &[Sample], base_width: f64, point: Point, tol: f64) -> bool {
    let Some(b) = stroke_box(samples, base_width) else {
        return false;
    };
    if !b.inflate(tol).contains(point) {
        return false;
    }
    let p = (point.x, point.y);
    if let [s] = samples {
        return seg_dist(p, (s.x, s.y), (s.x, s.y)) <= width_at(base_width, s.p) / 2.0 + tol;
    }
    samples.windows(2).any(|w| {
        let r = width_at(base_width, w[0].p).max(width_at(base_width, w[1].p)) / 2.0 + tol;
        seg_dist(p, (w[0].x, w[0].y), (w[1].x, w[1].y)) <= r
    })
}

/// Ids of the strokes the eraser at `point` touches. Strokes are already placed in page
/// coordinates (anchors resolved). A linear scan: one page's strokes, no index needed yet.
pub fn erase_hits<'a>(
    strokes: impl IntoIterator<Item = (&'a str, &'a [Sample], f64)>,
    point: Point,
    tol: f64,
) -> Vec<&'a str> {
    strokes
        .into_iter()
        .filter(|(_, s, w)| hit_stroke(s, *w, point, tol))
        .map(|(id, _, _)| id)
        .collect()
}

/// The anchor block for a stroke starting at page-local `first_y`: the block whose vertical
/// extent contains it, else the nearest block above it, else none. `blocks` are
/// `(id, top, bottom)`, page-local.
pub fn pick_anchor<'a>(blocks: &[(&'a str, f64, f64)], first_y: f64) -> Option<&'a str> {
    if let Some((id, _, _)) = blocks.iter().find(|(_, t, b)| (*t..=*b).contains(&first_y)) {
        return Some(id);
    }
    blocks
        .iter()
        .filter(|(_, _, b)| *b <= first_y)
        .max_by(|x, y| x.2.total_cmp(&y.2))
        .map(|(id, _, _)| *id)
}

/// The stroke origin of an anchored stroke: the block's top-left now plus the saved offset.
pub fn place_anchored(block_top_left: Point, ax: f64, ay: f64) -> Point {
    Point::new(block_top_left.x + ax, block_top_left.y + ay)
}

/// Paces live frames (Decision 3): at most one per [`LIVE_EVERY_MS`], each with at most
/// [`MAX_LIVE_POINTS`]; points beyond that wait for the next frame. `seq` counts from 0.
#[derive(Debug, Default)]
pub struct LiveSender {
    held: Vec<Sample>,
    seq: u32,
    last: Option<f64>,
}

impl LiveSender {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn push(&mut self, pts: &[Sample]) {
        self.held.extend_from_slice(pts);
    }

    fn next(&mut self) -> (u32, Vec<Sample>) {
        let n = self.held.len().min(MAX_LIVE_POINTS);
        let seq = self.seq;
        self.seq += 1;
        (seq, self.held.drain(..n).collect())
    }

    /// A frame to send at `now_ms`, if one is due and points are waiting.
    pub fn tick(&mut self, now_ms: f64) -> Option<(u32, Vec<Sample>)> {
        if self.held.is_empty() || self.last.is_some_and(|l| now_ms - l < LIVE_EVERY_MS) {
            return None;
        }
        self.last = Some(now_ms);
        Some(self.next())
    }

    /// Everything still held, split into frames; the last one is marked `done` (an empty one
    /// when nothing is held).
    pub fn finish(&mut self) -> Vec<(u32, Vec<Sample>, bool)> {
        let mut out = Vec::new();
        loop {
            let (seq, pts) = self.next();
            let last = self.held.is_empty();
            out.push((seq, pts, last));
            if last {
                return out;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn line(n: usize) -> Vec<Sample> {
        (0..n).map(|i| Sample::new(i as f64, 0.0, 0.5)).collect()
    }

    #[test]
    fn smooth_keeps_endpoints_and_skips_coincident_points() {
        let s = vec![
            Sample::new(0.0, 0.0, 0.0),
            Sample::new(0.0, 0.0, 0.0),
            Sample::new(10.0, 5.0, 0.5),
            Sample::new(20.0, 0.0, 1.0),
        ];
        let out = smooth(&s, 4);
        assert_eq!(out.first(), Some(&s[0]));
        assert_eq!(out.last(), Some(&s[3]));
        assert_eq!(out.len(), 2 * 4 + 1);
        assert!(out.iter().all(|p| p.x.is_finite() && p.y.is_finite()));
    }

    #[test]
    fn epsilon_falls_back_to_zoom_one() {
        assert_eq!(epsilon(2.0), 0.25);
        for z in [0.0, -1.0, f64::NAN, f64::INFINITY] {
            assert_eq!(epsilon(z), 0.5);
        }
    }

    #[test]
    fn decimate_keeps_endpoints_and_stays_within_eps() {
        let s: Vec<Sample> = (0..200)
            .map(|i| Sample::new(i as f64, ((i as f64) * 0.3).sin() * 3.0, 0.5))
            .collect();
        let eps = 0.5;
        let d = decimate(&s, eps);
        assert!(d.len() < s.len());
        assert_eq!((d[0], *d.last().unwrap()), (s[0], s[199]));
        for p in &s {
            let near = d
                .windows(2)
                .map(|w| seg_dist((p.x, p.y), (w[0].x, w[0].y), (w[1].x, w[1].y)))
                .fold(f64::INFINITY, f64::min);
            assert!(near <= eps + 1e-9, "every removed point is within eps");
        }
    }

    #[test]
    fn cap_points_bounds_a_huge_zigzag_and_survives_bad_eps() {
        let s: Vec<Sample> = (0..50_000)
            .map(|i| Sample::new(i as f64, if i % 2 == 0 { 0.0 } else { 40.0 }, 0.5))
            .collect();
        assert!(cap_points(&s, epsilon(1.0)).len() <= MAX_STROKE_POINTS);
        for e in [0.0, -1.0, f64::NAN] {
            assert_eq!(
                cap_points(&line(10), e).len(),
                2,
                "bad eps counts as epsilon(1)"
            );
        }
        let with_nan = vec![Sample::new(f64::NAN, 0.0, 0.5), Sample::new(1.0, 1.0, 0.5)];
        assert_eq!(cap_points(&with_nan, 0.5).len(), 1);
    }

    #[test]
    fn width_at_clamps_pressure() {
        assert_eq!(width_at(4.0, -1.0), 1.0);
        assert_eq!(width_at(4.0, 2.0), 4.0);
        assert_eq!(width_at(4.0, f32::NAN), 1.0);
        assert_eq!(width_at(4.0, 1.0), 4.0);
    }

    #[test]
    fn stroke_box_widens_by_half_the_largest_width() {
        let s = vec![Sample::new(0.0, 0.0, 0.0), Sample::new(10.0, 4.0, 1.0)];
        let b = stroke_box(&s, 4.0).unwrap();
        assert_eq!(b, Aabb::from_xywh(-2.0, -2.0, 14.0, 8.0));
        assert_eq!(stroke_box(&[], 4.0), None);
    }

    #[test]
    fn hit_and_miss_at_the_edge() {
        let s = line(11);
        let edge = width_at(2.0, 0.5) / 2.0 + 1.0;
        assert!(hit_stroke(&s, 2.0, Point::new(5.0, edge - 0.01), 1.0));
        assert!(!hit_stroke(&s, 2.0, Point::new(5.0, edge + 0.01), 1.0));
        let dot = [Sample::new(0.0, 0.0, 1.0)];
        assert!(hit_stroke(&dot, 2.0, Point::new(0.0, 1.9), 1.0), "a disc");
        assert!(!hit_stroke(&dot, 2.0, Point::new(1.5, 1.5), 1.0));
    }

    #[test]
    fn pick_anchor_inside_between_above_and_none() {
        let blocks = [("a", 72.0, 100.0), ("b", 110.0, 150.0)];
        assert_eq!(pick_anchor(&blocks, 120.0), Some("b"));
        assert_eq!(
            pick_anchor(&blocks, 105.0),
            Some("a"),
            "nearest block above"
        );
        assert_eq!(pick_anchor(&blocks, 400.0), Some("b"));
        assert_eq!(pick_anchor(&blocks, 10.0), None, "above the first block");
        assert_eq!(pick_anchor(&[], 10.0), None);
    }

    #[test]
    fn anchored_strokes_follow_their_block_and_are_erased_there() {
        let origin = place_anchored(Point::new(72.0, 200.0), 5.0, -3.0);
        assert_eq!(origin, Point::new(77.0, 197.0));
        // The block moved 100 px down and 20 px right since the stroke was saved.
        let moved = place_anchored(Point::new(92.0, 300.0), 5.0, -3.0);
        assert_eq!(moved, Point::new(97.0, 297.0));
        let rel = line(5);
        let placed: Vec<Sample> = rel
            .iter()
            .map(|s| Sample::new(s.x + moved.x, s.y + moved.y, s.p))
            .collect();
        let hits = erase_hits(
            [("s1", placed.as_slice(), 2.0)],
            Point::new(99.0, 297.0),
            1.0,
        );
        assert_eq!(hits, ["s1"]);
        let missed = erase_hits(
            [("s1", placed.as_slice(), 2.0)],
            Point::new(79.0, 197.0),
            1.0,
        );
        assert!(missed.is_empty(), "not where it was drawn");
    }

    #[test]
    fn live_sender_paces_and_finishes() {
        let mut l = LiveSender::new();
        assert_eq!(l.tick(0.0), None, "nothing held");
        l.push(&line(600));
        let (s0, a) = l.tick(0.0).unwrap();
        assert_eq!((s0, a.len()), (0, MAX_LIVE_POINTS));
        assert_eq!(l.tick(10.0), None, "within 16 ms");
        let (s1, b) = l.tick(16.0).unwrap();
        assert_eq!((s1, b.len()), (1, 600 - MAX_LIVE_POINTS));
        l.push(&line(1100));
        let f = l.finish();
        assert_eq!(
            f.iter()
                .map(|(s, p, d)| (*s, p.len(), *d))
                .collect::<Vec<_>>(),
            [(2, 512, false), (3, 512, false), (4, 76, true)]
        );
        assert_eq!(l.finish(), [(5, vec![], true)], "an empty done frame");
    }
}
