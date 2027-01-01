//! Issues mirror (port of tests/unit/issues-sync.test.ts), against an in-memory graph server.

mod api_support;
mod docs_support;

use cboard_context::issues::{
    issue_links_namespace, issue_status, issues_namespace, issues_sync_options,
    parse_github_remote, sync_issues, GithubIssue, IssueState, IssuesOptions, IssuesResult, Label,
    SyncError,
};
use docs_support::{code_graph, fixed, identity, issue, remote_node, Graph, REPO};
use serde_json::{json, Value};

async fn run_with(
    g: &Graph,
    issues: Vec<GithubIssue>,
    state: IssueState,
    limit: Option<usize>,
) -> (Result<IssuesResult, SyncError>, String) {
    let mut log: Vec<u8> = Vec::new();
    let result = sync_issues(
        &g.api(),
        &identity(),
        &fixed(issues),
        &IssuesOptions {
            state,
            limit,
            link_code: true,
        },
        None,
        &mut log,
    )
    .await;
    (result, String::from_utf8(log).unwrap())
}

async fn run(g: &Graph, issues: Vec<GithubIssue>) -> IssuesResult {
    run_with(g, issues, IssueState::All, None).await.0.unwrap()
}

fn open_issues(g: &Graph) -> Vec<Value> {
    g.nodes()
        .into_iter()
        .filter(|n| n["type"] == "open_issue")
        .collect()
}

fn mirrored(g: &Graph) -> Vec<Value> {
    open_issues(g)
        .into_iter()
        .filter(|n| n["namespace"].as_str().unwrap().starts_with("issues:"))
        .collect()
}

fn closed_with(n: u64, f: impl FnOnce(&mut GithubIssue)) -> GithubIssue {
    let mut i = GithubIssue {
        state: "closed".into(),
        labels: Some(vec![]),
        ..issue(n)
    };
    f(&mut i);
    i
}

#[tokio::test]
async fn creates_open_issue_nodes_linked_to_the_repository_node_excluding_prs() {
    let g = code_graph(&[]).await;
    run(
        &g,
        vec![
            issue(1),
            GithubIssue {
                pull_request: Some(json!({})),
                ..issue(2)
            },
            GithubIssue {
                state: "closed".into(),
                ..issue(3)
            },
        ],
    )
    .await;
    let issues = open_issues(&g);
    let shown: Vec<(&str, &str)> = issues
        .iter()
        .map(|n| (n["title"].as_str().unwrap(), n["status"].as_str().unwrap()))
        .collect();
    assert_eq!(shown, [("#1 Issue 1", "open"), ("#3 Issue 3", "resolved")]);
    assert_eq!(issues[0]["body"], "body 1");
    assert_eq!(
        issues[0]["properties"],
        json!({"url": "https://github.com/acme/widgets/issues/1", "labels": ["bug", "triage"]})
    );
    assert_eq!(issues[0]["namespace"], issues_namespace(REPO).as_str());
    assert_eq!(
        issues[0]["provenance"],
        json!([{"kind": "url", "ref": "https://github.com/acme/widgets/issues/1"}])
    );
    assert_eq!(issues[0]["derivation"], "extracted");
    let edges = g.edges();
    assert_eq!(edges.len(), 2);
    assert!(edges
        .iter()
        .all(|e| e["type"] == "part_of" && e["to"] == "repo-node"));
    assert_eq!(
        edges[0]["provenance"],
        json!([{"kind": "url", "ref": "https://github.com/acme/widgets/issues/1"}])
    );
}

#[tokio::test]
async fn submits_nothing_when_rerun_unchanged() {
    let g = code_graph(&[]).await;
    run(&g, vec![issue(1), issue(2)]).await;
    let before = g.submits();
    let result = run(&g, vec![issue(1), issue(2)]).await;
    assert_eq!(result.contributions, 0);
    assert_eq!(g.submits(), before);
}

#[tokio::test]
async fn revises_status_when_an_issue_closes() {
    let g = code_graph(&[]).await;
    run(&g, vec![issue(1)]).await;
    run(
        &g,
        vec![GithubIssue {
            state: "closed".into(),
            ..issue(1)
        }],
    )
    .await;
    let n = &open_issues(&g)[0];
    assert_eq!(
        (n["status"].as_str(), n["lifecycle"].as_str()),
        (Some("resolved"), Some("active"))
    );
}

fn label(n: &str) -> Label {
    Label::Name(n.into())
}

#[tokio::test]
async fn maps_closed_issues_from_labels_and_state_reason_and_flags_truncated_bodies() {
    let g = code_graph(&[]).await;
    run(
        &g,
        vec![
            closed_with(1, |i| i.state_reason = Some("completed".into())),
            closed_with(2, |i| i.state_reason = Some("not_planned".into())),
            closed_with(3, |i| {
                i.labels = Some(vec![label("wontfix")]);
                i.state_reason = Some("completed".into());
            }),
            closed_with(4, |i| {
                i.labels = Some(vec![Label::Object {
                    name: Some("Duplicate".into()),
                }])
            }),
            closed_with(5, |i| {
                i.labels = Some(vec![label("invalid")]);
                i.state_reason = Some("not_planned".into());
            }),
            closed_with(6, |_| {}),
            GithubIssue {
                body: Some("x".repeat(4001)),
                ..issue(7)
            },
            issue(8),
        ],
    )
    .await;
    let by = |n: u64| {
        open_issues(&g)
            .into_iter()
            .find(|x| x["title"].as_str().unwrap().starts_with(&format!("#{n} ")))
            .unwrap()
    };
    let statuses: Vec<Value> = (1..=6).map(|n| by(n)["status"].clone()).collect();
    assert_eq!(
        statuses,
        ["resolved", "wontfix", "wontfix", "moot", "moot", "resolved"]
    );
    assert_eq!(by(7)["body"].as_str().unwrap().len(), 4000);
    assert_eq!(by(7)["properties"]["bodyTruncated"], true);
    assert!(by(8)["properties"].get("bodyTruncated").is_none());
}

#[test]
fn issue_status_prefers_wontfix_label_then_duplicate_labels_then_reason() {
    let status = |labels: &[&str], reason: Option<&str>| {
        issue_status(&GithubIssue {
            state: "closed".into(),
            labels: Some(labels.iter().map(|l| label(l)).collect()),
            state_reason: reason.map(String::from),
            ..GithubIssue::default()
        })
    };
    assert_eq!(status(&["duplicate", "WontFix"], None), "wontfix");
    assert_eq!(status(&["duplicate"], Some("not_planned")), "moot");
    assert_eq!(status(&[], Some("duplicate")), "moot");
    assert_eq!(status(&[], None), "resolved");
    assert_eq!(issue_status(&issue(1)), "open");
}

#[tokio::test]
async fn does_not_supersede_unseen_issues_for_state_open_or_limit() {
    let g = code_graph(&[]).await;
    run(&g, vec![issue(1), issue(2)]).await;
    run_with(&g, vec![issue(1)], IssueState::Open, None)
        .await
        .0
        .unwrap();
    run_with(&g, vec![issue(1)], IssueState::All, Some(1))
        .await
        .0
        .unwrap();
    let active = open_issues(&g)
        .into_iter()
        .filter(|n| n["lifecycle"] == "active")
        .count();
    assert_eq!(active, 2);
}

#[tokio::test]
async fn supersedes_unseen_issues_on_a_complete_list() {
    let g = code_graph(&[]).await;
    run(&g, vec![issue(1), issue(2)]).await;
    run(&g, vec![issue(1)]).await;
    let gone = open_issues(&g)
        .into_iter()
        .filter(|n| n["lifecycle"] == "superseded")
        .count();
    assert_eq!(gone, 1);
}

#[tokio::test]
async fn fails_clearly_when_the_repository_node_is_missing() {
    let g = docs_support::graph().await;
    let (result, _) = run_with(&g, vec![issue(1)], IssueState::All, None).await;
    assert!(result.unwrap_err().to_string().contains("cboard sync"));
}

#[tokio::test]
async fn applies_limit_after_sorting_and_dropping_prs() {
    let g = code_graph(&[]).await;
    let list = vec![
        issue(3),
        GithubIssue {
            pull_request: Some(json!({"url": "x"})),
            ..issue(1)
        },
        issue(2),
        issue(4),
    ];
    run_with(&g, list, IssueState::All, Some(2))
        .await
        .0
        .unwrap();
    let titles: Vec<String> = open_issues(&g)
        .iter()
        .map(|n| n["title"].as_str().unwrap().to_string())
        .collect();
    assert_eq!(titles, ["#2 Issue 2", "#3 Issue 3"]);
}

#[tokio::test]
async fn a_null_pull_request_field_is_an_issue() {
    let parsed: GithubIssue = serde_json::from_str(
        r#"{"number":4,"title":"t","state":"open","html_url":"u","pull_request":null,"labels":[{"name":"a"},"b",{}]}"#,
    )
    .unwrap();
    assert!(parsed.pull_request.is_none());
    let g = code_graph(&[]).await;
    run(&g, vec![parsed]).await;
    assert_eq!(
        open_issues(&g)[0]["properties"]["labels"],
        json!(["a", "b"])
    );
}

#[test]
fn parses_owner_and_repo_from_https_and_ssh_remotes() {
    for remote in [
        "https://github.com/acme/widgets.git",
        "git@github.com:acme/widgets",
        "https://github.com/acme/widgets/",
        "https://GitHub.com/acme/widgets.git",
    ] {
        let r = parse_github_remote(remote).unwrap();
        assert_eq!(
            (r.owner.as_str(), r.name.as_str()),
            ("acme", "widgets"),
            "{remote}"
        );
    }
    let err = parse_github_remote("local:/x/.git")
        .unwrap_err()
        .to_string();
    assert_eq!(
        err,
        "The origin remote is not a GitHub repository: local:/x/.git"
    );
    assert_eq!(
        parse_github_remote("").unwrap_err().to_string(),
        "The origin remote is not a GitHub repository: (none)"
    );
}

fn argv(items: &[&str]) -> Vec<String> {
    items.iter().map(|s| s.to_string()).collect()
}

#[test]
fn parses_options() {
    let o = issues_sync_options(&argv(&["--state", "open", "--limit", "5"]))
        .unwrap()
        .options;
    assert_eq!(
        (o.state, o.limit, o.link_code),
        (IssueState::Open, Some(5), true)
    );
    let o = issues_sync_options(&[]).unwrap().options;
    assert_eq!(
        (o.state, o.limit, o.link_code),
        (IssueState::All, None, true)
    );
    let message = |items: &[&str]| issues_sync_options(&argv(items)).unwrap_err().to_string();
    assert!(message(&["--state", "closed"]).contains("all|open"));
    assert!(message(&["--limit", "0"]).contains("limit"));
    assert!(message(&["--limit", "2.5"]).contains("limit"));
    assert!(message(&["--limit", "abc"]).contains("limit"));
    assert!(message(&["--link-code", "maybe"]).contains("on|off"));
    assert!(message(&["--bogus", "x"]).starts_with("Invalid arguments; use [--state all|open]"));
    assert!(message(&["--state"]).starts_with("Invalid arguments"));
    assert!(message(&["--state", "--limit"]).starts_with("Invalid arguments"));
    let parsed = issues_sync_options(&argv(&[
        "--limit",
        "1e1",
        "--link-code",
        "off",
        "--repo",
        "/r",
    ]))
    .unwrap();
    assert_eq!(parsed.options.limit, Some(10));
    assert!(!parsed.options.link_code);
    assert_eq!(parsed.args.get("repo").map(String::as_str), Some("/r"));
    assert_ne!(issues_namespace(REPO), issue_links_namespace(REPO));
    assert!(issue_links_namespace(REPO).starts_with("issue-links:"));
}

// --- adoption of hand-written nodes --------------------------------------------------------------

fn hand(g: &Graph, id: &str, title: &str, extra: impl FnOnce(&mut Value)) -> String {
    let mut n = remote_node(id, "", "default", "open_issue");
    n["title"] = json!(title);
    n["body"] = json!("hand-written");
    n["status"] = json!("open");
    extra(&mut n);
    g.push_node(n);
    id.to_string()
}

fn issue_url(n: u64) -> Value {
    json!({"kind": "url", "ref": format!("https://github.com/acme/widgets/issues/{n}")})
}

#[tokio::test]
async fn revises_a_node_whose_title_carries_the_issue_number_instead_of_creating_one() {
    let g = code_graph(&[]).await;
    hand(&g, "h1", "#1 Hand title", |n| {
        n["provenance"] = json!([{"kind": "url", "ref": "https://github.com/acme/widgets/pull/9"}]);
    });
    run(
        &g,
        vec![GithubIssue {
            state: "closed".into(),
            ..issue(1)
        }],
    )
    .await;
    assert_eq!(open_issues(&g).len(), 1);
    let mine = g.node("h1");
    assert_eq!(mine["title"], "#1 Issue 1");
    assert_eq!(mine["body"], "body 1");
    assert_eq!(mine["status"], "resolved");
    assert_eq!(mine["namespace"], "default");
    assert_eq!(mine["revision"], 2);
    let refs: Vec<&str> = mine["provenance"]
        .as_array()
        .unwrap()
        .iter()
        .map(|p| p["ref"].as_str().unwrap())
        .collect();
    assert_eq!(
        refs,
        [
            "https://github.com/acme/widgets/pull/9",
            "https://github.com/acme/widgets/issues/1"
        ]
    );
    let part: Vec<(Value, Value)> = g
        .active_edges("part_of")
        .into_iter()
        .map(|e| (e["from"].clone(), e["to"].clone()))
        .collect();
    assert_eq!(part, [(json!("h1"), json!("repo-node"))]);
}

/// `submit_contribution` lets an agent leave `clientKey` out, and the server then sends none.
#[tokio::test]
async fn reads_and_adopts_hand_written_nodes_that_have_no_client_key() {
    let g = code_graph(&[]).await;
    let without_key = |n: &mut Value| {
        n.as_object_mut().unwrap().remove("clientKey");
    };
    hand(&g, "h1", "#1 Hand title", without_key);
    hand(&g, "h2", "#10 Different issue", without_key);
    run(&g, vec![issue(1), issue(2)]).await;
    assert_eq!(g.node("h1")["title"], "#1 Issue 1");
    assert_eq!(g.node("h1")["revision"], 2);
    assert_eq!(g.node("h2")["revision"], 1);
    let titles: Vec<Value> = mirrored(&g).iter().map(|n| n["title"].clone()).collect();
    assert_eq!(titles, ["#2 Issue 2"]);
}

#[tokio::test]
async fn matches_on_the_issue_url_when_the_title_has_no_number() {
    let g = code_graph(&[]).await;
    hand(&g, "h1", "Some note", |n| {
        n["provenance"] = json!([issue_url(1)])
    });
    run(&g, vec![issue(1)]).await;
    assert_eq!(open_issues(&g).len(), 1);
    assert_eq!(g.node("h1")["title"], "#1 Issue 1");
}

#[tokio::test]
async fn updates_the_adopted_node_on_the_next_sync_with_no_duplicate_and_no_new_submit_when_unchanged(
) {
    let g = code_graph(&[]).await;
    hand(&g, "h1", "#1 Hand title", |_| {});
    run(&g, vec![issue(1)]).await;
    let before = g.submits();
    assert_eq!(run(&g, vec![issue(1)]).await.contributions, 0);
    assert_eq!(g.submits(), before);
    run(
        &g,
        vec![GithubIssue {
            state: "closed".into(),
            title: "Renamed".into(),
            ..issue(1)
        }],
    )
    .await;
    assert_eq!(open_issues(&g).len(), 1);
    let mine = g.node("h1");
    assert_eq!(
        (mine["status"].as_str(), mine["title"].as_str()),
        (Some("resolved"), Some("#1 Renamed"))
    );
    assert_eq!(g.active_edges("part_of").len(), 1);
}

#[tokio::test]
async fn skips_an_ambiguous_match_with_a_warning_and_leaves_the_nodes_alone() {
    let g = code_graph(&[]).await;
    hand(&g, "h1", "#1 One", |_| {});
    hand(&g, "h2", "#1 Two", |_| {});
    let (result, log) = run_with(&g, vec![issue(1), issue(2)], IssueState::All, None).await;
    result.unwrap();
    assert!(
        log.contains("#1: ambiguous, 2 hand-written open_issue nodes match (h1, h2); skipped"),
        "{log}"
    );
    let (a, b) = (g.node("h1"), g.node("h2"));
    assert_eq!(
        (&a["revision"], &b["revision"], &a["title"], &b["title"]),
        (&json!(1), &json!(1), &json!("#1 One"), &json!("#1 Two"))
    );
    let titles: Vec<String> = mirrored(&g)
        .iter()
        .map(|n| n["title"].as_str().unwrap().to_string())
        .collect();
    assert_eq!(titles, ["#2 Issue 2"]);
}

#[tokio::test]
async fn leaves_non_matching_hand_written_nodes_untouched() {
    let g = code_graph(&[]).await;
    hand(&g, "h1", "#10 Different issue", |_| {});
    hand(&g, "h2", "#11 Not #1", |_| {});
    hand(&g, "h3", "#1 A decision", |n| n["type"] = json!("decision"));
    hand(&g, "h4", "Elsewhere", |n| {
        n["provenance"] = json!([{"kind": "url", "ref": "https://github.com/other/repo/issues/1"}]);
    });
    hand(&g, "h5", "#1 Gone", |n| {
        n["lifecycle"] = json!("superseded")
    });
    run(&g, vec![issue(1)]).await;
    for id in ["h1", "h2", "h3", "h4", "h5"] {
        assert_eq!(g.node(id)["revision"], 1, "{id}");
    }
    let titles: Vec<String> = mirrored(&g)
        .iter()
        .map(|n| n["title"].as_str().unwrap().to_string())
        .collect();
    assert_eq!(titles, ["#1 Issue 1"]);
}

#[tokio::test]
async fn prefers_the_node_it_already_adopted_over_a_later_hand_written_duplicate() {
    let g = code_graph(&[]).await;
    hand(&g, "h1", "#1 One", |_| {});
    run(&g, vec![issue(1)]).await;
    hand(&g, "h2", "#1 Late duplicate", |_| {});
    run(
        &g,
        vec![GithubIssue {
            state: "closed".into(),
            ..issue(1)
        }],
    )
    .await;
    assert_eq!(g.node("h1")["status"], "resolved");
    assert_eq!(g.node("h2")["revision"], 1);
}

#[tokio::test]
async fn leaves_a_node_another_repositorys_mirror_took_over() {
    let g = code_graph(&[]).await;
    hand(&g, "h1", "#1 One", |n| {
        n["properties"] = json!({"issueMirror": "issues:other:#1"})
    });
    run(&g, vec![issue(1)]).await;
    assert_eq!(g.node("h1")["revision"], 1);
    assert_eq!(mirrored(&g).len(), 1);
}

#[tokio::test]
async fn keeps_hand_written_properties_overwritten_only_by_the_mirrors_own() {
    let g = code_graph(&[]).await;
    hand(&g, "h1", "#1 One", |n| {
        n["properties"] = json!({"owner": "me", "url": "old", "bodyTruncated": true})
    });
    run(&g, vec![issue(1)]).await;
    let props = &g.node("h1")["properties"];
    assert_eq!(props["owner"], "me");
    assert_eq!(props["url"], "https://github.com/acme/widgets/issues/1");
    assert_eq!(props["labels"], json!(["bug", "triage"]));
    assert!(props.get("bodyTruncated").is_none());
    assert_eq!(
        props["issueMirror"],
        format!("{}:#1", issues_namespace(REPO)).as_str()
    );
    let before = g.submits();
    assert_eq!(run(&g, vec![issue(1)]).await.contributions, 0);
    assert_eq!(g.submits(), before);
}

#[tokio::test]
async fn skips_adopting_an_issue_whose_mirror_key_has_an_inactive_head_with_a_warning() {
    let g = code_graph(&[]).await;
    let ns = issues_namespace(REPO);
    hand(&g, "h1", "#1 One", |_| {});
    hand(&g, "old", "#1 Issue 1", |n| {
        n["namespace"] = json!(ns);
        n["clientKey"] = json!(format!("{ns}:#1"));
        n["lifecycle"] = json!("superseded");
    });
    let (result, log) = run_with(&g, vec![issue(1)], IssueState::All, None).await;
    result.unwrap();
    assert!(
        log.contains("#1: the mirror's earlier node for this issue is inactive (superseded or withdrawn); not adopting h1, skipped"),
        "{log}"
    );
    assert_eq!(g.node("h1")["revision"], 1);
}

#[tokio::test]
async fn lets_the_title_prefix_win_over_a_foreign_issue_url() {
    let g = code_graph(&[]).await;
    hand(&g, "h1", "#1 One", |n| {
        n["provenance"] = json!([{"kind": "url", "ref": "https://github.com/other/repo/issues/9"}]);
    });
    run(&g, vec![issue(1)]).await;
    assert_eq!(g.node("h1")["revision"], 2);
}

#[tokio::test]
async fn never_supersedes_an_adopted_node_when_its_issue_is_not_in_a_complete_list() {
    let g = code_graph(&[]).await;
    hand(&g, "h1", "#1 One", |_| {});
    run(&g, vec![issue(1)]).await;
    run(&g, vec![issue(2)]).await;
    assert_eq!(g.node("h1")["lifecycle"], "active");
}

#[tokio::test]
async fn a_foreign_issue_url_alone_matches_nothing() {
    let g = code_graph(&[]).await;
    hand(&g, "h1", "Elsewhere", |n| {
        n["provenance"] = json!([
            {"kind": "url", "ref": "https://github.com/acme/widgets/issues/1"},
            {"kind": "url", "ref": "https://github.com/other/repo/issues/1"}
        ]);
    });
    run(&g, vec![issue(1)]).await;
    assert_eq!(g.node("h1")["revision"], 1);
}
