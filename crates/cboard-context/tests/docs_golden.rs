//! Golden parity: the Rust docs extractor must reproduce the JS extractor's output for this
//! repository at commit 83fe83d (`tests/fixtures/docs/golden-83fe83d.json.gz`, produced by
//! `extractDocs` of `packages/code-context` run in a clone whose HEAD is that commit).

use std::collections::{BTreeMap, BTreeSet};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::Command;

use cboard_context::docs::{excerpt, extract_docs_at, DocsConfig};
use serde_json::Value;
use sha2::{Digest, Sha256};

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

/// The JS golden predates #312 and cannot be regenerated (packages/code-context is gone), so the
/// #312 pointer change is applied to it here: every node gains pointer: "repo" and contentSha256,
/// and every node but an ADR file node (type decision) holds the excerpt of its old body.
/// contentSha256 hashes the uncapped text, so it is only recomputable when the golden body was not
/// capped; for capped bodies the actual hash is checked for shape and then taken.
fn with_pointers(want: &Value, got: &Value) -> Value {
    let mut want = want.clone();
    let old_cut = want["properties"].get("bodyTruncated") == Some(&Value::Bool(true));
    let body = want["body"].as_str().unwrap_or_default().to_owned();
    let is_adr_file = want["type"] == "decision";
    let hash = if old_cut {
        let h = got["properties"]["contentSha256"]
            .as_str()
            .unwrap_or_default();
        assert_eq!(h.len(), 64, "contentSha256 of {}", want["clientKey"]);
        h.to_owned()
    } else {
        format!("{:x}", Sha256::digest(body.as_bytes()))
    };
    let props = want["properties"].as_object_mut().unwrap();
    props.insert("pointer".into(), "repo".into());
    props.insert("contentSha256".into(), hash.into());
    if !is_adr_file {
        let (text, cut) = excerpt(&body);
        props.remove("bodyTruncated");
        if cut || old_cut {
            props.insert("excerptTruncated".into(), true.into());
        }
        want["body"] = text.into();
    }
    want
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

    let actual_nodes: Vec<Value> = actual
        .snapshot
        .nodes
        .iter()
        .map(|n| serde_json::to_value(n).unwrap())
        .collect();
    let golden_nodes = golden["nodes"].as_array().unwrap();
    // Before the zip below, which stops at the shorter list.
    assert_eq!(golden_nodes.len(), actual_nodes.len(), "node count");
    let expected_owned: Vec<Value> = golden_nodes
        .iter()
        .zip(&actual_nodes)
        .map(|(want, got)| with_pointers(want, got))
        .collect();
    let expected_nodes: Vec<&Value> = expected_owned.iter().collect();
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
    // #312: truncated counts excerpt cuts and capped ADR bodies.
    let cut = |n: &&&Value| {
        n["properties"].get("excerptTruncated").is_some()
            || n["properties"].get("bodyTruncated").is_some()
    };
    let mut want_summary = golden["summary"].clone();
    want_summary["truncated"] = expected_nodes.iter().filter(cut).count().into();
    assert_eq!(canonical(&summary), canonical(&want_summary), "summary");
}
