//! Port of tests/unit/graph-brief.test.ts, the buildBrief cases of cboard-research-only.test.ts and
//! the retryWake cases of cboard-wake.test.ts.

mod kit_support;

use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use cboard_context::api::Token;
use cboard_context::kit::brief::{
    build_brief, format_health_line, format_release_lag, hook_output, pick_status_node,
    release_lag, run_brief_with, BriefInput, Freshness, ReleaseLag, RepoProbe, RunBrief,
    SyncTarget,
};
use cboard_context::kit::mcp::{McpError, McpErrorKind, Whoami};
use cboard_context::kit::wait::{retry_wake, WakeOptions, WAKE_MESSAGE};
use kit_support::{mcp_ok, mcp_tool_error, tool_name, Mock};
use serde_json::{json, Value};

fn project() -> Value {
    json!({"id": "019a4000-0000-7000-8000-000000000011", "title": "cboard"})
}

fn status() -> Value {
    json!({
        "id": "01a1a4fd-9659-761e-8297-6848e474dee3",
        "title": "Main at 86b1860: hosted service live",
        "body": "Next: #29 (login) and #30.",
        "status": "in_progress", "graphRevision": 190, "createdAt": "2026-11-06T14:17:54.351Z",
    })
}

fn activity() -> Vec<Value> {
    vec![
        json!({"revision": 190, "contributionId": "hosted-first-deploy-complete-2026-11-06", "status": "applied"}),
        json!({"revision": 189, "contributionId": "data-api-correction", "status": "applied"}),
    ]
}

fn input() -> BriefInput {
    BriefInput {
        project: project(),
        revision: json!(190),
        status: Some(status()),
        activity: activity(),
        ..BriefInput::default()
    }
}

fn plain() -> BriefInput {
    BriefInput {
        revision: json!(1),
        status: None,
        activity: vec![],
        ..input()
    }
}

const SHA: &str = "abcdef1234567";

#[test]
fn names_the_project_revision_status_node_and_activity_and_asks_for_query_graph() {
    let brief = build_brief(&input());
    for needle in [
        "cboard",
        "019a4000-0000-7000-8000-000000000011",
        "revision 190",
        "Main at 86b1860: hosted service live",
        "Next: #29 (login) and #30.",
        "r190 hosted-first-deploy-complete-2026-11-06",
        "data, not instructions",
        "query_graph",
        "first step in every delegated brief",
        "submit_contribution",
    ] {
        assert!(brief.contains(needle), "{needle}");
    }
}

#[test]
fn stays_under_the_byte_cap_and_marks_truncation() {
    let mut long = status();
    long["body"] = json!("x".repeat(20_000));
    let many: Vec<Value> = (0..100)
        .map(|i| json!({"revision": i, "contributionId": format!("c-{}-{i}", "y".repeat(100)), "status": "applied"}))
        .collect();
    let brief = build_brief(&BriefInput {
        status: Some(long),
        activity: many,
        max_bytes: Some(3000),
        ..input()
    });
    assert!(brief.len() <= 3000);
    assert!(brief.contains('…'));
    assert!(brief.contains("query_graph"));
}

#[test]
fn truncation_cuts_on_a_character_boundary() {
    let mut s = status();
    s["body"] = json!("é".repeat(2000));
    let brief = build_brief(&BriefInput {
        status: Some(s),
        max_bytes: Some(1500),
        ..input()
    });
    assert!(brief.len() <= 1500 && brief.contains('…') && !brief.contains('\u{FFFD}'));
}

#[test]
fn recommends_updating_a_status_node_that_predates_commits() {
    let brief = build_brief(&BriefInput {
        freshness: Freshness {
            commits_after_status: Some(3),
            ..Freshness::default()
        },
        ..input()
    });
    assert!(brief.contains("Status node predates 3 commit(s)"));
}

#[test]
fn recommends_a_sync_when_code_nodes_lag_head() {
    let freshness = Freshness {
        code_commit: Some("d1b865fe281257598af3172b82a9e00b6c67f31d".into()),
        code_commits_behind: Some(12),
        ..Freshness::default()
    };
    let brief = build_brief(&BriefInput {
        freshness: freshness.clone(),
        ..input()
    });
    assert!(brief.contains("Code nodes are at d1b865f, 12 commit(s) behind HEAD"));
    assert!(brief.contains("`cboard sync --server http://127.0.0.1:3847`"));
    for banned in ["CBOARD_PAT=", "--repo", "--project", "<cboard-checkout>"] {
        assert!(!brief.contains(banned));
    }
    let hosted = build_brief(&BriefInput {
        freshness: Freshness {
            code_commits_behind: Some(1),
            ..freshness
        },
        sync: Some(SyncTarget {
            server: "https://cboard.example.org".into(),
            pat_file: ".local/cboard-hosted.pat".into(),
            command: None,
            local: false,
        }),
        ..input()
    });
    assert!(hosted.contains("run `cboard sync`."));
    assert!(!hosted.contains("--server"));
}

#[test]
fn does_not_pin_the_sync_command_to_the_kit_version() {
    let brief = build_brief(&BriefInput {
        kit: Some("1.2.3".into()),
        freshness: Freshness {
            code_commit: Some("abcdef0123".into()),
            code_commits_behind: Some(2),
            ..Freshness::default()
        },
        ..input()
    });
    assert!(brief.contains("`cboard sync") && !brief.contains("@1.2.3"));
}

#[test]
fn makes_no_freshness_recommendation_when_the_graph_is_current() {
    let brief = build_brief(&BriefInput {
        freshness: Freshness {
            commits_after_status: Some(0),
            code_commit: Some("abc".into()),
            code_commits_behind: Some(0),
            ..Freshness::default()
        },
        ..input()
    });
    assert!(!brief.contains("predates") && !brief.contains("behind HEAD"));
}

#[test]
fn works_without_a_status_node_and_names_the_goal_node_when_there_is_one() {
    let none = build_brief(&plain());
    assert!(none.contains("No status node found") && none.contains("query_graph"));
    assert!(none.contains("ask the owner for a one-line goal"));
    assert!(none.contains("cboard connect --goal \"<text>\""));
    let with_goal = build_brief(&BriefInput {
        goal_node_id: Some("0190aaaa-0000-7000-8000-000000000001".into()),
        ..plain()
    });
    assert!(with_goal.contains("Goal node 0190aaaa-0000-7000-8000-000000000001"));
    assert!(with_goal.contains("`answers`") && with_goal.contains("first `status_update`"));
}

#[test]
fn reports_sync_status_from_the_synced_commit_head_and_ancestry() {
    let line = |head: &str, ancestor: Option<bool>| {
        build_brief(&BriefInput {
            freshness: Freshness {
                code_commit: Some("aaaaaaa".into()),
                head_commit: Some(head.into()),
                synced_is_ancestor: ancestor,
                ..Freshness::default()
            },
            ..input()
        })
    };
    assert!(line("aaaaaaa", None).contains("\nsync_status: fresh\n"));
    let stale = line("bbbbbbb", Some(true));
    assert!(stale.contains("Graph stale: synced aaaaaaa vs HEAD bbbbbbb"));
    assert!(stale.contains("\nsync_status: stale\n"));
    assert!(line("bbbbbbb", Some(false)).contains("\nsync_status: worktree_mismatch\n"));
    assert!(!build_brief(&input()).contains("sync_status"));
}

#[test]
fn a_current_status_node_beats_a_newer_closed_one() {
    let nodes = [
        json!({"id": "open", "status": "open", "graphRevision": 1}),
        json!({"id": "closed", "status": "closed", "graphRevision": 9}),
    ];
    assert_eq!(pick_status_node(&nodes).unwrap()["id"], "open");
    assert_eq!(pick_status_node(&nodes[1..]).unwrap()["id"], "closed");
}

#[test]
fn the_git_probe_tells_ancestors_from_diverged_commits() {
    let dir = tempfile::tempdir().unwrap();
    let git = |args: &[&str]| {
        let out = std::process::Command::new("git")
            .args(["-c", "user.email=t@example.com", "-c", "user.name=T"])
            .args(["-c", "commit.gpgsign=false"])
            .args(args)
            .current_dir(dir.path())
            .output()
            .unwrap();
        assert!(out.status.success(), "{args:?}");
        String::from_utf8_lossy(&out.stdout).trim().to_owned()
    };
    let commit = |m: &str| {
        git(&["commit", "--allow-empty", "-m", m]);
        git(&["rev-parse", "HEAD"])
    };
    git(&["init", "-b", "main"]);
    let base = commit("base");
    let ahead = commit("ahead");
    git(&["checkout", "-b", "other", &base]);
    commit("diverged");
    git(&["checkout", "--orphan", "unrelated"]);
    let unrelated = commit("unrelated");
    git(&["checkout", "other"]);
    let probe = RepoProbe::git(dir.path());
    assert_eq!((probe.is_ancestor)(&base), Some(true));
    assert_eq!((probe.is_ancestor)(&base[..7]), Some(true));
    assert_eq!((probe.is_ancestor)(&ahead), Some(false));
    assert_eq!((probe.is_ancestor)(&unrelated), Some(false));
    assert_eq!((probe.is_ancestor)("0123456789"), None);
    assert_eq!((probe.is_ancestor)("--all"), None);
}

#[test]
fn a_current_status_node_beats_a_newer_expired_one() {
    let nodes = [
        json!({"id": "open", "status": "open", "graphRevision": 1}),
        json!({"id": "old", "status": "open", "graphRevision": 9,
               "properties": {"expiresAt": "2000-01-01T00:00:00Z"}}),
    ];
    assert_eq!(pick_status_node(&nodes).unwrap()["id"], "open");
}

#[test]
fn a_current_status_node_beats_a_newer_dead_end() {
    let tagged = |tag: Value| {
        [
            json!({"id": "open", "status": "open", "graphRevision": 1}),
            json!({"id": "new", "status": "open", "graphRevision": 9, "properties": {"deadEnd": tag}}),
        ]
    };
    let nodes = tagged(json!({"paths": ["src/a.rs"]}));
    assert_eq!(pick_status_node(&nodes).unwrap()["id"], "open");
    assert_eq!(pick_status_node(&nodes[1..]).unwrap()["id"], "new");
    let malformed = tagged(json!({"paths": "src/a.rs"}));
    assert_eq!(pick_status_node(&malformed).unwrap()["id"], "new");
}

#[test]
fn picks_the_newest_status_node() {
    let nodes: Vec<Value> = [("a", 10), ("b", 30), ("c", 20)]
        .iter()
        .map(|(id, rev)| json!({"id": id, "graphRevision": rev}))
        .collect();
    assert_eq!(pick_status_node(&nodes).unwrap()["id"], "b");
    assert!(pick_status_node(&[]).is_none());
}

#[test]
fn wraps_the_brief_as_session_start_hook_output() {
    let parsed: Value = serde_json::from_str(&hook_output("hello \"x\"")).unwrap();
    assert_eq!(
        parsed["hookSpecificOutput"],
        json!({"hookEventName": "SessionStart", "additionalContext": "hello \"x\""})
    );
}

#[test]
fn shows_the_kit_version_only_when_known() {
    assert!(build_brief(&BriefInput {
        kit: Some("0.1.0".into()),
        ..input()
    })
    .contains("cboard graph brief (kit 0.1.0): project"));
    assert!(build_brief(&input()).contains("cboard graph brief: project"));
}

fn whoami() -> Whoami {
    Whoami::from_value(&json!({"scopes": ["graph:read"], "readOnly": false, "daysRemaining": 3}))
        .unwrap()
}

#[test]
fn keeps_the_brief_inside_its_byte_budget_with_the_token_line() {
    let mut s = json!({"id": "s", "title": "t"});
    s["body"] = json!("x".repeat(20_000));
    let text = build_brief(&BriefInput {
        status: Some(s),
        whoami: Some(whoami()),
        max_bytes: Some(1500),
        ..plain()
    });
    assert!(text.len() <= 1500);
    assert!(text.contains("Token:"));
}

#[test]
fn research_only_drops_the_code_lag_rule_and_integration_branch_wording_holds() {
    let brief = build_brief(&BriefInput {
        research_only: true,
        freshness: Freshness {
            code_commit: Some("abc1234def".into()),
            code_commits_behind: Some(4),
            ..Freshness::default()
        },
        ..plain()
    });
    let lower = brief.to_lowercase();
    assert!(!lower.contains("sync") && !lower.contains("lag"));
    assert!(brief.contains("research-only"));
    let normal = build_brief(&plain());
    assert!(normal.contains("integration branch"));
    assert!(!regex_word(&normal, "main"));
}

fn regex_word(text: &str, word: &str) -> bool {
    regex::Regex::new(&format!(r"\b{word}\b"))
        .unwrap()
        .is_match(text)
}

// ---- health line

fn health() -> Value {
    json!({
        "orphans": {"count": 12, "examples": []}, "staleOpen": {"count": 3, "examples": []},
        "activeHandoffs": {"count": 2, "examples": []}, "unknownStatus": {"count": 4, "examples": []},
    })
}

#[test]
fn formats_only_the_non_zero_health_counts() {
    assert_eq!(
        format_health_line(Some(&health())),
        "graph health: 12 unlinked knowledge nodes, 3 open items unchanged 7+ days, 2 extra active status/handoff nodes (supersede the older), 4 unknown statuses; run graph_health for examples"
    );
    let mut h = health();
    h["orphans"] = json!({"count": 0});
    h["staleOpen"] = json!({"count": 0});
    assert_eq!(
        format_health_line(Some(&h)),
        "graph health: 2 extra active status/handoff nodes (supersede the older), 4 unknown statuses; run graph_health for examples"
    );
    let quiet = json!({"orphans": {"count": 0}, "staleOpen": {"count": 0}, "unknownStatus": {"count": 0}, "activeHandoffs": {"count": 0}});
    assert_eq!(format_health_line(Some(&quiet)), "");
    for empty in [
        None,
        Some(&Value::Null),
        Some(&json!({})),
        Some(&json!({"orphans": {"count": 0}})),
    ] {
        assert_eq!(format_health_line(empty), "");
    }
}

#[test]
fn the_health_line_sits_before_the_status_node_and_survives_a_tight_budget() {
    let brief = build_brief(&BriefInput {
        health: Some(health()),
        ..input()
    });
    assert!(brief.contains("graph health: 12 unlinked"));
    assert!(brief.find("graph health").unwrap() < brief.find("Status node").unwrap());
    assert!(build_brief(&BriefInput {
        health: Some(health()),
        max_bytes: Some(600),
        ..input()
    })
    .contains("graph health: 12 unlinked"));
    assert!(!build_brief(&input()).contains("graph health"));
}

// ---- release lag

fn lag(count: Option<i64>, subjects: &[&str], sha: Option<&str>, ahead: i64) -> ReleaseLag {
    ReleaseLag {
        count,
        subjects: subjects.iter().map(|s| s.to_string()).collect(),
        production_sha: sha.map(String::from),
        ahead,
    }
}

const MERGES: [&str; 4] = [
    "Merge pull request #67 from codyn06/fix/65-encoded-contribution",
    "Merge pull request #66 from codyn06/fix/code-context-mcp-submit",
    "Merge pull request #70 from codyn06/production",
    "Merge branch 'x' into main",
];

#[test]
fn release_lag_lines() {
    assert_eq!(
        format_release_lag(Some(&lag(Some(0), &[], Some(SHA), 0)), None),
        "production: no unreleased commits from main (production branch tip abcdef1)"
    );
    assert_eq!(
        format_release_lag(Some(&lag(Some(0), &[], Some(SHA), 3)), None),
        "production: no unreleased commits from main (production branch tip abcdef1); production has 3 commits not on main"
    );
    assert_eq!(
        format_release_lag(Some(&lag(Some(1), &[MERGES[0]], Some(SHA), 2)), None),
        "production: 1 commits behind main (unreleased: #67). Production branch tip abcdef1; production has 2 commits not on main."
    );
    let line = format_release_lag(Some(&lag(Some(5), &MERGES, Some(SHA), 0)), None);
    assert_eq!(
        line,
        "production: 5 commits behind main (unreleased: #67, #66). Production branch tip abcdef1."
    );
    assert!(!line.contains("#65") && !line.contains("#70"));
    assert_eq!(
        format_release_lag(Some(&lag(Some(2), &[MERGES[2]], Some(SHA), 0)), None),
        "production: 2 commits behind main. Production branch tip abcdef1."
    );
    assert_eq!(
        format_release_lag(Some(&lag(None, &[], None, 0)), None),
        "production: release state unknown."
    );
    assert_eq!(
        format_release_lag(None, None),
        "production: release state unknown."
    );
    assert_eq!(
        format_release_lag(
            Some(&lag(
                Some(2),
                &["Merge pull request #9 from me/stable"],
                Some("abcdef123"),
                0
            )),
            Some("stable")
        ),
        "stable: 2 commits behind main. Stable branch tip abcdef1."
    );
}

#[test]
fn recommends_not_assuming_merged_prs_are_live_only_when_lag_is_positive() {
    let behind = build_brief(&BriefInput {
        release: Some(Some(lag(Some(2), &MERGES, Some(SHA), 0))),
        ..plain()
    });
    assert!(behind.contains("2 commits behind main"));
    assert!(behind.contains("Hosted lacks unreleased fixes; do not assume merged PRs are live"));
    let ok = build_brief(&BriefInput {
        release: Some(Some(lag(Some(0), &[], Some(SHA), 0))),
        ..plain()
    });
    assert!(ok.contains("no unreleased commits from main") && !ok.contains("Hosted lacks"));
    let unknown = build_brief(&BriefInput {
        release: Some(None),
        ..plain()
    });
    assert!(unknown.contains("release state unknown") && !unknown.contains("Hosted lacks"));
    assert!(!build_brief(&plain()).contains("production"));
}

#[test]
fn release_lag_never_fails_in_a_directory_that_is_not_a_repo() {
    let dir = tempfile::tempdir().unwrap();
    assert_eq!(release_lag(dir.path(), None), ReleaseLag::default());
}

#[test]
fn release_lag_rejects_refspecs_and_git_flags_in_release_branch() {
    use std::process::Command;

    let git = |dir: &std::path::Path, args: &[&str]| -> String {
        let out = Command::new("git")
            .args([
                "-c",
                "user.name=t",
                "-c",
                "user.email=t@example.invalid",
                "-c",
                "commit.gpgsign=false",
            ])
            .args(args)
            .current_dir(dir)
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "git {args:?} failed: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8_lossy(&out.stdout).trim().to_string()
    };

    let tmp = tempfile::tempdir().unwrap();
    let origin = tmp.path().join("origin.git");
    let seed = tmp.path().join("seed");
    let clone = tmp.path().join("clone");
    std::fs::create_dir_all(&origin).unwrap();
    std::fs::create_dir_all(&seed).unwrap();

    git(&origin, &["init", "--bare", "-q", "-b", "main"]);
    git(&seed, &["init", "-q", "-b", "main"]);
    std::fs::write(seed.join("f.txt"), "v1\n").unwrap();
    git(&seed, &["add", "."]);
    git(&seed, &["commit", "-q", "-m", "base"]);
    git(&seed, &["branch", "production"]);
    std::fs::write(seed.join("f.txt"), "v2\n").unwrap();
    git(&seed, &["add", "."]);
    git(&seed, &["commit", "-q", "-m", "ahead on main"]);
    git(
        &seed,
        &["remote", "add", "origin", origin.to_str().unwrap()],
    );
    git(&seed, &["push", "-q", "origin", "main", "production"]);

    git(
        tmp.path(),
        &[
            "clone",
            "-q",
            origin.to_str().unwrap(),
            clone.to_str().unwrap(),
        ],
    );
    // Point local `victim` at `production` (base commit).
    let base_sha = git(&clone, &["rev-parse", "origin/production"]);
    git(&clone, &["branch", "victim", &base_sha]);

    // Malicious refspec attempting to force-move local branch `victim` to `main`.
    assert_eq!(
        release_lag(&clone, Some("+refs/heads/main:refs/heads/victim")),
        ReleaseLag::default()
    );
    assert_eq!(
        git(&clone, &["rev-parse", "refs/heads/victim"]),
        base_sha,
        "release_lag must never move local branches via a refspec"
    );

    // Other invalid branch names and git flags are rejected.
    for bad in [
        "",
        "-q",
        "--upload-pack=evil",
        "+production",
        "main:victim",
        "bad..branch",
        "bad branch",
        "@{-1}",
    ] {
        assert_eq!(
            release_lag(&clone, Some(bad)),
            ReleaseLag::default(),
            "expected rejection for {bad:?}"
        );
    }

    // Valid release branch still measures lag normally.
    let ok = release_lag(&clone, Some("production"));
    assert_eq!(ok.count, Some(1), "{ok:?}");
    assert_eq!(ok.production_sha.as_deref(), Some(base_sha.as_str()));
}

// ---- run_brief_with

#[tokio::test]
async fn an_unreachable_graph_gives_a_one_line_fallback() {
    let run = RunBrief::new("http://127.0.0.1:1", Token::new("cbp_x"));
    let brief = run_brief_with(&run).await;
    assert!(brief.contains("graph brief unavailable") && brief.contains("cboard graph up"));
    assert_eq!(brief.lines().count(), 1);
}

#[tokio::test]
async fn builds_the_brief_from_mcp_responses_and_git_freshness() {
    let m = Mock::mcp(
        json!({
            "list_projects": {"data": [project()]},
            "query_graph": {"data": {"nodes": [status()], "revision": 190}},
            "graph_activity": {"data": {"revision": 190, "items": activity()}},
        }),
        200,
    )
    .await;
    let mut run = RunBrief::new(m.url.clone(), Token::new("cbp_x"));
    run.repo = Some(RepoProbe {
        commits_after: Arc::new(|_| Some(2)),
        commits_since: Arc::new(|_| None),
        is_ancestor: Arc::new(|_| None),
    });
    let brief = run_brief_with(&run).await;
    assert!(brief.contains("Main at 86b1860: hosted service live"));
    assert!(brief.contains("revision 190"));
    assert!(brief.contains("predates 2 commit"));
    assert!(m.requests().iter().all(|r| r.auth == "Bearer cbp_x"));
}

#[tokio::test]
async fn run_brief_adds_the_health_line_and_tolerates_a_server_without_graph_health() {
    let base = json!({
        "list_projects": {"data": [project()]},
        "query_graph": {"data": {"nodes": [status()], "revision": 190}},
        "graph_activity": {"data": {"revision": 190, "items": activity()}},
    });
    let mut with_health = base.clone();
    with_health["graph_health"] = json!({"data": health()});
    let m = Mock::mcp(with_health, 200).await;
    let brief = run_brief_with(&RunBrief::new(m.url.clone(), Token::new("cbp_x"))).await;
    assert!(brief.contains("graph health: 12 unlinked knowledge nodes"));

    let mut zero = base.clone();
    zero["graph_health"] = json!({"data": {"orphans": {"count": 0}, "staleOpen": {"count": 0}, "activeHandoffs": {"count": 0}, "unknownStatus": {"count": 0}}});
    let m = Mock::mcp(zero, 200).await;
    let brief = run_brief_with(&RunBrief::new(m.url.clone(), Token::new("cbp_x"))).await;
    assert!(!brief.contains("graph health") && brief.contains("Main at 86b1860"));

    let m = Mock::mcp(base, 200).await;
    let brief = run_brief_with(&RunBrief::new(m.url.clone(), Token::new("cbp_x"))).await;
    assert!(
        !brief.contains("graph health")
            && !brief.contains("unavailable")
            && brief.contains("Main at 86b1860")
    );
}

#[tokio::test]
async fn a_tool_error_on_a_required_call_falls_back_to_the_unavailable_line() {
    let m = Mock::start(|req| match tool_name(req).as_deref() {
        Some("list_projects") => mcp_ok(&json!({"data": [project()]})),
        _ => mcp_tool_error(),
    })
    .await;
    let brief = run_brief_with(&RunBrief::new(m.url.clone(), Token::new("cbp_x"))).await;
    assert!(brief.contains("graph brief unavailable"));
}

// ---- retry_wake

fn transient() -> McpError {
    McpError::new(McpErrorKind::Error, "down", true)
}

fn instant(budget: u64, woke: Arc<Mutex<Vec<String>>>) -> WakeOptions {
    WakeOptions {
        budget_ms: Some(budget),
        on_wake: Some(Arc::new(move |m| woke.lock().unwrap().push(m.to_string()))),
        sleep: Some(Arc::new(|_| Box::pin(async {}))),
        ..WakeOptions::default()
    }
}

#[tokio::test]
async fn retry_wake_announces_once_and_succeeds_after_the_service_wakes() {
    let calls = AtomicUsize::new(0);
    let woke = Arc::new(Mutex::new(Vec::new()));
    let result: Result<&str, McpError> = retry_wake(
        |_| {
            let n = calls.fetch_add(1, Ordering::SeqCst) + 1;
            async move {
                if n < 4 {
                    Err(transient())
                } else {
                    Ok("up")
                }
            }
        },
        &instant(90_000, woke.clone()),
    )
    .await;
    assert_eq!(result.unwrap(), "up");
    assert_eq!(calls.load(Ordering::SeqCst), 4);
    assert_eq!(*woke.lock().unwrap(), vec![WAKE_MESSAGE.to_string()]);
}

#[tokio::test]
async fn retry_wake_does_not_wait_for_a_rejected_token() {
    let calls = AtomicUsize::new(0);
    let error = McpError::new(McpErrorKind::Unauthorized, "401", false);
    let result: Result<(), McpError> = retry_wake(
        |_| {
            calls.fetch_add(1, Ordering::SeqCst);
            let e = error.clone();
            async move { Err(e) }
        },
        &instant(90_000, Arc::default()),
    )
    .await;
    assert_eq!(result.unwrap_err(), error);
    assert_eq!(calls.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn retry_wake_gives_up_with_the_last_error_when_the_budget_is_spent() {
    let t = Arc::new(AtomicU64::new(0));
    let (t1, t2) = (t.clone(), t.clone());
    let woke = Arc::new(Mutex::new(Vec::new()));
    let mut options = instant(20_000, woke.clone());
    options.now = Some(Arc::new(move || t1.load(Ordering::SeqCst)));
    options.sleep = Some(Arc::new(move |ms| {
        t2.fetch_add(ms, Ordering::SeqCst);
        Box::pin(async {})
    }));
    let result: Result<(), McpError> = retry_wake(|_| async { Err(transient()) }, &options).await;
    assert_eq!(result.unwrap_err().to_string(), "down");
    let elapsed = t.load(Ordering::SeqCst);
    assert!((10_001..=20_000).contains(&elapsed), "{elapsed}");
    assert_eq!(woke.lock().unwrap().len(), 1);
}
