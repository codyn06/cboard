//! Release-mode timing of graph text search (#461):
//! `cargo test --release -p cboard-storage --test search_text_perf -- --ignored --nocapture`.
//! Prints medians of 9 and asserts no time, so it never flakes in CI.
mod common;

#[path = "../src/graph/test_seed.rs"]
mod test_seed;

use cboard_storage::graph::read::{GraphQuery, Reader};
use common::Fixture;
use std::time::Instant;
use test_seed::{code_title, seed_edges, seed_id, seed_rows, Rng, SeedEdge, SeedRow};

const KNOWLEDGE: usize = 3000;
const CODE: usize = 27000;
const EDGES: usize = 60000;

/// A few hundred distinct pronounceable words.
fn vocabulary() -> Vec<String> {
    let mut words = Vec::new();
    for a in ["ba", "ce", "di", "fo", "gu", "ha", "je", "ki"] {
        for b in ["lan", "mer", "nit", "pol", "rus", "sen", "tig"] {
            for c in ["a", "er", "ing", "on", "ute", "ix"] {
                words.push(format!("{a}{b}{c}"));
            }
        }
    }
    words
}

fn sentence(rng: &mut Rng, words: &[String], len: usize) -> String {
    let mut out = String::new();
    while out.len() < len {
        if !out.is_empty() {
            out.push(' ');
        }
        out.push_str(&words[rng.next() as usize % words.len()]);
    }
    out
}

#[test]
#[ignore = "timing report, run with --release --ignored --nocapture"]
fn text_search_timing() {
    let fx = Fixture::new();
    let words = vocabulary();
    let mut rng = Rng::new(11);
    let types = ["claim", "question", "handoff_note", "status_update"];
    let rows: Vec<SeedRow> = (0..KNOWLEDGE + CODE)
        .map(|i| {
            let knowledge = i < KNOWLEDGE;
            SeedRow {
                id: seed_id(0x51, i),
                ty: if knowledge { types[i % 4] } else { "symbol" }.into(),
                title: if knowledge {
                    sentence(&mut rng, &words, 40)
                } else {
                    code_title(&mut rng)
                },
                aliases: vec![],
                lifecycle: "active".into(),
                body: if knowledge {
                    sentence(&mut rng, &words, 300)
                } else {
                    String::new()
                },
                properties: None,
                namespace: None,
            }
        })
        .collect();
    let edges: Vec<SeedEdge> = (0..EDGES)
        .map(|i| {
            let n = rows.len();
            let from = rng.next() as usize % n;
            let to = (from + 1 + rng.next() as usize % (n - 1)) % n;
            (
                seed_id(0xed, i),
                seed_id(0x51, from),
                seed_id(0x51, to),
                "depends_on".into(),
            )
        })
        .collect();
    fx.db
        .write(|conn| {
            seed_rows(conn, &fx.project, &fx.actor, &rows)?;
            seed_edges(conn, &fx.project, &fx.actor, &edges)?;
            conn.execute(
                "INSERT INTO graph_node_public(project_id,node_id,set_by_kind,set_by,graph_revision) SELECT project_id,id,'human',created_by,1 FROM graph_nodes WHERE type<>'symbol'",
                [],
            )
        })
        .unwrap();

    let conn = fx.db.writer();
    let reader = Reader::new(&conn, &fx.project, true).unwrap();
    let public = Reader::new(&conn, &fx.project, false).unwrap();
    let time_as = |reader: &Reader<'_>, label: &str, q: GraphQuery| {
        let mut ms = Vec::new();
        let mut found = 0;
        for _ in 0..9 {
            let start = Instant::now();
            let page = reader.query_graph(&q).unwrap();
            ms.push(start.elapsed().as_secs_f64() * 1e3);
            found = page["nodes"].as_array().unwrap().len();
        }
        ms.sort_by(f64::total_cmp);
        println!("RESULT {label} nodes={found} median_ms={:.1}", ms[4]);
    };
    let time = |label: &str, q: GraphQuery| time_as(&reader, label, q);
    let search = |text: &str, layers: Option<&[&str]>| GraphQuery {
        text: Some(text.into()),
        layers: layers.map(|l| l.iter().map(|s| (*s).into()).collect()),
        limit: Some(20),
        ..Default::default()
    };
    time(
        "knowledge_search",
        search(
            "balanon dimering",
            Some(&["research", "planning", "handoff", "whiteboard"]),
        ),
    );
    time(
        "project_context_search",
        search("load heads", Some(&["project_context"])),
    );
    // No layer filter: every visible node is a candidate, code included.
    time("all_layers_search", search("balanon dimering", None));
    time("all_layers_code_words", search("load heads", None));
    // No node has both words, so every node with one of them is ranked.
    time("any_word_search", search("load balanon", None));
    time_as(
        &public,
        "public_reader_search",
        search("balanon dimering", None),
    );
    time(
        "skeleton_page",
        GraphQuery {
            skeleton: true,
            limit: Some(2000),
            ..Default::default()
        },
    );
}
