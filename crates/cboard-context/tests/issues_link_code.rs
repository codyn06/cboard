//! Linking closed issues to code (port of tests/unit/issues-link-code.test.ts).

mod api_support;
mod docs_support;

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use cboard_context::issues::{
    sync_issues, ClosingPr, ClosingPrRequest, GithubIssue, IssueState, IssuesOptions, IssuesResult,
    Links, SyncError, LINK_FILE_CAP,
};
use docs_support::{closed, code_graph, fixed, identity, issue, remote_node, Graph, Mem};
use serde_json::{json, Value};

fn pr(files: &[&str]) -> ClosingPr {
    ClosingPr {
        number: 7,
        merged: true,
        changed_files: files.len() as u64,
        files: files.iter().map(|f| f.to_string()).collect(),
    }
}

struct Setup {
    g: Graph,
    calls: Arc<Mutex<Vec<u64>>>,
    store: Mem,
    by_issue: Arc<HashMap<u64, Vec<ClosingPr>>>,
}

async fn setup(files: &[&str], by_issue: Vec<(u64, Vec<ClosingPr>)>) -> Setup {
    Setup {
        g: code_graph(files).await,
        calls: Arc::default(),
        store: Mem::default(),
        by_issue: Arc::new(by_issue.into_iter().collect()),
    }
}

impl Setup {
    async fn run_with(
        &self,
        issues: Vec<GithubIssue>,
        state: IssueState,
        link_code: bool,
    ) -> IssuesResult {
        let (calls, by_issue) = (self.calls.clone(), self.by_issue.clone());
        let closing = move |request: ClosingPrRequest| {
            calls.lock().unwrap().push(request.issue);
            assert_eq!(request.file_limit, LINK_FILE_CAP);
            assert_eq!(
                (request.owner.as_str(), request.name.as_str()),
                ("acme", "widgets")
            );
            let prs = by_issue.get(&request.issue).cloned().unwrap_or_default();
            async move { Ok::<_, SyncError>(prs) }
        };
        let mut log = Vec::new();
        sync_issues(
            &self.g.api(),
            &identity(),
            &fixed(issues),
            &IssuesOptions {
                state,
                limit: None,
                link_code,
            },
            Some(Links {
                source: &closing,
                store: Some(&self.store),
            }),
            &mut log,
        )
        .await
        .unwrap()
    }

    async fn run(&self, issues: Vec<GithubIssue>) -> IssuesResult {
        self.run_with(issues, IssueState::All, true).await
    }

    fn calls(&self) -> Vec<u64> {
        self.calls.lock().unwrap().clone()
    }

    fn links(&self) -> Vec<Value> {
        self.g.active_edges("implements")
    }

    /// Sorted (issue title, file client key) pairs of the active links.
    fn pairs(&self) -> Vec<(String, String)> {
        let nodes = self.g.nodes();
        let find = |id: &Value| nodes.iter().find(|n| n["id"] == *id).unwrap().clone();
        let mut pairs: Vec<(String, String)> = self
            .links()
            .iter()
            .map(|e| {
                (
                    find(&e["from"])["title"].as_str().unwrap().to_string(),
                    find(&e["to"])["clientKey"].as_str().unwrap().to_string(),
                )
            })
            .collect();
        pairs.sort();
        pairs
    }
}

fn pair(a: &str, b: &str) -> (String, String) {
    (a.to_string(), b.to_string())
}

#[tokio::test]
async fn attaches_links_to_a_hand_written_node_the_sync_adopted_on_this_and_the_next_run() {
    let s = setup(&["a.ts"], vec![(1, vec![pr(&["a.ts"])])]).await;
    let mut hand = remote_node("h1", "", "default", "open_issue");
    hand["title"] = json!("#1 Hand title");
    s.g.push_node(hand);
    s.run(vec![closed(1)]).await;
    let from: Vec<Value> = s.links().iter().map(|e| e["from"].clone()).collect();
    assert_eq!(from, ["h1"]);
    let issues =
        s.g.nodes()
            .into_iter()
            .filter(|n| n["type"] == "open_issue")
            .count();
    assert_eq!(issues, 1);
    let edges = s.g.edges().len();
    s.run(vec![closed(1)]).await;
    assert_eq!(s.g.edges().len(), edges);
    let from: Vec<Value> = s.links().iter().map(|e| e["from"].clone()).collect();
    assert_eq!(from, ["h1"]);
}

#[tokio::test]
async fn links_a_closed_issue_to_the_files_its_merged_pr_changed_skipping_files_not_in_the_snapshot(
) {
    let s = setup(&["a.ts", "b.ts"], vec![(1, vec![pr(&["a.ts", "gone.ts"])])]).await;
    let result = s.run(vec![closed(1)]).await;
    assert_eq!(s.pairs(), [pair("#1 Issue 1", "code:abc:a.ts")]);
    let linked = result.linked.unwrap();
    assert_eq!(
        (linked.links, linked.link_requests, linked.link_failures),
        (1, 1, 0)
    );
    assert_eq!(s.links()[0]["derivation"], "inferred");
    assert_eq!(s.links()[0]["provenance"][0]["path"], "a.ts");
    assert_eq!(
        s.links()[0]["provenance"][0]["commit"],
        "a".repeat(40).as_str()
    );
    assert_eq!(
        s.links()[0]["properties"]["contextNamespace"],
        cboard_context::issues::issue_links_namespace(docs_support::REPO).as_str()
    );
}

#[tokio::test]
async fn ignores_unmerged_prs_open_issues_and_prs_over_the_cap() {
    let many: Vec<String> = (0..=LINK_FILE_CAP).map(|i| format!("f{i}.ts")).collect();
    let mut files: Vec<&str> = vec!["a.ts", "b.ts"];
    files.extend(many.iter().map(String::as_str));
    let over = ClosingPr {
        changed_files: LINK_FILE_CAP as u64 + 1,
        files: many[..LINK_FILE_CAP].to_vec(),
        ..pr(&[])
    };
    let s = setup(
        &files,
        vec![
            (
                1,
                vec![ClosingPr {
                    merged: false,
                    ..pr(&["a.ts"])
                }],
            ),
            (2, vec![over]),
            (3, vec![pr(&["b.ts"])]),
        ],
    )
    .await;
    let open4 = GithubIssue {
        state: "open".into(),
        ..closed(4)
    };
    s.run(vec![closed(1), closed(2), closed(3), open4]).await;
    assert_eq!(s.pairs(), [pair("#3 Issue 3", "code:abc:b.ts")]);
    assert_eq!(s.calls(), [1, 2, 3]);
}

#[tokio::test]
async fn links_up_to_the_cap_when_a_pr_changed_exactly_that_many_files() {
    let files: Vec<String> = (0..LINK_FILE_CAP).map(|i| format!("f{i}.ts")).collect();
    let refs: Vec<&str> = files.iter().map(String::as_str).collect();
    let s = setup(&refs, vec![(1, vec![pr(&refs)])]).await;
    s.run(vec![closed(1)]).await;
    assert_eq!(s.links().len(), LINK_FILE_CAP);
}

#[tokio::test]
async fn is_idempotent_and_asks_github_again_only_for_issues_that_changed() {
    let s = setup(
        &["a.ts"],
        vec![(1, vec![pr(&["a.ts"])]), (2, vec![pr(&["a.ts"])])],
    )
    .await;
    s.run(vec![closed(1), closed(2)]).await;
    let edges = s.g.edges().len();
    let again = s.run(vec![closed(1), closed(2)]).await;
    let linked = again.linked.unwrap();
    assert_eq!(
        (
            again.contributions,
            linked.link_contributions,
            linked.link_requests
        ),
        (0, 0, 0)
    );
    assert_eq!(s.g.edges().len(), edges);
    assert_eq!(s.calls(), [1, 2]);
    let changed = GithubIssue {
        updated_at: Some("2026-11-02T00:00:00Z".into()),
        ..closed(2)
    };
    s.run(vec![closed(1), changed]).await;
    assert_eq!(s.calls(), [1, 2, 2]);
    assert_eq!(s.links().len(), 2);
    // The cache is the JS format: {"v":1,"issues":{"<number>":{"stamp","files"}}}.
    let cached: Value =
        serde_json::from_str(&s.store.0.lock().unwrap().values().next().unwrap().clone()).unwrap();
    assert_eq!(cached["v"], 1);
    assert_eq!(
        cached["issues"]["2"],
        json!({"stamp": "2026-11-02T00:00:00Z", "files": ["a.ts"]})
    );
}

#[tokio::test]
async fn retires_an_edge_when_its_file_leaves_the_snapshot_and_leaves_hand_written_edges_alone() {
    let s = setup(&["a.ts", "b.ts"], vec![(1, vec![pr(&["a.ts", "b.ts"])])]).await;
    s.run(vec![closed(1)]).await;
    let issue_id =
        s.g.nodes()
            .into_iter()
            .find(|n| n["type"] == "open_issue")
            .unwrap()["id"]
            .clone();
    s.g.push_edge(json!({
        "id": "hand", "type": "implements", "from": issue_id, "to": "file-b.ts", "revision": 1,
        "lifecycle": "active", "provenance": [], "derivation": "inferred", "properties": {}
    }));
    s.g.update_node("file-b.ts", |n| {
        n.insert("lifecycle".into(), json!("superseded"));
    });
    s.run(vec![closed(1)]).await;
    let hand = s.g.edges().into_iter().find(|e| e["id"] == "hand").unwrap();
    assert_eq!(hand["lifecycle"], "active");
    let rest: Vec<Value> = s
        .links()
        .into_iter()
        .filter(|e| e["id"] != "hand")
        .map(|e| e["to"].clone())
        .collect();
    assert_eq!(rest, ["file-a.ts"]);
}

#[tokio::test]
async fn retires_edges_of_an_issue_that_was_reopened() {
    let s = setup(&["a.ts"], vec![(1, vec![pr(&["a.ts"])])]).await;
    s.run(vec![closed(1)]).await;
    let reopened = GithubIssue {
        state: "open".into(),
        updated_at: Some("2026-11-03T00:00:00Z".into()),
        ..closed(1)
    };
    s.run(vec![reopened]).await;
    assert!(s.links().is_empty());
}

#[tokio::test]
async fn keeps_links_for_unseen_issues_on_a_partial_list() {
    let s = setup(&["a.ts"], vec![(1, vec![pr(&["a.ts"])])]).await;
    s.run(vec![closed(1)]).await;
    s.run_with(vec![], IssueState::Open, true).await;
    assert_eq!(s.links().len(), 1);
}

#[tokio::test]
async fn keeps_existing_links_when_every_lookup_fails_on_a_cold_cache() {
    let s = setup(&["a.ts"], vec![(1, vec![pr(&["a.ts"])])]).await;
    s.run(vec![closed(1)]).await;
    let before = s.g.edges().len();
    let failing = |_request: ClosingPrRequest| async {
        Err::<Vec<ClosingPr>, _>(SyncError("no auth".into()))
    };
    let mut log = Vec::new();
    let result = sync_issues(
        &s.g.api(),
        &identity(),
        &fixed(vec![closed(1)]),
        &IssuesOptions {
            state: IssueState::All,
            limit: None,
            link_code: true,
        },
        Some(Links {
            source: &failing,
            store: None,
        }),
        &mut log,
    )
    .await
    .unwrap();
    let linked = result.linked.clone().unwrap();
    assert_eq!(
        (
            linked.link_failures,
            linked.links,
            linked.link_contributions,
            result.contributions
        ),
        (1, 1, 0, 0)
    );
    assert_eq!(s.links().len(), 1);
    assert_eq!(s.g.edges().len(), before);
}

#[tokio::test]
async fn survives_a_failing_lookup_and_can_be_switched_off() {
    let g = code_graph(&["a.ts"]).await;
    let failing = |_request: ClosingPrRequest| async {
        Err::<Vec<ClosingPr>, _>(SyncError("rate limited".into()))
    };
    let mut log = Vec::new();
    let result = sync_issues(
        &g.api(),
        &identity(),
        &fixed(vec![closed(1)]),
        &IssuesOptions {
            state: IssueState::All,
            limit: None,
            link_code: true,
        },
        Some(Links {
            source: &failing,
            store: None,
        }),
        &mut log,
    )
    .await
    .unwrap();
    let linked = result.linked.unwrap();
    assert_eq!((linked.links, linked.link_failures), (0, 1));

    let off = setup(&["a.ts"], vec![(1, vec![pr(&["a.ts"])])]).await;
    let result = off.run_with(vec![closed(1)], IssueState::All, false).await;
    assert_eq!(
        result,
        IssuesResult {
            issues: 1,
            contributions: 2,
            linked: None
        }
    );
    assert_eq!(result.to_json(), r#"{"issues":1,"contributions":2}"#);
    assert!(off.calls().is_empty());
}

#[tokio::test]
async fn without_a_closing_source_nothing_is_linked() {
    let g = code_graph(&["a.ts"]).await;
    let mut log = Vec::new();
    let result = sync_issues(
        &g.api(),
        &identity(),
        &fixed(vec![closed(1)]),
        &IssuesOptions {
            state: IssueState::All,
            limit: None,
            link_code: true,
        },
        None,
        &mut log,
    )
    .await
    .unwrap();
    assert!(result.linked.is_none());
}

#[tokio::test]
async fn result_json_lists_the_link_counters_in_the_js_key_order() {
    let s = setup(&["a.ts"], vec![(1, vec![pr(&["a.ts"])])]).await;
    let result = s.run(vec![closed(1), issue(2)]).await;
    assert_eq!(
        result.to_json(),
        format!(
            r#"{{"issues":2,"contributions":{},"links":1,"linkRequests":1,"linkFailures":0,"linkContributions":{}}}"#,
            result.contributions,
            result.linked.as_ref().unwrap().link_contributions
        )
    );
}
