//! An agent's icon layer (#420) must name an icon there is. One that comes through sync with
//! another name is drawn as a box.

use super::ToolFail;
use cboard_core::scene::SceneOp;
use cboard_export::icons;
use serde_json::Value;
use std::collections::HashSet;

fn refuse(name: &str) -> ToolFail {
    // The whole name, then its parts, so that a near miss still gets an answer.
    let mut near = icons::search(name);
    for part in name.split(['-', '_', ' ']).filter(|p| p.len() > 2) {
        near.extend(icons::search(part));
    }
    let mut seen = HashSet::new();
    near.retain(|n| seen.insert(*n));
    if near.is_empty() {
        near = vec!["house", "search", "user", "settings", "check", "x", "plus"];
    }
    near.truncate(8);
    let name: String = name.chars().take(64).collect();
    ToolFail::new(
        "UNKNOWN_ICON",
        format!(
            "there is no icon named \"{name}\"; icon names are Lucide's, for example {}",
            near.join(", ")
        ),
    )
}

fn known(value: Option<&Value>) -> Result<(), ToolFail> {
    match value {
        // Removing it leaves a box.
        None | Some(Value::Null) => Ok(()),
        Some(Value::String(name)) if icons::find(name).is_some() => Ok(()),
        Some(Value::String(name)) => Err(refuse(name)),
        Some(other) => Err(refuse(&other.to_string())),
    }
}

/// `is_icon` says of a node that is already there whether it is an icon layer.
pub(super) fn check(
    ops: &[SceneOp],
    is_icon: impl Fn(&str) -> Result<bool, ToolFail>,
) -> Result<(), ToolFail> {
    let shape_is_icon = |v: Option<&Value>| v.and_then(Value::as_str) == Some("icon");
    // Those that become one in this call.
    let mut made = HashSet::new();
    for op in ops {
        match op {
            SceneOp::Create {
                meta,
                client_id: Some(id),
                ..
            } if shape_is_icon(meta.get("shape")) => {
                made.insert(format!("${id}"));
            }
            SceneOp::SetMeta { node, key, value }
                if key == "shape" && shape_is_icon(Some(value)) =>
            {
                made.insert(node.clone());
            }
            _ => {}
        }
    }
    for op in ops {
        match op {
            SceneOp::Create { meta, .. } if shape_is_icon(meta.get("shape")) => {
                if !meta.contains_key("icon") {
                    return Err(refuse(""));
                }
                known(meta.get("icon"))?;
            }
            SceneOp::SetMeta { node, key, value } if key == "icon" => {
                if let Err(refused) = known(Some(value)) {
                    if made.contains(node) || (!node.starts_with('$') && is_icon(node)?) {
                        return Err(refused);
                    }
                }
            }
            _ => {}
        }
    }
    Ok(())
}
