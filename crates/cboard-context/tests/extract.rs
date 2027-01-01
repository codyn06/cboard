//! Extraction behaviour: committed blobs only, file nodes, skip reasons, config, identity and
//! errors. Ported from tests/unit/code-context.test.ts, code-context-files.test.ts,
//! code-context-adapters.test.ts and code-context-repoid.test.ts.

mod common;

use std::path::Path;
use std::process::Command;

use cboard_context::extract::{
    code_config, extract, extract_with_git, repository, CodeConfig, ExtractError, SKIP_REASONS,
};
use cboard_context::model::NodeInput;
use common::{commit_all, git, repo, run, text_files, write_files};
use serde_json::{json, Value};

fn file_node<'a>(nodes: &'a [NodeInput], path: &str) -> Option<&'a NodeInput> {
    nodes
        .iter()
        .find(|n| n.node_type == "file" && n.provenance[0].path == path)
}

#[test]
fn extracts_committed_blobs_only_and_traverses_overloaded_implementation_bodies() {
    let main = r#"function overloaded(x:string):string; function overloaded(x:string){ return helper(x); } function helper(x:string){return x;} export function caller(){return overloaded("x");}"#;
    let dir = repo(
        None,
        text_files(&[
            (".gitignore", "packages/secret.ts\npackages/local/\n"),
            ("packages/main.ts", main),
        ]),
    );
    let root = dir.path();
    write_files(
        root,
        [
            (
                "packages/secret.ts",
                &b"ignored secret content; invalid syntax {{{"[..],
            ),
            (
                "packages/local/package.json",
                &br#"{"secret":"must never upload"}"#[..],
            ),
        ],
    );
    let result = run(root);
    let nodes = &result.snapshot.nodes;
    assert!(!nodes
        .iter()
        .any(|n| n.title.contains("secret") || n.title.contains("local/package.json")));
    assert_eq!(nodes.iter().filter(|n| n.node_type == "symbol").count(), 3);
    let overloaded = nodes
        .iter()
        .find(|n| n.title.contains("#overloaded"))
        .unwrap();
    let helper = nodes.iter().find(|n| n.title.contains("#helper")).unwrap();
    assert!(overloaded.body.contains("helper(x)"));
    assert!(result.snapshot.edges.iter().any(|e| e.edge_type == "calls"
        && e.from == overloaded.client_key
        && e.to == helper.client_key
        && e.derivation == "inferred"));
    assert_eq!(run(root).snapshot.nodes, result.snapshot.nodes);

    write_files(
        root,
        [("packages/main.ts", &b"export function replacement(){}"[..])],
    );
    commit_all(root, "replace");
    let next = run(root);
    assert_ne!(next.commit, result.commit);
    assert!(!next
        .snapshot
        .nodes
        .iter()
        .any(|n| n.title.contains("#overloaded")));
    // The pinned revision still reads the old tree.
    let pinned = extract(root, &result.commit, &CodeConfig::default()).unwrap();
    assert_eq!(pinned.snapshot.nodes, result.snapshot.nodes);
}

// ---- TS/JS snapshot (code-context-adapters.test.ts) --------------------------------------------

fn big_body(name: &str) -> String {
    let mut text = format!("export function {name}() {{\n  const parts = [];\n");
    for i in 0..260 {
        text.push_str(&format!(
            "  parts.push(\"line number {i} of a long body ......\");\n"
        ));
    }
    text.push_str("  return parts;\n}\n");
    text
}

fn big_overloads() -> String {
    let mut text = "export function big2(a: number): number;\nexport function big2(a: string): string;\nexport function big2(a: any) {\n".to_string();
    text.push_str(&format!("  // {}\n", "x".repeat(100)).repeat(90));
    text.push_str("  return a;\n}\n");
    text
}

const SHAPES: &str = r#"export interface Shape {
  area(): number;
  name: string;
}
export type Id = string | number;
export enum Color {
  Red,
  Green,
}
export abstract class Base implements Shape {
  name = "base";
  abstract area(): number;
  describe(): string {
    return helper(this.name);
  }
}
export class Circle extends Base implements Shape {
  constructor(private r: number) {
    super();
  }
  area(): number {
    return Math.PI * this.r * this.r;
  }
  scale(f: number): Circle {
    return new Circle(this.r * f);
  }
}
function helper(text: string): string {
  return text.toUpperCase();
}
export function pick(value: string): string;
export function pick(value: number): number;
export function pick(value: Id): Id {
  return helper(String(value));
}
export const double = (n: number): number => n * 2;
const hidden = function (n: number) {
  return double(n);
};
export const answer = 42;
export default function () {
  return hidden(1);
}
"#;

const ADAPTER_FILES: &[(&str, &str)] = &[
    ("src/lib/shapes.ts", SHAPES),
    (
        "src/lib/index.ts",
        "export * from \"./shapes.js\";\nexport { double } from \"./shapes\";\nimport type { Shape } from \"./shapes\";\nexport type { Shape };\n",
    ),
    (
        "src/util/format.tsx",
        r#"import { Circle } from "../lib";
import { pick } from "../lib/shapes.js";
import React from "react";
import data from "./missing";
export function Label(props: { c: Circle }) {
  const v = pick("x");
  return <span>{v}</span>;
}
export default class Panel {
  render() {
    return Label({ c: new Circle(1) });
  }
}
"#,
    ),
    (
        "src/util/legacy.js",
        r#"import { helper } from "./legacy2.js";
function outer() {
  function inner() {
    return helper();
  }
  return inner();
}
class Thing {
  go() {
    return outer();
  }
}
module.exports = { Thing };
export { outer };
"#,
    ),
    (
        "src/util/legacy2.js",
        "export function helper() {\n  return 1;\n}\n",
    ),
    (
        "src/util/view.jsx",
        "import { helper } from \"./legacy2\";\nexport const View = () => <div>{helper()}</div>;\nexport function make() {\n  return View();\n}\n",
    ),
    (
        "src/util/mod.mts",
        "import { helper } from \"./legacy2.js\";\nexport function run(): number {\n  return helper();\n}\n",
    ),
    (
        "src/util/cjs.cjs",
        "function main() {\n  return 1;\n}\nmodule.exports = { main };\n",
    ),
    ("src/util/broken.ts", "export function broken( {\n"),
    (
        "web/entry.mjs",
        "import { make } from \"../src/util/view.jsx\";\nexport function start() {\n  return make();\n}\n",
    ),
];

fn sorted_json(value: &Value) -> Value {
    match value {
        Value::Object(map) => {
            let mut keys: Vec<&String> = map.keys().collect();
            keys.sort();
            let mut out = serde_json::Map::new();
            for k in keys {
                out.insert(k.clone(), sorted_json(&map[k]));
            }
            Value::Object(out)
        }
        Value::Array(items) => Value::Array(items.iter().map(sorted_json).collect()),
        other => other.clone(),
    }
}

#[test]
fn ts_js_extraction_matches_the_recorded_snapshot() {
    let big = format!("{}{}", big_body("big"), big_overloads());
    let mut files: Vec<(&str, &[u8])> = text_files(ADAPTER_FILES);
    files.push(("src/util/big.ts", big.as_bytes()));
    let dir = repo(Some("https://example.invalid/fixture.git"), files);
    let result = run(dir.path());

    let mut nodes: Vec<&NodeInput> = result.snapshot.nodes.iter().collect();
    nodes.sort_by(|a, b| a.client_key.cmp(&b.client_key));
    let mut edges: Vec<String> = result
        .snapshot
        .edges
        .iter()
        .map(|e| serde_json::to_string(e).unwrap())
        .collect();
    // The JS sorted JSON.stringify output of the edges (insertion-ordered keys); edges compare
    // as sets of canonical values below, so their order does not matter here.
    edges.sort();
    let mut summary = serde_json::to_value(&result.summary).unwrap();
    summary.as_object_mut().unwrap().remove("dirty");
    let actual = json!({
        "nodes": nodes,
        "edges": edges.iter().map(|e| serde_json::from_str::<Value>(e).unwrap()).collect::<Vec<_>>(),
        "summary": summary,
    });
    let actual: Value =
        serde_json::from_str(&actual.to_string().replace(&result.commit, "<commit>")).unwrap();
    let expected: Value =
        serde_json::from_str(include_str!("fixtures/code-context-adapters.snapshot.json")).unwrap();

    assert_eq!(
        sorted_json(&actual["nodes"]),
        sorted_json(&expected["nodes"])
    );
    let canon = |v: &Value| {
        let mut items: Vec<String> = v
            .as_array()
            .unwrap()
            .iter()
            .map(|e| sorted_json(e).to_string())
            .collect();
        items.sort();
        items
    };
    assert_eq!(canon(&actual["edges"]), canon(&expected["edges"]));
    assert_eq!(
        sorted_json(&actual["summary"]),
        sorted_json(&expected["summary"])
    );
    // Sanity: the fixture exercises what the snapshot is meant to pin.
    assert_eq!(result.summary.parse_errors, ["src/util/broken.ts"]);
    assert!(result
        .snapshot
        .edges
        .iter()
        .any(|e| e.edge_type == "imports"));
    assert!(result
        .snapshot
        .edges
        .iter()
        .any(|e| e.edge_type == "implements"));
    assert!(result
        .snapshot
        .nodes
        .iter()
        .any(|n| n.properties.get("bodyTruncated") == Some(&Value::Bool(true))));
}

// ---- whole-repository file nodes (code-context-files.test.ts) ----------------------------------

fn files_fixture() -> tempfile::TempDir {
    let bundle = format!("var a={}1;", "1+".repeat(6000));
    let huge = format!("{{\"a\":\"{}\"}}", "x".repeat(30000));
    let files: Vec<(&str, &[u8])> = vec![
        (
            "src/shared/Greeting.luau",
            b"local G = {}\nfunction G.hi() end\nreturn G\n",
        ),
        ("tools/run.py", b"def main():\n    pass\n"),
        ("cmd/main.go", b"package main\nfunc main() {}\n"),
        ("README.md", b"# Title\n"),
        ("notes.weird", b"unknown extension"),
        ("assets/blob.lua", &[0x6c, 0, 0x6f]),
        ("web/app.min.js", b"var a=1;"),
        ("web/bundle.js", bundle.as_bytes()),
        ("gen/api.go", b"package gen\n"),
        (
            ".gitattributes",
            b"gen/*.go linguist-generated\nthird/** linguist-vendored=true\n",
        ),
        ("third/lib.py", b"x = 1\n"),
        ("vendor/dep.go", b"package dep\n"),
        ("huge.json", huge.as_bytes()),
        ("src/ok.ts", b"export function good() { return 1; }\n"),
        ("src/bad.ts", b"export function broken( {{{\n"),
        ("build.sh", b"#!/usr/bin/env bash\necho hi\n"),
    ];
    repo(None, files)
}

#[test]
fn creates_file_nodes_per_language_and_counts_skipped_files_by_reason() {
    let dir = files_fixture();
    let config = CodeConfig {
        max_file_bytes: Some(20000),
        ..CodeConfig::default()
    };
    let result = extract(dir.path(), "HEAD", &config).unwrap();
    let nodes = &result.snapshot.nodes;
    let language = |p: &str| file_node(nodes, p).map(|n| n.properties["language"].clone());
    assert_eq!(language("src/shared/Greeting.luau"), Some(json!("luau")));
    assert_eq!(language("tools/run.py"), Some(json!("python")));
    assert_eq!(language("cmd/main.go"), Some(json!("go")));
    assert_eq!(language("README.md"), Some(json!("markdown")));
    assert_eq!(language("build.sh"), Some(json!("shell")));
    assert_eq!(language("src/ok.ts"), Some(json!("typescript")));
    let greeting = &file_node(nodes, "src/shared/Greeting.luau")
        .unwrap()
        .properties;
    assert_eq!(greeting["bytes"], json!(42));
    assert_eq!(greeting["lines"], json!(3));
    let sha = greeting["sha256"].as_str().unwrap();
    assert!(
        sha.len() == 64
            && sha
                .bytes()
                .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
    );
    for skipped in [
        "notes.weird",
        "assets/blob.lua",
        "web/app.min.js",
        "web/bundle.js",
        "gen/api.go",
        "third/lib.py",
        "vendor/dep.go",
        "huge.json",
    ] {
        assert!(file_node(nodes, skipped).is_none(), "{skipped}");
    }
    assert_eq!(
        serde_json::to_value(&result.summary.skipped).unwrap(),
        json!({
            "unknown-language": 2,
            "binary": 1,
            "minified": 2,
            "generated": 1,
            "vendored": 1,
            "too-large": 1,
            "excluded-dir": 1,
            "excluded-glob": 0,
        })
    );
    let reasons: Vec<&str> = result
        .summary
        .skipped
        .0
        .iter()
        .map(|(r, _)| r.as_str())
        .collect();
    assert_eq!(reasons, SKIP_REASONS);
    for (language, count) in [("luau", 1), ("python", 1), ("go", 1), ("markdown", 1)] {
        assert_eq!(result.summary.files.get(language), count, "{language}");
    }
    assert!(!result.summary.dirty);
    assert_eq!(result.summary.edges, result.snapshot.edges.len() as u64);
}

#[test]
fn keeps_a_file_with_a_syntax_error_flagged_parse_error_and_still_extracts_other_symbols() {
    let dir = files_fixture();
    let result = run(dir.path());
    let nodes = &result.snapshot.nodes;
    assert_eq!(
        file_node(nodes, "src/bad.ts")
            .unwrap()
            .properties
            .get("parseError"),
        Some(&Value::Bool(true))
    );
    assert_eq!(result.summary.parse_errors, ["src/bad.ts"]);
    assert!(!nodes.iter().any(|n| n.title.contains("src/bad.ts#")));
    let good = nodes
        .iter()
        .find(|n| n.title.contains("src/ok.ts#good"))
        .unwrap();
    assert_eq!(good.properties["kind"], json!("function_declaration"));
    assert_eq!(good.properties["exported"], json!(true));
    // tools/run.py is parsed by the Python adapter, so count only the src/ symbols here.
    assert_eq!(
        nodes
            .iter()
            .filter(|n| n.node_type == "symbol" && n.title.contains("src/"))
            .count(),
        2
    );
}

#[test]
fn applies_include_and_exclude_globs() {
    let dir = files_fixture();
    let config = CodeConfig {
        include: Some(vec!["src/**".into()]),
        exclude: Some(vec!["**/*.luau".into(), "bad.ts".into()]),
        ..CodeConfig::default()
    };
    let only = extract(dir.path(), "HEAD", &config).unwrap();
    let paths: Vec<&str> = only
        .snapshot
        .nodes
        .iter()
        .filter(|n| n.node_type == "file")
        .map(|n| n.provenance[0].path.as_str())
        .collect();
    assert_eq!(paths, ["src/ok.ts"]);
    assert!(only.summary.skipped.get("excluded-glob") > 5);
}

#[test]
fn reads_the_cboard_json_code_block() {
    let config = json!({"code": {"exclude": ["*.md"], "maxFileBytes": 10, "bad": 1}}).to_string();
    let dir = repo(None, text_files(&[(".cboard.json", &config)]));
    assert_eq!(
        code_config(dir.path()),
        CodeConfig {
            include: None,
            exclude: Some(vec!["*.md".into()]),
            max_file_bytes: Some(10),
        }
    );
    assert_eq!(
        code_config(&dir.path().join("nowhere")),
        CodeConfig::default()
    );
    // Malformed values are ignored.
    std::fs::write(
        dir.path().join(".cboard.json"),
        r#"{"code":{"include":"src","exclude":[1,"x"],"maxFileBytes":-1}}"#,
    )
    .unwrap();
    assert_eq!(
        code_config(dir.path()),
        CodeConfig {
            include: None,
            exclude: Some(vec!["x".into()]),
            max_file_bytes: None,
        }
    );
    std::fs::write(dir.path().join(".cboard.json"), "not json").unwrap();
    assert_eq!(code_config(dir.path()), CodeConfig::default());
}

#[test]
fn syncs_head_of_a_dirty_tree_and_flags_it_instead_of_throwing() {
    let dir = files_fixture();
    write_files(
        dir.path(),
        [
            ("src/ok.ts", &b"export function changed() {}\n"[..]),
            ("untracked.ts", &b"export const x = 1;\n"[..]),
        ],
    );
    let result = run(dir.path());
    assert!(result.summary.dirty);
    assert!(result
        .snapshot
        .nodes
        .iter()
        .any(|n| n.title.contains("src/ok.ts#good")));
    assert!(!result
        .snapshot
        .nodes
        .iter()
        .any(|n| n.title.contains("untracked.ts")));
}

#[test]
fn package_json_gets_a_config_node_and_sorted_dependencies() {
    let manifest = r#"{"name":"x","dependencies":{"foo-bar":"1","foo":"^2","foo+x":"3"},"devDependencies":{"a":"1"}}"#;
    let dir = repo(
        Some("https://example.invalid/pkg.git"),
        text_files(&[("package.json", manifest), ("bad/package.json", "{nope")]),
    );
    let result = run(dir.path());
    let deps: Vec<&str> = result
        .snapshot
        .nodes
        .iter()
        .filter(|n| n.node_type == "dependency")
        .map(|n| n.properties["name"].as_str().unwrap())
        .collect();
    // JS sorts the [name, version] pairs by their "name,version" strings.
    assert_eq!(deps, ["foo+x", "foo", "foo-bar", "a"]);
    let config = result
        .snapshot
        .nodes
        .iter()
        .find(|n| n.node_type == "config")
        .unwrap();
    assert!(config.client_key.ends_with("package.json#manifest"));
    assert_eq!(config.properties["manifest"]["name"], json!("x"));
    assert_eq!(result.summary.parse_errors, ["bad/package.json"]);
    let depends = result
        .snapshot
        .edges
        .iter()
        .filter(|e| e.edge_type == "depends_on")
        .count();
    assert_eq!(depends, 4);
}

#[test]
fn every_node_title_carries_the_key_hash_and_credentials_never_reach_the_repo_url() {
    let dir = repo(
        Some("https://user:secret-token@example.invalid/o/r.git?x=1#y"),
        text_files(&[("a.ts", "export const a = 1;\n")]),
    );
    let result = run(dir.path());
    assert_eq!(result.repo, "https://example.invalid/o/r.git");
    assert!(result.namespace.starts_with("code:") && result.namespace.len() == 37);
    let text = serde_json::to_string(&result.snapshot).unwrap();
    assert!(!text.contains("secret-token"));
    for node in &result.snapshot.nodes {
        let (_, suffix) = node.title.rsplit_once(" [").unwrap();
        assert_eq!(suffix.len(), 17, "{}", node.title);
    }
}

#[test]
fn an_overlong_symbol_is_shortened_and_the_rest_still_syncs() {
    // One over the 300-unit title limit, two over the 1024-unit client key limit (same first 1024).
    let (title, key) = ("t".repeat(400), "k".repeat(1100));
    let text = format!("export function {title}() {{}}\nexport function {key}1() {{}}\nexport function {key}2() {{}}\nexport function ok() {{}}\n");
    let dir = repo(None, text_files(&[("a.ts", &text)]));
    let nodes = run(dir.path()).snapshot.nodes;
    let symbols: Vec<&NodeInput> = nodes.iter().filter(|n| n.node_type == "symbol").collect();
    assert_eq!(symbols.len(), 4);
    let units = |s: &str| s.encode_utf16().count();
    for node in &nodes {
        assert!(units(&node.title) <= 300 && units(&node.client_key) <= 1024);
    }
    let distinct = |of: fn(&NodeInput) -> &String| {
        let set: std::collections::BTreeSet<_> = symbols.iter().map(|n| of(n)).collect();
        set.len()
    };
    assert_eq!(
        (distinct(|n| &n.title), distinct(|n| &n.client_key)),
        (4, 4)
    );
    assert!(symbols.iter().any(|n| n.title.starts_with("a.ts#ok [")));
}

// ---- repository identity (code-context-repoid.test.ts) -----------------------------------------

fn origin_less(config: Option<&str>) -> (tempfile::TempDir, std::path::PathBuf) {
    let base = tempfile::tempdir().unwrap();
    let a = base.path().join("a");
    std::fs::create_dir(&a).unwrap();
    git(&a, &["init", "-q"]);
    std::fs::write(a.join("x.ts"), "export const x = 1;").unwrap();
    if let Some(config) = config {
        std::fs::write(a.join(".cboard.json"), config).unwrap();
    }
    commit_all(&a, "init");
    (base, a)
}

fn clone(base: &Path, a: &Path, name: &str) -> std::path::PathBuf {
    let dest = base.join(name);
    git(
        base,
        &["clone", "-q", a.to_str().unwrap(), dest.to_str().unwrap()],
    );
    git(&dest, &["remote", "remove", "origin"]);
    dest
}

#[test]
fn two_origin_less_clones_with_a_repo_id_share_a_namespace() {
    let (base, a) = origin_less(Some(r#"{"repoId":"abc123"}"#));
    let b = clone(base.path(), &a, "b");
    let c = clone(base.path(), &a, "c");
    assert_eq!(
        repository(&b).unwrap().namespace,
        repository(&c).unwrap().namespace
    );
    assert_eq!(repository(&b).unwrap().repo, "local:abc123");
}

#[test]
fn origin_wins_over_repo_id() {
    let (_base, a) = origin_less(Some(r#"{"repoId":"abc123"}"#));
    git(
        &a,
        &["remote", "add", "origin", "https://example.invalid/o/r.git"],
    );
    assert_eq!(
        repository(&a).unwrap().repo,
        "https://example.invalid/o/r.git"
    );
}

const WARN_CHILD: &str = "CBOARD_TEST_WARN_ONCE_ROOT";

#[test]
fn warns_once_when_falling_back_to_the_machine_local_git_dir() {
    // The warning is process-wide, so the two calls run in a fresh test process.
    if let Ok(root) = std::env::var(WARN_CHILD) {
        let first = repository(Path::new(&root)).unwrap();
        repository(Path::new(&root)).unwrap();
        assert!(first.repo.starts_with("local:") && first.repo.ends_with(".git"));
        return;
    }
    let (_base, a) = origin_less(None);
    let output = Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "warns_once_when_falling_back_to_the_machine_local_git_dir",
            "--nocapture",
            "--test-threads=1",
        ])
        .env(WARN_CHILD, &a)
        .output()
        .unwrap();
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "{stderr}");
    assert_eq!(
        stderr
            .matches("cboard: no origin remote and no repoId")
            .count(),
        1,
        "{stderr}"
    );
}

// ---- errors -------------------------------------------------------------------------------------

#[test]
fn a_repository_without_head_is_a_clear_error() {
    let dir = tempfile::tempdir().unwrap();
    git(dir.path(), &["init", "-q"]);
    let error = extract(dir.path(), "HEAD", &CodeConfig::default()).unwrap_err();
    assert!(matches!(error, ExtractError::NoCommit { .. }), "{error:?}");
    let message = error.to_string();
    assert!(message.contains("Cannot read HEAD"), "{message}");
    assert!(message.contains("first commit"), "{message}");
}

#[test]
fn a_missing_git_binary_is_a_clear_error() {
    let dir = repo(None, text_files(&[("a.ts", "export const a = 1;\n")]));
    let missing = dir.path().join("no-such-git-binary");
    let error = extract_with_git(dir.path(), "HEAD", &CodeConfig::default(), &missing).unwrap_err();
    assert!(
        matches!(error, ExtractError::GitNotFound { .. }),
        "{error:?}"
    );
    assert!(error.to_string().contains("git is required"), "{error}");
}

#[test]
fn an_option_like_or_unknown_revision_is_rejected() {
    let dir = repo(None, text_files(&[("a.ts", "export const a = 1;\n")]));
    let error = extract(dir.path(), "--output=x", &CodeConfig::default()).unwrap_err();
    assert!(matches!(error, ExtractError::InvalidRev(_)), "{error:?}");
    let error = extract(dir.path(), "no-such-branch", &CodeConfig::default()).unwrap_err();
    assert!(matches!(error, ExtractError::NoCommit { .. }), "{error:?}");
}

// ---- scale (reduced: tests/unit/code-context-scale.test.ts covers reconcile, owned by api) -----

#[test]
fn extracts_many_files_in_one_cat_file_batch() {
    let sources: Vec<(String, String)> = (0..400)
        .map(|i| {
            (
                format!("pkg{}/m{i}.ts", i % 20),
                format!("export function f{i}() {{ return {i}; }}\nexport class C{i} {{ m() {{ return f{i}(); }} }}\n"),
            )
        })
        .collect();
    let files: Vec<(&str, &[u8])> = sources
        .iter()
        .map(|(p, c)| (p.as_str(), c.as_bytes()))
        .collect();
    let dir = repo(Some("https://example.invalid/scale.git"), files);
    let started = std::time::Instant::now();
    let result = run(dir.path());
    assert_eq!(result.summary.files.get("typescript"), 400);
    assert_eq!(result.summary.symbols, 1200);
    assert_eq!(
        result
            .snapshot
            .edges
            .iter()
            .filter(|e| e.edge_type == "calls")
            .count(),
        400
    );
    assert!(started.elapsed().as_secs() < 60);
}
