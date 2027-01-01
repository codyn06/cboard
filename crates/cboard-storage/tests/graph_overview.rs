//! Reading an overview of a graph (#466): a lifecycle filter, totals, and several nodes at once.
mod common;

#[path = "../src/graph/test_seed.rs"]
mod test_seed;

use cboard_core::seams::{Clock, SystemClock};
use cboard_storage::graph::read::{GraphQuery, Reader};
use common::Fixture;
use serde_json::{json, Value};
use test_seed::{seed_edges, seed_id, seed_rows, SeedRow};

/// Three active claims and two superseded ones.
fn seeded() -> Fixture {
    seeded_with(vec![])
}

/// [`seeded`] and `more`.
fn seeded_with(more: Vec<SeedRow>) -> Fixture {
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
        .chain(more)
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

#[test]
fn the_lifecycle_filter_applies_to_text_since_and_depth_reads() {
    let fx = seeded();
    let ends = |a: usize, b: usize| (seed_id(0x66, a), seed_id(0x66, b));
    let edges: Vec<_> = [ends(3, 4), ends(3, 0)]
        .into_iter()
        .enumerate()
        .map(|(i, (from, to))| (seed_id(0x68, i), from, to, "supports".to_owned()))
        .collect();
    fx.db
        .write(|conn| seed_edges(conn, &fx.project, &fx.actor, &edges))
        .unwrap();
    let retired = [seed_id(0x66, 3), seed_id(0x66, 4)];
    let base = GraphQuery {
        lifecycles: Some(vec!["superseded".into()]),
        ..GraphQuery::default()
    };
    let text = GraphQuery {
        text: Some("Claim number".into()),
        ..base.clone()
    };
    let since = GraphQuery {
        since: Some(0),
        ..base.clone()
    };
    let depth = GraphQuery {
        node_id: Some(seed_id(0x66, 3)),
        depth: Some(1),
        ..base.clone()
    };
    for q in [text, since, depth] {
        let got = read(&fx, |r| r.query_graph(&q).unwrap());
        let mut found = ids(&got["nodes"]);
        found.sort();
        assert_eq!(found, retired, "{q:?}");
        assert_eq!(ids(&got["edges"]), [seed_id(0x68, 0)], "{q:?}");
    }
}

#[test]
fn an_unknown_or_empty_lifecycle_list_matches_nothing() {
    let fx = seeded();
    for lifecycles in [vec!["gone".to_owned()], vec![]] {
        let q = GraphQuery {
            lifecycles: Some(lifecycles),
            ..GraphQuery::default()
        };
        let got = read(&fx, |r| r.query_graph(&q).unwrap());
        assert_eq!(got["nodes"], json!([]));
    }
}

#[test]
fn a_public_reader_is_refused_retired_nodes_and_counts_none_that_are_hidden() {
    let fx = seeded();
    let conn = fx.db.writer();
    let public = Reader::new(&conn, &fx.project, false).unwrap();
    let q = GraphQuery {
        lifecycles: Some(vec!["superseded".into()]),
        ..GraphQuery::default()
    };
    assert!(public.query_graph(&q).is_err());
    let totals = public.health(SystemClock.now()).unwrap()["totals"].take();
    assert_eq!(
        totals,
        json!({"nodes": {}, "storedRevisions": {"nodes": 0, "edges": 0}})
    );
    let got = public.get_nodes(&[seed_id(0x66, 0)], false).unwrap();
    assert_eq!(got["notFound"], json!([seed_id(0x66, 0)]));
}

#[test]
fn a_public_reader_counts_only_the_nodes_it_may_read() {
    // A page that cites a hidden node is hidden too.
    let page = SeedRow {
        id: seed_id(0x67, 0),
        ty: "document_page".into(),
        title: "A page".into(),
        aliases: vec![],
        lifecycle: "active".into(),
        body: format!("Known. [[cite:{}]]", seed_id(0x66, 1)),
        properties: None,
        namespace: None,
    };
    let fx = seeded_with(vec![page]);
    let conn = fx.db.writer();
    for id in [seed_id(0x66, 0), seed_id(0x66, 3), seed_id(0x67, 0)] {
        conn.execute(
            "INSERT INTO graph_node_public(project_id,node_id,set_by_kind,set_by,graph_revision) VALUES(?1,?2,'agent',?3,1)",
            (&fx.project, &id, &fx.actor),
        )
        .unwrap();
    }
    let public = Reader::new(&conn, &fx.project, false).unwrap();
    let totals = public.health(SystemClock.now()).unwrap()["totals"].take();
    let claims = totals["nodes"]["claim"].as_object().unwrap();
    assert_eq!(claims.keys().collect::<Vec<_>>(), ["active"], "{totals}");
    assert!(totals["nodes"]["document_page"].is_null(), "{totals}");
    assert_eq!(totals["storedRevisions"], json!({"nodes": 1, "edges": 0}));
}

#[test]
fn a_node_too_large_to_read_alone_does_not_fail_the_others() {
    // JSON writes each of these characters in six bytes.
    let big = SeedRow {
        id: seed_id(0x67, 1),
        ty: "document_page".into(),
        title: "Big".into(),
        aliases: vec![],
        lifecycle: "active".into(),
        body: "\u{1}".repeat(32_000),
        properties: None,
        namespace: None,
    };
    let fx = seeded_with(vec![big]);
    assert!(
        read(&fx, |r| json!(r
            .get_node(&seed_id(0x67, 1), None, false)
            .is_err()))
            == true
    );
    let asked = [seed_id(0x66, 0), seed_id(0x67, 1), seed_id(0x66, 1)];
    let got = read(&fx, |r| r.get_nodes(&asked, false).unwrap());
    let nodes = got["nodes"].as_array().unwrap();
    let found: Vec<_> = nodes.iter().map(|n| &n["node"]["id"]).collect();
    assert_eq!(found, [&asked[0], &asked[1], &asked[2]]);
}
