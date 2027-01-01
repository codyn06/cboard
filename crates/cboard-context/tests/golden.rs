//! Golden parity: the Rust extractor must reproduce the JS extractor's output for this repository
//! at commit 83fe83d (`tests/fixtures/golden-83fe83d.json.gz`, produced by `packages/code-context`).

use std::collections::{BTreeMap, BTreeSet};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::Command;

use cboard_context::extract::{extract, CodeConfig};
use serde_json::Value;

const COMMIT: &str = "83fe83d198c1cefa41577d72f11468fe319075e0";

/// Known differences: (node clientKey or canonical edge JSON, reason). Keep it empty if possible.
const ALLOWED: &[(&str, &str)] = &[];

/// An import the JS extractor never resolved: `use some_crate::...` between two crates of the
/// repository, or from a crate's `tests/` or `main.rs` to its own library.
fn names_a_workspace_crate(edge: &str) -> bool {
    let edge: Value = serde_json::from_str(edge).unwrap();
    let side = |key: &str| {
        let path = edge[key].as_str().unwrap().rsplit(':').next().unwrap();
        let (krate, rest) = path.strip_prefix("crates/")?.split_once('/')?;
        path.ends_with(".rs")
            .then(|| (krate.to_string(), rest.to_string()))
    };
    let (Some(from), Some(to)) = (side("from"), side("to")) else {
        return false;
    };
    let outside_lib = from.1.starts_with("tests/") || from.1 == "src/main.rs";
    edge["type"] == "imports" && to.1.starts_with("src/") && (from.0 != to.0 || outside_lib)
}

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
                let mut out = serde_json::Map::new();
                for (k, v) in ordered {
                    out.insert(k.clone(), v);
                }
                Value::Object(out)
            }
            Value::Array(items) => Value::Array(items.iter().map(sorted).collect()),
            other => other.clone(),
        }
    }
    serde_json::to_string(&sorted(value)).unwrap()
}

fn golden() -> Value {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/golden-83fe83d.json.gz");
    let mut text = String::new();
    flate2::read::GzDecoder::new(std::fs::File::open(path).unwrap())
        .read_to_string(&mut text)
        .unwrap();
    serde_json::from_str(&text).unwrap()
}

fn differing_fields(a: &Value, b: &Value) -> Vec<String> {
    let (Some(a), Some(b)) = (a.as_object(), b.as_object()) else {
        return vec!["<value>".into()];
    };
    let keys: BTreeSet<&String> = a.keys().chain(b.keys()).collect();
    keys.into_iter()
        .filter(|k| a.get(*k) != b.get(*k))
        .map(|k| match (a.get(k), b.get(k)) {
            (Some(Value::Object(_)), Some(Value::Object(_))) => {
                format!("{k}.{{{}}}", differing_fields(&a[k], &b[k]).join(","))
            }
            _ => k.clone(),
        })
        .collect()
}

#[test]
fn rust_extract_matches_the_js_golden_snapshot() {
    let root = repo_root();
    let present = Command::new("git")
        .args(["cat-file", "-e", &format!("{COMMIT}^{{commit}}")])
        .current_dir(&root)
        .status()
        .map(|s| s.success())
        .unwrap_or(false);
    assert!(
        present,
        "golden commit {COMMIT} is not in this clone (shallow checkout?). Fetch full history (e.g. actions/checkout with fetch-depth: 0) to run the golden parity test."
    );
    let golden = golden();
    let actual = extract(&root, COMMIT, &CodeConfig::default()).expect("extract");
    assert_eq!(actual.commit, golden["commit"], "commit");
    assert_eq!(actual.repo, golden["repo"], "repo");
    assert_eq!(actual.namespace, golden["namespace"], "namespace");

    let allowed: BTreeSet<&str> = ALLOWED.iter().map(|(k, _)| *k).collect();
    let mut problems: Vec<String> = Vec::new();

    let expected_nodes: BTreeMap<String, &Value> = golden["nodes"]
        .as_array()
        .unwrap()
        .iter()
        .map(|n| (n["clientKey"].as_str().unwrap().to_string(), n))
        .collect();
    let mut actual_nodes: BTreeMap<String, Value> = BTreeMap::new();
    for node in &actual.snapshot.nodes {
        let value = serde_json::to_value(node).unwrap();
        if actual_nodes
            .insert(node.client_key.clone(), value)
            .is_some()
        {
            problems.push(format!("duplicate node {}", node.client_key));
        }
    }
    let (mut missing, mut extra, mut changed) = (Vec::new(), Vec::new(), Vec::new());
    for (key, expected) in &expected_nodes {
        if allowed.contains(key.as_str()) {
            continue;
        }
        match actual_nodes.get(key) {
            None => missing.push(key.clone()),
            Some(found) if canonical(found) != canonical(expected) => changed.push(format!(
                "{key}: {}",
                differing_fields(expected, found).join(", ")
            )),
            Some(_) => {}
        }
    }
    for key in actual_nodes.keys() {
        if !expected_nodes.contains_key(key) && !allowed.contains(key.as_str()) {
            extra.push(key.clone());
        }
    }

    let count = |edges: Vec<String>| {
        let mut counts: BTreeMap<String, i64> = BTreeMap::new();
        for e in edges {
            *counts.entry(e).or_default() += 1;
        }
        counts
    };
    let expected_edges = count(
        golden["edges"]
            .as_array()
            .unwrap()
            .iter()
            .map(canonical)
            .collect(),
    );
    let actual_edges = count(
        actual
            .snapshot
            .edges
            .iter()
            .map(|e| canonical(&serde_json::to_value(e).unwrap()))
            .collect(),
    );
    let mut edge_diffs = Vec::new();
    let mut crate_imports = 0;
    for edge in expected_edges
        .keys()
        .chain(actual_edges.keys())
        .collect::<BTreeSet<_>>()
    {
        let (want, got) = (
            expected_edges.get(edge).copied().unwrap_or(0),
            actual_edges.get(edge).copied().unwrap_or(0),
        );
        if want == 0 && got > 0 && names_a_workspace_crate(edge) {
            crate_imports += got;
        } else if want != got && !allowed.contains(edge.as_str()) {
            edge_diffs.push(format!("expected x{want}, got x{got}: {edge}"));
        }
    }

    let mut summary = serde_json::to_value(&actual.summary).unwrap();
    let mut expected_summary = golden["summary"].clone();
    // The JS read a dirty working tree; dirtiness is about the checkout, not the commit.
    summary.as_object_mut().unwrap().remove("dirty");
    expected_summary.as_object_mut().unwrap().remove("dirty");
    assert!(crate_imports > 0, "no import between workspace crates");
    expected_summary["edges"] =
        Value::from(expected_summary["edges"].as_i64().unwrap() + crate_imports);
    if canonical(&summary) != canonical(&expected_summary) {
        problems.push(format!(
            "summary differs:\n  expected {}\n  actual   {}",
            canonical(&expected_summary),
            canonical(&summary)
        ));
    }

    let show = |title: &str, items: &[String]| {
        if items.is_empty() {
            String::new()
        } else {
            let head: Vec<&String> = items.iter().take(15).collect();
            format!(
                "\n{title}: {} (first {}):\n  {}",
                items.len(),
                head.len(),
                head.iter()
                    .map(|s| s.as_str())
                    .collect::<Vec<_>>()
                    .join("\n  ")
            )
        }
    };
    let report = format!(
        "{}{}{}{}{}",
        problems.join("\n"),
        show("missing nodes", &missing),
        show("extra nodes", &extra),
        show("changed nodes", &changed),
        show("edge differences", &edge_diffs),
    );
    assert!(
        report.is_empty(),
        "Rust extract differs from the JS golden ({} nodes / {} edges expected, {} / {} actual):{report}",
        expected_nodes.len(),
        golden["edges"].as_array().unwrap().len(),
        actual.snapshot.nodes.len(),
        actual.snapshot.edges.len(),
    );
}
