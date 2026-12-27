//! Auto layout on the stored scene (#412): the stacks a write touches are laid out in the same
//! change, and after a merge those whose layout came out different.

use super::{alive, kind_of, meta_json, meta_str, meta_text, storage};
use cboard_core::component::{expand, Source, COMPONENT, MAX_DEPTH};
use cboard_core::layout::{self, Node};
use cboard_core::scene::{SceneError, SceneNodeKind, SceneOp};
use loro::{LoroTree, TreeID, TreeParentId};
use serde_json::Value;
use std::collections::{HashMap, HashSet};

/// A main laid out late can still change the stacks that hold its copies; each pass brings the
/// result one component further out.
const PASSES: usize = MAX_DEPTH;

/// What the stacks of a document should store, per top stack.
#[derive(Default)]
pub(crate) struct Plan(HashMap<TreeID, Vec<(TreeID, &'static str, f64)>>);

/// Notes the parent an operation is about to take a node from.
pub(super) fn note_parent(tree: &LoroTree, op: &SceneOp, touched: &mut Vec<TreeID>) {
    let (SceneOp::Move { node, .. } | SceneOp::Delete { node }) = op else {
        return;
    };
    // A `$name` is a node of this batch, which the stacks around it see anyway.
    if let Ok(id) = TreeID::try_from(node.as_str()) {
        if alive(tree, id) {
            touched.extend(parent_of(tree, id));
        }
    }
}

fn parent_of(tree: &LoroTree, id: TreeID) -> Option<TreeID> {
    match tree.parent(id)? {
        TreeParentId::Node(p) => Some(p),
        _ => None,
    }
}

/// Only reads two keys, so a write with no stack around it costs next to nothing.
fn is_stack(tree: &LoroTree, id: TreeID) -> bool {
    let Ok(meta) = tree.get_meta(id) else {
        return false;
    };
    meta.get(layout::LAYOUT).is_some()
        && matches!(
            kind_of(tree, id),
            Some(SceneNodeKind::Frame | SceneNodeKind::ComponentMaster)
        )
}

/// The stack around each of `nodes` that no other stack is around. Everything a change inside it
/// can resize or move is below it.
fn top_stacks(tree: &LoroTree, nodes: impl IntoIterator<Item = TreeID>) -> Vec<TreeID> {
    // The top stack at or above a node, for the nodes already walked.
    let mut known: HashMap<TreeID, Option<TreeID>> = HashMap::new();
    let mut found = HashSet::new();
    let mut tops = Vec::new();
    for node in nodes {
        let mut path = Vec::new();
        let mut at = Some(node).filter(|&n| alive(tree, n));
        let mut top = None;
        while let Some(id) = at {
            if let Some(above) = known.get(&id) {
                top = *above;
                break;
            }
            path.push(id);
            at = parent_of(tree, id);
        }
        for id in path.into_iter().rev() {
            if top.is_none() && is_stack(tree, id) {
                top = Some(id);
            }
            known.insert(id, top);
        }
        if let Some(top) = top {
            if found.insert(top) {
                tops.push(top);
            }
        }
    }
    tops
}

/// One node as read for the layout.
struct Read {
    id: TreeID,
    /// Index of the parent in the same list.
    parent: Option<usize>,
    kind: Option<SceneNodeKind>,
    meta: Value,
    text: String,
}

/// `root` and everything under it, parents before children.
fn read(tree: &LoroTree, root: TreeID) -> Vec<Read> {
    let mut ids = vec![(root, None)];
    let mut next = 0;
    while next < ids.len() {
        let children = tree.children(ids[next].0).unwrap_or_default();
        ids.extend(children.into_iter().map(|c| (c, Some(next))));
        next += 1;
    }
    ids.into_iter()
        .map(|(id, parent)| {
            let kind = kind_of(tree, id);
            let meta = tree.get_meta(id).ok();
            let text = meta
                .as_ref()
                .filter(|_| kind == Some(SceneNodeKind::TextNode))
                .and_then(|m| meta_text(m).map(|t| t.to_string()))
                .unwrap_or_default();
            let meta = meta.map_or(Value::Null, |m| Value::Object(meta_json(&m)));
            Read {
                id,
                parent,
                kind,
                meta,
                text,
            }
        })
        .collect()
}

fn main_of(node: &Read) -> Option<TreeID> {
    (node.kind == Some(SceneNodeKind::ComponentInstance))
        .then(|| node.meta.get(COMPONENT)?.as_str())
        .flatten()
        .and_then(|id| TreeID::try_from(id).ok())
}

/// What each copy among `nodes` measures.
fn copy_sizes(tree: &LoroTree, nodes: &[Read]) -> HashMap<TreeID, (f64, f64)> {
    let copies: Vec<String> = nodes
        .iter()
        .filter(|n| n.kind == Some(SceneNodeKind::ComponentInstance))
        .map(|n| n.id.to_string())
        .collect();
    if copies.is_empty() {
        return HashMap::new();
    }
    // The copies, and every main they need with what is in it.
    let mut lists: Vec<Vec<Read>> = Vec::new();
    let mut wanted: Vec<TreeID> = nodes.iter().filter_map(main_of).collect();
    let mut seen = HashSet::new();
    while let Some(main) = wanted.pop() {
        if alive(tree, main) && seen.insert(main) {
            let list = read(tree, main);
            wanted.extend(list.iter().filter_map(main_of));
            lists.push(list);
        }
    }
    let named: Vec<(&Read, String, Option<String>, i64)> = std::iter::once(nodes)
        .chain(lists.iter().map(Vec::as_slice))
        .flat_map(|list| {
            list.iter().enumerate().map(|(i, n)| {
                // Parents come first and siblings in order, so the place in the list orders them.
                let parent = n.parent.map(|p| list[p].id.to_string());
                (n, n.id.to_string(), parent, i as i64)
            })
        })
        .collect();
    let mut known = HashSet::new();
    let sources: Vec<Source> = named
        .iter()
        .filter(|(n, ..)| known.insert(n.id))
        .map(|(n, id, parent, position)| Source {
            id,
            kind: n.kind,
            parent: parent.as_deref(),
            position: *position,
            meta: &n.meta,
            text: &n.text,
        })
        .collect();
    let ids: Vec<&str> = copies.iter().map(String::as_str).collect();
    let expansion = expand(&sources, &ids);
    ids.iter()
        .filter_map(|id| {
            let shown = &expansion.copies.get(*id)?.shown;
            let side = |key: &str| shown.get(key).and_then(Value::as_f64);
            Some((TreeID::try_from(*id).ok()?, (side("w")?, side("h")?)))
        })
        .collect()
}

/// What the stack at `root` should store, and which of those values it does not store yet.
fn solve(tree: &LoroTree, root: TreeID) -> (Vec<(TreeID, &'static str, f64)>, Vec<usize>) {
    let data = read(tree, root);
    let sizes = copy_sizes(tree, &data);
    let nodes: Vec<Node> = data
        .iter()
        .map(|n| Node {
            kind: n.kind,
            parent: n.parent,
            meta: &n.meta,
            text: &n.text,
            size: sizes.get(&n.id).copied(),
        })
        .collect();
    let targets = layout::targets(&nodes);
    let stale = (0..targets.len())
        .filter(|&i| layout::differs(&nodes, &targets[i]))
        .collect();
    let targets = targets
        .iter()
        .map(|t| (data[t.node].id, t.key, t.value))
        .collect();
    (targets, stale)
}

/// The copies that show something of the mains around `touched`, directly or through others.
fn copies_of(tree: &LoroTree, touched: &[TreeID]) -> Vec<TreeID> {
    let mains_around = |id: TreeID, into: &mut HashSet<TreeID>| {
        let mut at = Some(id).filter(|&n| alive(tree, n));
        while let Some(n) = at {
            if kind_of(tree, n) == Some(SceneNodeKind::ComponentMaster) {
                into.insert(n);
            }
            at = parent_of(tree, n);
        }
    };
    let mut mains = HashSet::new();
    for id in touched {
        mains_around(*id, &mut mains);
    }
    if mains.is_empty() {
        return Vec::new();
    }
    let mut copies: Vec<(TreeID, TreeID)> = tree
        .nodes()
        .into_iter()
        .filter(|&id| {
            alive(tree, id) && kind_of(tree, id) == Some(SceneNodeKind::ComponentInstance)
        })
        .filter_map(|id| {
            let of = meta_str(&tree.get_meta(id).ok()?, COMPONENT)?;
            Some((id, TreeID::try_from(of.as_str()).ok()?))
        })
        .collect();
    let mut found = Vec::new();
    loop {
        let (hit, rest): (Vec<_>, Vec<_>) =
            copies.into_iter().partition(|(_, of)| mains.contains(of));
        if hit.is_empty() {
            return found;
        }
        for (id, _) in hit {
            mains_around(id, &mut mains);
            found.push(id);
        }
        copies = rest;
    }
}

fn write(tree: &LoroTree, (id, key, value): (TreeID, &str, f64)) -> Result<(), SceneError> {
    // The targets are whole numbers well inside i64.
    tree.get_meta(id)
        .map_err(storage)?
        .insert(key, value as i64)
        .map_err(storage)
}

/// Lays out the stacks around `touched`.
pub(super) fn apply(tree: &LoroTree, touched: &[TreeID]) -> Result<(), SceneError> {
    let copies = copies_of(tree, touched);
    let tops = top_stacks(tree, touched.iter().copied().chain(copies));
    for _ in 0..PASSES {
        let mut wrote = false;
        for &root in &tops {
            let (targets, stale) = solve(tree, root);
            wrote |= !stale.is_empty();
            for i in stale {
                write(tree, targets[i])?;
            }
        }
        if !wrote {
            break;
        }
    }
    Ok(())
}

fn all_stacks(tree: &LoroTree) -> Vec<TreeID> {
    let stacks: Vec<TreeID> = tree
        .nodes()
        .into_iter()
        .filter(|&id| alive(tree, id) && is_stack(tree, id))
        .collect();
    top_stacks(tree, stacks)
}

pub(crate) fn plan(tree: &LoroTree) -> Plan {
    Plan(
        all_stacks(tree)
            .into_iter()
            .map(|root| (root, solve(tree, root).0))
            .collect(),
    )
}

/// Writes the stacks whose layout is not the one in `before`. An update that only carries values
/// another computer worked out changes no layout here, so it is never answered.
pub(crate) fn settle(tree: &LoroTree, before: &Plan) -> Result<(), SceneError> {
    let changed: Vec<TreeID> = plan(tree)
        .0
        .into_iter()
        .filter(|(root, targets)| before.0.get(root) != Some(targets))
        .map(|(root, _)| root)
        .collect();
    apply(tree, &changed)
}

#[cfg(test)]
#[path = "layout_tests.rs"]
mod tests;
