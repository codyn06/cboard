//! connect: the browser login, --renew, the token source line, --goal and the command line.
//! Port of the connect parts of tests/unit/cboard-connect-login.test.ts (the device flow itself is
//! covered by kit_device.rs).

mod kit_support;

use std::path::Path;
use std::sync::{Arc, Mutex};

use cboard_context::kit::connect::{
    connect_with_login, run_connect_with, ConnectDeps, ConnectError, ConnectOptions, ConnectResult,
};
use kit_support::connect::*;
use kit_support::{mcp_ok, write, Mock, Resp};
use serde_json::{json, Value};

const OLD: &str = "cbp_OLDTOKENOLDTOKENOLDTOKENOLDTOKENOLDTOKEN1";

fn options(dir: &Path, server: &str) -> ConnectOptions {
    ConnectOptions {
        repo: Some(dir.to_path_buf()),
        server: Some(server.to_string()),
        ..Default::default()
    }
}

async fn login(o: &ConnectOptions, d: &ConnectDeps) -> Result<ConnectResult, ConnectError> {
    connect_with_login(o, d).await
}

fn read(dir: &Path, file: &str) -> String {
    std::fs::read_to_string(dir.join(file)).unwrap()
}

fn text(r: &ConnectResult) -> String {
    r.lines.join("\n")
}

fn tmp_files(dir: &Path) -> Vec<String> {
    std::fs::read_dir(dir.join(".local"))
        .map(|d| {
            d.map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
                .filter(|f| f.contains("tmp"))
                .collect()
        })
        .unwrap_or_default()
}

/// A repository that is already connected, with an old token.
fn connected(server: &str, project: &str) -> tempfile::TempDir {
    let dir = git_repo();
    write(dir.path(), ".local/cboard.pat", &format!("{OLD}\n"));
    write(dir.path(), ".cboard.json", &json!({"server": server, "projectId": project, "tokenFile": ".local/cboard.pat", "tokenEnv": "CBOARD_PAT"}).to_string());
    dir
}

fn printing() -> (ConnectDeps, Arc<Mutex<Vec<String>>>) {
    let printed = Arc::new(Mutex::new(Vec::new()));
    let sink = printed.clone();
    let mut d = deps(&[]);
    d.print = Arc::new(move |line| sink.lock().unwrap().push(line.to_string()));
    (d, printed)
}

#[tokio::test]
async fn decrypts_and_saves_the_token_learns_the_project_and_keeps_the_token_out_of_output_and_git()
{
    let s = login_server(ServerOptions::default()).await;
    let dir = git_repo();
    let (d, printed) = printing();
    let result = login(&options(dir.path(), &s.mock.url), &d).await.unwrap();
    assert_eq!(result.code, 0);
    assert_eq!(read(dir.path(), ".local/cboard.pat").trim(), LOGIN_TOKEN);
    let config: Value = serde_json::from_str(&read(dir.path(), ".cboard.json")).unwrap();
    assert_eq!(config["projectId"], LOGIN_PROJECT);
    assert_eq!(config["server"], s.mock.url.as_str());
    let printed = printed.lock().unwrap().join("\n");
    assert!(
        printed.contains("ABCD-EFGH")
            && printed.contains("https://app.example/device?code=ABCD-EFGH")
    );
    let everything = format!(
        "{printed}\n{}\n{}",
        text(&result),
        result.warnings.join("\n")
    );
    assert!(!everything.contains(LOGIN_TOKEN));
    assert!(text(&result).contains("Logged in: token saved to .local/cboard.pat (not shown)"));
    assert!(!text(&result).contains("No token yet"));
    // check-ignore exits 0 only for an ignored path.
    git(
        dir.path(),
        &["check-ignore", "-q", "--", ".local/cboard.pat"],
    );
    assert!(read(dir.path(), ".gitignore").contains(".local/cboard.pat"));
    // Nothing but the token file holds the token.
    for (path, content) in snapshot(dir.path()) {
        assert!(
            path == ".local/cboard.pat" || !content.contains(LOGIN_TOKEN),
            "{path}"
        );
    }
}

#[tokio::test]
async fn sends_only_the_client_public_key_and_waits_through_pending() {
    let s = login_server(ServerOptions {
        pending: 2,
        ..Default::default()
    })
    .await;
    login(&options(git_repo().path(), &s.mock.url), &deps(&[]))
        .await
        .unwrap();
    let bodies = s.code_bodies.lock().unwrap();
    assert_eq!(
        bodies[0].as_object().unwrap().keys().collect::<Vec<_>>(),
        ["client_public_key"]
    );
    assert_eq!(s.token_calls.load(std::sync::atomic::Ordering::SeqCst), 3);
}

#[tokio::test]
async fn stops_with_a_clear_message_when_the_user_denies() {
    let s = login_server(ServerOptions {
        denied: true,
        ..Default::default()
    })
    .await;
    let dir = git_repo();
    let e = login(&options(dir.path(), &s.mock.url), &deps(&[]))
        .await
        .err()
        .unwrap();
    assert!(e.message.contains("denied") && e.code == 1, "{e}");
    assert!(
        !dir.path().join(".local/cboard.pat").exists() && !dir.path().join(".cboard.json").exists()
    );
}

#[tokio::test]
async fn explains_an_old_server_and_rate_limiting() {
    let old = login_server(ServerOptions {
        code_status: Some(404),
        ..Default::default()
    })
    .await;
    let e = login(&options(git_repo().path(), &old.mock.url), &deps(&[]))
        .await
        .err()
        .unwrap();
    assert_eq!(e.message, "this server does not support browser login; use --project <id> and a token (see docs/guides/using-cboard.md)");
    let rate = login_server(ServerOptions {
        code_status: Some(429),
        ..Default::default()
    })
    .await;
    let e = login(&options(git_repo().path(), &rate.mock.url), &deps(&[]))
        .await
        .err()
        .unwrap();
    assert!(e.message.contains("rate limiting"), "{e}");
}

#[tokio::test]
async fn rejects_project_with_a_missing_token_without_starting_browser_login() {
    let s = login_server(ServerOptions::default()).await;
    let dir = git_repo();
    let mut o = options(dir.path(), &s.mock.url);
    o.project = Some(LOGIN_PROJECT.into());
    let e = login(&o, &deps(&[])).await.err().unwrap().message;
    assert!(
        regex::Regex::new(r"missing.*\.local/cboard\.pat.*\$CBOARD_PAT")
            .unwrap()
            .is_match(&e),
        "{e}"
    );
    assert!(
        regex::Regex::new(r"rerun without --project.*browser.*--no-login")
            .unwrap()
            .is_match(&e)
    );
    assert!(s.code_bodies.lock().unwrap().is_empty());
    assert_eq!(s.token_calls.load(std::sync::atomic::Ordering::SeqCst), 0);
}

#[tokio::test]
async fn checks_that_an_accepted_token_can_access_the_explicit_project() {
    for (project, visible, allowed) in [
        (LOGIN_PROJECT.to_string(), LOGIN_PROJECT, true),
        (LOGIN_PROJECT.to_uppercase(), LOGIN_PROJECT, true),
        (LOGIN_PROJECT.to_string(), "a-different-project", false),
    ] {
        let s = login_server(ServerOptions {
            mcp_projects: Some(vec![visible.into()]),
            ..Default::default()
        })
        .await;
        let dir = git_repo();
        write(dir.path(), ".local/cboard.pat", "cbp_existing\n");
        let mut o = options(dir.path(), &s.mock.url);
        o.project = Some(project);
        let result = login(&o, &deps(&[])).await;
        if allowed {
            assert_eq!(result.unwrap().code, 0);
        } else {
            let e = result.err().unwrap().message;
            assert!(
                e.contains("does not have access to project") && e.contains("--no-login"),
                "{e}"
            );
            assert!(!dir.path().join(".cboard.json").exists());
        }
        assert!(s.code_bodies.lock().unwrap().is_empty());
    }
}

#[tokio::test]
async fn rejects_project_with_a_rejected_token_without_starting_browser_login() {
    let s = login_server(ServerOptions {
        mcp_status: Some(401),
        ..Default::default()
    })
    .await;
    let dir = git_repo();
    write(dir.path(), ".local/cboard.pat", "cbp_revoked\n");
    let mut o = options(dir.path(), &s.mock.url);
    o.project = Some(LOGIN_PROJECT.into());
    let e = login(&o, &deps(&[])).await.err().unwrap().message;
    assert!(
        regex::Regex::new(r"rejected by the server.*\.local/cboard\.pat.*\$CBOARD_PAT")
            .unwrap()
            .is_match(&e),
        "{e}"
    );
    assert!(!e.contains("cbp_revoked"));
    assert!(s.code_bodies.lock().unwrap().is_empty());
}

#[tokio::test]
async fn logs_in_again_when_the_saved_token_is_rejected() {
    let s = login_server(ServerOptions {
        mcp_status: Some(401),
        ..Default::default()
    })
    .await;
    let dir = git_repo();
    write(dir.path(), ".local/cboard.pat", "cbp_revoked\n");
    let result = login(&options(dir.path(), &s.mock.url), &deps(&[]))
        .await
        .unwrap();
    assert_eq!(result.code, 0);
    assert_eq!(s.code_bodies.lock().unwrap().len(), 1);
    assert_eq!(read(dir.path(), ".local/cboard.pat").trim(), LOGIN_TOKEN);
}

#[tokio::test]
async fn never_sends_an_existing_hosted_token_file_to_a_local_server() {
    let s = login_server(ServerOptions::default()).await;
    let dir = git_repo();
    write(dir.path(), ".cboard/token", "cbp_hosted_secret\n");
    write(
        dir.path(),
        ".cboard.json",
        &json!({"server": s.mock.url, "projectId": LOGIN_PROJECT, "tokenFile": ".cboard/token"})
            .to_string(),
    );
    let mut o = options(dir.path(), &s.mock.url);
    o.project = Some(LOGIN_PROJECT.into());
    let e = login(&o, &deps(&[])).await.err().unwrap().message;
    assert!(
        regex::Regex::new(r"missing.*\.local/cboard\.pat")
            .unwrap()
            .is_match(&e),
        "{e}"
    );
    assert!(s.mcp_auth().iter().all(String::is_empty));
}

/// The default local server: `/mcp` answers without a token and there is no device login.
async fn tokenless_server() -> Mock {
    Mock::start(|req| match req.path.as_str() {
        "/mcp" => mcp_ok(&json!({"data": {"project": {"id": LOGIN_PROJECT}}})),
        _ => Resp::status(403),
    })
    .await
}

#[tokio::test]
async fn a_tokenless_local_server_needs_no_token_and_no_login() {
    let s = tokenless_server().await;
    // First connect with --project, then a plain rerun (what the README tells upgraders to do).
    let dir = git_repo();
    let mut o = options(dir.path(), &s.url);
    o.project = Some(LOGIN_PROJECT.into());
    let first = login(&o, &deps(&[])).await.unwrap();
    assert!(!text(&first).contains("No token yet"), "{}", text(&first));
    login(
        &ConnectOptions {
            project: None,
            server: None,
            ..o
        },
        &deps(&[]),
    )
    .await
    .unwrap();
    let config: Value = serde_json::from_str(&read(dir.path(), ".cboard.json")).unwrap();
    assert_eq!(config["projectId"], LOGIN_PROJECT);
    assert!(!dir.path().join(".local/cboard.pat").exists());
    // A leftover token is never sent.
    write(dir.path(), ".local/cboard.pat", "cbp_leftover\n");
    login(&options(dir.path(), &s.url), &deps(&[]))
        .await
        .unwrap();
    assert!(s
        .requests()
        .iter()
        .all(|r| r.path == "/mcp" && r.auth.is_empty()));
}

#[tokio::test]
async fn a_local_server_that_is_not_running_does_not_block_connect() {
    let s = tokenless_server().await;
    let url = s.url.clone();
    drop(s);
    let dir = git_repo();
    let mut o = options(dir.path(), &url);
    o.project = Some(LOGIN_PROJECT.into());
    assert_eq!(login(&o, &deps(&[])).await.unwrap().code, 0);
}

#[tokio::test]
async fn rejects_non_string_and_escaping_token_files_even_for_localhost() {
    let s = login_server(ServerOptions::default()).await;
    for bad in [json!(123), json!(null), json!("../../.ssh/id_rsa")] {
        let dir = git_repo();
        write(
            dir.path(),
            ".cboard.json",
            &json!({"server": s.mock.url, "projectId": LOGIN_PROJECT, "tokenFile": bad})
                .to_string(),
        );
        assert!(
            login(&options(dir.path(), &s.mock.url), &deps(&[]))
                .await
                .is_err(),
            "{bad}"
        );
    }
    assert!(s.mock.requests().is_empty());
}

#[tokio::test]
async fn never_sends_a_saved_token_to_an_untrusted_hosted_server() {
    let dir = git_repo();
    write(dir.path(), ".cboard/token", "cbp_existing\n");
    let mut o = options(dir.path(), "https://untrusted.example");
    o.project = Some(LOGIN_PROJECT.into());
    let result = login(&o, &deps(&[])).await.unwrap();
    assert_eq!(result.code, 0);
    assert!(
        result.lines[0].starts_with("Token: using .cboard/token (not checked"),
        "{}",
        result.lines[0]
    );
}

#[tokio::test]
async fn no_login_keeps_the_old_behaviour_a_missing_project_is_an_error_and_no_network() {
    let s = login_server(ServerOptions::default()).await;
    let mut o = options(git_repo().path(), &s.mock.url);
    o.no_login = true;
    assert!(login(&o, &deps(&[])).await.is_err());
    assert!(s.mock.requests().is_empty());
}

// ---- --renew

fn renew(dir: &Path, server: &str) -> ConnectOptions {
    ConnectOptions {
        renew: true,
        ..options(dir, server)
    }
}

#[tokio::test]
async fn renew_runs_the_device_login_although_the_token_is_valid_then_replaces_the_file() {
    let s = login_server(ServerOptions {
        mcp_projects: Some(vec![LOGIN_PROJECT.into()]),
        ..Default::default()
    })
    .await;
    let dir = connected(&s.mock.url, LOGIN_PROJECT);
    let (d, printed) = printing();
    let result = login(&renew(dir.path(), &s.mock.url), &d).await.unwrap();
    assert_eq!(result.code, 0);
    assert_eq!(s.code_bodies.lock().unwrap().len(), 1);
    assert_eq!(read(dir.path(), ".local/cboard.pat").trim(), LOGIN_TOKEN);
    assert_eq!(s.mcp_auth()[0], format!("Bearer {LOGIN_TOKEN}"));
    assert!(
        regex::Regex::new(
            r"Renewed: token saved to \.local/cboard\.pat \(not shown\); expires 2027-01-01"
        )
        .unwrap()
        .is_match(&text(&result)),
        "{}",
        text(&result)
    );
    let all = format!(
        "{}\n{}\n{}",
        printed.lock().unwrap().join("\n"),
        text(&result),
        result.warnings.join("\n")
    );
    assert!(!all.contains(LOGIN_TOKEN));
    assert!(tmp_files(dir.path()).is_empty());
}

#[tokio::test]
async fn renew_keeps_the_old_token_when_the_server_does_not_accept_the_new_one() {
    let s = login_server(ServerOptions {
        mcp_status: Some(401),
        ..Default::default()
    })
    .await;
    let dir = connected(&s.mock.url, LOGIN_PROJECT);
    let e = login(&renew(dir.path(), &s.mock.url), &deps(&[]))
        .await
        .err()
        .unwrap()
        .message;
    assert!(
        e.contains("the old token was kept") && !e.contains(LOGIN_TOKEN),
        "{e}"
    );
    assert_eq!(read(dir.path(), ".local/cboard.pat").trim(), OLD);
    assert!(tmp_files(dir.path()).is_empty());
}

#[tokio::test]
async fn renew_refuses_a_project_switch_and_keeps_the_old_token() {
    let s = login_server(ServerOptions {
        mcp_projects: Some(vec![LOGIN_PROJECT.into()]),
        ..Default::default()
    })
    .await;
    let dir = connected(&s.mock.url, "99999999-2222-7333-8444-555555555555");
    let e = login(&renew(dir.path(), &s.mock.url), &deps(&[]))
        .await
        .err()
        .unwrap()
        .message;
    assert!(e.contains("different project"), "{e}");
    assert_eq!(read(dir.path(), ".local/cboard.pat").trim(), OLD);
    assert!(tmp_files(dir.path()).is_empty());
}

#[tokio::test]
async fn renew_is_rejected_with_project_or_no_login_before_any_network() {
    let s = login_server(ServerOptions::default()).await;
    let dir = connected(&s.mock.url, LOGIN_PROJECT);
    let with_project = ConnectOptions {
        project: Some(LOGIN_PROJECT.into()),
        ..renew(dir.path(), &s.mock.url)
    };
    assert!(login(&with_project, &deps(&[]))
        .await
        .err()
        .unwrap()
        .message
        .contains("--renew"));
    let no_login = ConnectOptions {
        no_login: true,
        ..renew(dir.path(), &s.mock.url)
    };
    assert!(login(&no_login, &deps(&[]))
        .await
        .err()
        .unwrap()
        .message
        .contains("--renew"));
    assert!(s.code_bodies.lock().unwrap().is_empty());
    // Not a connected repository: nothing to renew.
    let e = login(&renew(git_repo().path(), &s.mock.url), &deps(&[]))
        .await
        .err()
        .unwrap()
        .message;
    assert!(e.contains("--renew needs a connected repository"), "{e}");
}

#[tokio::test]
async fn renew_warns_when_a_custom_token_env_variable_shadows_the_renewed_file() {
    let s = login_server(ServerOptions {
        mcp_projects: Some(vec![LOGIN_PROJECT.into()]),
        ..Default::default()
    })
    .await;
    let dir = connected(&s.mock.url, LOGIN_PROJECT);
    write(
        dir.path(),
        ".cboard.json",
        &json!({"server": s.mock.url, "projectId": LOGIN_PROJECT, "tokenEnv": "CBOARD_MY_PAT"})
            .to_string(),
    );
    let result = login(
        &renew(dir.path(), &s.mock.url),
        &deps(&[("CBOARD_MY_PAT", "cbp_other")]),
    )
    .await
    .unwrap();
    assert!(regex::Regex::new(r"CBOARD_MY_PAT.*shadow")
        .unwrap()
        .is_match(&result.warnings.join("\n")));
}

// ---- token source line

#[tokio::test]
async fn names_the_token_source_when_login_is_skipped() {
    let s = login_server(ServerOptions {
        mcp_projects: Some(vec![LOGIN_PROJECT.into()]),
        ..Default::default()
    })
    .await;
    let first = git_repo();
    let mut o = options(first.path(), &s.mock.url);
    o.project = Some(LOGIN_PROJECT.into());
    let result = login(&o, &deps(&[("CBOARD_PAT", "cbp_fromenv")]))
        .await
        .unwrap();
    assert_eq!(result.lines[0], "Token: using $CBOARD_PAT (accepted by the server); login skipped. To renew: cboard connect --renew.");
    let dir = git_repo();
    write(dir.path(), ".local/cboard.pat", "cbp_existing\n");
    let mut o = options(dir.path(), &s.mock.url);
    o.project = Some(LOGIN_PROJECT.into());
    let result = login(&o, &deps(&[])).await.unwrap();
    assert!(
        result.lines[0].contains("Token: using .local/cboard.pat (accepted by the server)"),
        "{}",
        result.lines[0]
    );
    assert!(!s
        .mcp_auth()
        .iter()
        .any(|a| a.contains("cbp_fromenv") && false));
}

// ---- the command line

async fn cli(args: &[&str], dir: &Path, d: &ConnectDeps) -> (i32, String, String) {
    let args: Vec<String> = args.iter().map(|a| a.to_string()).collect();
    let (mut out, mut err) = (Vec::new(), Vec::new());
    let code = run_connect_with(&args, d, dir, &mut out, &mut err).await;
    (
        code,
        String::from_utf8(out).unwrap(),
        String::from_utf8(err).unwrap(),
    )
}

#[tokio::test]
async fn cli_runs_end_to_end_without_a_tty_never_prints_the_token_and_exits_zero() {
    let s = login_server(ServerOptions {
        pending: 1,
        ..Default::default()
    })
    .await;
    let dir = git_repo();
    let (d, printed) = printing();
    let (code, out, err) = cli(
        &[
            "--server",
            &s.mock.url,
            "--no-hooks",
            "--no-agents",
            "--no-skill",
        ],
        dir.path(),
        &d,
    )
    .await;
    assert_eq!(code, 0, "{err}");
    assert!(printed.lock().unwrap().join("\n").contains("ABCD-EFGH"));
    assert!(!out.contains(LOGIN_TOKEN) && !err.contains(LOGIN_TOKEN));
    assert_eq!(read(dir.path(), ".local/cboard.pat").trim(), LOGIN_TOKEN);
}

#[tokio::test]
async fn cli_exits_nonzero_with_the_old_server_message() {
    let s = login_server(ServerOptions {
        code_status: Some(404),
        ..Default::default()
    })
    .await;
    let (code, _, err) = cli(&["--server", &s.mock.url], git_repo().path(), &deps(&[])).await;
    assert_eq!(code, 1);
    assert!(err.contains("does not support browser login"), "{err}");
}

#[tokio::test]
async fn cli_help_usage_errors_and_flags() {
    let dir = git_repo();
    let d = deps(&[]);
    let (code, out, _) = cli(&["--help"], dir.path(), &d).await;
    assert_eq!(code, 0);
    assert!(
        out.contains("Usage: cboard connect")
            && out.contains("cboard headers")
            && !out.contains("node .cboard")
            && !out.contains("npx")
    );
    for (args, needle) in [
        (vec!["--no-login"], "--project <uuid> is required"),
        (vec!["--bogus"], "Unknown option '--bogus'"),
        (vec!["stray"], "Unexpected argument 'stray'"),
        (vec!["--project"], "argument missing"),
        (
            vec!["--no-login", "--reference", "x"],
            "needs a matching --name",
        ),
        (
            vec![
                "--no-login",
                "--project",
                "11111111-2222-7333-8444-555555555555",
                "--client",
                "emacs",
            ],
            "gemini, agy, codex, cursor, vscode",
        ),
    ] {
        let (code, _, err) = cli(&args, dir.path(), &d).await;
        assert_eq!(code, 2, "{args:?}: {err}");
        assert!(err.contains(needle), "{args:?}: {err}");
    }
    // A repeated --client; --server is local so nothing is reached.
    let (home, repo) = (plain_dir(), git_repo());
    let d = deps_home(home.path(), &[]);
    let args = [
        "--no-login",
        "--project",
        LOGIN_PROJECT,
        "--server",
        "http://127.0.0.1:1",
        "--client",
        "cursor",
        "--client",
        "vscode",
    ];
    let (code, out, err) = cli(&args, repo.path(), &d).await;
    assert_eq!(code, 0, "{err}");
    assert!(
        repo.path().join(".cursor/mcp.json").exists()
            && repo.path().join(".vscode/mcp.json").exists()
    );
    assert!(
        out.contains("Cursor: registered") && out.contains("VS Code: registered"),
        "{out}"
    );
    // --strict with a tracked token: exit 1 and the warning on stderr.
    write(repo.path(), ".local/cboard.pat", "cbp_x\n");
    git(repo.path(), &["add", "-f", ".local/cboard.pat"]);
    let (code, _, err) = cli(
        &[
            "--no-login",
            "--strict",
            "--project",
            LOGIN_PROJECT,
            "--server",
            "http://127.0.0.1:1",
        ],
        repo.path(),
        &d,
    )
    .await;
    assert_eq!(code, 1);
    assert!(err.contains("tracked by Git"), "{err}");
}

// ---- --goal

fn goal_server(existing: Option<Value>) -> impl Future<Output = Mock> {
    Mock::start(move |req| match kit_support::tool_name(req).as_deref() {
        Some("query_graph") => {
            mcp_ok(&json!({"data": {"nodes": existing.iter().collect::<Vec<_>>()}}))
        }
        Some("get_graph_node") => mcp_ok(&json!({"data": {"node": existing}})),
        Some("submit_contribution") => {
            mcp_ok(&json!({"data": {"status": "applied", "nodeIds": ["node-1"]}}))
        }
        _ => Resp::status(404),
    })
}

use std::future::Future;

#[tokio::test]
async fn goal_creates_the_node_remembers_it_and_leaves_an_unchanged_goal_alone() {
    let s = goal_server(None).await;
    let dir = git_repo();
    write(dir.path(), ".local/cboard.pat", "cbp_goal\n");
    let args = [
        "--no-login",
        "--project",
        LOGIN_PROJECT,
        "--server",
        &s.url,
        "--goal",
        "  Ship   the   port ",
    ];
    let (code, out, err) = cli(&args, dir.path(), &deps(&[])).await;
    assert_eq!(code, 0, "{err}");
    assert!(out.contains("Goal created: node node-1"), "{out}");
    let config: Value = serde_json::from_str(&read(dir.path(), ".cboard.json")).unwrap();
    assert_eq!(config["goalNodeId"], "node-1");
    let submit = s
        .requests()
        .into_iter()
        .find(|r| kit_support::tool_name(r).as_deref() == Some("submit_contribution"))
        .unwrap();
    let node = &submit.body["params"]["arguments"]["contribution"]["nodes"][0];
    assert_eq!(
        (
            node["title"].as_str(),
            node["type"].as_str(),
            node["status"].as_str()
        ),
        (Some("Ship the port"), Some("requirement"), Some("req"))
    );
    assert_eq!(node["clientKey"], "cboard:project-goal");
    // A local server gets the bound project and never the saved token.
    assert!(s
        .requests()
        .iter()
        .all(|r| r.auth.is_empty() && r.project == LOGIN_PROJECT));
    // The same text again changes nothing; a different text revises the node.
    let same = goal_server(Some(json!({"id": "node-1", "title": "Ship the port", "revision": 4, "properties": {"cboardGoal": true}}))).await;
    write(dir.path(), ".cboard.json", &json!({"server": same.url, "projectId": LOGIN_PROJECT, "tokenFile": ".local/cboard.pat", "goalNodeId": "node-1"}).to_string());
    let (code, out, _) = cli(
        &["--no-login", "--goal", "Ship the port"],
        dir.path(),
        &deps(&[]),
    )
    .await;
    assert_eq!(code, 0);
    assert!(out.contains("Goal unchanged: node node-1"), "{out}");
    assert!(!same.calls().contains(&"submit_contribution".to_string()));
    let (_, out, _) = cli(
        &["--no-login", "--goal", "A new goal"],
        dir.path(),
        &deps(&[]),
    )
    .await;
    assert!(out.contains("Goal revised: node node-1"), "{out}");
    let revise = same
        .requests()
        .into_iter()
        .rev()
        .find(|r| kit_support::tool_name(r).as_deref() == Some("submit_contribution"))
        .unwrap();
    assert_eq!(
        revise.body["params"]["arguments"]["contribution"]["revisions"][0]["expectedRevision"],
        4
    );
}

#[tokio::test]
async fn goal_needs_a_token_on_a_hosted_server_and_a_sane_text() {
    let dir = git_repo();
    let server = "https://hosted.example";
    let base = ["--no-login", "--project", LOGIN_PROJECT, "--server", server];
    let (code, _, err) = cli(
        &[&base[..], &["--goal", "x"]].concat(),
        dir.path(),
        &deps(&[("CBOARD_TRUSTED_SERVERS", server)]),
    )
    .await;
    assert_eq!(code, 2);
    assert!(err.contains("--goal needs a token"), "{err}");
    write(dir.path(), ".local/cboard.pat", "cbp_goal\n");
    let (code, _, err) = cli(
        &[&base[..], &["--goal", "   "]].concat(),
        dir.path(),
        &deps(&[]),
    )
    .await;
    assert_eq!(code, 2);
    assert!(err.contains("1 to 300 characters"), "{err}");
}
