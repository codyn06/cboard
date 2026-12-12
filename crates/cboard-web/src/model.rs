//! What the shell does with scene data, free of the DOM: response parsing, the drawable index,
//! the fetch window around the viewport, and the ops for creating and moving rectangles.

use cboard_canvas::{bounds_from_meta, Aabb, Item, SceneIndex};
use cboard_core::scene::SceneNodeKind;
use serde::Deserialize;
use serde_json::{json, Value};

/// Grid cell of the client index, in world pixels.
pub const CELL: f64 = 256.0;
/// A dropped shape drawn at its new place until a fetch shows it there. Without it the shape
/// snapped back to where it started for one round trip after pointer-up (the index still held
/// the old bounds). `after` is the first fetch started after the move was accepted; when it (or a
/// later one) completes, the index is the truth again. A refused move clears it at once.
#[derive(Debug, Clone, PartialEq)]
pub struct Settling {
    pub id: String,
    pub bounds: Aabb,
    pub after: Option<u64>,
}

impl Settling {
    /// Whether a completed fetch numbered `seq` ends the hold.
    pub fn done(&self, seq: u64) -> bool {
        self.after.is_some_and(|a| seq >= a)
    }
}

/// Size of a rectangle created by a click (no drag), in world pixels.
pub const DEFAULT_RECT: (f64, f64) = (160.0, 100.0);
/// Drags smaller than this (screen pixels) count as clicks.
pub const CLICK_SLOP: f64 = 4.0;

#[derive(Debug, Clone, Deserialize)]
pub struct SceneNode {
    pub id: String,
    pub kind: String,
    #[serde(default)]
    pub parent: Option<String>,
    #[serde(default)]
    pub position: i64,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub text: String,
    #[serde(default)]
    pub meta: Value,
    /// Text rows only: the Loro rich-text delta.
    #[serde(default)]
    pub richtext: Value,
}

#[derive(Debug, Clone, Deserialize)]
pub struct SceneResponse {
    pub nodes: Vec<SceneNode>,
    #[serde(default)]
    pub truncated: bool,
    #[serde(default)]
    pub canvases: Vec<String>,
}

/// The drawable nodes (those with `x`/`y`/`w`/`h`, minus journal and legacy imports, S7); server
/// order (depth, then siblings) is draw order, so children paint over their parents.
pub fn index_of(resp: &SceneResponse) -> SceneIndex {
    let items = resp
        .nodes
        .iter()
        .enumerate()
        .filter(|(_, n)| !crate::notes::hidden_in_next(n))
        .filter_map(|(z, n)| {
            Some(Item {
                id: n.id.clone(),
                kind: SceneNodeKind::parse(&n.kind),
                z: z as i64,
                bounds: bounds_from_meta(&n.meta)?,
            })
        })
        .collect();
    SceneIndex::new(CELL, items)
}

/// The world box to fetch for `viewport`: the viewport plus half its size on every side, so
/// small pans need no refetch.
pub fn fetch_window(viewport: &Aabb) -> Aabb {
    viewport.inflate(viewport.width().max(viewport.height()) / 2.0)
}

/// `bbox=x0,y0,x1,y1`, rounded outward to whole pixels.
pub fn bbox_param(b: &Aabb) -> String {
    format!(
        "bbox={},{},{},{}",
        b.min.x.floor(),
        b.min.y.floor(),
        b.max.x.ceil(),
        b.max.y.ceil()
    )
}

fn geometry(b: &Aabb) -> Value {
    json!({"x": b.min.x.round(), "y": b.min.y.round(), "w": b.width().round(), "h": b.height().round()})
}

/// Creates a `Frame` rectangle in `canvas`, or in a new canvas when the project has none.
pub fn create_rect_ops(canvas: Option<&str>, rect: &Aabb) -> Value {
    let frame = |parent: &str| json!({"op": "create", "kind": "Frame", "parent": parent, "meta": geometry(rect)});
    match canvas {
        Some(c) => json!([frame(c)]),
        None => json!([
            {"op": "create", "kind": "SpatialCanvas", "client_id": "canvas", "meta": {"title": "Canvas"}},
            frame("$canvas"),
        ]),
    }
}

/// A move is a `set_meta` batch for `x` and `y` (applied atomically).
pub fn move_ops(id: &str, to: &Aabb) -> Value {
    json!([
        {"op": "set_meta", "node": id, "key": "x", "value": to.min.x.round()},
        {"op": "set_meta", "node": id, "key": "y", "value": to.min.y.round()},
    ])
}

/// Fill colour per kind; anything else drawable gets a neutral grey.
pub fn fill_of(kind: Option<SceneNodeKind>) -> &'static str {
    match kind {
        Some(SceneNodeKind::SpatialCanvas) => "#f4f4f5",
        Some(SceneNodeKind::Frame) => "#dbeafe",
        Some(SceneNodeKind::VectorPath) => "#dcfce7",
        _ => "#e5e7eb",
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use cboard_canvas::Point;
    use cboard_core::scene::SceneOp;

    fn resp() -> SceneResponse {
        serde_json::from_value(json!({
            "nodes": [
                {"id": "1@1", "kind": "SpatialCanvas", "title": "", "meta": {}},
                {"id": "2@1", "kind": "Frame", "title": "", "meta": {"x": 0, "y": 0, "w": 50, "h": 50}},
                {"id": "3@1", "kind": "VectorPath", "title": "", "meta": {"x": 10, "y": 10, "w": 5, "h": 5}}
            ],
            "truncated": false,
            "canvases": ["1@1"]
        }))
        .unwrap()
    }

    #[test]
    fn index_keeps_drawable_nodes_in_server_order() {
        let idx = index_of(&resp());
        assert_eq!(idx.len(), 2, "the canvas has no geometry");
        let hit = idx.hit_test(Point::new(12.0, 12.0), 0.0).unwrap();
        assert_eq!(hit.id, "3@1", "later rows draw on top");
        assert_eq!(hit.kind, Some(SceneNodeKind::VectorPath));
    }

    #[test]
    fn fetch_window_covers_the_viewport_with_margin() {
        let v = Aabb::from_xywh(0.0, 0.0, 200.0, 100.0);
        let w = fetch_window(&v);
        assert!(w.covers(&v));
        assert_eq!(w, Aabb::from_xywh(-100.0, -100.0, 400.0, 300.0));
        assert_eq!(
            bbox_param(&Aabb::from_xywh(-0.5, 1.2, 10.0, 10.0)),
            "bbox=-1,1,10,12"
        );
    }

    #[test]
    fn ops_match_the_server_schema() {
        let r = Aabb::from_xywh(10.4, 20.6, 100.0, 50.0);
        let ops: Vec<SceneOp> = serde_json::from_value(create_rect_ops(Some("1@1"), &r)).unwrap();
        assert_eq!(ops.len(), 1);
        match &ops[0] {
            SceneOp::Create {
                kind, parent, meta, ..
            } => {
                assert_eq!(*kind, SceneNodeKind::Frame);
                assert_eq!(parent.as_deref(), Some("1@1"));
                assert_eq!(meta["x"], 10.0);
                assert_eq!(meta["y"], 21.0);
                assert_eq!(meta["w"], 100.0);
            }
            other => panic!("{other:?}"),
        }
        let ops: Vec<SceneOp> = serde_json::from_value(create_rect_ops(None, &r)).unwrap();
        assert_eq!(ops.len(), 2, "a canvas first when there is none");
        let ops: Vec<SceneOp> = serde_json::from_value(move_ops("2@1", &r)).unwrap();
        assert_eq!(
            ops,
            [
                SceneOp::SetMeta {
                    node: "2@1".into(),
                    key: "x".into(),
                    value: json!(10.0)
                },
                SceneOp::SetMeta {
                    node: "2@1".into(),
                    key: "y".into(),
                    value: json!(21.0)
                },
            ]
        );
    }

    #[test]
    fn a_dropped_shape_holds_until_a_fetch_started_after_the_move() {
        let mut s = Settling {
            id: "1@1".into(),
            bounds: Aabb::from_xywh(400.0, 0.0, 10.0, 10.0),
            after: None,
        };
        assert!(!s.done(7), "the move is not accepted yet");
        s.after = Some(8);
        assert!(
            !s.done(7),
            "a fetch started before the move may carry the old place"
        );
        assert!(s.done(8) && s.done(9));
    }
}
