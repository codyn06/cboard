//! Copies of a scene document for a project file. A node keeps its id, and the copy keeps a full
//! history, which sharing needs: Loro's shallow snapshots cannot be sent to a room, and keep the
//! text of deleted nodes.

use super::{prepare_doc, BACKLINKS, SCENE_TREE, TOKENS};
use cboard_core::scene::SceneError;
use loro::{
    json::redact, Container, JsonMapOp, JsonOpContent, JsonSchema, LoroDoc, LoroMap, LoroValue,
    ValueOrContainer, VersionRange, VersionVector,
};
use std::collections::HashMap;

/// What a stored string becomes, by the map key that holds it. `None` keeps it.
pub type Rewrite<'a> = &'a dyn Fn(&str, &str) -> Option<String>;

fn failed(e: impl std::fmt::Debug) -> SceneError {
    SceneError::Storage(format!("{e:?}"))
}

fn history(doc: &LoroDoc) -> Result<JsonSchema, SceneError> {
    doc.try_export_json_updates(&VersionVector::default(), &doc.oplog_vv())
        .map_err(failed)
}

fn replay(history: JsonSchema) -> Result<LoroDoc, SceneError> {
    let doc = LoroDoc::new();
    prepare_doc(&doc);
    let status = doc.import_json_updates(history).map_err(failed)?;
    if status.pending.is_some() {
        return Err(failed("the history of the scene is not whole"));
    }
    Ok(doc)
}

fn rewritten(key: &str, value: &LoroValue, rewrite: Rewrite) -> LoroValue {
    match value {
        LoroValue::String(s) => match rewrite(key, s) {
            Some(new) => new.into(),
            None => value.clone(),
        },
        LoroValue::List(list) => list
            .iter()
            .map(|v| rewritten(key, v, rewrite))
            .collect::<Vec<_>>()
            .into(),
        LoroValue::Map(map) => map
            .iter()
            .map(|(k, v)| (k.to_string(), rewritten(k, v, rewrite)))
            .collect::<HashMap<_, _>>()
            .into(),
        other => other.clone(),
    }
}

/// `doc` with nothing that was deleted or replaced in it: its history is blanked, and what the
/// scene shows now is written again. `legacy_id`s stay, also of deleted nodes, or older rows would
/// bring those nodes back.
pub fn current_only(doc: &LoroDoc, rewrite: Rewrite) -> Result<LoroDoc, SceneError> {
    let mut json = history(doc)?;
    let mut kept = Vec::new();
    for (c, change) in json.changes.iter().enumerate() {
        for (o, op) in change.ops.iter().enumerate() {
            if let JsonOpContent::Map(JsonMapOp::Insert { key, value }) = &op.content {
                if key == "legacy_id" {
                    kept.push((c, o, rewritten(key, value, rewrite)));
                }
            }
        }
    }
    let mut all = VersionRange::new();
    for (peer, end) in doc.oplog_vv().iter() {
        all.insert(*peer, 0, *end);
    }
    redact(&mut json, all).map_err(failed)?;
    for (c, o, old) in kept {
        if let JsonOpContent::Map(JsonMapOp::Insert { value, .. }) =
            &mut json.changes[c].ops[o].content
        {
            *value = old;
        }
    }
    let clean = replay(json)?;
    let tree = doc.get_tree(SCENE_TREE);
    let copy = clean.get_tree(SCENE_TREE);
    for id in tree.nodes() {
        if tree.is_node_deleted(&id).map_err(failed)? {
            continue;
        }
        let from = tree.get_meta(id).map_err(failed)?;
        restore(&from, &copy.get_meta(id).map_err(failed)?, rewrite)?;
    }
    for root in [TOKENS, BACKLINKS] {
        restore(&doc.get_map(root), &clean.get_map(root), rewrite)?;
    }
    clean.commit();
    Ok(clean)
}

fn restore(from: &LoroMap, to: &LoroMap, rewrite: Rewrite) -> Result<(), SceneError> {
    let keys: Vec<String> = from.keys().map(|k| k.to_string()).collect();
    for key in keys {
        match from.get(&key) {
            Some(ValueOrContainer::Value(v)) => {
                to.insert(&key, rewritten(&key, &v, rewrite))
                    .map_err(failed)?;
            }
            Some(ValueOrContainer::Container(Container::Text(text))) => {
                let Some(ValueOrContainer::Container(Container::Text(copy))) = to.get(&key) else {
                    return Err(failed("a text is missing from the copy"));
                };
                copy.delete(0, copy.len_unicode()).map_err(failed)?;
                copy.apply_delta(&text.to_delta()).map_err(failed)?;
            }
            Some(ValueOrContainer::Container(Container::Map(map))) => {
                let Some(ValueOrContainer::Container(Container::Map(copy))) = to.get(&key) else {
                    return Err(failed("a map is missing from the copy"));
                };
                restore(&map, &copy, rewrite)?;
            }
            // A scene holds no other containers.
            _ => {}
        }
    }
    Ok(())
}

/// `doc` with other strings in its maps, those of its history included.
pub fn with_values(doc: &LoroDoc, rewrite: Rewrite) -> Result<LoroDoc, SceneError> {
    let mut json = history(doc)?;
    for change in &mut json.changes {
        for op in &mut change.ops {
            if let JsonOpContent::Map(JsonMapOp::Insert { key, value }) = &mut op.content {
                *value = rewritten(key, value, rewrite);
            }
        }
    }
    replay(json)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scene::project;
    use loro::{ExportMode, LoroText, TreeParentId};

    fn keep(_: &str, _: &str) -> Option<String> {
        None
    }

    fn everything(doc: &LoroDoc) -> String {
        let json = doc.export_json_updates(&VersionVector::default(), &doc.oplog_vv());
        format!(
            "{}{:?}",
            serde_json::to_string(&json.unwrap()).unwrap(),
            doc.get_deep_value()
        )
    }

    fn sample() -> LoroDoc {
        let doc = LoroDoc::new();
        doc.set_peer_id(7).unwrap();
        prepare_doc(&doc);
        let tree = doc.get_tree(SCENE_TREE);
        let node = |parent: TreeParentId, title: &str, body: &str| {
            let id = tree.create(parent).unwrap();
            let meta = tree.get_meta(id).unwrap();
            meta.insert("kind", "NotebookDoc").unwrap();
            meta.insert("title", title).unwrap();
            let text = meta.insert_container("text", LoroText::new()).unwrap();
            text.insert(0, body).unwrap();
            (id, meta, text)
        };
        let (_, meta, text) = node(TreeParentId::Root, "old-title", "gone-words|kept-words");
        text.mark(0..6, "link", "https://gone.example").unwrap();
        text.mark(11..15, "link", "https://kept.example").unwrap();
        let (dead, dead_meta, dead_text) = node(TreeParentId::Root, "dead-title", "dead-words");
        dead_text
            .mark(0..3, "link", "https://dead.example")
            .unwrap();
        dead_meta.insert("legacy_id", "journal:abc").unwrap();
        node(TreeParentId::Node(dead), "kid-title", "kid-words");
        doc.get_map(TOKENS).insert("colour", "old-value").unwrap();
        doc.commit();
        text.delete(0, 11).unwrap();
        meta.insert("title", "new-title").unwrap();
        doc.get_map(TOKENS).insert("colour", "new-value").unwrap();
        tree.delete(dead).unwrap();
        doc.commit();
        doc
    }

    #[test]
    fn a_copy_holds_what_the_scene_shows_and_nothing_that_was_deleted() {
        let doc = sample();
        let clean = current_only(&doc, &keep).unwrap();
        assert_eq!(project(&clean), project(&doc));
        let bytes = clean.export(ExportMode::Snapshot).unwrap();
        let read = LoroDoc::new();
        prepare_doc(&read);
        read.import(&bytes).unwrap();
        assert!(!read.is_shallow());
        let all = everything(&read);
        for gone in ["gone", "dead", "kid-", "old-"] {
            assert!(!all.contains(gone), "{gone}: {all}");
        }
        for kept in [
            "kept-words",
            "new-title",
            "https://kept.example",
            "new-value",
            "journal:abc",
        ] {
            assert!(all.contains(kept), "{kept}");
        }
        let text = |d: &LoroDoc| {
            let tree = d.get_tree(SCENE_TREE);
            let id = tree.roots()[0];
            match tree.get_meta(id).unwrap().get("text") {
                Some(ValueOrContainer::Container(Container::Text(t))) => t.to_delta(),
                _ => panic!("no text"),
            }
        };
        assert_eq!(text(&read), text(&doc));
    }

    #[test]
    fn a_copy_of_a_copy_can_be_sent_to_an_empty_document() {
        let once = current_only(&sample(), &keep).unwrap();
        let twice = current_only(&once, &keep).unwrap();
        let update = twice
            .export(ExportMode::updates(&VersionVector::default()))
            .unwrap();
        let other = LoroDoc::new();
        prepare_doc(&other);
        assert!(other.import(&update).unwrap().pending.is_none());
        assert_eq!(project(&other), project(&twice));
    }

    #[test]
    fn values_are_rewritten_also_in_deleted_nodes() {
        let renamed = with_values(&sample(), &|key, value| {
            (key == "legacy_id" && value == "journal:abc").then(|| "journal:xyz".to_owned())
        })
        .unwrap();
        let all = everything(&renamed);
        assert!(all.contains("journal:xyz") && !all.contains("journal:abc"));
        assert_eq!(project(&renamed), project(&sample()));
    }
}
