//! Golden parity: the Rust docs extractor must reproduce the JS extractor's output for this
//! repository at commit 83fe83d (`tests/fixtures/docs/golden-83fe83d.json.gz`, produced by
//! `extractDocs` of `packages/code-context` run in a clone whose HEAD is that commit).

use std::collections::{BTreeMap, BTreeSet};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::Command;

use cboard_context::docs::{extract_docs_at, DocsConfig};
use serde_json::Value;

const COMMIT: &str = "83fe83d198c1cefa41577d72f11468fe319075e0";

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("..").join("..")
}

/// JSON with object keys sorted at every level.
fn canonical(value: &Value) -> String {
    fn sorted(value: &Value) -> Value {
        match value {
            Value::Object(map) => {
                let ordered: BTreeMap<&String, Value> =
                    map.iter().map(|(k, v)| (k, sorted(v))).collect();
                Value::Object(ordered.into_iter().map(|(k, v)| (k.clone(), v)).collect())
            }
            Value::Array(items) => Value::Array(items.iter().map(sorted).collect()),
            other => other.clone(),
        }
    }
    serde_json::to_string(&sorted(value)).unwrap()
}

fn golden() -> Value {
    let path =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/docs/golden-83fe83d.json.gz");
    let mut text = String::new();
    flate2::read::GzDecoder::new(std::fs::File::open(path).unwrap())
        .read_to_string(&mut text)
        .unwrap();
    serde_json::from_str(&text).unwrap()
}

fn multiset(items: impl Iterator<Item = String>) -> BTreeMap<String, i64> {
    let mut counts = BTreeMap::new();
    for item in items {
        *counts.entry(item).or_default() += 1;
    }
    counts
}

#[test]
fn rust_extract_docs_matches_the_js_golden_snapshot() {
    let root = repo_root();
    let present = Command::new("git")
        .args(["cat-file", "-e", &format!("{COMMIT}^{{commit}}")])
        .current_dir(&root)
        .status()
        .map(|s| s.success())
        .unwrap_or(false);
    assert!(
        present,
        "golden commit {COMMIT} is not in this clone (shallow checkout?). Fetch full history to run the golden parity test."
    );
    let golden = golden();
    let actual = extract_docs_at(&root, COMMIT, &DocsConfig::default()).expect("extract_docs");
    assert_eq!(actual.commit, golden["commit"], "commit");
    assert_eq!(actual.repo, golden["repo"], "repo");
    assert_eq!(actual.namespace, golden["namespace"], "namespace");
    assert_eq!(
        actual.code_namespace, golden["codeNamespace"],
        "codeNamespace"
    );
    assert_eq!(actual.repo_key, golden["repoKey"], "repoKey");

    let expected_nodes: Vec<&Value> = golden["nodes"].as_array().unwrap().iter().collect();
    let actual_nodes: Vec<Value> = actual
        .snapshot
        .nodes
        .iter()
        .map(|n| serde_json::to_value(n).unwrap())
        .collect();
    assert_eq!(expected_nodes.len(), actual_nodes.len(), "node count");
    // Same order too: both sort files by path and sections by position.
    let mut problems: Vec<String> = Vec::new();
    for (want, got) in expected_nodes.iter().zip(&actual_nodes) {
        if canonical(want) != canonical(got) {
            problems.push(format!(
                "node {}:\n  expected {}\n  actual   {}",
                want["clientKey"],
                canonical(want),
                canonical(got)
            ));
        }
    }
    assert!(
        problems.is_empty(),
        "{}",
        problems.into_iter().take(5).collect::<Vec<_>>().join("\n")
    );

    let expected_edges = multiset(golden["edges"].as_array().unwrap().iter().map(canonical));
    let actual_edges = multiset(
        actual
            .snapshot
            .edges
            .iter()
            .map(|e| canonical(&serde_json::to_value(e).unwrap())),
    );
    let diffs: Vec<String> = expected_edges
        .keys()
        .chain(actual_edges.keys())
        .collect::<BTreeSet<_>>()
        .into_iter()
        .filter(|e| expected_edges.get(*e) != actual_edges.get(*e))
        .take(10)
        .map(|e| {
            format!(
                "x{} expected, x{} actual: {e}",
                expected_edges.get(e).copied().unwrap_or(0),
                actual_edges.get(e).copied().unwrap_or(0)
            )
        })
        .collect();
    assert!(diffs.is_empty(), "edge differences:\n{}", diffs.join("\n"));
    assert!(!expected_edges.is_empty());

    let refs: Vec<Value> = actual
        .issue_refs
        .iter()
        .map(|r| serde_json::json!({"from": r.from, "number": r.number, "path": r.path}))
        .collect();
    assert_eq!(
        canonical(&Value::Array(refs)),
        canonical(&golden["issueRefs"]),
        "issueRefs"
    );
    let summary = serde_json::json!({
        "files": actual.summary.files,
        "sections": actual.summary.sections,
        "truncated": actual.summary.truncated,
    });
    assert_eq!(
        canonical(&summary),
        canonical(&golden["summary"]),
        "summary"
    );
}
