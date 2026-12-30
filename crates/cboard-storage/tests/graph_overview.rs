//! Reading an overview of a graph (#466): a lifecycle filter, totals, and several nodes at once.
mod common;

#[path = "../src/graph/test_seed.rs"]
mod test_seed;

use cboard_core::seams::{Clock, SystemClock};
use cboard_storage::graph::read::{GraphQuery, Reader};
use common::Fixture;
use serde_json::{json, Value};
use test_seed::{seed_id, seed_rows, SeedRow};

/// Three active claims and two superseded ones.
fn seeded() -> Fixture {
    let fx = Fixture::new();
    let rows: Vec<SeedRow> = (0..5)
        .map(|i| SeedRow {
            id: seed_id(0x66, i),
            ty: "claim".into(),
            title: format!("Claim number {i}"),
            aliases: vec![],
            lifecycle: if i < 3 { "active" } else { "superseded" }.into(),
            body: "A body that is long enough to be read.".into(),
            properties: None,
            namespace: None,
        })
        .collect();
    fx.db
        .write(|conn| seed_rows(conn, &fx.project, &fx.actor, &rows))
        .unwrap();
    fx
}

fn read(fx: &Fixture, f: impl Fn(&Reader<'_>) -> Value) -> Value {
    let conn = fx.db.writer();
    f(&Reader::new(&conn, &fx.project, true).unwrap())
}

fn ids(nodes: &Value) -> Vec<String> {
    let of = |n: &Value| n["id"].as_str().unwrap().to_owned();
    nodes.as_array().unwrap().iter().map(of).collect()
}

#[test]
fn only_retired_nodes_can_be_listed() {
    let fx = seeded();
    for skeleton in [false, true] {
        let q = GraphQuery {
            lifecycles: Some(vec!["superseded".into()]),
            skeleton,
            ..GraphQuery::default()
        };
        let got = read(&fx, |r| r.query_graph(&q).unwrap());
        assert_eq!(ids(&got["nodes"]), [seed_id(0x66, 3), seed_id(0x66, 4)]);
    }
}

#[test]
fn the_lifecycle_filter_pages_and_leaves_other_reads_alone() {
    let fx = seeded();
    let mut q = GraphQuery {
        lifecycles: Some(vec!["superseded".into()]),
        limit: Some(1),
        ..GraphQuery::default()
    };
    let one = read(&fx, |r| r.query_graph(&q).unwrap());
    assert_eq!(ids(&one["nodes"]), [seed_id(0x66, 3)]);
    q.cursor = one["nextCursor"].as_str().map(str::to_owned);
    let two = read(&fx, |r| r.query_graph(&q).unwrap());
    assert_eq!(ids(&two["nodes"]), [seed_id(0x66, 4)]);
    let all = read(&fx, |r| r.query_graph(&GraphQuery::default()).unwrap());
    assert_eq!(ids(&all["nodes"]).len(), 3);
}

#[test]
fn several_nodes_come_back_in_the_order_asked() {
    let fx = seeded();
    let missing = seed_id(0x67, 0);
    let ask = [seed_id(0x66, 2), missing.clone(), seed_id(0x66, 0)];
    let got = read(&fx, |r| r.get_nodes(&ask, false).unwrap());
    let nodes = got["nodes"].as_array().unwrap();
    assert_eq!(nodes.len(), 2);
    for (entry, id) in nodes.iter().zip([&ask[0], &ask[2]]) {
        let alone = read(&fx, |r| r.get_node(id, None, false).unwrap());
        assert_eq!(entry, &alone);
    }
    assert_eq!(got["notFound"], json!([missing]));
}

#[test]
fn health_counts_nodes_by_type_lifecycle_and_status() {
    let fx = seeded();
    let health = read(&fx, |r| r.health(SystemClock.now()).unwrap());
    let claims = &health["totals"]["nodes"]["claim"];
    let sum = |v: &Value| -> i64 {
        v.as_object()
            .unwrap()
            .values()
            .filter_map(Value::as_i64)
            .sum()
    };
    assert_eq!((sum(&claims["active"]), sum(&claims["superseded"])), (3, 2));
    assert_eq!(
        health["totals"]["storedRevisions"],
        json!({"nodes": 5, "edges": 0})
    );
}
