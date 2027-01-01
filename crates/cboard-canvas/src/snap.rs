//! Snapping and smart guides for dragging and resizing on the design canvas (#339).
//!
//! Pure world-space geometry on the canvas types ([`Aabb`], [`Handle`], [`SceneIndex`]): no DOM, no
//! GPUI, no storage, so the web, desktop and mobile front ends share it. The caller builds the
//! target boxes once per frame ([`snap_scope`] at gesture start, [`visible_targets`] per frame), asks
//! [`snap_move`] or [`snap_resize`], writes `rect` back and draws `guides` as 1 px lines.
//!
//! Rules: each axis is resolved on its own; the closest target line within the threshold wins
//! (ties go to the negative, leftward or upward, delta); every target line that lines up with the
//! winning position gets a guide. The threshold is given in screen pixels and divided by the zoom,
//! so it feels the same at every zoom level.

mod spacing;

use crate::columns::Columns;
use crate::design::{Handle, LocalNode};
use crate::{Aabb, Point, SceneIndex};
use std::collections::{HashMap, HashSet};

/// A comfortable default snap distance in screen pixels.
pub const DEFAULT_SCREEN_THRESHOLD: f64 = 6.0;

/// Lines closer than this (relative to their magnitude) count as aligned; absorbs float error.
const ALIGNED: f64 = 1e-9;

/// The direction a guide line is drawn in the world: `X` is a vertical line at a fixed x,
/// `Y` a horizontal line at a fixed y.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Axis {
    X,
    Y,
}

/// What the guide runs through on the target: one of its edges or its centre.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum SnapKind {
    Edge,
    Center,
}

/// One alignment line. `start`..`end` is its world span on the other axis, covering both the
/// snapped box and every target box it lines up with.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SnapGuide {
    pub axis: Axis,
    pub at: f64,
    pub start: f64,
    pub end: f64,
    pub kind: SnapKind,
}

/// One of the equal gaps between neighbours: the space from `from` to `to` along `axis`, marked at
/// `at` on the other axis.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct GapGuide {
    pub axis: Axis,
    pub from: f64,
    pub to: f64,
    pub at: f64,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SnapConfig {
    /// `false`: the caller holds the bypass modifier; nothing snaps.
    pub enabled: bool,
    /// Snap distance in screen pixels.
    pub screen_threshold: f64,
    pub zoom: f64,
    /// Fallback world grid step for an axis with no target in range (no guide is drawn for it).
    pub grid: Option<f64>,
    /// A point the grid lines run through.
    pub grid_origin: Point,
    /// Column guides, taken before the grid where no target is in range.
    pub columns: Option<Columns>,
}

impl SnapConfig {
    pub fn new(zoom: f64) -> Self {
        Self {
            enabled: true,
            screen_threshold: DEFAULT_SCREEN_THRESHOLD,
            zoom,
            grid: None,
            grid_origin: Point::new(0.0, 0.0),
            columns: None,
        }
    }

    /// The threshold in world units (`screen_px / zoom`); `None` when snapping is off or the
    /// inputs are unusable.
    pub fn world_threshold(&self) -> Option<f64> {
        let t = self.screen_threshold / self.zoom;
        (self.enabled && t.is_finite() && t >= 0.0 && self.zoom > 0.0).then_some(t)
    }
}

impl Default for SnapConfig {
    fn default() -> Self {
        Self::new(1.0)
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct SnapResult {
    /// The adjusted box.
    pub rect: Aabb,
    /// How far the matched edge moved on each axis: for a move, the shift of the box; for a
    /// resize, the summed shift of the dragged edge(s). 0 when nothing snapped.
    pub dx: f64,
    pub dy: f64,
    /// Sorted by axis, position and kind.
    pub guides: Vec<SnapGuide>,
    /// Sorted by axis and position.
    pub gaps: Vec<GapGuide>,
}

impl SnapResult {
    fn unchanged(rect: Aabb) -> Self {
        Self {
            rect,
            dx: 0.0,
            dy: 0.0,
            guides: Vec::new(),
            gaps: Vec::new(),
        }
    }
}

fn finite(b: &Aabb) -> bool {
    [b.min.x, b.min.y, b.max.x, b.max.y]
        .iter()
        .all(|v| v.is_finite())
}

/// `(lo, hi)` of `b` along `axis`.
fn range(b: &Aabb, axis: Axis) -> (f64, f64) {
    match axis {
        Axis::X => (b.min.x, b.max.x),
        Axis::Y => (b.min.y, b.max.y),
    }
}

/// The three snap lines of a box on an axis: low edge, centre, high edge.
fn lines(b: &Aabb, axis: Axis) -> [(f64, SnapKind); 3] {
    let (lo, hi) = range(b, axis);
    [
        (lo, SnapKind::Edge),
        ((lo + hi) / 2.0, SnapKind::Center),
        (hi, SnapKind::Edge),
    ]
}

/// A source line matched to a target line.
#[derive(Debug, Clone, Copy)]
struct Hit {
    delta: f64,
    /// The target line's coordinate, so the snapped edge is set to it exactly.
    line: f64,
    /// Index into the source lines.
    src: usize,
}

/// The smallest shift taking one of `sources` onto a target line within `thr`.
fn best_delta(sources: &[f64], targets: &[Aabb], axis: Axis, thr: f64) -> Option<Hit> {
    let mut best: Option<Hit> = None;
    for t in targets {
        for (line, _) in lines(t, axis) {
            for (src, s) in sources.iter().enumerate() {
                let delta = line - s;
                if !delta.is_finite() || delta.abs() > thr {
                    continue;
                }
                let better = best.is_none_or(|b| {
                    delta
                        .abs()
                        .total_cmp(&b.delta.abs())
                        .then(delta.total_cmp(&b.delta))
                        .then(src.cmp(&b.src))
                        .then(line.total_cmp(&b.line))
                        .is_lt()
                });
                if better {
                    best = Some(Hit { delta, line, src });
                }
            }
        }
    }
    best
}

/// Columns stand upright, so only x snaps to them.
fn column_shift(edges: &[f64], cfg: &SnapConfig, axis: Axis, thr: f64) -> Option<f64> {
    cfg.columns.filter(|_| axis == Axis::X)?.shift(edges, thr)
}

/// The grid line nearest `v` when it is within `thr`.
fn grid_line(v: f64, cfg: &SnapConfig, axis: Axis, thr: f64) -> Option<f64> {
    let g = cfg.grid.filter(|g| g.is_finite() && *g > 0.0)?;
    let origin = match axis {
        Axis::X => cfg.grid_origin.x,
        Axis::Y => cfg.grid_origin.y,
    };
    let line = origin + ((v - origin) / g).round() * g;
    (line.is_finite() && (line - v).abs() <= thr).then_some(line)
}

fn aligned(a: f64, b: f64) -> bool {
    (a - b).abs() <= ALIGNED * (1.0 + a.abs().max(b.abs()))
}

/// Guides for the source lines `sources` of `rect` (already snapped) that sit on a target line.
fn guides_for(
    rect: &Aabb,
    axis: Axis,
    sources: &[f64],
    targets: &[Aabb],
    out: &mut Vec<SnapGuide>,
) {
    let other = match axis {
        Axis::X => Axis::Y,
        Axis::Y => Axis::X,
    };
    let (rs, re) = range(rect, other);
    let mut found: Vec<SnapGuide> = Vec::new();
    for t in targets {
        let (ts, te) = range(t, other);
        for (line, kind) in lines(t, axis) {
            if !sources.iter().any(|s| aligned(line, *s)) {
                continue;
            }
            let (start, end) = (rs.min(ts), re.max(te));
            match found
                .iter_mut()
                .find(|g| g.kind == kind && aligned(g.at, line))
            {
                Some(g) => {
                    g.start = g.start.min(start);
                    g.end = g.end.max(end);
                }
                None => found.push(SnapGuide {
                    axis,
                    at: line,
                    start,
                    end,
                    kind,
                }),
            }
        }
    }
    out.extend(found);
}

fn sort_guides(g: &mut [SnapGuide]) {
    g.sort_by(|a, b| {
        a.axis
            .cmp(&b.axis)
            .then(a.at.total_cmp(&b.at))
            .then(a.kind.cmp(&b.kind))
    });
}

/// Snaps a dragged box: its left, centre and right (and top, centre and bottom) against the
/// edges and centres of `targets`. The matched edge lands exactly on the target coordinate.
pub fn snap_move(moving: Aabb, targets: &[Aabb], cfg: &SnapConfig) -> SnapResult {
    snap_move_spaced(moving, targets, &[], cfg)
}

/// [`snap_move`], also snapping to the same gap as between `neighbours`: the boxes beside the
/// moving one, without the container around them. The nearer of an edge and a gap wins.
pub fn snap_move_spaced(
    moving: Aabb,
    targets: &[Aabb],
    neighbours: &[Aabb],
    cfg: &SnapConfig,
) -> SnapResult {
    let Some(thr) = cfg.world_threshold().filter(|_| finite(&moving)) else {
        return SnapResult::unchanged(moving);
    };
    let mut span = [(0.0, 0.0); 2];
    let mut by_target = [false; 2];
    for (i, axis) in [Axis::X, Axis::Y].into_iter().enumerate() {
        let (lo, hi) = range(&moving, axis);
        let w = hi - lo;
        let sources = [lo, (lo + hi) / 2.0, hi];
        span[i] = (lo, hi);
        let edge = best_delta(&sources, targets, axis, thr);
        let gap = spacing::move_shift(&moving, neighbours, axis, thr)
            .filter(|d| edge.is_none_or(|h| d.abs() < h.delta.abs()));
        if let Some(d) = gap {
            span[i] = (lo + d, hi + d);
            // Edges that line up with the gap position get their guides too.
            by_target[i] = true;
        } else if let Some(h) = edge {
            span[i] = match h.src {
                0 => (h.line, h.line + w),
                1 => (h.line - w / 2.0, h.line + w / 2.0),
                _ => (h.line - w, h.line),
            };
            by_target[i] = true;
        } else if let Some(d) = column_shift(&[lo, hi], cfg, axis, thr) {
            span[i] = (lo + d, hi + d);
        } else if let Some(line) = grid_line(lo, cfg, axis, thr) {
            span[i] = (line, line + w);
        }
    }
    let rect = Aabb::from_corners(
        Point::new(span[0].0, span[1].0),
        Point::new(span[0].1, span[1].1),
    );
    let mut guides = Vec::new();
    for (i, axis) in [Axis::X, Axis::Y].into_iter().enumerate() {
        if by_target[i] {
            let (lo, hi) = span[i];
            guides_for(
                &rect,
                axis,
                &[lo, (lo + hi) / 2.0, hi],
                targets,
                &mut guides,
            );
        }
    }
    sort_guides(&mut guides);
    SnapResult {
        rect,
        dx: span[0].0 - moving.min.x,
        dy: span[1].0 - moving.min.y,
        guides,
        gaps: gap_guides(&rect, neighbours),
    }
}

/// Snaps a box being resized by `handle`: only the edge(s) the handle drags move onto the edges
/// and centres of `targets`; the others stay put. `raw` is the box the pointer produced
/// (see [`crate::design::resize`]). A snap that would shrink the box below `min` is dropped for
/// that edge (it does not fall back to the next-closest target). Aspect-locked corner resizes
/// cannot honour a free edge snap: call this with `enabled: false`.
pub fn snap_resize(
    raw: Aabb,
    handle: Handle,
    min: f64,
    targets: &[Aabb],
    cfg: &SnapConfig,
) -> SnapResult {
    snap_resize_spaced(raw, handle, min, targets, &[], cfg)
}

/// [`snap_resize`] with the equal spacing of [`snap_move_spaced`].
pub fn snap_resize_spaced(
    raw: Aabb,
    handle: Handle,
    min: f64,
    targets: &[Aabb],
    neighbours: &[Aabb],
    cfg: &SnapConfig,
) -> SnapResult {
    if handle == Handle::Body {
        return snap_move_spaced(raw, targets, neighbours, cfg);
    }
    let Some(thr) = cfg.world_threshold().filter(|_| finite(&raw)) else {
        return SnapResult::unchanged(raw);
    };
    let min = if min.is_finite() && min > 0.0 {
        min
    } else {
        1.0
    };
    let (l, t, r, b) = handle.edges();
    let (mut x0, mut y0, mut x1, mut y1) = (raw.min.x, raw.min.y, raw.max.x, raw.max.y);
    let mut snapped: Vec<(Axis, f64)> = Vec::new();
    // (axis, active edge value, whether it is the low edge of that axis)
    for (axis, active) in [
        (
            Axis::X,
            l.then_some((x0, true)).or(r.then_some((x1, false))),
        ),
        (
            Axis::Y,
            t.then_some((y0, true)).or(b.then_some((y1, false))),
        ),
    ] {
        let Some((v, low)) = active else { continue };
        let hit = best_delta(&[v], targets, axis, thr);
        let gap = spacing::resize_shift(&raw, neighbours, axis, low, thr)
            .filter(|d| hit.is_none_or(|h| d.abs() < h.delta.abs()));
        let snap = gap.map(|d| v + d).or_else(|| hit.map(|h| h.line));
        let column = || column_shift(&[v], cfg, axis, thr).map(|d| v + d);
        let Some(moved) = snap
            .or_else(column)
            .or_else(|| grid_line(v, cfg, axis, thr))
        else {
            continue;
        };
        let ok = match (axis, low) {
            (Axis::X, true) => moved <= x1 - min,
            (Axis::X, false) => moved >= x0 + min,
            (Axis::Y, true) => moved <= y1 - min,
            (Axis::Y, false) => moved >= y0 + min,
        };
        if !ok {
            continue;
        }
        match (axis, low) {
            (Axis::X, true) => x0 = moved,
            (Axis::X, false) => x1 = moved,
            (Axis::Y, true) => y0 = moved,
            (Axis::Y, false) => y1 = moved,
        }
        if snap.is_some() {
            snapped.push((axis, moved));
        }
    }
    let rect = Aabb::from_corners(Point::new(x0, y0), Point::new(x1, y1));
    let mut guides = Vec::new();
    for (axis, at) in snapped {
        guides_for(&rect, axis, &[at], targets, &mut guides);
    }
    sort_guides(&mut guides);
    SnapResult {
        rect,
        dx: (x0 - raw.min.x) + (x1 - raw.max.x),
        dy: (y0 - raw.min.y) + (y1 - raw.max.y),
        guides,
        gaps: gap_guides(&rect, neighbours),
    }
}

fn gap_guides(rect: &Aabb, neighbours: &[Aabb]) -> Vec<GapGuide> {
    let mut out = Vec::new();
    for axis in [Axis::X, Axis::Y] {
        spacing::guides(rect, neighbours, axis, &mut out);
    }
    out.sort_by(|a, b| a.axis.cmp(&b.axis).then(a.from.total_cmp(&b.from)));
    out
}

/// The ids a gesture may snap to: the `parent` container and its other direct children, minus
/// the `selected` layers and everything under them. Build it once when the gesture starts.
pub fn snap_scope(selected: &[&str], nodes: &[LocalNode], parent: Option<&str>) -> HashSet<String> {
    let mut kids: HashMap<&str, Vec<&str>> = HashMap::new();
    for n in nodes {
        if let Some(p) = n.parent {
            kids.entry(p).or_default().push(n.id);
        }
    }
    let mut excluded: HashSet<&str> = HashSet::new();
    let mut stack: Vec<&str> = selected.to_vec();
    while let Some(id) = stack.pop() {
        if excluded.insert(id) {
            stack.extend(kids.get(id).into_iter().flatten().copied());
        }
    }
    nodes
        .iter()
        .filter(|n| (n.parent == parent || Some(n.id) == parent) && !excluded.contains(n.id))
        .map(|n| n.id.to_owned())
        .collect()
}

/// World boxes of the in-scope layers that intersect `viewport`, found through the spatial index
/// (cost follows what is on screen, not the board size). Items must hold world bounds.
pub fn visible_targets(index: &SceneIndex, viewport: &Aabb, scope: &HashSet<String>) -> Vec<Aabb> {
    index
        .visible(viewport)
        .into_iter()
        .filter(|i| scope.contains(&i.id))
        .map(|i| i.bounds)
        .collect()
}

#[cfg(test)]
mod spacing_tests;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Item;
    use std::time::Instant;

    fn bx(x: f64, y: f64, w: f64, h: f64) -> Aabb {
        Aabb::from_xywh(x, y, w, h)
    }

    fn cfg() -> SnapConfig {
        SnapConfig::new(1.0)
    }

    fn guide(axis: Axis, at: f64, start: f64, end: f64, kind: SnapKind) -> SnapGuide {
        SnapGuide {
            axis,
            at,
            start,
            end,
            kind,
        }
    }

    #[test]
    fn move_snaps_edge_to_edge_and_draws_a_guide_over_both_boxes() {
        let target = bx(100.0, 0.0, 50.0, 40.0);
        // The dragged box's right edge (97) is 3 px short of the target's left edge (100).
        let r = snap_move(bx(47.0, 100.0, 50.0, 20.0), &[target], &cfg());
        assert_eq!(
            (r.rect, r.dx, r.dy),
            (bx(50.0, 100.0, 50.0, 20.0), 3.0, 0.0)
        );
        assert_eq!(
            r.guides,
            [guide(Axis::X, 100.0, 0.0, 120.0, SnapKind::Edge)]
        );
    }

    #[test]
    fn a_snapped_edge_lands_exactly_on_the_target_coordinate() {
        let target = bx(100.1, 500.0, 10.0, 10.0);
        let r = snap_move(bx(47.3, 0.0, 50.0, 10.0), &[target], &cfg());
        assert_eq!(r.rect.max.x, 100.1);
        let g = r.guides[0];
        assert_eq!(g.at, 100.1);
        let rs = snap_resize(bx(0.0, 0.0, 97.3, 10.0), Handle::E, 1.0, &[target], &cfg());
        assert_eq!(rs.rect.max.x, 100.1);
    }

    #[test]
    fn move_snaps_center_to_center_on_each_axis_independently() {
        let target = bx(0.0, 0.0, 100.0, 100.0); // centre (50, 50)
                                                 // x centre is 2 off, y centre is 20 off: only x snaps.
        let r = snap_move(bx(28.0, 70.0, 40.0, 40.0), &[target], &cfg());
        assert_eq!((r.dx, r.dy), (2.0, 0.0));
        assert_eq!(r.rect, bx(30.0, 70.0, 40.0, 40.0));
        assert_eq!(
            r.guides,
            [guide(Axis::X, 50.0, 0.0, 110.0, SnapKind::Center)]
        );
    }

    #[test]
    fn both_axes_snap_and_every_aligned_target_gets_a_merged_guide() {
        let a = bx(0.0, 0.0, 20.0, 20.0);
        let b = bx(0.0, 200.0, 20.0, 20.0); // same left edge as a
        let r = snap_move(bx(2.0, 100.0, 30.0, 10.0), &[a, b], &cfg());
        assert_eq!((r.dx, r.dy), (-2.0, 0.0));
        assert_eq!(r.guides, [guide(Axis::X, 0.0, 0.0, 220.0, SnapKind::Edge)]);
    }

    #[test]
    fn closest_line_wins_and_ties_go_to_the_negative_delta() {
        let near = bx(54.0, 500.0, 10.0, 10.0);
        let far = bx(57.0, 500.0, 10.0, 10.0);
        let r = snap_move(bx(50.0, 0.0, 2.0, 2.0), &[far, near], &cfg());
        assert_eq!(
            r.dx, 2.0,
            "54 (2 away from the right edge) is closer than 57"
        );
        // equidistant: lines at 46 and 54 around a source at 50
        let (l, rr) = (bx(36.0, 500.0, 10.0, 10.0), bx(54.0, 500.0, 10.0, 10.0));
        let zero_wide = bx(50.0, 0.0, 0.0, 2.0);
        let t = snap_move(zero_wide, &[rr, l], &cfg());
        assert_eq!(t.dx, -4.0);
        let again = snap_move(zero_wide, &[l, rr], &cfg());
        assert_eq!(again, t, "target order does not matter");
    }

    #[test]
    fn the_threshold_is_in_screen_pixels_so_it_scales_with_zoom() {
        let target = [bx(100.0, 500.0, 10.0, 10.0)];
        let moving = bx(54.0, 0.0, 40.0, 10.0); // right edge 94: 6 world units short
        let at = |zoom: f64| snap_move(moving, &target, &SnapConfig::new(zoom)).dx;
        assert_eq!(at(1.0), 6.0, "6 px at 1x reaches 6 world units");
        assert_eq!(at(2.0), 0.0, "6 px at 2x is only 3 world units");
        assert_eq!(at(0.5), 6.0, "12 world units at 0.5x");
        let mut c = SnapConfig::new(4.0);
        c.screen_threshold = 24.0;
        assert_eq!(
            snap_move(moving, &target, &c).dx,
            6.0,
            "24 px at 4x is 6 world units"
        );
        assert_eq!(world(&SnapConfig::new(2.0)), Some(3.0));
    }

    fn world(c: &SnapConfig) -> Option<f64> {
        c.world_threshold()
    }

    #[test]
    fn bypass_and_bad_input_change_nothing() {
        let target = [bx(100.0, 0.0, 10.0, 10.0)];
        let moving = bx(52.0, 0.0, 46.0, 10.0);
        let off = SnapConfig {
            enabled: false,
            ..cfg()
        };
        assert_eq!(
            snap_move(moving, &target, &off),
            SnapResult::unchanged(moving)
        );
        assert_eq!(
            snap_move(moving, &target, &SnapConfig::new(0.0)).rect,
            moving
        );
        assert_eq!(
            snap_move(moving, &target, &SnapConfig::new(f64::NAN)).rect,
            moving
        );
        let nan = bx(f64::NAN, 0.0, 1.0, 1.0);
        assert!(snap_move(nan, &target, &cfg()).guides.is_empty());
        assert_eq!(
            snap_move(moving, &[], &cfg()),
            SnapResult::unchanged(moving)
        );
    }

    #[test]
    fn the_grid_runs_through_its_origin() {
        let c = SnapConfig {
            grid: Some(50.0),
            grid_origin: Point::new(43.0, 40.0),
            ..cfg()
        };
        let r = snap_move(bx(91.0, 93.0, 10.0, 10.0), &[], &c);
        assert_eq!((r.rect.min.x, r.rect.min.y), (93.0, 90.0));
        let r = snap_resize(bx(0.0, 0.0, 195.0, 138.0), Handle::SE, 4.0, &[], &c);
        assert_eq!((r.rect.max.x, r.rect.max.y), (193.0, 140.0));
    }

    #[test]
    fn grid_is_the_fallback_when_no_target_is_in_range() {
        let c = SnapConfig {
            grid: Some(24.0),
            ..cfg()
        };
        let r = snap_move(bx(50.0, 70.0, 10.0, 10.0), &[], &c);
        assert_eq!((r.dx, r.dy), (-2.0, 2.0), "left to 48, top to 72");
        assert!(r.guides.is_empty());
        // a target in range beats the grid on that axis
        let t = bx(61.0, 500.0, 10.0, 10.0);
        assert_eq!(
            snap_move(bx(50.0, 70.0, 10.0, 10.0), &[t], &c).dx,
            1.0,
            "grid alone would say -2"
        );
    }

    #[test]
    fn parent_frame_edges_and_centre_attract_children() {
        let frame = bx(0.0, 0.0, 400.0, 300.0);
        let right = snap_move(bx(350.0, 100.0, 48.0, 10.0), &[frame], &cfg());
        assert_eq!(right.rect.max.x, 400.0);
        assert_eq!(
            right.guides[0],
            guide(Axis::X, 400.0, 0.0, 300.0, SnapKind::Edge)
        );
        let mid = snap_move(bx(180.0, 130.0, 40.0, 40.0), &[frame], &cfg());
        assert_eq!((mid.rect.min.x + mid.rect.max.x) / 2.0, 200.0);
        assert!(mid
            .guides
            .iter()
            .any(|g| g.kind == SnapKind::Center && g.at == 200.0));
    }

    #[test]
    fn resize_moves_only_the_dragged_edges() {
        // target edges/centres: x 100 (left), 150 (centre), 200 (right); y likewise
        let t = [bx(100.0, 100.0, 100.0, 100.0)];
        let orig = bx(0.0, 0.0, 97.0, 96.0);
        let cases = [
            // (handle, expected rect)
            (Handle::E, bx(0.0, 0.0, 100.0, 96.0)),
            (Handle::S, bx(0.0, 0.0, 97.0, 100.0)),
            (Handle::SE, bx(0.0, 0.0, 100.0, 100.0)),
        ];
        for (h, want) in cases {
            let r = snap_resize(orig, h, 10.0, &t, &cfg());
            assert_eq!(r.rect, want, "{h:?}");
        }
        // west/north family: drag the low edges onto 100
        let low = bx(97.0, 96.0, 200.0, 200.0);
        let cases = [
            (Handle::W, bx(100.0, 96.0, 197.0, 200.0)),
            (Handle::N, bx(97.0, 100.0, 200.0, 196.0)),
            (Handle::NW, bx(100.0, 100.0, 197.0, 196.0)),
        ];
        for (h, want) in cases {
            let r = snap_resize(low, h, 10.0, &t, &cfg());
            assert_eq!(r.rect, want, "{h:?}");
        }
        // mixed corners
        let ne = snap_resize(bx(0.0, 97.0, 97.0, 200.0), Handle::NE, 10.0, &t, &cfg());
        assert_eq!(ne.rect, bx(0.0, 100.0, 100.0, 197.0));
        let sw = snap_resize(bx(97.0, 0.0, 200.0, 96.0), Handle::SW, 10.0, &t, &cfg());
        assert_eq!(sw.rect, bx(100.0, 0.0, 197.0, 100.0));
    }

    #[test]
    fn resize_snaps_the_active_edge_to_centres_and_reports_exact_guides() {
        let t = [bx(100.0, 100.0, 100.0, 40.0)]; // centre x 150
        let r = snap_resize(bx(0.0, 200.0, 147.0, 30.0), Handle::E, 10.0, &t, &cfg());
        assert_eq!(r.rect.max.x, 150.0);
        assert_eq!((r.dx, r.dy), (3.0, 0.0));
        assert_eq!(
            r.guides,
            [guide(Axis::X, 150.0, 100.0, 230.0, SnapKind::Center)]
        );
    }

    #[test]
    fn resize_never_drops_below_the_minimum_size() {
        // The left edge would snap past the right edge minus the minimum: snap dropped.
        let t = [bx(60.0, 500.0, 5.0, 5.0)];
        let raw = bx(57.0, 0.0, 10.0 + 0.0, 20.0); // x 57..67, left handle
        let r = snap_resize(raw, Handle::W, 10.0, &t, &cfg());
        assert_eq!(r.rect, raw, "60 would leave 7 < 10 wide");
        let ok = snap_resize(bx(57.0, 0.0, 40.0, 20.0), Handle::W, 10.0, &t, &cfg());
        assert_eq!(ok.rect.min.x, 60.0);
    }

    #[test]
    fn resize_with_the_body_handle_is_a_move() {
        let t = [bx(100.0, 0.0, 10.0, 10.0)];
        let b = bx(47.0, 0.0, 50.0, 10.0);
        assert_eq!(
            snap_resize(b, Handle::Body, 1.0, &t, &cfg()),
            snap_move(b, &t, &cfg())
        );
    }

    fn node<'a>(id: &'a str, parent: Option<&'a str>) -> LocalNode<'a> {
        LocalNode {
            id,
            parent,
            local: Some(bx(0.0, 0.0, 10.0, 10.0)),
        }
    }

    #[test]
    fn scope_holds_the_parent_and_siblings_minus_the_selection_and_its_descendants() {
        let nodes = [
            node("page", None),
            node("frame", Some("page")),
            node("a", Some("frame")),
            node("a1", Some("a")),
            node("b", Some("frame")),
            node("b1", Some("b")),
            node("c", Some("frame")),
            node("other", Some("page")),
        ];
        let s = snap_scope(&["a", "c"], &nodes, Some("frame"));
        let mut got: Vec<&str> = s.iter().map(String::as_str).collect();
        got.sort_unstable();
        assert_eq!(
            got,
            ["b", "frame"],
            "no self, descendants, nested cousins or other frames' children"
        );
        // selecting a parent excludes its subtree even when the subtree lists a sibling parent id
        let s = snap_scope(&["frame"], &nodes, Some("page"));
        let mut got: Vec<&str> = s.iter().map(String::as_str).collect();
        got.sort_unstable();
        assert_eq!(got, ["other", "page"]);
    }

    fn dense() -> (SceneIndex, HashSet<String>) {
        let mut items = Vec::new();
        let mut scope = HashSet::new();
        for i in 0..2500 {
            let (x, y) = ((i % 50) as f64 * 120.0, (i / 50) as f64 * 90.0);
            let id = format!("n{i}");
            scope.insert(id.clone());
            items.push(Item {
                id,
                kind: None,
                z: i,
                bounds: bx(x, y, 100.0, 70.0),
            });
        }
        (SceneIndex::new(256.0, items), scope)
    }

    #[test]
    fn the_viewport_limits_the_targets_on_a_dense_board() {
        let (index, scope) = dense();
        let view = bx(0.0, 0.0, 1000.0, 700.0);
        let t = visible_targets(&index, &view, &scope);
        assert!(!t.is_empty() && t.len() < 150, "{} targets", t.len());
        let mut some = scope.clone();
        some.remove("n0");
        assert!(
            visible_targets(&index, &view, &some).len() < t.len(),
            "scope filters"
        );
    }

    #[test]
    fn dense_board_snapping_stays_fast() {
        let (index, scope) = dense();
        let view = bx(2000.0, 1500.0, 1600.0, 900.0);
        let start = Instant::now();
        let frames = 600;
        let mut snapped = 0;
        for f in 0..frames {
            let targets = visible_targets(&index, &view, &scope);
            let moving = bx(
                2003.0 + f as f64 * 0.5,
                1503.0 + f as f64 * 0.25,
                90.0,
                60.0,
            );
            if !snap_move(moving, &targets, &cfg()).guides.is_empty() {
                snapped += 1;
            }
        }
        let per = start.elapsed().as_secs_f64() * 1000.0 / frames as f64;
        println!("dense 2500 layers: {per:.4} ms per drag frame (collect + snap), {snapped}/{frames} snapped");
        assert!(snapped > 0);
        // Loose bound for unoptimised CI builds; a release build is orders of magnitude lower.
        assert!(per < 250.0, "{per} ms per frame");
        // Worst case: no viewport culling at all, every layer a target.
        let all: Vec<Aabb> = (0..2500)
            .map(|i| bx((i % 50) as f64 * 120.0, (i / 50) as f64 * 90.0, 100.0, 70.0))
            .collect();
        let start = Instant::now();
        for _ in 0..100 {
            snap_move(bx(2003.0, 1503.0, 90.0, 60.0), &all, &cfg());
        }
        println!(
            "dense 2500 layers, unculled: {:.4} ms per snap",
            start.elapsed().as_secs_f64() * 10.0
        );
    }
}
