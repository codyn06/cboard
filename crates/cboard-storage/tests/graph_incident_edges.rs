//! `incident_edges` reads never drop a relation silently (#464).
mod common;

#[path = "../src/graph/test_seed.rs"]
mod test_seed;

use std::collections::HashSet;

use cboard_storage::graph::read::{GraphQuery, Reader};
use common::Fixture;
use serde_json::Value;
use test_seed::{seed_edges, seed_id, seed_rows, SeedEdge, SeedRow};

fn rows(n: usize) -> Vec<SeedRow> {
    (0..n)
        .map(|i| SeedRow {
            id: seed_id(0x51, i),
            ty: "claim".into(),
            title: format!("claim {i}"),
            aliases: vec![],
            lifecycle: "active".into(),
            body: String::new(),
            properties: None,
            namespace: None,
        })
        .collect()
}

fn edge(i: usize, from: &SeedRow, to: &SeedRow) -> SeedEdge {
    let rels = ["supports", "mentions", "depends_on"];
    (
        seed_id(0xe, i),
        from.id.clone(),
        to.id.clone(),
        rels[i % rels.len()].to_owned(),
    )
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

fn query(fx: &Fixture, q: &GraphQuery) -> Value {
    let conn = fx.db.writer();
    Reader::new(&conn, &fx.project, true)
        .unwrap()
        .query_graph(q)
        .unwrap()
}

fn incident(limit: i64, cursor: Option<String>) -> GraphQuery {
    GraphQuery {
        incident_edges: true,
        limit: Some(limit),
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

/// Pages to the end: (node ids, edge ids).
fn walk(fx: &Fixture, limit: i64) -> (HashSet<String>, HashSet<String>) {
    let (mut nodes, mut edges) = (HashSet::new(), HashSet::new());
    let mut cursor = None;
    loop {
        let page = query(fx, &incident(limit, cursor));
        assert!(page.get("incompleteEdges").is_none());
        nodes.extend(ids(&page, "nodes"));
        edges.extend(ids(&page, "edges"));
        if page["truncated"] != true {
            return (nodes, edges);
        }
        cursor = Some(page["nextCursor"].as_str().unwrap().to_owned());
    }
}

#[test]
fn graph_every_page_size_returns_every_relation() {
    let nodes = rows(40);
    let edges: Vec<SeedEdge> = (0..900)
        .map(|i| edge(i, &nodes[i % 40], &nodes[(i % 40 + 1 + i / 40) % 40]))
        .collect();
    let fx = seeded(&nodes, &edges);
    let want: HashSet<String> = edges.iter().map(|e| e.0.clone()).collect();
    for limit in [300, 5] {
        let (got_nodes, got) = walk(&fx, limit);
        assert_eq!(got_nodes.len(), 40, "limit {limit}");
        assert_eq!(got.len(), want.len(), "limit {limit}");
        assert_eq!(got, want, "limit {limit}");
    }
}

#[test]
fn graph_a_hub_with_more_edges_than_a_page_is_named_incomplete() {
    let nodes = rows(2);
    let edges: Vec<SeedEdge> = (0..700).map(|i| edge(i, &nodes[0], &nodes[1])).collect();
    let fx = seeded(&nodes, &edges);
    let page = query(
        &fx,
        &GraphQuery {
            node_id: Some(nodes[0].id.clone()),
            ..incident(100, None)
        },
    );
    assert_eq!(page["truncated"], true);
    assert_eq!(page["incompleteEdges"], serde_json::json!([nodes[0].id]));
}

#[test]
fn graph_a_small_graph_reports_nothing_incomplete() {
    let nodes = rows(3);
    let edges = vec![edge(0, &nodes[0], &nodes[1]), edge(1, &nodes[1], &nodes[2])];
    let fx = seeded(&nodes, &edges);
    let page = query(&fx, &incident(100, None));
    assert_eq!(page["nodes"].as_array().unwrap().len(), 3);
    assert_eq!(page["edges"].as_array().unwrap().len(), 2);
    assert_eq!(page["truncated"], false);
    assert!(page.get("incompleteEdges").is_none());
}

#[test]
fn graph_paths_reads_past_the_first_edge_batch_of_a_hub() {
    let nodes = rows(4);
    let (start, hub, filler, goal) = (&nodes[0], &nodes[1], &nodes[2], &nodes[3]);
    let mut edges = vec![edge(0, start, hub)];
    edges.extend((1..=1300).map(|i| edge(i, hub, filler)));
    edges.push(edge(1301, hub, goal));
    let fx = seeded(&nodes, &edges);
    let conn = fx.db.writer();
    let found = Reader::new(&conn, &fx.project, true)
        .unwrap()
        .paths(&start.id, &goal.id, 2)
        .unwrap();
    assert_eq!(
        found["path"],
        serde_json::json!([start.id, hub.id, goal.id])
    );
    assert_eq!(found["truncated"], false);
}

fn dense() -> (Fixture, Vec<SeedRow>, HashSet<String>) {
    let nodes = rows(40);
    let edges: Vec<SeedEdge> = (0..900)
        .map(|i| edge(i, &nodes[i % 40], &nodes[(i % 40 + 1 + i / 40) % 40]))
        .collect();
    let fx = seeded(&nodes, &edges);
    (fx, nodes, edges.into_iter().map(|e| e.0).collect())
}

#[test]
fn graph_read_without_incident_edges_drops_edges_before_nodes() {
    let (fx, _, _) = dense();
    let page = query(&fx, &GraphQuery::default());
    assert_eq!(page["nodes"].as_array().unwrap().len(), 40);
    assert!(!page["edges"].as_array().unwrap().is_empty());
    assert_eq!(page["truncated"], true);
    assert!(page.get("incompleteEdges").is_none());
}

#[test]
fn graph_view_pages_return_every_relation() {
    let (fx, nodes, want) = dense();
    let conn = fx.db.writer();
    let reader = Reader::new(&conn, &fx.project, true).unwrap();
    let (mut seen, mut got, mut cursor) = (Vec::new(), HashSet::new(), None::<String>);
    loop {
        let page = reader.view_page(&["claim"], cursor.as_deref()).unwrap();
        assert!(page.get("incompleteEdges").is_none());
        seen.extend(ids(&page, "nodes"));
        got.extend(ids(&page, "edges"));
        if page["truncated"] != true {
            break;
        }
        cursor = Some(page["nextCursor"].as_str().unwrap().to_owned());
    }
    assert_eq!(seen.len(), nodes.len(), "every node once");
    assert_eq!(got.len(), want.len());
    assert_eq!(got, want);
}

#[test]
fn graph_edge_pages_keep_only_edges_with_both_ends_in_the_layers() {
    let mut nodes = rows(4);
    nodes[1].ty = "task".into();
    nodes[2].ty = "file".into();
    nodes[3].ty = "symbol".into();
    // Code edges sort first and fill more than one scan batch.
    let edges: Vec<SeedEdge> = (0..700)
        .map(|i| edge(i, &nodes[2], &nodes[3]))
        .chain((700..710).map(|i| edge(i, &nodes[0], &nodes[2])))
        .chain((710..720).map(|i| edge(i, &nodes[3], &nodes[1])))
        .chain((720..730).map(|i| edge(i, &nodes[0], &nodes[1])))
        .collect();
    let fx = seeded(&nodes, &edges);
    let conn = fx.db.writer();
    let reader = Reader::new(&conn, &fx.project, true).unwrap();
    let all = |layers: Option<&[&str]>, limit: i64| {
        let layers: Option<Vec<String>> =
            layers.map(|l| l.iter().map(|x| (*x).to_owned()).collect());
        let (mut got, mut cursor) = (Vec::new(), None::<String>);
        loop {
            let page = reader
                .query_edges(
                    None,
                    cursor.as_deref(),
                    limit,
                    false,
                    None,
                    layers.as_deref(),
                    false,
                )
                .unwrap();
            got.extend(ids(&page, "edges"));
            if page["truncated"] != true {
                return got;
            }
            cursor = Some(page["nextCursor"].as_str().unwrap().to_owned());
        }
    };
    let want = |r: std::ops::Range<usize>| -> Vec<String> {
        edges[r].iter().map(|e| e.0.clone()).collect()
    };
    let knowledge: &[&str] = &["research", "planning", "handoff", "whiteboard"];
    for limit in [300, 3] {
        assert_eq!(all(Some(knowledge), limit), want(720..730), "limit {limit}");
    }
    assert_eq!(all(Some(&["project_context"]), 300), want(0..700));
    assert_eq!(all(None, 300), want(0..730));
}

const CUT_NOTE: &str = "[Relations truncated; read the node for all of them.]";

/// One claim, the only node of the research view, with `n` relations to a file.
fn view_hub(n: usize, body: String) -> (Fixture, Vec<SeedRow>) {
    let mut nodes = rows(2);
    nodes[0].body = body;
    nodes[1].ty = "file".into();
    let edges: Vec<SeedEdge> = (0..n).map(|i| edge(i, &nodes[0], &nodes[1])).collect();
    (seeded(&nodes, &edges), nodes)
}

#[test]
fn graph_view_names_a_lone_node_whose_relations_were_cut() {
    // More than 600 relations; then a large body that leaves too little room for them.
    for (n, body) in [(700, String::new()), (100, "\u{1}".repeat(8_000))] {
        let (fx, nodes) = view_hub(n, body);
        let conn = fx.db.writer();
        let reader = Reader::new(&conn, &fx.project, true).unwrap();
        let page = reader.view_page(&["claim"], None).unwrap();
        assert!(ids(&page, "edges").len() < n);
        assert_eq!(page["truncated"], true);
        assert_eq!(
            page["incompleteEdges"],
            serde_json::json!([nodes[0].id]),
            "{n}"
        );
        assert!(page.to_string().len() <= 74_100);
        let view = reader.render_view("research", None).unwrap();
        assert!(view["markdown"].as_str().unwrap().contains(CUT_NOTE), "{n}");
        assert_eq!(view["truncated"], true);
    }
}

#[test]
fn graph_view_of_a_small_graph_has_no_cut_note() {
    let (fx, _) = view_hub(3, String::new());
    let conn = fx.db.writer();
    let reader = Reader::new(&conn, &fx.project, true).unwrap();
    let page = reader.view_page(&["claim"], None).unwrap();
    assert!(page.get("incompleteEdges").is_none());
    let view = reader.render_view("research", None).unwrap();
    assert!(!view["markdown"].as_str().unwrap().contains(CUT_NOTE));
    assert_eq!(view["truncated"], false);
}

#[test]
fn graph_view_drops_relation_lines_that_do_not_fit_a_section() {
    let (fx, _) = view_hub(0, String::new());
    let nodes = rows(2);
    // Edges are append-only, so these are inserted with their properties.
    // Markdown escaping doubles the rationale, so the lines outgrow the edge JSON.
    fx.db
        .write(|conn| {
            for i in 0..60 {
                let id = seed_id(0xe, i);
                conn.execute(
                    "INSERT INTO graph_edges(project_id,id,revision,type,from_id,to_id,properties,derivation,lifecycle,created_by,contribution_id,graph_revision)
                     VALUES(?1,?2,1,'amends',?3,?4,json_object('scope','s','rationale',?5),'extracted','active',?6,'seed',1)",
                    [&fx.project, &id, &nodes[0].id, &nodes[1].id, &"[".repeat(1000), &fx.actor],
                )?;
                conn.execute(
                    "INSERT INTO graph_edge_heads(project_id,id,revision) VALUES(?1,?2,1)",
                    [&fx.project, &id],
                )?;
            }
            Ok::<(), rusqlite::Error>(())
        })
        .unwrap();
    let conn = fx.db.writer();
    let view = Reader::new(&conn, &fx.project, true)
        .unwrap()
        .render_view("research", None)
        .unwrap();
    let markdown = view["markdown"].as_str().unwrap();
    assert!(markdown.contains(CUT_NOTE) && markdown.contains("- amends:"));
    assert!(markdown.len() <= 65_200);
    assert_eq!(view["truncated"], true);
}
