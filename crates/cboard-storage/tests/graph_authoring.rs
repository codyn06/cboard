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

fn merge(id: &str, pairs: &[(&Value, &Value)], edge_revisions: Value) -> Value {
    let revisions: Vec<Value> = pairs
        .iter()
        .map(|(gone, keep)| {
            json!({"nodeId": gone, "expectedRevision": 1, "lifecycle": "merged_into",
                "mergedInto": keep, "reason": "same", "provenance": prov()})
        })
        .collect();
    json!({"contributionId": id, "revisions": revisions, "edgeRevisions": edge_revisions})
}

/// Two claims to merge (keep, gone), a second such pair and a question.
fn claims(fx: &Fixture, edges: Value) -> (Vec<Value>, Vec<Value>) {
    let r = fx.apply(&json!({"contributionId": "a", "nodes": [
        with_ref("keep", "claim", "Surviving finding about herons"),
        with_ref("gone", "claim", "Duplicate-ish zebra crossing note"),
        with_ref("keep2", "claim", "Lanterns burn paraffin"),
        with_ref("gone2", "claim", "Granite quarry opening hours"),
        with_ref("q", "question", "Which one")],
        "edges": edges}));
    let list = |k: &str| r[k].as_array().unwrap().clone();
    (list("nodeIds"), list("edgeIds"))
}

fn state(fx: &Fixture, edge: &Value) -> String {
    let id = edge.as_str().unwrap();
    fx.db
        .writer()
        .query_row(
            "SELECT e.lifecycle || ' ' || e.from_id || ' ' || e.to_id FROM graph_edge_heads h
             JOIN graph_edges e ON e.id=h.id AND e.revision=h.revision WHERE h.id=?1",
            [id],
            |r| r.get(0),
        )
        .unwrap()
}

fn line(lifecycle: &str, from: &Value, to: &Value) -> String {
    format!(
        "{lifecycle} {} {}",
        from.as_str().unwrap(),
        to.as_str().unwrap()
    )
}

#[test]
fn a_merge_withdraws_self_and_repeated_relations() {
    let fx = Fixture::new();
    let (n, e) = claims(
        &fx,
        json!([
            edge("supports", &json!("gone"), &json!("keep")),
            edge("answers", &json!("keep"), &json!("q")),
            edge("answers", &json!("gone"), &json!("q"))
        ]),
    );
    let r = fx.apply(&merge("m", &[(&n[1], &n[0])], json!([])));
    assert_eq!(r["edgeIds"].as_array().unwrap().len(), 2, "{r}");
    assert_eq!(state(&fx, &e[0]), line("withdrawn", &n[1], &n[0]));
    assert_eq!(state(&fx, &e[1]), line("active", &n[0], &n[4]));
    assert_eq!(state(&fx, &e[2]), line("withdrawn", &n[1], &n[4]));
}

#[test]
fn a_merge_of_contradicting_claims_is_refused() {
    let fx = Fixture::new();
    let (n, _) = claims(
        &fx,
        json!([edge("contradicts", &json!("gone"), &json!("keep"))]),
    );
    let r = fx.submit(&merge("m", &[(&n[1], &n[0])], json!([])));
    assert_eq!(r["conflicts"][0]["code"], "INVALID_MERGE", "{r}");
}

#[test]
fn both_ends_of_a_relation_can_be_merged_at_once() {
    let fx = Fixture::new();
    let (n, e) = claims(
        &fx,
        json!([edge("supports", &json!("gone"), &json!("gone2"))]),
    );
    fx.apply(&merge("m", &[(&n[1], &n[0]), (&n[3], &n[2])], json!([])));
    assert_eq!(state(&fx, &e[0]), line("active", &n[0], &n[2]));
}

#[test]
fn an_explicit_redirect_is_accepted_and_a_wrong_one_refused() {
    let fx = Fixture::new();
    let (n, e) = claims(&fx, json!([edge("answers", &json!("gone"), &json!("q"))]));
    let revision = |from: &Value| json!([{"edgeId": e[0], "expectedRevision": 1, "from": from, "to": n[4], "provenance": prov()}]);
    let wrong = fx.submit(&merge("m1", &[(&n[1], &n[0])], revision(&n[2])));
    assert_eq!(wrong["conflicts"][0]["code"], "INVALID_MERGE", "{wrong}");
    let r = fx.apply(&merge("m2", &[(&n[1], &n[0])], revision(&n[0])));
    assert_eq!(r["edgeIds"], json!([e[0]]));
}

#[test]
fn a_retired_target_or_another_link_does_not_warn() {
    let fx = Fixture::new();
    let old = fx.apply(&json!({"contributionId": "a", "nodes": [
        node("decision", "Publish nothing on npm", ""), node("status_update", "Week one", "")]}));
    let (d, s) = (&old["nodeIds"][0], &old["nodeIds"][1]);
    let r = fx.apply(&json!({"contributionId": "b",
        "nodes": [with_ref("n", "decision", "Ship an installer package")],
        "edges": [edge("supersedes", &json!("n"), d), edge("part_of", &json!("n"), s)],
        "revisions": [{"nodeId": d, "expectedRevision": 1, "lifecycle": "superseded", "provenance": prov()}]}));
    assert_eq!(warnings(&r), Vec::<&str>::new(), "{r}");
}
