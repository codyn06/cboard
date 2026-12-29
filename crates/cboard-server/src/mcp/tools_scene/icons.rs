//! An agent's icon layer (#420) must name an icon there is. One that comes through sync with
//! another name is drawn as a box.

use super::ToolFail;
use cboard_core::scene::SceneOp;
use cboard_export::icons;
use serde_json::Value;

fn refuse(name: &str) -> ToolFail {
    // The whole name, then its parts, so that a near miss still gets an answer.
    let mut near = icons::search(name);
    for part in name.split(['-', '_', ' ']).filter(|p| p.len() > 2) {
        near.extend(icons::search(part));
    }
    let mut seen = std::collections::HashSet::new();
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

pub(super) fn check(ops: &[SceneOp]) -> Result<(), ToolFail> {
    for op in ops {
        match op {
            SceneOp::Create { meta, .. } => {
                if meta.get("shape").and_then(Value::as_str) == Some("icon")
                    && !meta.contains_key("icon")
                {
                    return Err(refuse(""));
                }
                known(meta.get("icon"))?;
            }
            SceneOp::SetMeta { key, value, .. } if key == "icon" => known(Some(value))?,
            _ => {}
        }
    }
    Ok(())
}
