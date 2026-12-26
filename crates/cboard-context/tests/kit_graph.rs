//! Port of the check/brief/whoami/reference/research-only/wake/drift cases of
//! tests/unit/cboard-kit.test.ts, cboard-kit-drift.test.ts, cboard-references.test.ts,
//! cboard-research-only.test.ts and cboard-wake.test.ts, against a local axum mock.

mod kit_support;

use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use cboard_context::kit::brief::{brief_for_root, hook_output, BriefForRoot};
use cboard_context::kit::check::{connect_check, CheckOptions};
use cboard_context::kit::drift::{is_older, latest_version};
use cboard_context::kit::wait::{WakeOptions, WAKE_MESSAGE};
use kit_support::{
    env, folder, mcp_ok, mcp_tool_error, repo, tool_name, write, Mock, Resp, PROJECT,
};
use serde_json::{json, Value};

const REF_A: &str = "aaaaaaaa-2222-7333-8444-555555555555";
const REF_B: &str = "bbbbbbbb-2222-7333-8444-555555555555";

/// The token-based (hosted) probe, driven through a loopback mock.
fn hosted() -> CheckOptions {
    CheckOptions {
        hosted_probe: true,
        ..CheckOptions::default()
    }
}

fn config(server: &str) -> Value {
    json!({"server": server, "projectId": PROJECT})
}

fn pat() -> impl Fn(&str) -> Option<String> + Sync {
    env(&[("CBOARD_PAT", "t")])
}

fn instant_wake(budget: u64) -> WakeOptions {
    WakeOptions {
        budget_ms: Some(budget),
        on_wake: Some(Arc::new(|_| {})),
        sleep: Some(Arc::new(|_| Box::pin(async {}))),
        ..WakeOptions::default()
    }
}

#[test]
fn only_the_cli_options_turn_the_release_drift_check_on() {
    let e = env(&[]);
    let dir = std::path::Path::new(".");
    assert_eq!(BriefForRoot::new(dir, &e).version, None);
    assert_eq!(
        BriefForRoot::cli(dir, &e).version.as_deref(),
        Some(env!("CARGO_PKG_VERSION"))
    );
}

async fn brief_of(dir: &std::path::Path, pairs: &[(&str, &str)]) -> String {
    let e = env(pairs);
    let mut options = BriefForRoot::new(dir, &e);
    options.wait_local = false;
    options.hosted_probe = true; // the mock speaks the hosted protocol (token, list_projects)
    brief_for_root(options).await
}

fn listed() -> Value {
    json!({"list_projects": {"data": [{"id": PROJECT, "title": "p"}]}})
}

fn brief_tools(extra: Value) -> Value {
    let mut tools = json!({
        "list_projects": {"data": [{"id": "other", "title": "Other project"}, {"id": PROJECT, "title": "Connected project"}]},
        "query_graph": {"data": {"nodes": [], "revision": 1}},
        "graph_activity": {"data": {"revision": 1, "items": []}},
    });
    for (k, v) in extra.as_object().unwrap() {
        tools[k] = v.clone();
    }
    tools
}

// ---- connection check

#[tokio::test]
async fn check_reports_connected_rejected_missing_and_not_visible() {
    let ok = Mock::mcp(listed(), 200).await;
    let dir = repo(Some(config(&ok.url)));
    let r = connect_check(&pat(), dir.path(), &hosted()).await;
    assert_eq!(
        (r.code, r.message.as_str()),
        (0, format!("CONNECTED ({}/mcp)", ok.url).as_str())
    );

    let rejected = Mock::mcp(json!({}), 401).await;
    let dir = repo(Some(config(&rejected.url)));
    let bad = connect_check(&pat(), dir.path(), &hosted()).await;
    assert_eq!(bad.code, 1);
    assert!(bad.message.contains("token rejected"));
    assert!(bad.message.contains("cboard connect"));
    assert!(!bad.message.contains("Bearer"));

    let none = connect_check(&env(&[]), dir.path(), &hosted()).await;
    assert!(none.message.contains("token missing"));

    let other = Mock::mcp(
        json!({"list_projects": {"data": [{"id": "other", "title": "o"}]}}),
        200,
    )
    .await;
    let dir = repo(Some(config(&other.url)));
    let hidden = connect_check(&pat(), dir.path(), &hosted()).await;
    assert_eq!(hidden.code, 1);
    assert!(hidden
        .message
        .contains(&format!("project {PROJECT} is not visible")));
    assert!(hidden.message.contains("project not found or deleted"));
}

#[tokio::test]
async fn check_marks_an_archived_project_read_only() {
    let m = Mock::mcp(
        json!({"list_projects": {"data": [{"id": PROJECT, "title": "p", "archived": true}]}}),
        200,
    )
    .await;
    let dir = repo(Some(config(&m.url)));
    let r = connect_check(&pat(), dir.path(), &hosted()).await;
    assert_eq!(r.code, 0);
    assert!(r.message.contains("CONNECTED (archived, read-only)"));
}

#[tokio::test]
async fn check_makes_no_request_for_an_untrusted_server() {
    let m = Mock::mcp(listed(), 200).await;
    let evil = repo(Some(config("https://evil.example")));
    let r = connect_check(
        &env(&[("CBOARD_PAT", "secret-token")]),
        evil.path(),
        &hosted(),
    )
    .await;
    assert_eq!(r.code, 1);
    assert!(!r.message.contains("secret-token"));
    assert!(m.calls().is_empty());
    let brief = brief_of(evil.path(), &[("CBOARD_PAT", "secret-token")]).await;
    assert!(brief.contains("CBOARD_TRUSTED_SERVERS"));
    assert!(m.calls().is_empty());
}

fn me(over: Value) -> Value {
    let mut base = json!({
        "project": {"id": PROJECT, "title": "p"}, "role": "owner",
        "scopes": ["graph:read", "graph:contribute"], "expiresAt": "2027-01-01T00:00:00.000Z",
        "daysRemaining": 50, "readOnly": false,
    });
    for (k, v) in over.as_object().unwrap() {
        base[k] = v.clone();
    }
    base
}

async fn check_with(tools: Value) -> (String, String) {
    let m = Mock::mcp(tools, 200).await;
    let dir = repo(Some(config(&m.url)));
    let r = connect_check(&pat(), dir.path(), &hosted()).await;
    (r.message, m.url.clone())
}

async fn brief_with(extra: Value) -> String {
    let mut tools =
        brief_tools(json!({"list_projects": {"data": [{"id": PROJECT, "title": "p"}]}}));
    for (k, v) in extra.as_object().unwrap() {
        tools[k] = v.clone();
    }
    let m = Mock::mcp(tools, 200).await;
    let dir = repo(Some(config(&m.url)));
    brief_of(dir.path(), &[("CBOARD_PAT", "t")]).await
}

#[tokio::test]
async fn whoami_write_token_is_plain_connected_and_the_brief_states_scopes() {
    let mut tools = listed();
    tools["whoami"] = me(json!({}));
    let (message, url) = check_with(tools.clone()).await;
    assert_eq!(message, format!("CONNECTED ({url}/mcp)"));
    let text = brief_with(json!({"whoami": me(json!({}))})).await;
    assert!(
        text.contains("Token: graph:read, graph:contribute; expires 2027-01-01, 50 days left."),
        "{text}"
    );
    assert!(text.contains("submit_contribution"));
    assert!(!text.contains("read-only"));
}

#[tokio::test]
async fn whoami_read_only_token_says_so() {
    let mut tools = listed();
    tools["whoami"] = me(json!({"scopes": ["graph:read"], "readOnly": true}));
    let (message, _) = check_with(tools).await;
    assert!(message.contains("CONNECTED (read-only): you can query, not contribute"));
    let text =
        brief_with(json!({"whoami": me(json!({"scopes": ["graph:read"], "readOnly": true}))}))
            .await;
    assert!(text.contains("read-only: query the graph and report findings"));
    assert!(text.contains("do not call submit_contribution"));
}

#[tokio::test]
async fn whoami_near_expiry_warns_with_the_renew_command() {
    let mut tools = listed();
    tools["whoami"] = me(json!({"daysRemaining": 14}));
    assert!(check_with(tools)
        .await
        .0
        .contains("renew: cboard connect --renew"));
    assert!(
        brief_with(json!({"whoami": me(json!({"daysRemaining": 14}))}))
            .await
            .contains("token expires in 14 day(s); renew:")
    );
    let mut later = listed();
    later["whoami"] = me(json!({"daysRemaining": 15}));
    assert!(!check_with(later).await.0.contains("renew"));
}

#[tokio::test]
async fn an_old_server_without_whoami_falls_back_to_plain_output() {
    let (message, url) = check_with(listed()).await;
    assert_eq!(message, format!("CONNECTED ({url}/mcp)"));
    let text = brief_with(json!({})).await;
    assert!(text.contains("project \"p\""));
    assert!(text.contains("Keep the graph current"));
    assert!(!text.contains("Token:"));
}

// ---- brief

#[tokio::test]
async fn the_brief_covers_the_configured_project_not_the_first_visible_one() {
    let m = Mock::mcp(brief_tools(json!({})), 200).await;
    let dir = repo(Some(config(&m.url)));
    let brief = brief_of(dir.path(), &[("CBOARD_PAT", "t")]).await;
    assert!(brief.contains("project \"Connected project\""));
    assert!(!brief.contains("Other project"));
    assert!(!brief.contains("production:") && !brief.contains("release state"));
}

#[tokio::test]
async fn the_brief_says_so_when_the_configured_project_is_not_visible() {
    let m = Mock::mcp(brief_tools(json!({})), 200).await;
    let dir = repo(Some(json!({"server": m.url, "projectId": "missing"})));
    let brief = brief_of(dir.path(), &[("CBOARD_PAT", "t")]).await;
    assert!(brief.contains("project missing is not visible to this token"));
    assert!(!brief.contains("Other project"));
}

#[tokio::test]
async fn an_unreachable_graph_gives_a_one_line_fix_pointing_at_the_kit_check() {
    let dir = repo(Some(config("http://127.0.0.1:1")));
    let e = env(&[("CBOARD_PAT", "t")]);
    let mut options = BriefForRoot::new(dir.path(), &e);
    options.wait_local = false;
    options.hosted_probe = true; // the mock speaks the hosted protocol (token, list_projects)
    options.wake = Some(WakeOptions {
        budget_ms: Some(0),
        ..WakeOptions::default()
    });
    let brief = brief_for_root(options).await;
    assert!(brief.contains("run `cboard check`"), "{brief}");
    assert_eq!(brief.lines().count(), 1);
}

#[tokio::test]
async fn a_missing_config_is_explained_in_one_line() {
    let dir = repo(None);
    assert!(brief_of(dir.path(), &[]).await.contains("no .cboard.json"));
}

#[tokio::test]
async fn a_status_node_file_selects_the_status_node() {
    let m = Mock::start(|req| {
        let node = json!({"id": "n1", "title": "Pinned status", "body": "b", "status": "open", "graphRevision": 3});
        match tool_name(req).as_deref() {
            Some("list_projects") => mcp_ok(&json!({"data": [{"id": PROJECT, "title": "p"}]})),
            Some("get_graph_node") => mcp_ok(&json!({"data": {"node": node}})),
            Some("graph_activity") => mcp_ok(&json!({"data": {"revision": 3, "items": []}})),
            _ => mcp_tool_error(),
        }
    })
    .await;
    let dir = repo(Some(
        json!({"server": m.url, "projectId": PROJECT, "statusNodeFile": ".local/node"}),
    ));
    write(dir.path(), ".local/node", "n1\n");
    let brief = brief_of(dir.path(), &[("CBOARD_PAT", "t")]).await;
    assert!(
        brief.contains("Status node n1 [open]: Pinned status"),
        "{brief}"
    );
    assert_eq!(
        m.requests()
            .iter()
            .find(|r| tool_name(r).as_deref() == Some("get_graph_node"))
            .unwrap()
            .body["params"]["arguments"]["node_id"],
        "n1"
    );
}

// ---- references

/// A token, the (id, title) projects it sees, and whether it is read-only.
type TokenSpec = (&'static str, Vec<(&'static str, &'static str)>, bool);

fn token_api(tokens: Vec<TokenSpec>) -> impl Fn(&kit_support::Req) -> Resp + Send + Sync {
    move |req| {
        let token = req.auth.replace("Bearer ", "");
        let Some((_, projects, read_only)) = tokens.iter().find(|(t, _, _)| *t == token) else {
            return Resp::status(401);
        };
        let list: Vec<Value> = projects
            .iter()
            .map(|(id, title)| json!({"id": id, "title": title}))
            .collect();
        let payload = match tool_name(req).as_deref() {
            Some("list_projects") => json!({"data": list}),
            Some("whoami") => {
                json!({"data": {"scopes": ["graph:read"], "readOnly": read_only, "project": {}}})
            }
            Some("query_graph") => json!({"data": {"nodes": [], "revision": 1}}),
            Some("graph_activity") => json!({"data": {"revision": 1, "items": []}}),
            _ => return mcp_tool_error(),
        };
        mcp_ok(&payload)
    }
}

fn two_refs() -> Value {
    json!([{"name": "docs", "projectId": REF_A}, {"name": "platform", "projectId": REF_B}])
}

#[tokio::test]
async fn a_missing_reference_token_is_reported_and_the_main_project_still_checked() {
    let main = ("main-token", vec![(PROJECT, "Main")], false);
    let m = Mock::start(token_api(vec![main])).await;
    let dir = repo(Some(
        json!({"server": m.url, "projectId": PROJECT, "references": two_refs()}),
    ));
    let r = connect_check(&env(&[("CBOARD_PAT", "main-token")]), dir.path(), &hosted()).await;
    assert_eq!(r.code, 1);
    assert!(r.message.contains("CONNECTED"));
    assert!(r.message.contains("reference docs: token missing"));
    assert!(r.message.contains("reference platform: token missing"));
}

#[tokio::test]
async fn reference_checks_report_membership_write_tokens_and_read_only_ones() {
    let main = ("main-token", vec![(PROJECT, "Main")], false);
    let m = Mock::start(token_api(vec![
        main.clone(),
        ("docs-token", vec![], true),
        ("platform-token", vec![(REF_B, "Platform")], false),
    ]))
    .await;
    let dir = repo(Some(
        json!({"server": m.url, "projectId": PROJECT, "references": two_refs()}),
    ));
    write(dir.path(), ".cboard/ref-docs.token", "docs-token\n");
    write(dir.path(), ".cboard/ref-platform.token", "platform-token\n");
    let e = env(&[("CBOARD_PAT", "main-token")]);
    let r = connect_check(&e, dir.path(), &hosted()).await;
    assert_eq!(r.code, 1);
    assert!(r.message.contains(&format!(
        "reference docs: project {REF_A} is not visible to this token: the project owner must add you as a member"
    )));
    assert!(r.message.contains(
        "reference platform (\"Platform\"): this token can write; use a graph:read token"
    ));

    write(dir.path(), ".cboard/ref-docs.token", "docs-ok\n");
    let fixed = Mock::start(token_api(vec![
        main,
        ("docs-ok", vec![(REF_A, "Docs")], true),
        ("platform-token", vec![(REF_B, "Platform")], true),
    ]))
    .await;
    write(
        dir.path(),
        ".cboard.json",
        &json!({"server": fixed.url, "projectId": PROJECT, "references": two_refs()}).to_string(),
    );
    let r = connect_check(&e, dir.path(), &hosted()).await;
    assert_eq!(r.code, 0, "{}", r.message);
    assert!(r.message.contains("reference docs (\"Docs\"): read-only"));
    for secret in ["docs-ok", "platform-token", "main-token"] {
        assert!(!r.message.contains(secret));
    }
}

#[tokio::test]
async fn the_brief_lists_references_with_title_and_read_only_state() {
    let m = Mock::start(token_api(vec![
        ("main-token", vec![(PROJECT, "Main")], false),
        ("docs-ok", vec![(REF_A, "Docs")], true),
    ]))
    .await;
    let dir = repo(Some(
        json!({"server": m.url, "projectId": PROJECT, "references": two_refs()}),
    ));
    write(dir.path(), ".cboard/ref-docs.token", "docs-ok\n");
    let brief = brief_of(dir.path(), &[("CBOARD_PAT", "main-token")]).await;
    assert!(brief.contains("Reference projects (read-only)"), "{brief}");
    assert!(brief.contains("- docs: \"Docs\", read-only"));
    assert!(brief.contains("- platform: token missing"));
    assert!(brief.contains("never call submit_contribution"));
}

// ---- research-only

fn research_graph() -> Value {
    json!({
        "list_projects": {"data": [{"id": PROJECT, "title": "Research project"}]},
        "query_graph": {"data": {"nodes": [{
            "id": "01a1cd03-416e-754c-8ba7-f8f1e56840ac", "title": "Old finding", "status": "open",
            "graphRevision": 3, "createdAt": "2020-01-01T00:00:00Z",
            "provenance": [{"kind": "repo", "commit": "abc1234def5678"}]
        }]}},
        "graph_activity": {"data": {"revision": 3, "items": []}},
    })
}

#[tokio::test]
async fn check_states_research_only_mode_when_connected_outside_a_repository() {
    let m = Mock::mcp(research_graph(), 200).await;
    let research = folder(Some(config(&m.url)));
    let r = connect_check(&pat(), research.path(), &hosted()).await;
    assert_eq!(r.code, 0);
    assert!(r.message.contains("CONNECTED"));
    assert!(r.message.contains("research-only mode (no repository"));
    assert!(r.message.contains("sync and docs sync are not used"));
    let git = repo(Some(config(&m.url)));
    let plain = connect_check(&pat(), git.path(), &hosted()).await;
    assert!(!plain.message.contains("research-only"));
}

#[tokio::test]
async fn the_research_only_brief_never_recommends_sync_and_skips_the_code_lookup() {
    let m = Mock::mcp(research_graph(), 200).await;
    let dir = folder(Some(config(&m.url)));
    let brief = brief_of(dir.path(), &[("CBOARD_PAT", "t")]).await;
    assert!(brief.contains("Research project"));
    assert!(brief.contains("research-only"));
    let lower = brief.to_lowercase();
    assert!(
        !lower.contains("sync")
            && !lower.contains("behind head")
            && !lower.contains("code nodes are at")
            && !lower.contains("lag"),
        "{brief}"
    );
    assert_eq!(m.calls().iter().filter(|c| *c == "query_graph").count(), 1);
}

// ---- wake

#[tokio::test]
async fn check_waits_announces_once_and_connects_against_a_slow_server() {
    let count = Arc::new(AtomicUsize::new(0));
    let c = count.clone();
    let m = Mock::start(move |req| {
        if req.path != "/mcp" {
            return Resp::status(200);
        }
        if c.fetch_add(1, Ordering::SeqCst) < 3 {
            return Resp::status(503);
        }
        match tool_name(req).as_deref() {
            Some("list_projects") => {
                mcp_ok(&json!({"data": [{"id": PROJECT, "title": "Wake project"}]}))
            }
            _ => mcp_ok(&json!({})),
        }
    })
    .await;
    let dir = repo(Some(config(&m.url)));
    let woke = Arc::new(Mutex::new(Vec::<String>::new()));
    let w = woke.clone();
    let wake = WakeOptions {
        budget_ms: Some(60_000),
        on_wake: Some(Arc::new(move |msg| w.lock().unwrap().push(msg.to_string()))),
        sleep: Some(Arc::new(|_| Box::pin(async {}))),
        ..WakeOptions::default()
    };
    let result = connect_check(
        &pat(),
        dir.path(),
        &CheckOptions {
            hosted_probe: true,
            timeout_ms: None,
            wake: Some(wake),
        },
    )
    .await;
    assert_eq!(result.code, 0, "{}", result.message);
    // 3 cold-start failures, list_projects, then the optional whoami probe.
    assert_eq!(count.load(Ordering::SeqCst), 5);
    assert_eq!(*woke.lock().unwrap(), vec![WAKE_MESSAGE.to_string()]);
}

#[tokio::test]
async fn check_reports_a_hard_failure_when_the_service_never_wakes() {
    let m = Mock::start(|_| Resp::status(503)).await;
    let dir = repo(Some(config(&m.url)));
    let clock = Arc::new(AtomicU64::new(0));
    let (c1, c2) = (clock.clone(), clock.clone());
    let wake = WakeOptions {
        budget_ms: Some(5_000),
        on_wake: Some(Arc::new(|_| {})),
        now: Some(Arc::new(move || c1.load(Ordering::SeqCst))),
        sleep: Some(Arc::new(move |ms| {
            c2.fetch_add(ms, Ordering::SeqCst);
            Box::pin(async {})
        })),
        ..WakeOptions::default()
    };
    let r = connect_check(
        &pat(),
        dir.path(),
        &CheckOptions {
            hosted_probe: true,
            timeout_ms: None,
            wake: Some(wake),
        },
    )
    .await;
    assert_eq!(r.code, 1);
    assert!(r.message.contains("did not wake"));
    assert!(r.message.contains(&m.url));
}

#[tokio::test]
async fn the_brief_succeeds_after_a_delay_caches_itself_then_falls_back_to_the_stale_cache() {
    let count = Arc::new(AtomicUsize::new(0));
    let c = count.clone();
    let m = Mock::start(move |req| {
        if req.path != "/mcp" {
            return Resp::status(200);
        }
        if c.fetch_add(1, Ordering::SeqCst) < 2 {
            return Resp::status(503);
        }
        match tool_name(req).as_deref() {
            Some("list_projects") => {
                mcp_ok(&json!({"data": [{"id": PROJECT, "title": "Wake project"}]}))
            }
            Some("query_graph") => mcp_ok(&json!({"data": {"nodes": []}})),
            Some("graph_activity") => mcp_ok(&json!({"data": {"revision": 7, "items": []}})),
            _ => mcp_tool_error(),
        }
    })
    .await;
    let dir = repo(Some(config(&m.url)));
    let e = pat();
    let mut options = BriefForRoot::new(dir.path(), &e);
    options.wait_local = false;
    options.hosted_probe = true; // the mock speaks the hosted protocol (token, list_projects)
    options.wake = Some(instant_wake(60_000));
    let fresh = brief_for_root(options).await;
    assert!(fresh.contains("project \"Wake project\""), "{fresh}");
    assert!(!fresh.contains("stale"));
    let cache: Value = serde_json::from_str(
        &std::fs::read_to_string(dir.path().join(".cboard/brief-cache.json")).unwrap(),
    )
    .unwrap();
    assert_eq!(cache["brief"], fresh.as_str());

    // The graph goes away: the cached brief is served, marked stale.
    write(
        dir.path(),
        ".cboard.json",
        &config("http://127.0.0.1:1").to_string(),
    );
    let mut options = BriefForRoot::new(dir.path(), &e);
    options.wait_local = false;
    options.hosted_probe = true; // the mock speaks the hosted protocol (token, list_projects)
    options.wake = Some(WakeOptions {
        budget_ms: Some(0),
        ..WakeOptions::default()
    });
    let stale = brief_for_root(options).await;
    assert!(
        stale.starts_with("cboard graph brief is stale (saved "),
        "{stale}"
    );
    assert!(stale.contains(" ago;"));
    assert!(stale.contains("project \"Wake project\""));
}

#[tokio::test]
async fn a_brief_without_a_cache_says_the_graph_is_unavailable() {
    let dir = repo(Some(config("http://127.0.0.1:1")));
    let e = pat();
    let mut options = BriefForRoot::new(dir.path(), &e);
    options.wait_local = false;
    options.hosted_probe = true; // the mock speaks the hosted protocol (token, list_projects)
    options.wake = Some(WakeOptions {
        budget_ms: Some(0),
        ..WakeOptions::default()
    });
    assert!(brief_for_root(options)
        .await
        .contains("cboard graph brief unavailable"));
}

// ---- version drift

const CURRENT: &str = env!("CARGO_PKG_VERSION");

/// major, minor and patch of this build, without a pre-release suffix.
fn current_numbers() -> Vec<u64> {
    let numbers = CURRENT.split('-').next().unwrap();
    numbers.split('.').map(|p| p.parse().unwrap()).collect()
}

fn next_patch() -> String {
    let mut v = current_numbers();
    v[2] += 1;
    format!("{}.{}.{}", v[0], v[1], v[2])
}

fn older_patch() -> String {
    let mut v = current_numbers();
    if v[2] > 0 {
        v[2] -= 1;
    } else {
        // 0.x.0: step the minor back instead; a 0.0.0 crate has nothing older to test.
        v[1] -= 1;
    }
    format!("{}.{}.{}", v[0], v[1], v[2])
}

/// A mock of GitHub `releases/latest` (path `/release`) plus the graph endpoints.
async fn drift_mock(status: u16, body: Value) -> Mock {
    Mock::start(move |req| match req.path.as_str() {
        "/release" => Resp::json(status, body.clone()),
        "/healthz" => Resp::status(200),
        _ => match tool_name(req).as_deref() {
            Some("list_projects") => {
                mcp_ok(&json!({"data": [{"id": PROJECT, "title": "Connected project"}]}))
            }
            Some("graph_activity") => mcp_ok(&json!({"data": {"revision": 1, "items": []}})),
            _ => mcp_ok(&json!({"data": {"nodes": [], "revision": 1}})),
        },
    })
    .await
}

fn tag(version: &str) -> Value {
    json!({"tag_name": format!("v{version}")})
}

fn release_calls(m: &Mock) -> usize {
    m.requests().iter().filter(|r| r.path == "/release").count()
}

async fn drift_brief(dir: &std::path::Path, m: &Mock) -> String {
    let e = pat();
    let mut options = BriefForRoot::cli(dir, &e);
    options.wait_local = false;
    options.hosted_probe = true; // the mock speaks the hosted protocol (token, list_projects)
    options.release_url = Some(format!("{}/release", m.url));
    brief_for_root(options).await
}

fn release_url(m: &Mock) -> String {
    format!("{}/release", m.url)
}

#[test]
fn a_pre_release_is_older_than_its_release_only() {
    let order = [
        "0.3.0",
        "0.4.0-beta.2",
        "0.4.0-rc.1",
        "0.4.0-rc.2",
        "0.4.0-rc.10",
        "0.4.0",
        "0.4.1-rc.1",
    ];
    for (i, a) in order.iter().enumerate() {
        for (j, b) in order.iter().enumerate() {
            assert_eq!(is_older(a, b), i < j, "{a} older than {b}");
        }
    }
    // Build metadata does not order versions.
    assert!(!is_older("0.4.0+a", "0.4.0+b"));
    let line = |latest| cboard_context::kit::drift::drift_line(Some("0.4.0-rc.1"), Some(latest));
    assert!(line("0.4.0").contains("cboard 0.4.0-rc.1 is behind the latest release 0.4.0"));
    assert_eq!(line("0.3.0"), "");
}

#[test]
fn versions_compare_numerically() {
    assert!(is_older("0.9.0", "0.10.0"));
    assert!(!is_older("1.0.0", "1.0.0"));
    assert!(!is_older("2.0.0", "1.9.9"));
    assert!(!is_older("unknown", "1.0.0"));
    assert!(!is_older("0.9.0", "unknown"));
    assert_eq!(
        cboard_context::kit::drift::drift_line(Some("0.1.0"), None),
        ""
    );
}

#[tokio::test]
async fn the_brief_suggests_updating_when_a_newer_release_exists_and_fetches_once_a_day() {
    let newer = next_patch();
    let m = drift_mock(200, tag(&newer)).await;
    let dir = repo(Some(config(&m.url)));
    let brief = drift_brief(dir.path(), &m).await;
    let line = format!(
        "cboard {CURRENT} is behind the latest release {newer}: update cboard, then rerun `cboard connect`."
    );
    assert!(brief.contains(&line), "{brief}");
    let again = drift_brief(dir.path(), &m).await;
    assert!(again.contains(&line));
    assert_eq!(release_calls(&m), 1);
}

#[tokio::test]
async fn the_brief_is_silent_when_current_or_ahead_of_the_latest_release() {
    for latest in [CURRENT.to_string(), older_patch()] {
        let m = drift_mock(200, tag(&latest)).await;
        let dir = repo(Some(config(&m.url)));
        let brief = drift_brief(dir.path(), &m).await;
        assert!(brief.contains("project \"Connected project\""), "{brief}");
        assert!(!brief.contains("is behind the latest release"), "{brief}");
        assert_eq!(release_calls(&m), 1);
    }
}

#[tokio::test]
async fn only_rust_release_tags_are_accepted() {
    for tag_name in [
        "cboard-v0.3.11",
        "desktop-v1",
        "v0.3.1-rc1",
        "0.3.1",
        "v1.2",
    ] {
        let m = drift_mock(200, json!({"tag_name": tag_name})).await;
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(
            latest_version(dir.path(), Some(&release_url(&m)), None).await,
            None,
            "{tag_name}"
        );
        assert!(!dir.path().join("latest-version.json").exists());
    }
}

#[tokio::test]
async fn failures_are_silent_and_the_brief_still_renders() {
    for (status, body) in [
        (403, json!({"message": "rate limited"})),
        (404, json!({"message": "Not Found"})),
        (200, json!("not a release")),
        (200, json!({"tag_name": 7})),
    ] {
        let m = drift_mock(status, body).await;
        let dir = repo(Some(config(&m.url)));
        assert_eq!(
            latest_version(dir.path(), Some(&release_url(&m)), None).await,
            None
        );
        let brief = drift_brief(dir.path(), &m).await;
        assert!(brief.contains("project \"Connected project\""), "{brief}");
        assert!(!brief.contains("is behind the latest release"));
    }
    let malformed = Mock::start(|req| {
        if req.path == "/release" {
            Resp {
                status: 200,
                body: "{not json".into(),
                headers: vec![],
            }
        } else {
            Resp::status(200)
        }
    })
    .await;
    let dir = tempfile::tempdir().unwrap();
    assert_eq!(
        latest_version(dir.path(), Some(&release_url(&malformed)), None).await,
        None
    );
}

#[tokio::test]
async fn an_unreachable_release_url_gives_none_within_the_timeout_and_the_brief_renders() {
    let dead = "http://127.0.0.1:1/release";
    let dir = tempfile::tempdir().unwrap();
    let started = std::time::Instant::now();
    assert_eq!(latest_version(dir.path(), Some(dead), None).await, None);
    assert!(started.elapsed() < std::time::Duration::from_secs(5));

    let m = drift_mock(200, tag(&next_patch())).await;
    let repo_dir = repo(Some(config(&m.url)));
    let e = pat();
    let mut options = BriefForRoot::cli(repo_dir.path(), &e);
    options.wait_local = false;
    options.hosted_probe = true; // the mock speaks the hosted protocol (token, list_projects)
    options.release_url = Some(dead.into());
    let brief = brief_for_root(options).await;
    assert!(brief.contains("project \"Connected project\""), "{brief}");
    assert!(!brief.contains("is behind the latest release"));
}

#[tokio::test]
async fn the_version_cache_expires_after_a_day_and_records_its_source() {
    let m = drift_mock(200, tag("0.2.0")).await;
    let dir = tempfile::tempdir().unwrap();
    let url = release_url(&m);
    assert_eq!(
        latest_version(dir.path(), Some(&url), Some(1_000.0))
            .await
            .as_deref(),
        Some("0.2.0")
    );
    assert_eq!(
        latest_version(dir.path(), Some(&url), Some(2_000.0))
            .await
            .as_deref(),
        Some("0.2.0")
    );
    assert_eq!(release_calls(&m), 1);
    let cache = std::fs::read_to_string(dir.path().join("latest-version.json")).unwrap();
    assert_eq!(
        cache,
        r#"{"version":"0.2.0","checkedAt":1000,"source":"github"}"#
    );
    let newer = drift_mock(200, tag("0.3.0")).await;
    let later = latest_version(
        dir.path(),
        Some(&release_url(&newer)),
        Some(1_000.0 + 25.0 * 3600.0 * 1000.0),
    )
    .await;
    assert_eq!(later.as_deref(), Some("0.3.0"));
}

#[tokio::test]
async fn an_old_format_cache_without_a_source_is_ignored_and_refetched() {
    let m = drift_mock(200, tag("0.4.0")).await;
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(
        dir.path().join("latest-version.json"),
        r#"{"version":"0.3.11","checkedAt":1000}"#,
    )
    .unwrap();
    let got = latest_version(dir.path(), Some(&release_url(&m)), Some(2_000.0)).await;
    assert_eq!(got.as_deref(), Some("0.4.0"));
    assert_eq!(release_calls(&m), 1);
}

// ---- local connection check (desktop app / `cboard serve`: tokenless, no list_projects)

async fn local_check(
    handler: impl Fn(&kit_support::Req) -> Resp + Send + Sync + 'static,
) -> (i32, String, Mock) {
    let m = Mock::start(handler).await;
    let dir = repo(Some(config(&m.url)));
    let r = connect_check(&env(&[]), dir.path(), &CheckOptions::default()).await;
    (r.code, r.message, m)
}

fn local_server(whoami: Resp) -> impl Fn(&kit_support::Req) -> Resp + Send + Sync + 'static {
    let whoami = Arc::new(Mutex::new(Some(whoami)));
    move |req| match req.path.as_str() {
        "/healthz" => Resp::status(200),
        _ => whoami
            .lock()
            .unwrap()
            .take()
            .unwrap_or_else(|| Resp::status(500)),
    }
}

fn whoami_rpc_error(code: &str) -> Resp {
    Resp::json(
        200,
        json!({"jsonrpc": "2.0", "id": 1, "result": {"isError": true, "content": [{"type": "text", "text": json!({"code": code, "message": "no"}).to_string()}]}}),
    )
}

#[tokio::test]
async fn local_check_connects_without_a_token_and_matches_the_open_project() {
    let (code, message, m) = local_check(local_server(mcp_ok(
        &json!({"data": {"project": {"id": PROJECT.to_uppercase()}}}),
    )))
    .await;
    assert_eq!((code, message), (0, format!("CONNECTED ({}/mcp)", m.url)));
    let seen = m.requests();
    assert_eq!(
        seen.iter().map(|r| r.path.as_str()).collect::<Vec<_>>(),
        ["/healthz", "/mcp"]
    );
    assert!(seen.iter().all(|r| r.auth.is_empty()));
    assert_eq!(m.calls(), ["whoami"]);
}

#[tokio::test]
async fn local_check_names_the_open_project_on_a_mismatch() {
    let other = "99999999-2222-7333-8444-555555555555";
    let (code, message, _m) = local_check(local_server(mcp_ok(
        &json!({"data": {"project": {"id": other}}}),
    )))
    .await;
    assert_eq!(code, 1);
    assert!(
        message.contains(other) && message.contains(PROJECT),
        "{message}"
    );
}

#[tokio::test]
async fn local_check_explains_no_open_project_and_other_tool_errors() {
    let (code, message, _m) =
        local_check(local_server(whoami_rpc_error("NO_ACTIVE_PROJECT"))).await;
    assert_eq!(code, 1);
    assert!(message.contains("no open project"), "{message}");
    let (code, message, _m) = local_check(local_server(whoami_rpc_error("INTERNAL"))).await;
    assert_eq!(code, 1);
    assert!(message.starts_with("graph server error"), "{message}");
    let (code, message, _m) = local_check(local_server(Resp::json(
        200,
        json!({"jsonrpc": "2.0", "id": 1, "error": {"code": -32601, "message": "no such tool"}}),
    )))
    .await;
    assert_eq!(code, 1);
    assert!(
        message.starts_with("graph server error") && message.contains("no such tool"),
        "{message}"
    );
}

#[tokio::test]
async fn local_check_says_a_401_is_not_the_local_server() {
    let (code, message, _m) = local_check(|_| Resp::status(401)).await;
    assert_eq!(
        (code, message.as_str()),
        (1, cboard_context::kit::check::LOCAL_AUTH_REQUIRED)
    );
    let (code, message, _m) = local_check(local_server(Resp::status(401))).await;
    assert_eq!(
        (code, message.as_str()),
        (1, cboard_context::kit::check::LOCAL_AUTH_REQUIRED)
    );
}

#[tokio::test]
async fn local_check_reports_unhealthy_unreachable_and_unconfigured() {
    let (code, message, _m) = local_check(|_| Resp::status(503)).await;
    assert_eq!(code, 1);
    assert!(message.contains("unhealthy (HTTP 503)"), "{message}");

    // A closed port.
    let closed = {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        listener.local_addr().unwrap().port()
    };
    let dir = repo(Some(config(&format!("http://127.0.0.1:{closed}"))));
    let r = connect_check(&env(&[]), dir.path(), &CheckOptions::default()).await;
    assert_eq!(r.code, 1);
    assert!(r.message.contains("graph unreachable"), "{}", r.message);

    let m = Mock::start(local_server(mcp_ok(&json!({"data": {}})))).await;
    let dir = repo(Some(json!({"server": m.url})));
    let r = connect_check(&env(&[]), dir.path(), &CheckOptions::default()).await;
    assert_eq!(r.code, 1);
    assert!(r.message.contains("no project configured"), "{}", r.message);
    assert!(m.requests().is_empty());
}

#[tokio::test]
async fn hosted_check_separates_a_rejected_token_from_a_server_error() {
    let m = Mock::mcp(listed(), 401).await;
    let dir = repo(Some(config(&m.url)));
    let r = connect_check(&pat(), dir.path(), &hosted()).await;
    assert!(r.message.contains("token rejected"), "{}", r.message);
    let m = Mock::start(|req| match req.path.as_str() {
        "/healthz" => Resp::status(200),
        _ => whoami_rpc_error("INTERNAL"),
    })
    .await;
    let dir = repo(Some(config(&m.url)));
    let r = connect_check(&pat(), dir.path(), &hosted()).await;
    assert_eq!(r.code, 1);
    assert!(r.message.starts_with("graph server error"), "{}", r.message);
}

#[tokio::test]
async fn local_check_binds_the_project_and_explains_a_missing_or_refused_one() {
    let (code, _message, m) = local_check(local_server(mcp_ok(
        &json!({"data": {"project": {"id": PROJECT}}}),
    )))
    .await;
    assert_eq!(code, 0);
    let mcp: Vec<_> = m
        .requests()
        .into_iter()
        .filter(|r| r.path == "/mcp")
        .collect();
    assert_eq!(mcp[0].project, PROJECT);
    let (code, message, _m) =
        local_check(local_server(whoami_rpc_error("PROJECT_NOT_FOUND"))).await;
    assert_eq!(code, 1);
    assert!(
        message.contains("is not on the local server") && message.contains(PROJECT),
        "{message}"
    );
    let (code, message, _m) = local_check(local_server(whoami_rpc_error("BAD_PROJECT"))).await;
    assert_eq!(code, 1);
    assert!(message.contains("refused project"), "{message}");
}

// ---- local brief (tokenless, bound by X-Cboard-Project), against local mocks

async fn local_brief(url: &str, wait: std::time::Duration) -> (String, std::time::Duration) {
    let dir = folder(Some(json!({"server": url, "projectId": PROJECT})));
    let e = env(&[]);
    let mut options = BriefForRoot::new(dir.path(), &e);
    options.local_wait = wait;
    let started = std::time::Instant::now();
    let brief = brief_for_root(options).await;
    (brief, started.elapsed())
}

#[tokio::test]
async fn a_local_brief_explains_a_refused_project_or_no_open_project() {
    for (code, says) in [
        ("BAD_PROJECT", "refused project"),
        ("NO_ACTIVE_PROJECT", "has no open project"),
    ] {
        let m = Mock::start(local_server(whoami_rpc_error(code))).await;
        let (brief, _) = local_brief(&m.url, std::time::Duration::from_secs(1)).await;
        assert!(
            brief.starts_with("cboard graph brief unavailable"),
            "{code}: {brief}"
        );
        assert!(
            brief.contains(says) && brief.contains(PROJECT),
            "{code}: {brief}"
        );
        let hook: Value = serde_json::from_str(&hook_output(&brief)).unwrap();
        assert!(
            hook["systemMessage"].as_str().unwrap().contains(says),
            "{code}: {hook}"
        );
    }
}

#[tokio::test]
async fn a_local_server_that_ignores_the_binding_gives_no_fresh_brief() {
    let other = "99999999-2222-7333-8444-555555555555";
    let m = Mock::mcp(
        json!({"whoami": {"data": {"project": {"id": other, "title": "Other"}}}}),
        200,
    )
    .await;
    let (brief, _) = local_brief(&m.url, std::time::Duration::from_secs(1)).await;
    assert!(
        brief.starts_with("cboard graph brief unavailable"),
        "{brief}"
    );
    assert!(brief.contains(other) && brief.contains(PROJECT), "{brief}");
    let hook: Value = serde_json::from_str(&hook_output(&brief)).unwrap();
    assert!(hook["systemMessage"]
        .as_str()
        .unwrap()
        .contains("unavailable"));
    let mcp: Vec<_> = m
        .requests()
        .into_iter()
        .filter(|r| r.path == "/mcp")
        .collect();
    assert!(
        !mcp.is_empty()
            && mcp
                .iter()
                .all(|r| r.project == PROJECT && r.auth.is_empty())
    );
    assert_eq!(m.calls(), ["whoami"]);
}

#[tokio::test]
async fn a_down_local_server_is_unavailable_within_the_wait_limit() {
    // Nothing listens on this port.
    let port = std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    let (brief, took) = local_brief(
        &format!("http://127.0.0.1:{port}"),
        std::time::Duration::from_secs(1),
    )
    .await;
    assert!(
        brief.starts_with("cboard graph brief unavailable"),
        "{brief}"
    );
    assert!(brief.contains("the local graph at"), "{brief}");
    assert!(took < std::time::Duration::from_secs(3), "{took:?}");
    let hook: Value = serde_json::from_str(&hook_output(&brief)).unwrap();
    assert!(hook["systemMessage"].is_string());
}

#[tokio::test]
async fn a_stalled_healthz_cannot_outlast_the_wait_limit() {
    // Accepts connections and never answers.
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let stall = tokio::spawn(async move {
        let mut held = Vec::new();
        while let Ok((socket, _)) = listener.accept().await {
            held.push(socket);
        }
    });
    let (brief, took) = local_brief(
        &format!("http://127.0.0.1:{port}"),
        std::time::Duration::from_secs(1),
    )
    .await;
    stall.abort();
    assert!(brief.contains("unavailable"), "{brief}");
    assert!(
        took < std::time::Duration::from_secs(2) + std::time::Duration::from_millis(900),
        "{took:?}"
    );
}

#[tokio::test]
async fn a_down_local_server_falls_back_to_a_stale_cache_named_local() {
    let port = std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    let url = format!("http://127.0.0.1:{port}");
    let dir = folder(Some(json!({"server": url, "projectId": PROJECT})));
    write(
        dir.path(),
        ".cboard/brief-cache.json",
        &json!({"savedAt": "2026-12-01T00:00:00.000Z", "brief": "cached brief"}).to_string(),
    );
    let e = env(&[]);
    let mut options = BriefForRoot::new(dir.path(), &e);
    options.local_wait = std::time::Duration::from_millis(300);
    let brief = brief_for_root(options).await;
    assert!(brief.starts_with("cboard graph brief is stale"), "{brief}");
    assert!(
        brief.contains(&format!("the local graph at {url} did not answer")),
        "{brief}"
    );
    assert!(!brief.contains("hosted"), "{brief}");
    let hook: Value = serde_json::from_str(&hook_output(&brief)).unwrap();
    assert!(hook["systemMessage"].as_str().unwrap().contains("stale"));
}

#[test]
fn a_fresh_brief_has_no_system_message() {
    let hook: Value =
        serde_json::from_str(&hook_output("cboard graph brief: project \"x\"")).unwrap();
    assert!(hook.get("systemMessage").is_none());
    assert_eq!(hook["hookSpecificOutput"]["hookEventName"], "SessionStart");
}
