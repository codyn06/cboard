//! Components on the canvas (#411). The layers inside a copy are virtual: built from its main
//! when the scene is read (the rule is [`cboard_core::component`]), never written. Edits aimed at
//! one become overrides on the copy.

use super::{
    is_resize, meta_num, DesignPage, DesignScene, GroupRefusal, SceneNode, DEFAULT_SIZE, LINK_TO,
    MIN_SIZE,
};
use cboard_canvas::flags::{HIDDEN, LOCKED};
use cboard_canvas::{Aabb, Point};
use cboard_core::component::{
    is_virtual, override_key, parse_override_key, split_virtual, CopyState, Prop, COMPONENT,
    DELETED, KIT, STACK,
};
use cboard_core::layout;
use cboard_core::scene::{SceneNodeKind, SceneOp, PROTECTED_META};
use cboard_core::{style::Styles, ui_kit};
use serde::Deserialize;
use serde_json::{json, Map, Value};
use std::collections::HashMap;

/// How an icon is named where a component is placed: `icon:<name>`.
pub const ICON_PREFIX: &str = "icon:";
const ICON_SIDE: f64 = 24.0;
const ICON_INK: &str = "#111827";

/// The scene reply as sent: the mains arrive apart and are kept with the other nodes.
#[derive(Deserialize)]
pub(super) struct SceneWire {
    #[serde(default)]
    nodes: Vec<SceneNode>,
    #[serde(default)]
    component_nodes: Vec<SceneNode>,
    #[serde(default)]
    truncated: bool,
    #[serde(default)]
    canvases: Vec<String>,
    #[serde(default)]
    designs: Vec<String>,
    #[serde(default)]
    design_pages: Vec<DesignPage>,
    #[serde(default)]
    styles: Styles,
    #[serde(default)]
    revision: Option<u64>,
}

impl From<SceneWire> for super::SceneResponse {
    fn from(wire: SceneWire) -> Self {
        let mut nodes = wire.nodes;
        nodes.extend(wire.component_nodes);
        Self {
            nodes,
            truncated: wire.truncated,
            canvases: wire.canvases,
            designs: wire.designs,
            design_pages: wire.design_pages,
            styles: wire.styles,
            revision: wire.revision,
        }
    }
}

/// Why a selection cannot become a component.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ComponentRefusal {
    Nothing,
    AlreadyMain,
    Placement,
}

/// A component the project can place.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Component {
    pub id: String,
    pub title: String,
    /// The UI kit item it was made from.
    pub kit: Option<String>,
}

fn set(node: &str, key: impl Into<String>, value: Value) -> SceneOp {
    SceneOp::SetMeta {
        node: node.to_owned(),
        key: key.into(),
        value,
    }
}

fn targets_a_copy(op: &SceneOp) -> bool {
    match op {
        SceneOp::Create { parent, .. } => parent.as_deref().is_some_and(is_virtual),
        SceneOp::Move { node, parent, .. } => {
            is_virtual(node) || parent.as_deref().is_some_and(is_virtual)
        }
        SceneOp::Delete { node }
        | SceneOp::SetMeta { node, .. }
        | SceneOp::EditText { node, .. }
        | SceneOp::Mark { node, .. }
        | SceneOp::ApplyStyle { node, .. } => is_virtual(node),
        SceneOp::SetStyle { .. } | SceneOp::RenameStyle { .. } | SceneOp::DeleteStyle { .. } => {
            false
        }
    }
}

fn kit_of(meta: &Value) -> Option<&str> {
    meta.get(KIT).and_then(Value::as_str)
}

fn is_deleted(meta: &Value) -> bool {
    meta.get(DELETED) == Some(&Value::Bool(true))
}

impl DesignScene {
    /// What `ops` become before they are written: an edit of a layer inside a copy turns into an
    /// override on the copy, and deleting a main takes it off the page instead.
    pub fn component_ops(&self, ops: Vec<SceneOp>) -> Vec<SceneOp> {
        let mut out: Vec<SceneOp> = Vec::with_capacity(ops.len());
        for op in ops {
            match &op {
                SceneOp::SetMeta { node, key, value } if is_virtual(node) => {
                    // Text is edited as text; nothing else about such a layer is stored.
                    let prop = Prop::parse(key).filter(|p| *p != Prop::Text);
                    if let (Some(prop), Some((copy, path))) = (prop, split_virtual(node)) {
                        out.push(set(copy, override_key(path, prop), value.clone()));
                    }
                }
                SceneOp::EditText {
                    node,
                    pos,
                    delete,
                    insert,
                } if is_virtual(node) => {
                    let (Some((copy, path)), Some(layer)) = (split_virtual(node), self.get(node))
                    else {
                        continue;
                    };
                    let chars: Vec<char> = layer.node.text.chars().collect();
                    let start = (*pos).min(chars.len());
                    let end = start.saturating_add(*delete).min(chars.len());
                    let mut text: String = chars[..start].iter().collect();
                    text.push_str(insert);
                    text.extend(&chars[end..]);
                    out.push(set(copy, override_key(path, Prop::Text), json!(text)));
                }
                SceneOp::Delete { node } if !is_virtual(node) => {
                    let mains: Vec<String> = std::iter::once(node.clone())
                        .chain(self.descendants(node))
                        .filter(|id| {
                            !is_virtual(id)
                                && self
                                    .get(id)
                                    .is_some_and(|l| l.kind == Some(SceneNodeKind::ComponentMaster))
                        })
                        .collect();
                    let keeps_target = mains.contains(node);
                    for main in mains {
                        out.push(SceneOp::Move {
                            node: main.clone(),
                            parent: None,
                            index: None,
                        });
                        out.push(set(&main, DELETED, json!(true)));
                    }
                    if !keeps_target {
                        out.push(op);
                    }
                }
                op if targets_a_copy(op) => {}
                _ => out.push(op),
            }
        }
        out
    }

    pub fn create_component_ops(
        &self,
        ids: &[String],
        client_id: &str,
    ) -> Result<Vec<SceneOp>, ComponentRefusal> {
        let roots = self.effective_roots(ids);
        if roots.is_empty() || roots.iter().any(|id| is_virtual(id)) {
            return Err(ComponentRefusal::Nothing);
        }
        let only = match roots.as_slice() {
            [id] => self.get(id),
            _ => None,
        };
        if only.is_some_and(|l| l.kind == Some(SceneNodeKind::ComponentMaster)) {
            return Err(ComponentRefusal::AlreadyMain);
        }
        let title = only
            .and_then(|l| l.node.meta.get("title").and_then(Value::as_str))
            .filter(|t| !t.trim().is_empty())
            .map(str::to_owned)
            .unwrap_or_else(|| format!("Component {}", self.components().len() + 1));
        let mut ops = self.group_ops(&roots, client_id).map_err(|e| match e {
            GroupRefusal::Nothing => ComponentRefusal::Nothing,
            GroupRefusal::Placement => ComponentRefusal::Placement,
        })?;
        let Some(SceneOp::Create {
            kind, parent, meta, ..
        }) = ops.first_mut()
        else {
            return Err(ComponentRefusal::Nothing);
        };
        let parent = parent.as_deref().unwrap_or_default();
        let around = if parent == self.root {
            Some(SceneNodeKind::SpatialCanvas)
        } else {
            self.get(parent).and_then(|l| l.kind)
        };
        if !SceneNodeKind::ComponentMaster.allowed_under(around) {
            return Err(ComponentRefusal::Placement);
        }
        *kind = SceneNodeKind::ComponentMaster;
        meta.insert("title".to_owned(), json!(title));
        // Made from a stack it hugs it, so its copies are as long as what they say.
        if only.is_some_and(|l| self.is_stack(&l.node.id)) {
            for (key, value) in [
                (layout::LAYOUT, "row"),
                (layout::WIDTH_MODE, "fit"),
                (layout::HEIGHT_MODE, "fit"),
            ] {
                meta.insert(key.to_owned(), json!(value));
            }
        }
        Ok(ops)
    }

    /// Turns each selected copy into ordinary layers that look as it does: a group, or a frame
    /// when the copy's own box paints something or is a stack. Copies inside it stay copies.
    pub fn detach_ops(
        &self,
        ids: &[String],
        mut client_id: impl FnMut() -> String,
    ) -> Vec<SceneOp> {
        let mut ops = Vec::new();
        for id in self.effective_roots(ids) {
            let Some(at) = self.layer_index(&id).filter(|_| !is_virtual(&id)) else {
                continue;
            };
            let layer = &self.layers()[at];
            let Some(copy) = layer.copy.as_ref().filter(|c| c.state == CopyState::Ready) else {
                continue;
            };
            let shown = &copy.shown;
            let painted = ["fill", "stroke"].iter().any(|k| {
                shown
                    .get(k)
                    .and_then(Value::as_str)
                    .is_some_and(|v| v != "none")
            });
            let mut meta = Map::new();
            let mut keep = vec!["x", "y", "w", "h", "opacity", HIDDEN, LOCKED];
            keep.extend([layout::WIDTH_MODE, layout::HEIGHT_MODE, layout::ABSOLUTE]);
            keep.extend([LINK_TO, "fill_style", "stroke_style"]);
            let stack = shown.get(layout::LAYOUT).is_some();
            if stack {
                keep.extend(STACK);
            }
            if painted || stack {
                keep.extend(["fill", "stroke", "stroke_width", "radius"]);
                // A frame left without them would paint its own.
                meta.insert("fill".to_owned(), json!("none"));
                meta.insert("stroke".to_owned(), json!("none"));
            }
            for key in keep {
                meta.extend(shown.get(key).map(|v| (key.to_owned(), v.clone())));
            }
            meta.insert("title".to_owned(), json!(layer.name()));
            let root = client_id();
            let siblings = self
                .layers()
                .iter()
                .filter(|l| l.parent() == layer.parent() && !is_virtual(&l.node.id));
            ops.push(SceneOp::Create {
                kind: if painted || stack {
                    SceneNodeKind::Frame
                } else {
                    SceneNodeKind::Group
                },
                parent: Some(layer.parent().to_owned()),
                index: siblings.map(|l| l.node.id.as_str()).position(|s| s == id),
                client_id: Some(root.clone()),
                meta,
                text: None,
            });
            let mut made: HashMap<&str, String> = HashMap::from([(id.as_str(), root)]);
            for inner in self.layers()[at + 1..]
                .iter()
                .take_while(|l| l.depth > layer.depth)
            {
                // The layers of a copy inside stay that copy's.
                let (Some(parent), Some(kind)) = (made.get(inner.parent()), inner.kind) else {
                    continue;
                };
                let parent = format!("${parent}");
                let cid = client_id();
                let mut meta = inner.node.meta.as_object().cloned().unwrap_or_default();
                meta.retain(|k, _| !PROTECTED_META.contains(&k.as_str()));
                ops.push(SceneOp::Create {
                    kind,
                    parent: Some(parent),
                    index: None,
                    client_id: Some(cid.clone()),
                    meta,
                    text: kind.has_text().then(|| inner.node.text.clone()),
                });
                if kind != SceneNodeKind::ComponentInstance {
                    made.insert(&inner.node.id, cid);
                }
            }
            ops.push(SceneOp::Delete { node: id.clone() });
        }
        ops
    }

    /// Removes what the selected copies, or layers inside one, override.
    pub fn reset_ops(&self, ids: &[String]) -> Vec<SceneOp> {
        let mut ops = Vec::new();
        for id in ids {
            let (copy, below) =
                split_virtual(id).map_or((id.as_str(), None), |(c, p)| (c, Some(p)));
            let meta = self.get(copy).and_then(|l| l.node.meta.as_object());
            for key in meta.into_iter().flat_map(Map::keys) {
                let Some((path, _)) = parse_override_key(key) else {
                    continue;
                };
                let under = below.is_none_or(|b| {
                    path.strip_prefix(b)
                        .is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))
                });
                if under {
                    ops.push(set(copy, key.as_str(), Value::Null));
                }
            }
        }
        ops
    }

    /// The writes that put a copy of `component` (a main's id or `kit:<key>`) at `at`.
    pub fn place_ops(&self, component: &str, at: Point, client_id: &str) -> Vec<SceneOp> {
        if let Some(icon) = component.strip_prefix(ICON_PREFIX) {
            return self.icon_ops(icon, at, client_id);
        }
        let item = component
            .starts_with(ui_kit::PREFIX)
            .then(|| ui_kit::find(component))
            .flatten();
        let made = item.and_then(|item| {
            self.components()
                .into_iter()
                .find(|c| c.kit.as_deref() == Some(item.key))
        });
        let of = made.map_or_else(|| component.to_owned(), |c| c.id);
        let (parent, origin) = self.parent_at(at);
        let index = self.insert_index(&parent, at);
        let meta = [
            (COMPONENT, json!(of)),
            ("x", json!((at.x - origin.x).round())),
            ("y", json!((at.y - origin.y).round())),
        ];
        vec![SceneOp::Create {
            kind: SceneNodeKind::ComponentInstance,
            parent: Some(parent),
            index,
            client_id: Some(client_id.to_owned()),
            meta: meta.into_iter().map(|(k, v)| (k.to_owned(), v)).collect(),
            text: None,
        }]
    }

    /// A new icon layer with its corner at `at`. In a frame, which is light, it is dark, and an
    /// older cboard shows an outlined box. On the page it has no colour of its own, so it follows
    /// the theme.
    fn icon_ops(&self, icon: &str, at: Point, client_id: &str) -> Vec<SceneOp> {
        let (parent, origin) = self.parent_at(at);
        let index = self.insert_index(&parent, at);
        let mut meta = vec![
            ("shape", json!("icon")),
            ("icon", json!(icon)),
            ("x", json!((at.x - origin.x).round())),
            ("y", json!((at.y - origin.y).round())),
            ("w", json!(ICON_SIDE)),
            ("h", json!(ICON_SIDE)),
            ("stroke_width", json!(cboard_export::icons::STROKE_WIDTH)),
        ];
        if parent != self.root {
            meta.extend([("fill", json!("none")), ("stroke", json!(ICON_INK))]);
        }
        vec![SceneOp::Create {
            kind: SceneNodeKind::VectorPath,
            parent: Some(parent),
            index,
            client_id: Some(client_id.to_owned()),
            meta: meta.into_iter().map(|(k, v)| (k.to_owned(), v)).collect(),
            text: None,
        }]
    }

    /// The size a new copy of `component` takes.
    pub fn component_size(&self, component: &str) -> (f64, f64) {
        if component.starts_with(ICON_PREFIX) {
            return (ICON_SIDE, ICON_SIDE);
        }
        if let Some(item) = component
            .starts_with(ui_kit::PREFIX)
            .then(|| ui_kit::find(component))
            .flatten()
        {
            return (item.w, item.h);
        }
        let node = self.get(component).map(|l| &l.node);
        let meta = node
            .or_else(|| self.library.get(component))
            .map(|n| &n.meta);
        let side = |key, or| meta.and_then(|m| meta_num(m, key)).unwrap_or(or);
        (side("w", DEFAULT_SIZE.0), side("h", DEFAULT_SIZE.1))
    }

    /// Where the layers inside copy `id` show while its box is dragged to `world`.
    pub fn scaled_copy(&self, id: &str, world: Aabb) -> Vec<(String, Aabb)> {
        let (Some(at), Some(layer)) = (self.layer_index(id), self.get(id)) else {
            return Vec::new();
        };
        let Some(old) = layer.world.filter(|_| layer.copy.is_some()) else {
            return Vec::new();
        };
        let ratio = |new: f64, old: f64| if old > 0.0 { new / old } else { 1.0 };
        let (sx, sy) = (
            ratio(world.width(), old.width()),
            ratio(world.height(), old.height()),
        );
        self.layers()[at + 1..]
            .iter()
            .take_while(|l| l.depth > layer.depth)
            .filter_map(|l| {
                let b = l.world?;
                let scaled = Aabb::from_xywh(
                    world.min.x + (b.min.x - old.min.x) * sx,
                    world.min.y + (b.min.y - old.min.y) * sy,
                    b.width() * sx,
                    b.height() * sy,
                );
                Some((l.node.id.clone(), scaled))
            })
            .collect()
    }

    pub(super) fn copy_geometry_ops(&self, id: &str, new_local: &Aabb) -> Option<Vec<SceneOp>> {
        let old = self.get(id)?.local?;
        let next = [
            new_local.min.x.round(),
            new_local.min.y.round(),
            new_local.width().max(MIN_SIZE).round(),
            new_local.height().max(MIN_SIZE).round(),
        ];
        if !next.iter().all(|v| v.is_finite()) {
            return None;
        }
        let [x, y, w, h] = next;
        let mut ops = Vec::new();
        for (key, value, was) in [("x", x, old.min.x), ("y", y, old.min.y)] {
            if (value - was).abs() > 1e-9 {
                ops.push(set(id, key, json!(value)));
            }
        }
        // A copy stores both sides or neither.
        if is_resize(&old, &Aabb::from_xywh(x, y, w, h)) {
            ops.push(set(id, "w", json!(w)));
            ops.push(set(id, "h", json!(h)));
        }
        (!ops.is_empty()).then_some(ops)
    }

    /// The components that are not deleted, by title.
    pub fn components(&self) -> Vec<Component> {
        let mut out: Vec<Component> = self
            .layers()
            .iter()
            .map(|l| &l.node)
            .chain(&self.library.nodes)
            .filter(|n| {
                n.kind == SceneNodeKind::ComponentMaster.as_str()
                    && !is_virtual(&n.id)
                    && !is_deleted(&n.meta)
            })
            .map(|n| Component {
                id: n.id.clone(),
                title: n
                    .meta
                    .get("title")
                    .and_then(Value::as_str)
                    .filter(|t| !t.trim().is_empty())
                    .unwrap_or("Component")
                    .to_owned(),
                kit: kit_of(&n.meta).map(str::to_owned),
            })
            .collect();
        out.sort_by(|a, b| (&a.title, &a.id).cmp(&(&b.title, &b.id)));
        out
    }

    /// The canvas page a main lies on: `None` for one at the scene root or not loaded.
    pub fn page_of(&self, id: &str) -> Option<String> {
        if self.get(id).is_some() {
            return Some(self.root.clone());
        }
        let mut at = self.library.get(id)?;
        for _ in 0..self.library.nodes.len() {
            match at.parent.as_deref() {
                Some(p) if p == self.root => return Some(self.root.clone()),
                Some(p) => at = self.library.get(p)?,
                None => break,
            }
        }
        (at.kind == SceneNodeKind::SpatialCanvas.as_str()).then(|| at.id.clone())
    }

    /// The writes that put a main that is on no page (a kit or a deleted one) onto this page at
    /// `at`, so it can be edited.
    pub fn bring_main_ops(&self, id: &str, at: Point) -> Vec<SceneOp> {
        let Some(main) = self.library.get(id) else {
            return Vec::new();
        };
        let mut ops = vec![
            SceneOp::Move {
                node: id.to_owned(),
                parent: Some(self.root.clone()),
                index: None,
            },
            set(id, "x", json!(at.x.round())),
            set(id, "y", json!(at.y.round())),
        ];
        if is_deleted(&main.meta) {
            ops.push(set(id, DELETED, Value::Null));
        }
        ops
    }
}

/// A copy of a kit item that has no main yet names it `kit:<key>`, which the server answers
/// with a main. Until the reply is read, one stands in here so the copy shows at once.
pub(super) fn with_kit_main(nodes: &mut Vec<SceneNode>, mut node: SceneNode) -> SceneNode {
    let item = (node.kind == SceneNodeKind::ComponentInstance.as_str())
        .then(|| node.meta.get(COMPONENT).and_then(Value::as_str))
        .flatten()
        .filter(|c| c.starts_with(ui_kit::PREFIX))
        .and_then(ui_kit::find);
    let Some(item) = item else {
        return node;
    };
    let made = nodes.iter().find(|n| {
        n.kind == SceneNodeKind::ComponentMaster.as_str()
            && kit_of(&n.meta) == Some(item.key)
            && !is_deleted(&n.meta)
    });
    let id = match made {
        Some(main) => main.id.clone(),
        None => {
            let id = format!("kit-{}@0", item.key);
            for (i, op) in item.main_ops("main").into_iter().enumerate() {
                let SceneOp::Create {
                    kind, meta, text, ..
                } = op
                else {
                    continue;
                };
                nodes.push(SceneNode {
                    id: if i == 0 {
                        id.clone()
                    } else {
                        format!("kit-{}-{i}@0", item.key)
                    },
                    kind: kind.as_str().to_owned(),
                    parent: (i > 0).then(|| id.clone()),
                    position: i as i64,
                    title: String::new(),
                    text: text.unwrap_or_default(),
                    meta: Value::Object(meta),
                });
            }
            id
        }
    };
    if let Some(meta) = node.meta.as_object_mut() {
        meta.insert(COMPONENT.to_owned(), Value::String(id));
    }
    node
}

#[cfg(test)]
mod tests;
