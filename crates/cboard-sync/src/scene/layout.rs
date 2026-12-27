//! Auto layout on the stored scene (#412): the stacks a write touches are laid out in the same
//! change, and after a merge those whose layout came out different.

use super::{alive, kind_of, meta_json, meta_text, storage};
use cboard_core::layout::{self, Node};
use cboard_core::scene::{SceneError, SceneNodeKind, SceneOp};
use loro::{LoroTree, TreeID, TreeParentId};
use serde_json::Value;
use std::collections::{HashMap, HashSet};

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

/// What the stack at `root` should store, and which of those values it does not store yet.
fn solve(tree: &LoroTree, root: TreeID) -> (Vec<(TreeID, &'static str, f64)>, Vec<usize>) {
    let mut ids = vec![root];
    let mut parents = vec![None];
    let mut next = 0;
    while next < ids.len() {
        for child in tree.children(ids[next]).unwrap_or_default() {
            ids.push(child);
            parents.push(Some(next));
        }
        next += 1;
    }
    let data: Vec<(Option<SceneNodeKind>, Value, String)> = ids
        .iter()
        .map(|&id| {
            let Ok(meta) = tree.get_meta(id) else {
                return (None, Value::Null, String::new());
            };
            let kind = kind_of(tree, id);
            let text = (kind == Some(SceneNodeKind::TextNode))
                .then(|| meta_text(&meta).map(|t| t.to_string()))
                .flatten()
                .unwrap_or_default();
            (kind, Value::Object(meta_json(&meta)), text)
        })
        .collect();
    let nodes: Vec<Node> = data
        .iter()
        .zip(parents)
        .map(|((kind, meta, text), parent)| Node {
            kind: *kind,
            parent,
            meta,
            text,
        })
        .collect();
    let targets = layout::targets(&nodes);
    let stale = (0..targets.len())
        .filter(|&i| layout::differs(&nodes, &targets[i]))
        .collect();
    let targets = targets
        .iter()
        .map(|t| (ids[t.node], t.key, t.value))
        .collect();
    (targets, stale)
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
    for root in top_stacks(tree, touched.iter().copied()) {
        let (targets, stale) = solve(tree, root);
        for i in stale {
            write(tree, targets[i])?;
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
    for root in all_stacks(tree) {
        let (targets, stale) = solve(tree, root);
        if before.0.get(&root) != Some(&targets) {
            for i in stale {
                write(tree, targets[i])?;
            }
        }
    }
    Ok(())
}

#[cfg(test)]
#[path = "layout_tests.rs"]
mod tests;
