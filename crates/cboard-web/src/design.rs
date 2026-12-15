//! The design workspace (#286) free of the DOM: the layer tree of the `surface: "design"` canvas,
//! world boxes for frame-local children, and the ops every tool and inspector field sends.
//! Tested natively; [`crate::web`] only wires these to pointer events and inputs.

use crate::icons::Icon;
use crate::model::{DesignPage, SceneNode, SceneResponse};
use cboard_canvas::design::{world_boxes, LocalNode};
use cboard_canvas::{bounds_from_meta, Aabb, Camera, Item, Point, SceneIndex};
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
    /// Pans with the primary button; never selects or edits.
    Hand,
    Frame,
    Rect,
    Ellipse,
    Text,
}

impl Tool {
    /// The dock's tools in order, with their keyboard shortcut and icon (design Frame 2).
    pub const DOCK: [(Tool, &'static str, Icon, &'static str); 6] = [
        (Tool::Select, "V", Icon::Select, "Select"),
        (Tool::Hand, "H", Icon::Hand, "Hand"),
        (Tool::Frame, "F", Icon::Frame, "Frame"),
        (Tool::Rect, "R", Icon::Rect, "Rectangle"),
        (Tool::Ellipse, "O", Icon::Ellipse, "Ellipse"),
        (Tool::Text, "T", Icon::Type, "Text"),
    ];

    /// Whether the tool writes (creates a node); such tools need edit rights.
    pub fn creates(self) -> bool {
        !matches!(self, Tool::Select | Tool::Hand)
    }

    /// The tool for a key press (case-insensitive); `None` for any other key.
    pub fn for_key(key: &str) -> Option<Tool> {
        Self::DOCK
            .iter()
            .find(|(_, k, _, _)| k.eq_ignore_ascii_case(key))
            .map(|(t, ..)| *t)
    }
}

/// What a pointer press on the canvas does, by `PointerEvent.button` (#327).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Press {
    /// Pans the view: no hit-test, no selection change, no create, no write.
    Pan,
    /// The primary-button path of the active tool (select, move, resize, create).
    Primary,
    /// Not handled (right button: room for a context menu; back/forward; pen eraser).
    Ignore,
}

/// Routes a press: the middle button always pans, the primary button (also touch and pen
/// contact) follows the tool (Hand pans), every other button is ignored.
pub fn press_action(button: i16, tool: Tool) -> Press {
    match button {
        1 => Press::Pan,
        0 if tool == Tool::Hand => Press::Pan,
        0 => Press::Primary,
        _ => Press::Ignore,
    }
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

    fn kind_name(&self) -> &str {
        match self.shape {
            Shape::Frame => "Frame",
            Shape::Rect => "Rectangle",
            Shape::Ellipse => "Ellipse",
            Shape::Text => "Text",
            Shape::Other => self.node.kind.as_str(),
        }
    }

    /// The node's own name: a frame's title or a text's first characters, else its kind.
    pub fn name(&self) -> String {
        let extra = if self.shape == Shape::Text {
            self.node.text.chars().take(24).collect::<String>()
        } else {
            self.node.title.clone()
        };
        if extra.is_empty() {
            self.kind_name().into()
        } else {
            extra
        }
    }

    /// Kind and name, for the inspector header ("Frame · Home").
    pub fn label(&self) -> String {
        let name = self.name();
        if name == self.kind_name() {
            name
        } else {
            format!("{} · {name}", self.kind_name())
        }
    }

    /// The layers list icon (design Frame 2).
    pub fn icon(&self) -> Icon {
        match self.shape {
            Shape::Frame => Icon::Frame,
            Shape::Rect => Icon::Rect,
            Shape::Ellipse => Icon::Ellipse,
            Shape::Text => Icon::Type,
            Shape::Other => Icon::NodeDot,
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

    /// The box around every drawn node, for Fit; `None` on an empty page.
    pub fn bounds(&self) -> Option<Aabb> {
        self.layers.iter().filter_map(|l| l.world).reduce(|a, b| {
            Aabb::from_corners(
                Point::new(a.min.x.min(b.min.x), a.min.y.min(b.min.y)),
                Point::new(a.max.x.max(b.max.x), a.max.y.max(b.max.y)),
            )
        })
    }

    /// Whether the page has no nodes at all (the empty state).
    pub fn is_empty(&self) -> bool {
        self.layers.is_empty()
    }

    /// Moves `id` to an edge or the centre of its parent frame along one axis (one key, like
    /// [`field_ops`]). `None` for a node on the page root (no box to align in) or without a box.
    pub fn align_ops(&self, id: &str, align: Align) -> Option<Value> {
        let layer = self.get(id)?;
        let me = layer.local?;
        let parent = self.get(layer.parent())?.local?;
        let (key, room) = match align {
            Align::Left | Align::HCenter | Align::Right => ("x", parent.width() - me.width()),
            Align::Top | Align::VCenter | Align::Bottom => ("y", parent.height() - me.height()),
        };
        let v = match align {
            Align::Left | Align::Top => 0.0,
            Align::HCenter | Align::VCenter => room / 2.0,
            Align::Right | Align::Bottom => room,
        };
        Some(json!([{"op": "set_meta", "node": id, "key": key, "value": v.round()}]))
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

/// The `client_id` of a page create, so its reply names the new page.
const NEW_PAGE: &str = "new-page";

/// Creates another design canvas (a page) titled `title`.
pub fn create_page_ops(title: &str) -> Value {
    json!([{"op": "create", "kind": "SpatialCanvas", "client_id": NEW_PAGE,
        "meta": {"title": title, "surface": "design"}}])
}

/// The page id a reply to [`create_page_ops`] created; `None` for any other batch.
pub fn created_page(ops: &Value, reply: &Value) -> Option<String> {
    (ops[0]["client_id"] == NEW_PAGE && ops[0]["kind"] == "SpatialCanvas").then_some(())?;
    reply["created"]
        .as_array()?
        .iter()
        .find(|c| c["client_id"] == NEW_PAGE)?["node_id"]
        .as_str()
        .map(str::to_owned)
}

/// Coordinates canvas page creation with initial page-list loading so quick-creating a page
/// from Home before Canvas has ever loaded does not number `"Page 1"` twice.
#[derive(Debug, Default)]
pub struct PageCreateGate {
    loaded: bool,
    pending: bool,
}

impl PageCreateGate {
    /// Requests a new page: returns `true` if pages are loaded and creation can run immediately,
    /// otherwise records a pending create to run once the initial page list arrives.
    pub fn request(&mut self) -> bool {
        if self.loaded {
            true
        } else {
            self.pending = true;
            false
        }
    }

    /// Marks the page list as loaded and returns `true` if a deferred page creation should run.
    pub fn on_pages_loaded(&mut self) -> bool {
        self.loaded = true;
        std::mem::take(&mut self.pending)
    }

    /// Whether a page creation is queued to run once pages finish loading.
    pub fn is_pending(&self) -> bool {
        self.pending
    }
}

/// The first "Page N" title not already taken.
pub fn next_page_title(pages: &[DesignPage]) -> String {
    (pages.len() + 1..)
        .map(|n| format!("Page {n}"))
        .find(|t| !pages.iter().any(|p| p.title == *t))
        .unwrap_or_default()
}

/// Renames a page; `None` for a blank or unchanged title.
pub fn rename_page_ops(page: &DesignPage, title: &str) -> Option<Value> {
    let title = title.trim();
    (!title.is_empty() && title != page.title)
        .then(|| json!([{"op": "set_meta", "node": page.id, "key": "title", "value": title}]))
}

/// The pages of a read: titled when the server sends `design_pages`, else the bare ids.
pub fn pages_of(resp: &SceneResponse) -> Vec<DesignPage> {
    if resp.design_pages.len() == resp.designs.len() {
        return resp.design_pages.clone();
    }
    resp.designs
        .iter()
        .map(|id| DesignPage {
            id: id.clone(),
            title: String::new(),
        })
        .collect()
}

/// The camera showing `content` whole and centred on a `width` x `height` view, with
/// `pad` screen px around it, never zoomed in past 100%.
pub fn fit_camera(content: &Aabb, width: f64, height: f64, pad: f64) -> Camera {
    let (w, h) = (content.width().max(1.0), content.height().max(1.0));
    let zoom = ((width - 2.0 * pad) / w)
        .min((height - 2.0 * pad) / h)
        .min(1.0);
    let zoom = Camera::new(Point::new(0.0, 0.0), zoom).zoom();
    let c = Point::new(
        (content.min.x + content.max.x) / 2.0,
        (content.min.y + content.max.y) / 2.0,
    );
    Camera::new(
        Point::new(c.x - width / 2.0 / zoom, c.y - height / 2.0 / zoom),
        zoom,
    )
}

/// Inspector align buttons, in panel order.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Align {
    Left,
    HCenter,
    Right,
    Top,
    VCenter,
    Bottom,
}

impl Align {
    /// `(value of data-align, icon, label)` for each button.
    pub const ALL: [(Align, &'static str, Icon, &'static str); 6] = [
        (Align::Left, "left", Icon::AlignLeft, "Align left"),
        (
            Align::HCenter,
            "hcenter",
            Icon::AlignHCenter,
            "Align horizontal centres",
        ),
        (Align::Right, "right", Icon::AlignRight, "Align right"),
        (Align::Top, "top", Icon::AlignTop, "Align top"),
        (
            Align::VCenter,
            "vcenter",
            Icon::AlignVCenter,
            "Align vertical centres",
        ),
        (Align::Bottom, "bottom", Icon::AlignBottom, "Align bottom"),
    ];

    pub fn parse(s: &str) -> Option<Align> {
        Self::ALL.iter().find(|a| a.1 == s).map(|a| a.0)
    }
}

fn geometry(b: &Aabb) -> Value {
    json!({"x": b.min.x.round(), "y": b.min.y.round(), "w": b.width().round(), "h": b.height().round()})
}

/// Creates a node for `tool` in `parent` at `local` (parent coordinates); `None` for Select
/// and Hand.
pub fn create_ops(tool: Tool, parent: &str, local: &Aabb) -> Option<Value> {
    let local = Aabb::from_xywh(
        local.min.x,
        local.min.y,
        local.width().max(MIN_SIZE),
        local.height().max(MIN_SIZE),
    );
    let mut meta = geometry(&local);
    let (kind, text) = match tool {
        Tool::Select | Tool::Hand => return None,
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

/// Stored opacity (0..=1) as the inspector shows it, in percent.
fn percent(v: f64) -> String {
    format!("{}%", (v * 100.0).round())
}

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
        "opacity" => layer.node.meta[key]
            .as_f64()
            .filter(|v| v.is_finite())
            .map(percent)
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
/// key; opacity is typed in percent (a trailing `%` is optional) and stored clamped to 0..=1.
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
        "opacity" => {
            let pct = raw.strip_suffix('%').unwrap_or(raw).trim();
            let v = pct.parse::<f64>().ok().filter(|v| v.is_finite())?;
            set(json!((v / 100.0).clamp(0.0, 1.0)))
        }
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

/// Holds the Canvas scene reads while its tab is hidden (#332): the Notebooks and Documents tabs
/// draw nothing here, yet every `changed` of the shared scene socket used to re-read the whole
/// design canvas. A read asked meanwhile is owed once, and runs when the tab is shown again.
#[derive(Debug)]
pub struct HiddenGate {
    shown: bool,
    owed: bool,
}

impl HiddenGate {
    pub fn new(shown: bool) -> Self {
        Self { shown, owed: false }
    }

    /// A read was asked: whether to run it now (otherwise it is owed until the tab shows).
    pub fn request(&mut self) -> bool {
        self.owed |= !self.shown;
        self.shown
    }

    /// The tab was shown or hidden: whether a read owed from while hidden runs now.
    pub fn set_shown(&mut self, shown: bool) -> bool {
        self.shown = shown;
        shown && std::mem::take(&mut self.owed)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use cboard_core::scene::SceneOp;

    #[test]
    fn hidden_gate_defers_reads_and_owes_one_on_show() {
        let mut g = HiddenGate::new(false);
        assert!(!g.request(), "no read while the Canvas tab is hidden");
        assert!(!g.request());
        assert!(!g.set_shown(false), "still hidden: nothing to run");
        assert!(g.set_shown(true), "shown: the owed read runs, once");
        assert!(!g.set_shown(true));
        assert!(g.request(), "shown: reads run at once");
        assert!(
            !g.set_shown(false) && !g.set_shown(true),
            "nothing owed after a served read"
        );
    }

    #[test]
    fn hidden_gate_with_nothing_asked_owes_nothing() {
        let mut g = HiddenGate::new(true);
        assert!(!g.set_shown(false));
        assert!(!g.set_shown(true), "no read was asked while hidden");
        let mut g = HiddenGate::new(false);
        assert!(
            !g.set_shown(true),
            "a Canvas that never asked is not refetched"
        );
    }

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
        assert!(create_ops(Tool::Hand, "c", &b).is_none());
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
        assert_eq!(one("opacity", "50%"), Some(json!(0.5)), "typed in percent");
        assert_eq!(one("opacity", " 25 "), Some(json!(0.25)));
        assert_eq!(one("opacity", "170"), Some(json!(1.0)));
        assert_eq!(one("opacity", "-3%"), Some(json!(0.0)));
        assert!(field_ops(r, "opacity", "half").is_none());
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
    fn opacity_shows_in_percent() {
        let s = DesignScene::new(
            &resp(
                json!([{"id": "a", "kind": "VectorPath", "parent": "c", "position": 0,
                    "meta": {"x": 0, "y": 0, "w": 10, "h": 10, "opacity": 0.255}}]),
                false,
            ),
            "c",
        );
        assert_eq!(field_value(s.get("a").unwrap(), "opacity"), "26%");
        assert_eq!(field_value(scene().get("r").unwrap(), "opacity"), "");
    }

    /// #327: the middle button pans whatever is under it and whatever tool is active.
    #[test]
    fn presses_route_by_button() {
        for tool in [
            Tool::Select,
            Tool::Hand,
            Tool::Frame,
            Tool::Rect,
            Tool::Ellipse,
            Tool::Text,
        ] {
            assert_eq!(press_action(1, tool), Press::Pan, "{tool:?} middle");
            for other in [2, 3, 4, 5, -1] {
                assert_eq!(press_action(other, tool), Press::Ignore, "{tool:?} {other}");
            }
        }
        assert_eq!(press_action(0, Tool::Select), Press::Primary);
        assert_eq!(press_action(0, Tool::Frame), Press::Primary);
        assert_eq!(press_action(0, Tool::Hand), Press::Pan);
    }

    #[test]
    fn dock_shortcuts() {
        assert_eq!(Tool::for_key("v"), Some(Tool::Select));
        assert_eq!(Tool::for_key("H"), Some(Tool::Hand));
        assert_eq!(Tool::for_key("o"), Some(Tool::Ellipse));
        assert_eq!(Tool::for_key("x"), None);
        assert_eq!(Tool::for_key("Enter"), None);
        assert!(!Tool::Select.creates() && !Tool::Hand.creates() && Tool::Text.creates());
    }

    #[test]
    fn layer_names_and_icons() {
        let s = scene();
        let f1 = s.get("f1").unwrap();
        assert_eq!(
            (f1.name(), f1.label(), f1.icon()),
            ("Frame".into(), "Frame".into(), Icon::Frame)
        );
        let t = s.get("t").unwrap();
        assert_eq!(
            (t.name(), t.label(), t.icon()),
            ("Hello".into(), "Text · Hello".into(), Icon::Type)
        );
        assert_eq!(s.get("e").unwrap().icon(), Icon::Ellipse);
    }

    #[test]
    fn page_create_gate_defers_until_pages_load() {
        let mut g = PageCreateGate::default();
        assert!(!g.request(), "defers before pages load");
        assert!(g.is_pending());
        assert!(g.on_pages_loaded(), "runs deferred create once loaded");
        assert!(!g.is_pending());
        assert!(!g.on_pages_loaded(), "does not fire twice");
        assert!(g.request(), "subsequent creates run immediately");
    }

    #[test]
    fn align_within_the_parent_frame() {
        let s = scene();
        // r: 50x50 at (10,20) in f1 (400x300).
        let v = |a| {
            s.align_ops("r", a)
                .map(|o| (o[0]["key"].clone(), o[0]["value"].clone()))
        };
        assert_eq!(v(Align::Left), Some((json!("x"), json!(0.0))));
        assert_eq!(v(Align::HCenter), Some((json!("x"), json!(175.0))));
        assert_eq!(v(Align::Right), Some((json!("x"), json!(350.0))));
        assert_eq!(v(Align::Top), Some((json!("y"), json!(0.0))));
        assert_eq!(v(Align::VCenter), Some((json!("y"), json!(125.0))));
        assert_eq!(v(Align::Bottom), Some((json!("y"), json!(250.0))));
        assert_eq!(s.align_ops("f1", Align::Left), None, "page root has no box");
        assert_eq!(
            s.align_ops("under-agent", Align::Left),
            None,
            "parent has no box"
        );
        assert_eq!(Align::parse("vcenter"), Some(Align::VCenter));
        assert_eq!(Align::parse("middle"), None);
        let _: Vec<SceneOp> =
            serde_json::from_value(s.align_ops("r", Align::Top).unwrap()).unwrap();
    }

    #[test]
    fn bounds_and_fit() {
        let s = scene();
        assert_eq!(s.bounds(), Some(Aabb::from_xywh(100.0, 0.0, 600.0, 400.0)));
        assert!(!s.is_empty());
        let empty = DesignScene::new(&resp(json!([]), false), "c");
        assert!(empty.is_empty() && empty.bounds().is_none());
        // 600x400 content in an 800x500 view with 50 px padding: limited by height (400/400).
        let cam = fit_camera(
            &Aabb::from_xywh(100.0, 0.0, 600.0, 400.0),
            800.0,
            500.0,
            50.0,
        );
        assert_eq!(cam.zoom(), 1.0);
        let tl = cam.world_to_screen(Point::new(100.0, 0.0));
        assert_eq!((tl.x, tl.y), (100.0, 50.0), "centred");
        // Big content zooms out; tiny content is not blown up past 100%.
        let big = fit_camera(
            &Aabb::from_xywh(0.0, 0.0, 4000.0, 1000.0),
            800.0,
            500.0,
            0.0,
        );
        assert_eq!(big.zoom(), 0.2);
        let tiny = fit_camera(&Aabb::from_xywh(0.0, 0.0, 1.0, 1.0), 800.0, 500.0, 0.0);
        assert_eq!(tiny.zoom(), 1.0);
    }

    #[test]
    fn pages_create_rename_and_list() {
        let ops = create_page_ops("Page 2");
        let parsed: Vec<SceneOp> = serde_json::from_value(ops.clone()).unwrap();
        assert!(
            matches!(&parsed[0], SceneOp::Create { kind: SceneNodeKind::SpatialCanvas, parent: None, meta, .. } if meta["surface"] == "design" && meta["title"] == "Page 2")
        );
        let reply = json!({"applied": 1, "created": [{"client_id": "new-page", "node_id": "9@1"}]});
        assert_eq!(created_page(&ops, &reply), Some("9@1".into()));
        assert_eq!(created_page(&create_design_canvas_ops(), &reply), None);
        assert_eq!(created_page(&ops, &json!({"applied": 1})), None);

        let pages = |titles: &[&str]| -> Vec<DesignPage> {
            titles
                .iter()
                .enumerate()
                .map(|(i, t)| DesignPage {
                    id: i.to_string(),
                    title: (*t).into(),
                })
                .collect()
        };
        assert_eq!(next_page_title(&pages(&["Design"])), "Page 2");
        assert_eq!(next_page_title(&pages(&["Design", "Page 3"])), "Page 4");
        let p = &pages(&["Design"])[0];
        assert_eq!(rename_page_ops(p, "  "), None);
        assert_eq!(rename_page_ops(p, "Design"), None);
        assert_eq!(
            rename_page_ops(p, " Wireframes "),
            Some(json!([{"op": "set_meta", "node": "0", "key": "title", "value": "Wireframes"}]))
        );

        // An older server sends ids only; a newer one titles them.
        let mut r = resp(json!([]), false);
        assert_eq!(
            pages_of(&r),
            vec![DesignPage {
                id: "c".into(),
                title: String::new()
            }]
        );
        r.design_pages = vec![DesignPage {
            id: "c".into(),
            title: "Design".into(),
        }];
        assert_eq!(pages_of(&r)[0].title, "Design");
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
