use crate::color_picker::rgba_of;
pub use crate::color_picker::{parse_css_color, parse_css_color_or_none, ParsedCssColor};
use cboard_canvas::design::{world_boxes, LocalNode};
use cboard_canvas::flags::{hidden_ids, locked_ids, HIDDEN, LOCKED};
use cboard_canvas::{bounds_from_meta, Aabb, Camera, Item, Point, SceneIndex, MAX_ZOOM, MIN_ZOOM};
use cboard_core::component::{self, is_virtual, CopyInfo, CopyState};
use cboard_core::layout::LAYOUT;
use cboard_core::{
    scene::{SceneNodeKind, SceneOp, MAX_READ_ROWS, PROTECTED_META},
    style::Styles,
    undo::{CreatedNode, MarkRun, NodeState, SceneSnapshot},
};
use cboard_export::canvas::{self, shape_of};
#[cfg(test)]
use gpui_kit::rgba;
use gpui_kit::Rgba;
use serde::Deserialize;
use serde_json::{json, Map, Value};
use std::collections::{HashMap, HashSet};

mod flags;
pub use components::{Component, ComponentRefusal, ICON_PREFIX};
pub use flags::Flag;
mod columns;
mod components;
mod css;
#[cfg(test)]
mod equivalence;
mod frames;
pub use columns::{
    column_count, column_space, columns_shown, frame_columns, COLUMNS_SHOWN, COLUMN_COUNT,
    COLUMN_GUTTER, COLUMN_MARGIN, MAX_COLUMN_SPACE,
};
mod grid;
pub use grid::{
    grid_color, grid_lines, grid_shown, grid_size, GRID_COLOR, GRID_SIZE, MAX_GRID_SIZE,
};
mod groups;
mod layout;
pub use frames::{preset_frame_ops, DevicePreset, DEVICE_PRESETS};
pub use groups::GroupRefusal;
pub use layout::StackDrop;
mod links;
pub use links::{screen_camera, Arrow, History, Link, LINK_TO, MAX_ARROWS};
mod styles;
pub use styles::{style_text, StyleAction};

pub const ZOOM_STEP: f64 = 1.25;
pub const FIT_PAD: f64 = 48.0;
pub const ZOOM_TO_FRAME_PAD: f64 = 72.0;
pub const MIN_SIZE: f64 = 4.0;
pub const DEFAULT_SIZE: (f64, f64) = (160.0, 100.0);
pub const DEFAULT_TEXT_SIZE: (f64, f64) = (180.0, 36.0);
pub use cboard_export::canvas::MAX_RADIUS;
const GRID_CELL: f64 = 256.0;

fn round_clean(v: f64) -> f64 {
    let r = v.round();
    if r == 0.0 {
        0.0
    } else {
        r
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum CanvasTool {
    #[default]
    Select,
    Hand,
    Frame,
    Rect,
    Ellipse,
    Text,
}

impl CanvasTool {
    pub const ALL: [CanvasTool; 6] = [
        CanvasTool::Select,
        CanvasTool::Hand,
        CanvasTool::Frame,
        CanvasTool::Rect,
        CanvasTool::Ellipse,
        CanvasTool::Text,
    ];

    pub fn creates(self) -> bool {
        !matches!(self, Self::Select | Self::Hand)
    }

    pub fn shortcut(self) -> &'static str {
        match self {
            Self::Select => "V",
            Self::Hand => "H",
            Self::Frame => "F",
            Self::Rect => "R",
            Self::Ellipse => "O",
            Self::Text => "T",
        }
    }

    pub fn for_key(key: &str) -> Option<Self> {
        Self::ALL
            .into_iter()
            .find(|t| t.shortcut().eq_ignore_ascii_case(key))
    }
}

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
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct DesignPage {
    pub id: String,
    #[serde(default)]
    pub title: String,
}

impl DesignPage {
    pub fn display_title(&self) -> &str {
        if self.title.trim().is_empty() {
            "Untitled page"
        } else {
            &self.title
        }
    }
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct CreatedSceneNode {
    #[serde(default)]
    pub client_id: Option<String>,
    #[serde(default)]
    pub node_id: String,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct SceneOpsReply {
    #[serde(default)]
    pub applied: usize,
    #[serde(default)]
    pub created: Vec<CreatedSceneNode>,
    /// The scene's number after this write and right before it (#453); an older server sends none.
    #[serde(default)]
    pub revision: Option<u64>,
    #[serde(default, rename = "previousRevision")]
    pub previous_revision: Option<u64>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(from = "components::SceneWire")]
pub struct SceneResponse {
    pub nodes: Vec<SceneNode>,
    pub truncated: bool,
    pub canvases: Vec<String>,
    pub designs: Vec<String>,
    pub design_pages: Vec<DesignPage>,
    /// Named styles of the project by name.
    pub styles: Styles,
    /// The number of stored writes this read has seen (#453); see [`SceneOpsReply::revision`].
    pub revision: Option<u64>,
}

const NEW_PAGE_CLIENT_ID: &str = "new-page";

/// Returns the first `"Page N"` title not already taken in `pages`.
pub fn next_page_title(pages: &[DesignPage]) -> String {
    (pages.len() + 1..)
        .map(|n| format!("Page {n}"))
        .find(|t| !pages.iter().any(|p| p.title == *t))
        .unwrap_or_else(|| "Page 1".to_owned())
}

pub fn create_page_ops(title: &str) -> Value {
    json!([{
        "op": "create",
        "kind": "SpatialCanvas",
        "client_id": NEW_PAGE_CLIENT_ID,
        "meta": {
            "title": title.trim(),
            "surface": "design"
        }
    }])
}

pub fn created_page_id(reply: &SceneOpsReply) -> Option<String> {
    reply
        .created
        .iter()
        .find(|c| c.client_id.as_deref() == Some(NEW_PAGE_CLIENT_ID))
        .map(|c| c.node_id.clone())
        .filter(|id| !id.is_empty())
}

pub fn rename_page_ops(page: &DesignPage, title: &str) -> Option<Value> {
    let trimmed = title.trim();
    (!trimmed.is_empty() && trimmed != page.title).then(|| {
        json!([{
            "op": "set_meta",
            "node": page.id,
            "key": "title",
            "value": trimmed
        }])
    })
}

pub fn delete_page_ops(page_id: &str) -> Value {
    json!([{ "op": "delete", "node": page_id }])
}

pub fn rename_layer_ops(layer: &Layer, title: &str) -> Option<Vec<SceneOp>> {
    let trimmed = title.trim();
    (!trimmed.is_empty() && trimmed != layer.name()).then(|| {
        vec![SceneOp::SetMeta {
            node: layer.node.id.clone(),
            key: "title".to_owned(),
            value: json!(trimmed),
        }]
    })
}

/// Computes the next active page id after deleting `deleted_id`.
/// If the active page wasn't deleted, it remains active; otherwise prefers the
/// next sibling (or previous if deleting the last entry), or `None` when empty.
pub fn next_page_after_delete(
    pages: &[DesignPage],
    deleted_id: &str,
    active_id: Option<&str>,
) -> Option<String> {
    if let Some(cur) = active_id {
        if cur != deleted_id && pages.iter().any(|p| p.id == cur) {
            return Some(cur.to_owned());
        }
    }
    let idx = pages.iter().position(|p| p.id == deleted_id)?;
    if idx + 1 < pages.len() {
        Some(pages[idx + 1].id.clone())
    } else if idx > 0 {
        Some(pages[idx - 1].id.clone())
    } else {
        None
    }
}

pub use cboard_export::canvas::Shape;

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum PaintColor {
    Default,
    None,
    Fixed(Rgba),
}

#[derive(Debug, Clone)]
pub struct LayerStyle {
    pub opacity: f32,
    pub radius: f32,
    pub fill: PaintColor,
    pub stroke: PaintColor,
    pub stroke_width: f32,
    pub font_size: f32,
    pub frame_title: String,
}

#[derive(Debug, Clone)]
pub struct Layer {
    pub node: SceneNode,
    pub kind: Option<SceneNodeKind>,
    pub shape: Shape,
    pub depth: usize,
    /// Its own flag or one on something around it.
    pub hidden: bool,
    pub locked: bool,
    pub local: Option<Aabb>,
    pub world: Option<Aabb>,
    pub style: LayerStyle,
    /// What a copy of a component shows.
    pub copy: Option<CopyInfo>,
}

impl Layer {
    pub fn parent(&self) -> &str {
        self.node.parent.as_deref().unwrap_or_default()
    }

    pub fn kind_name(&self) -> &str {
        match self.shape {
            _ if self.kind == Some(SceneNodeKind::ComponentInstance) => "Copy",
            _ if self.kind == Some(SceneNodeKind::ComponentMaster) => "Component",
            Shape::Frame => "Frame",
            Shape::Rect => "Rectangle",
            Shape::Ellipse => "Ellipse",
            Shape::Text => "Text",
            Shape::Icon => "Icon",
            Shape::Other => self.node.kind.as_str(),
        }
    }

    pub fn name(&self) -> String {
        let explicit = self
            .node
            .meta
            .get("title")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
            .or_else(|| {
                let t = self.node.title.trim();
                (!t.is_empty()).then(|| t.to_owned())
            });
        let title_or_text = explicit.unwrap_or_else(|| {
            if let Some(copy) = &self.copy {
                match copy.state {
                    CopyState::Missing => "Missing component".to_owned(),
                    _ => copy.title.clone(),
                }
            } else if self.shape == Shape::Text {
                self.node.text.chars().take(24).collect()
            } else if self.shape == Shape::Icon {
                canvas::icon_of(&self.node.meta)
                    .unwrap_or_default()
                    .to_owned()
            } else {
                String::new()
            }
        });
        if title_or_text.trim().is_empty() {
            self.kind_name().to_owned()
        } else {
            title_or_text
        }
    }

    pub fn label(&self) -> String {
        let name = self.name();
        if name == self.kind_name() {
            name
        } else {
            format!("{} · {name}", self.kind_name())
        }
    }
}

pub fn parse_paint_str(raw: &str) -> PaintColor {
    paint_color(canvas::parse_paint(raw))
}

fn paint_color(paint: canvas::Paint) -> PaintColor {
    match paint {
        canvas::Paint::Default => PaintColor::Default,
        canvas::Paint::None => PaintColor::None,
        canvas::Paint::Fixed(c) => PaintColor::Fixed(rgba_of(c)),
    }
}

fn build_layer_style(n: &SceneNode, meta: &Value, shape: Shape) -> LayerStyle {
    let style = canvas::style_of(meta, &n.meta, &n.title, shape);
    LayerStyle {
        opacity: style.opacity,
        radius: style.radius,
        fill: paint_color(style.fill),
        stroke: paint_color(style.stroke),
        stroke_width: style.stroke_width,
        font_size: style.font_size,
        frame_title: style.frame_title,
    }
}

/// Layers as they were when copied, parents before children and siblings bottom to top.
#[derive(Debug, Clone, Default)]
pub struct SceneClip {
    items: Vec<ClipItem>,
}

#[derive(Debug, Clone)]
struct ClipItem {
    kind: SceneNodeKind,
    meta: Map<String, Value>,
    text: Option<String>,
    parent: ClipParent,
}

#[derive(Debug, Clone)]
enum ClipParent {
    /// An earlier item of the same clip.
    Copied(usize),
    /// Where a copied root lived, and that parent's world origin then.
    Outside {
        id: String,
        origin: Option<Point>,
        group: bool,
        hidden: bool,
        locked: bool,
    },
}

impl SceneClip {
    pub fn is_empty(&self) -> bool {
        self.items.is_empty()
    }

    pub fn len(&self) -> usize {
        self.items.len()
    }
}

// How many scenes this thread has built.
#[cfg(test)]
thread_local! {
    // Clippy misreads the const block on this toolchain.
    #[allow(clippy::missing_const_for_thread_local)]
    pub(crate) static BUILDS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

#[derive(Debug, Clone)]
pub struct DesignScene {
    pub root: String,
    pub truncated: bool,
    layers: Vec<Layer>,
    by_id: HashMap<String, usize>,
    children: HashMap<String, Vec<usize>>,
    /// Where the children of each placed layer are measured from.
    origins: HashMap<String, Point>,
    /// Off this page, only mains, what is inside them and what they sit in.
    library: Library,
    pub index: SceneIndex,
    styles: Styles,
}

#[derive(Debug, Clone, Default)]
struct Library {
    nodes: Vec<SceneNode>,
    by_id: HashMap<String, usize>,
    children: HashMap<String, Vec<String>>,
}

impl Library {
    fn new(mut nodes: Vec<SceneNode>) -> Self {
        nodes.sort_by_key(|n| n.position);
        let by_id = nodes
            .iter()
            .enumerate()
            .map(|(i, n)| (n.id.clone(), i))
            .collect();
        let mut children: HashMap<String, Vec<String>> = HashMap::new();
        for n in &nodes {
            if let Some(p) = &n.parent {
                children.entry(p.clone()).or_default().push(n.id.clone());
            }
        }
        Self {
            nodes,
            by_id,
            children,
        }
    }

    fn get(&self, id: &str) -> Option<&SceneNode> {
        self.by_id.get(id).map(|&i| &self.nodes[i])
    }
}

/// The mains among `nodes`, what is inside them and what they sit in. Nothing else off the page
/// is ever read, so keeping it would only cost memory and time in every edit.
fn mains_and_around(nodes: &[&SceneNode]) -> Vec<SceneNode> {
    let mut by_id: HashMap<&str, &SceneNode> = HashMap::new();
    let mut children: HashMap<&str, Vec<&str>> = HashMap::new();
    for n in nodes {
        by_id.insert(&n.id, n);
        if let Some(p) = n.parent.as_deref() {
            children.entry(p).or_default().push(&n.id);
        }
    }
    let mains = || {
        nodes
            .iter()
            .filter(|n| n.kind == SceneNodeKind::ComponentMaster.as_str())
    };
    // Each walk skips what it has seen, so a parent cycle ends.
    let mut inside: HashSet<&str> = HashSet::new();
    let mut stack: Vec<&str> = mains().map(|n| n.id.as_str()).collect();
    while let Some(id) = stack.pop() {
        if inside.insert(id) {
            stack.extend(children.get(id).into_iter().flatten().copied());
        }
    }
    let mut above: HashSet<&str> = HashSet::new();
    for main in mains() {
        let mut at = main.parent.as_deref();
        while let Some(n) = at.and_then(|id| by_id.get(id)) {
            if !above.insert(&n.id) {
                break;
            }
            at = n.parent.as_deref();
        }
    }
    nodes
        .iter()
        .filter(|n| inside.contains(n.id.as_str()) || above.contains(n.id.as_str()))
        .map(|n| (*n).clone())
        .collect()
}

/// Builds the virtual layers of the copies on the page rooted at `root`.
fn expand_copies(root: &str, nodes: &[SceneNode]) -> (component::Expansion, HashSet<String>) {
    let mut children: HashMap<&str, Vec<&SceneNode>> = HashMap::new();
    for n in nodes {
        if let Some(p) = n.parent.as_deref() {
            children.entry(p).or_default().push(n);
        }
    }
    let mut on_page = HashSet::new();
    let mut copies = Vec::new();
    let mut stack: Vec<&str> = vec![root];
    while let Some(id) = stack.pop() {
        for n in children.get(id).into_iter().flatten() {
            if on_page.insert(n.id.clone()) {
                if n.kind == SceneNodeKind::ComponentInstance.as_str() {
                    copies.push(n.id.as_str());
                }
                stack.push(&n.id);
            }
        }
    }
    if copies.is_empty() {
        return (component::Expansion::default(), on_page);
    }
    let sources: Vec<component::Source> = nodes
        .iter()
        .map(|n| component::Source {
            id: &n.id,
            kind: SceneNodeKind::parse(&n.kind),
            parent: n.parent.as_deref(),
            position: n.position,
            meta: &n.meta,
            text: &n.text,
        })
        .collect();
    (component::expand(&sources, &copies), on_page)
}

impl DesignScene {
    pub fn new(resp: &SceneResponse, root: &str) -> Self {
        Self::from_styled_nodes(root, resp.truncated, &resp.nodes, resp.styles.clone())
    }

    pub fn from_nodes(root: &str, truncated: bool, source_nodes: &[SceneNode]) -> Self {
        Self::from_styled_nodes(root, truncated, source_nodes, Styles::new())
    }

    fn from_styled_nodes(
        root: &str,
        truncated: bool,
        source_nodes: &[SceneNode],
        styles: Styles,
    ) -> Self {
        #[cfg(test)]
        BUILDS.with(|n| n.set(n.get() + 1));
        // Before the copies are built, so the layers inside them follow the styles too.
        let source_nodes = &*styles::shown(source_nodes, &styles);
        let (expansion, on_page) = expand_copies(root, source_nodes);
        let inside: Vec<SceneNode> = expansion
            .layers
            .into_iter()
            .map(|v| SceneNode {
                title: v
                    .meta
                    .get("title")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_owned(),
                id: v.id,
                kind: v.kind.as_str().to_owned(),
                parent: Some(v.parent),
                position: v.position,
                text: v.text,
                meta: v.meta,
            })
            .collect();
        let copies = expansion.copies;
        // A copy draws and is placed by what its main gives it, not only by what it stores.
        let shown = |n: &'_ SceneNode| copies.get(&n.id).map(|c| &c.shown);
        let off_page: Vec<&SceneNode> = source_nodes
            .iter()
            .filter(|n| n.id != root && !on_page.contains(&n.id))
            .collect();
        let library = Library::new(mains_and_around(&off_page));
        let all = || {
            source_nodes
                .iter()
                .filter(|n| on_page.contains(&n.id))
                .chain(&inside)
        };
        let mut kids: HashMap<&str, Vec<&SceneNode>> = HashMap::new();
        for n in all() {
            if let Some(p) = n.parent.as_deref() {
                kids.entry(p).or_default().push(n);
            }
        }
        for list in kids.values_mut() {
            list.sort_by_key(|n| n.position);
        }

        let locals: Vec<LocalNode> = all()
            .map(|n| LocalNode {
                id: &n.id,
                parent: n.parent.as_deref(),
                local: if n.kind == SceneNodeKind::Group.as_str() {
                    Some(group_placement(&n.meta))
                } else {
                    bounds_from_meta(shown(n).unwrap_or(&n.meta))
                },
            })
            .collect();
        let world = world_boxes(root, &locals);
        let origins = world
            .iter()
            .map(|(id, b)| ((*id).to_owned(), b.min))
            .collect();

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
            let shape = shape_of(kind, &n.meta);
            let meta = shown(n).unwrap_or(&n.meta);
            let style = build_layer_style(n, meta, shape);
            layers.push(Layer {
                node: n.clone(),
                kind,
                shape,
                depth,
                hidden: false,
                locked: false,
                local: bounds_from_meta(meta),
                world: world.get(n.id.as_str()).copied(),
                style,
                copy: copies.get(&n.id).cloned(),
            });
            if let Some(l) = kids.get(n.id.as_str()) {
                stack.extend(l.iter().rev().map(|c| (*c, depth + 1)));
            }
        }

        groups::measure(&mut layers, &origins, root);

        let flagged = || {
            layers
                .iter()
                .map(|l| (l.node.id.as_str(), l.node.parent.as_deref(), &l.node.meta))
        };
        let shut: Vec<(bool, bool)> = {
            let (hidden, locked) = (hidden_ids(flagged()), locked_ids(flagged()));
            layers
                .iter()
                .map(|l| {
                    let id = l.node.id.as_str();
                    (hidden.contains(id), locked.contains(id))
                })
                .collect()
        };
        for (layer, (hidden, locked)) in layers.iter_mut().zip(shut) {
            (layer.hidden, layer.locked) = (hidden, locked);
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

        // Hidden layers are left out, so nothing draws, hits or snaps to them. A group reaches as
        // far as what it shows.
        let mut shown: HashMap<&str, Aabb> = HashMap::new();
        let mut items = Vec::with_capacity(layers.len());
        for (z, l) in layers.iter().enumerate().rev() {
            let bounds = if l.kind == Some(SceneNodeKind::Group) {
                shown.get(l.node.id.as_str()).copied()
            } else {
                l.world
            };
            let Some(bounds) = bounds.filter(|_| !l.hidden) else {
                continue;
            };
            let around = shown.get(l.parent()).copied();
            if let Some(all) = aabb_union(around.into_iter().chain([bounds])) {
                shown.insert(l.parent(), all);
            }
            items.push(Item {
                id: l.node.id.clone(),
                kind: l.kind,
                z: z as i64,
                bounds,
            });
        }

        Self {
            styles,
            root: root.to_owned(),
            truncated,
            layers,
            by_id,
            children,
            origins,
            library,
            index: SceneIndex::new(GRID_CELL, items),
        }
    }

    pub fn layers(&self) -> &[Layer] {
        &self.layers
    }

    pub fn get(&self, id: &str) -> Option<&Layer> {
        self.by_id.get(id).map(|&i| &self.layers[i])
    }

    /// Flattened layer indices into [`Self::layers`] in Layers-panel order, skipping children
    /// of any collapsed container id (ignored in `frames_only` flat mode so frames stay visible).
    pub fn row_indices_with_collapsed(
        &self,
        frames_only: bool,
        collapsed: &HashSet<String>,
    ) -> Vec<usize> {
        fn walk(
            s: &DesignScene,
            parent: &str,
            frames_only: bool,
            collapsed: &HashSet<String>,
            out: &mut Vec<usize>,
        ) {
            for &i in s.children.get(parent).into_iter().flatten().rev() {
                let layer = &s.layers[i];
                if !frames_only || layer.shape == Shape::Frame {
                    out.push(i);
                }
                if frames_only || !collapsed.contains(&layer.node.id) {
                    walk(s, &layer.node.id, frames_only, collapsed, out);
                }
            }
        }
        let mut out = Vec::with_capacity(self.layers.len());
        walk(self, &self.root, frames_only, collapsed, &mut out);
        out
    }

    pub fn has_children(&self, id: &str) -> bool {
        self.children.get(id).is_some_and(|c| !c.is_empty())
    }

    pub fn ancestors(&self, id: &str) -> Vec<String> {
        let mut out = Vec::new();
        let mut cur = self.get(id).map(Layer::parent);
        let mut hops = 0usize;
        while let Some(p) = cur {
            if p.is_empty() || p == self.root || hops > 1024 {
                break;
            }
            out.push(p.to_owned());
            cur = self.get(p).map(Layer::parent);
            hops += 1;
        }
        out
    }

    pub fn descendants(&self, id: &str) -> Vec<String> {
        let mut out = Vec::new();
        let mut stack: Vec<usize> = self
            .children
            .get(id)
            .into_iter()
            .flatten()
            .copied()
            .collect();
        while let Some(idx) = stack.pop() {
            let cid = &self.layers[idx].node.id;
            out.push(cid.clone());
            if let Some(kids) = self.children.get(cid) {
                stack.extend(kids.iter().copied());
            }
        }
        out
    }

    /// Deduplicates `ids` and drops any node whose strict ancestor is also in `ids`.
    pub fn effective_roots(&self, ids: &[String]) -> Vec<String> {
        let mut unique: Vec<String> = Vec::new();
        let mut seen = HashSet::new();
        for id in ids {
            if self.by_id.contains_key(id) && seen.insert(id.clone()) {
                unique.push(id.clone());
            }
        }
        let all: HashSet<String> = unique.iter().cloned().collect();
        unique
            .into_iter()
            .filter(|id| !self.ancestors(id).iter().any(|a| all.contains(a)))
            .collect()
    }

    pub fn can_restructure(&self) -> bool {
        !self.truncated
    }

    pub fn parent_origin(&self, id: &str) -> Option<Point> {
        self.origin(self.get(id)?.parent())
    }

    /// Where the children of `id` are measured from.
    fn origin(&self, id: &str) -> Option<Point> {
        if id == self.root {
            return Some(Point::new(0.0, 0.0));
        }
        self.origins.get(id).copied()
    }

    pub fn parent_at(&self, p: Point) -> (String, Point) {
        self.index
            .visible(&Aabb::from_corners(p, p))
            .into_iter()
            .rev()
            // A new layer in a locked frame could not be picked up again.
            .find(|i| {
                i.kind == Some(SceneNodeKind::Frame)
                    && !is_virtual(&i.id)
                    && self.get(&i.id).is_some_and(|l| !l.locked)
            })
            .map(|i| (i.id.clone(), i.bounds.min))
            .unwrap_or_else(|| (self.root.clone(), Point::new(0.0, 0.0)))
    }

    pub fn local_nodes(&self) -> Vec<LocalNode<'_>> {
        self.layers
            .iter()
            .map(|l| LocalNode {
                id: l.node.id.as_str(),
                parent: l.node.parent.as_deref(),
                local: l.local,
            })
            .collect()
    }

    pub fn layers_in_rect(&self, marquee: &Aabb) -> Vec<String> {
        self.layers
            .iter()
            .filter(|l| !l.hidden && !l.locked)
            .filter(|l| l.world.is_some_and(|w| w.intersects(marquee)))
            .map(|l| l.node.id.clone())
            .collect()
    }

    pub fn keep_selection(&self, selected: &[String]) -> Vec<String> {
        let mut seen = HashSet::new();
        selected
            .iter()
            .filter(|id| self.by_id.contains_key(*id) && seen.insert((*id).clone()))
            .cloned()
            .collect()
    }

    pub fn layer_index(&self, id: &str) -> Option<usize> {
        self.by_id.get(id).copied()
    }

    pub fn bounds(&self) -> Option<Aabb> {
        aabb_union(
            self.layers
                .iter()
                .filter(|l| !l.hidden)
                .filter_map(|l| l.world),
        )
    }

    pub fn is_empty(&self) -> bool {
        self.layers.is_empty()
    }

    /// Topmost drawable layer containing `world_point`.
    pub fn hit_test(&self, world_point: Point) -> Option<&Layer> {
        self.hits_at(world_point).next()
    }

    /// Every layer whose bounds contain `world_point`, topmost first.
    pub fn hits_at(&self, world_point: Point) -> impl Iterator<Item = &Layer> + '_ {
        let probe = Aabb::from_corners(world_point, world_point);
        self.index
            .visible(&probe)
            .into_iter()
            .rev()
            // A group draws nothing itself, so only its contents are hit.
            .filter(move |item| {
                item.kind != Some(SceneNodeKind::Group) && item.bounds.contains(world_point)
            })
            .filter_map(|item| self.get(&item.id))
    }

    pub fn geometry_ops_keeping_children(
        &self,
        id: &str,
        new_local: &Aabb,
    ) -> Option<Vec<SceneOp>> {
        let old = self.get(id)?.local?;
        if ![
            new_local.min.x,
            new_local.min.y,
            new_local.max.x,
            new_local.max.y,
        ]
        .iter()
        .all(|v| v.is_finite())
        {
            return None;
        }
        if self.get(id)?.kind == Some(SceneNodeKind::Group) {
            return self.group_resize_ops(id, new_local);
        }
        if self.get(id)?.copy.is_some() {
            return self.copy_geometry_ops(id, new_local);
        }
        let rx = round_clean(new_local.min.x);
        let ry = round_clean(new_local.min.y);
        let rw = round_clean(new_local.width().max(MIN_SIZE));
        let rh = round_clean(new_local.height().max(MIN_SIZE));
        let mut ops = Vec::new();
        for (key, next_val, prev_val) in [
            ("x", rx, old.min.x),
            ("y", ry, old.min.y),
            ("w", rw, old.width()),
            ("h", rh, old.height()),
        ] {
            if (next_val - prev_val).abs() > 1e-9 {
                ops.push(SceneOp::SetMeta {
                    node: id.to_owned(),
                    key: key.to_owned(),
                    value: json!(next_val),
                });
            }
        }
        let resized = is_resize(&old, &Aabb::from_xywh(rx, ry, rw, rh));
        let (dx, dy) = (rx - old.min.x, ry - old.min.y);
        if resized && (dx.abs() > 1e-9 || dy.abs() > 1e-9) {
            for &i in self.children.get(id).into_iter().flatten() {
                let child = &self.layers[i];
                let Some(c) = placement(child) else { continue };
                let cid = child.node.id.clone();
                let cx = round_clean(c.min.x - dx);
                let cy = round_clean(c.min.y - dy);
                if (cx - c.min.x).abs() > 1e-9 {
                    ops.push(SceneOp::SetMeta {
                        node: cid.clone(),
                        key: "x".to_owned(),
                        value: json!(cx),
                    });
                }
                if (cy - c.min.y).abs() > 1e-9 {
                    ops.push(SceneOp::SetMeta {
                        node: cid,
                        key: "y".to_owned(),
                        value: json!(cy),
                    });
                }
            }
        }
        (!ops.is_empty()).then_some(ops)
    }

    /// [`field_ops`], minding that a group's `x`, `y` place its contents and `w`, `h` scale them.
    pub fn field_ops(&self, layer: &Layer, key: &str, raw: &str) -> Option<Vec<SceneOp>> {
        if layer.locked && ["x", "y", "w", "h"].contains(&key) {
            return None;
        }
        let ops = field_ops(layer, key, raw)?;
        if let (Some(old), Some(_), "w" | "h") = (layer.local, &layer.copy, key) {
            let [SceneOp::SetMeta { value, .. }] = ops.as_slice() else {
                return Some(ops);
            };
            let side = value.as_f64()?;
            let (w, h) = if key == "w" {
                (side, old.height())
            } else {
                (old.width(), side)
            };
            let next = Aabb::from_xywh(old.min.x, old.min.y, w, h);
            return self.copy_geometry_ops(&layer.node.id, &next);
        }
        if layer.kind != Some(SceneNodeKind::Group) {
            return Some(ops);
        }
        let [SceneOp::SetMeta { value, .. }] = ops.as_slice() else {
            return Some(ops);
        };
        let (id, old) = (layer.node.id.as_str(), layer.local?);
        let next = value.as_f64();
        match key {
            "x" => Some(self.move_selection_ops(&[id.to_owned()], next? - old.min.x, 0.0)),
            "y" => Some(self.move_selection_ops(&[id.to_owned()], 0.0, next? - old.min.y)),
            "w" => self.group_resize_ops(
                id,
                &Aabb::from_xywh(old.min.x, old.min.y, next?, old.height()),
            ),
            "h" => self.group_resize_ops(
                id,
                &Aabb::from_xywh(old.min.x, old.min.y, old.width(), next?),
            ),
            _ => Some(ops),
        }
    }

    pub fn move_selection_ops(&self, ids: &[String], world_dx: f64, world_dy: f64) -> Vec<SceneOp> {
        if !world_dx.is_finite() || !world_dy.is_finite() {
            return Vec::new();
        }
        let mut ops = Vec::new();
        for id in self.effective_roots(ids) {
            let Some(layer) = self.get(&id) else { continue };
            let Some(local) = placement(layer) else {
                continue;
            };
            let nx = round_clean(local.min.x + world_dx);
            let ny = round_clean(local.min.y + world_dy);
            if (nx - local.min.x).abs() > 1e-9 {
                ops.push(SceneOp::SetMeta {
                    node: id.clone(),
                    key: "x".to_owned(),
                    value: json!(nx),
                });
            }
            if (ny - local.min.y).abs() > 1e-9 {
                ops.push(SceneOp::SetMeta {
                    node: id,
                    key: "y".to_owned(),
                    value: json!(ny),
                });
            }
        }
        ops
    }

    pub fn delete_selection_ops(&self, ids: &[String]) -> Vec<SceneOp> {
        self.effective_roots(ids)
            .into_iter()
            .map(|node| SceneOp::Delete { node })
            .collect()
    }

    /// Snapshots `ids` with everything inside them.
    pub fn copy_layers(&self, ids: &[String]) -> SceneClip {
        let roots: HashSet<String> = self.effective_roots(ids).into_iter().collect();
        let mut at: HashMap<&str, usize> = HashMap::new();
        let mut items = Vec::new();
        for layer in &self.layers {
            let Some(kind) = layer.kind else { continue };
            let id = layer.node.id.as_str();
            // The layers inside a copy are its main's, not nodes of their own.
            if is_virtual(id) {
                continue;
            }
            let parent = if roots.contains(id) {
                ClipParent::Outside {
                    id: layer.parent().to_owned(),
                    origin: self.parent_origin(id),
                    group: self.is_group(layer.parent()),
                    hidden: self.get(layer.parent()).is_some_and(|p| p.hidden),
                    locked: self.get(layer.parent()).is_some_and(|p| p.locked),
                }
            } else if let Some(&i) = at.get(layer.parent()) {
                ClipParent::Copied(i)
            } else {
                continue;
            };
            let mut meta = layer.node.meta.as_object().cloned().unwrap_or_default();
            meta.retain(|k, _| !PROTECTED_META.contains(&k.as_str()));
            // A duplicated main is a component of its own.
            if kind == SceneNodeKind::ComponentMaster {
                meta.retain(|k, _| k != component::KIT && k != component::DELETED);
            }
            if kind == SceneNodeKind::Group {
                for key in ["x", "y"] {
                    meta.entry(key).or_insert_with(|| json!(0.0));
                }
            }
            if !kind.has_text() && !layer.node.title.is_empty() {
                meta.entry("title")
                    .or_insert_with(|| json!(layer.node.title));
            }
            at.insert(id, items.len());
            items.push(ClipItem {
                kind,
                meta,
                text: kind.has_text().then(|| layer.node.text.clone()),
                parent,
            });
        }
        SceneClip { items }
    }

    /// Creates `clip` on top of this page, `offset` down and right of where it was copied. A root
    /// goes back into its parent only while that parent is here and has not moved (a group may
    /// have: its box follows its children); otherwise it goes on the page at the place it was
    /// copied from.
    pub fn paste_ops(
        &self,
        clip: &SceneClip,
        offset: f64,
        mut client_id: impl FnMut() -> String,
    ) -> Vec<SceneOp> {
        let ids: Vec<String> = clip.items.iter().map(|_| client_id()).collect();
        clip.items
            .iter()
            .zip(&ids)
            .map(|(item, cid)| {
                let mut meta = item.meta.clone();
                let parent = match &item.parent {
                    ClipParent::Copied(i) => format!("${}", ids[*i]),
                    ClipParent::Outside {
                        id,
                        origin,
                        group,
                        hidden,
                        locked,
                    } => {
                        // A copy in a hidden or locked parent could not be seen or moved.
                        let shut = self.get(id).is_some_and(|l| l.hidden || l.locked);
                        let here = *id == self.root || (self.get(id).is_some() && !shut);
                        let now = self.origin(id);
                        let regrouped =
                            *group && self.is_group(id) && now.is_some() && origin.is_some();
                        let kept = here && (now == *origin || regrouped);
                        let zero = Point::new(0.0, 0.0);
                        let from = origin.unwrap_or(zero);
                        let to = if kept { now.unwrap_or(zero) } else { zero };
                        for (key, delta) in [("x", from.x - to.x), ("y", from.y - to.y)] {
                            if let Some(v) = meta.get(key).and_then(Value::as_f64) {
                                meta.insert(key.to_owned(), json!(round_clean(v + delta + offset)));
                            }
                        }
                        if kept {
                            id.clone()
                        } else {
                            // It keeps what it had from the parent it leaves.
                            for (key, had) in [(HIDDEN, *hidden), (LOCKED, *locked)] {
                                if had {
                                    meta.insert(key.to_owned(), json!(true));
                                }
                            }
                            self.root.clone()
                        }
                    }
                };
                SceneOp::Create {
                    kind: item.kind,
                    parent: Some(parent),
                    index: None,
                    client_id: Some(cid.clone()),
                    meta,
                    text: item.text.clone(),
                }
            })
            .collect()
    }

    /// Whether the scene after `ops` has to be read: the server may do more with them than
    /// [`Self::apply_ops`], which `scene/equivalence.rs` compares. In doubt, it has to.
    pub fn needs_read_back(&self, ops: &[SceneOp]) -> bool {
        let real = self.layers.iter().filter(|l| !is_virtual(&l.node.id));
        let new = ops.iter().filter(|op| matches!(op, SceneOp::Create { .. }));
        // Part of the scene is not here, or no longer fits one read, which the server then says.
        if self.truncated || real.count() + new.count() > MAX_READ_ROWS {
            return true;
        }
        let mut made: HashSet<String> = HashSet::new();
        for op in ops {
            let ok = match op {
                SceneOp::Create {
                    kind,
                    parent: Some(parent),
                    client_id,
                    meta,
                    ..
                } => {
                    made.extend(client_id.iter().map(|c| format!("${c}")));
                    // A main is listed apart, a page is in the page list.
                    !matches!(
                        kind,
                        SceneNodeKind::ComponentMaster | SceneNodeKind::SpatialCanvas
                    ) && !meta.contains_key(LAYOUT)
                        // The server turns a name or a kit item into a main it may make.
                        && meta.get(component::COMPONENT).is_none_or(|c| self.is_main(c))
                        && meta.values().all(stored_as_sent)
                        && self.plain(parent, &made)
                }
                SceneOp::Move {
                    node,
                    parent: Some(parent),
                    ..
                } => {
                    *node != self.root
                        && self.plain(node, &made)
                        && self.plain(parent, &made)
                        && self.no_main_in(node)
                }
                // Mains outlive their deletion.
                SceneOp::Delete { node } => {
                    *node != self.root && self.plain(node, &made) && self.no_main_in(node)
                }
                // The page's own title is in the page list.
                SceneOp::SetMeta { node, key, value } => {
                    *node != self.root
                        && ![LAYOUT, component::COMPONENT].contains(&key.as_str())
                        && stored_as_sent(value)
                        && self.plain(node, &made)
                }
                SceneOp::EditText { node, .. } | SceneOp::Mark { node, .. } => {
                    self.plain(node, &made)
                }
                // No parent is the scene root, off this page. Styles reach the whole project.
                SceneOp::Create { .. }
                | SceneOp::Move { .. }
                | SceneOp::SetStyle { .. }
                | SceneOp::RenameStyle { .. }
                | SceneOp::DeleteStyle { .. }
                | SceneOp::ApplyStyle { .. } => false,
            };
            if !ok {
                return true;
            }
        }
        false
    }

    /// Whether `id` is a node of this page (or the page, or made by this batch) with no stack and
    /// no main at or around it: the server lays those out, and their copies follow.
    fn plain(&self, id: &str, made: &HashSet<String>) -> bool {
        let mut at = id;
        for _ in 0..=self.layers.len() {
            if at == self.root || made.contains(at) {
                return true;
            }
            let Some(layer) = self.get(at).filter(|_| !is_virtual(at)) else {
                return false;
            };
            if layer.kind == Some(SceneNodeKind::ComponentMaster)
                || layer.node.meta.get(LAYOUT).is_some()
            {
                return false;
            }
            at = layer.parent();
        }
        false
    }

    fn no_main_in(&self, id: &str) -> bool {
        !self.descendants(id).iter().any(|d| {
            self.get(d)
                .is_some_and(|l| l.kind == Some(SceneNodeKind::ComponentMaster))
        })
    }

    fn is_main(&self, id: &Value) -> bool {
        let Some(id) = id.as_str() else {
            return false;
        };
        let node = self.get(id).map(|l| &l.node);
        node.or_else(|| self.library.get(id))
            .is_some_and(|n| n.kind == SceneNodeKind::ComponentMaster.as_str())
    }

    pub fn apply_ops(&self, ops: &[SceneOp], created: &[CreatedNode]) -> Self {
        let mut nodes: Vec<SceneNode> = self
            .layers
            .iter()
            .filter(|l| !is_virtual(&l.node.id))
            .map(|l| l.node.clone())
            .chain(self.library.nodes.iter().cloned())
            .collect();
        let mut alias: HashMap<String, String> = HashMap::new();
        let mut created_idx = 0usize;
        let mut styles = self.styles.clone();

        let resolve_ref = |r: &str, alias: &HashMap<String, String>| -> String {
            alias.get(r).cloned().unwrap_or_else(|| r.to_owned())
        };

        for op in ops {
            match op {
                SceneOp::Create {
                    kind,
                    parent,
                    index,
                    client_id,
                    meta,
                    text,
                } => {
                    let assigned = resolve_created_id(client_id.as_deref(), created, created_idx)
                        .unwrap_or_else(|| format!("local-tmp-{created_idx}@0"));
                    created_idx += 1;
                    if let Some(cid) = client_id {
                        alias.insert(format!("${cid}"), assigned.clone());
                    }
                    let resolved_parent = parent.as_deref().map(|p| resolve_ref(p, &alias));
                    // The server stores the kind in the meta.
                    let mut meta = meta.clone();
                    meta.insert("kind".to_owned(), json!(kind.as_str()));
                    let new_node = SceneNode {
                        id: assigned.clone(),
                        kind: kind.as_str().to_owned(),
                        parent: resolved_parent.clone(),
                        position: 0,
                        title: String::new(),
                        text: text.clone().unwrap_or_default(),
                        meta: Value::Object(meta),
                    };
                    let mut new_node = new_node;
                    retitle(&mut new_node);
                    let new_node = components::with_kit_main(&mut nodes, new_node);
                    insert_and_renumber(&mut nodes, new_node, resolved_parent.as_deref(), *index);
                }
                SceneOp::Move {
                    node,
                    parent,
                    index,
                } => {
                    let node_id = resolve_ref(node, &alias);
                    let resolved_parent = parent.as_deref().map(|p| resolve_ref(p, &alias));
                    if let Some(pos) = nodes.iter().position(|n| n.id == node_id) {
                        let mut moving = nodes.remove(pos);
                        renumber(&mut nodes, moving.parent.as_deref());
                        moving.parent = resolved_parent.clone();
                        insert_and_renumber(&mut nodes, moving, resolved_parent.as_deref(), *index);
                    }
                }
                SceneOp::Delete { node } => {
                    let target = resolve_ref(node, &alias);
                    let parent = nodes
                        .iter()
                        .find(|n| n.id == target)
                        .and_then(|n| n.parent.clone());
                    let mut remove_ids: HashSet<String> = HashSet::new();
                    let mut stack = vec![target];
                    while let Some(id) = stack.pop() {
                        if remove_ids.insert(id.clone()) {
                            for n in &nodes {
                                if n.parent.as_deref() == Some(id.as_str()) {
                                    stack.push(n.id.clone());
                                }
                            }
                        }
                    }
                    nodes.retain(|n| !remove_ids.contains(&n.id));
                    renumber(&mut nodes, parent.as_deref());
                }
                SceneOp::SetMeta { node, key, value } => {
                    let node_id = resolve_ref(node, &alias);
                    if let Some(n) = nodes.iter_mut().find(|n| n.id == node_id) {
                        if !n.meta.is_object() {
                            n.meta = Value::Object(Map::new());
                        }
                        if let Some(map) = n.meta.as_object_mut() {
                            if value.is_null() {
                                map.remove(key);
                            } else {
                                map.insert(key.clone(), value.clone());
                            }
                        }
                        retitle(n);
                    }
                }
                SceneOp::EditText {
                    node,
                    pos,
                    delete,
                    insert,
                } => {
                    let node_id = resolve_ref(node, &alias);
                    if let Some(n) = nodes.iter_mut().find(|n| n.id == node_id) {
                        let chars: Vec<char> = n.text.chars().collect();
                        let start = (*pos).min(chars.len());
                        let end = start.saturating_add(*delete).min(chars.len());
                        let mut out: String = chars[..start].iter().collect();
                        out.push_str(insert);
                        out.extend(chars[end..].iter());
                        n.text = out;
                        retitle(n);
                    }
                }
                SceneOp::Mark { .. } => {}
                SceneOp::SetStyle { .. }
                | SceneOp::RenameStyle { .. }
                | SceneOp::DeleteStyle { .. }
                | SceneOp::ApplyStyle { .. } => styles::apply_local(op, &mut nodes, &mut styles),
            }
        }

        Self::from_styled_nodes(&self.root, self.truncated, &nodes, styles)
    }
}

/// The server stores an integer past `i64` as a float.
fn stored_as_sent(value: &Value) -> bool {
    match value {
        Value::Number(n) => !n.is_u64() || n.is_i64(),
        Value::Array(list) => list.iter().all(stored_as_sent),
        Value::Object(map) => map.values().all(stored_as_sent),
        _ => true,
    }
}

/// The server's title of a node: its `title` or `name`, else the first line of its text.
fn retitle(node: &mut SceneNode) {
    let named = node.meta.get("title").or_else(|| node.meta.get("name"));
    let raw = named
        .and_then(Value::as_str)
        .unwrap_or_else(|| node.text.lines().next().unwrap_or(""));
    node.title = raw.chars().take(200).collect();
}

/// Closes the gap a node left among the children of `parent`.
fn renumber(nodes: &mut [SceneNode], parent: Option<&str>) {
    let mut siblings: Vec<&mut SceneNode> = nodes
        .iter_mut()
        .filter(|n| n.parent.as_deref() == parent)
        .collect();
    siblings.sort_by_key(|n| n.position);
    for (at, n) in siblings.into_iter().enumerate() {
        n.position = at as i64;
    }
}

fn insert_and_renumber(
    nodes: &mut Vec<SceneNode>,
    mut item: SceneNode,
    parent: Option<&str>,
    index: Option<usize>,
) {
    let mut sibling_indices: Vec<usize> = nodes
        .iter()
        .enumerate()
        .filter(|(_, n)| n.parent.as_deref() == parent)
        .map(|(i, _)| i)
        .collect();
    sibling_indices.sort_by_key(|&i| nodes[i].position);
    let at = index.map_or(sibling_indices.len(), |idx| idx.min(sibling_indices.len()));
    let mut ordered_ids: Vec<String> = sibling_indices
        .iter()
        .map(|&i| nodes[i].id.clone())
        .collect();
    ordered_ids.insert(at, item.id.clone());
    item.position = at as i64;
    nodes.push(item);
    for (pos, id) in ordered_ids.iter().enumerate() {
        if let Some(n) = nodes.iter_mut().find(|n| n.id == *id) {
            n.position = pos as i64;
        }
    }
}

impl SceneSnapshot for DesignScene {
    fn node(&self, id: &str) -> Option<NodeState> {
        if id == self.root {
            return Some(NodeState {
                kind: SceneNodeKind::SpatialCanvas,
                parent: None,
                meta: Map::new(),
                text: None,
            });
        }
        if is_virtual(id) {
            return None;
        }
        let node = match self.get(id) {
            Some(layer) => &layer.node,
            None => self.library.get(id)?,
        };
        let kind = SceneNodeKind::parse(&node.kind)?;
        Some(NodeState {
            kind,
            parent: node.parent.clone(),
            meta: node.meta.as_object().cloned().unwrap_or_default(),
            text: kind.has_text().then(|| node.text.clone()),
        })
    }

    fn children(&self, parent: Option<&str>) -> Vec<String> {
        match parent {
            None => vec![self.root.clone()],
            Some(p) => match self.children.get(p) {
                Some(list) => list
                    .iter()
                    .map(|&i| self.layers[i].node.id.clone())
                    .filter(|id| !is_virtual(id))
                    .collect(),
                None => self.library.children.get(p).cloned().unwrap_or_default(),
            },
        }
    }

    fn style(&self, name: &str) -> Option<Value> {
        self.styles.get(name).cloned()
    }

    fn mark_runs(&self, _node: &str, _key: &str) -> Vec<MarkRun> {
        Vec::new()
    }
}

pub fn created_nodes_from_reply(reply: &SceneOpsReply) -> Vec<CreatedNode> {
    reply
        .created
        .iter()
        .map(|c| CreatedNode {
            client_id: c.client_id.clone(),
            node_id: c.node_id.clone(),
        })
        .collect()
}

/// A group is placed by the point its children are measured from, whatever size it stores.
fn group_placement(meta: &Value) -> Aabb {
    let at = |key| meta_num(meta, key).unwrap_or(0.0);
    Aabb::from_xywh(at("x"), at("y"), 0.0, 0.0)
}

/// Where `layer` stores itself in its parent, which is what moving it changes.
fn placement(layer: &Layer) -> Option<Aabb> {
    if layer.kind == Some(SceneNodeKind::Group) {
        Some(group_placement(&layer.node.meta))
    } else {
        layer.local
    }
}

fn meta_num(meta: &Value, key: &str) -> Option<f64> {
    meta.get(key)
        .and_then(Value::as_f64)
        .filter(|v| v.is_finite())
}

pub fn aabb_union(boxes: impl IntoIterator<Item = Aabb>) -> Option<Aabb> {
    boxes.into_iter().reduce(|a, b| {
        Aabb::from_corners(
            Point::new(a.min.x.min(b.min.x), a.min.y.min(b.min.y)),
            Point::new(a.max.x.max(b.max.x), a.max.y.max(b.max.y)),
        )
    })
}

fn resolve_created_id(
    client_id: Option<&str>,
    created: &[CreatedNode],
    fallback_idx: usize,
) -> Option<String> {
    client_id
        .and_then(|cid| {
            created
                .iter()
                .find(|c| c.client_id.as_deref() == Some(cid))
                .map(|c| c.node_id.clone())
        })
        .or_else(|| created.get(fallback_idx).map(|c| c.node_id.clone()))
}

pub fn root_created_ids(ops: &[SceneOp], created: &[CreatedNode]) -> Vec<String> {
    let mut out = Vec::new();
    let mut idx = 0usize;
    for op in ops {
        if let SceneOp::Create {
            parent, client_id, ..
        } = op
        {
            let node_id = resolve_created_id(client_id.as_deref(), created, idx);
            idx += 1;
            let is_root_of_batch = parent.as_deref().is_none_or(|p| !p.starts_with('$'));
            if is_root_of_batch {
                if let Some(id) = node_id.filter(|id| !id.is_empty()) {
                    out.push(id);
                }
            }
        }
    }
    out
}

pub fn create_node_ops(
    tool: CanvasTool,
    parent: &str,
    local: &Aabb,
    client_id: &str,
) -> Option<Vec<SceneOp>> {
    if !tool.creates()
        || ![local.min.x, local.min.y, local.max.x, local.max.y]
            .iter()
            .all(|v| v.is_finite())
    {
        return None;
    }
    let w = round_clean(local.width().max(MIN_SIZE));
    let h = round_clean(local.height().max(MIN_SIZE));
    let mut meta = Map::new();
    meta.insert("x".to_owned(), json!(round_clean(local.min.x)));
    meta.insert("y".to_owned(), json!(round_clean(local.min.y)));
    meta.insert("w".to_owned(), json!(w));
    meta.insert("h".to_owned(), json!(h));
    let (kind, text) = match tool {
        CanvasTool::Select | CanvasTool::Hand => return None,
        CanvasTool::Frame => {
            meta.insert("title".to_owned(), json!("Frame"));
            (SceneNodeKind::Frame, None)
        }
        CanvasTool::Rect => {
            meta.insert("shape".to_owned(), json!("rect"));
            (SceneNodeKind::VectorPath, None)
        }
        CanvasTool::Ellipse => {
            meta.insert("shape".to_owned(), json!("ellipse"));
            (SceneNodeKind::VectorPath, None)
        }
        CanvasTool::Text => (SceneNodeKind::TextNode, Some("Text".to_owned())),
    };
    Some(vec![SceneOp::Create {
        kind,
        parent: Some(parent.to_owned()),
        index: None,
        client_id: Some(client_id.to_owned()),
        meta,
        text,
    }])
}

pub fn is_resize(old: &Aabb, new: &Aabb) -> bool {
    let n = |v: f64| v.round().max(MIN_SIZE);
    n(old.width()) != n(new.width()) || n(old.height()) != n(new.height())
}

pub fn diff_edit(old: &str, new: &str) -> Option<(usize, usize, String)> {
    if old == new {
        return None;
    }
    let (a, b): (Vec<char>, Vec<char>) = (old.chars().collect(), new.chars().collect());
    let pre = a.iter().zip(&b).take_while(|(x, y)| x == y).count();
    let max_suf = a.len().min(b.len()) - pre;
    let suf = a
        .iter()
        .rev()
        .zip(b.iter().rev())
        .take(max_suf)
        .take_while(|(x, y)| x == y)
        .count();
    Some((
        pre,
        a.len() - pre - suf,
        b[pre..b.len() - suf].iter().collect(),
    ))
}

pub fn text_edit_ops(id: &str, old: &str, new: &str) -> Option<Vec<SceneOp>> {
    let (pos, delete, insert) = diff_edit(old, new)?;
    Some(vec![SceneOp::EditText {
        node: id.to_owned(),
        pos,
        delete,
        insert,
    }])
}

pub fn field_ops(layer: &Layer, key: &str, raw: &str) -> Option<Vec<SceneOp>> {
    let raw = raw.trim();
    let num = || raw.parse::<f64>().ok().filter(|v| v.is_finite());
    let id = layer.node.id.as_str();
    let set = |value: Value| {
        Some(vec![SceneOp::SetMeta {
            node: id.to_owned(),
            key: key.to_owned(),
            value,
        }])
    };
    match key {
        "x" | "y" => {
            layer.local?;
            set(json!(round_clean(num()?)))
        }
        "w" | "h" => {
            layer.local?;
            set(json!(round_clean(num()?.max(MIN_SIZE))))
        }
        "radius" | "opacity" | "stroke_width" | "font_size" if raw.is_empty() => set(Value::Null),
        "radius" => set(json!(num().filter(|v| *v >= 0.0)?.clamp(0.0, MAX_RADIUS))),
        GRID_SIZE if layer.kind != Some(SceneNodeKind::Frame) => None,
        GRID_SIZE if raw.is_empty() => set(Value::Null),
        GRID_SIZE => set(json!(num().filter(|v| *v > 0.0)?.clamp(1.0, MAX_GRID_SIZE))),
        COLUMN_COUNT | COLUMN_MARGIN | COLUMN_GUTTER => {
            if layer.kind != Some(SceneNodeKind::Frame) {
                None
            } else if raw.is_empty() {
                set(Value::Null)
            } else if key == COLUMN_COUNT {
                let most = f64::from(cboard_canvas::columns::MAX_COLUMNS);
                set(json!(num().filter(|v| *v >= 1.0)?.min(most).floor()))
            } else {
                set(json!(num().filter(|v| *v >= 0.0)?.min(MAX_COLUMN_SPACE)))
            }
        }
        "opacity" => {
            let pct = raw.strip_suffix('%').unwrap_or(raw).trim();
            let v = pct.parse::<f64>().ok().filter(|v| v.is_finite())?;
            set(json!((v / 100.0).clamp(0.0, 1.0)))
        }
        "stroke_width" => set(json!(num().filter(|v| *v >= 0.0)?.clamp(0.0, 64.0))),
        "layout_gap" | "layout_padding" => set(json!(num()?.clamp(0.0, 10_000.0).round())),
        "font_size" => set(json!(num().filter(|v| *v > 0.0)?.clamp(6.0, 256.0))),
        _ => None,
    }
}

pub fn color_meta_ops(id: &str, key: &str, value: Value) -> Vec<SceneOp> {
    vec![SceneOp::SetMeta {
        node: id.to_owned(),
        key: key.to_owned(),
        value,
    }]
}

pub fn fit_camera(content: Option<Aabb>, view_w: f64, view_h: f64, pad: f64) -> Camera {
    fit_camera_with_max_zoom(content, view_w, view_h, pad, 1.0)
}

pub fn fit_layer_camera(target: Option<Aabb>, view_w: f64, view_h: f64, pad: f64) -> Camera {
    fit_camera_with_max_zoom(target, view_w, view_h, pad, 2.0)
}

fn fit_camera_with_max_zoom(
    content: Option<Aabb>,
    view_w: f64,
    view_h: f64,
    pad: f64,
    max_zoom: f64,
) -> Camera {
    let Some(b) = content else {
        return Camera::default();
    };
    if !view_w.is_finite() || !view_h.is_finite() || view_w <= 0.0 || view_h <= 0.0 {
        return Camera::default();
    }
    let avail_w = (view_w - pad * 2.0).max(32.0);
    let avail_h = (view_h - pad * 2.0).max(32.0);
    let cw = b.width().max(1.0);
    let ch = b.height().max(1.0);
    let zoom = (avail_w / cw)
        .min(avail_h / ch)
        .min(max_zoom)
        .clamp(MIN_ZOOM, MAX_ZOOM);
    let cx = (b.min.x + b.max.x) * 0.5;
    let cy = (b.min.y + b.max.y) * 0.5;
    let origin = Point::new(cx - (view_w * 0.5) / zoom, cy - (view_h * 0.5) / zoom);
    Camera::new(origin, zoom)
}

pub fn zoom_percent(cam: &Camera) -> u32 {
    (cam.zoom() * 100.0).round().clamp(10.0, 800.0) as u32
}

pub fn field_value(layer: &Layer, key: &str) -> String {
    match key {
        "x" => fmt_num(layer.local.map(|b| b.min.x)),
        "y" => fmt_num(layer.local.map(|b| b.min.y)),
        "w" => fmt_num(layer.local.map(|b| b.width())),
        "h" => fmt_num(layer.local.map(|b| b.height())),
        "fill" => layer
            .node
            .meta
            .get("fill")
            .and_then(Value::as_str)
            .unwrap_or("default")
            .to_owned(),
        "stroke" => layer
            .node
            .meta
            .get("stroke")
            .and_then(Value::as_str)
            .unwrap_or(if layer.shape == Shape::Icon {
                "default"
            } else {
                "none"
            })
            .to_owned(),
        "radius" => fmt_num(Some(f64::from(layer.style.radius))),
        "opacity" => {
            let op = f64::from(layer.style.opacity);
            format!("{:.0}%", op * 100.0)
        }
        "stroke_width" => fmt_num(Some(f64::from(layer.style.stroke_width))),
        "layout_gap" => fmt_num(Some(meta_num(&layer.node.meta, key).unwrap_or(0.0))),
        // Four different sides do not fit one field.
        "layout_padding" => match layer.node.meta.get(key) {
            Some(Value::Array(_)) => String::new(),
            _ => fmt_num(Some(meta_num(&layer.node.meta, key).unwrap_or(0.0))),
        },
        "font_size" => fmt_num(Some(f64::from(layer.style.font_size))),
        GRID_SIZE => fmt_num(Some(grid_size(&layer.node.meta))),
        COLUMN_COUNT => column_count(&layer.node.meta).to_string(),
        COLUMN_MARGIN | COLUMN_GUTTER => fmt_num(Some(column_space(&layer.node.meta, key))),
        GRID_COLOR => layer
            .node
            .meta
            .get(GRID_COLOR)
            .and_then(Value::as_str)
            .unwrap_or("default")
            .to_owned(),
        "text" => layer.node.text.clone(),
        _ => String::new(),
    }
}

fn fmt_num(v: Option<f64>) -> String {
    match v.filter(|n| n.is_finite()) {
        Some(n) if (n.fract()).abs() < 0.05 => format!("{:.0}", n.round()),
        Some(n) => format!("{n:.1}"),
        None => "—".to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn parses_css_colors_and_rejects_garbage() {
        assert_eq!(parse_css_color("#fff"), Some(rgba(0xffff_ffff)));
        assert_eq!(parse_css_color("#1e293b"), Some(rgba(0x1e29_3bff)));
        assert_eq!(parse_css_color("#1e293b80"), Some(rgba(0x1e29_3b80)));
        assert_eq!(
            parse_css_color("rgba(37, 99, 235, 0.5)"),
            Some(rgba(0x2563_eb80))
        );
        assert_eq!(parse_css_color("rgb(10, 20, 30)"), Some(rgba(0x0a14_1eff)));
        assert_eq!(parse_css_color("transparent"), Some(rgba(0x0000_0000)));
        assert_eq!(parse_css_color("#€€"), None);
        assert_eq!(parse_css_color("#😀😀"), None);
        assert_eq!(parse_css_color("not-a-color"), None);
    }

    #[test]
    fn off_the_page_only_mains_and_what_is_around_them_are_kept() {
        let node = |id: &str, kind: &str, parent: Option<&str>| SceneNode {
            id: id.into(),
            kind: kind.into(),
            parent: parent.map(str::to_owned),
            position: 0,
            title: String::new(),
            text: String::new(),
            meta: json!({"x": 0.0, "y": 0.0, "w": 10.0, "h": 10.0}),
        };
        let nodes = [
            node("page", "SpatialCanvas", None),
            node("shown", "Frame", Some("page")),
            node("other", "SpatialCanvas", None),
            node("holder", "Frame", Some("other")),
            node("main", "ComponentMaster", Some("holder")),
            node("part", "Frame", Some("main")),
            node("beside", "Frame", Some("holder")),
            node("plain", "Frame", Some("other")),
            node("book", "NotebookDoc", None),
            node("sheet", "SpatialCanvas", Some("book")),
            node("block", "RichBlock", Some("sheet")),
            // A parent cycle with a main in it must end.
            node("a", "ComponentMaster", Some("b")),
            node("b", "Frame", Some("a")),
        ];
        let scene = DesignScene::from_nodes("page", false, &nodes);
        let kept = |s: &DesignScene| {
            let mut ids: Vec<String> = s.library.nodes.iter().map(|n| n.id.clone()).collect();
            ids.sort();
            ids
        };
        let want = ["a", "b", "holder", "main", "other", "part"];
        assert_eq!(kept(&scene), want);
        assert_eq!(scene.page_of("main").as_deref(), Some("other"));

        // Edits under kept library nodes work as before.
        let ops: Vec<SceneOp> = serde_json::from_value(json!([
            {"op": "create", "kind": "Frame", "client_id": "new", "parent": "main", "meta": {}},
            {"op": "move", "node": "shown", "parent": "holder"}
        ]))
        .unwrap();
        let edited = scene.apply_ops(&ops, &[]);
        assert_eq!(
            SceneSnapshot::children(&edited, Some("main")),
            ["part", "local-tmp-0@0"]
        );
        assert!(edited.get("shown").is_none());
        let back: Vec<SceneOp> =
            serde_json::from_value(json!([{"op": "delete", "node": "main"}])).unwrap();
        let gone = edited.apply_ops(&back, &[]);
        assert!(["main", "part", "local-tmp-0@0"]
            .iter()
            .all(|id| SceneSnapshot::node(&gone, id).is_none()));
    }

    #[test]
    fn design_scene_computes_world_boxes_and_hit_tests_children_first() {
        let resp = SceneResponse {
            nodes: vec![
                SceneNode {
                    id: "frame1".into(),
                    kind: "Frame".into(),
                    parent: Some("root".into()),
                    position: 0,
                    title: "Hero".into(),
                    text: String::new(),
                    meta: json!({"x": 100.0, "y": 100.0, "w": 400.0, "h": 300.0}),
                },
                SceneNode {
                    id: "rect1".into(),
                    kind: "VectorPath".into(),
                    parent: Some("frame1".into()),
                    position: 0,
                    title: String::new(),
                    text: String::new(),
                    meta: json!({"x": 20.0, "y": 30.0, "w": 120.0, "h": 80.0}),
                },
                SceneNode {
                    id: "text1".into(),
                    kind: "TextNode".into(),
                    parent: Some("frame1".into()),
                    position: 1,
                    title: String::new(),
                    text: "Hello GPUI".into(),
                    meta: json!({"x": 20.0, "y": 140.0, "w": 200.0, "h": 32.0}),
                },
            ],
            truncated: false,
            canvases: vec!["root".into()],
            designs: vec!["root".into()],
            design_pages: vec![DesignPage {
                id: "root".into(),
                title: "Page 1".into(),
            }],
            styles: Default::default(),
            revision: None,
        };

        let scene = DesignScene::new(&resp, "root");
        assert_eq!(scene.layers().len(), 3);
        let rect = scene.get("rect1").unwrap();
        assert_eq!(rect.world, Some(Aabb::from_xywh(120.0, 130.0, 120.0, 80.0)));

        // Inside child rect -> child wins over enclosing frame.
        let hit = scene.hit_test(Point::new(150.0, 150.0)).unwrap();
        assert_eq!(hit.node.id, "rect1");

        // Inside frame outside children -> frame wins.
        let hit_frame = scene.hit_test(Point::new(450.0, 350.0)).unwrap();
        assert_eq!(hit_frame.node.id, "frame1");

        // Outside everything -> None.
        assert!(scene.hit_test(Point::new(10.0, 10.0)).is_none());
    }

    #[test]
    fn fit_camera_centers_content_and_zoom_at_preserves_anchor() {
        let box_world = Aabb::from_xywh(100.0, 200.0, 400.0, 200.0);
        let mut cam = fit_camera(Some(box_world), 1000.0, 600.0, FIT_PAD);
        assert!((cam.zoom() - 1.0).abs() < 1e-6);
        let center_screen = cam.world_to_screen(Point::new(300.0, 300.0));
        assert!((center_screen.x - 500.0).abs() < 1e-6);
        assert!((center_screen.y - 300.0).abs() < 1e-6);

        let anchor = Point::new(420.0, 260.0);
        let before = cam.screen_to_world(anchor);
        cam.zoom_at(anchor, ZOOM_STEP);
        let after = cam.screen_to_world(anchor);
        assert!((before.x - after.x).abs() < 1e-6);
        assert!((before.y - after.y).abs() < 1e-6);
        assert_eq!(zoom_percent(&cam), 125);
    }

    #[test]
    fn page_lifecycle_helpers_and_delete_fallback() {
        let pages = vec![
            DesignPage {
                id: "p1".into(),
                title: "Page 1".into(),
            },
            DesignPage {
                id: "p2".into(),
                title: "Page 2".into(),
            },
            DesignPage {
                id: "p3".into(),
                title: "Page 4".into(),
            },
        ];
        assert_eq!(next_page_title(&pages), "Page 5");
        assert_eq!(next_page_title(&[]), "Page 1");

        let create = create_page_ops("  Specs ");
        assert_eq!(create[0]["op"], "create");
        assert_eq!(create[0]["kind"], "SpatialCanvas");
        assert_eq!(create[0]["meta"]["title"], "Specs");
        assert_eq!(create[0]["meta"]["surface"], "design");

        let reply = SceneOpsReply {
            applied: 1,
            created: vec![CreatedSceneNode {
                client_id: Some("new-page".into()),
                node_id: "12@34".into(),
            }],
            ..Default::default()
        };
        assert_eq!(created_page_id(&reply).as_deref(), Some("12@34"));

        assert!(rename_page_ops(&pages[0], "  ").is_none());
        assert!(rename_page_ops(&pages[0], "Page 1").is_none());
        let ren = rename_page_ops(&pages[0], " Overview ").unwrap();
        assert_eq!(ren[0]["op"], "set_meta");
        assert_eq!(ren[0]["node"], "p1");
        assert_eq!(ren[0]["value"], "Overview");

        let del = delete_page_ops("p2");
        assert_eq!(del[0]["op"], "delete");
        assert_eq!(del[0]["node"], "p2");

        // Deleting inactive page keeps active page.
        assert_eq!(
            next_page_after_delete(&pages, "p2", Some("p1")).as_deref(),
            Some("p1")
        );
        // Deleting active middle page picks next sibling.
        assert_eq!(
            next_page_after_delete(&pages, "p2", Some("p2")).as_deref(),
            Some("p3")
        );
        // Deleting active last page picks previous sibling.
        assert_eq!(
            next_page_after_delete(&pages, "p3", Some("p3")).as_deref(),
            Some("p2")
        );
        // Deleting sole page returns None.
        assert_eq!(next_page_after_delete(&pages[..1], "p1", Some("p1")), None);
    }

    #[test]
    fn scene_snapshot_and_undo_history_lifecycle() {
        use cboard_core::undo::UndoHistory;

        let empty_resp = SceneResponse {
            nodes: Vec::new(),
            truncated: false,
            canvases: vec!["page-1".into()],
            designs: vec!["page-1".into()],
            design_pages: vec![DesignPage {
                id: "page-1".into(),
                title: "Page 1".into(),
            }],
            styles: Default::default(),
            revision: None,
        };
        let mut scene = DesignScene::new(&empty_resp, "page-1");
        assert!(scene.node("page-1").is_some());

        let mut history = UndoHistory::new();

        // 1. Create a rect at (40, 50, 120, 80)
        let create_ops = create_node_ops(
            CanvasTool::Rect,
            "page-1",
            &Aabb::from_xywh(40.0, 50.0, 120.0, 80.0),
            "c1",
        )
        .unwrap();
        let p1 = history.capture(&scene, &create_ops).unwrap();
        let created = vec![CreatedNode {
            client_id: Some("c1".into()),
            node_id: "1@1".into(),
        }];
        history.record(p1, &created).unwrap();
        scene = scene.apply_ops(&create_ops, &created);
        assert_eq!(
            scene.get("1@1").unwrap().world,
            Some(Aabb::from_xywh(40.0, 50.0, 120.0, 80.0))
        );

        // 2. Grouped move (3 nudges coalesce into 1 undo step)
        history.begin_group();
        for _ in 0..3 {
            let move_ops = scene.move_selection_ops(&["1@1".into()], 10.0, 5.0);
            let p = history.capture(&scene, &move_ops).unwrap();
            history.record(p, &[]).unwrap();
            scene = scene.apply_ops(&move_ops, &[]);
        }
        history.end_group();
        assert_eq!(
            scene.get("1@1").unwrap().world,
            Some(Aabb::from_xywh(70.0, 65.0, 120.0, 80.0))
        );

        // Undo reverts all 3 grouped moves in one step
        let undo_move = history.undo(&scene).unwrap().unwrap();
        scene = scene.apply_ops(&undo_move.ops, &[]);
        history.resolve(&undo_move, &[]);
        assert_eq!(
            scene.get("1@1").unwrap().world,
            Some(Aabb::from_xywh(40.0, 50.0, 120.0, 80.0))
        );

        // Redo restores moved position
        let redo_move = history.redo(&scene).unwrap().unwrap();
        scene = scene.apply_ops(&redo_move.ops, &[]);
        history.resolve(&redo_move, &[]);
        assert_eq!(
            scene.get("1@1").unwrap().world,
            Some(Aabb::from_xywh(70.0, 65.0, 120.0, 80.0))
        );

        // 3. Delete -> undo recreates under new ID and root_created_ids remaps selection
        let del_ops = scene.delete_selection_ops(&["1@1".into()]);
        let p_del = history.capture(&scene, &del_ops).unwrap();
        history.record(p_del, &[]).unwrap();
        scene = scene.apply_ops(&del_ops, &[]);
        assert!(scene.get("1@1").is_none());

        // Simulate failed transport -> cancel_undo preserves undo stack
        let replay_fail = history.undo(&scene).unwrap().unwrap();
        assert!(!replay_fail.ops.is_empty());
        history.cancel_undo();
        assert!(history.can_undo());

        // Successful delete-undo recreates node under "2@1"
        let replay_ok = history.undo(&scene).unwrap().unwrap();
        let client_id = match &replay_ok.ops[0] {
            SceneOp::Create { client_id, .. } => client_id.clone(),
            _ => None,
        };
        let recreated = vec![CreatedNode {
            client_id,
            node_id: "2@1".into(),
        }];
        history.resolve(&replay_ok, &recreated);
        scene = scene.apply_ops(&replay_ok.ops, &recreated);
        assert_eq!(root_created_ids(&replay_ok.ops, &recreated), vec!["2@1"]);
        assert_eq!(
            scene.get("2@1").unwrap().world,
            Some(Aabb::from_xywh(70.0, 65.0, 120.0, 80.0))
        );
    }

    #[test]
    fn collapsible_tree_ancestors_effective_roots_and_frame_child_pinning() {
        let resp = SceneResponse {
            nodes: vec![
                SceneNode {
                    id: "f1".into(),
                    kind: "Frame".into(),
                    parent: Some("root".into()),
                    position: 0,
                    title: "F1".into(),
                    text: String::new(),
                    meta: json!({"x": 100.0, "y": 100.0, "w": 300.0, "h": 200.0}),
                },
                SceneNode {
                    id: "c1".into(),
                    kind: "VectorPath".into(),
                    parent: Some("f1".into()),
                    position: 0,
                    title: String::new(),
                    text: String::new(),
                    meta: json!({"x": 20.0, "y": 30.0, "w": 80.0, "h": 50.0}),
                },
                SceneNode {
                    id: "t1".into(),
                    kind: "TextNode".into(),
                    parent: Some("f1".into()),
                    position: 1,
                    title: String::new(),
                    text: "Hello World".into(),
                    meta: json!({"x": 20.0, "y": 100.0, "w": 120.0, "h": 24.0}),
                },
            ],
            truncated: false,
            canvases: vec!["root".into()],
            designs: vec!["root".into()],
            design_pages: vec![],
            styles: Default::default(),
            revision: None,
        };
        let scene = DesignScene::new(&resp, "root");
        assert!(scene.has_children("f1"));
        assert!(!scene.has_children("c1"));
        assert_eq!(scene.ancestors("c1"), vec!["f1"]);
        assert_eq!(
            scene.effective_roots(&["f1".into(), "c1".into()]),
            vec!["f1"]
        );

        let all_rows = scene.row_indices_with_collapsed(false, &HashSet::new());
        assert_eq!(all_rows.len(), 3);
        let mut collapsed = HashSet::new();
        collapsed.insert("f1".to_owned());
        let collapsed_rows = scene.row_indices_with_collapsed(false, &collapsed);
        assert_eq!(collapsed_rows.len(), 1);

        // Resizing f1 from left/top (origin moves +20, +10) keeps c1 pinned in world space.
        let ops = scene
            .geometry_ops_keeping_children("f1", &Aabb::from_xywh(120.0, 110.0, 280.0, 190.0))
            .unwrap();
        let next = scene.apply_ops(&ops, &[]);
        assert_eq!(
            next.get("c1").unwrap().world,
            Some(Aabb::from_xywh(120.0, 130.0, 80.0, 50.0))
        );

        // Text diff and inspector field_ops
        let edit_ops = text_edit_ops("t1", "Hello World", "Hello GPUI").unwrap();
        let edited = next.apply_ops(&edit_ops, &[]);
        assert_eq!(edited.get("t1").unwrap().node.text, "Hello GPUI");

        let sw_ops = field_ops(edited.get("c1").unwrap(), "stroke_width", "3.5").unwrap();
        let fs_ops = field_ops(edited.get("t1").unwrap(), "font_size", "20").unwrap();
        let styled = edited.apply_ops(&sw_ops, &[]).apply_ops(&fs_ops, &[]);
        assert_eq!(styled.get("c1").unwrap().style.stroke_width, 3.5);
        assert_eq!(styled.get("t1").unwrap().style.font_size, 20.0);

        let cam = fit_layer_camera(
            styled.get("c1").unwrap().world,
            1000.0,
            700.0,
            ZOOM_TO_FRAME_PAD,
        );
        assert!(cam.zoom() >= 1.0 && cam.zoom() <= 2.0);
    }

    #[test]
    fn ops_and_style_handle_non_finite_and_bounds() {
        assert!(create_node_ops(
            CanvasTool::Select,
            "root",
            &Aabb::from_xywh(0.0, 0.0, 10.0, 10.0),
            "c0"
        )
        .is_none());
        assert!(create_node_ops(
            CanvasTool::Rect,
            "root",
            &Aabb::from_xywh(f64::NAN, 0.0, 10.0, 10.0),
            "c1"
        )
        .is_none());
        assert!(create_node_ops(
            CanvasTool::Rect,
            "root",
            &Aabb::from_xywh(0.0, f64::INFINITY, 10.0, 10.0),
            "c2"
        )
        .is_none());
        let created = create_node_ops(
            CanvasTool::Rect,
            "root",
            &Aabb::from_xywh(-0.2, 5.4, 1.0, 2.0),
            "c3",
        )
        .unwrap();
        match &created[0] {
            SceneOp::Create { meta, .. } => {
                assert_eq!(meta.get("x").and_then(Value::as_f64), Some(0.0));
                assert!(!meta.get("x").unwrap().to_string().starts_with('-'));
                assert_eq!(meta.get("w").and_then(Value::as_f64), Some(MIN_SIZE));
                assert_eq!(meta.get("h").and_then(Value::as_f64), Some(MIN_SIZE));
            }
            other => panic!("unexpected op {other:?}"),
        }

        let resp = SceneResponse {
            nodes: vec![
                SceneNode {
                    id: "root".into(),
                    kind: "SpatialCanvas".into(),
                    parent: None,
                    position: 0,
                    title: "Root".into(),
                    text: String::new(),
                    meta: json!({"surface": "design"}),
                },
                SceneNode {
                    id: "outer".into(),
                    kind: "Frame".into(),
                    parent: Some("root".into()),
                    position: 0,
                    title: "Outer".into(),
                    text: String::new(),
                    meta: json!({"x": 10.0, "y": 10.0, "w": 300.0, "h": 200.0, "radius": 1e308}),
                },
                SceneNode {
                    id: "inner".into(),
                    kind: "VectorPath".into(),
                    parent: Some("outer".into()),
                    position: 0,
                    title: String::new(),
                    text: String::new(),
                    meta: json!({"x": 20.0, "y": 20.0, "w": 40.0, "h": 40.0}),
                },
            ],
            truncated: false,
            canvases: vec!["root".into()],
            designs: vec!["root".into()],
            design_pages: vec![],
            styles: Default::default(),
            revision: None,
        };
        let scene = DesignScene::new(&resp, "root");
        let outer = scene.get("outer").unwrap();
        assert_eq!(outer.style.radius, MAX_RADIUS as f32);
        assert!(scene
            .geometry_ops_keeping_children("outer", &Aabb::from_xywh(f64::NAN, 10.0, 200.0, 200.0))
            .is_none());
        // Pure translation does not emit child counter-offset ops.
        let moved = scene
            .geometry_ops_keeping_children("outer", &Aabb::from_xywh(30.0, 20.0, 300.0, 200.0))
            .unwrap();
        assert!(moved
            .iter()
            .all(|op| matches!(op, SceneOp::SetMeta { node, .. } if node == "outer")));

        assert!(field_ops(outer, "radius", "-5").is_none());
        let max_rad = field_ops(outer, "radius", "1e308").unwrap();
        match &max_rad[0] {
            SceneOp::SetMeta { value, .. } => assert_eq!(value.as_f64(), Some(MAX_RADIUS)),
            other => panic!("unexpected {other:?}"),
        }
        let max_op = field_ops(outer, "opacity", "250").unwrap();
        match &max_op[0] {
            SceneOp::SetMeta { value, .. } => assert_eq!(value.as_f64(), Some(1.0)),
            other => panic!("unexpected {other:?}"),
        }
        assert!(parse_css_color("rgb(NaN, 0, 0)").is_none());
        assert!(parse_css_color("rgba(0, 0, 0, inf)").is_none());
        assert_eq!(parse_css_color("red"), Some(rgba(0xef44_44ff)));
    }

    #[test]
    fn rename_layer_ops_and_name_precedence() {
        let resp = SceneResponse {
            nodes: vec![
                SceneNode {
                    id: "text-untitled".into(),
                    kind: "TextNode".into(),
                    parent: Some("root".into()),
                    position: 0,
                    title: String::new(),
                    text: "Body text".into(),
                    meta: json!({"x": 10.0, "y": 10.0, "w": 120.0, "h": 24.0}),
                },
                SceneNode {
                    id: "text-titled".into(),
                    kind: "TextNode".into(),
                    parent: Some("root".into()),
                    position: 1,
                    title: "Hero Heading".into(),
                    text: "Body text".into(),
                    meta: json!({"x": 10.0, "y": 40.0, "w": 120.0, "h": 24.0}),
                },
            ],
            truncated: false,
            canvases: vec!["root".into()],
            designs: vec!["root".into()],
            design_pages: vec![],
            styles: Default::default(),
            revision: None,
        };
        let scene = DesignScene::new(&resp, "root");
        let untitled = scene.get("text-untitled").unwrap();
        let titled = scene.get("text-titled").unwrap();
        assert_eq!(untitled.name(), "Body text");
        assert_eq!(titled.name(), "Hero Heading");

        assert!(rename_layer_ops(titled, "   ").is_none());
        assert!(rename_layer_ops(titled, "Hero Heading").is_none());

        let ops = rename_layer_ops(titled, "  Renamed Heading  ").unwrap();
        assert_eq!(ops.len(), 1);
        match &ops[0] {
            SceneOp::SetMeta { node, key, value } => {
                assert_eq!(node, "text-titled");
                assert_eq!(key, "title");
                assert_eq!(value, "Renamed Heading");
            }
            other => panic!("unexpected op {other:?}"),
        }
    }

    #[test]
    fn pasting_keeps_the_tree_and_leaves_a_moved_or_missing_parent() {
        let node = |id: &str, kind: &str, parent: &str, x: f64| SceneNode {
            id: id.into(),
            kind: kind.into(),
            parent: Some(parent.into()),
            position: 0,
            title: String::new(),
            text: String::new(),
            meta: json!({"x": x, "y": 10.0, "w": 50.0, "h": 50.0, "kind": "legacy"}),
        };
        let frame = node("f", "Frame", "page-1", 100.0);
        let rect = node("r", "VectorPath", "f", 5.0);
        let scene = DesignScene::from_nodes("page-1", false, &[frame, rect]);
        let mut n = 0;
        let mut next = || {
            n += 1;
            format!("c{n}")
        };

        let tree = scene.paste_ops(
            &scene.copy_layers(&["r".into(), "f".into()]),
            16.0,
            &mut next,
        );
        let parents: Vec<_> = tree
            .iter()
            .map(|op| match op {
                SceneOp::Create { parent, meta, .. } => {
                    assert!(!meta.contains_key("kind"));
                    (parent.clone().unwrap(), meta["x"].as_f64().unwrap())
                }
                other => panic!("{other:?}"),
            })
            .collect();
        assert_eq!(parents, [("page-1".into(), 116.0), ("$c1".into(), 5.0)]);

        let child = scene.copy_layers(&["r".into()]);
        let moved =
            DesignScene::from_nodes("page-1", false, &[node("f", "Frame", "page-1", 300.0)]);
        let other_page = DesignScene::from_nodes("page-2", false, &[]);
        for (target, root) in [(moved, "page-1"), (other_page, "page-2")] {
            let ops = target.paste_ops(&child, 16.0, &mut next);
            let [SceneOp::Create { parent, meta, .. }] = ops.as_slice() else {
                panic!("{ops:?}");
            };
            assert_eq!(parent.as_deref(), Some(root));
            assert_eq!(meta["x"], json!(121.0));
            assert_eq!(meta["y"], json!(36.0));
        }
    }
}
