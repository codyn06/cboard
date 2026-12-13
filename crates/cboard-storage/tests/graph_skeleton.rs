//! Skeleton graph reads (#312): lean node pages without bodies or edges, and a separate lean
//! edge stream, both cursor-paged. Seeded by direct inserts (test_seed), not contributions.
mod common;

#[path = "../src/graph/test_seed.rs"]
mod test_seed;

use std::collections::HashSet;

use cboard_storage::graph::read::{GraphQuery, Reader};
use common::Fixture;
use serde_json::Value;
use test_seed::{seed_edges, seed_id, seed_rows, SeedEdge, SeedRow};

const NODE_KEYS: [&str; 10] = [
    "id",
    "type",
    "layer",
    "title",
    "status",
    "lifecycle",
    "derivation",
    "revision",
    "graphRevision",
    "namespace",
];
const EDGE_KEYS: [&str; 5] = ["id", "from", "to", "type", "lifecycle"];
const SKELETON_BUDGET: usize = 1_000_000;

fn rows(n: usize, title: impl Fn(usize) -> String, body: &str, ns: Option<&str>) -> Vec<SeedRow> {
    (0..n)
        .map(|i| SeedRow {
            id: seed_id(0x51, i),
            ty: "claim".into(),
            title: title(i),
            aliases: vec![],
            lifecycle: "active".into(),
            body: body.to_owned(),
            properties: Some(r#"{"k":"v"}"#.into()),
            namespace: ns.map(str::to_owned),
        })
        .collect()
}

fn seeded(rows: &[SeedRow], edges: &[SeedEdge]) -> Fixture {
    let fx = Fixture::new();
    fx.db
        .write(|conn| {
            seed_rows(conn, &fx.project, &fx.actor, rows)?;
            seed_edges(conn, &fx.project, &fx.actor, edges)
        })
        .unwrap();
    fx
}

fn query(fx: &Fixture, q: &GraphQuery) -> Result<Value, (u16, String)> {
    let conn = fx.db.writer();
    Reader::new(&conn, &fx.project, true)
        .unwrap()
        .query_graph(q)
        .map_err(status)
}

fn edges_page(
    fx: &Fixture,
    cursor: Option<&str>,
    limit: i64,
    skeleton: bool,
) -> Result<Value, (u16, String)> {
    let conn = fx.db.writer();
    Reader::new(&conn, &fx.project, true)
        .unwrap()
        .query_edges(None, cursor, limit, false, None, None, skeleton)
        .map_err(status)
}

fn status(e: cboard_storage::graph::GraphError) -> (u16, String) {
    match e {
        cboard_storage::graph::GraphError::Api { status, code, .. } => (status, code.to_string()),
        other => panic!("unexpected error {other:?}"),
    }
}

fn skeleton(limit: Option<i64>, cursor: Option<String>) -> GraphQuery {
    GraphQuery {
        skeleton: true,
        limit,
        cursor,
        ..Default::default()
    }
}

fn ids(page: &Value, key: &str) -> Vec<String> {
    page[key]
        .as_array()
        .unwrap()
        .iter()
        .map(|n| n["id"].as_str().unwrap().to_owned())
        .collect()
}

fn assert_keys(page: &Value, key: &str, allowed: &[&str]) {
    for item in page[key].as_array().unwrap() {
        for k in item.as_object().unwrap().keys() {
            assert!(allowed.contains(&k.as_str()), "{key}: unexpected field {k}");
        }
        assert!(item["id"].is_string() && item["type"].is_string());
    }
}

fn size(v: &Value) -> usize {
    serde_json::to_string(v).unwrap().len()
}

/// Pages a skeleton node stream to the end; every id once, every page within budget.
fn all_nodes(fx: &Fixture, limit: Option<i64>) -> Vec<String> {
    let (mut seen, mut cursor) = (Vec::new(), None);
    loop {
        let page = query(fx, &skeleton(limit, cursor.clone())).unwrap();
        assert!(
            size(&page) <= SKELETON_BUDGET,
            "page over budget: {}",
            size(&page)
        );
        assert_eq!(page["edges"].as_array().unwrap().len(), 0);
        seen.extend(ids(&page, "nodes"));
        if page["truncated"] != true {
            return seen;
        }
        cursor = Some(page["nextCursor"].as_str().unwrap().to_owned());
    }
}

#[test]
fn skeleton_page_drops_bodies_and_pages_every_node_once() {
    let body = "x".repeat(4096);
    let fx = seeded(&rows(1200, |i| format!("claim {i}"), &body, None), &[]);
    let page = query(&fx, &skeleton(Some(1000), None)).unwrap();
    assert_eq!(page["nodes"].as_array().unwrap().len(), 1000);
    assert_keys(&page, "nodes", &NODE_KEYS);
    assert_eq!(page["nodes"][0]["revision"], 1);
    assert_eq!(page["nodes"][0]["namespace"], "seed");
    assert_eq!(page["edges"].as_array().unwrap().len(), 0);
    assert_eq!(page["truncated"], true);
    assert!(page["nextCursor"].is_string());

    let seen = all_nodes(&fx, Some(1000));
    assert_eq!(seen.len(), 1200);
    assert_eq!(seen.iter().collect::<HashSet<_>>().len(), 1200);

    // Payload audit for the PR body: one full page (300 nodes) vs one skeleton page (1000 nodes).
    let full = query(
        &fx,
        &GraphQuery {
            limit: Some(300),
            ..Default::default()
        },
    )
    .unwrap();
    println!(
        "full read: {} nodes, {} bytes; skeleton: {} nodes, {} bytes",
        full["nodes"].as_array().unwrap().len(),
        size(&full),
        1000,
        size(&page)
    );
}

#[test]
fn edge_stream_returns_every_edge_once_with_a_hub_and_a_cross_page_edge() {
    let nodes = rows(1200, |i| format!("claim {i}"), "", None);
    let rels = [
        "supports",
        "mentions",
        "depends_on",
        "references",
        "part_of",
    ];
    let mut edges: Vec<SeedEdge> = (0..7000)
        .map(|i| {
            (
                seed_id(0xe, i),
                nodes[0].id.clone(),
                nodes[1 + i % 1199].id.clone(),
                rels[i % rels.len()].to_owned(),
            )
        })
        .collect();
    edges.push((
        seed_id(0xe, 7000),
        nodes[10].id.clone(),
        nodes[1100].id.clone(),
        "supports".into(),
    ));
    let fx = seeded(&nodes, &edges);

    // Node pages do not depend on edge counts: the hub's 7,000 edges do not shrink them.
    let page = query(&fx, &skeleton(Some(1000), None)).unwrap();
    assert_eq!(page["nodes"].as_array().unwrap().len(), 1000);
    assert_eq!(page["edges"].as_array().unwrap().len(), 0);

    let (mut seen, mut cursor, mut pages) = (Vec::new(), None::<String>, 0);
    loop {
        let page = edges_page(&fx, cursor.as_deref(), 5000, true).unwrap();
        pages += 1;
        assert!(size(&page) <= SKELETON_BUDGET);
        assert_keys(&page, "edges", &EDGE_KEYS);
        seen.extend(ids(&page, "edges"));
        if page["truncated"] != true {
            break;
        }
        cursor = Some(page["nextCursor"].as_str().unwrap().to_owned());
    }
    assert_eq!(pages, 2);
    let want: HashSet<String> = edges.iter().map(|e| e.0.clone()).collect();
    assert_eq!(seen.len(), want.len(), "every edge exactly once");
    assert_eq!(seen.into_iter().collect::<HashSet<_>>(), want);
}

#[test]
fn default_skeleton_page_holds_500_nodes_with_300_char_titles() {
    let fx = seeded(
        &rows(600, |i| format!("{i:04}{}", "t".repeat(296)), "", None),
        &[],
    );
    let page = query(&fx, &skeleton(None, None)).unwrap();
    assert_eq!(page["nodes"].as_array().unwrap().len(), 500);
    assert_eq!(page["truncated"], true);
    println!("500 skeleton nodes, 300-char titles: {} bytes", size(&page));
}

#[test]
fn worst_case_titles_and_namespaces_are_budget_cut_and_page_without_duplicates() {
    let ns = "n".repeat(200);
    let fx = seeded(
        &rows(
            2100,
            |i| format!("{i:04}{}", "é".repeat(296)),
            "",
            Some(&ns),
        ),
        &[],
    );
    let first = query(&fx, &skeleton(Some(2000), None)).unwrap();
    let n = first["nodes"].as_array().unwrap().len();
    assert!(
        n < 2000,
        "2,000 worst-case nodes exceed 1 MB, so the page is cut ({n})"
    );
    assert_eq!(first["truncated"], true);
    println!("worst case: {n} nodes in {} bytes", size(&first));
    let seen = all_nodes(&fx, Some(2000));
    assert_eq!(seen.len(), 2100);
    assert_eq!(seen.iter().collect::<HashSet<_>>().len(), 2100);
}

#[test]
fn skeleton_bounds_and_parameter_rules() {
    let nodes = rows(20, |i| format!("claim {i}"), "body", None);
    let edges = vec![(
        seed_id(0xe, 1),
        nodes[10].id.clone(),
        nodes[11].id.clone(),
        "supports".to_owned(),
    )];
    let fx = seeded(&nodes, &edges);
    assert_eq!(query(&fx, &skeleton(Some(2001), None)).unwrap_err().0, 400);
    assert!(query(&fx, &skeleton(Some(2000), None)).is_ok());
    let full = |limit| GraphQuery {
        limit: Some(limit),
        ..Default::default()
    };
    assert_eq!(query(&fx, &full(301)).unwrap_err().0, 400);
    assert!(query(&fx, &full(300)).is_ok());
    assert_eq!(edges_page(&fx, None, 5001, true).unwrap_err().0, 400);
    assert!(edges_page(&fx, None, 5000, true).is_ok());
    assert_eq!(edges_page(&fx, None, 301, false).unwrap_err().0, 400);
    let incident = GraphQuery {
        skeleton: true,
        incident_edges: true,
        ..Default::default()
    };
    assert_eq!(query(&fx, &incident).unwrap_err().0, 400);

    // depth selects nodes only: the neighbour comes back, edges stay empty.
    let around = GraphQuery {
        skeleton: true,
        depth: Some(1),
        node_id: Some(nodes[10].id.clone()),
        ..Default::default()
    };
    let page = query(&fx, &around).unwrap();
    let got: HashSet<String> = ids(&page, "nodes").into_iter().collect();
    assert_eq!(
        got,
        HashSet::from([nodes[10].id.clone(), nodes[11].id.clone()])
    );
    assert_eq!(page["edges"].as_array().unwrap().len(), 0);
}

#[test]
fn full_reads_are_unchanged() {
    let nodes = rows(20, |i| format!("claim {i}"), "body text", None);
    let edges = vec![(
        seed_id(0xe, 1),
        nodes[10].id.clone(),
        nodes[11].id.clone(),
        "supports".to_owned(),
    )];
    let fx = seeded(&nodes, &edges);
    let page = query(&fx, &GraphQuery::default()).unwrap();
    let n = &page["nodes"][0];
    for k in [
        "body",
        "properties",
        "provenance",
        "clientKey",
        "createdAt",
        "contributionId",
    ] {
        assert!(n.get(k).is_some(), "full node lost {k}");
    }
    assert_eq!(page["edges"].as_array().unwrap().len(), 1);
    let e = edges_page(&fx, None, 200, false).unwrap();
    for k in [
        "properties",
        "provenance",
        "derivation",
        "createdBy",
        "revision",
    ] {
        assert!(e["edges"][0].get(k).is_some(), "full edge lost {k}");
    }
}
