//! Named styles on the canvas (#410): showing linked layers and the writes the inspector makes.

use super::{parse_css_color, DesignScene, Layer, SceneNode};
use crate::color_picker::rgba_to_hex;
use cboard_core::{
    scene::SceneOp,
    style::{
        check_name, check_value, link_json, linked_style, linked_to, plain_value, resolve,
        StyleKind, StyleSlot, Styles, MAX_STYLES,
    },
};
use serde_json::{json, Map, Value};
use std::borrow::Cow;

/// What the inspector asks of the style in one slot of a layer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StyleAction {
    Apply(String),
    /// A style of this name from the layer's current value, applied to it.
    New(String),
    /// A new value for the linked style, as typed.
    SetValue(String),
    Rename(String),
    Delete,
    Detach,
}

/// A style value as people read and type it.
pub fn style_text(value: &Value) -> String {
    match value.get("font_size") {
        Some(size) => size.to_string(),
        None => value.as_str().unwrap_or_default().to_owned(),
    }
}

impl DesignScene {
    pub fn styles(&self) -> &Styles {
        &self.styles
    }

    /// The style the layer's slot is linked to.
    pub fn linked_style(&self, id: &str, slot: StyleSlot) -> Option<&str> {
        let meta = self.get(id)?.node.meta.as_object()?;
        linked_style(meta, slot, &self.styles)
    }

    /// The write for `action` on the layer's slot, or what to tell the person.
    pub fn style_ops(
        &self,
        id: &str,
        slot: StyleSlot,
        action: &StyleAction,
    ) -> Result<Vec<SceneOp>, String> {
        let layer = self.get(id).ok_or("This layer is gone")?;
        let set = |key: &str, value: Value| SceneOp::SetMeta {
            node: id.to_owned(),
            key: key.to_owned(),
            value,
        };
        // The plain value where it differs, then the link.
        let apply = |name: &str, style: &Value| -> Result<Vec<SceneOp>, String> {
            let value = plain_value(slot, style).ok_or("That style does not fit here")?;
            let mut ops = Vec::new();
            if layer.node.meta.get(slot.plain_key()) != Some(&value) {
                ops.push(set(slot.plain_key(), value));
            }
            ops.push(set(slot.link_key(), link_json(name, style)));
            Ok(ops)
        };
        let linked = || {
            self.linked_style(id, slot)
                .map(str::to_owned)
                .ok_or("This layer has no style")
        };
        let free = |name: &str| -> Result<String, String> {
            let name = check_name(name).map_err(reason)?;
            if self.styles.contains_key(&name) {
                return Err(format!("A style named {name} already exists"));
            }
            Ok(name)
        };
        Ok(match action {
            StyleAction::Apply(name) => {
                let style = self.styles.get(name).ok_or("That style is gone")?;
                apply(name, style)?
            }
            StyleAction::New(name) => {
                let name = free(name)?;
                if self.styles.len() >= MAX_STYLES {
                    return Err(format!("A project has at most {MAX_STYLES} styles"));
                }
                let style = current_value(layer, slot)?;
                let mut ops = vec![SceneOp::SetStyle {
                    name: name.clone(),
                    value: style.clone(),
                }];
                ops.extend(apply(&name, &style)?);
                ops
            }
            StyleAction::SetValue(raw) => {
                let name = linked()?;
                let value = typed_value(slot, raw)?;
                if self.styles.get(&name) == Some(&value) {
                    return Ok(Vec::new());
                }
                vec![SceneOp::SetStyle { name, value }]
            }
            StyleAction::Rename(to) => {
                let name = linked()?;
                if to.trim() == name {
                    return Ok(Vec::new());
                }
                vec![SceneOp::RenameStyle {
                    name,
                    to: free(to)?,
                }]
            }
            StyleAction::Delete => vec![SceneOp::DeleteStyle { name: linked()? }],
            StyleAction::Detach => {
                linked()?;
                vec![set(slot.link_key(), Value::Null)]
            }
        })
    }
}

fn reason(e: cboard_core::scene::SceneError) -> String {
    match e {
        cboard_core::scene::SceneError::InvalidStyle(why) => {
            let mut c = why.chars();
            c.next()
                .map(|f| f.to_uppercase().chain(c).collect())
                .unwrap_or_default()
        }
        other => other.to_string(),
    }
}

/// The style value the layer's slot shows now.
fn current_value(layer: &Layer, slot: StyleSlot) -> Result<Value, String> {
    match slot.kind() {
        StyleKind::Text => Ok(json!({"font_size": f64::from(layer.style.font_size)})),
        StyleKind::Color => layer
            .node
            .meta
            .get(slot.plain_key())
            .and_then(Value::as_str)
            .and_then(parse_css_color)
            .map(|c| json!(rgba_to_hex(c)))
            .ok_or_else(|| "Set a colour first".to_owned()),
    }
}

fn typed_value(slot: StyleSlot, raw: &str) -> Result<Value, String> {
    let value = match slot.kind() {
        StyleKind::Text => raw
            .trim()
            .parse::<f64>()
            .ok()
            .map(|size| json!({"font_size": size})),
        StyleKind::Color => parse_css_color(raw.trim()).map(|c| json!(rgba_to_hex(c))),
    };
    value
        .filter(|v| check_value(v).is_ok())
        .ok_or_else(|| match slot.kind() {
            StyleKind::Text => "Type a size from 6 to 256".to_owned(),
            StyleKind::Color => "Type a colour such as #1d4ed8".to_owned(),
        })
}

fn meta_of(node: &mut SceneNode) -> Option<&mut Map<String, Value>> {
    node.meta.as_object_mut()
}

/// Drops links left by a deleted style `name` that were made to another value than `style`.
fn drop_stale(nodes: &mut [SceneNode], name: &str, style: &Value) {
    for meta in nodes.iter_mut().filter_map(meta_of) {
        for slot in StyleSlot::ALL {
            let stale = meta
                .get(slot.link_key())
                .is_some_and(|l| l["name"] == name && !linked_to(l, slot, style));
            if stale {
                meta.remove(slot.link_key());
            }
        }
    }
}

/// The local effect of an operation on the styles and on the links of `nodes`; [`shown`]
/// then carries a changed value into the linked layers.
pub(super) fn apply_local(op: &SceneOp, nodes: &mut [SceneNode], styles: &mut Styles) {
    match op {
        SceneOp::SetStyle { name, value } => {
            if !styles.contains_key(name) {
                drop_stale(nodes, name, value);
            }
            styles.insert(name.clone(), value.clone());
        }
        SceneOp::RenameStyle { name, to } => {
            let Some(value) = styles.remove(name) else {
                return;
            };
            drop_stale(nodes, to, &value);
            styles.insert(to.clone(), value);
            for meta in nodes.iter_mut().filter_map(meta_of) {
                for slot in StyleSlot::ALL {
                    if let Some(link) = meta.get_mut(slot.link_key()) {
                        if link["name"] == name.as_str() {
                            link["name"] = json!(to);
                        }
                    }
                }
            }
        }
        SceneOp::DeleteStyle { name } => {
            styles.remove(name);
        }
        SceneOp::ApplyStyle { node, slot, name } => {
            let (Some(style), Some(n)) =
                (styles.get(name), nodes.iter_mut().find(|n| n.id == *node))
            else {
                return;
            };
            if let (Some(value), Some(meta)) = (plain_value(*slot, style), meta_of(n)) {
                meta.insert(slot.plain_key().to_owned(), value);
                meta.insert(slot.link_key().to_owned(), link_json(name, style));
            }
        }
        _ => {}
    }
}

/// `nodes` with the current values of the styles their layers are linked to.
pub(super) fn shown<'a>(nodes: &'a [SceneNode], styles: &Styles) -> Cow<'a, [SceneNode]> {
    if styles.is_empty() {
        return Cow::Borrowed(nodes);
    }
    let mut nodes = nodes.to_vec();
    for meta in nodes.iter_mut().filter_map(meta_of) {
        for (key, value) in resolve(meta, styles) {
            meta.insert(key.to_owned(), value);
        }
    }
    Cow::Owned(nodes)
}

#[cfg(test)]
mod tests;
