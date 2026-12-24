//! Docs reconcile and sync entry point (ports of the reconcile and graph-link cases of
//! code-context-docs.test.ts and code-context-docs-links.test.ts), against an in-memory graph server.

mod api_support;
mod common;
mod docs_support;

use std::collections::HashMap;
use std::sync::Arc;

use cboard_context::api::reconcile;
use cboard_context::cache::{FileHeadStore, HeadStore};
use cboard_context::docs::{
    docs_config, docs_sync, extract_docs, run_docs_sync, sync_docs, DocsConfig,
};
use cboard_context::extract::{extract, CodeConfig};
use cboard_context::issues::issues_namespace;
use docs_support::{graph, remote_node};
use serde_json::{json, Value};

const ORIGIN: &str = "https://github.com/acme/widgets.git";

fn repo(origin: Option<&str>, files: &[(&str, &str)]) -> tempfile::TempDir {
    common::repo(origin, common::text_files(files))
}

const GUIDE: &str = "# Guide\n\n## Only\n\nbody\n";
const README: &str = "# Demo\n\nIntro text.\n\n## Install\n\nRun it.\n\n## Usage\n\nCall it.\n";

#[tokio::test]
async fn submits_nothing_on_an_unchanged_rerun_and_supersedes_a_removed_section() {
    let root = repo(None, &[("README.md", README), ("docs/guide.md", GUIDE)]);
    let g = graph().await;
    let api = g.api();
    let none = HashMap::new();
    let first = extract_docs(root.path(), &DocsConfig::default()).unwrap();
    let anchors = HashMap::from([(first.repo_key.clone(), "repo-node".to_string())]);
    reconcile(
        &api,
        &first.snapshot,
        &first.namespace,
        true,
        &anchors,
        &none,
    )
    .await
    .unwrap();
    let count = g.submits();
    assert!(count > 0);
    let again = extract_docs(root.path(), &DocsConfig::default()).unwrap();
    let result = reconcile(
        &api,
        &again.snapshot,
        &again.namespace,
        true,
        &anchors,
        &none,
    )
    .await
    .unwrap();
    assert_eq!(result.contributions, 0);
    assert_eq!(g.submits(), count);

    common::write_files(
        root.path(),
        [("docs/guide.md", "# Guide\n\nNo sections now.\n".as_bytes())],
    );
    common::commit_all(root.path(), "rm");
    let next = extract_docs(root.path(), &DocsConfig::default()).unwrap();
    reconcile(&api, &next.snapshot, &next.namespace, true, &anchors, &none)
        .await
        .unwrap();
    let superseded = g
        .nodes()
        .into_iter()
        .filter(|n| n["lifecycle"] == "superseded")
        .count();
    assert_eq!(superseded, 1);
}

async fn with_code(root: &std::path::Path, g: &docs_support::Graph) {
    let code = extract(root, "HEAD", &CodeConfig::default()).unwrap();
    reconcile(
        &g.api(),
        &code.snapshot,
        &code.namespace,
        true,
        &HashMap::new(),
        &HashMap::new(),
    )
    .await
    .unwrap();
}

const LINKED_README: &str = "# Demo\n\nSee [guide](docs/guide.md) and #7.\n\n## Usage\n\nRead [the setup](docs/guide.md#setup), [again](./docs/guide.md#setup), [gone](docs/none.md), `#9`, [site](https://example.com/x.md).\nAlso https://github.com/acme/widgets/issues/8 and https://github.com/other/repo/issues/7.\n";
const LINKED_GUIDE: &str =
    "# Guide\n\n## Setup\n\nBack to [usage](../README.md#usage) or [top](../README.md).\n";

fn linked_repo() -> tempfile::TempDir {
    repo(
        Some(ORIGIN),
        &[
            ("README.md", LINKED_README),
            ("docs/guide.md", LINKED_GUIDE),
        ],
    )
}

fn issue_node(id: &str, number: u64) -> Value {
    let ns = issues_namespace(ORIGIN);
    remote_node(id, &format!("{ns}:#{number}"), &ns, "open_issue")
}

#[tokio::test]
async fn needs_the_code_syncs_repository_node_and_never_creates_it() {
    let root = linked_repo();
    let g = graph().await;
    let snap = extract_docs(root.path(), &DocsConfig::default()).unwrap();
    let err = sync_docs(&g.api(), &snap).await.unwrap_err();
    assert_eq!(
        err.to_string(),
        "The repository node is missing from the graph; run `cboard sync` first"
    );
    assert!(g.nodes().is_empty());

    with_code(root.path(), &g).await;
    sync_docs(&g.api(), &snap).await.unwrap();
    let repos: Vec<Value> = g
        .nodes()
        .into_iter()
        .filter(|n| n["type"] == "repository")
        .collect();
    assert_eq!(repos.len(), 1);
    assert_eq!(repos[0]["namespace"], snap.code_namespace.as_str());
    let to_repo = g
        .active_edges("derived_from")
        .into_iter()
        .filter(|e| e["to"] == repos[0]["id"])
        .count();
    assert_eq!(to_repo, snap.summary.files);
}

#[tokio::test]
async fn does_not_mutate_the_snapshot_and_counts_the_issue_edges_it_adds() {
    let root = linked_repo();
    let g = graph().await;
    g.push_node(issue_node("issue-7", 7));
    with_code(root.path(), &g).await;
    let snap = extract_docs(root.path(), &DocsConfig::default()).unwrap();
    let before = snap.snapshot.edges.len();
    let result = sync_docs(&g.api(), &snap).await.unwrap();
    assert_eq!(snap.snapshot.edges.len(), before);
    assert_eq!(result.edges, before + 1);
}

#[tokio::test]
async fn links_mirrored_issues_skips_unknown_ones_and_drops_edges_when_links_disappear() {
    let root = linked_repo();
    let g = graph().await;
    g.push_node(issue_node("issue-7", 7));
    with_code(root.path(), &g).await;
    let api = g.api();
    sync_docs(
        &api,
        &extract_docs(root.path(), &DocsConfig::default()).unwrap(),
    )
    .await
    .unwrap();
    let live = || g.active_edges("mentions");
    let to_issue = || live().into_iter().filter(|e| e["to"] == "issue-7").count();
    // #7 appears in the README intro; #8 has no mirrored node and is skipped silently.
    assert_eq!(to_issue(), 1);
    assert_eq!(live().len(), 5);
    let before = g.edges().len();
    sync_docs(
        &api,
        &extract_docs(root.path(), &DocsConfig::default()).unwrap(),
    )
    .await
    .unwrap();
    assert_eq!(g.edges().len(), before);

    common::write_files(
        root.path(),
        [("README.md", "# Demo\n\nNothing linked.\n".as_bytes())],
    );
    common::commit_all(root.path(), "unlink");
    sync_docs(
        &api,
        &extract_docs(root.path(), &DocsConfig::default()).unwrap(),
    )
    .await
    .unwrap();
    assert_eq!(to_issue(), 0);
    assert_eq!(live().len(), 1);
}

fn env(name: &str) -> Option<String> {
    (name == "CBOARD_PAT").then(|| api_support::TOKEN.to_string())
}

fn argv(root: &std::path::Path, g: &docs_support::Graph, extra: &[&str]) -> Vec<String> {
    let mut v: Vec<String> = [
        "--repo",
        root.to_str().unwrap(),
        "--project",
        api_support::PROJECT,
        "--server",
        &g.mock.url,
    ]
    .iter()
    .map(|s| s.to_string())
    .collect();
    v.extend(extra.iter().map(|s| s.to_string()));
    v
}

fn heads(dir: &tempfile::TempDir) -> Arc<dyn HeadStore> {
    Arc::new(FileHeadStore::new(dir.path()))
}

#[tokio::test]
async fn docs_sync_prints_the_json_summary_line() {
    let root = linked_repo();
    let g = graph().await;
    g.push_node(issue_node("issue-7", 7));
    with_code(root.path(), &g).await;
    let cache = tempfile::tempdir().unwrap();
    let mut out: Vec<u8> = Vec::new();
    docs_sync(&argv(root.path(), &g, &[]), &env, heads(&cache), &mut out)
        .await
        .unwrap();
    let text = String::from_utf8(out).unwrap();
    let snap = extract_docs(root.path(), &docs_config(root.path())).unwrap();
    let parsed: Value = serde_json::from_str(text.trim()).unwrap();
    assert_eq!(parsed["commit"], snap.commit.as_str());
    assert_eq!(parsed["nodes"], snap.snapshot.nodes.len());
    assert_eq!(parsed["edges"], snap.snapshot.edges.len() + 1);
    assert_eq!(
        parsed["summary"],
        json!({"files": 2, "sections": 2, "truncated": 0})
    );
    assert!(parsed["contributions"].as_u64().unwrap() > 0);
    assert!(text.starts_with(r#"{"commit":""#));
    assert!(text
        .trim_end()
        .ends_with(r#""summary":{"files":2,"sections":2,"truncated":0}}"#));
    assert!(!text.contains(api_support::TOKEN));
    // A second run with the head cache is a no-op for the graph.
    let submits = g.submits();
    let mut again: Vec<u8> = Vec::new();
    docs_sync(&argv(root.path(), &g, &[]), &env, heads(&cache), &mut again)
        .await
        .unwrap();
    assert_eq!(g.submits(), submits);
    assert!(String::from_utf8(again)
        .unwrap()
        .contains(r#""contributions":0"#));
}

#[tokio::test]
async fn docs_sync_errors_carry_messages_and_never_the_token() {
    let root = linked_repo();
    let g = graph().await;
    let cache = tempfile::tempdir().unwrap();
    let mut out: Vec<u8> = Vec::new();
    let missing = docs_sync(&argv(root.path(), &g, &[]), &env, heads(&cache), &mut out).await;
    assert!(missing
        .unwrap_err()
        .to_string()
        .contains("run `cboard sync` first"));
    assert!(out.is_empty());

    let unauthorized = docs_support::graph_status(401).await;
    let err = docs_sync(
        &argv(root.path(), &unauthorized, &[]),
        &env,
        heads(&cache),
        &mut out,
    )
    .await
    .unwrap_err()
    .to_string();
    // A loopback server that answers 401 is not the tokenless local server: say so, never the token.
    assert!(
        !err.contains(api_support::TOKEN) && err.contains("requires authentication"),
        "{err}"
    );

    let bad = docs_sync(&["--bogus".into()], &env, heads(&cache), &mut out).await;
    assert!(bad
        .unwrap_err()
        .to_string()
        .starts_with("Invalid arguments"));
    let no_project = docs_sync(
        &["--repo".into(), root.path().to_str().unwrap().into()],
        &|_| None,
        heads(&cache),
        &mut out,
    )
    .await;
    assert!(no_project
        .unwrap_err()
        .to_string()
        .contains("--project is required"));
}

#[tokio::test]
async fn run_docs_sync_returns_one_on_invalid_arguments() {
    assert_eq!(run_docs_sync(&["--nope".to_string()]).await, 1);
    assert_eq!(run_docs_sync(&["--repo".to_string()]).await, 1);
}

fn revisions(g: &docs_support::Graph) -> HashMap<String, i64> {
    g.nodes()
        .into_iter()
        .map(|n| {
            (
                n["clientKey"].as_str().unwrap().to_owned(),
                n["revision"].as_i64().unwrap(),
            )
        })
        .collect()
}

async fn sync_once(root: &std::path::Path, g: &docs_support::Graph) -> usize {
    let snap = extract_docs(root, &DocsConfig::default()).unwrap();
    let anchors = HashMap::from([(snap.repo_key.clone(), "repo-node".to_string())]);
    reconcile(
        &g.api(),
        &snap.snapshot,
        &snap.namespace,
        true,
        &anchors,
        &HashMap::new(),
    )
    .await
    .unwrap()
    .contributions
}

#[tokio::test]
async fn a_commit_that_changes_no_markdown_rewrites_no_docs_node() {
    let root = repo(None, &[("README.md", README), ("docs/guide.md", GUIDE)]);
    let g = graph().await;
    assert!(sync_once(root.path(), &g).await > 0);
    let before = revisions(&g);
    common::write_files(root.path(), [("src/lib.rs", "pub fn f() {}\n".as_bytes())]);
    common::commit_all(root.path(), "code only");
    assert_eq!(sync_once(root.path(), &g).await, 0);
    assert_eq!(revisions(&g), before);
}

#[tokio::test]
async fn an_edit_past_the_excerpt_writes_one_revision_for_that_section_only() {
    let long = format!(
        "# Demo\n\nIntro text.\n\n## Install\n\n{}\n\n## Usage\n\nCall it.\n",
        "word ".repeat(150)
    );
    let root = repo(None, &[("README.md", &long)]);
    let g = graph().await;
    sync_once(root.path(), &g).await;
    let before = revisions(&g);
    let install = before
        .keys()
        .find(|k| k.ends_with("README.md#install"))
        .unwrap()
        .clone();
    let file = before
        .keys()
        .find(|k| k.ends_with(":README.md"))
        .unwrap()
        .clone();
    let old_hash = g
        .nodes()
        .into_iter()
        .find(|n| n["clientKey"] == install.as_str())
        .unwrap()["properties"]["contentSha256"]
        .clone();
    let old_file_hash = g
        .nodes()
        .into_iter()
        .find(|n| n["clientKey"] == file.as_str())
        .unwrap()["properties"]["contentSha256"]
        .clone();

    // Past byte 512 of the section, on the same line: inserting lines would also shift the
    // provenance line ranges of the sections below, which (before and after #312) rewrites them.
    let edited = long.replace(
        "\n\n## Usage",
        " and a tail edit far past the excerpt\n\n## Usage",
    );
    common::write_files(root.path(), [("README.md", edited.as_bytes())]);
    common::commit_all(root.path(), "edit install");
    let head = common::git(root.path(), &["rev-parse", "HEAD"])
        .trim()
        .to_owned();
    sync_once(root.path(), &g).await;
    let after = revisions(&g);
    let changed: Vec<&String> = after
        .keys()
        .filter(|k| after[*k] != before.get(*k).copied().unwrap_or(0))
        .collect();
    assert_eq!(
        changed,
        vec![&install],
        "only the edited section gets a revision"
    );
    assert_eq!(after[&install], before[&install] + 1);
    let node = g
        .nodes()
        .into_iter()
        .find(|n| n["clientKey"] == install.as_str())
        .unwrap();
    assert_ne!(node["properties"]["contentSha256"], old_hash);
    assert_eq!(node["provenance"][0]["commit"], head.as_str());
    let file_node = g
        .nodes()
        .into_iter()
        .find(|n| n["clientKey"] == file.as_str())
        .unwrap();
    assert_eq!(file_node["properties"]["contentSha256"], old_file_hash);
    assert_eq!(after[&file], before[&file]);
}

#[tokio::test]
async fn legacy_full_body_nodes_get_one_pointer_revision_each_then_none() {
    let root = repo(None, &[("README.md", README), ("docs/guide.md", GUIDE)]);
    let g = graph().await;
    // The pre-#312 shape: the same nodes without pointer properties.
    let mut legacy = extract_docs(root.path(), &DocsConfig::default()).unwrap();
    for n in &mut legacy.snapshot.nodes {
        for k in ["pointer", "contentSha256", "excerptTruncated"] {
            n.properties.remove(k);
        }
    }
    let anchors = HashMap::from([(legacy.repo_key.clone(), "repo-node".to_string())]);
    reconcile(
        &g.api(),
        &legacy.snapshot,
        &legacy.namespace,
        true,
        &anchors,
        &HashMap::new(),
    )
    .await
    .unwrap();
    let before = revisions(&g);
    assert!(g
        .nodes()
        .iter()
        .all(|n| n["properties"].get("pointer").is_none()));

    sync_once(root.path(), &g).await;
    let after = revisions(&g);
    assert_eq!(after.len(), before.len());
    for (k, rev) in &after {
        assert_eq!(*rev, before[k] + 1, "{k}: exactly one migration revision");
    }
    assert!(g
        .nodes()
        .iter()
        .all(|n| n["properties"]["pointer"] == "repo"));
    assert_eq!(
        sync_once(root.path(), &g).await,
        0,
        "a second sync writes nothing"
    );
}

#[tokio::test]
async fn docs_sync_from_subdirectory_extracts_full_repository_from_git_toplevel() {
    let root = linked_repo();
    let subdir = root.path().join("docs");
    let expected = extract_docs(root.path(), &docs_config(root.path())).unwrap();
    let from_sub = extract_docs(&subdir, &docs_config(&subdir)).unwrap();
    assert_eq!(
        from_sub.snapshot.nodes.len(),
        expected.snapshot.nodes.len(),
        "extract_docs from subdirectory must include the whole repository"
    );

    let g = graph().await;
    g.push_node(issue_node("issue-7", 7));
    with_code(root.path(), &g).await;
    let cache = tempfile::tempdir().unwrap();
    let mut out: Vec<u8> = Vec::new();
    docs_sync(&argv(&subdir, &g, &[]), &env, heads(&cache), &mut out)
        .await
        .unwrap();
    let parsed: Value = serde_json::from_str(String::from_utf8(out).unwrap().trim()).unwrap();
    assert_eq!(parsed["nodes"], expected.snapshot.nodes.len());
    assert_eq!(
        parsed["summary"],
        json!({"files": 2, "sections": 2, "truncated": 0})
    );
}
