//! Named styles in the `default` mode of the token map, and the layers linked to them (#410).

use super::{
    alive, design_tokens, json_to_loro, kind_of, loro_to_json, meta_json, storage, SCENE_TREE,
    TOKENS,
};
use cboard_core::{
    scene::{SceneError, SceneNodeKind},
    style::{
        check_name, check_value, link_json, linked_to, live_link, plain_value, resolve, StyleSlot,
        Styles, MAX_STYLES,
    },
};
use loro::{Container, LoroDoc, LoroMap, TreeID, ValueOrContainer};
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};

const MODE: &str = "default";

/// The styles of `doc`, aliases resolved. Entries that are not a valid style are left out.
pub fn styles_of(doc: &LoroDoc) -> Styles {
    let tokens = design_tokens(doc);
    let Some(entries) = tokens.get(MODE).and_then(Value::as_object) else {
        return Styles::new();
    };
    entries
        .iter()
        .filter(|(_, t)| check_value(&t["value"]).is_ok())
        .map(|(name, t)| (name.clone(), t["value"].clone()))
        .collect()
}

fn entries(doc: &LoroDoc) -> Option<LoroMap> {
    match doc.get_map(TOKENS).get(MODE) {
        Some(ValueOrContainer::Container(Container::Map(m))) => Some(m),
        _ => None,
    }
}

/// Mergeable, so two computers making their first style at once keep both.
fn entries_mut(doc: &LoroDoc) -> Result<LoroMap, SceneError> {
    match entries(doc) {
        Some(m) => Ok(m),
        None => doc
            .get_map(TOKENS)
            .ensure_mergeable_map(MODE)
            .map_err(storage),
    }
}

fn raw(map: &LoroMap, name: &str) -> Option<Value> {
    match map.get(name)? {
        ValueOrContainer::Value(v) => Some(loro_to_json(&v)),
        ValueOrContainer::Container(_) => None,
    }
}

fn existing(doc: &LoroDoc, name: &str) -> Result<(LoroMap, Value), SceneError> {
    entries(doc)
        .and_then(|m| raw(&m, name).map(|v| (m, v)))
        .ok_or_else(|| SceneError::StyleNotFound(name.to_owned()))
}

fn link_of(meta: &LoroMap, slot: StyleSlot) -> Option<Value> {
    match meta.get(slot.link_key())? {
        ValueOrContainer::Value(v) => Some(loro_to_json(&v)),
        ValueOrContainer::Container(_) => None,
    }
}

fn write(meta: &LoroMap, key: &str, value: &Value) -> Result<(), SceneError> {
    meta.insert(key, json_to_loro(value)).map_err(storage)
}

/// Style operations of one batch.
#[derive(Default)]
pub(super) struct Writer {
    /// Nodes with a link to each name. Built on first use and only added to after, so each
    /// use re-reads the link.
    index: Option<HashMap<String, HashSet<TreeID>>>,
    /// Nodes whose plain values or links the batch wrote.
    touched: HashSet<TreeID>,
    /// Nodes whose text size a style wrote.
    resized: Vec<TreeID>,
}

impl Writer {
    fn index_node(index: &mut HashMap<String, HashSet<TreeID>>, meta: &LoroMap, id: TreeID) {
        for slot in StyleSlot::ALL {
            if let Some(name) = link_of(meta, slot)
                .as_ref()
                .and_then(|l| l["name"].as_str())
            {
                index.entry(name.to_owned()).or_default().insert(id);
            }
        }
    }

    /// The live nodes that may link to `name`, with their meta.
    fn linked(&mut self, doc: &LoroDoc, name: &str) -> Vec<(TreeID, LoroMap)> {
        let tree = doc.get_tree(SCENE_TREE);
        let index = self.index.get_or_insert_with(|| {
            let mut index = HashMap::new();
            for id in tree.nodes() {
                if let Some(meta) = alive(&tree, id).then(|| tree.get_meta(id).ok()).flatten() {
                    Self::index_node(&mut index, &meta, id);
                }
            }
            index
        });
        index
            .get(name)
            .into_iter()
            .flatten()
            .filter(|id| alive(&tree, **id))
            .filter_map(|id| Some((*id, tree.get_meta(*id).ok()?)))
            .collect()
    }

    /// Call after writing `key` of `id`.
    pub fn touch(&mut self, doc: &LoroDoc, id: TreeID, key: &str) {
        if !StyleSlot::ALL
            .iter()
            .any(|s| key == s.plain_key() || key == s.link_key())
        {
            return;
        }
        self.touched.insert(id);
        if let (Some(index), Ok(meta)) = (&mut self.index, doc.get_tree(SCENE_TREE).get_meta(id)) {
            Self::index_node(index, &meta, id);
        }
    }

    /// Links to a `name` with no style were left by a deleted one: those made to another value
    /// must not pick up the style about to take the name.
    fn drop_stale(&mut self, doc: &LoroDoc, name: &str, style: &Value) -> Result<(), SceneError> {
        for (_, meta) in self.linked(doc, name) {
            for slot in StyleSlot::ALL {
                if link_of(&meta, slot)
                    .is_some_and(|l| l["name"] == name && !linked_to(&l, slot, style))
                {
                    meta.delete(slot.link_key()).map_err(storage)?;
                }
            }
        }
        Ok(())
    }

    pub fn set(&mut self, doc: &LoroDoc, name: &str, value: &Value) -> Result<(), SceneError> {
        let name = check_name(name)?;
        let kind = check_value(value)?;
        let before = styles_of(doc);
        let map = entries_mut(doc)?;
        let new = raw(&map, &name).is_none();
        if new && map.len() >= MAX_STYLES {
            return Err(SceneError::InvalidStyle(format!(
                "a project has at most {MAX_STYLES} styles"
            )));
        }
        if before
            .get(&name)
            .is_some_and(|old| check_value(old).is_ok_and(|old| old != kind))
        {
            return Err(SceneError::InvalidStyle(format!(
                "{name} is already a style of the other kind"
            )));
        }
        if new {
            self.drop_stale(doc, &name, value)?;
        }
        write(&map, &name, value)?;
        // Aliases of this style changed with it.
        for (changed, style) in styles_of(doc) {
            if before.get(&changed).is_none_or(|old| *old == style) {
                continue;
            }
            for (id, meta) in self.linked(doc, &changed) {
                let plain = meta_json(&meta);
                for slot in StyleSlot::ALL {
                    if live_link(&plain, slot) != Some(changed.as_str()) {
                        continue;
                    }
                    if let Some(value) = plain_value(slot, &style) {
                        write(&meta, slot.plain_key(), &value)?;
                        write(&meta, slot.link_key(), &link_json(&changed, &style))?;
                        if slot == StyleSlot::Text {
                            self.resized.push(id);
                        }
                    }
                }
            }
        }
        Ok(())
    }

    pub fn rename(&mut self, doc: &LoroDoc, name: &str, to: &str) -> Result<(), SceneError> {
        let name = name.trim();
        let to = check_name(to)?;
        let (map, value) = existing(doc, name)?;
        if name == to {
            return Ok(());
        }
        if raw(&map, &to).is_some() {
            return Err(SceneError::InvalidStyle(format!(
                "a style named {to} already exists"
            )));
        }
        if let Some(style) = styles_of(doc).get(name) {
            self.drop_stale(doc, &to, style)?;
        }
        map.delete(name).map_err(storage)?;
        write(&map, &to, &value)?;
        let alias = json!({"$alias": name});
        let aliases: Vec<String> = map
            .keys()
            .map(|k| k.to_string())
            .filter(|k| raw(&map, k).as_ref() == Some(&alias))
            .collect();
        for key in aliases {
            write(&map, &key, &json!({"$alias": to}))?;
        }
        for (id, meta) in self.linked(doc, name) {
            for slot in StyleSlot::ALL {
                if let Some(mut link) = link_of(&meta, slot).filter(|l| l["name"] == name) {
                    link["name"] = json!(to);
                    write(&meta, slot.link_key(), &link)?;
                }
            }
            if let Some(index) = &mut self.index {
                index.entry(to.clone()).or_default().insert(id);
            }
        }
        Ok(())
    }

    pub fn delete(&mut self, doc: &LoroDoc, name: &str) -> Result<(), SceneError> {
        let name = name.trim();
        let (map, _) = existing(doc, name)?;
        map.delete(name).map_err(storage)
    }

    pub fn apply(
        &mut self,
        doc: &LoroDoc,
        id: TreeID,
        node: &str,
        slot: StyleSlot,
        name: &str,
    ) -> Result<(), SceneError> {
        let name = name.trim();
        let styles = styles_of(doc);
        let style = styles
            .get(name)
            .ok_or_else(|| SceneError::StyleNotFound(name.to_owned()))?;
        let value = plain_value(slot, style).ok_or_else(|| {
            SceneError::InvalidStyle(format!("{name} does not suit {}", slot.plain_key()))
        })?;
        let tree = doc.get_tree(SCENE_TREE);
        let kind = kind_of(&tree, id).ok_or_else(|| SceneError::NodeNotFound(node.to_owned()))?;
        let takes = match slot {
            StyleSlot::Text => kind == SceneNodeKind::TextNode,
            StyleSlot::Fill | StyleSlot::Stroke => kind != SceneNodeKind::Group,
        };
        if !takes {
            return Err(SceneError::InvalidStyle(format!(
                "a {} has no {}",
                kind.as_str(),
                slot.plain_key()
            )));
        }
        let meta = tree.get_meta(id).map_err(storage)?;
        write(&meta, slot.plain_key(), &value)?;
        write(&meta, slot.link_key(), &link_json(name, style))?;
        if let Some(index) = &mut self.index {
            Self::index_node(index, &meta, id);
        }
        Ok(())
    }

    /// Gives layers written with a live link to an older value the current one. Returns the nodes whose
    /// text size a style changed.
    pub fn finish(mut self, doc: &LoroDoc) -> Result<Vec<TreeID>, SceneError> {
        if self.touched.is_empty() {
            return Ok(self.resized);
        }
        let styles = styles_of(doc);
        let tree = doc.get_tree(SCENE_TREE);
        for id in self.touched {
            let Some(meta) = alive(&tree, id).then(|| tree.get_meta(id).ok()).flatten() else {
                continue;
            };
            for (key, value) in resolve(&meta_json(&meta), &styles) {
                write(&meta, key, &value)?;
                if key == StyleSlot::Text.plain_key() {
                    self.resized.push(id);
                }
            }
        }
        Ok(self.resized)
    }
}

#[cfg(test)]
mod tests;
