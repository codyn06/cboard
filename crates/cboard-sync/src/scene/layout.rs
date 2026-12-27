//! Auto layout on the stored scene (#412): the stacks a write touches are laid out in the same
//! change, and after a merge those whose layout came out different.

use super::{alive, kind_of, meta_json, meta_str, meta_text, storage, styles_of, SCENE_TREE};
use cboard_core::component::{measure, Source, COMPONENT, MAX_DEPTH};
use cboard_core::layout::{self, Node};
use cboard_core::scene::{SceneError, SceneNodeKind, SceneOp};
use cboard_core::style::{resolve, Styles};
use loro::{Frontiers, LoroDoc, LoroTree, TreeID, TreeParentId};
use serde_json::Value;
use std::collections::{HashMap, HashSet};

/// A main laid out late can still change the stacks that hold its copies; each pass brings the
/// result one component further out.
const PASSES: usize = MAX_DEPTH;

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

/// `root` and everything under it, parents before children, with the current text styles: a layer
/// linked while its style changed elsewhere still holds the old size.
fn read(tree: &LoroTree, styles: &Styles, root: TreeID) -> Vec<Read> {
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
            let mut meta = meta.map(|m| meta_json(&m)).unwrap_or_default();
            for (key, value) in resolve(&meta, styles) {
                meta.insert(key.to_owned(), value);
            }
            let meta = Value::Object(meta);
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

/// What each copy in `stacks` measures.
fn copy_sizes(
    tree: &LoroTree,
    styles: &Styles,
    stacks: &[Vec<Read>],
) -> HashMap<TreeID, (f64, f64)> {
    let copies: Vec<Vec<(TreeID, String)>> = stacks
        .iter()
        .map(|list| {
            list.iter()
                .filter(|n| n.kind == Some(SceneNodeKind::ComponentInstance))
                .map(|n| (n.id, n.id.to_string()))
                .collect()
        })
        .collect();
    if copies.iter().all(Vec::is_empty) {
        return HashMap::new();
    }
    // Every main they need, each read once.
    let mut mains: Vec<Vec<Read>> = Vec::new();
    let mut wanted: Vec<TreeID> = stacks.iter().flatten().filter_map(main_of).collect();
    let mut seen = HashSet::new();
    while let Some(main) = wanted.pop() {
        if alive(tree, main) && seen.insert(main) {
            let list = read(tree, styles, main);
            wanted.extend(list.iter().filter_map(main_of));
            mains.push(list);
        }
    }
    // A main inside another is in two lists; the one that knows its parent counts.
    let inner: HashSet<TreeID> = mains
        .iter()
        .chain(stacks)
        .flatten()
        .filter(|n| n.parent.is_some())
        .map(|n| n.id)
        .collect();
    let mut known = HashSet::new();
    let named: Vec<(&Read, String, Option<String>, i64)> = mains
        .iter()
        .chain(stacks)
        .flat_map(|list| {
            list.iter().enumerate().map(move |(i, n)| {
                // Parents come first and siblings in order, so the place in the list orders them.
                (n, n.parent.map(|p| list[p].id.to_string()), i as i64)
            })
        })
        .filter(|(n, ..)| (n.parent.is_some() || !inner.contains(&n.id)) && known.insert(n.id))
        .map(|(n, parent, position)| (n, n.id.to_string(), parent, position))
        .collect();
    let sources: Vec<Source> = named
        .iter()
        .map(|(n, id, parent, position)| Source {
            id,
            kind: n.kind,
            parent: parent.as_deref(),
            position: *position,
            meta: &n.meta,
            text: &n.text,
        })
        .collect();
    let groups: Vec<Vec<&str>> = copies
        .iter()
        .map(|list| list.iter().map(|c| c.1.as_str()).collect())
        .collect();
    let sizes = measure(&sources, &groups);
    copies
        .iter()
        .flatten()
        .filter_map(|(id, name)| Some((*id, *sizes.get(name.as_str())?)))
        .collect()
}

/// What one stack should store, and which of those values it does not store yet.
struct Solved {
    root: TreeID,
    targets: Vec<(TreeID, &'static str, f64)>,
    stale: Vec<usize>,
}

/// Works out the stacks at `roots`; also whether there are copies in them.
fn solve(doc: &LoroDoc, roots: &[TreeID]) -> (Vec<Solved>, bool) {
    if roots.is_empty() {
        return (Vec::new(), false);
    }
    let tree = &doc.get_tree(SCENE_TREE);
    let styles = &styles_of(doc);
    let stacks: Vec<Vec<Read>> = roots.iter().map(|&r| read(tree, styles, r)).collect();
    let sizes = copy_sizes(tree, styles, &stacks);
    let solved = stacks
        .iter()
        .zip(roots)
        .map(|(data, &root)| {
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
            Solved {
                root,
                stale: (0..targets.len())
                    .filter(|&i| layout::differs(&nodes, &targets[i]))
                    .collect(),
                targets: targets
                    .iter()
                    .map(|t| (data[t.node].id, t.key, t.value))
                    .collect(),
            }
        })
        .collect();
    (solved, !sizes.is_empty())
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
pub(super) fn apply(doc: &LoroDoc, touched: &[TreeID]) -> Result<(), SceneError> {
    let tree = &doc.get_tree(SCENE_TREE);
    let copies = copies_of(tree, touched);
    let tops = top_stacks(tree, touched.iter().copied().chain(copies));
    for _ in 0..PASSES {
        let (solved, copies) = solve(doc, &tops);
        let mut wrote = false;
        for stack in &solved {
            for &i in &stack.stale {
                write(tree, stack.targets[i])?;
                wrote = true;
            }
        }
        if !(wrote && copies) {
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

/// Writes the stacks that a remote update, imported since `before`, made to lay out differently.
/// An update that only carries values another computer worked out changes no layout here, so it is
/// never answered.
pub(crate) fn settle(doc: &LoroDoc, before: &Frontiers) -> Result<(), SceneError> {
    let (solved, _) = solve(doc, &all_stacks(&doc.get_tree(SCENE_TREE)));
    let stale: Vec<Solved> = solved.into_iter().filter(|s| !s.stale.is_empty()).collect();
    if stale.is_empty() {
        return Ok(());
    }
    let old = doc.fork_at(before).map_err(|e| storage(format!("{e:?}")))?;
    let mut roots = all_stacks(&old.get_tree(SCENE_TREE));
    roots.retain(|root| stale.iter().any(|s| s.root == *root));
    let (was, _) = solve(&old, &roots);
    let was: HashMap<TreeID, _> = was.into_iter().map(|s| (s.root, s.targets)).collect();
    let changed: Vec<TreeID> = stale
        .iter()
        .filter(|s| was.get(&s.root) != Some(&s.targets))
        .map(|s| s.root)
        .collect();
    apply(doc, &changed)
}

#[cfg(test)]
#[path = "layout_tests.rs"]
mod tests;
