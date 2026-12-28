//! A grid per frame, kept in the frame's meta: `grid_shown`, `grid_size` (world px) and
//! `grid_color`.

use super::{parse_css_color, DesignScene, Layer};
use cboard_canvas::flags::is_set;
use cboard_canvas::{Aabb, Point};
use cboard_core::scene::{SceneNodeKind, SceneOp};
use gpui_kit::Rgba;
use serde_json::Value;

pub const GRID_SHOWN: &str = "grid_shown";
pub const GRID_SIZE: &str = "grid_size";
pub const GRID_COLOR: &str = "grid_color";
pub const DEFAULT_GRID_SIZE: f64 = 8.0;
pub const MAX_GRID_SIZE: f64 = 1000.0;
/// Cells drawn smaller than this on screen are noise, so the grid is left out.
const MIN_CELL_PX: f64 = 4.0;

/// Whether the frame's meta turns its grid on.
pub fn grid_shown(meta: &Value) -> bool {
    is_set(meta, GRID_SHOWN)
}

/// The cell size in world px.
pub fn grid_size(meta: &Value) -> f64 {
    meta.get(GRID_SIZE)
        .and_then(Value::as_f64)
        .filter(|v| *v > 0.0)
        .map_or(DEFAULT_GRID_SIZE, |v| v.clamp(1.0, MAX_GRID_SIZE))
}

/// The stored line colour, when it is one.
pub fn grid_color(meta: &Value) -> Option<Rgba> {
    meta.get(GRID_COLOR)
        .and_then(Value::as_str)
        .and_then(parse_css_color)
}

fn readable(size: f64, zoom: f64) -> bool {
    size * zoom >= MIN_CELL_PX
}

/// The x and y of the lines to draw inside `frame` within `view`; none when the cells are too
/// small to read at `zoom`.
pub fn grid_lines(frame: &Aabb, size: f64, view: &Aabb, zoom: f64) -> (Vec<f64>, Vec<f64>) {
    if !readable(size, zoom) {
        return Default::default();
    }
    let along = |from: f64, to: f64, lo: f64, hi: f64| {
        let first = ((lo - from) / size).ceil().max(1.0);
        // Counted too: far enough out, adding a cell no longer changes the position.
        let most = ((hi - lo) / size).max(0.0) as u32 + 2;
        (0..most)
            .map(|i| from + (first + f64::from(i)) * size)
            .take_while(|&at| at < to && at <= hi)
            .collect()
    };
    (
        along(frame.min.x, frame.max.x, view.min.x, view.max.x),
        along(frame.min.y, frame.max.y, view.min.y, view.max.y),
    )
}

impl DesignScene {
    /// The grid a layer in `parent` snaps to: the origin and cell size of the nearest frame's,
    /// while it is drawn.
    pub fn grid_inside(&self, parent: Option<&str>, zoom: f64) -> Option<(Point, f64)> {
        let frame = self.frame_around(parent?)?;
        let size = grid_size(&frame.node.meta);
        (grid_shown(&frame.node.meta) && !frame.hidden && readable(size, zoom))
            .then_some((frame.world?.min, size))
    }

    /// `id` or the nearest frame around it.
    pub(super) fn frame_around(&self, id: &str) -> Option<&Layer> {
        std::iter::once(id.to_owned())
            .chain(self.ancestors(id))
            .filter_map(|id| self.get(&id))
            .find(|l| l.kind == Some(SceneNodeKind::Frame))
    }

    pub fn grid_toggle_ops(&self, id: &str) -> Vec<SceneOp> {
        self.frame_toggle_ops(id, GRID_SHOWN)
    }

    /// Turns the frame's `key` on, or takes it off.
    pub fn frame_toggle_ops(&self, id: &str, key: &str) -> Vec<SceneOp> {
        self.get(id)
            .filter(|l| l.kind == Some(SceneNodeKind::Frame))
            .map(|l| SceneOp::SetMeta {
                node: id.to_owned(),
                key: key.to_owned(),
                value: if is_set(&l.node.meta, key) {
                    Value::Null
                } else {
                    Value::Bool(true)
                },
            })
            .into_iter()
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scene::{field_value, SceneNode};
    use serde_json::json;

    fn scene(frame: Value) -> DesignScene {
        let mut meta = json!({"x": 40.0, "y": 40.0, "w": 300.0, "h": 200.0});
        meta.as_object_mut()
            .unwrap()
            .extend(frame.as_object().unwrap().clone());
        let node = |id: &str, kind: &str, parent: &str, meta: Value| SceneNode {
            id: id.into(),
            kind: kind.into(),
            parent: Some(parent.into()),
            position: 0,
            title: String::new(),
            text: String::new(),
            meta,
        };
        DesignScene::from_nodes(
            "page",
            false,
            &[
                node("f", "Frame", "page", meta),
                node("g", "Group", "f", json!({})),
                node(
                    "r",
                    "VectorPath",
                    "g",
                    json!({"x": 1.0, "y": 1.0, "w": 5.0, "h": 5.0}),
                ),
            ],
        )
    }

    #[test]
    fn what_an_agent_writes_is_checked_before_use() {
        assert!(grid_shown(&json!({"grid_shown": true})));
        for off in [json!({}), json!({"grid_shown": "yes"}), json!(3)] {
            assert!(!grid_shown(&off), "{off}");
        }
        for (given, used) in [
            (json!(16), 16.0),
            (json!(0.001), 1.0),
            (json!(1e300), 1000.0),
            (json!(-5), 8.0),
            (json!(0), 8.0),
            (json!("16"), 8.0),
            (json!(null), 8.0),
        ] {
            assert_eq!(grid_size(&json!({ "grid_size": given })), used, "{given}");
        }
        assert!(grid_color(&json!({"grid_color": "#ff0000"})).is_some());
        for bad in [json!("url(x)"), json!(7), json!(["#fff"])] {
            assert_eq!(grid_color(&json!({ "grid_color": bad })), None);
        }
    }

    #[test]
    fn lines_stay_inside_the_frame_and_the_view_and_vanish_when_too_fine() {
        let frame = Aabb::from_xywh(5.0, 0.0, 40.0, 30.0);
        let all = Aabb::from_xywh(-100.0, -100.0, 500.0, 500.0);
        assert_eq!(
            grid_lines(&frame, 10.0, &all, 1.0),
            (vec![15.0, 25.0, 35.0], vec![10.0, 20.0])
        );
        let part = Aabb::from_xywh(20.0, 12.0, 8.0, 10.0);
        assert_eq!(
            grid_lines(&frame, 10.0, &part, 1.0),
            (vec![25.0], vec![20.0])
        );
        assert_eq!(grid_lines(&frame, 10.0, &all, 0.3), (vec![], vec![]));
        // So far out that adding a cell changes nothing.
        let absurd = Aabb::from_xywh(-1e300, 0.0, 2e300, 30.0);
        let (xs, ys) = grid_lines(&absurd, 10.0, &all, 1.0);
        assert!(xs.len() <= 52, "{}", xs.len());
        assert_eq!(ys, [10.0, 20.0]);
    }

    #[test]
    fn layers_snap_to_the_grid_of_their_frame_while_it_is_drawn() {
        let shown = scene(json!({"grid_shown": true, "grid_size": 20}));
        let origin = Point::new(40.0, 40.0);
        for parent in ["f", "g"] {
            assert_eq!(shown.grid_inside(Some(parent), 1.0), Some((origin, 20.0)));
        }
        assert_eq!(shown.grid_inside(Some("f"), 0.1), None);
        assert_eq!(shown.grid_inside(Some("page"), 1.0), None);
        assert_eq!(shown.grid_inside(None, 1.0), None);
        assert_eq!(
            scene(json!({"grid_size": 20})).grid_inside(Some("f"), 1.0),
            None
        );
    }

    #[test]
    fn the_inspector_writes_checked_grid_values() {
        let s = scene(json!({}));
        let frame = s.get("f").unwrap();
        let written = |raw: &str| {
            s.field_ops(frame, "grid_size", raw)
                .map(|ops| match &ops[..] {
                    [SceneOp::SetMeta { value, .. }] => value.clone(),
                    other => panic!("unexpected {other:?}"),
                })
        };
        assert_eq!(written("24"), Some(json!(24.0)));
        assert_eq!(written("5000"), Some(json!(1000.0)));
        assert_eq!(written(""), Some(json!(null)));
        assert_eq!(written("-1"), None);
        assert_eq!(written("abc"), None);
        assert_eq!(field_value(frame, "grid_size"), "8");

        let on = s.grid_toggle_ops("f");
        assert!(matches!(&on[..], [SceneOp::SetMeta { key, value, .. }]
            if key == "grid_shown" && *value == json!(true)));
        let off = scene(json!({"grid_shown": true})).grid_toggle_ops("f");
        assert!(matches!(&off[..], [SceneOp::SetMeta { value, .. }] if value.is_null()));
        assert!(s.grid_toggle_ops("r").is_empty());
    }
}
