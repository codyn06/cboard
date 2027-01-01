//! `graph_pack` and `impacted_tests` reads.

mod common;

use cboard_storage::graph::read::Reader;
use common::{node, prov, Fixture};
use serde_json::{json, Value};

#[test]
fn packs_the_node_found_by_text() {
    let fx = Fixture::new();
    fx.apply(&json!({"contributionId": "p1", "nodes": [node("task", "Gadget", "gadget work")]}));
    let conn = fx.db.writer();
    let reader = Reader::new(&conn, &fx.project, true).unwrap();
    let out = reader.graph_pack("gadget", 1500).unwrap();
    assert_eq!(out["nodes"][0]["title"], "Gadget");
}

fn code(ty: &str, key: &str, title: &str, path: &str) -> Value {
    json!({"type": ty, "ref": key,"title": title, "provenance": [{"kind": "repo", "repo": "r",
        "commit": "a".repeat(40), "path": path, "startLine": 1, "endLine": 9}]})
}

fn edge(ty: &str, from: &str, to: &str) -> Value {
    json!({"type": ty, "from": from, "to": to, "provenance": prov()})
}

/// Synced titles end in the hash of the node's key.
const WIDGET: &str = "src/lib.ts#widget [0123456789abcdef]";

/// lib.ts <- mid.ts <- far.ts <- lib.test.ts, and a symbol in lib.ts.
fn code_graph() -> (Fixture, Value) {
    let fx = Fixture::new();
    let receipt = fx.apply(&json!({"contributionId": "code", "nodes": [
        code("file", "lib", "File src/lib.ts", "src/lib.ts"),
        code("file", "mid", "File src/mid.ts", "src/mid.ts"),
        code("file", "far", "File src/far.ts", "src/far.ts"),
        code("file", "test", "File src/lib.test.ts", "src/lib.test.ts"),
        code("symbol", "sym", WIDGET, "src/lib.ts"),
    ], "edges": [
        edge("contains", "lib", "sym"),
        edge("imports", "mid", "lib"),
        edge("imports", "far", "mid"),
        edge("imports", "test", "far"),
    ]}));
    (fx, receipt)
}

fn titles(out: &Value) -> Vec<&str> {
    out["nodes"]
        .as_array()
        .unwrap()
        .iter()
        .map(|n| n["title"].as_str().unwrap())
        .collect()
}

#[test]
fn resolves_path_symbol_and_id_within_two_hops() {
    let (fx, _) = code_graph();
    let conn = fx.db.writer();
    let reader = Reader::new(&conn, &fx.project, true).unwrap();
    let out = reader.graph_pack("src/lib.ts", 1500).unwrap();
    assert_eq!(out["nodes"][0]["title"], "File src/lib.ts");
    assert_eq!(out["nodes"][0]["path"], "src/lib.ts");
    let found = titles(&out);
    assert!(found.contains(&"File src/far.ts"), "{found:?}");
    assert!(!found.contains(&"File src/lib.test.ts"), "{found:?}");
    let symbol = reader.graph_pack("src/lib.ts#widget", 1500).unwrap();
    assert_eq!(symbol["nodes"][0]["title"], WIDGET);
    let id = symbol["nodes"][0]["id"].as_str().unwrap();
    let by_id = reader.graph_pack(id, 1500).unwrap();
    assert_eq!(by_id["nodes"][0]["title"], WIDGET);
    let small = reader.graph_pack("src/lib.ts", 200).unwrap();
    assert!(small.to_string().len() <= 800);
    assert_eq!(small["truncated"], true);
}

#[test]
fn unknown_id_is_not_found_and_unmatched_text_is_empty() {
    let (fx, _) = code_graph();
    let conn = fx.db.writer();
    let reader = Reader::new(&conn, &fx.project, true).unwrap();
    let err = reader
        .graph_pack("00000000-0000-7000-8000-00000000aaaa", 1500)
        .unwrap_err();
    assert!(format!("{err:?}").contains("not_found"), "{err:?}");
    let out = reader.graph_pack("zzzqqq", 1500).unwrap();
    assert!(titles(&out).is_empty());
    let public = Reader::new(&conn, &fx.project, false).unwrap();
    assert!(titles(&public.graph_pack("src/lib.ts", 1500).unwrap()).is_empty());
}

#[test]
fn finds_tests_through_the_whole_import_chain() {
    let (fx, _) = code_graph();
    let conn = fx.db.writer();
    let reader = Reader::new(&conn, &fx.project, true).unwrap();
    let want = json!([{"path": "src/lib.test.ts", "reason": "imports src/far.ts"}]);
    for (paths, symbols) in [
        (vec!["src/lib.ts"], vec![]),
        (vec![], vec!["src/lib.ts#widget"]),
        (vec![], vec!["widget"]),
    ] {
        let paths: Vec<String> = paths.into_iter().map(String::from).collect();
        let symbols: Vec<String> = symbols.into_iter().map(String::from).collect();
        let out = reader.impacted_tests(&paths, &symbols).unwrap();
        assert_eq!(out["tests"], want);
        assert_eq!(out["unmapped"], json!([]));
    }
    let out = reader
        .impacted_tests(
            &["no.ts".to_owned()],
            &["nothing".to_owned(), "idget".to_owned()],
        )
        .unwrap();
    assert_eq!(out["tests"], json!([]));
    assert_eq!(out["unmapped"], json!(["no.ts", "nothing", "idget"]));
}

/// `path#symbol` names one symbol exactly; a text search would find both of these.
#[test]
fn a_symbol_target_ignores_the_title_hash_but_not_the_name() {
    let fx = Fixture::new();
    fx.apply(&json!({"contributionId": "two", "nodes": [
        code("symbol", "a", "x.ts#run [0123456789abcdef]", "x.ts"),
        code("symbol", "b", "x.ts#run fast [0123456789abcde0]", "x.ts"),
    ]}));
    let conn = fx.db.writer();
    let reader = Reader::new(&conn, &fx.project, true).unwrap();
    for (target, title) in [
        ("x.ts#run", "x.ts#run [0123456789abcdef]"),
        ("x.ts#run fast", "x.ts#run fast [0123456789abcde0]"),
    ] {
        let out = reader.graph_pack(target, 1500).unwrap();
        assert_eq!(titles(&out), [title]);
    }
}

/// 105 two-hop nodes are created (lower ids) before the direct neighbour and the target.
#[test]
fn direct_neighbours_survive_a_large_second_hop() {
    let fx = Fixture::new();
    let far = |i: usize| {
        code(
            "file",
            &format!("f{i}"),
            &format!("File far{i:03}.ts"),
            &format!("far{i:03}.ts"),
        )
    };
    let mut nodes: Vec<Value> = (0..105).map(far).collect();
    nodes.push(code("file", "near", "File near.ts", "near.ts"));
    nodes.push(code("file", "hub", "File hub.ts", "hub.ts"));
    let receipt = fx.apply(&json!({"contributionId": "hub", "nodes": nodes}));
    let id = |i: usize| receipt["nodeIds"][i].as_str().unwrap().to_owned();
    let (near, hub) = (id(105), id(106));
    let mut edges: Vec<Value> = (0..105).map(|i| edge("imports", &id(i), &near)).collect();
    edges.push(edge("imports", &near, &hub));
    fx.apply(&json!({"contributionId": "links", "edges": edges}));
    let conn = fx.db.writer();
    let reader = Reader::new(&conn, &fx.project, true).unwrap();
    let out = reader.graph_pack("hub.ts", 1500).unwrap();
    assert_eq!(titles(&out)[..2], ["File hub.ts", "File near.ts"]);
    assert_eq!(out["truncated"], true);
}

#[test]
fn more_matching_targets_than_the_cap_is_reported() {
    let fx = Fixture::new();
    let nodes: Vec<Value> = (0..11)
        .map(|i| {
            code(
                "file",
                &format!("s{i}"),
                &format!("File a.rs part {i}"),
                "a.rs",
            )
        })
        .collect();
    fx.apply(&json!({"contributionId": "many", "nodes": nodes}));
    let conn = fx.db.writer();
    let reader = Reader::new(&conn, &fx.project, true).unwrap();
    let out = reader.graph_pack("a.rs", 20_000).unwrap();
    assert_eq!(titles(&out).len(), 10);
    assert_eq!(out["truncated"], true);
}
