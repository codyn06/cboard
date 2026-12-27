//! Hidden and locked layers. A layer stores `hidden: true` or `locked: true` in its meta, and either
//! one on a frame or group covers everything inside it. Anything but `true` counts as unset.

use serde_json::Value;
use std::collections::{HashMap, HashSet};

pub const HIDDEN: &str = "hidden";
pub const LOCKED: &str = "locked";

/// Whether the layer's own meta sets `key`.
pub fn is_set(meta: &Value, key: &str) -> bool {
    meta.get(key) == Some(&Value::Bool(true))
}

/// The layers to leave out of the canvas and of exports: those hidden themselves or inside a hidden
/// one. `nodes` are `(id, parent, meta)`, in any order.
pub fn hidden_ids<'a>(
    nodes: impl IntoIterator<Item = (&'a str, Option<&'a str>, &'a Value)>,
) -> HashSet<&'a str> {
    covered(nodes, HIDDEN)
}

/// The layers the canvas does not select or change: locked themselves or inside a locked one.
pub fn locked_ids<'a>(
    nodes: impl IntoIterator<Item = (&'a str, Option<&'a str>, &'a Value)>,
) -> HashSet<&'a str> {
    covered(nodes, LOCKED)
}

fn covered<'a>(
    nodes: impl IntoIterator<Item = (&'a str, Option<&'a str>, &'a Value)>,
    key: &str,
) -> HashSet<&'a str> {
    let mut children: HashMap<&str, Vec<&str>> = HashMap::new();
    let mut stack = Vec::new();
    for (id, parent, meta) in nodes {
        if let Some(parent) = parent {
            children.entry(parent).or_default().push(id);
        }
        if is_set(meta, key) {
            stack.push(id);
        }
    }
    let mut out = HashSet::new();
    while let Some(id) = stack.pop() {
        if out.insert(id) {
            stack.extend(children.get(id).into_iter().flatten());
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn a_flag_covers_everything_inside_whatever_the_order() {
        let (on, off) = (json!({"hidden": true}), json!({}));
        let nodes = [
            ("leaf", Some("group"), &off),
            ("group", Some("frame"), &off),
            ("frame", Some("page"), &on),
            ("beside", Some("page"), &off),
        ];
        let hidden = hidden_ids(nodes);
        assert_eq!(hidden, HashSet::from(["leaf", "group", "frame"]));
        assert!(locked_ids(nodes).is_empty());
    }

    #[test]
    fn only_true_counts_and_a_parent_loop_ends() {
        for bad in [json!("true"), json!(1), json!(null), json!({"a": 1})] {
            assert!(!is_set(&json!({ "locked": bad }), LOCKED));
        }
        assert!(!is_set(&json!([true]), LOCKED));
        assert!(is_set(&json!({"locked": true}), LOCKED));
        let off = json!({});
        let on = json!({"locked": true});
        let looped = [
            ("a", Some("b"), &off),
            ("b", Some("a"), &off),
            ("c", Some("a"), &off),
        ];
        assert!(locked_ids(looped).is_empty());
        let looped = [("a", Some("b"), &off), ("b", Some("a"), &on)];
        assert_eq!(locked_ids(looped), HashSet::from(["a", "b"]));
    }
}
