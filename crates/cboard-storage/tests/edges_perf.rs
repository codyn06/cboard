//! Release-mode timing of the whole edge stream, as the graph view loads it (#449):
//! `cargo test --release -p cboard-storage --test edges_perf -- --ignored --nocapture`.
//! Prints times and asserts none, so it never flakes in CI.
mod common;

#[path = "../src/graph/test_seed.rs"]
mod test_seed;

use cboard_storage::graph::read::Reader;
use common::Fixture;
use std::time::Instant;
use test_seed::{seed, seed_edges, seed_id, Rng, SeedEdge};

#[test]
#[ignore = "timing report, run with --release --ignored --nocapture"]
fn edge_stream_timing() {
    let sizes = std::env::var("EDGES_PERF_NODES").unwrap_or_else(|_| "3000,10000".into());
    for n in sizes.split(',').map(|s| s.trim().parse::<usize>().unwrap()) {
        let fx = Fixture::new();
        let mut rng = Rng::new(7);
        let edges: Vec<SeedEdge> = (0..n * 2)
            .map(|i| {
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
                seed(conn, &fx.project, &fx.actor, n, 0x51)?;
                seed_edges(conn, &fx.project, &fx.actor, &edges)
            })
            .unwrap();
        let conn = fx.db.writer();
        let reader = Reader::new(&conn, &fx.project, true).unwrap();
        let (mut cursor, mut pages, mut total) = (None::<String>, 0, 0);
        let start = Instant::now();
        loop {
            let page = reader
                .query_edges(None, cursor.as_deref(), 5000, false, None, None, true)
                .unwrap();
            pages += 1;
            total += page["edges"].as_array().unwrap().len();
            cursor = page["nextCursor"].as_str().map(str::to_owned);
            if cursor.is_none() {
                break;
            }
        }
        let ms = start.elapsed().as_secs_f64() * 1e3;
        assert_eq!(total, edges.len());
        println!("RESULT edges nodes={n} edges={total} pages={pages} ms={ms:.1}");
    }
}
