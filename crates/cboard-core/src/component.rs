//! Components (#411). A `ComponentMaster` holds the layers of a main component; a
//! `ComponentInstance` is a copy with no children of its own. A copy is expanded when it is read
//! and never written out: its layers are virtual, with ids `<copy>/<node of the main>`.

use crate::layout::{self, SizeMode};
use crate::scene::{valid_node_id, SceneError, SceneNodeKind};
use crate::style::StyleSlot;
use serde_json::{json, Map, Value};
use std::collections::{HashMap, HashSet};

/// Meta of a copy: the node id of its main.
pub const COMPONENT: &str = "component";
/// Meta of a main that was deleted: it left the page but its copies go on working.
pub const DELETED: &str = "component_deleted";
/// Meta of a main made from the UI kit: the kit item's key.
pub const KIT: &str = "kit";

const OVERRIDE_PREFIX: &str = "override:";
pub const MAX_OVERRIDE_KEY: usize = 512;
pub const MAX_OVERRIDE_TEXT: usize = 10_000;
const MAX_OVERRIDE_PAINT: usize = 64;
/// Components inside components, the outermost copy included.
pub const MAX_DEPTH: usize = 8;
/// Virtual layers one read makes at most.
pub const MAX_COPIED_LAYERS: usize = 20_000;
/// Layers inside layers, all components on the way included; expanding goes one call deeper each.
const MAX_NESTING: usize = 128;
/// The size of a copy when neither it nor its main has one.
pub const DEFAULT_SIZE: (f64, f64) = (160.0, 100.0);
const MIN_SIZE: f64 = 4.0;
/// What a copy takes from its main's own meta unless it sets its own.
const APPEARANCE: [&str; 5] = ["fill", "stroke", "stroke_width", "radius", "opacity"];
/// What a copy takes from a main that is a stack, whatever it stores itself.
pub const STACK: [&str; 5] = [
    layout::LAYOUT,
    layout::GAP,
    layout::PADDING,
    layout::ALIGN,
    layout::JUSTIFY,
];

/// What a copy may change about one layer of its main. The colour of text is its `Fill`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Prop {
    Fill,
    Stroke,
    Text,
    Hidden,
}

impl Prop {
    pub const ALL: [Prop; 4] = [Prop::Fill, Prop::Stroke, Prop::Text, Prop::Hidden];

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Fill => "fill",
            Self::Stroke => "stroke",
            Self::Text => "text",
            Self::Hidden => "hidden",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|p| p.as_str() == s)
    }
}

/// Whether `id` names a layer inside a copy, which no operation may target.
pub fn is_virtual(id: &str) -> bool {
    id.contains('/')
}

/// The copy that the virtual id belongs to and the path below it.
pub fn split_virtual(id: &str) -> Option<(&str, &str)> {
    id.split_once('/')
}

/// The meta key on a copy that overrides `prop` of the layer at `path`.
pub fn override_key(path: &str, prop: Prop) -> String {
    format!("{OVERRIDE_PREFIX}{path}:{}", prop.as_str())
}

pub fn is_override_key(key: &str) -> bool {
    key.starts_with(OVERRIDE_PREFIX)
}

pub fn parse_override_key(key: &str) -> Option<(&str, Prop)> {
    if key.len() > MAX_OVERRIDE_KEY {
        return None;
    }
    let (path, prop) = key.strip_prefix(OVERRIDE_PREFIX)?.rsplit_once(':')?;
    let segments = path.split('/').count();
    (segments <= MAX_DEPTH && path.split('/').all(valid_node_id))
        .then_some(path)
        .zip(Prop::parse(prop))
}

/// Refuses an override key or value of the wrong shape or size. `null` removes an override.
pub fn check_override(key: &str, value: &Value) -> Result<(), SceneError> {
    let refuse = |reason: &str| {
        Err(SceneError::InvalidMeta {
            key: key.chars().take(80).collect(),
            reason: reason.into(),
        })
    };
    let Some((_, prop)) = parse_override_key(key) else {
        return refuse("expected override:<node path>:fill, stroke, text or hidden");
    };
    let fits = |max: usize| value.as_str().is_some_and(|s| s.len() <= max);
    match prop {
        _ if value.is_null() => Ok(()),
        Prop::Hidden if value.is_boolean() => Ok(()),
        Prop::Text if fits(MAX_OVERRIDE_TEXT) => Ok(()),
        Prop::Fill | Prop::Stroke if fits(MAX_OVERRIDE_PAINT) => Ok(()),
        Prop::Hidden => refuse("expected true or false"),
        Prop::Text => refuse("expected text of at most 10000 bytes"),
        Prop::Fill | Prop::Stroke => refuse("expected a colour"),
    }
}

/// One stored node, as much of it as expanding needs.
#[derive(Debug, Clone, Copy)]
pub struct Source<'a> {
    pub id: &'a str,
    pub kind: Option<SceneNodeKind>,
    pub parent: Option<&'a str>,
    pub position: i64,
    pub meta: &'a Value,
    pub text: &'a str,
}

/// A layer inside a copy.
#[derive(Debug, Clone, PartialEq)]
pub struct Virtual {
    pub id: String,
    pub parent: String,
    pub kind: SceneNodeKind,
    pub position: i64,
    /// The main's layer with this copy's overrides and size applied. A copy inside keeps its own
    /// overrides here too, so that detaching can write it out as it is.
    pub meta: Value,
    pub text: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CopyState {
    Ready,
    /// The main is not in the scene.
    Missing,
    /// The main holds itself, directly or through others, or is nested too deeply.
    Loop,
    /// The layer or nesting limit was reached.
    TooLarge,
}

#[derive(Debug, Clone, PartialEq)]
pub struct CopyInfo {
    pub main: String,
    pub state: CopyState,
    pub title: String,
    pub deleted: bool,
    /// What the copy's own box draws and where it is: its meta over its main's appearance, with
    /// `x`, `y`, `w` and `h` filled in, and the main's layout when that is a stack.
    pub shown: Value,
}

#[derive(Debug, Clone, Default)]
pub struct Expansion {
    /// Parents before children, siblings bottom to top.
    pub layers: Vec<Virtual>,
    /// Every copy met, real and virtual, by its id.
    pub copies: HashMap<String, CopyInfo>,
}

fn num(meta: &Value, key: &str) -> Option<f64> {
    meta.get(key)
        .and_then(Value::as_f64)
        .filter(|v| v.is_finite())
}

fn size_of(meta: &Value) -> (f64, f64) {
    let side = |key, or: f64| num(meta, key).filter(|v| *v >= 0.0).unwrap_or(or);
    (side("w", DEFAULT_SIZE.0), side("h", DEFAULT_SIZE.1))
}

struct Index<'a> {
    nodes: HashMap<&'a str, Source<'a>>,
    children: HashMap<&'a str, Vec<Source<'a>>>,
}

impl<'a> Index<'a> {
    fn new(source: &[Source<'a>]) -> Self {
        let mut nodes = HashMap::with_capacity(source.len());
        let mut children: HashMap<&str, Vec<Source>> = HashMap::new();
        for node in source {
            nodes.insert(node.id, *node);
            if let Some(parent) = node.parent {
                children.entry(parent).or_default().push(*node);
            }
        }
        for list in children.values_mut() {
            list.sort_by_key(|n| n.position);
        }
        Self { nodes, children }
    }

    fn main(&self, id: &str) -> Option<Source<'a>> {
        self.nodes
            .get(id)
            .filter(|n| n.kind == Some(SceneNodeKind::ComponentMaster))
            .copied()
    }
}

struct Expander<'a> {
    index: Index<'a>,
    /// Mains being expanded, outermost first.
    open: Vec<&'a str>,
    out: Expansion,
    /// Whether anything in the copy being expanded is a stack.
    stacks: bool,
    nesting: usize,
}

/// A copy's overrides by the first node of their path, with the rest of the path.
type Overrides<'m> = HashMap<&'m str, Vec<(&'m str, Prop, &'m Value)>>;

impl<'a> Expander<'a> {
    /// Whether layers right under `parent` are not placed by a stack.
    fn is_free(&self, parent: Option<&str>) -> bool {
        parent
            .and_then(|p| self.index.nodes.get(p))
            .is_some_and(|p| layout::stack_axis(p.kind, p.meta).is_none())
    }

    /// `free` as [`Self::is_free`] says of the copy.
    fn copy(&mut self, id: &str, meta: &Value, free: bool) {
        let main_id = meta.get(COMPONENT).and_then(Value::as_str).unwrap_or("");
        let main = self.index.main(main_id);
        let looped =
            main.is_some_and(|m| self.open.contains(&m.id) || self.open.len() >= MAX_DEPTH);
        // The size of a main that holds this very copy may come from it, and would never settle.
        let own = main
            .filter(|_| !looped)
            .map_or(DEFAULT_SIZE, |m| size_of(m.meta));
        let size = (
            num(meta, "w").filter(|v| *v >= 0.0).unwrap_or(own.0),
            num(meta, "h").filter(|v| *v >= 0.0).unwrap_or(own.1),
        );
        let mut shown = Map::new();
        if let Some(from) = main.and_then(|m| m.meta.as_object()) {
            for key in APPEARANCE {
                shown.extend(from.get(key).map(|v| (key.to_owned(), v.clone())));
            }
        }
        shown.extend(meta.as_object().cloned().unwrap_or_default());
        for (key, or) in [("x", 0.0), ("y", 0.0), ("w", size.0), ("h", size.1)] {
            if num(meta, key).is_none() {
                shown.insert(key.to_owned(), json!(or));
            }
        }
        for key in STACK {
            shown.remove(key);
        }
        let stack = main.filter(|m| layout::stack_axis(m.kind, m.meta).is_some());
        if let Some(main) = stack {
            self.stacks = true;
            for key in STACK {
                shown.extend(main.meta.get(key).map(|v| (key.to_owned(), v.clone())));
            }
            // It fits its contents as the main does, until it is given a size. Outside a stack
            // there is nothing to fill, and the main's own size may come from this copy.
            for (mode, side) in [(layout::WIDTH_MODE, "w"), (layout::HEIGHT_MODE, "h")] {
                if (free || layout::size_mode(meta, mode) == SizeMode::Fixed)
                    && layout::size_mode(main.meta, mode) == SizeMode::Fit
                    && num(meta, side).is_none()
                {
                    shown.insert(mode.to_owned(), json!("fit"));
                }
            }
        }
        let state = match main {
            None => CopyState::Missing,
            Some(_) if looped => CopyState::Loop,
            Some(_) => CopyState::Ready,
        };
        self.out.copies.insert(
            id.to_owned(),
            CopyInfo {
                main: main_id.to_owned(),
                state,
                title: main
                    .and_then(|m| m.meta.get("title").and_then(Value::as_str))
                    .unwrap_or_default()
                    .to_owned(),
                deleted: main.is_some_and(|m| m.meta.get(DELETED) == Some(&Value::Bool(true))),
                shown: Value::Object(shown),
            },
        );
        let Some(main) = main.filter(|_| state == CopyState::Ready) else {
            return;
        };
        let ratio = |new: f64, old: f64| if old > 0.0 { new / old } else { 1.0 };
        let scale = if stack.is_some() {
            (1.0, 1.0)
        } else {
            (ratio(size.0, own.0), ratio(size.1, own.1))
        };
        let mut overrides = Overrides::new();
        for (key, value) in meta.as_object().into_iter().flatten() {
            if let Some((path, prop)) = parse_override_key(key) {
                let (first, rest) = path.split_once('/').unwrap_or((path, ""));
                overrides
                    .entry(first)
                    .or_default()
                    .push((rest, prop, value));
            }
        }
        self.open.push(main.id);
        self.children(id, main.id, id, scale, &overrides);
        self.open.pop();
    }

    /// Lays out the stacks of `copy`, whose layers are those from `from` on: its texts and its
    /// size may not be those the main was laid out with.
    fn lay_out(&mut self, copy: &str, from: usize) {
        let Expansion { layers, copies } = &mut self.out;
        let layers = &mut layers[from..];
        let Some(root) = copies.get(copy) else { return };
        let mut at: HashMap<&str, usize> = HashMap::with_capacity(layers.len() + 1);
        at.insert(copy, 0);
        at.extend(
            layers
                .iter()
                .enumerate()
                .map(|(i, l)| (l.id.as_str(), i + 1)),
        );
        // A copy acts as the frame its main is.
        let holder = Some(SceneNodeKind::ComponentMaster);
        let mut nodes = vec![layout::Node {
            kind: holder,
            parent: None,
            meta: &root.shown,
            text: "",
            size: None,
        }];
        nodes.extend(layers.iter().map(|l| {
            let inner = copies.get(&l.id);
            layout::Node {
                kind: inner.map_or(Some(l.kind), |_| holder),
                parent: at.get(l.parent.as_str()).copied(),
                meta: inner.map_or(&l.meta, |c| &c.shown),
                text: &l.text,
                size: None,
            }
        }));
        let changes = layout::changes(&nodes);
        for change in changes {
            let put = |meta: &mut Value| meta[change.key] = json!(change.value);
            let Some(i) = change.node.checked_sub(1) else {
                if let Some(info) = copies.get_mut(copy) {
                    put(&mut info.shown);
                }
                continue;
            };
            put(&mut layers[i].meta);
            if let Some(info) = copies.get_mut(&layers[i].id) {
                put(&mut info.shown);
            }
        }
    }

    /// The layers under node `from` of a main, as children of the virtual layer `parent`.
    /// `scale` applies to them: a group passes it on, a frame keeps what is in it.
    fn children(
        &mut self,
        copy: &str,
        from: &str,
        parent: &str,
        scale: (f64, f64),
        overrides: &Overrides,
    ) {
        if self.nesting >= MAX_NESTING {
            if let Some(info) = self.out.copies.get_mut(copy) {
                info.state = CopyState::TooLarge;
            }
            return;
        }
        self.nesting += 1;
        let free = self.is_free(Some(from));
        let list = self.index.children.get(from).cloned().unwrap_or_default();
        for node in list {
            let Some(kind) = node.kind else { continue };
            self.stacks |= layout::stack_axis(node.kind, node.meta).is_some();
            if self.out.layers.len() >= MAX_COPIED_LAYERS {
                if let Some(info) = self.out.copies.get_mut(copy) {
                    info.state = CopyState::TooLarge;
                }
                break;
            }
            let mut meta = node.meta.as_object().cloned().unwrap_or_default();
            meta.remove("locked");
            let mut text = node.text.to_owned();
            if scale != (1.0, 1.0) {
                let base = (kind == SceneNodeKind::ComponentInstance)
                    .then(|| meta.get(COMPONENT).and_then(Value::as_str))
                    .flatten()
                    .and_then(|id| self.index.main(id))
                    .map(|m| size_of(m.meta));
                for (key, by, or) in [
                    ("x", scale.0, None),
                    ("y", scale.1, None),
                    ("w", scale.0, base.map(|b| b.0)),
                    ("h", scale.1, base.map(|b| b.1)),
                ] {
                    if let Some(was) = meta.get(key).and_then(Value::as_f64).or(or) {
                        let mut next = (was * by).round();
                        if key == "w" || key == "h" {
                            next = next.max(was.min(MIN_SIZE));
                        }
                        meta.insert(key.to_owned(), json!(next));
                    }
                }
            }
            for (rest, prop, value) in overrides.get(node.id).into_iter().flatten() {
                if rest.is_empty() {
                    match prop {
                        Prop::Text => {
                            if let Some(s) = value.as_str().filter(|_| kind.has_text()) {
                                s.clone_into(&mut text);
                            }
                        }
                        _ => {
                            meta.insert(prop.as_str().to_owned(), (*value).clone());
                            // The copy's own value does not follow the style the main uses.
                            match prop {
                                Prop::Fill => meta.remove(StyleSlot::Fill.link_key()),
                                Prop::Stroke => meta.remove(StyleSlot::Stroke.link_key()),
                                _ => None,
                            };
                        }
                    }
                } else if kind == SceneNodeKind::ComponentInstance {
                    meta.insert(override_key(rest, *prop), (*value).clone());
                }
            }
            let id = format!("{copy}/{}", node.id);
            let meta = Value::Object(meta);
            self.out.layers.push(Virtual {
                id: id.clone(),
                parent: parent.to_owned(),
                kind,
                position: node.position,
                meta: meta.clone(),
                text,
            });
            if kind == SceneNodeKind::ComponentInstance {
                self.copy(&id, &meta, free);
            } else {
                let inner = if kind == SceneNodeKind::Group {
                    scale
                } else {
                    (1.0, 1.0)
                };
                self.children(copy, node.id, &id, inner, overrides);
            }
        }
        self.nesting -= 1;
    }

    fn whole(&mut self, node: Source<'a>) {
        let from = self.out.layers.len();
        self.stacks = false;
        self.copy(node.id, node.meta, self.is_free(node.parent));
        if self.stacks {
            self.lay_out(node.id, from);
        }
    }
}

fn expander<'a>(nodes: &[Source<'a>]) -> Expander<'a> {
    Expander {
        index: Index::new(nodes),
        open: Vec::new(),
        out: Expansion::default(),
        stacks: false,
        nesting: 0,
    }
}

/// Expands the copies `copies` among `nodes`, which also hold the mains and their layers.
pub fn expand(nodes: &[Source<'_>], copies: &[&str]) -> Expansion {
    let mut expander = expander(nodes);
    for id in copies {
        if let Some(node) = expander.index.nodes.get(id).copied() {
            expander.whole(node);
        }
    }
    expander.out
}

/// The size each copy in `groups` shows, without keeping its layers. Copies that differ in nothing
/// that sizes them are worked out once. Each group stops at [`MAX_COPIED_LAYERS`], where the rest
/// get the size they store; other groups do not count, so the sizes in one never depend on them.
pub fn measure<'a>(nodes: &[Source<'a>], groups: &[Vec<&'a str>]) -> HashMap<&'a str, (f64, f64)> {
    let mut expander = expander(nodes);
    // The size and the number of layers it took.
    let mut known: HashMap<String, ((f64, f64), usize)> = HashMap::new();
    let mut sizes = HashMap::new();
    for group in groups {
        let mut layers = 0;
        let mut counted = HashSet::new();
        for &id in group {
            let Some(node) = expander.index.nodes.get(id).copied() else {
                continue;
            };
            let sizing: Vec<(&String, &Value)> = node
                .meta
                .as_object()
                .into_iter()
                .flatten()
                .filter(|(key, _)| {
                    [COMPONENT, "w", "h", layout::WIDTH_MODE, layout::HEIGHT_MODE]
                        .contains(&key.as_str())
                        || is_override_key(key)
                })
                .collect();
            let key = json!([sizing, expander.is_free(node.parent)]).to_string();
            if !counted.contains(&key) && layers >= MAX_COPIED_LAYERS {
                sizes.insert(id, size_of(node.meta));
                continue;
            }
            let (size, took) = *known.entry(key.clone()).or_insert_with(|| {
                expander.out = Expansion::default();
                expander.whole(node);
                let shown = expander.out.copies.get(id).map(|c| size_of(&c.shown));
                (
                    shown.unwrap_or(DEFAULT_SIZE),
                    expander.out.layers.len().max(1),
                )
            });
            if counted.insert(key) {
                layers += took;
            }
            sizes.insert(id, size);
        }
    }
    sizes
}

/// Whether main `from` is, or holds a copy that leads to, main `to`. `uses` lists the mains
/// that the copies inside a main point at.
pub fn reaches(from: &str, to: &str, mut uses: impl FnMut(&str) -> Vec<String>) -> bool {
    let mut seen = HashSet::new();
    let mut stack = vec![from.to_owned()];
    while let Some(main) = stack.pop() {
        if main == to {
            return true;
        }
        if seen.insert(main.clone()) {
            stack.extend(uses(&main));
        }
    }
    false
}

#[cfg(test)]
mod tests;
