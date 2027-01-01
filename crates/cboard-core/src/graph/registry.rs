//! Node/relation registry and authoring vocabulary (packages/graph registry.ts + guide.ts).

use serde_json::{json, Value};

/// Node type to layer, in registry order.
pub const NODE_LAYERS: &[(&str, &str)] = &[
    ("question", "research"),
    ("source", "research"),
    ("excerpt", "research"),
    ("claim", "research"),
    ("hypothesis", "research"),
    ("idea", "research"),
    ("requirement", "planning"),
    ("acceptance_criterion", "planning"),
    ("decision", "planning"),
    ("plan", "planning"),
    ("milestone", "planning"),
    ("task", "planning"),
    ("risk", "planning"),
    ("open_issue", "planning"),
    ("status_update", "handoff"),
    ("handoff_note", "handoff"),
    ("board_interpretation", "whiteboard"),
    ("repository", "project_context"),
    ("module", "project_context"),
    ("file", "project_context"),
    ("symbol", "project_context"),
    ("dependency", "project_context"),
    ("config", "project_context"),
    ("document_page", "documents"),
];

pub const RELATIONS: &[&str] = &[
    "supports",
    "contradicts",
    "qualifies",
    "derived_from",
    "answers",
    "implements",
    "depends_on",
    "blocks",
    "supersedes",
    "part_of",
    "mentions",
    "contains",
    "imports",
    "calls",
    "references",
    "tests",
    "amends",
];

/// Layers that hold authored knowledge (everything except code-derived project_context and documents).
pub const KNOWLEDGE_LAYERS: &[&str] = &["research", "planning", "handoff", "whiteboard"];

/// Allowed status values per knowledge node type. Warn-only: the server never rejects on these.
pub const STATUS_VOCABULARY: &[(&str, &[&str])] = &[
    (
        "task",
        &["todo", "doing", "done", "planned", "deferred", "dropped"],
    ),
    ("open_issue", &["open", "resolved", "moot", "wontfix"]),
    (
        "decision",
        &["proposed", "accepted", "decided", "rejected", "superseded"],
    ),
    (
        "requirement",
        &["req", "choice", "open", "deferred", "met", "dropped"],
    ),
    (
        "acceptance_criterion",
        &["planned", "met", "failed", "deferred"],
    ),
    (
        "idea",
        &[
            "proposed",
            "open",
            "accepted",
            "implemented",
            "rejected",
            "superseded",
        ],
    ),
    ("risk", &["open", "mitigated", "accepted", "closed"]),
    ("question", &["open", "answered"]),
    ("claim", &["recorded", "disputed", "retracted"]),
    ("source", &["recorded"]),
    ("hypothesis", &["open", "supported", "refuted"]),
    ("plan", &["planned", "active", "done"]),
    ("milestone", &["planned", "active", "done"]),
    ("status_update", &["open", "closed"]),
    ("handoff_note", &["open", "closed"]),
    ("board_interpretation", &["recorded"]),
];

pub const OPEN_STATUSES: &[&str] = &["todo", "doing", "planned", "open"];
/// Statuses of finished, rejected or replaced work: reads return these nodes after current ones.
pub const CLOSED_STATUSES: &[&str] = &[
    "done",
    "dropped",
    "resolved",
    "moot",
    "wontfix",
    "rejected",
    "superseded",
    "mitigated",
    "closed",
    "answered",
    "retracted",
    "refuted",
    "implemented",
];
pub const STALE_OPEN_TYPES: &[&str] = &["task", "open_issue", "risk", "question"];

pub const BODY_LIMIT: usize = 8192;
pub const DOCUMENT_PAGE_BODY_LIMIT: usize = 32768;

pub fn layer_of(node_type: &str) -> Option<&'static str> {
    NODE_LAYERS
        .iter()
        .find(|(t, _)| *t == node_type)
        .map(|(_, l)| *l)
}

pub fn is_relation(t: &str) -> bool {
    RELATIONS.contains(&t)
}

pub fn is_knowledge_type(node_type: &str) -> bool {
    layer_of(node_type).is_some_and(|l| KNOWLEDGE_LAYERS.contains(&l))
}

pub fn knowledge_types() -> Vec<&'static str> {
    NODE_LAYERS
        .iter()
        .filter(|(t, _)| is_knowledge_type(t))
        .map(|(t, _)| *t)
        .collect()
}

pub fn vocabulary(node_type: &str) -> Option<&'static [&'static str]> {
    STATUS_VOCABULARY
        .iter()
        .find(|(t, _)| *t == node_type)
        .map(|(_, v)| *v)
}

/// True when the status is absent or in the type's vocabulary (types without a vocabulary pass).
pub fn status_in_vocabulary(node_type: &str, status: Option<&str>) -> bool {
    match (vocabulary(node_type), status) {
        (Some(allowed), Some(s)) if !s.is_empty() => allowed.contains(&s),
        _ => true,
    }
}

/// The `registry()` result of packages/graph: layers, node types, relations.
pub fn registry() -> Value {
    let mut layers: Vec<&str> = Vec::new();
    for (_, l) in NODE_LAYERS {
        if !layers.contains(l) {
            layers.push(l);
        }
    }
    json!({
        "layers": layers.iter().map(|layer| json!({
            "layer": layer,
            "nodeTypes": NODE_LAYERS.iter().filter(|(_, l)| l == layer)
                .map(|(t, l)| json!({"type": t, "layer": l})).collect::<Vec<_>>(),
        })).collect::<Vec<_>>(),
        "nodeTypes": NODE_LAYERS.iter().map(|(t, l)| json!({"type": t, "layer": l})).collect::<Vec<_>>(),
        "relations": RELATIONS.iter().map(|t| json!({"type": t})).collect::<Vec<_>>(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn registry_shape() {
        assert_eq!(NODE_LAYERS.len(), 24);
        assert_eq!(RELATIONS.len(), 17);
        let r = registry();
        assert_eq!(r["layers"].as_array().unwrap().len(), 6);
        assert_eq!(r["nodeTypes"][0]["type"], "question");
    }

    #[test]
    fn vocabulary_rules() {
        assert!(status_in_vocabulary("task", Some("todo")));
        assert!(!status_in_vocabulary("task", Some("bogus")));
        assert!(status_in_vocabulary("task", None));
        assert!(status_in_vocabulary("file", Some("anything")));
        assert!(is_knowledge_type("claim"));
        assert!(!is_knowledge_type("file"));
        assert!(!is_knowledge_type("document_page"));
    }
}
