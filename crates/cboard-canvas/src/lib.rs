//! Camera, culling and hit testing for the canvas. Geometry comes from scene meta
//! `x`, `y`, `w`, `h` in world pixels (ADR 0004). Rendering and hit testing both query the grid
//! index by viewport or probe box, so work is bounded by what is on screen.

use cboard_core::scene::SceneNodeKind;

pub mod columns;
pub mod design;
pub mod flags;
pub mod ink;
pub mod measure;
pub mod pointer;
pub mod snap;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::HashMap;

pub const MIN_ZOOM: f64 = 0.1;
pub const MAX_ZOOM: f64 = 8.0;

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Point {
    pub x: f64,
    pub y: f64,
}

impl Point {
    pub const fn new(x: f64, y: f64) -> Self {
        Self { x, y }
    }
}

/// An axis-aligned box; `min` <= `max` on both axes.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Aabb {
    pub min: Point,
    pub max: Point,
}

impl Aabb {
    /// From two corners in any order.
    pub fn from_corners(a: Point, b: Point) -> Self {
        Self {
            min: Point::new(a.x.min(b.x), a.y.min(b.y)),
            max: Point::new(a.x.max(b.x), a.y.max(b.y)),
        }
    }

    /// From an origin and a size; a negative size extends left or up.
    pub fn from_xywh(x: f64, y: f64, w: f64, h: f64) -> Self {
        Self::from_corners(Point::new(x, y), Point::new(x + w, y + h))
    }

    pub fn width(&self) -> f64 {
        self.max.x - self.min.x
    }

    pub fn height(&self) -> f64 {
        self.max.y - self.min.y
    }

    /// Closed intersection: boxes that touch on an edge intersect.
    pub fn intersects(&self, o: &Aabb) -> bool {
        self.min.x <= o.max.x
            && o.min.x <= self.max.x
            && self.min.y <= o.max.y
            && o.min.y <= self.max.y
    }

    pub fn contains(&self, p: Point) -> bool {
        (self.min.x..=self.max.x).contains(&p.x) && (self.min.y..=self.max.y).contains(&p.y)
    }

    pub fn inflate(&self, by: f64) -> Self {
        Self {
            min: Point::new(self.min.x - by, self.min.y - by),
            max: Point::new(self.max.x + by, self.max.y + by),
        }
    }

    /// Whether `self` covers all of `o`.
    pub fn covers(&self, o: &Aabb) -> bool {
        self.contains(o.min) && self.contains(o.max)
    }
}

/// World-to-screen transform: `screen = (world - origin) * zoom`.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Camera {
    /// The world point shown at the screen's top-left corner.
    pub origin: Point,
    zoom: f64,
}

impl Default for Camera {
    fn default() -> Self {
        Self {
            origin: Point::new(0.0, 0.0),
            zoom: 1.0,
        }
    }
}

impl Camera {
    pub fn new(origin: Point, zoom: f64) -> Self {
        Self {
            origin,
            zoom: clamp_zoom(zoom),
        }
    }

    pub fn zoom(&self) -> f64 {
        self.zoom
    }

    pub fn screen_to_world(&self, s: Point) -> Point {
        Point::new(
            s.x / self.zoom + self.origin.x,
            s.y / self.zoom + self.origin.y,
        )
    }

    pub fn world_to_screen(&self, w: Point) -> Point {
        Point::new(
            (w.x - self.origin.x) * self.zoom,
            (w.y - self.origin.y) * self.zoom,
        )
    }

    /// Moves the view by a screen-space drag (content follows the pointer).
    pub fn pan_by(&mut self, dx: f64, dy: f64) {
        self.origin.x -= dx / self.zoom;
        self.origin.y -= dy / self.zoom;
    }

    /// Multiplies the zoom by `factor` (clamped) keeping the world point under `anchor` fixed.
    pub fn zoom_at(&mut self, anchor: Point, factor: f64) {
        if !factor.is_finite() || factor <= 0.0 {
            return;
        }
        let before = self.screen_to_world(anchor);
        self.zoom = clamp_zoom(self.zoom * factor);
        self.origin = Point::new(
            before.x - anchor.x / self.zoom,
            before.y - anchor.y / self.zoom,
        );
    }

    /// The world box visible on a `width` x `height` screen.
    pub fn viewport(&self, width: f64, height: f64) -> Aabb {
        Aabb::from_corners(self.origin, self.screen_to_world(Point::new(width, height)))
    }
}

fn clamp_zoom(z: f64) -> f64 {
    if z.is_finite() {
        z.clamp(MIN_ZOOM, MAX_ZOOM)
    } else {
        1.0
    }
}

/// World bounds of a scene node from its meta (`x`, `y`, `w`, `h`, finite numbers, size >= 0).
/// Nodes without all four have no place on the canvas.
pub fn bounds_from_meta(meta: &Value) -> Option<Aabb> {
    let num = |k: &str| {
        meta.get(k)
            .and_then(Value::as_f64)
            .filter(|v| v.is_finite())
    };
    let (x, y, w, h) = (num("x")?, num("y")?, num("w")?, num("h")?);
    (w >= 0.0 && h >= 0.0).then(|| Aabb::from_xywh(x, y, w, h))
}

/// One drawable node. `z` orders drawing (higher is on top).
#[derive(Debug, Clone, PartialEq)]
pub struct Item {
    pub id: String,
    pub kind: Option<SceneNodeKind>,
    pub z: i64,
    pub bounds: Aabb,
}

/// Items larger than this many grid cells skip the grid and are always tested.
const MAX_CELLS_PER_ITEM: i64 = 64;

/// A uniform-grid spatial index over [`Item`]s.
#[derive(Debug, Clone)]
pub struct SceneIndex {
    cell: f64,
    items: Vec<Item>,
    grid: HashMap<(i64, i64), Vec<usize>>,
    oversized: Vec<usize>,
}

impl SceneIndex {
    /// `cell` is the grid cell size in world pixels (> 0).
    pub fn new(cell: f64, items: Vec<Item>) -> Self {
        let cell = if cell.is_finite() && cell > 0.0 {
            cell
        } else {
            256.0
        };
        let mut idx = Self {
            cell,
            items: Vec::new(),
            grid: HashMap::new(),
            oversized: Vec::new(),
        };
        for item in items {
            idx.insert(item);
        }
        idx
    }

    pub fn len(&self) -> usize {
        self.items.len()
    }

    pub fn is_empty(&self) -> bool {
        self.items.is_empty()
    }

    pub fn get(&self, id: &str) -> Option<&Item> {
        self.items.iter().find(|i| i.id == id)
    }

    fn cells(&self, b: &Aabb) -> (i64, i64, i64, i64) {
        let c = |v: f64| (v / self.cell).floor() as i64;
        (c(b.min.x), c(b.min.y), c(b.max.x), c(b.max.y))
    }

    /// Number of cells a cell range covers. Computed in i128 and saturated: scene meta is
    /// untrusted, and huge bounds saturate the cell coordinates to the i64 limits.
    fn span(x0: i64, y0: i64, x1: i64, y1: i64) -> i64 {
        let w = i128::from(x1) - i128::from(x0) + 1;
        let h = i128::from(y1) - i128::from(y0) + 1;
        w.saturating_mul(h).clamp(0, i128::from(i64::MAX)) as i64
    }

    pub fn insert(&mut self, item: Item) {
        let i = self.items.len();
        let (x0, y0, x1, y1) = self.cells(&item.bounds);
        let span = Self::span(x0, y0, x1, y1);
        if !(1..=MAX_CELLS_PER_ITEM).contains(&span) {
            self.oversized.push(i);
        } else {
            for cx in x0..=x1 {
                for cy in y0..=y1 {
                    self.grid.entry((cx, cy)).or_default().push(i);
                }
            }
        }
        self.items.push(item);
    }

    /// Items intersecting `area`, unordered and without duplicates.
    fn query(&self, area: &Aabb) -> Vec<usize> {
        let (x0, y0, x1, y1) = self.cells(area);
        let span = Self::span(x0, y0, x1, y1);
        let mut seen = vec![false; self.items.len()];
        let mut out = Vec::new();
        let mut take = |i: usize, out: &mut Vec<usize>| {
            if !seen[i] && self.items[i].bounds.intersects(area) {
                seen[i] = true;
                out.push(i);
            }
        };
        // A huge area (zoomed far out) is cheaper to answer with a scan than cell by cell.
        if span == 0 || span > self.grid.len() as i64 {
            for i in 0..self.items.len() {
                take(i, &mut out);
            }
            return out;
        }
        for cx in x0..=x1 {
            for cy in y0..=y1 {
                for &i in self.grid.get(&(cx, cy)).into_iter().flatten() {
                    take(i, &mut out);
                }
            }
        }
        for &i in &self.oversized {
            take(i, &mut out);
        }
        out
    }

    /// Items intersecting `viewport`, in draw order (lowest `z` first).
    pub fn visible(&self, viewport: &Aabb) -> Vec<&Item> {
        // Ties in `z` keep insertion order, so drawing does not depend on grid traversal.
        let mut v = self.query(viewport);
        v.sort_by_key(|&i| (self.items[i].z, i));
        v.into_iter().map(|i| &self.items[i]).collect()
    }

    /// The topmost item (highest `z`) within `tolerance` world pixels of `p`.
    pub fn hit_test(&self, p: Point, tolerance: f64) -> Option<&Item> {
        let t = tolerance.max(0.0);
        let probe = Aabb::from_corners(p, p).inflate(t);
        // Ties in `z` go to the item inserted last, which is also the one drawn on top.
        self.query(&probe)
            .into_iter()
            .filter(|&i| self.items[i].bounds.inflate(t).contains(p))
            .max_by_key(|&i| (self.items[i].z, i))
            .map(|i| &self.items[i])
    }
}

/// Vertical gap between notebook pages, in world px.
pub const PAGE_GAP: f64 = 32.0;
/// Line spacing of a `ruled` page and cell size of a `grid` page, in world px.
pub const RULE_SPACING: f64 = 32.0;
pub const GRID_SPACING: f64 = 24.0;
/// Top margin of a `ruled` page before its first line.
pub const RULE_TOP: f64 = 96.0;

/// World boxes of a notebook's pages from their `(w, h)` sizes in order: stacked at `x = 0` with
/// [`PAGE_GAP`] between them. Page y comes from this layout, never from storage. A size that is
/// not finite and positive counts as zero.
pub fn layout_pages(sizes: &[(f64, f64)]) -> Vec<Aabb> {
    let clean = |v: f64| if v.is_finite() && v > 0.0 { v } else { 0.0 };
    let mut y = 0.0;
    sizes
        .iter()
        .map(|&(w, h)| {
            let b = Aabb::from_xywh(0.0, y, clean(w), clean(h));
            y += clean(h) + PAGE_GAP;
            b
        })
        .collect()
}

/// Background lines (world segments) of a page `template` (`ruled` or `grid`; anything else has
/// none), limited to the part of `page` inside `view` so drawing stays bounded by the screen.
pub fn template_lines(template: &str, page: &Aabb, view: &Aabb) -> Vec<(Point, Point)> {
    if !page.intersects(view) {
        return Vec::new();
    }
    let clip = Aabb::from_corners(
        Point::new(page.min.x.max(view.min.x), page.min.y.max(view.min.y)),
        Point::new(page.max.x.min(view.max.x), page.max.y.min(view.max.y)),
    );
    // Positions on the grid anchored at `origin` with `step`, within [lo, hi].
    let steps = |origin: f64, step: f64, lo: f64, hi: f64| {
        let first = ((lo - origin) / step).ceil().max(1.0);
        let last = ((hi - origin) / step).floor();
        let mut out = Vec::new();
        let mut k = first;
        while k <= last {
            out.push(origin + k * step);
            k += 1.0;
        }
        out
    };
    let horizontal = |ys: Vec<f64>| -> Vec<(Point, Point)> {
        ys.into_iter()
            .map(|y| (Point::new(clip.min.x, y), Point::new(clip.max.x, y)))
            .collect()
    };
    match template {
        "ruled" => horizontal(steps(
            page.min.y + RULE_TOP - RULE_SPACING,
            RULE_SPACING,
            clip.min.y,
            clip.max.y.min(page.max.y - RULE_SPACING / 2.0),
        )),
        // Lines on the page edge are left out: the page border already draws there.
        "grid" => {
            let mut lines = horizontal(steps(
                page.min.y,
                GRID_SPACING,
                clip.min.y,
                clip.max.y.min(page.max.y - 0.5),
            ));
            lines.extend(
                steps(
                    page.min.x,
                    GRID_SPACING,
                    clip.min.x,
                    clip.max.x.min(page.max.x - 0.5),
                )
                .into_iter()
                .map(|x| (Point::new(x, clip.min.y), Point::new(x, clip.max.y))),
            );
            lines
        }
        _ => Vec::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn pages_stack_with_a_gap() {
        assert!(layout_pages(&[]).is_empty());
        assert_eq!(
            layout_pages(&[(816.0, 1056.0)]),
            [Aabb::from_xywh(0.0, 0.0, 816.0, 1056.0)]
        );
        let pages = layout_pages(&[(816.0, 1056.0), (816.0, 1500.0), (600.0, 400.0)]);
        assert_eq!(pages[1], Aabb::from_xywh(0.0, 1088.0, 816.0, 1500.0));
        assert_eq!(pages[2], Aabb::from_xywh(0.0, 2620.0, 600.0, 400.0));
        let bad = layout_pages(&[(f64::NAN, -5.0), (816.0, 100.0)]);
        assert_eq!(bad[0], Aabb::from_xywh(0.0, 0.0, 0.0, 0.0));
        assert_eq!(bad[1].min.y, PAGE_GAP, "a bad size takes no height");
    }

    #[test]
    fn template_lines_are_culled_to_the_view() {
        let page = Aabb::from_xywh(0.0, 1088.0, 816.0, 1056.0);
        let all = Aabb::from_xywh(-1e4, -1e4, 2e4, 2e4);
        assert!(template_lines("blank", &page, &all).is_empty());
        assert!(template_lines("doc", &page, &all).is_empty());
        let ruled = template_lines("ruled", &page, &all);
        assert_eq!(
            ruled[0].0.y,
            1088.0 + RULE_TOP,
            "first rule below the top margin"
        );
        assert!(ruled
            .windows(2)
            .all(|w| (w[1].0.y - w[0].0.y - RULE_SPACING).abs() < 1e-9));
        assert!(ruled
            .iter()
            .all(|(a, b)| a.x == 0.0 && b.x == 816.0 && b.y < page.max.y));
        let grid = template_lines("grid", &page, &all);
        let h = grid.iter().filter(|(a, b)| a.y == b.y).count();
        let v = grid.len() - h;
        assert_eq!(h, 43, "1056 / 24 = 44 cells, 43 inner lines");
        assert_eq!(v, 33, "816 / 24 = 34 cells, 33 inner lines");
        // Only the visible part: a 100 px band on screen gives a handful of lines, clipped in x.
        let view = Aabb::from_xywh(100.0, 1500.0, 200.0, 100.0);
        let some = template_lines("ruled", &page, &view);
        assert!(!some.is_empty() && some.len() <= 4);
        assert!(some.iter().all(|(a, b)| a.x == 100.0 && b.x == 300.0));
        assert!(template_lines("grid", &page, &Aabb::from_xywh(0.0, 0.0, 10.0, 10.0)).is_empty());
    }

    fn item(id: &str, z: i64, x: f64, y: f64, w: f64, h: f64) -> Item {
        Item {
            id: id.into(),
            kind: Some(SceneNodeKind::Frame),
            z,
            bounds: Aabb::from_xywh(x, y, w, h),
        }
    }

    fn close(a: Point, b: Point) -> bool {
        (a.x - b.x).abs() < 1e-9 && (a.y - b.y).abs() < 1e-9
    }

    #[test]
    fn screen_world_round_trip() {
        for cam in [
            Camera::default(),
            Camera::new(Point::new(-120.5, 33.25), 0.37),
            Camera::new(Point::new(1e6, -1e6), 7.9),
        ] {
            for p in [
                Point::new(0.0, 0.0),
                Point::new(13.5, -7.0),
                Point::new(800.0, 600.0),
            ] {
                assert!(close(cam.world_to_screen(cam.screen_to_world(p)), p));
                assert!(close(cam.screen_to_world(cam.world_to_screen(p)), p));
            }
        }
    }

    #[test]
    fn pan_moves_content_with_the_pointer() {
        let mut cam = Camera::new(Point::new(0.0, 0.0), 2.0);
        let w = Point::new(10.0, 10.0);
        let before = cam.world_to_screen(w);
        cam.pan_by(30.0, -8.0);
        let after = cam.world_to_screen(w);
        assert!(close(after, Point::new(before.x + 30.0, before.y - 8.0)));
    }

    #[test]
    fn zoom_is_clamped_and_keeps_the_anchor() {
        let mut cam = Camera::default();
        let anchor = Point::new(200.0, 150.0);
        let w = cam.screen_to_world(anchor);
        cam.zoom_at(anchor, 1000.0);
        assert_eq!(cam.zoom(), MAX_ZOOM);
        assert!(close(cam.screen_to_world(anchor), w), "anchor stays put");
        cam.zoom_at(anchor, 1e-9);
        assert_eq!(cam.zoom(), MIN_ZOOM);
        assert!(close(cam.screen_to_world(anchor), w));
        cam.zoom_at(anchor, f64::NAN);
        cam.zoom_at(anchor, -2.0);
        assert_eq!(cam.zoom(), MIN_ZOOM, "bad factors are ignored");
        assert_eq!(Camera::new(Point::new(0.0, 0.0), 50.0).zoom(), MAX_ZOOM);
        assert_eq!(Camera::new(Point::new(0.0, 0.0), f64::INFINITY).zoom(), 1.0);
    }

    #[test]
    fn viewport_matches_screen_corners() {
        let cam = Camera::new(Point::new(100.0, 50.0), 2.0);
        let v = cam.viewport(800.0, 600.0);
        assert_eq!(v, Aabb::from_xywh(100.0, 50.0, 400.0, 300.0));
    }

    #[test]
    fn culling_at_the_edges() {
        let idx = SceneIndex::new(
            100.0,
            vec![
                item("inside", 0, 10.0, 10.0, 20.0, 20.0),
                item("touch-right", 1, 100.0, 0.0, 10.0, 10.0),
                item("past-right", 2, 100.01, 0.0, 10.0, 10.0),
                item("touch-top", 3, 50.0, -10.0, 10.0, 10.0),
                item("past-bottom", 4, 0.0, 100.5, 5.0, 5.0),
                item("straddles", 5, -50.0, -50.0, 60.0, 60.0),
            ],
        );
        let view = Aabb::from_xywh(0.0, 0.0, 100.0, 100.0);
        let ids: Vec<&str> = idx.visible(&view).iter().map(|i| i.id.as_str()).collect();
        assert_eq!(ids, ["inside", "touch-right", "touch-top", "straddles"]);
    }

    #[test]
    fn huge_and_far_items_are_found() {
        let idx = SceneIndex::new(
            10.0,
            vec![
                item("giant", 0, -1e5, -1e5, 2e5, 2e5),
                item("far", 1, 1e7, 1e7, 1.0, 1.0),
            ],
        );
        let ids =
            |v: &Aabb| -> Vec<String> { idx.visible(v).iter().map(|i| i.id.clone()).collect() };
        assert_eq!(ids(&Aabb::from_xywh(0.0, 0.0, 5.0, 5.0)), ["giant"]);
        assert_eq!(ids(&Aabb::from_xywh(1e7, 1e7, 2.0, 2.0)), ["far"]);
        assert_eq!(
            ids(&Aabb::from_xywh(-1e8, -1e8, 2e8, 2e8)),
            ["giant", "far"],
            "zoomed out"
        );
    }

    #[test]
    fn visible_is_in_z_order_without_duplicates() {
        let idx = SceneIndex::new(
            10.0,
            vec![
                item("top", 9, 0.0, 0.0, 50.0, 50.0),
                item("bottom", 1, 0.0, 0.0, 50.0, 50.0),
                item("mid", 5, 5.0, 5.0, 50.0, 50.0),
            ],
        );
        let ids: Vec<&str> = idx
            .visible(&Aabb::from_xywh(0.0, 0.0, 100.0, 100.0))
            .iter()
            .map(|i| i.id.as_str())
            .collect();
        assert_eq!(ids, ["bottom", "mid", "top"]);
    }

    #[test]
    fn hit_test_returns_the_topmost() {
        let idx = SceneIndex::new(
            32.0,
            vec![
                item("back", 0, 0.0, 0.0, 100.0, 100.0),
                item("front", 2, 40.0, 40.0, 20.0, 20.0),
                item("middle", 1, 30.0, 30.0, 40.0, 40.0),
            ],
        );
        let hit = |x, y, t| idx.hit_test(Point::new(x, y), t).map(|i| i.id.clone());
        assert_eq!(hit(50.0, 50.0, 0.0).as_deref(), Some("front"));
        assert_eq!(hit(35.0, 35.0, 0.0).as_deref(), Some("middle"));
        assert_eq!(hit(5.0, 5.0, 0.0).as_deref(), Some("back"));
        assert_eq!(hit(-3.0, 50.0, 0.0), None);
        assert_eq!(hit(-3.0, 50.0, 4.0).as_deref(), Some("back"), "tolerance");
        assert_eq!(
            hit(37.0, 50.0, 4.0).as_deref(),
            Some("front"),
            "tolerance favours the top"
        );
    }

    #[test]
    fn bounds_come_from_meta() {
        assert_eq!(
            bounds_from_meta(&json!({"x": 1, "y": 2.5, "w": 10, "h": 4, "title": "t"})),
            Some(Aabb::from_xywh(1.0, 2.5, 10.0, 4.0))
        );
        assert_eq!(bounds_from_meta(&json!({"x": 1, "y": 2, "w": 10})), None);
        assert_eq!(
            bounds_from_meta(&json!({"x": "1", "y": 2, "w": 1, "h": 1})),
            None
        );
        assert_eq!(
            bounds_from_meta(&json!({"x": 0, "y": 0, "w": -1, "h": 1})),
            None
        );
        assert_eq!(bounds_from_meta(&json!(null)), None);
    }

    #[test]
    fn huge_bounds_neither_overflow_nor_hang() {
        let idx = SceneIndex::new(
            32.0,
            vec![
                item("huge", 0, -1e300, -1e300, 2e300, 2e300),
                item("small", 1, 0.0, 0.0, 10.0, 10.0),
            ],
        );
        let ids =
            |a: Aabb| -> Vec<String> { idx.visible(&a).iter().map(|i| i.id.clone()).collect() };
        assert_eq!(
            ids(Aabb::from_xywh(0.0, 0.0, 100.0, 100.0)),
            ["huge", "small"]
        );
        assert_eq!(
            ids(Aabb::from_xywh(-1e300, -1e300, 2e300, 2e300)),
            ["huge", "small"]
        );
        let far = idx
            .hit_test(Point::new(1e299, 1e299), 0.0)
            .map(|i| i.id.clone());
        assert_eq!(far.as_deref(), Some("huge"));
    }

    #[test]
    fn equal_z_ties_go_to_the_last_inserted() {
        let idx = SceneIndex::new(
            32.0,
            vec![
                item("first", 1, 0.0, 0.0, 50.0, 50.0),
                item("second", 1, 0.0, 0.0, 50.0, 50.0),
                item("third", 1, 0.0, 0.0, 50.0, 50.0),
            ],
        );
        let hit = idx
            .hit_test(Point::new(10.0, 10.0), 0.0)
            .map(|i| i.id.clone());
        assert_eq!(hit.as_deref(), Some("third"));
        let order: Vec<&str> = idx
            .visible(&Aabb::from_xywh(0.0, 0.0, 50.0, 50.0))
            .iter()
            .map(|i| i.id.as_str())
            .collect();
        assert_eq!(order, ["first", "second", "third"]);
    }
}
