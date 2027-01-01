//! `properties.deadEnd`: validation on write, rank in `query_graph`, path lookup in `graph_pack`.

mod common;

use cboard_storage::graph::read::{GraphQuery, Reader};
use common::{node, prov, Fixture};
use serde_json::{json, Value};

fn trap(title: &str, paths: &[&str]) -> Value {
    let mut n = node("claim", title, "gadget trap");
    n["properties"] = json!({"deadEnd": {"paths": paths, "reason": "too slow"}});
    n
}

fn file(path: &str) -> Value {
    json!({"type": "file", "ref": path, "title": format!("File {path}"), "provenance": [{
        "kind": "repo", "repo": "r", "commit": "a".repeat(40), "path": path, "startLine": 1, "endLine": 9}]})
}

fn edge(ty: &str, from: &str, to: &str) -> Value {
    json!({"type": ty, "from": from, "to": to, "provenance": prov()})
}

fn pack(fx: &Fixture, target: &str, budget: usize) -> Value {
    let conn = fx.db.writer();
    let reader = Reader::new(&conn, &fx.project, true).unwrap();
    reader.graph_pack(target, budget).unwrap()
}

fn titles(out: &Value) -> Vec<&str> {
    let nodes = out["nodes"].as_array().unwrap();
    nodes.iter().map(|n| n["title"].as_str().unwrap()).collect()
}

#[test]
fn query_graph_pages_dead_ends_last_under_rank_one_cursors() {
    let fx = Fixture::new();
    fx.apply(&json!({"contributionId": "q", "nodes": [
        trap("Gadget trap one", &["a.rs"]),
        node("claim", "Gadget live one", "gadget"),
        trap("Gadget trap two", &["b/"]),
        node("claim", "Gadget live two", "gadget"),
    ]}));
    let conn = fx.db.writer();
    let reader = Reader::new(&conn, &fx.project, true).unwrap();
    for (text, depth) in [(None, 0), (Some("gadget"), 0), (Some("gadget"), 1)] {
        let mut q = GraphQuery {
            text: text.map(str::to_owned),
            depth: Some(depth),
            limit: Some(1),
            ..Default::default()
        };
        let (mut order, mut cursors) = (Vec::new(), Vec::new());
        for _ in 0..4 {
            let page = reader.query_graph(&q).unwrap();
            let id = page["nodes"][0]["id"].as_str().unwrap().to_owned();
            order.push(page["nodes"][0]["title"].as_str().unwrap().to_owned());
            q.cursor = page["nextCursor"].as_str().map(str::to_owned);
            cursors.extend(q.cursor.as_ref().map(|c| c.replace(&id, "")));
        }
        assert!(order[..2].iter().all(|t| t.contains("live")), "{order:?}");
        assert!(order[2..].iter().all(|t| t.contains("trap")), "{order:?}");
        assert_eq!(cursors, ["", "", "1:"], "{text:?} {depth}");
    }
}

#[test]
fn a_malformed_tag_is_refused_and_a_stored_one_is_ignored() {
    let fx = Fixture::new();
    let refused = |r: &Value| {
        assert_eq!(r["status"], "returned", "{r}");
        assert_eq!(r["conflicts"][0]["code"], "INVALID_SCHEMA", "{r}");
    };
    refused(&fx.submit(&json!({"contributionId": "b1", "nodes": [trap("T", &["/abs"])]})));
    let r = fx.apply(&json!({"contributionId": "b2", "nodes": [
        node("claim", "Old", "gadget"), node("claim", "New", "gadget"), file("a.rs")]}));
    let revise = |i: usize, id: &str| {
        json!({"contributionId": id, "revisions": [{"nodeId": r["nodeIds"][i], "expectedRevision": 1,
            "properties": {"deadEnd": {"paths": ["a.rs"]}}, "provenance": prov()}]})
    };
    refused(&fx.submit(&revise(2, "b3")));
    // Stored before the key was reserved: not a dead end, and still readable.
    fx.db
        .writer()
        .execute_batch(
            "DROP TRIGGER IF EXISTS graph_nodes_immutable;
             UPDATE graph_nodes SET properties='{\"deadEnd\":{\"paths\":\"a.rs\"}}' WHERE title='Old'",
        )
        .unwrap();
    let out = pack(&fx, "a.rs", 1500);
    assert_eq!(titles(&out), ["File a.rs"]);
    let conn = fx.db.writer();
    let reader = Reader::new(&conn, &fx.project, true).unwrap();
    let q = GraphQuery {
        types: Some(vec!["claim".into()]),
        ..Default::default()
    };
    assert_eq!(titles(&reader.query_graph(&q).unwrap()), ["Old", "New"]);
}

/// The traps have no edge to the file; ids are in creation order, so traps would sort first.
#[test]
fn graph_pack_adds_unlinked_traps_for_a_path_after_current_context() {
    let fx = Fixture::new();
    fx.apply(&json!({"contributionId": "p", "nodes": [
        trap("Exact trap", &["src/lib.ts"]),
        trap("Directory trap", &["other.ts", "src/"]),
        trap("Other case", &["src/Lib.ts"]),
        trap("Other directory", &["sr/", "src/lib/"]),
        file("src/lib.ts"), file("src/mid.ts"), file("src/far.ts"),
    ], "edges": [edge("imports", "src/mid.ts", "src/lib.ts"), edge("imports", "src/far.ts", "src/mid.ts")]}));
    let want = [
        "File src/lib.ts",
        "File src/mid.ts",
        "File src/far.ts",
        "Exact trap",
        "Directory trap",
    ];
    for target in ["src/lib.ts", "./src/lib.ts", "src\\lib.ts"] {
        let out = pack(&fx, target, 20_000);
        assert_eq!(titles(&out), want, "{target}");
        assert_eq!(
            out["nodes"][3]["dead_end"],
            json!({"paths": ["src/lib.ts"], "reason": "too slow"})
        );
        assert!(out["nodes"][0].get("dead_end").is_none());
        assert_eq!(out["truncated"], false);
    }
    // A symbol or file the graph does not hold still finds its traps.
    for target in ["src/lib.ts#gone", "src/new.ts"] {
        let out = pack(&fx, target, 20_000);
        assert!(titles(&out).contains(&"Directory trap"), "{target}: {out}");
    }
}

#[test]
fn withdrawn_and_superseded_traps_are_not_added() {
    let fx = Fixture::new();
    let r = fx.apply(&json!({"contributionId": "w", "nodes": [
        trap("Withdrawn trap", &["a.rs"]), trap("Superseded trap", &["a.rs"]),
        trap("Live trap", &["a.rs"]), file("a.rs")]}));
    let revise = |i: usize, lifecycle: &str| {
        json!({"nodeId": r["nodeIds"][i], "expectedRevision": 1, "lifecycle": lifecycle,
            "reason": "wrong", "provenance": prov()})
    };
    fx.apply(&json!({"contributionId": "w2",
        "revisions": [revise(0, "withdrawn"), revise(1, "superseded")]}));
    assert_eq!(titles(&pack(&fx, "a.rs", 1500)), ["File a.rs", "Live trap"]);
}

#[test]
fn a_hash_in_a_file_name_still_matches_its_tag() {
    let fx = Fixture::new();
    fx.apply(&json!({"contributionId": "h", "nodes": [
        trap("Hash file trap", &["docs/C#.md"]), trap("Hash directory trap", &["docs/F#/"]),
        file("docs/C#.md"), file("docs/F#/x.md")]}));
    assert_eq!(
        titles(&pack(&fx, "docs/C#.md", 1500)),
        ["File docs/C#.md", "Hash file trap"]
    );
    assert_eq!(
        titles(&pack(&fx, "docs/F#/x.md", 1500)),
        ["File docs/F#/x.md", "Hash directory trap"]
    );
}

#[test]
fn a_linked_trap_is_listed_once_with_its_edge() {
    let fx = Fixture::new();
    let mut linked = trap("Linked trap", &["src/lib.ts"]);
    linked["ref"] = "trap".into();
    fx.apply(
        &json!({"contributionId": "l", "nodes": [linked, file("src/lib.ts")],
        "edges": [edge("mentions", "trap", "src/lib.ts")]}),
    );
    let out = pack(&fx, "src/lib.ts", 1500);
    assert_eq!(titles(&out), ["File src/lib.ts", "Linked trap"]);
    assert_eq!(out["edges"].as_array().unwrap().len(), 1);
}

#[test]
fn unlinked_traps_are_hidden_from_the_public_and_capped() {
    let fx = Fixture::new();
    let mut nodes: Vec<Value> = (0..11)
        .map(|i| trap(&format!("Trap number {i:02}"), &["src/"]))
        .collect();
    nodes.push(file("src/lib.ts"));
    fx.apply(&json!({"contributionId": "cap", "nodes": nodes}));
    let out = pack(&fx, "src/lib.ts", 20_000);
    assert_eq!(titles(&out).len(), 11, "the file and ten traps");
    assert_eq!(out["truncated"], true);
    let conn = fx.db.writer();
    let public = Reader::new(&conn, &fx.project, false).unwrap();
    assert!(titles(&public.graph_pack("src/lib.ts", 1500).unwrap()).is_empty());
}
