//! Painter layers from stored nodes, built as the app builds its scene: shared styles first, then
//! the layers of copies, then hidden flags.

use super::{shape_of, style_of, Layer, Shape, Style};
use cboard_canvas::flags::hidden_ids;
use cboard_canvas::{bounds_from_meta, Aabb};
use cboard_core::component::{self, CopyState};
use cboard_core::{
    scene::SceneNodeKind,
    style::{resolve, Styles},
};
use serde_json::Value;
use std::collections::{HashMap, HashSet};

/// A stored node.
#[derive(Debug, Clone)]
pub struct Node {
    pub id: String,
    pub kind: String,
    pub parent: Option<String>,
    pub position: i64,
    pub title: String,
    pub text: String,
    pub meta: Value,
}

/// A layer of the page, as [`super::sheet`] takes it through [`Built::layer`].
pub struct Built {
    node: Node,
    kind: Option<SceneNodeKind>,
    shape: Shape,
    hidden: bool,
    local: Option<Aabb>,
    style: Style,
    copy: Option<CopyState>,
}

impl Built {
    pub fn layer(&self) -> Layer<'_> {
        Layer {
            id: &self.node.id,
            parent: self.node.parent.as_deref().unwrap_or_default(),
            kind: self.kind,
            shape: self.shape,
            hidden: self.hidden,
            local: self.local,
            style: self.style.clone(),
            meta: &self.node.meta,
            text: &self.node.text,
            copy: self.copy,
        }
    }
}

/// The layers under `root`, parents first and siblings bottom to top. `nodes` also holds the
/// mains their copies show, wherever those are.
pub fn scene_layers(root: &str, mut nodes: Vec<Node>, styles: &Styles) -> Vec<Built> {
    for meta in nodes.iter_mut().filter_map(|n| n.meta.as_object_mut()) {
        for (key, value) in resolve(meta, styles) {
            meta.insert(key.to_owned(), value);
        }
    }
    let mut children: HashMap<&str, Vec<&Node>> = HashMap::new();
    for n in &nodes {
        if let Some(p) = n.parent.as_deref() {
            children.entry(p).or_default().push(n);
        }
    }
    let mut on_page = HashSet::new();
    let mut copies = Vec::new();
    let mut stack = vec![root];
    while let Some(id) = stack.pop() {
        for n in children.get(id).into_iter().flatten() {
            if on_page.insert(n.id.as_str()) {
                if n.kind == SceneNodeKind::ComponentInstance.as_str() {
                    copies.push(n.id.as_str());
                }
                stack.push(&n.id);
            }
        }
    }
    let expansion = if copies.is_empty() {
        component::Expansion::default()
    } else {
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
        component::expand(&sources, &copies)
    };
    let inside: Vec<Node> = expansion
        .layers
        .into_iter()
        .map(|v| Node {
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

    let mut kids: HashMap<&str, Vec<&Node>> = HashMap::new();
    for n in nodes
        .iter()
        .filter(|n| on_page.contains(n.id.as_str()))
        .chain(&inside)
    {
        if let Some(p) = n.parent.as_deref() {
            kids.entry(p).or_default().push(n);
        }
    }
    for list in kids.values_mut() {
        list.sort_by_key(|n| n.position);
    }
    let mut ordered: Vec<&Node> = Vec::new();
    let mut seen = HashSet::new();
    let mut stack: Vec<&Node> = kids
        .get(root)
        .map(|l| l.iter().rev().copied().collect())
        .unwrap_or_default();
    while let Some(n) = stack.pop() {
        if !seen.insert(n.id.as_str()) {
            continue;
        }
        ordered.push(n);
        if let Some(l) = kids.get(n.id.as_str()) {
            stack.extend(l.iter().rev().copied());
        }
    }
    let hidden = hidden_ids(
        ordered
            .iter()
            .map(|n| (n.id.as_str(), n.parent.as_deref(), &n.meta)),
    );
    ordered
        .iter()
        .map(|&n| {
            let kind = SceneNodeKind::parse(&n.kind);
            let shape = shape_of(kind, &n.meta);
            let copy = copies.get(&n.id);
            // A copy draws and is placed by what its main gives it, not only by what it stores.
            let shown = copy.map_or(&n.meta, |c| &c.shown);
            Built {
                kind,
                shape,
                hidden: hidden.contains(n.id.as_str()),
                local: bounds_from_meta(shown),
                style: style_of(shown, &n.meta, &n.title, shape),
                copy: copy.map(|c| c.state),
                node: n.clone(),
            }
        })
        .collect()
}
