//! Copies in `inspect_ui_frame` (#411): which component each is, what it overrides, and the
//! layers it shows, under ids that no operation can target.

use super::{geometry, resolve_tokens, ToolFail, MAX_SUBTREE};
use cboard_core::component::{expand, parse_override_key, CopyState, Source, COMPONENT};
use cboard_core::scene::{SceneError, SceneNodeKind};
use serde_json::{json, Map, Value};
use std::collections::{HashMap, HashSet};

/// Reads the mains that `nodes` copy, directly or through others.
pub(super) fn mains(
    node_json: &impl Fn(&str) -> Result<Value, SceneError>,
    nodes: &mut Vec<Value>,
) -> Result<(), SceneError> {
    let named = |n: &Value| n["meta"][COMPONENT].as_str().map(str::to_owned);
    let mut wanted: Vec<String> = nodes.iter().filter_map(named).collect();
    let mut seen: HashSet<String> = nodes
        .iter()
        .filter_map(|n| n["id"].as_str().map(str::to_owned))
        .collect();
    while let Some(id) = wanted.pop() {
        let mut stack = vec![(id, 0i64)];
        while let Some((id, position)) = stack.pop() {
            if !seen.insert(id.clone()) {
                continue;
            }
            // A main that is gone leaves its copies marked as missing.
            let Ok(mut node) = node_json(&id) else {
                continue;
            };
            node["position"] = json!(position);
            wanted.extend(named(&node));
            for (i, child) in node["children"]
                .as_array()
                .into_iter()
                .flatten()
                .enumerate()
            {
                stack.extend(child.as_str().map(|c| (c.to_owned(), i as i64)));
            }
            nodes.push(node);
        }
    }
    Ok(())
}

fn state(state: CopyState) -> &'static str {
    match state {
        CopyState::Ready => "ready",
        CopyState::Missing => "missing",
        CopyState::Loop => "loop",
        CopyState::TooLarge => "too_large",
    }
}

/// Puts each copy's layers after it in `out`, and says what it is a copy of. Returns whether
/// the node limit cut some.
pub(super) fn add(
    node_json: impl Fn(&str) -> Result<Value, SceneError>,
    tokens: &Value,
    mode: &str,
    out: &mut Vec<Value>,
) -> Result<bool, ToolFail> {
    let copies: Vec<String> = out
        .iter()
        .filter(|n| n["kind"] == "ComponentInstance")
        .filter_map(|n| n["id"].as_str().map(str::to_owned))
        .collect();
    if copies.is_empty() {
        return Ok(false);
    }
    let mut nodes = Vec::new();
    for id in &copies {
        nodes.push(node_json(id)?);
    }
    mains(&node_json, &mut nodes)?;
    let sources: Vec<Source> = nodes
        .iter()
        .map(|n| Source {
            id: n["id"].as_str().unwrap_or_default(),
            kind: n["kind"].as_str().and_then(SceneNodeKind::parse),
            parent: n["parent"].as_str(),
            position: n["position"].as_i64().unwrap_or(0),
            meta: &n["meta"],
            text: n["text"].as_str().unwrap_or_default(),
        })
        .collect();
    let ids: Vec<&str> = copies.iter().map(String::as_str).collect();
    let expansion = expand(&sources, &ids);
    let mut inside: HashMap<&str, Vec<usize>> = HashMap::new();
    for (i, layer) in expansion.layers.iter().enumerate() {
        inside.entry(&layer.parent).or_default().push(i);
    }
    let describe = |id: &str, entry: &mut Value, meta: &Value| {
        let Some(info) = expansion.copies.get(id) else {
            return;
        };
        entry["component"] = json!({
            "id": info.main, "title": info.title, "state": state(info.state),
            "deleted": info.deleted,
        });
        let mut overrides = Map::new();
        for (key, value) in meta.as_object().into_iter().flatten() {
            if let Some((path, prop)) = parse_override_key(key) {
                let of = overrides.entry(path).or_insert_with(|| json!({}));
                of[prop.as_str()] = value.clone();
            }
        }
        entry["overrides"] = Value::Object(overrides);
        entry["geometry"] = geometry(&resolve_tokens(&info.shown, tokens, mode));
    };
    let mut all = Vec::with_capacity(out.len() + expansion.layers.len());
    let mut truncated = false;
    for mut node in out.drain(..) {
        let id = node["id"].as_str().unwrap_or_default().to_owned();
        let depth = node["depth"].as_u64().unwrap_or(0);
        let meta = node["meta"].clone();
        describe(&id, &mut node, &meta);
        all.push(node);
        let children = |of: &str, depth: u64| {
            let list = inside.get(of).cloned().unwrap_or_default();
            list.into_iter().rev().map(move |i| (i, depth + 1))
        };
        let mut stack: Vec<(usize, u64)> = children(&id, depth).collect();
        while let Some((i, depth)) = stack.pop() {
            if all.len() >= MAX_SUBTREE {
                truncated = true;
                break;
            }
            let layer = &expansion.layers[i];
            let meta = resolve_tokens(&layer.meta, tokens, mode);
            let mut entry = json!({
                "id": layer.id, "kind": layer.kind.as_str(), "parent": layer.parent,
                "depth": depth, "geometry": geometry(&meta),
                "text": layer.kind.has_text().then_some(&layer.text), "meta": meta,
            });
            describe(&layer.id, &mut entry, &layer.meta);
            all.push(entry);
            stack.extend(children(&layer.id, depth));
        }
    }
    *out = all;
    Ok(truncated)
}
