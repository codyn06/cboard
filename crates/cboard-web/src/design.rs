//! The design workspace (#286) free of the DOM: the layer tree of the `surface: "design"` canvas,
//! world boxes for frame-local children, and the ops every tool and inspector field sends.
//! Tested natively; [`crate::web`] only wires these to pointer events and inputs.

use crate::model::{SceneNode, SceneResponse};
use cboard_canvas::design::{world_boxes, LocalNode};
use cboard_canvas::{bounds_from_meta, Aabb, Item, Point, SceneIndex};
use cboard_core::scene::SceneNodeKind;
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};

/// Smallest width or height a node can be resized or typed down to, in world px.
pub const MIN_SIZE: f64 = 4.0;
/// Size of a shape created by a click (no drag), in world px.
pub const DEFAULT_SIZE: (f64, f64) = (160.0, 100.0);
/// Longest colour string the inspector writes.
const MAX_COLOR_LEN: usize = 64;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tool {
    Select,
    Frame,
    Rect,
    Ellipse,
    Text,
}

/// How a node is drawn.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Shape {
    Frame,
    Rect,
    Ellipse,
    Text,
    Other,
}

/// A node of the design tree. `local` is its box in its parent's coordinates, `world` on the
/// canvas; either is `None` when the node (or an ancestor) has no valid `x`/`y`/`w`/`h`.
#[derive(Debug, Clone)]
pub struct Layer {
    pub node: SceneNode,
    pub kind: Option<SceneNodeKind>,
    pub shape: Shape,
    pub depth: usize,
    pub local: Option<Aabb>,
    pub world: Option<Aabb>,
}

impl Layer {
    pub fn parent(&self) -> &str {
        self.node.parent.as_deref().unwrap_or_default()
    }

    /// A short label for the layers list.
    pub fn label(&self) -> String {
        let name = match self.shape {
            Shape::Frame => "Frame",
            Shape::Rect => "Rectangle",
            Shape::Ellipse => "Ellipse",
            Shape::Text => "Text",
            Shape::Other => self.node.kind.as_str(),
        };
        let extra = if self.shape == Shape::Text {
            self.node.text.chars().take(24).collect::<String>()
        } else {
            self.node.title.clone()
        };
        if extra.is_empty() {
            name.into()
        } else {
            format!("{name} · {extra}")
        }
    }
}

fn shape_of(kind: Option<SceneNodeKind>, meta: &Value) -> Shape {
    match kind {
        Some(SceneNodeKind::Frame) => Shape::Frame,
        Some(SceneNodeKind::TextNode) => Shape::Text,
        Some(SceneNodeKind::VectorPath) => match meta["shape"].as_str() {
            Some("ellipse") => Shape::Ellipse,
            _ => Shape::Rect,
        },
        _ => Shape::Other,
    }
}

/// The design canvas read with `?root=<canvas>`.
#[derive(Debug, Clone)]
pub struct DesignScene {
    pub root: String,
    /// The read hit the row cap: sibling lists may be incomplete, so restructuring is off.
    pub truncated: bool,
    /// Parents before children, siblings in position order (also draw order).
    layers: Vec<Layer>,
    by_id: HashMap<String, usize>,
    children: HashMap<String, Vec<usize>>,
    pub index: SceneIndex,
}

impl DesignScene {
    pub fn new(resp: &SceneResponse, root: &str) -> Self {
        let mut kids: HashMap<&str, Vec<&SceneNode>> = HashMap::new();
        for n in &resp.nodes {
            if let Some(p) = n.parent.as_deref() {
                kids.entry(p).or_default().push(n);
            }
        }
        for list in kids.values_mut() {
            list.sort_by_key(|n| n.position);
        }
        let locals: Vec<LocalNode> = resp
            .nodes
            .iter()
            .map(|n| LocalNode {
                id: &n.id,
                parent: n.parent.as_deref(),
                local: bounds_from_meta(&n.meta),
            })
            .collect();
        let world = world_boxes(root, &locals);
        // Depth-first from the root; `seen` stops a parent cycle.
        let mut layers = Vec::new();
        let mut seen = HashSet::new();
        let mut stack: Vec<(&SceneNode, usize)> = kids
            .get(root)
            .map(|l| l.iter().rev().map(|n| (*n, 0)).collect())
            .unwrap_or_default();
        while let Some((n, depth)) = stack.pop() {
            if !seen.insert(n.id.as_str()) {
                continue;
            }
            let kind = SceneNodeKind::parse(&n.kind);
            layers.push(Layer {
                node: n.clone(),
                kind,
                shape: shape_of(kind, &n.meta),
                depth,
                local: bounds_from_meta(&n.meta),
                world: world.get(n.id.as_str()).copied(),
            });
            if let Some(l) = kids.get(n.id.as_str()) {
                stack.extend(l.iter().rev().map(|c| (*c, depth + 1)));
            }
        }
        let by_id: HashMap<String, usize> = layers
            .iter()
            .enumerate()
            .map(|(i, l)| (l.node.id.clone(), i))
            .collect();
        let mut children: HashMap<String, Vec<usize>> = HashMap::new();
        for (i, l) in layers.iter().enumerate() {
            children.entry(l.parent().to_owned()).or_default().push(i);
        }
        let items = layers
            .iter()
            .enumerate()
            .filter_map(|(z, l)| {
                Some(Item {
                    id: l.node.id.clone(),
                    kind: l.kind,
                    z: z as i64,
                    bounds: l.world?,
                })
            })
            .collect();
        Self {
            root: root.to_owned(),
            truncated: resp.truncated,
            layers,
            by_id,
            children,
            index: SceneIndex::new(crate::model::CELL, items),
        }
    }

    /// Layers in draw order (parents first, later siblings on top).
    pub fn layers(&self) -> &[Layer] {
        &self.layers
    }

    pub fn get(&self, id: &str) -> Option<&Layer> {
        self.by_id.get(id).map(|&i| &self.layers[i])
    }

    /// Rows of the layers list: the topmost sibling first, each followed by its children.
    pub fn rows(&self) -> Vec<&Layer> {
        fn walk<'a>(s: &'a DesignScene, parent: &str, out: &mut Vec<&'a Layer>) {
            for &i in s.children.get(parent).into_iter().flatten().rev() {
                out.push(&s.layers[i]);
                walk(s, &s.layers[i].node.id, out);
            }
        }
        let mut out = Vec::new();
        walk(self, &self.root, &mut out);
        out
    }

    /// World origin of `id`'s parent (the root canvas is the world origin); `None` when the
    /// parent has no world box.
    pub fn parent_origin(&self, id: &str) -> Option<Point> {
        let parent = self.get(id)?.parent();
        if parent == self.root {
            return Some(Point::new(0.0, 0.0));
        }
        self.get(parent)?.world.map(|b| b.min)
    }

    /// Where a shape created at world point `p` goes: the topmost frame under it, else the root.
    /// Returns the parent id and its world origin.
    pub fn parent_at(&self, p: Point) -> (String, Point) {
        self.index
            .visible(&Aabb::from_corners(p, p))
            .into_iter()
            .rev()
            .find(|i| i.kind == Some(SceneNodeKind::Frame))
            .map(|i| (i.id.clone(), i.bounds.min))
            .unwrap_or_else(|| (self.root.clone(), Point::new(0.0, 0.0)))
    }

    /// Whether new nodes and reorders are allowed (not on a truncated read).
    pub fn can_restructure(&self) -> bool {
        !self.truncated
    }

    /// A move one step up the layers list (`up`: drawn later) or down, within the same parent.
    /// `None` at either end, for an unknown node, or on a truncated read.
    pub fn reorder_ops(&self, id: &str, up: bool) -> Option<Value> {
        if !self.can_restructure() {
            return None;
        }
        let me = *self.by_id.get(id)?;
        let parent = self.layers[me].parent();
        let sibs = self.children.get(parent)?;
        let i = sibs.iter().position(|&s| s == me)?;
        let to = if up { i + 1 } else { i.checked_sub(1)? };
        (to < sibs.len())
            .then(|| json!([{"op": "move", "node": id, "parent": parent, "index": to}]))
    }

    /// Whether `ancestor` is a strict ancestor of `id` (the tree is built acyclic).
    pub fn is_within(&self, id: &str, ancestor: &str) -> bool {
        let mut cur = self.get(id).map(Layer::parent);
        while let Some(p) = cur {
            if p == ancestor {
                return true;
            }
            cur = self.get(p).map(Layer::parent);
        }
        false
    }

    /// [`geometry_ops`] for `id`, plus, when a resize moves its origin (top or left handles), x/y
    /// offsets for its direct children so they keep their place on the canvas (children store
    /// frame-local coordinates). A plain move (same size) carries the children along unchanged.
    pub fn geometry_ops_keeping_children(&self, id: &str, new_local: &Aabb) -> Option<Value> {
        let mut ops = geometry_ops(id, new_local)?;
        let old = self.get(id)?.local?;
        let g = ops.as_array()?.clone();
        let val = |i: usize| g[i]["value"].as_f64().unwrap_or_default();
        let (x, y, w, h) = (val(0), val(1), val(2), val(3));
        let resized = is_resize(&old, &Aabb::from_xywh(x, y, w, h));
        let (dx, dy) = (x - old.min.x, y - old.min.y);
        if !resized || (dx == 0.0 && dy == 0.0) {
            return Some(ops);
        }
        let list = ops.as_array_mut()?;
        for &i in self.children.get(id).into_iter().flatten() {
            let child = &self.layers[i];
            let Some(c) = child.local else { continue };
            let cid = child.node.id.as_str();
            list.push(
                json!({"op": "set_meta", "node": cid, "key": "x", "value": (c.min.x - dx).round()}),
            );
            list.push(
                json!({"op": "set_meta", "node": cid, "key": "y", "value": (c.min.y - dy).round()}),
            );
        }
        Some(ops)
    }

    /// `sel` if that node is still in the scene (another tab may have deleted it).
    pub fn keep(&self, sel: Option<String>) -> Option<String> {
        sel.filter(|s| self.by_id.contains_key(s))
    }
}

/// What to do on load given the design canvases the server lists and whether this session may edit
/// (`None` until the scene socket says).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Boot {
    Use(String),
    Create,
    Wait,
    ReadOnly,
    /// A create was refused; wait for the socket to report edit rights again before retrying.
    Blocked,
}

pub fn boot(designs: &[String], editable: Option<bool>, create_refused: bool) -> Boot {
    match (designs.first(), editable) {
        (Some(d), _) => Boot::Use(d.clone()),
        (None, Some(true)) if create_refused => Boot::Blocked,
        (None, None) => Boot::Wait,
        (None, Some(true)) => Boot::Create,
        (None, Some(false)) => Boot::ReadOnly,
    }
}

pub fn create_design_canvas_ops() -> Value {
    json!([{"op": "create", "kind": "SpatialCanvas", "meta": {"title": "Design", "surface": "design"}}])
}

fn geometry(b: &Aabb) -> Value {
    json!({"x": b.min.x.round(), "y": b.min.y.round(), "w": b.width().round(), "h": b.height().round()})
}

/// Creates a node for `tool` in `parent` at `local` (parent coordinates); `None` for Select.
pub fn create_ops(tool: Tool, parent: &str, local: &Aabb) -> Option<Value> {
    let local = Aabb::from_xywh(
        local.min.x,
        local.min.y,
        local.width().max(MIN_SIZE),
        local.height().max(MIN_SIZE),
    );
    let mut meta = geometry(&local);
    let (kind, text) = match tool {
        Tool::Select => return None,
        Tool::Frame => {
            meta["title"] = json!("Frame");
            ("Frame", None)
        }
        Tool::Rect => {
            meta["shape"] = json!("rect");
            ("VectorPath", None)
        }
        Tool::Ellipse => {
            meta["shape"] = json!("ellipse");
            ("VectorPath", None)
        }
        Tool::Text => ("TextNode", Some("Text")),
    };
    let mut op = json!({"op": "create", "kind": kind, "parent": parent, "meta": meta});
    if let Some(t) = text {
        op["text"] = json!(t);
    }
    Some(json!([op]))
}

/// Sets `x`, `y`, `w`, `h` in one batch (parent coordinates). Sizes below [`MIN_SIZE`] are
/// raised to it; a non-finite value sends nothing.
pub fn geometry_ops(id: &str, local: &Aabb) -> Option<Value> {
    let (x, y, w, h) = (local.min.x, local.min.y, local.width(), local.height());
    if ![x, y, w, h].iter().all(|v| v.is_finite()) {
        return None;
    }
    let g = geometry(&Aabb::from_xywh(x, y, w.max(MIN_SIZE), h.max(MIN_SIZE)));
    Some(json!(["x", "y", "w", "h"]
        .iter()
        .map(|k| json!({"op": "set_meta", "node": id, "key": k, "value": g[k]}))
        .collect::<Vec<_>>()))
}

/// Whether `new` has a different stored size than `old` (both as written: rounded, at least
/// [`MIN_SIZE`]); a same-size change is a move. Fractional or tiny stored sizes from other
/// writers must not turn a move into a resize.
pub fn is_resize(old: &Aabb, new: &Aabb) -> bool {
    let n = |v: f64| v.round().max(MIN_SIZE);
    n(old.width()) != n(new.width()) || n(old.height()) != n(new.height())
}

/// Inspector fields in panel order.
pub const FIELDS: [&str; 8] = ["x", "y", "w", "h", "fill", "stroke", "radius", "opacity"];

/// The inspector's current text for `key` of `layer`.
pub fn field_value(layer: &Layer, key: &str) -> String {
    match key {
        "x" | "y" | "w" | "h" => layer
            .local
            .map(|b| {
                let v = match key {
                    "x" => b.min.x,
                    "y" => b.min.y,
                    "w" => b.width(),
                    _ => b.height(),
                };
                v.to_string()
            })
            .unwrap_or_default(),
        _ => match &layer.node.meta[key] {
            Value::String(s) => s.clone(),
            Value::Number(n) => n.to_string(),
            _ => String::new(),
        },
    }
}

/// Ops for an inspector field typed as `raw`; `None` (send nothing, restore the field) when the
/// text is not valid for the key. Empty `fill`, `stroke`, `radius` or `opacity` removes the
/// key; opacity is clamped to 0..=1.
pub fn field_ops(layer: &Layer, key: &str, raw: &str) -> Option<Value> {
    let raw = raw.trim();
    let num = || raw.parse::<f64>().ok().filter(|v| v.is_finite());
    let id = layer.node.id.as_str();
    let set =
        |value: Value| Some(json!([{"op": "set_meta", "node": id, "key": key, "value": value}]));
    match key {
        // Only the edited key: writing all four from this snapshot could undo a concurrent move.
        "x" | "y" => {
            layer.local?;
            set(json!(num()?.round()))
        }
        "w" | "h" => {
            layer.local?;
            set(json!(num()?.max(MIN_SIZE).round()))
        }
        "fill" | "stroke" if raw.is_empty() => set(Value::Null),
        "fill" | "stroke" if raw.len() <= MAX_COLOR_LEN => set(json!(raw)),
        "radius" | "opacity" if raw.is_empty() => set(Value::Null),
        "radius" => set(json!(num().filter(|v| *v >= 0.0)?)),
        "opacity" => set(json!(num()?.clamp(0.0, 1.0))),
        _ => None,
    }
}

pub fn delete_ops(id: &str) -> Value {
    json!([{"op": "delete", "node": id}])
}

/// The smallest `edit_text` turning `old` into `new` (Unicode scalar positions); `None` when
/// equal. Concurrent edits of one text node are last-writer-wins on the overlapping span.
pub fn text_ops(id: &str, old: &str, new: &str) -> Option<Value> {
    let (pos, delete, insert) = crate::notes::diff_edit(old, new)?;
    Some(json!([{"op": "edit_text", "node": id, "pos": pos, "delete": delete, "insert": insert}]))
}

#[cfg(test)]
mod tests {
    use super::*;
    use cboard_core::scene::SceneOp;

    fn resp(nodes: Value, truncated: bool) -> SceneResponse {
        serde_json::from_value(json!({"nodes": nodes, "truncated": truncated, "designs": ["c"]}))
            .unwrap()
    }

    fn scene() -> DesignScene {
        DesignScene::new(
            &resp(
                json!([
                    {"id": "f1", "kind": "Frame", "parent": "c", "position": 0, "meta": {"x": 100, "y": 100, "w": 400, "h": 300}},
                    {"id": "f2", "kind": "Frame", "parent": "c", "position": 1, "meta": {"x": 600, "y": 0, "w": 100, "h": 100}},
                    {"id": "r", "kind": "VectorPath", "parent": "f1", "position": 0, "meta": {"shape": "rect", "x": 10, "y": 20, "w": 50, "h": 50}},
                    {"id": "inner", "kind": "Frame", "parent": "f1", "position": 1, "meta": {"x": 100, "y": 100, "w": 200, "h": 100}},
                    {"id": "e", "kind": "VectorPath", "parent": "inner", "position": 0, "meta": {"shape": "ellipse", "x": 5, "y": 5, "w": 10, "h": 10}},
                    {"id": "t", "kind": "TextNode", "parent": "f1", "position": 2, "text": "Hello", "meta": {"x": 0, "y": 0, "w": 80, "h": 20}},
                    {"id": "agent", "kind": "Frame", "parent": "c", "position": 2, "meta": {"x": 0, "y": 0, "width": 50, "height": 50}},
                    {"id": "under-agent", "kind": "VectorPath", "parent": "agent", "position": 0, "meta": {"x": 1, "y": 1, "w": 5, "h": 5}}
                ]),
                false,
            ),
            "c",
        )
    }

    fn ids(v: Vec<&Layer>) -> Vec<&str> {
        v.into_iter().map(|l| l.node.id.as_str()).collect()
    }

    #[test]
    fn tree_order_world_boxes_and_rows() {
        let s = scene();
        assert_eq!(
            ids(s.layers().iter().collect()),
            ["f1", "r", "inner", "e", "t", "f2", "agent", "under-agent"],
            "draw order: parents first, siblings by position"
        );
        assert_eq!(
            s.get("e").unwrap().world,
            Some(Aabb::from_xywh(205.0, 205.0, 10.0, 10.0))
        );
        assert_eq!(s.get("e").unwrap().depth, 2);
        assert_eq!(s.get("e").unwrap().shape, Shape::Ellipse);
        assert_eq!(s.get("r").unwrap().shape, Shape::Rect);
        assert_eq!(s.parent_origin("e"), Some(Point::new(200.0, 200.0)));
        assert_eq!(s.parent_origin("f1"), Some(Point::new(0.0, 0.0)));
        assert_eq!(
            ids(s.rows()),
            ["agent", "under-agent", "f2", "f1", "t", "inner", "e", "r"],
            "top row = drawn last"
        );
    }

    #[test]
    fn nodes_without_a_box_are_listed_but_not_drawn() {
        let s = scene();
        for id in ["agent", "under-agent"] {
            assert!(s.get(id).unwrap().world.is_none(), "{id}");
            assert!(s.index.get(id).is_none(), "{id} is not hit-testable");
        }
        assert!(ids(s.rows()).contains(&"under-agent"));
        assert_eq!(s.index.len(), 6);
    }

    #[test]
    fn new_shapes_go_into_the_innermost_frame() {
        let s = scene();
        assert_eq!(
            s.parent_at(Point::new(250.0, 250.0)),
            ("inner".into(), Point::new(200.0, 200.0))
        );
        assert_eq!(
            s.parent_at(Point::new(150.0, 150.0)),
            ("f1".into(), Point::new(100.0, 100.0))
        );
        assert_eq!(
            s.parent_at(Point::new(-50.0, -50.0)),
            ("c".into(), Point::new(0.0, 0.0))
        );
    }

    #[test]
    fn reorder_steps_within_siblings() {
        let s = scene();
        let mv = |id, up| s.reorder_ops(id, up);
        assert_eq!(
            mv("r", true),
            Some(json!([{"op": "move", "node": "r", "parent": "f1", "index": 1}]))
        );
        assert_eq!(
            mv("t", false),
            Some(json!([{"op": "move", "node": "t", "parent": "f1", "index": 1}]))
        );
        assert_eq!(mv("t", true), None, "already on top");
        assert_eq!(mv("r", false), None, "already at the bottom");
        assert_eq!(mv("e", true), None, "only child");
        assert_eq!(mv("gone", true), None);
        let ops: Vec<SceneOp> = serde_json::from_value(mv("r", true).unwrap()).unwrap();
        assert!(matches!(&ops[0], SceneOp::Move { index: Some(1), .. }));
    }

    #[test]
    fn truncated_reads_block_restructuring() {
        let mut r = resp(
            json!([
                {"id": "a", "kind": "Frame", "parent": "c", "position": 0, "meta": {"x": 0, "y": 0, "w": 10, "h": 10}},
                {"id": "b", "kind": "Frame", "parent": "c", "position": 1, "meta": {"x": 0, "y": 0, "w": 10, "h": 10}}
            ]),
            true,
        );
        let s = DesignScene::new(&r, "c");
        assert!(!s.can_restructure());
        assert_eq!(s.reorder_ops("a", true), None);
        r.truncated = false;
        assert!(DesignScene::new(&r, "c").reorder_ops("a", true).is_some());
    }

    #[test]
    fn resizing_from_the_top_left_keeps_children_in_place() {
        let s = scene();
        // f1 local (100,100) 400x300; NW resize to (150,120) 350x280.
        let ops = s
            .geometry_ops_keeping_children("f1", &Aabb::from_xywh(150.0, 120.0, 350.0, 280.0))
            .unwrap();
        let ops = ops.as_array().unwrap();
        let get = |node: &str, key: &str| {
            ops.iter()
                .find(|o| o["node"] == node && o["key"] == key)
                .map(|o| o["value"].clone())
        };
        assert_eq!(get("f1", "x"), Some(json!(150.0)));
        assert_eq!(
            (get("r", "x"), get("r", "y")),
            (Some(json!(-40.0)), Some(json!(0.0)))
        );
        assert_eq!(
            (get("inner", "x"), get("t", "y")),
            (Some(json!(50.0)), Some(json!(-20.0)))
        );
        assert_eq!(get("e", "x"), None, "only direct children");
        assert_eq!(ops.len(), 4 + 2 * 3);
        // SE resize (origin unchanged) and a move (same size) add nothing.
        let se =
            s.geometry_ops_keeping_children("f1", &Aabb::from_xywh(100.0, 100.0, 500.0, 400.0));
        assert_eq!(se.unwrap().as_array().unwrap().len(), 4);
        let mv =
            s.geometry_ops_keeping_children("f1", &Aabb::from_xywh(300.0, 300.0, 400.0, 300.0));
        assert_eq!(mv.unwrap().as_array().unwrap().len(), 4);
        let _: Vec<SceneOp> = serde_json::from_value(Value::Array(ops.clone())).unwrap();
    }

    #[test]
    fn a_move_of_a_fractional_or_tiny_frame_is_not_a_resize() {
        let s = DesignScene::new(
            &resp(
                json!([
                    {"id": "f", "kind": "Frame", "parent": "c", "position": 0, "meta": {"x": 0, "y": 0, "w": 100.4, "h": 2}},
                    {"id": "k", "kind": "VectorPath", "parent": "f", "position": 0, "meta": {"x": 1, "y": 1, "w": 1, "h": 1}}
                ]),
                false,
            ),
            "c",
        );
        let ops = s
            .geometry_ops_keeping_children("f", &Aabb::from_xywh(30.0, 40.0, 100.4, 2.0))
            .unwrap();
        assert_eq!(
            ops.as_array().unwrap().len(),
            4,
            "no child offsets for a move"
        );
        assert!(!is_resize(
            &Aabb::from_xywh(0.0, 0.0, 100.4, 2.0),
            &Aabb::from_xywh(9.0, 9.0, 100.0, 4.0)
        ));
        assert!(is_resize(
            &Aabb::from_xywh(0.0, 0.0, 100.0, 50.0),
            &Aabb::from_xywh(0.0, 0.0, 101.0, 50.0)
        ));
    }

    #[test]
    fn ancestry() {
        let s = scene();
        assert!(s.is_within("e", "inner") && s.is_within("e", "f1"));
        assert!(!s.is_within("f1", "e") && !s.is_within("e", "e") && !s.is_within("r", "f2"));
        assert!(!s.is_within("gone", "f1"));
    }

    #[test]
    fn selection_of_a_deleted_node_is_dropped() {
        let s = scene();
        assert_eq!(s.keep(Some("r".into())), Some("r".into()));
        assert_eq!(s.keep(Some("deleted-in-another-tab".into())), None);
        assert_eq!(s.keep(None), None);
    }

    #[test]
    fn a_cycle_or_orphan_does_not_hang_or_show() {
        let s = DesignScene::new(
            &resp(
                json!([
                    {"id": "x", "kind": "Frame", "parent": "y", "meta": {}},
                    {"id": "y", "kind": "Frame", "parent": "x", "meta": {}},
                    {"id": "o", "kind": "Frame", "parent": "missing", "meta": {}}
                ]),
                false,
            ),
            "c",
        );
        assert!(s.layers().is_empty());
    }

    #[test]
    fn boot_waits_for_edit_rights_before_creating() {
        assert_eq!(boot(&["d".into()], None, false), Boot::Use("d".into()));
        assert_eq!(
            boot(&["d".into(), "e".into()], Some(false), false),
            Boot::Use("d".into())
        );
        assert_eq!(boot(&[], None, false), Boot::Wait);
        assert_eq!(boot(&[], Some(true), false), Boot::Create);
        assert_eq!(boot(&[], Some(false), false), Boot::ReadOnly);
        assert_eq!(
            boot(&[], Some(true), true),
            Boot::Blocked,
            "no retry loop after a refusal"
        );
        assert_eq!(boot(&["d".into()], Some(true), true), Boot::Use("d".into()));
        let ops: Vec<SceneOp> = serde_json::from_value(create_design_canvas_ops()).unwrap();
        assert!(
            matches!(&ops[0], SceneOp::Create { kind: SceneNodeKind::SpatialCanvas, meta, .. } if meta["surface"] == "design")
        );
    }

    #[test]
    fn created_shapes_are_at_least_min_size() {
        let ops = create_ops(Tool::Rect, "c", &Aabb::from_xywh(0.0, 0.0, 120.0, 0.4)).unwrap();
        assert_eq!(
            (ops[0]["meta"]["w"].clone(), ops[0]["meta"]["h"].clone()),
            (json!(120.0), json!(MIN_SIZE))
        );
    }

    #[test]
    fn create_ops_per_tool() {
        let b = Aabb::from_xywh(10.4, 20.6, 100.0, 50.0);
        assert!(create_ops(Tool::Select, "c", &b).is_none());
        for (tool, kind, shape) in [
            (Tool::Frame, SceneNodeKind::Frame, None),
            (Tool::Rect, SceneNodeKind::VectorPath, Some("rect")),
            (Tool::Ellipse, SceneNodeKind::VectorPath, Some("ellipse")),
            (Tool::Text, SceneNodeKind::TextNode, None),
        ] {
            let ops: Vec<SceneOp> =
                serde_json::from_value(create_ops(tool, "f1", &b).unwrap()).unwrap();
            match &ops[0] {
                SceneOp::Create {
                    kind: k,
                    parent,
                    meta,
                    text,
                    ..
                } => {
                    assert_eq!(*k, kind);
                    assert_eq!(parent.as_deref(), Some("f1"));
                    assert_eq!(
                        (meta["x"].as_f64(), meta["y"].as_f64()),
                        (Some(10.0), Some(21.0))
                    );
                    assert_eq!(meta.get("shape").and_then(Value::as_str), shape);
                    assert_eq!(text.is_some(), tool == Tool::Text);
                }
                other => panic!("{other:?}"),
            }
        }
    }

    #[test]
    fn geometry_is_clamped_and_finite() {
        let ops = geometry_ops("n", &Aabb::from_xywh(1.0, 2.0, 0.5, 300.0)).unwrap();
        let ops: Vec<SceneOp> = serde_json::from_value(ops).unwrap();
        assert_eq!(ops.len(), 4);
        assert!(
            matches!(&ops[2], SceneOp::SetMeta { key, value, .. } if key == "w" && *value == json!(MIN_SIZE))
        );
        assert!(geometry_ops("n", &Aabb::from_xywh(f64::NAN, 0.0, 1.0, 1.0)).is_none());
        assert!(geometry_ops("n", &Aabb::from_xywh(0.0, 0.0, f64::INFINITY, 1.0)).is_none());
    }

    #[test]
    fn inspector_fields_validate() {
        let s = scene();
        let r = s.get("r").unwrap();
        let one = |key, raw| field_ops(r, key, raw).map(|v| v[0]["value"].clone());
        assert_eq!(field_value(r, "x"), "10");
        assert_eq!(field_value(r, "fill"), "");
        let w = field_ops(r, "w", "-20").unwrap();
        assert_eq!(w.as_array().unwrap().len(), 1, "only the edited key");
        assert_eq!(
            (w[0]["key"].as_str(), w[0]["value"].clone()),
            (Some("w"), json!(MIN_SIZE)),
            "w clamps to the minimum"
        );
        assert_eq!(one("x", "12.4"), Some(json!(12.0)));
        assert!(
            field_ops(r, "x", "").is_none(),
            "empty geometry sends nothing"
        );
        assert!(field_ops(r, "x", "abc").is_none());
        assert!(field_ops(r, "y", "NaN").is_none());
        assert_eq!(one("fill", " #ff0000 "), Some(json!("#ff0000")));
        assert_eq!(one("stroke", ""), Some(Value::Null), "empty removes");
        assert!(field_ops(r, "fill", &"x".repeat(65)).is_none());
        assert_eq!(one("radius", "8"), Some(json!(8.0)));
        assert!(field_ops(r, "radius", "-1").is_none());
        assert_eq!(one("opacity", "1.7"), Some(json!(1.0)));
        assert_eq!(one("opacity", "-3"), Some(json!(0.0)));
        assert!(field_ops(r, "rotation", "5").is_none(), "unknown key");
        let agent = s.get("agent").unwrap();
        assert!(field_ops(agent, "x", "5").is_none(), "no box to edit");
        for f in FIELDS {
            if let Some(v) = field_ops(r, f, "1") {
                let _: Vec<SceneOp> = serde_json::from_value(v).unwrap();
            }
        }
    }

    #[test]
    fn text_edits_are_minimal_scalar_diffs() {
        assert_eq!(text_ops("t", "Hello", "Hello"), None);
        assert_eq!(
            text_ops("t", "Hello", "Help"),
            Some(json!([{"op": "edit_text", "node": "t", "pos": 3, "delete": 2, "insert": "p"}]))
        );
        // Positions count Unicode scalars: the emoji is one.
        let v = text_ops("t", "a😀b", "a😀Xb").unwrap();
        assert_eq!(
            (
                v[0]["pos"].clone(),
                v[0]["delete"].clone(),
                v[0]["insert"].clone()
            ),
            (json!(2), json!(0), json!("X"))
        );
        let ops: Vec<SceneOp> = serde_json::from_value(text_ops("t", "", "new").unwrap()).unwrap();
        assert!(matches!(
            &ops[0],
            SceneOp::EditText {
                pos: 0,
                delete: 0,
                ..
            }
        ));
        assert_eq!(delete_ops("n"), json!([{"op": "delete", "node": "n"}]));
    }
}
