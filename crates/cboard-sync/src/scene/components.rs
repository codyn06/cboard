//! Component rules for writes (#411): what a copy may name, overrides, no component inside
//! itself, and mains that are deleted but kept for their copies.

use super::is_override_key;
use super::{alive, create_node, kind_of, meta_json, meta_str, storage, Ctx};
use cboard_core::component::{check_override, reaches, COMPONENT, DELETED, KIT};
use cboard_core::scene::{valid_node_id, SceneError, SceneNodeKind};
use cboard_core::ui_kit;
use loro::{TreeID, TreeParentId};
use serde_json::{Map, Value};
use std::collections::HashSet;

/// Longest `component` value accepted: an id, a client reference or a title.
const MAX_NAME: usize = 200;

/// Refuses override and `component` values that a `kind` node may not hold, and turns a
/// component's name or a UI kit item into the id of its main.
pub(super) fn prepare(
    cx: &Ctx<'_>,
    kind: SceneNodeKind,
    key: &str,
    value: &Value,
) -> Result<Value, SceneError> {
    let is_copy = kind == SceneNodeKind::ComponentInstance;
    if is_override_key(key) {
        if !is_copy {
            return Err(invalid(key, "only a copy of a component has overrides"));
        }
        check_override(key, value)?;
    }
    if key != COMPONENT || !is_copy || value.is_null() {
        return Ok(value.clone());
    }
    let name = value
        .as_str()
        .filter(|s| !s.is_empty() && s.len() <= MAX_NAME)
        .ok_or_else(|| invalid(key, "expected a component's id or name"))?;
    resolve(cx, name).map(|id| Value::String(id.to_string()))
}

fn invalid(key: &str, reason: impl Into<String>) -> SceneError {
    SceneError::InvalidMeta {
        key: key.chars().take(80).collect(),
        reason: reason.into(),
    }
}

fn flag(cx: &Ctx<'_>, id: TreeID) -> Map<String, Value> {
    cx.tree
        .get_meta(id)
        .map(|m| meta_json(&m))
        .unwrap_or_default()
}

/// Live main components that are not deleted, oldest first.
fn mains(cx: &Ctx<'_>) -> Vec<(TreeID, Map<String, Value>)> {
    let mut out: Vec<(TreeID, Map<String, Value>)> = cx
        .tree
        .nodes()
        .into_iter()
        .filter(|&id| {
            alive(&cx.tree, id) && kind_of(&cx.tree, id) == Some(SceneNodeKind::ComponentMaster)
        })
        .map(|id| (id, flag(cx, id)))
        .filter(|(_, meta)| meta.get(DELETED) != Some(&Value::Bool(true)))
        .collect();
    out.sort_by_key(|(id, _)| (id.counter, id.peer));
    out
}

fn resolve(cx: &Ctx<'_>, name: &str) -> Result<TreeID, SceneError> {
    let refuse = |reason: String| Err(invalid(COMPONENT, reason));
    if name.starts_with('$') || valid_node_id(name) {
        let id = match name.strip_prefix('$') {
            Some(client) => cx.refs.get(client).copied(),
            None => TreeID::try_from(name).ok(),
        };
        // A main deleted for good is still named by the copies that undo brings back.
        return match id.filter(|&id| cx.tree.contains(id)) {
            Some(id)
                if !alive(&cx.tree, id)
                    || kind_of(&cx.tree, id) == Some(SceneNodeKind::ComponentMaster) =>
            {
                Ok(id)
            }
            _ => refuse(format!("{name} is not a component")),
        };
    }
    let mains = mains(cx);
    if !name.starts_with(ui_kit::PREFIX) {
        let named: Vec<TreeID> = mains
            .iter()
            .filter(|(_, meta)| {
                meta.get("title")
                    .and_then(Value::as_str)
                    .is_some_and(|t| t.trim().eq_ignore_ascii_case(name.trim()))
            })
            .map(|(id, _)| *id)
            .collect();
        match named.as_slice() {
            [] => {}
            [one] => return Ok(*one),
            several => {
                let ids: Vec<String> = several.iter().take(20).map(ToString::to_string).collect();
                return refuse(format!(
                    "several components are named {name}; use one of the ids {}",
                    ids.join(", ")
                ));
            }
        }
    }
    let Some(item) = ui_kit::find(name) else {
        return refuse(format!("no component or UI kit item is named {name}"));
    };
    let made = mains
        .iter()
        .find(|(_, meta)| meta.get(KIT).and_then(Value::as_str) == Some(item.key));
    if let Some((id, _)) = made {
        return Ok(*id);
    }
    let main = create_node(
        &cx.tree,
        SceneNodeKind::ComponentMaster,
        None,
        None,
        &item.meta(),
        None,
    )?;
    for part in item.parts {
        create_node(
            &cx.tree,
            part.kind(),
            Some(main),
            None,
            &part.meta(),
            part.words(),
        )?;
    }
    Ok(main)
}

/// The live nodes at and under `id`.
fn subtree(cx: &Ctx<'_>, id: TreeID) -> Vec<TreeID> {
    let mut out = Vec::new();
    let mut stack = vec![id];
    while let Some(id) = stack.pop() {
        if alive(&cx.tree, id) {
            out.push(id);
            stack.extend(cx.tree.children(id).unwrap_or_default());
        }
    }
    out
}

/// The main a live copy names.
fn copied(cx: &Ctx<'_>, id: TreeID) -> Option<String> {
    (kind_of(&cx.tree, id) == Some(SceneNodeKind::ComponentInstance))
        .then(|| cx.tree.get_meta(id).ok())
        .flatten()
        .and_then(|m| meta_str(&m, COMPONENT))
}

/// Takes the mains under `target` out to the scene root, marked as deleted, so their copies go
/// on working. A main with no layers and no copies has nothing to keep. Returns whether `target`
/// itself is left to delete.
pub(super) fn keep_mains(cx: &Ctx<'_>, target: TreeID) -> Result<bool, SceneError> {
    let going: Vec<TreeID> = subtree(cx, target)
        .into_iter()
        .filter(|&id| kind_of(&cx.tree, id) == Some(SceneNodeKind::ComponentMaster))
        .collect();
    if going.is_empty() {
        return Ok(true);
    }
    let used: HashSet<String> = cx
        .tree
        .nodes()
        .into_iter()
        .filter(|&id| alive(&cx.tree, id))
        .filter_map(|id| copied(cx, id))
        .collect();
    let mut delete = true;
    for main in going {
        let empty = cx.tree.children(main).unwrap_or_default().is_empty();
        if empty && !used.contains(&main.to_string()) {
            continue;
        }
        delete &= main != target;
        let meta = cx.tree.get_meta(main).map_err(storage)?;
        if flag(cx, main).get(DELETED) != Some(&Value::Bool(true)) {
            meta.insert(DELETED, true).map_err(storage)?;
        }
        if matches!(cx.tree.parent(main), Some(TreeParentId::Node(_))) {
            cx.tree.mov(main, TreeParentId::Root).map_err(storage)?;
        }
    }
    Ok(delete)
}

/// Refuses the batch when a copy it made, moved or retargeted sits inside the component it
/// copies, directly or through other components.
pub(super) fn refuse_loops(cx: &Ctx<'_>, touched: &[TreeID]) -> Result<(), SceneError> {
    let uses = |main: &str| {
        TreeID::try_from(main)
            .ok()
            .filter(|&id| cx.tree.contains(id))
            .map(|id| {
                subtree(cx, id)
                    .into_iter()
                    .filter_map(|n| copied(cx, n))
                    .collect()
            })
            .unwrap_or_default()
    };
    let mut seen = HashSet::new();
    for copy in touched.iter().flat_map(|&id| subtree(cx, id)) {
        let Some(of) = copied(cx, copy).filter(|_| seen.insert(copy)) else {
            continue;
        };
        let mut up = cx.tree.parent(copy);
        while let Some(TreeParentId::Node(around)) = up {
            if kind_of(&cx.tree, around) == Some(SceneNodeKind::ComponentMaster)
                && reaches(&of, &around.to_string(), uses)
            {
                return Err(SceneError::ComponentLoop);
            }
            up = cx.tree.parent(around);
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests;
