//! Agent DX: `cboard headers` and `brief` outside and inside bound repositories, `cboard init`'s
//! repository side and `cboard setup` over a fake home directory.

use std::path::Path;
use std::time::{Duration, Instant};

use cboard_context::kit::brief::{brief_in, parse_brief_args, BriefArgs, BriefFormat};
use cboard_context::kit::headers::headers_result;
use cboard_context::kit::init::{
    bind_repository, existing_binding, install_sync_hook, repo_name_from_remote, repo_root,
};
use cboard_context::kit::setup::{plan, run_setup_in, Action, SetupOptions};
use serde_json::{json, Value};

const PROJECT: &str = "019A4000-0000-7000-8000-000000000011";

fn no_env(_: &str) -> Option<String> {
    None
}

fn env_with(
    pairs: &'static [(&'static str, &'static str)],
) -> impl Fn(&str) -> Option<String> + Sync {
    move |k| {
        pairs
            .iter()
            .find(|(n, _)| *n == k)
            .map(|(_, v)| (*v).to_string())
    }
}

fn repo(config: Option<Value>) -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir(dir.path().join(".git")).unwrap();
    if let Some(c) = config {
        std::fs::write(dir.path().join(".cboard.json"), c.to_string()).unwrap();
    }
    dir
}

/// Refuses connections: nothing listens on port 1, and the system never gives it to another test.
const CLOSED_PORT: u16 = 1;

// --- headers ---

#[test]
fn headers_are_empty_json_outside_a_bound_repository() {
    let dir = tempfile::tempdir().unwrap();
    let r = headers_result(&no_env, dir.path(), None);
    assert_eq!(
        (r.code, r.stdout.as_deref(), r.stderr),
        (0, Some("{}"), None)
    );
    // Also with a reference asked for: a folder that is not bound has none.
    assert_eq!(headers_result(&no_env, dir.path(), Some("docs")).code, 0);
}

#[test]
fn a_local_server_gets_the_project_header_and_no_token() {
    let dir = repo(Some(
        json!({"server": "http://127.0.0.1:3847", "projectId": PROJECT}),
    ));
    let r = headers_result(&no_env, dir.path(), None);
    assert_eq!(r.code, 0);
    let out: Value = serde_json::from_str(r.stdout.as_deref().unwrap()).unwrap();
    assert_eq!(
        out,
        json!({"X-Cboard-Project": PROJECT.to_ascii_lowercase()})
    );
    // A leftover token does not turn it into a Bearer header.
    let pat = env_with(&[("CBOARD_PAT", "secret")]);
    let r = headers_result(&pat, dir.path(), None);
    assert!(!r.stdout.unwrap().contains("secret"));
    // A subdirectory finds the repository's config.
    let sub = dir.path().join("a").join("b");
    std::fs::create_dir_all(&sub).unwrap();
    assert_eq!(headers_result(&no_env, &sub, None).code, 0);
    assert!(headers_result(&no_env, &sub, None)
        .stdout
        .unwrap()
        .contains("X-Cboard-Project"));
}

#[test]
fn a_local_repository_without_a_project_gets_empty_json() {
    let dir = repo(Some(json!({"server": "http://127.0.0.1:3847"})));
    let r = headers_result(&no_env, dir.path(), None);
    assert_eq!((r.code, r.stdout.as_deref()), (0, Some("{}")));
}

#[test]
fn a_hosted_server_still_gets_its_bearer_token_or_an_error() {
    let dir = repo(Some(
        json!({"server": "https://cboard.example", "projectId": PROJECT}),
    ));
    let trusted = env_with(&[
        ("CBOARD_TRUSTED_SERVERS", "https://cboard.example"),
        ("CBOARD_PAT", "tok"),
    ]);
    let r = headers_result(&trusted, dir.path(), None);
    assert_eq!(
        r.stdout.as_deref(),
        Some("{\"Authorization\":\"Bearer tok\"}")
    );
    let no_token = env_with(&[("CBOARD_TRUSTED_SERVERS", "https://cboard.example")]);
    let r = headers_result(&no_token, dir.path(), None);
    assert_eq!(r.code, 1);
    assert!(r.stdout.is_none());
}

// --- brief ---

#[test]
fn brief_options_parse() {
    let a = |s: &[&str]| s.iter().map(|x| x.to_string()).collect::<Vec<_>>();
    assert_eq!(parse_brief_args(&a(&[])).unwrap(), BriefArgs::default());
    assert_eq!(BriefArgs::default().format, BriefFormat::Claude);
    let plain = parse_brief_args(&a(&["--format", "plain", "--wait"])).unwrap();
    assert_eq!((plain.format, plain.wait), (BriefFormat::Plain, true));
    assert_eq!(
        parse_brief_args(&a(&["--format=claude"])).unwrap().format,
        BriefFormat::Claude
    );
    assert!(parse_brief_args(&a(&["--format", "xml"])).is_err());
    assert!(parse_brief_args(&a(&["--format"])).is_err());
    assert!(parse_brief_args(&a(&["--nope"])).is_err());
}

#[tokio::test]
async fn brief_is_silent_outside_a_bound_repository() {
    let dir = tempfile::tempdir().unwrap();
    for format in [BriefFormat::Claude, BriefFormat::Plain] {
        let args = BriefArgs {
            format,
            wait: false,
        };
        assert_eq!(brief_in(dir.path(), &args).await, None);
    }
}

#[tokio::test]
async fn brief_fails_fast_when_the_local_server_is_down_and_formats_the_fallback() {
    let port = CLOSED_PORT;
    let dir = repo(Some(json!({
        "server": format!("http://127.0.0.1:{port}"),
        "projectId": PROJECT,
    })));
    let started = Instant::now();
    let claude = brief_in(dir.path(), &BriefArgs::default()).await.unwrap();
    let plain = brief_in(
        dir.path(),
        &BriefArgs {
            format: BriefFormat::Plain,
            wait: false,
        },
    )
    .await
    .unwrap();
    // Two briefs, each well under the 15 s wait a hook used to spend on a server that is not there.
    assert!(
        started.elapsed() < Duration::from_secs(14),
        "{:?}",
        started.elapsed()
    );

    let hook: Value = serde_json::from_str(&claude).expect("claude format is hook JSON");
    assert_eq!(hook["hookSpecificOutput"]["hookEventName"], "SessionStart");
    let context = hook["hookSpecificOutput"]["additionalContext"]
        .as_str()
        .unwrap();
    assert!(
        context.starts_with("cboard graph brief unavailable"),
        "{context}"
    );
    assert!(hook["systemMessage"]
        .as_str()
        .unwrap()
        .starts_with("Warning:"));

    // Plain: the same text, no JSON envelope, the warning is its first line.
    assert_eq!(plain, context);
    assert!(serde_json::from_str::<Value>(&plain).is_err());
}

fn run_git(cwd: &Path, args: &[&str]) -> String {
    let out = std::process::Command::new("git")
        .args(args)
        .current_dir(cwd)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "git {:?} failed: {}",
        args,
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).trim().to_string()
}

#[tokio::test]
async fn brief_emits_stale_head_warning_when_synced_differs_and_omits_when_equal() {
    use axum::{
        extract::State,
        http::header::CONTENT_TYPE,
        routing::{get, post},
        Router,
    };
    use std::sync::{Arc, Mutex};

    let synced: Arc<Mutex<Option<String>>> = Arc::new(Mutex::new(Some(
        "1111111222222233333334444444555555566666".to_string(),
    )));
    let app = Router::new()
        .route("/healthz", get(|| async { "ok" }))
        .route(
            "/mcp",
            post(
                |State(synced): State<Arc<Mutex<Option<String>>>>, body: String| async move {
                    let req: Value = serde_json::from_str(&body).unwrap_or(Value::Null);
                    let name = req["params"]["name"].as_str().unwrap_or_default();
                    let payload = match name {
                        "whoami" => json!({
                            "data": {
                                "project": {"id": PROJECT.to_ascii_lowercase(), "title": "Brief Repo"},
                                "scopes": ["graph:read", "graph:write"],
                                "readOnly": false
                            }
                        }),
                        "query_graph" => {
                            let types = req["params"]["arguments"]["types"].as_array();
                            let is_repo = types.is_some_and(|t| t.iter().any(|v| v == "repository"));
                            if is_repo {
                                let guard = synced.lock().unwrap();
                                match guard.as_deref() {
                                    Some(sha) => json!({
                                        "data": {
                                            "nodes": [{"id": "repo-1", "provenance": [{"commit": sha}]}]
                                        }
                                    }),
                                    None => json!({"data": {"nodes": []}}),
                                }
                            } else {
                                json!({"data": {"nodes": []}})
                            }
                        }
                        "graph_activity" => json!({"data": {"revision": 1, "items": []}}),
                        _ => json!({"data": {}}),
                    };
                    let resp = json!({
                        "jsonrpc": "2.0",
                        "id": req["id"],
                        "result": {"content": [{"type": "text", "text": payload.to_string()}]}
                    });
                    ([(CONTENT_TYPE, "application/json")], resp.to_string())
                },
            ),
        )
        .with_state(Arc::clone(&synced));

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });

    let dir = tempfile::tempdir().unwrap();
    run_git(dir.path(), &["init"]);
    run_git(dir.path(), &["config", "user.email", "test@example.com"]);
    run_git(dir.path(), &["config", "user.name", "Test"]);
    run_git(dir.path(), &["commit", "--allow-empty", "-m", "init"]);
    let head = run_git(dir.path(), &["rev-parse", "HEAD"]);
    let head_short = &head[..7];

    std::fs::write(
        dir.path().join(".cboard.json"),
        json!({
            "server": format!("http://127.0.0.1:{port}"),
            "projectId": PROJECT.to_ascii_lowercase(),
        })
        .to_string(),
    )
    .unwrap();

    // 1. Synced commit differs from HEAD -> warning present in both plain and claude formats.
    let expected = format!("Graph stale: synced 1111111 vs HEAD {head_short} — run 'cboard sync'.");
    let plain = brief_in(
        dir.path(),
        &BriefArgs {
            format: BriefFormat::Plain,
            wait: false,
        },
    )
    .await
    .unwrap();
    assert!(plain.contains(&expected), "{plain}");

    let claude = brief_in(dir.path(), &BriefArgs::default()).await.unwrap();
    let hook: Value = serde_json::from_str(&claude).unwrap();
    let context = hook["hookSpecificOutput"]["additionalContext"]
        .as_str()
        .unwrap();
    assert!(context.contains(&expected), "{context}");

    // 2. Synced commit matches HEAD -> warning omitted in both formats.
    *synced.lock().unwrap() = Some(head.clone());
    let plain_eq = brief_in(
        dir.path(),
        &BriefArgs {
            format: BriefFormat::Plain,
            wait: false,
        },
    )
    .await
    .unwrap();
    assert!(!plain_eq.contains("Graph stale:"), "{plain_eq}");

    let claude_eq = brief_in(dir.path(), &BriefArgs::default()).await.unwrap();
    assert!(!claude_eq.contains("Graph stale:"), "{claude_eq}");

    // 3. No synced commit recorded -> warning omitted.
    *synced.lock().unwrap() = None;
    let plain_none = brief_in(
        dir.path(),
        &BriefArgs {
            format: BriefFormat::Plain,
            wait: false,
        },
    )
    .await
    .unwrap();
    assert!(!plain_none.contains("Graph stale:"), "{plain_none}");
}

#[test]
fn init_sync_hook_creates_preserves_is_idempotent_and_works_in_worktree() {
    let dir = tempfile::tempdir().unwrap();
    run_git(dir.path(), &["init"]);
    run_git(dir.path(), &["config", "user.email", "test@example.com"]);
    run_git(dir.path(), &["config", "user.name", "Test"]);
    run_git(dir.path(), &["commit", "--allow-empty", "-m", "init"]);

    // 1. Fresh install creates post-commit with shebang, marked block, LF endings, no BOM.
    let first = install_sync_hook(dir.path()).unwrap();
    assert!(first.changed);
    let raw = std::fs::read(&first.path).unwrap();
    assert!(
        !raw.starts_with(&[0xEF, 0xBB, 0xBF]),
        "hook must not have BOM"
    );
    let text = String::from_utf8(raw.clone()).unwrap();
    assert!(!text.contains("\r\n"), "hook must use LF endings");
    assert!(text.starts_with("#!/bin/sh\n"), "{text}");
    assert!(text.contains("# cboard:begin sync-hook"), "{text}");
    assert!(text.contains("# cboard:end sync-hook"), "{text}");
    assert!(text.contains("cboard sync"), "{text}");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(&first.path).unwrap().permissions().mode();
        assert_ne!(mode & 0o111, 0, "hook must be executable on Unix");
    }

    // 2. Re-running is idempotent.
    let second = install_sync_hook(dir.path()).unwrap();
    assert!(!second.changed);
    assert_eq!(std::fs::read(&second.path).unwrap(), raw);

    // 3. Pre-existing hook content is preserved and re-run stays idempotent.
    std::fs::write(&first.path, "#!/bin/sh\necho custom-hook\n").unwrap();
    let merged = install_sync_hook(dir.path()).unwrap();
    assert!(merged.changed);
    let merged_text = std::fs::read_to_string(&merged.path).unwrap();
    assert!(merged_text.contains("echo custom-hook"), "{merged_text}");
    assert_eq!(merged_text.matches("# cboard:begin sync-hook").count(), 1);
    let merged_again = install_sync_hook(dir.path()).unwrap();
    assert!(!merged_again.changed);

    // 4. Linked git worktree resolves to the common hooks directory via git rev-parse --git-path.
    let wt_parent = tempfile::tempdir().unwrap();
    let wt_dir = wt_parent.path().join("linked-wt");
    run_git(
        dir.path(),
        &[
            "worktree",
            "add",
            "-b",
            "wt-branch",
            wt_dir.to_str().unwrap(),
        ],
    );
    std::fs::remove_file(&first.path).unwrap();
    let wt_hook = install_sync_hook(&wt_dir).unwrap();
    assert!(wt_hook.changed);
    assert!(wt_hook.path.exists());
    assert_eq!(
        std::fs::canonicalize(&wt_hook.path).unwrap(),
        std::fs::canonicalize(&first.path).unwrap()
    );
    let wt_text = std::fs::read_to_string(&wt_hook.path).unwrap();
    assert!(wt_text.contains("# cboard:begin sync-hook"), "{wt_text}");
}

#[test]
fn init_sync_hook_auto_excludes_untracked_in_tree_hooks_and_skips_tracked() {
    let dir = tempfile::tempdir().unwrap();
    run_git(dir.path(), &["init"]);
    run_git(dir.path(), &["config", "user.email", "test@example.com"]);
    run_git(dir.path(), &["config", "user.name", "Test"]);
    run_git(dir.path(), &["commit", "--allow-empty", "-m", "init"]);
    run_git(dir.path(), &["config", "core.hooksPath", ".githooks"]);

    // 1. Untracked in-tree hook is created and auto-excluded via info/exclude so git status is clean.
    let first = install_sync_hook(dir.path()).unwrap();
    assert!(first.changed);
    assert!(dir.path().join(".githooks/post-commit").exists());
    let exclude_path = dir.path().join(".git/info/exclude");
    let exclude_raw = std::fs::read(&exclude_path).unwrap();
    assert!(!exclude_raw.starts_with(&[0xEF, 0xBB, 0xBF]));
    let exclude = String::from_utf8(exclude_raw).unwrap();
    assert!(!exclude.contains("\r\n"));
    assert_eq!(
        exclude
            .lines()
            .filter(|l| l.trim() == ".githooks/post-commit")
            .count(),
        1,
        "{exclude}"
    );
    assert_eq!(run_git(dir.path(), &["status", "--porcelain"]), "");

    // 2. Re-running is idempotent: no duplicate line in info/exclude.
    let second = install_sync_hook(dir.path()).unwrap();
    assert!(!second.changed);
    let exclude_after = std::fs::read_to_string(&exclude_path).unwrap();
    assert_eq!(exclude_after, exclude);

    // 3. When the in-tree hook is already tracked in Git, info/exclude is NOT modified.
    std::fs::write(&exclude_path, "# clean exclude\n").unwrap();
    run_git(dir.path(), &["add", "-f", ".githooks/post-commit"]);
    run_git(dir.path(), &["commit", "-m", "track post-commit"]);
    // Modify hook slightly so install_sync_hook runs through the full update path.
    std::fs::write(
        dir.path().join(".githooks/post-commit"),
        "#!/bin/sh\necho tracked\n",
    )
    .unwrap();
    let tracked = install_sync_hook(dir.path()).unwrap();
    assert!(tracked.changed);
    assert_eq!(
        std::fs::read_to_string(&exclude_path).unwrap(),
        "# clean exclude\n"
    );
}

// --- init (repository side) ---

#[test]
fn repo_names_come_from_the_remote_url() {
    for (url, name) in [
        ("https://github.com/codyn06/cboard.git", "cboard"),
        ("git@github.com:o/my-repo.git", "my-repo"),
        ("/srv/git/thing/", "thing"),
        ("C:\\src\\proj", "proj"),
    ] {
        assert_eq!(repo_name_from_remote(url).as_deref(), Some(name), "{url}");
    }
    assert_eq!(repo_name_from_remote("  "), None);
}

#[test]
fn bind_writes_only_the_config_and_the_cache_ignores() {
    let dir = repo(None);
    std::fs::write(dir.path().join(".gitignore"), "target\n").unwrap();
    let before: Vec<_> = std::fs::read_dir(dir.path())
        .unwrap()
        .map(|e| e.unwrap().file_name())
        .collect();
    assert!(existing_binding(dir.path()).is_none());

    let bound = bind_repository(dir.path(), "http://127.0.0.1:3847", PROJECT).unwrap();
    assert_eq!(bound.ignored.len(), 2);
    let config: Value =
        serde_json::from_str(&std::fs::read_to_string(dir.path().join(".cboard.json")).unwrap())
            .unwrap();
    assert_eq!(config["server"], "http://127.0.0.1:3847");
    assert_eq!(config["projectId"], PROJECT.to_ascii_lowercase());
    let ignore = std::fs::read_to_string(dir.path().join(".gitignore")).unwrap();
    assert!(
        ignore.starts_with("target\n") && ignore.contains(".cboard/brief-cache.json"),
        "{ignore}"
    );
    // Nothing else appears: no .mcp.json, .claude/, AGENTS.md.
    let mut after: Vec<_> = std::fs::read_dir(dir.path())
        .unwrap()
        .map(|e| e.unwrap().file_name())
        .collect();
    after.sort();
    let mut expected = before;
    expected.push(".cboard.json".into());
    expected.sort();
    assert_eq!(after, expected);

    // Binding again changes nothing; the binding is found from a subdirectory.
    let again = bind_repository(dir.path(), "http://127.0.0.1:3847", PROJECT).unwrap();
    assert!(again.ignored.is_empty());
    assert_eq!(
        std::fs::read_to_string(dir.path().join(".gitignore")).unwrap(),
        ignore
    );
    let sub = dir.path().join("src");
    std::fs::create_dir(&sub).unwrap();
    assert_eq!(
        existing_binding(&repo_root(&sub)).unwrap().0,
        PROJECT.to_ascii_lowercase()
    );
    assert_eq!(repo_root(&sub), dir.path());
}

// --- setup ---

fn write(path: impl AsRef<Path>, text: &str) {
    let path = path.as_ref();
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, text).unwrap();
}

fn read(path: impl AsRef<Path>) -> String {
    std::fs::read_to_string(path).unwrap()
}

fn json_of(path: impl AsRef<Path>) -> Value {
    serde_json::from_str(&read(path)).unwrap()
}

fn fake_home() -> tempfile::TempDir {
    let h = tempfile::tempdir().unwrap();
    let p = h.path();
    write(
        p.join(".claude.json"),
        &json!({"numStartups": 7, "mcpServers": {"other": {"command": "x"}}}).to_string(),
    );
    write(
        p.join(".claude/settings.json"),
        &json!({
            "model": "sonnet",
            "permissions": {"deny": ["Agent(Plan)"]},
            "env": {"A": "1"},
            "hooks": {
                "SessionStart": [
                    {"matcher": "startup", "hooks": [{"type": "command", "command": "other-tool"}]},
                    {"hooks": [
                        {"type": "command", "command": "cboard brief || true", "timeout": 60},
                        {"type": "command", "command": "cboard brief"}
                    ]}
                ],
                "Stop": [{"hooks": [{"type": "command", "command": "stop-it"}]}]
            }
        })
        .to_string(),
    );
    write(
        p.join(".gemini/config/mcp_config.json"),
        &json!({"mcpServers": {"cboard": {"serverUrl": "http://127.0.0.1:3847/mcp"}, "blender": {"command": "uvx"}}}).to_string(),
    );
    write(
        p.join(".gemini/config/hooks.json"),
        &json!({"agentkit": {"SessionStart": [{"type": "command", "command": "python mode.py", "timeout": 10}]}}).to_string(),
    );
    write(
        p.join(".codex/config.toml"),
        "model = \"x\"\n\n[mcp_servers.node_repl]\ncommand = 'node'\n\n[mcp_servers.cboard]\nurl = \"http://127.0.0.1:3847/mcp\"\n\n[mcp_servers.cboard.env]\nA = \"1\"\n\n[mcp_servers.cboard-roblox]\nurl = \"https://x/mcp\"\n\n# cboard:begin\n[mcp_servers.cboard]\nurl = \"http://127.0.0.1:3847/mcp\"\nhttp_headers_helper = \"cboard headers\"\n# cboard:end\n",
    );
    write(p.join(".codex/hooks.json"), "{\"hooks\": {}}");
    h
}

#[test]
fn setup_dry_run_reports_the_plan_and_writes_nothing() {
    let home = fake_home();
    let snapshot = |h: &Path| {
        [
            "\\.claude.json",
            "\\.claude/settings.json",
            "\\.gemini/config/hooks.json",
            "\\.codex/config.toml",
        ]
        .map(|f| read(format!("{}{}", h.display(), f.replace('\\', "/"))))
    };
    let before = snapshot(home.path());
    let (found, changes) = run_setup_in(&SetupOptions {
        home: home.path().into(),
        dry_run: true,
        exe: "cboard".into(),
    })
    .unwrap();
    assert_eq!(found, ["Claude Code", "Antigravity", "Codex"]);
    assert!(changes.iter().any(|c| c.action == Action::Update));
    assert!(
        changes.iter().any(|c| c.action == Action::Create),
        "the skills are new"
    );
    assert_eq!(snapshot(home.path()), before);
    assert!(!home.path().join(".agents").exists());
    assert!(!home.path().join(".claude/skills").exists());
}

#[test]
fn setup_merges_every_target_and_keeps_the_rest() {
    let home = fake_home();
    let p = home.path();
    run_setup_in(&SetupOptions {
        home: p.into(),
        dry_run: false,
        exe: "cboard".into(),
    })
    .unwrap();

    // Claude Code: stdio server, other servers and keys kept.
    let claude = json_of(p.join(".claude.json"));
    assert_eq!(
        claude["mcpServers"]["cboard"],
        json!({"command": "cboard", "args": ["mcp"]})
    );
    assert_eq!(claude["mcpServers"]["other"], json!({"command": "x"}));
    assert_eq!(claude["numStartups"], 7);
    let settings = json_of(p.join(".claude/settings.json"));
    assert_eq!(
        (&settings["model"], &settings["env"]["A"]),
        (&json!("sonnet"), &json!("1"))
    );
    assert_eq!(settings["permissions"]["deny"], json!(["Agent(Plan)"]));
    assert_eq!(
        settings["hooks"]["Stop"][0]["hooks"][0]["command"],
        "stop-it"
    );
    let start = settings["hooks"]["SessionStart"].to_string();
    assert_eq!(start.matches("cboard brief").count(), 1, "{start}");
    assert!(start.contains("cboard brief --format claude") && start.contains("other-tool"));

    // Antigravity.
    let mcp = json_of(p.join(".gemini/config/mcp_config.json"));
    assert_eq!(
        mcp["mcpServers"]["cboard"],
        json!({"command": "cboard", "args": ["mcp"]})
    );
    assert_eq!(mcp["mcpServers"]["blender"], json!({"command": "uvx"}));
    let hooks = json_of(p.join(".gemini/config/hooks.json"));
    assert_eq!(
        hooks["agentkit"]["SessionStart"][0]["command"],
        "python mode.py"
    );
    assert_eq!(
        hooks["cboard"]["SessionStart"],
        json!([{"type": "command", "command": "cboard brief --format plain", "timeout": 60}])
    );

    // Codex: one cboard table, our block, nothing stale; hooks.json untouched.
    let toml = read(p.join(".codex/config.toml"));
    assert_eq!(toml.matches("[mcp_servers.cboard]").count(), 1, "{toml}");
    assert!(toml.contains("# cboard:begin\n[mcp_servers.cboard]\ncommand = \"cboard\"\nargs = [\"mcp\"]\n# cboard:end"), "{toml}");
    assert!(!toml.contains("http_headers_helper") && !toml.contains("X-Cboard-Project"));
    assert!(
        toml.contains("[mcp_servers.node_repl]") && toml.contains("[mcp_servers.cboard-roblox]")
    );
    assert!(!toml.contains("[mcp_servers.cboard.env]"));
    assert_eq!(read(p.join(".codex/hooks.json")), "{\"hooks\": {}}");

    // The skill, for the shared and the Claude directory, with the cleaned template.
    for dir in [".agents/skills", ".claude/skills"] {
        let skill = read(p.join(dir).join("cboard-graph/SKILL.md"));
        assert!(skill.contains("owner/repo") && !skill.contains("codyn06"));
        assert!(skill.contains("omits `project_id`"));
    }
}

#[test]
fn setup_keeps_the_codex_trust_block_that_connect_wrote() {
    let trust = "# cboard:begin trust abcd1234\n[projects.'C:\\r']\ntrust_level = \"trusted\"\n# cboard:end trust abcd1234\n";
    let own = "# cboard:begin\n[mcp_servers.cboard]\nurl = \"old\"\n# cboard:end\n";
    for before in [
        trust.to_string(),
        format!("{trust}\n{own}"),
        format!("{own}\n{trust}"),
        // A hand-written table right before the block must not take its begin marker along.
        format!("[mcp_servers.cboard]\nurl = \"x\"\n{trust}"),
        // A begin marker without its end must not swallow what follows it.
        format!("# cboard:begin\n{trust}\n{own}"),
    ] {
        let home = tempfile::tempdir().unwrap();
        let path = home.path().join(".codex/config.toml");
        write(path.clone(), &before);
        let opts = SetupOptions {
            home: home.path().into(),
            dry_run: false,
            exe: "cboard".into(),
        };
        run_setup_in(&opts).unwrap();
        let after = read(path.clone());
        assert!(after.contains(trust), "{before}\n=>\n{after}");
        assert_eq!(after.matches("[mcp_servers.cboard]").count(), 1, "{after}");
        assert!(after.contains("command = \"cboard\"") && !after.contains("url ="));
        run_setup_in(&opts).unwrap();
        assert_eq!(read(path), after);
    }
}

#[test]
fn setup_is_idempotent_and_writes_no_bom() {
    let home = fake_home();
    let opts = SetupOptions {
        home: home.path().into(),
        dry_run: false,
        exe: "cboard".into(),
    };
    run_setup_in(&opts).unwrap();
    let files: Vec<_> = [
        ".claude.json",
        ".claude/settings.json",
        ".gemini/config/mcp_config.json",
        ".gemini/config/hooks.json",
        ".codex/config.toml",
        ".agents/skills/cboard-graph/SKILL.md",
        ".claude/skills/cboard-graph/SKILL.md",
    ]
    .iter()
    .map(|f| (f, std::fs::read(home.path().join(f)).unwrap()))
    .collect();
    for (f, bytes) in &files {
        assert!(!bytes.starts_with(&[0xEF, 0xBB, 0xBF]), "{f} has a BOM");
    }
    let (_, second) = run_setup_in(&opts).unwrap();
    assert!(
        second.iter().all(|c| c.action == Action::Unchanged),
        "{second:?}"
    );
    for (f, bytes) in &files {
        assert_eq!(&std::fs::read(home.path().join(f)).unwrap(), bytes, "{f}");
    }
}

#[test]
fn setup_reads_files_with_a_bom_and_stops_on_invalid_json_before_writing() {
    let home = fake_home();
    let p = home.path();
    write(p.join(".claude.json"), "\u{feff}{\"a\": 1}");
    run_setup_in(&SetupOptions {
        home: p.into(),
        dry_run: false,
        exe: "cboard".into(),
    })
    .unwrap();
    assert_eq!(json_of(p.join(".claude.json"))["a"], 1);

    // One broken file: nothing is written anywhere.
    let broken = fake_home();
    write(
        broken.path().join(".gemini/config/hooks.json"),
        "{ not json",
    );
    let codex_before = read(broken.path().join(".codex/config.toml"));
    let err = run_setup_in(&SetupOptions {
        home: broken.path().into(),
        dry_run: false,
        exe: "cboard".into(),
    })
    .unwrap_err();
    assert!(
        err.contains("hooks.json") && err.contains("nothing written"),
        "{err}"
    );
    assert_eq!(read(broken.path().join(".codex/config.toml")), codex_before);
    assert!(!broken.path().join(".claude/skills").exists());
}

#[test]
fn setup_only_touches_the_agents_it_finds() {
    let home = tempfile::tempdir().unwrap();
    assert!(plan(home.path(), Path::new("cboard")).unwrap().1.is_empty());
    std::fs::create_dir(home.path().join(".codex")).unwrap();
    let (found, changes) = plan(home.path(), Path::new("cboard")).unwrap();
    assert_eq!(found, ["Codex"]);
    assert_eq!(changes.len(), 2, "the Codex block and the shared skill");
}

#[test]
fn setup_keeps_key_order_and_every_untouched_byte() {
    let home = tempfile::tempdir().unwrap();
    let p = home.path();
    let claude_json = "{\n  \"zeta\": 1.50,\n  \"alpha\": {\"k\":  [1,2]},\n  \"mcpServers\": {\n    \"other\": {\"command\": \"x\"}\n  }\n}";
    let settings = "{\n  \"model\": \"sonnet\",\n  \"hooks\": {\n    \"Stop\": [{\"hooks\": [{\"type\": \"command\", \"command\": \"s\"}]}],\n    \"SessionStart\": [\n      {\"matcher\": \"startup\", \"hooks\": [{\"type\": \"command\", \"command\": \"t\"}]}\n    ]\n  },\n  \"env\": {\"A\": \"1\"}\n}";
    write(p.join(".claude.json"), claude_json);
    write(p.join(".claude/settings.json"), settings);
    run_setup_in(&SetupOptions {
        home: p.into(),
        dry_run: false,
        exe: "cboard".into(),
    })
    .unwrap();

    let after = read(p.join(".claude.json"));
    assert!(
        after.starts_with("{\n  \"zeta\": 1.50,\n  \"alpha\": {\"k\":  [1,2]},\n  \"mcpServers\": {\n    \"other\": {\"command\": \"x\"},\n    \"cboard\": {"),
        "{after}"
    );
    let after = read(p.join(".claude/settings.json"));
    let (head, _) = settings
        .split_once("      {\"matcher\": \"startup\"")
        .unwrap();
    assert!(after.starts_with(head), "{after}");
    assert!(after.contains("{\"matcher\": \"startup\", \"hooks\": [{\"type\": \"command\", \"command\": \"t\"}]},\n      {"), "{after}");
    assert!(after.ends_with("  \"env\": {\"A\": \"1\"}\n}"), "{after}");
    assert_eq!(
        json_of(p.join(".claude/settings.json"))["hooks"]["SessionStart"][1]["hooks"][0]["command"],
        "cboard brief --format claude"
    );
}

// --- setup: Claude Desktop ---

fn desktop_dir(home: &Path) -> std::path::PathBuf {
    home.join(if cfg!(windows) {
        "AppData/Roaming/Claude"
    } else if cfg!(target_os = "macos") {
        "Library/Application Support/Claude"
    } else {
        ".config/Claude"
    })
}

fn desktop_opts(home: &Path, dry_run: bool) -> SetupOptions {
    SetupOptions {
        home: home.into(),
        dry_run,
        exe: "/opt/c board/cboard".into(),
    }
}

#[test]
fn setup_creates_the_claude_desktop_config_with_the_absolute_command() {
    let home = tempfile::tempdir().unwrap();
    let dir = desktop_dir(home.path());
    std::fs::create_dir_all(&dir).unwrap();
    let config = dir.join("claude_desktop_config.json");

    let (found, changes) = run_setup_in(&desktop_opts(home.path(), true)).unwrap();
    assert_eq!(found, ["Claude Desktop"]);
    assert_eq!(changes.len(), 1, "the MCP entry only: {changes:?}");
    assert_eq!(changes[0].path, config);
    assert_eq!(changes[0].action, Action::Create);
    assert!(!config.exists(), "a dry run writes nothing");

    run_setup_in(&desktop_opts(home.path(), false)).unwrap();
    assert_eq!(
        json_of(&config),
        json!({"mcpServers": {"cboard": {"command": "/opt/c board/cboard", "args": ["mcp"]}}})
    );
    assert!(!home.path().join(".agents").exists());
    assert!(!home.path().join(".claude").exists());
}

#[test]
fn setup_merges_into_the_claude_desktop_config_once() {
    let home = tempfile::tempdir().unwrap();
    let config = desktop_dir(home.path()).join("claude_desktop_config.json");
    let before = "{\n  \"zeta\": 1.50,\n  \"mcpServers\": {\n    \"other\": {\"command\":  \"x\"}\n  },\n  \"alpha\": true\n}\n";
    write(&config, before);

    run_setup_in(&desktop_opts(home.path(), true)).unwrap();
    assert_eq!(read(&config), before);

    run_setup_in(&desktop_opts(home.path(), false)).unwrap();
    let after = read(&config);
    assert!(
        after.starts_with("{\n  \"zeta\": 1.50,\n  \"mcpServers\": {\n    \"other\": {\"command\":  \"x\"},\n    \"cboard\": {"),
        "{after}"
    );
    assert!(after.ends_with("\n  },\n  \"alpha\": true\n}\n"), "{after}");
    assert_eq!(
        json_of(&config)["mcpServers"]["cboard"],
        json!({"command": "/opt/c board/cboard", "args": ["mcp"]})
    );

    let (_, second) = run_setup_in(&desktop_opts(home.path(), false)).unwrap();
    assert_eq!(second[0].action, Action::Unchanged);
    assert_eq!(read(&config), after);
}

#[test]
fn setup_writes_nothing_for_claude_desktop_when_it_is_not_installed() {
    let home = fake_home();
    let (found, _) = run_setup_in(&desktop_opts(home.path(), false)).unwrap();
    assert!(!found.contains(&"Claude Desktop"), "{found:?}");
    assert!(!desktop_dir(home.path()).exists());
}

#[test]
fn setup_stops_on_an_invalid_claude_desktop_config() {
    let home = fake_home();
    let config = desktop_dir(home.path()).join("claude_desktop_config.json");
    write(&config, "{ not json");
    let err = run_setup_in(&desktop_opts(home.path(), false)).unwrap_err();
    assert!(
        err.contains("claude_desktop_config.json") && err.contains("nothing written"),
        "{err}"
    );
    assert_eq!(read(&config), "{ not json");
    assert!(!home.path().join(".claude/skills").exists());
}

#[cfg(windows)]
#[test]
fn setup_finds_the_packaged_claude_desktop() {
    let home = tempfile::tempdir().unwrap();
    let packages = home.path().join("AppData/Local/Packages");
    // Another publisher's package, and a Claude package that never ran, are left alone.
    std::fs::create_dir_all(packages.join("ClaudeNotes_x1/LocalCache/Roaming/Claude")).unwrap();
    std::fs::create_dir_all(packages.join("Claude_old/LocalCache")).unwrap();
    assert!(run_setup_in(&desktop_opts(home.path(), false))
        .unwrap()
        .1
        .is_empty());

    let dir = packages.join("Claude_pzs8sxrjxfjjc/LocalCache/Roaming/Claude");
    std::fs::create_dir_all(&dir).unwrap();
    let (found, changes) = run_setup_in(&desktop_opts(home.path(), false)).unwrap();
    assert_eq!(found, ["Claude Desktop"]);
    assert_eq!(changes.len(), 1);
    let config = json_of(dir.join("claude_desktop_config.json"));
    assert_eq!(
        config["mcpServers"]["cboard"]["command"],
        "/opt/c board/cboard"
    );

    // Both kinds installed: each app reads its own file.
    std::fs::create_dir_all(desktop_dir(home.path())).unwrap();
    let (found, changes) = run_setup_in(&desktop_opts(home.path(), false)).unwrap();
    assert_eq!(found, ["Claude Desktop"]);
    let actions: Vec<_> = changes.iter().map(|c| c.action).collect();
    assert_eq!(actions, [Action::Create, Action::Unchanged]);
}
