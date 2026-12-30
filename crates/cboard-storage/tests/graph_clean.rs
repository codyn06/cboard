//! The checks behind `cboard clean --check` (#463, part 1).
mod common;

use cboard_storage::graph::{clean::CHECKS, read::Reader};
use common::{prov, Fixture};
use serde_json::{json, Value};

fn read(fx: &Fixture, f: impl Fn(&Reader<'_>) -> Value) -> Value {
    let conn = fx.db.writer();
    f(&Reader::new(&conn, &fx.project, true).unwrap())
}

fn check(fx: &Fixture, name: &str) -> Value {
    read(fx, |r| r.clean_check(name, None, 200, fx.last()).unwrap())
}

fn titles(page: &Value) -> Vec<&str> {
    let items = page["items"].as_array().unwrap();
    items.iter().map(|i| i["title"].as_str().unwrap()).collect()
}

fn node(r: &str, ty: &str, title: &str, status: &str) -> Value {
    json!({"ref": r, "type": ty, "title": title, "status": status, "provenance": prov()})
}

fn edge(ty: &str, from: &str, to: &str) -> Value {
    json!({"type": ty, "from": from, "to": to, "provenance": prov()})
}

fn retire(fx: &Fixture, contribution: &str, id: &Value) {
    fx.apply(&json!({"contributionId": contribution, "revisions": [
        {"nodeId": id, "expectedRevision": 1, "lifecycle": "withdrawn", "reason": "gone", "provenance": prov()}]}));
}

#[test]
fn a_node_linked_only_to_retired_nodes_is_an_orphan() {
    let fx = Fixture::new();
    let r = fx.apply(&json!({"contributionId": "a", "nodes": [
        node("cut", "claim", "Cut off finding about herons", "recorded"),
        node("old", "question", "Which bird was it", "open"),
        node("kept", "claim", "Linked zebra observation", "recorded"),
        node("live", "question", "What do stripes do", "open")],
        "edges": [edge("answers", "cut", "old"), edge("answers", "kept", "live")]}));
    assert_eq!(check(&fx, "orphans")["count"], 0);
    retire(&fx, "b", &r["nodeIds"][1]);
    let page = check(&fx, "orphans");
    assert_eq!(titles(&page), ["Cut off finding about herons"]);
    assert_eq!(page["items"][0]["id"], r["nodeIds"][0]);
    assert_eq!(page["items"][0]["revision"], 1);
}

#[test]
fn the_current_status_note_is_not_an_orphan() {
    let fx = Fixture::new();
    fx.apply(
        &json!({"contributionId": "a", "nodes": [node("s", "status_update", "Week one", "open")]}),
    );
    assert_eq!(check(&fx, "orphans")["count"], 0);
}

#[test]
fn an_active_node_that_another_supersedes_is_listed_with_it() {
    let fx = Fixture::new();
    let r = fx.apply(&json!({"contributionId": "a", "nodes": [
        node("old", "decision", "Publish nothing on npm", "accepted"),
        node("new", "decision", "Ship an installer package", "accepted")],
        "edges": [edge("supersedes", "new", "old")]}));
    let page = check(&fx, "supersededActive");
    assert_eq!(titles(&page), ["Publish nothing on npm"]);
    assert_eq!(page["items"][0]["by"][0]["id"], r["nodeIds"][1]);
}

#[test]
fn a_closed_note_that_is_still_active_is_listed() {
    let fx = Fixture::new();
    fx.apply(&json!({"contributionId": "a", "nodes": [
        node("h", "handoff_note", "Finished handoff", "closed"),
        node("s", "status_update", "Week one", "open")]}));
    assert_eq!(titles(&check(&fx, "closedNotes")), ["Finished handoff"]);
}

#[test]
fn counts_and_pages_agree_for_every_check() {
    let fx = Fixture::new();
    let nodes: Vec<Value> = [
        "alpha herons",
        "brisk zebras",
        "candid otters",
        "dusty moles",
        "eager wrens",
    ]
    .iter()
    .map(|t| node(t.split(' ').next().unwrap(), "claim", t, "recorded"))
    .collect();
    fx.apply(&json!({"contributionId": "a", "nodes": nodes}));
    let counts = read(&fx, |r| r.clean_counts(fx.last()).unwrap());
    assert_eq!(counts["checks"]["orphans"], 5);
    for name in CHECKS {
        assert_eq!(counts["checks"][name], check(&fx, name)["count"], "{name}");
    }
    let (mut cursor, mut seen) = (None::<String>, Vec::new());
    loop {
        let page = read(&fx, |r| {
            r.clean_check("orphans", cursor.as_deref(), 2, fx.last())
                .unwrap()
        });
        assert_eq!(page["count"], 5);
        seen.extend(titles(&page).into_iter().map(str::to_owned));
        cursor = page["nextCursor"].as_str().map(str::to_owned);
        if cursor.is_none() {
            break;
        }
    }
    assert_eq!(seen.len(), 5);
    seen.dedup();
    assert_eq!(seen.len(), 5);
}

#[test]
fn an_unknown_check_is_refused() {
    let fx = Fixture::new();
    let conn = fx.db.writer();
    let reader = Reader::new(&conn, &fx.project, true).unwrap();
    let refused = reader.clean_check("nope", None, 10, fx.last());
    assert!(refused
        .unwrap_err()
        .to_string()
        .starts_with("invalid_check"));
}
