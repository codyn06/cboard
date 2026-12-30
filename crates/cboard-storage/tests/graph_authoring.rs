//! Warnings that keep the graph connected, and merges that move relations (#463, parts 2 and 3).
mod common;

use common::{node, prov, Fixture};
use serde_json::{json, Value};

fn warnings(r: &Value) -> Vec<&str> {
    let all = r["warnings"].as_array().unwrap();
    all.iter().map(|w| w["code"].as_str().unwrap()).collect()
}

fn edge(ty: &str, from: &Value, to: &Value) -> Value {
    json!({"type": ty, "from": from, "to": to, "provenance": prov()})
}

fn with_ref(r: &str, ty: &str, title: &str) -> Value {
    let mut n = node(ty, title, "");
    n["ref"] = r.into();
    n
}

#[test]
fn a_decision_that_supersedes_an_active_one_warns() {
    let fx = Fixture::new();
    let old = fx.apply(
        &json!({"contributionId": "a", "nodes": [node("decision", "Publish nothing on npm", "")]}),
    );
    let r = fx.apply(&json!({"contributionId": "b", "nodes": [with_ref("n", "decision", "Ship an installer package")],
        "edges": [edge("supersedes", &json!("n"), &old["nodeIds"][0])]}));
    assert!(warnings(&r).contains(&"SUPERSEDED_STILL_ACTIVE"), "{r}");
}

#[test]
fn a_node_linked_only_to_a_note_warns() {
    let fx = Fixture::new();
    let s =
        fx.apply(&json!({"contributionId": "a", "nodes": [node("status_update", "Week one", "")]}));
    let r = fx.apply(
        &json!({"contributionId": "b", "nodes": [with_ref("n", "decision", "Use two workers")],
        "edges": [edge("part_of", &json!("n"), &s["nodeIds"][0])]}),
    );
    assert!(warnings(&r).contains(&"NOTE_ONLY_LINK"), "{r}");
}

#[test]
fn a_relation_to_a_retired_node_and_a_repeated_one_warn() {
    let fx = Fixture::new();
    let r = fx.apply(&json!({"contributionId": "a", "nodes": [
        with_ref("c", "claim", "Herons eat fish"), with_ref("q", "question", "What do herons eat"),
        with_ref("o", "question", "Where do zebras sleep")],
        "edges": [edge("answers", &json!("c"), &json!("q"))]}));
    let (c, q, o) = (&r["nodeIds"][0], &r["nodeIds"][1], &r["nodeIds"][2]);
    let again = fx.apply(&json!({"contributionId": "b", "edges": [edge("answers", c, q)]}));
    assert!(warnings(&again).contains(&"REPEATED_RELATION"), "{again}");
    fx.apply(&json!({"contributionId": "c", "revisions": [
        {"nodeId": o, "expectedRevision": 1, "lifecycle": "withdrawn", "reason": "gone", "provenance": prov()}]}));
    let retired = fx.apply(&json!({"contributionId": "d", "edges": [edge("answers", c, o)]}));
    assert!(warnings(&retired).contains(&"INACTIVE_TARGET"), "{retired}");
}

#[test]
fn a_merge_moves_the_relations_of_the_merged_node() {
    let fx = Fixture::new();
    let r = fx.apply(&json!({"contributionId": "a", "nodes": [
        with_ref("keep", "claim", "Surviving finding about herons"),
        with_ref("gone", "claim", "Duplicate-ish zebra crossing note"),
        with_ref("q", "question", "Which one")],
        "edges": [edge("answers", &json!("gone"), &json!("q"))]}));
    let (keep, gone, q) = (&r["nodeIds"][0], &r["nodeIds"][1], &r["nodeIds"][2]);
    fx.apply(&json!({"contributionId": "b", "revisions": [
        {"nodeId": gone, "expectedRevision": 1, "lifecycle": "merged_into", "mergedInto": keep, "reason": "same", "provenance": prov()}]}));
    let moved = format!(
        "SELECT count(*) FROM graph_edge_heads h JOIN graph_edges e ON e.id=h.id AND e.revision=h.revision
         WHERE e.lifecycle='active' AND e.type='answers' AND e.from_id='{}' AND e.to_id='{}'",
        keep.as_str().unwrap(), q.as_str().unwrap()
    );
    assert_eq!(fx.count(&moved), 1);
}
