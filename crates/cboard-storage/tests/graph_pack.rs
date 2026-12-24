//! `graph_pack` and `impacted_tests` reads.

mod common;

use cboard_storage::graph::read::Reader;
use common::{node, Fixture};
use serde_json::json;

#[test]
fn packs_the_node_found_by_text() {
    let fx = Fixture::new();
    fx.apply(&json!({"contributionId": "p1", "nodes": [node("task", "Gadget", "gadget work")]}));
    let conn = fx.db.writer();
    let reader = Reader::new(&conn, &fx.project, true).unwrap();
    let out = reader.graph_pack("gadget", 1500).unwrap();
    assert_eq!(out["nodes"][0]["title"], "Gadget");
}
