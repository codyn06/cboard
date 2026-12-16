//! Design-surface geometry (#286): resize handles, drag and resize math, and frame-local to world
//! transforms. Children of a `Frame` store `x`/`y` relative to the frame's origin; children of
//! the root design canvas store world coordinates.

use crate::{Aabb, Point};
use std::collections::HashMap;

/// A resize handle on a node's box, or its body (drag to move).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Handle {
    N,
    NE,
    E,
    SE,
    S,
    SW,
    W,
    NW,
    Body,
}

/// The eight resize handles, corners first so they win where a corner and an edge overlap.
pub const HANDLES: [Handle; 8] = [
    Handle::NW,
    Handle::NE,
    Handle::SE,
    Handle::SW,
    Handle::N,
    Handle::E,
    Handle::S,
    Handle::W,
];

impl Handle {
    /// Which edges this handle moves: (left, top, right, bottom).
    pub(crate) fn edges(self) -> (bool, bool, bool, bool) {
        use Handle::*;
        (
            matches!(self, W | NW | SW),
            matches!(self, N | NE | NW),
            matches!(self, E | NE | SE),
            matches!(self, S | SE | SW),
        )
    }

    fn is_corner(self) -> bool {
        matches!(self, Handle::NE | Handle::SE | Handle::SW | Handle::NW)
    }
}

/// Centre of `h` on box `b` (`Body` is the box centre).
pub fn handle_point(b: &Aabb, h: Handle) -> Point {
    let (cx, cy) = ((b.min.x + b.max.x) / 2.0, (b.min.y + b.max.y) / 2.0);
    let (l, t, r, bo) = h.edges();
    let x = if l {
        b.min.x
    } else if r {
        b.max.x
    } else {
        cx
    };
    let y = if t {
        b.min.y
    } else if bo {
        b.max.y
    } else {
        cy
    };
    Point::new(x, y)
}

/// The handle within `radius` (world px, per axis) of `p`, else `Body` when `p` is inside `b`.
/// Handles win over the body so a small box can still be resized.
pub fn handle_at(b: &Aabb, p: Point, radius: f64) -> Option<Handle> {
    let r = if radius.is_finite() {
        radius.max(0.0)
    } else {
        0.0
    };
    HANDLES
        .into_iter()
        .find(|&h| {
            let c = handle_point(b, h);
            (p.x - c.x).abs() <= r && (p.y - c.y).abs() <= r
        })
        .or_else(|| b.contains(p).then_some(Handle::Body))
}

/// `orig` dragged by `(dx, dy)` world px on handle `h`. The opposite edge stays put and the
/// size never drops below `min` (the box does not flip past its anchor). `keep_aspect` keeps
/// the width:height ratio on corner handles. `Body` moves the box. Non-finite deltas change
/// nothing.
pub fn resize(orig: Aabb, h: Handle, dx: f64, dy: f64, min: f64, keep_aspect: bool) -> Aabb {
    if !dx.is_finite() || !dy.is_finite() {
        return orig;
    }
    let min = if min.is_finite() && min > 0.0 {
        min
    } else {
        1.0
    };
    if h == Handle::Body {
        return Aabb::from_xywh(
            orig.min.x + dx,
            orig.min.y + dy,
            orig.width(),
            orig.height(),
        );
    }
    let (l, t, r, b) = h.edges();
    let (mut x0, mut y0, mut x1, mut y1) = (orig.min.x, orig.min.y, orig.max.x, orig.max.y);
    if l {
        x0 = (x0 + dx).min(x1 - min);
    }
    if r {
        x1 = (x1 + dx).max(x0 + min);
    }
    if t {
        y0 = (y0 + dy).min(y1 - min);
    }
    if b {
        y1 = (y1 + dy).max(y0 + min);
    }
    let (w0, h0) = (orig.width(), orig.height());
    if keep_aspect && h.is_corner() && w0 > 0.0 && h0 > 0.0 {
        let s = ((x1 - x0) / w0)
            .max((y1 - y0) / h0)
            .max(min / w0)
            .max(min / h0);
        let (w, hh) = (w0 * s, h0 * s);
        // Grow away from the anchor corner (the one opposite the handle).
        if l {
            x0 = orig.max.x - w;
            x1 = orig.max.x;
        } else {
            x0 = orig.min.x;
            x1 = orig.min.x + w;
        }
        if t {
            y0 = orig.max.y - hh;
            y1 = orig.max.y;
        } else {
            y0 = orig.min.y;
            y1 = orig.min.y + hh;
        }
    }
    Aabb::from_corners(Point::new(x0, y0), Point::new(x1, y1))
}

/// A box in its parent's coordinates, placed in the world given the parent's world origin.
pub fn to_world(local: Aabb, parent_origin: Point) -> Aabb {
    Aabb::from_xywh(
        local.min.x + parent_origin.x,
        local.min.y + parent_origin.y,
        local.width(),
        local.height(),
    )
}

/// The inverse of [`to_world`].
pub fn to_local(world: Aabb, parent_origin: Point) -> Aabb {
    Aabb::from_xywh(
        world.min.x - parent_origin.x,
        world.min.y - parent_origin.y,
        world.width(),
        world.height(),
    )
}

/// One node for [`world_boxes`]: its parent and its box in the parent's coordinates (`None` when
/// its meta has no valid box).
#[derive(Debug, Clone, PartialEq)]
pub struct LocalNode<'a> {
    pub id: &'a str,
    pub parent: Option<&'a str>,
    pub local: Option<Aabb>,
}

/// World boxes of nodes under `root` (whose children use world coordinates). A node gets a world
/// box when it has a local box and its parent is `root` or has a world box itself; descendants of
/// a node without one (or of a missing parent, or in a parent cycle) get none. Input order does
/// not matter.
pub fn world_boxes<'a>(root: &str, nodes: &[LocalNode<'a>]) -> HashMap<&'a str, Aabb> {
    let mut out: HashMap<&'a str, Aabb> = HashMap::new();
    let mut pending: Vec<&LocalNode<'a>> = nodes.iter().filter(|n| n.local.is_some()).collect();
    // Each pass places every node whose parent is placed; stops when a pass places nothing.
    loop {
        let before = pending.len();
        pending.retain(|n| {
            let origin = match n.parent {
                Some(p) if p == root => Point::new(0.0, 0.0),
                Some(p) => match out.get(p) {
                    Some(b) => b.min,
                    None => return true,
                },
                None => return true,
            };
            if let Some(l) = n.local {
                out.insert(n.id, to_world(l, origin));
            }
            false
        });
        if pending.len() == before {
            return out;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bx(x: f64, y: f64, w: f64, h: f64) -> Aabb {
        Aabb::from_xywh(x, y, w, h)
    }

    #[test]
    fn handles_are_hit_before_the_body() {
        let b = bx(0.0, 0.0, 100.0, 50.0);
        let at = |x, y| handle_at(&b, Point::new(x, y), 4.0);
        assert_eq!(at(0.0, 0.0), Some(Handle::NW));
        assert_eq!(at(103.0, -3.0), Some(Handle::NE));
        assert_eq!(at(100.0, 50.0), Some(Handle::SE));
        assert_eq!(at(1.0, 49.0), Some(Handle::SW));
        assert_eq!(at(50.0, 0.0), Some(Handle::N));
        assert_eq!(at(100.0, 25.0), Some(Handle::E));
        assert_eq!(at(50.0, 52.0), Some(Handle::S));
        assert_eq!(at(-2.0, 25.0), Some(Handle::W));
        assert_eq!(at(30.0, 20.0), Some(Handle::Body));
        assert_eq!(at(120.0, 20.0), None);
        assert_eq!(at(105.0, 25.0), None, "just outside the handle");
        // A box smaller than the handles: the corner still wins over the body.
        let tiny = bx(0.0, 0.0, 4.0, 4.0);
        assert_eq!(
            handle_at(&tiny, Point::new(2.0, 2.0), 4.0),
            Some(Handle::NW)
        );
        assert_eq!(
            handle_at(&b, Point::new(30.0, 20.0), f64::NAN),
            Some(Handle::Body)
        );
    }

    #[test]
    fn each_handle_moves_its_edges() {
        let o = bx(10.0, 10.0, 100.0, 50.0);
        let r = |h| resize(o, h, 5.0, 7.0, 1.0, false);
        assert_eq!(r(Handle::N), bx(10.0, 17.0, 100.0, 43.0));
        assert_eq!(r(Handle::S), bx(10.0, 10.0, 100.0, 57.0));
        assert_eq!(r(Handle::E), bx(10.0, 10.0, 105.0, 50.0));
        assert_eq!(r(Handle::W), bx(15.0, 10.0, 95.0, 50.0));
        assert_eq!(r(Handle::NE), bx(10.0, 17.0, 105.0, 43.0));
        assert_eq!(r(Handle::SE), bx(10.0, 10.0, 105.0, 57.0));
        assert_eq!(r(Handle::SW), bx(15.0, 10.0, 95.0, 57.0));
        assert_eq!(r(Handle::NW), bx(15.0, 17.0, 95.0, 43.0));
        assert_eq!(r(Handle::Body), bx(15.0, 17.0, 100.0, 50.0));
        assert_eq!(resize(o, Handle::SE, f64::NAN, 1.0, 1.0, false), o);
    }

    #[test]
    fn resize_clamps_at_min_without_flipping() {
        let o = bx(0.0, 0.0, 100.0, 50.0);
        assert_eq!(
            resize(o, Handle::E, -500.0, 0.0, 8.0, false),
            bx(0.0, 0.0, 8.0, 50.0)
        );
        assert_eq!(
            resize(o, Handle::W, 500.0, 0.0, 8.0, false),
            bx(92.0, 0.0, 8.0, 50.0),
            "the right edge stays"
        );
        assert_eq!(
            resize(o, Handle::NW, 500.0, 500.0, 8.0, false),
            bx(92.0, 42.0, 8.0, 8.0)
        );
        assert_eq!(
            resize(o, Handle::S, 0.0, -1.0, -3.0, false),
            bx(0.0, 0.0, 100.0, 49.0),
            "a bad min falls back to 1"
        );
    }

    #[test]
    fn aspect_lock_on_corners() {
        let o = bx(0.0, 0.0, 100.0, 50.0);
        // SE: the larger relative change wins and the ratio stays 2:1.
        assert_eq!(
            resize(o, Handle::SE, 100.0, 0.0, 1.0, true),
            bx(0.0, 0.0, 200.0, 100.0)
        );
        // NW: anchored at the bottom-right corner.
        assert_eq!(
            resize(o, Handle::NW, 0.0, -50.0, 1.0, true),
            bx(-100.0, -50.0, 200.0, 100.0)
        );
        // Past the anchor: clamped to min on the short side, ratio kept.
        assert_eq!(
            resize(o, Handle::SE, -500.0, -500.0, 10.0, true),
            bx(0.0, 0.0, 20.0, 10.0)
        );
        // Edge handles ignore the lock.
        assert_eq!(
            resize(o, Handle::E, 10.0, 0.0, 1.0, true),
            bx(0.0, 0.0, 110.0, 50.0)
        );
    }

    #[test]
    fn local_world_round_trip() {
        let l = bx(5.0, 6.0, 10.0, 20.0);
        for origin in [
            Point::new(0.0, 0.0),
            Point::new(100.0, -40.0),
            Point::new(-1e6, 3.5),
        ] {
            assert_eq!(to_local(to_world(l, origin), origin), l);
        }
        assert_eq!(
            to_world(l, Point::new(100.0, 200.0)),
            bx(105.0, 206.0, 10.0, 20.0)
        );
    }

    #[test]
    fn world_boxes_nest_and_skip_unplaced() {
        let n = |id, parent, local| LocalNode {
            id,
            parent: Some(parent),
            local,
        };
        // Children listed before parents on purpose: order must not matter.
        let nodes = [
            n("d3", "d2", Some(bx(1.0, 1.0, 1.0, 1.0))),
            n("d2", "d1", Some(bx(10.0, 10.0, 50.0, 50.0))),
            n("d1", "root", Some(bx(100.0, 200.0, 300.0, 300.0))),
            n("bad", "root", None),
            n("orphan", "bad", Some(bx(0.0, 0.0, 5.0, 5.0))),
            n("lost", "nowhere", Some(bx(0.0, 0.0, 5.0, 5.0))),
            n("c1", "c2", Some(bx(0.0, 0.0, 5.0, 5.0))),
            n("c2", "c1", Some(bx(0.0, 0.0, 5.0, 5.0))),
        ];
        let w = world_boxes("root", &nodes);
        assert_eq!(w["d1"], bx(100.0, 200.0, 300.0, 300.0), "depth 0");
        assert_eq!(w["d2"], bx(110.0, 210.0, 50.0, 50.0), "depth 1");
        assert_eq!(w["d3"], bx(111.0, 211.0, 1.0, 1.0), "depth 2");
        for id in ["bad", "orphan", "lost", "c1", "c2"] {
            assert!(!w.contains_key(id), "{id}");
        }
        assert_eq!(
            to_local(w["d3"], w["d2"].min),
            bx(1.0, 1.0, 1.0, 1.0),
            "back to local"
        );
    }
}
