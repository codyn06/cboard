//! Markdown doc parsers (docs-parse.ts): parity with the JS parser on this repository's own docs at
//! commit 83fe83d (`tests/fixtures/docs/parse-83fe83d.json.gz`), plus focused unit cases.

use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::Command;

use cboard_context::docs_parse::{
    d_refs, inv_refs, parse_docs, slug, split_cells, split_lines, split_units, strip_md, t_refs,
    unit_text, DocFile, UnitKind, MAX_BODY_BYTES,
};
use serde_json::{json, Value};

const COMMIT: &str = "83fe83d198c1cefa41577d72f11468fe319075e0";

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("..").join("..")
}

fn git(args: &[&str]) -> Vec<u8> {
    let out = Command::new("git")
        .args(args)
        .current_dir(repo_root())
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    out.stdout
}

fn golden() -> Value {
    let path =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/docs/parse-83fe83d.json.gz");
    let mut text = String::new();
    flate2::read::GzDecoder::new(std::fs::File::open(path).unwrap())
        .read_to_string(&mut text)
        .unwrap();
    serde_json::from_str(&text).unwrap()
}

fn node_json(n: &cboard_context::docs_parse::ParsedNode) -> Value {
    let mut v = json!({
        "key": n.key, "type": n.node_type, "title": n.title, "body": n.body,
        "path": n.path, "startLine": n.start_line, "endLine": n.end_line,
    });
    if let Some(s) = &n.status {
        v["status"] = json!(s);
    }
    v
}

#[test]
fn parse_docs_matches_the_js_parser_on_this_repositorys_docs() {
    let listing =
        String::from_utf8(git(&["ls-tree", "-r", "--name-only", COMMIT, "docs/"])).unwrap();
    let files: Vec<DocFile> = listing
        .lines()
        .filter(|p| p.ends_with(".md"))
        .map(|p| DocFile {
            path: p.to_string(),
            text: String::from_utf8_lossy(&git(&["show", &format!("{COMMIT}:{p}")])).into_owned(),
        })
        .collect();
    assert!(files.len() > 10);
    let parsed = parse_docs(&files);
    let golden = golden();
    let nodes: Vec<Value> = parsed.nodes.iter().map(node_json).collect();
    let want = golden["nodes"].as_array().unwrap();
    assert_eq!(nodes.len(), want.len(), "node count");
    for (got, want) in nodes.iter().zip(want) {
        assert_eq!(got, want, "node {}", want["key"]);
    }
    let edges: Vec<Value> = parsed
        .edges
        .iter()
        .map(|e| json!({"type": e.edge_type, "from": e.from, "to": e.to, "path": e.path, "line": e.line}))
        .collect();
    assert_eq!(Value::Array(edges), golden["edges"], "edges");
    let mismatches: Vec<Value> = parsed
        .mismatches
        .iter()
        .map(|m| json!({"wanted": m.wanted, "used": m.used, "reason": m.reason, "count": m.count}))
        .collect();
    assert_eq!(Value::Array(mismatches), golden["mismatches"], "mismatches");
    assert_eq!(json!(parsed.notes), golden["notes"], "notes");
}

#[test]
fn helpers_follow_the_javascript_semantics() {
    assert_eq!(split_lines("a\r\nb\nc\r"), ["a", "b", "c\r"]);
    assert_eq!(
        strip_md("**Bold** [link](x) `code`  text"),
        "Bold link code text"
    );
    assert_eq!(slug("Hello, World! ".repeat(8).as_str()).len(), 47);
    assert_eq!(slug("--A b--"), "a-b");
    assert_eq!(split_cells("| a | b |  c "), ["a", "b", "c"]);
    assert_eq!(d_refs("D-3, D-5..D-7 and D-9"), [3, 5, 6, 7, 9]);
    assert_eq!(d_refs("D-9..D-8"), [9]);
    assert_eq!(t_refs("T1 T2b xT3 T10c"), ["T1", "T2b", "T10c"]);
    assert_eq!(inv_refs("INV-1, INV-22 and INV-x"), ["INV-1", "INV-22"]);
    assert_eq!(MAX_BODY_BYTES, 8192);
}

#[test]
fn split_units_groups_bullets_numbers_rows_and_paragraphs() {
    let lines = split_lines(
        "# H\n- one\n  more\n\n- two\n1. num\n\nplain para\n| A | B |\n|---|---|\n| 1 | 2 |\n",
    );
    let units = split_units(&lines, 0, lines.len());
    let kinds: Vec<UnitKind> = units.iter().map(|u| u.kind).collect();
    assert_eq!(
        kinds,
        [
            UnitKind::Bullet,
            UnitKind::Bullet,
            UnitKind::Number,
            UnitKind::Para,
            UnitKind::Row
        ]
    );
    assert_eq!(unit_text(&units[0]), "one\nmore");
    assert_eq!(units[2].num.as_deref(), Some("1"));
    assert_eq!(
        units[4].headers.as_deref(),
        Some(&["A".to_string(), "B".to_string()][..])
    );
    assert_eq!((units[0].start, units[0].end), (1, 2));
}

#[test]
fn parse_docs_handles_missing_files_and_oversized_bodies() {
    assert_eq!(parse_docs(&[]), Default::default());
    let research = DocFile {
        path: "docs/research/x.md".into(),
        text: format!("# X\n\nintro\n\n## Summary\n\n- {}\n", "word ".repeat(3000)),
    };
    let parsed = parse_docs(&[research]);
    let claim = parsed
        .nodes
        .iter()
        .find(|n| n.node_type == "claim")
        .unwrap();
    assert!(claim.body.len() <= MAX_BODY_BYTES);
    assert!(claim
        .body
        .ends_with("[truncated: body exceeds MAX_BODY_BYTES]"));
    assert!(parsed
        .mismatches
        .iter()
        .any(|m| m.wanted == "body larger than MAX_BODY_BYTES"));
    assert!(parsed.edges.iter().any(|e| e.edge_type == "derived_from"));
}
