//! An answered ink write, stored into a held read the way the server stores it (#454).

use std::collections::{HashMap, HashSet};

use cboard_core::{
    scene::{SceneNodeKind, SceneOp, MAX_READ_ROWS},
    undo::CreatedNode,
};
use cboard_notes::model::{SceneNode, SceneResponse};
use serde_json::Value;

/// The meta a lasso move or recolour sets on a stroke.
const STROKE_KEYS: [&str; 5] = ["x", "y", "ax", "ay", "color"];

enum Step {
    Create(SceneNode),
    Delete(String),
    Set(String, String, Value),
}

/// Applies `ops`, whose creates got the ids `created`, to the read `scene` of one notebook.
///
/// INV: `true` only when `scene` then holds the rows a new read would; `false` leaves it as it was.
/// Anything but new, deleted, moved or recoloured ink that the held rows fully account for is
/// refused.
pub fn apply_ink(scene: &mut SceneResponse, ops: &Value, created: &[CreatedNode]) -> bool {
    let Some(steps) = plan(scene, ops, created) else {
        return false;
    };
    for step in steps {
        match step {
            Step::Create(node) => insert(&mut scene.nodes, node),
            Step::Delete(id) => remove(&mut scene.nodes, &id),
            Step::Set(id, key, value) => {
                let node = scene.nodes.iter_mut().find(|n| n.id == id);
                if let Some(meta) = node.and_then(|n| n.meta.as_object_mut()) {
                    if value.is_null() {
                        meta.remove(&key);
                    } else {
                        meta.insert(key, value);
                    }
                }
            }
        }
    }
    true
}

/// Checks every op before any is applied.
fn plan(scene: &SceneResponse, ops: &Value, created: &[CreatedNode]) -> Option<Vec<Step>> {
    if scene.truncated {
        return None;
    }
    let ops = super::parse_ops(ops).ok()?;
    let held: HashMap<&str, &SceneNode> = scene.nodes.iter().map(|n| (n.id.as_str(), n)).collect();
    let is = |id: &str, kind: &str| held.get(id).is_some_and(|n| n.kind == kind);
    // Layers made in this batch, by client id, and how many children each parent has by now.
    let mut layers: HashMap<String, String> = HashMap::new();
    let mut children: HashMap<String, usize> = HashMap::new();
    // Positions under a parent have no gaps, unless a row the read hides sits among them.
    let count = |children: &mut HashMap<String, usize>, parent: &str| {
        if let Some(n) = children.get(parent) {
            return Some(*n);
        }
        let mut at: Vec<i64> = scene
            .nodes
            .iter()
            .filter(|n| n.parent.as_deref() == Some(parent))
            .map(|n| n.position)
            .collect();
        at.sort_unstable();
        let gapless = at.iter().enumerate().all(|(i, p)| *p == i as i64);
        gapless.then(|| {
            children.insert(parent.to_owned(), at.len());
            at.len()
        })
    };
    let mut ids = created.iter();
    let mut gone: HashSet<String> = HashSet::new();
    let mut rows = scene.nodes.len();
    let mut steps = Vec::new();
    for op in ops {
        match op {
            SceneOp::Create {
                kind,
                parent: Some(parent),
                index: None,
                client_id,
                mut meta,
                text: None,
            } => {
                let parent = match parent.strip_prefix('$') {
                    Some(name) => layers.get(name)?.clone(),
                    None => parent,
                };
                let new_layer = layers.values().any(|id| *id == parent);
                match kind {
                    SceneNodeKind::InkLayer
                        if is(&parent, "SpatialCanvas") || is(&parent, "PdfPage") => {}
                    SceneNodeKind::InkStroke if new_layer || is(&parent, "InkLayer") => {}
                    _ => return None,
                }
                let made = ids.next()?;
                let id = made.node_id.clone();
                if made.client_id != client_id || held.contains_key(id.as_str()) {
                    return None;
                }
                let position = if new_layer && !children.contains_key(&parent) {
                    0
                } else {
                    count(&mut children, &parent)?
                };
                children.insert(parent.clone(), position + 1);
                if kind == SceneNodeKind::InkLayer {
                    layers.insert(client_id?, id.clone());
                }
                rows += 1;
                // A read gives each row's meta with its kind in it.
                meta.insert("kind".into(), kind.as_str().into());
                steps.push(Step::Create(SceneNode {
                    id,
                    kind: kind.as_str().to_owned(),
                    parent: Some(parent),
                    position: position as i64,
                    title: String::new(),
                    text: String::new(),
                    meta: Value::Object(meta),
                    richtext: Value::Null,
                }));
            }
            SceneOp::Delete { node } => {
                if !is(&node, "InkStroke") || !gone.insert(node.clone()) {
                    return None;
                }
                let parent = held.get(node.as_str())?.parent.clone()?;
                let n = count(&mut children, &parent)?;
                children.insert(parent, n.saturating_sub(1));
                rows -= 1;
                steps.push(Step::Delete(node));
            }
            SceneOp::SetMeta { node, key, value } => {
                if !is(&node, "InkStroke") || !STROKE_KEYS.contains(&key.as_str()) {
                    return None;
                }
                steps.push(Step::Set(node, key, value));
            }
            _ => return None,
        }
    }
    (rows <= MAX_READ_ROWS && ids.next().is_none()).then_some(steps)
}

/// Puts `node` where a read lists it: by depth, then parent id, then position.
fn insert(nodes: &mut Vec<SceneNode>, node: SceneNode) {
    let at = {
        // Parents come before their children; the notebook itself is not among the rows.
        let mut depth: HashMap<&str, usize> = HashMap::with_capacity(nodes.len());
        for n in nodes.iter() {
            let above = n.parent.as_deref().and_then(|p| depth.get(p));
            let d = above.map_or(1, |d| d + 1);
            depth.insert(&n.id, d);
        }
        let own = node
            .parent
            .as_deref()
            .and_then(|p| depth.get(p))
            .map_or(1, |d| d + 1);
        nodes.partition_point(|n| {
            (depth[n.id.as_str()], n.parent.as_deref(), n.position)
                < (own, node.parent.as_deref(), node.position)
        })
    };
    nodes.insert(at, node);
}

/// Takes the childless node `id` out; its siblings close the gap.
fn remove(nodes: &mut Vec<SceneNode>, id: &str) {
    let Some(at) = nodes.iter().position(|n| n.id == id) else {
        return;
    };
    let gone = nodes.remove(at);
    for n in nodes.iter_mut() {
        if n.parent == gone.parent && n.position > gone.position {
            n.position -= 1;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// A page with one layer: `rows` rows in all.
    fn scene(rows: usize, truncated: bool) -> SceneResponse {
        let row = |id: &str, kind: &str, parent: &str, position: usize| json!({"id": id, "kind": kind, "parent": parent, "position": position, "meta": {}});
        let mut nodes = vec![
            row("p", "SpatialCanvas", "nb", 0),
            row("l", "InkLayer", "p", 0),
        ];
        nodes.extend((0..rows - 2).map(|i| row(&format!("s{i}"), "InkStroke", "l", i)));
        serde_json::from_value(json!({"nodes": nodes, "truncated": truncated})).unwrap()
    }

    fn add(scene: &mut SceneResponse) -> bool {
        let ops = json!([{"op": "create", "kind": "InkStroke", "parent": "l", "meta": {}}]);
        let made = [CreatedNode {
            client_id: None,
            node_id: "new".into(),
        }];
        apply_ink(scene, &ops, &made)
    }

    #[test]
    fn a_read_that_is_or_would_be_cut_short_is_refused() {
        assert!(!add(&mut scene(3, true)), "truncated");
        let mut last = scene(MAX_READ_ROWS - 1, false);
        assert!(add(&mut last), "the row that fills a read");
        assert_eq!(last.nodes.len(), MAX_READ_ROWS);
        assert!(!add(&mut scene(MAX_READ_ROWS, false)), "one row too many");
        assert!(!add(&mut scene(MAX_READ_ROWS + 1, false)));
    }

    #[test]
    fn a_gap_in_the_positions_is_refused() {
        let mut gap = scene(4, false);
        gap.nodes[3].position = 5;
        assert!(!add(&mut gap), "a hidden row sits among them");
        assert_eq!(gap.nodes.len(), 4);
    }
}
