//! Closed, superseded and expired nodes are returned after current ones by `query_graph`.

mod common;

use cboard_storage::graph::read::{GraphQuery, Reader};
use common::{node, Fixture};
use serde_json::{json, Value};

fn task(title: &str, status: &str) -> Value {
    let mut n = node("task", title, "gadget work");
    n["status"] = status.into();
    n
}

fn expiring(title: &str, at: Value) -> Value {
    let mut n = task(title, "todo");
    n["properties"] = json!({"expiresAt": at});
    n
}

fn seeded() -> Fixture {
    let fx = Fixture::new();
    fx.apply(&json!({"contributionId": "d1", "nodes": [
        task("Gadget done", "done"),
        task("Gadget current one", "todo"),
        expiring("Gadget expired", json!("2000-01-01T00:00:00Z")),
        task("Gadget dropped", "dropped"),
        expiring("Gadget future", json!("2999-01-01T00:00:00Z")),
        expiring("Gadget garbage expiry", json!("soon")),
        expiring("Gadget numeric expiry", json!(5)),
    ]}));
    fx
}

const CURRENT: [&str; 4] = [
    "Gadget current one",
    "Gadget future",
    "Gadget garbage expiry",
    "Gadget numeric expiry",
];
const DEMOTED: [&str; 3] = ["Gadget done", "Gadget expired", "Gadget dropped"];

/// All pages of `q`, `limit` nodes at a time.
fn pages(fx: &Fixture, mut q: GraphQuery, limit: i64) -> Vec<String> {
    let conn = fx.db.writer();
    let reader = Reader::new(&conn, &fx.project, true).unwrap();
    q.limit = Some(limit);
    let mut out = Vec::new();
    for _ in 0..20 {
        let page = reader.query_graph(&q).unwrap();
        for n in page["nodes"].as_array().unwrap() {
            out.push(n["title"].as_str().unwrap().to_owned());
        }
        match page["nextCursor"].as_str() {
            Some(c) => q.cursor = Some(c.to_owned()),
            None => return out,
        }
    }
    panic!("paging did not end: {out:?}");
}

fn assert_demoted(order: &[String]) {
    let want: Vec<&str> = CURRENT.iter().chain(&DEMOTED).copied().collect();
    assert_eq!(order, want);
}

#[test]
fn listing_returns_current_nodes_first_across_pages() {
    let fx = seeded();
    for limit in [1, 3, 100] {
        assert_demoted(&pages(&fx, GraphQuery::default(), limit));
    }
}

#[test]
fn text_search_returns_current_matches_first_across_pages() {
    let fx = seeded();
    let q = GraphQuery {
        text: Some("gadget".into()),
        ..Default::default()
    };
    for limit in [2, 100] {
        let order = pages(&fx, q.clone(), limit);
        assert_eq!(order.len(), 7, "{order:?}");
        let tail: Vec<&str> = order[4..].iter().map(String::as_str).collect();
        assert!(tail.iter().all(|t| DEMOTED.contains(t)), "{order:?}");
    }
}

#[test]
fn neighbourhood_returns_current_nodes_first_across_pages() {
    let fx = seeded();
    let q = GraphQuery {
        text: Some("gadget".into()),
        depth: Some(1),
        ..Default::default()
    };
    assert_demoted(&pages(&fx, q, 3));
}

/// Page one, change the cursor node, read the rest: nothing unread may be skipped.
#[test]
fn a_cursor_node_closed_between_pages_skips_nothing() {
    for text in [None, Some("gadget".to_owned())] {
        let fx = seeded();
        let mut q = GraphQuery {
            text,
            limit: Some(2),
            ..Default::default()
        };
        let read = |q: &GraphQuery| {
            let conn = fx.db.writer();
            let reader = Reader::new(&conn, &fx.project, true).unwrap();
            reader.query_graph(q).unwrap()
        };
        let first = read(&q);
        let last = &first["nodes"][1];
        fx.apply(&json!({"contributionId": "close", "revisions": [{
            "nodeId": last["id"], "expectedRevision": 1, "status": "done",
            "provenance": common::prov()
        }]}));
        q.cursor = first["nextCursor"].as_str().map(str::to_owned);
        q.limit = Some(100);
        let mut seen: Vec<Value> = first["nodes"].as_array().unwrap().clone();
        seen.extend(read(&q)["nodes"].as_array().unwrap().clone());
        let titles: std::collections::HashSet<&str> =
            seen.iter().filter_map(|n| n["title"].as_str()).collect();
        assert_eq!(titles.len(), 7, "{:?}: {titles:?}", q.text);
    }
}
