//! `cboard mcp` over stdio, `cboard init` and `cboard setup` as the binary runs them. Every run passes
//! `--data-dir` (a temp directory) and a `.cboard.json` naming a port nothing listens on, so no test
//! can reach a developer's running server or database.

use cboard_core::seams::{Clock, SystemClock, SystemIdGen};
use cboard_server::{build_app, ensure_local_user, ServerConfig};
use cboard_storage::{projects, Db};
use cboard_sync::scene_store::migrate_all as migrate;
use serde_json::{json, Value};
use std::{
    io::{BufRead, BufReader, Write},
    path::{Path, PathBuf},
    process::{Child, ChildStdin, ChildStdout, Command, Stdio},
    sync::Arc,
};

fn bin() -> &'static str {
    env!("CARGO_BIN_EXE_cboard")
}

fn command(cwd: &Path) -> Command {
    let mut c = Command::new(bin());
    c.current_dir(cwd);
    for var in [
        "CBOARD_GRAPH_URL",
        "CBOARD_PROJECT_ID",
        "CBOARD_PAT",
        "CBOARD_DATA_DIR",
        "CBOARD_TRUSTED_SERVERS",
    ] {
        c.env_remove(var);
    }
    c
}

/// Refuses connections: nothing listens on port 1, and the system never gives it to another test.
const CLOSED_PORT: u16 = 1;

/// A database with one project; returns (data dir, project id).
fn database(title: &str) -> (cboard_testdir::TempDir, String) {
    let dir = cboard_testdir::tempdir().unwrap();
    let db = Db::open(dir.path().join("cboard.db")).unwrap();
    migrate(&db).unwrap();
    let now = SystemClock.now();
    let user = ensure_local_user(&db, &SystemIdGen, now).unwrap();
    let id = projects::create(&db, &SystemIdGen, now, &user, title, "private").unwrap()["id"]
        .as_str()
        .unwrap()
        .to_owned();
    (dir, id)
}

fn repo(server: &str, project: Option<&str>) -> cboard_testdir::TempDir {
    let dir = cboard_testdir::tempdir().unwrap();
    let mut config = json!({"server": server});
    if let Some(p) = project {
        config["projectId"] = json!(p);
    }
    std::fs::write(dir.path().join(".cboard.json"), config.to_string()).unwrap();
    dir
}

struct Mcp {
    child: Child,
    stdin: ChildStdin,
    stdout: BufReader<ChildStdout>,
    next_id: u64,
}

impl Mcp {
    fn start(cwd: &Path, data_dir: &Path, envs: &[(&str, &str)]) -> Self {
        let mut c = command(cwd);
        c.args(["mcp", "--data-dir"]).arg(data_dir);
        c.envs(envs.iter().copied());
        Self::spawn(c)
    }

    /// Starts `cboard mcp` using `CBOARD_DATA_DIR` (not `--data-dir`), so proxying stays active
    /// while any offline fallback still stays confined to the temp directory.
    fn start_proxy(cwd: &Path, data_dir: &Path, envs: &[(&str, &str)]) -> Self {
        let mut c = command(cwd);
        c.arg("mcp");
        c.env("CBOARD_DATA_DIR", data_dir);
        c.envs(envs.iter().copied());
        Self::spawn(c)
    }

    fn spawn(mut c: Command) -> Self {
        let mut child = c
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        let stdin = child.stdin.take().unwrap();
        let stdout = BufReader::new(child.stdout.take().unwrap());
        Self {
            child,
            stdin,
            stdout,
            next_id: 1,
        }
    }

    fn send(&mut self, message: Value) {
        writeln!(self.stdin, "{message}").unwrap();
        self.stdin.flush().unwrap();
    }

    /// The next line on stdout, which must be one JSON-RPC message.
    fn read(&mut self) -> Value {
        let mut line = String::new();
        assert!(
            self.stdout.read_line(&mut line).unwrap() > 0,
            "cboard mcp closed stdout"
        );
        serde_json::from_str(&line)
            .unwrap_or_else(|e| panic!("stdout is not JSON-RPC ({e}): {line}"))
    }

    fn request(&mut self, method: &str, params: Value) -> Value {
        let id = self.next_id;
        self.next_id += 1;
        self.send(json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params}));
        let reply = self.read();
        assert_eq!(reply["id"], id, "{reply}");
        reply
    }

    fn initialize(&mut self) -> Value {
        let reply = self.request(
            "initialize",
            json!({"protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": {"name": "t", "version": "0"}}),
        );
        self.send(json!({"jsonrpc": "2.0", "method": "notifications/initialized"}));
        reply
    }

    fn whoami(&mut self) -> Value {
        let reply = self.request("tools/call", json!({"name": "whoami", "arguments": {}}));
        let text = reply["result"]["content"][0]["text"]
            .as_str()
            .unwrap_or_else(|| panic!("{reply}"));
        serde_json::from_str(text).unwrap()
    }
}

impl Drop for Mcp {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

#[test]
fn mcp_answers_offline_from_the_database_of_a_local_project() {
    let (data, project) = database("Offline project");
    let repo = repo(&format!("http://127.0.0.1:{}", CLOSED_PORT), Some(&project));
    let mut mcp = Mcp::start(repo.path(), data.path(), &[]);

    let init = mcp.initialize();
    assert_eq!(init["result"]["protocolVersion"], "2025-06-18");
    assert!(init["result"]["instructions"]
        .as_str()
        .unwrap()
        .contains("call whoami"));
    assert_eq!(mcp.request("ping", json!({}))["result"], json!({}));

    let tools = mcp.request("tools/list", json!({}));
    let names: Vec<&str> = tools["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| t["name"].as_str().unwrap())
        .collect();
    assert!(names.contains(&"whoami") && names.contains(&"query_graph"));

    // The repository's project, from the database, with no server running.
    let me = mcp.whoami();
    assert_eq!(me["data"]["project"]["id"], project.as_str());
    let missing = mcp.request("nope/method", json!({}));
    assert_eq!(missing["error"]["code"], -32601);
}

#[test]
fn mcp_keeps_stdout_clean_for_bad_input() {
    let (data, project) = database("Noise");
    let repo = repo(&format!("http://127.0.0.1:{}", CLOSED_PORT), Some(&project));
    let mut mcp = Mcp::start(repo.path(), data.path(), &[]);
    mcp.initialize();
    writeln!(mcp.stdin, "this is not json").unwrap();
    let reply = mcp.read();
    assert_eq!(reply["error"]["code"], -32700);
    // Still serving afterwards.
    assert_eq!(mcp.whoami()["data"]["project"]["id"], project.as_str());
}

#[tokio::test]
async fn mcp_proxies_to_a_running_server_instead_of_opening_the_database() {
    // The server's database holds the project; the data dir given to `cboard mcp` is empty, so only
    // the proxy can answer.
    let (server_dir, project) = database("Proxied");
    let db = Db::open(server_dir.path().join("cboard.db")).unwrap();
    let user = ensure_local_user(&db, &SystemIdGen, SystemClock.now()).unwrap();
    let mut cfg = ServerConfig::new(Arc::new(db), vec![7u8; 32], user);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    cfg.allowed_origins = ServerConfig::loopback_origins(port);
    let app = build_app(cfg).unwrap();
    tokio::spawn(cboard_server::serve(
        listener,
        app,
        std::future::pending::<()>(),
    ));

    let repo = repo(&format!("http://127.0.0.1:{port}"), Some(&project));
    let empty = cboard_testdir::tempdir().unwrap();
    let empty_path: PathBuf = empty.path().to_path_buf();
    let repo_path = repo.path().to_path_buf();
    let seen = tokio::task::spawn_blocking(move || {
        let mut mcp = Mcp::start_proxy(&repo_path, &empty_path, &[]);
        mcp.initialize();
        mcp.whoami()
    })
    .await
    .unwrap();
    assert_eq!(seen["data"]["project"]["id"], project.as_str());
    assert!(
        !empty.path().join("cboard.db").exists(),
        "the proxy must not open a database"
    );
}

#[test]
fn mcp_never_falls_back_to_the_database_for_a_hosted_project() {
    let data = cboard_testdir::tempdir().unwrap();
    let repo = repo(
        "https://cboard.invalid",
        Some("019a4000-0000-7000-8000-000000000011"),
    );
    let mut mcp = Mcp::start_proxy(
        repo.path(),
        data.path(),
        &[
            ("CBOARD_TRUSTED_SERVERS", "https://cboard.invalid"),
            ("CBOARD_PAT", "dummy-token"),
        ],
    );
    mcp.initialize();
    let reply = mcp.request("tools/list", json!({}));
    let message = reply["error"]["message"]
        .as_str()
        .unwrap_or_else(|| panic!("{reply}"));
    assert!(
        message.contains("hosted") && message.contains("not falling back"),
        "{message}"
    );
    assert!(!message.contains("dummy-token"));
    assert!(
        !data.path().join("cboard.db").exists(),
        "a hosted project must never open a local database"
    );
}

#[test]
fn mcp_hosted_without_a_token_is_an_error_not_a_fallback() {
    let data = cboard_testdir::tempdir().unwrap();
    let repo = repo(
        "https://cboard.invalid",
        Some("019a4000-0000-7000-8000-000000000011"),
    );
    let mut mcp = Mcp::start_proxy(
        repo.path(),
        data.path(),
        &[("CBOARD_TRUSTED_SERVERS", "https://cboard.invalid")],
    );
    mcp.initialize();
    let reply = mcp.request("tools/list", json!({}));
    assert!(
        reply["error"]["message"]
            .as_str()
            .unwrap()
            .contains("no token"),
        "{reply}"
    );
    assert!(!data.path().join("cboard.db").exists());
}

#[test]
fn mcp_finds_the_repository_from_the_clients_workspace_roots() {
    let (data, project) = database("Rooted");
    let repo = repo(&format!("http://127.0.0.1:{}", CLOSED_PORT), Some(&project));
    let sub = repo.path().join("src");
    std::fs::create_dir(&sub).unwrap();
    // The server runs in a folder with no .cboard.json; only the roots point at the repository.
    let elsewhere = cboard_testdir::tempdir().unwrap();
    let mut mcp = Mcp::start(elsewhere.path(), data.path(), &[]);
    let init = mcp.request(
        "initialize",
        json!({"protocolVersion": "2025-11-25", "capabilities": {"roots": {}}, "clientInfo": {"name": "t", "version": "0"}}),
    );
    assert_eq!(init["result"]["protocolVersion"], "2025-11-25");
    mcp.send(json!({"jsonrpc": "2.0", "method": "notifications/initialized"}));
    let asked = mcp.read();
    assert_eq!(asked["method"], "roots/list");
    let uri = format!(
        "file:///{}",
        sub.display()
            .to_string()
            .replace('\\', "/")
            .trim_start_matches('/')
    );
    mcp.send(json!({"jsonrpc": "2.0", "id": asked["id"], "result": {"roots": [{"uri": uri, "name": "w"}]}}));
    assert_eq!(mcp.whoami()["data"]["project"]["id"], project.as_str());
}

#[tokio::test]
async fn mcp_offline_to_online_handoff_and_online_to_offline_fallback() {
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    let (data, project) = database("Offline DB");
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let healthy = Arc::new(AtomicBool::new(false));
    let health_hits = Arc::new(AtomicUsize::new(0));
    let mcp_hits = Arc::new(AtomicUsize::new(0));
    let (shutdown_tx, mut shutdown_rx) = tokio::sync::oneshot::channel::<()>();

    let srv_healthy = Arc::clone(&healthy);
    let srv_health_hits = Arc::clone(&health_hits);
    let srv_mcp_hits = Arc::clone(&mcp_hits);
    let srv_project = project.clone();
    let server_task = tokio::spawn(async move {
        loop {
            let (mut stream, _) = tokio::select! {
                _ = &mut shutdown_rx => break,
                accepted = listener.accept() => match accepted {
                    Ok(pair) => pair,
                    Err(_) => break,
                },
            };
            let healthy = Arc::clone(&srv_healthy);
            let health_hits = Arc::clone(&srv_health_hits);
            let mcp_hits = Arc::clone(&srv_mcp_hits);
            let project = srv_project.clone();
            tokio::spawn(async move {
                let mut buf = Vec::new();
                let mut chunk = [0u8; 1024];
                let header_end = loop {
                    let n = stream.read(&mut chunk).await.unwrap_or(0);
                    if n == 0 {
                        return;
                    }
                    buf.extend_from_slice(&chunk[..n]);
                    if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                        break pos + 4;
                    }
                };
                let headers = String::from_utf8_lossy(&buf[..header_end]).into_owned();
                let content_len: usize = headers
                    .lines()
                    .find_map(|l| {
                        let (k, v) = l.split_once(':')?;
                        k.eq_ignore_ascii_case("content-length")
                            .then(|| v.trim().parse().ok())
                            .flatten()
                    })
                    .unwrap_or(0);
                while buf.len() < header_end + content_len {
                    let n = stream.read(&mut chunk).await.unwrap_or(0);
                    if n == 0 {
                        break;
                    }
                    buf.extend_from_slice(&chunk[..n]);
                }
                let first_line = headers.lines().next().unwrap_or_default();
                let response = if first_line.starts_with("GET /healthz") {
                    health_hits.fetch_add(1, Ordering::SeqCst);
                    if healthy.load(Ordering::SeqCst) {
                        "HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok"
                            .to_string()
                    } else {
                        "HTTP/1.1 503 Service Unavailable\r\nContent-Length: 4\r\nConnection: close\r\n\r\ndown"
                            .to_string()
                    }
                } else {
                    mcp_hits.fetch_add(1, Ordering::SeqCst);
                    let req: Value =
                        serde_json::from_slice(&buf[header_end..header_end + content_len])
                            .unwrap_or(Value::Null);
                    let payload = json!({
                        "data": {
                            "project": {"id": project, "title": "Online HTTP"}
                        }
                    })
                    .to_string();
                    let body = json!({
                        "jsonrpc": "2.0",
                        "id": req["id"],
                        "result": {"content": [{"type": "text", "text": payload}]}
                    })
                    .to_string();
                    format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                        body.len()
                    )
                };
                let _ = stream.write_all(response.as_bytes()).await;
            });
        }
    });

    let repo = repo(&format!("http://127.0.0.1:{port}"), Some(&project));
    let repo_path = repo.path().to_path_buf();
    let data_path = data.path().to_path_buf();
    let healthy_flag = Arc::clone(&healthy);
    let health_count = Arc::clone(&health_hits);
    let mcp_count = Arc::clone(&mcp_hits);

    let (shutdown_done_tx, shutdown_done_rx) = std::sync::mpsc::channel::<()>();
    let (ask_shutdown_tx, ask_shutdown_rx) = tokio::sync::oneshot::channel::<()>();
    let stopper = tokio::spawn(async move {
        let _ = ask_shutdown_rx.await;
        let _ = shutdown_tx.send(());
        let _ = server_task.await;
        let _ = shutdown_done_tx.send(());
    });

    tokio::task::spawn_blocking(move || {
        let start = |cooldown_ms: &str| {
            let mut mcp = Mcp::start_proxy(
                &repo_path,
                &data_path,
                &[("CBOARD_MCP_HEALTH_COOLDOWN_MS", cooldown_ms)],
            );
            mcp.initialize();
            mcp
        };
        // A cooldown no run can outlast.
        let mut mcp = start("3600000");

        // 1. Server unhealthy: first call probes /healthz once and falls back to offline SQLite.
        let first = mcp.whoami();
        assert_eq!(first["data"]["project"]["title"], "Offline DB");
        assert_eq!(health_count.load(Ordering::SeqCst), 1);
        assert_eq!(mcp_count.load(Ordering::SeqCst), 0);

        // 2. Subsequent calls inside the cooldown do NOT probe /healthz again.
        let second = mcp.whoami();
        assert_eq!(second["data"]["project"]["title"], "Offline DB");
        assert_eq!(health_count.load(Ordering::SeqCst), 1);

        // 3. Mock server becomes healthy; after cooldown expires, cboard mcp hands off to HTTP.
        drop(mcp);
        let mut mcp = start("1");
        assert_eq!(mcp.whoami()["data"]["project"]["title"], "Offline DB");
        let probed = health_count.load(Ordering::SeqCst);
        healthy_flag.store(true, Ordering::SeqCst);
        // A busy machine can miss the 400ms health timeout, so allow further probes.
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
        let mut calls = 0;
        let online = loop {
            std::thread::sleep(std::time::Duration::from_millis(5));
            let reply = mcp.whoami();
            calls += 1;
            if reply["data"]["project"]["title"] != "Offline DB" {
                break reply;
            }
            assert!(std::time::Instant::now() < deadline, "never handed off");
        };
        assert_eq!(online["data"]["project"]["title"], "Online HTTP");
        let probes = health_count.load(Ordering::SeqCst) - probed;
        assert!(
            (1..=calls).contains(&probes),
            "{probes} probes, {calls} calls"
        );
        assert_eq!(mcp_count.load(Ordering::SeqCst), 1);

        // 4. Server shuts down: online call hits connection error and falls back to offline SQLite.
        let _ = ask_shutdown_tx.send(());
        let _ = shutdown_done_rx.recv();
        let fallback = mcp.whoami();
        assert_eq!(fallback["data"]["project"]["title"], "Offline DB");
    })
    .await
    .unwrap();
    let _ = stopper.await;
}

#[test]
fn mcp_rebinds_dynamically_on_roots_list_changed() {
    let (data, project_a) = database("Project A");
    let project_b = {
        let db = Db::open(data.path().join("cboard.db")).unwrap();
        let now = SystemClock.now();
        let user = ensure_local_user(&db, &SystemIdGen, now).unwrap();
        projects::create(&db, &SystemIdGen, now, &user, "Project B", "private").unwrap()["id"]
            .as_str()
            .unwrap()
            .to_owned()
    };
    let server = format!("http://127.0.0.1:{}", CLOSED_PORT);
    let repo_a = repo(&server, Some(&project_a));
    let repo_b = repo(&server, Some(&project_b));
    let elsewhere = cboard_testdir::tempdir().unwrap();

    let to_uri = |p: &Path| {
        format!(
            "file:///{}",
            p.display()
                .to_string()
                .replace('\\', "/")
                .trim_start_matches('/')
        )
    };

    let mut mcp = Mcp::start(elsewhere.path(), data.path(), &[]);
    mcp.request(
        "initialize",
        json!({"protocolVersion": "2025-11-25", "capabilities": {"roots": {}}, "clientInfo": {"name": "t", "version": "0"}}),
    );
    mcp.send(json!({"jsonrpc": "2.0", "method": "notifications/initialized"}));
    let asked_1 = mcp.read();
    assert_eq!(asked_1["method"], "roots/list");
    mcp.send(json!({
        "jsonrpc": "2.0",
        "id": asked_1["id"],
        "result": {"roots": [{"uri": to_uri(repo_a.path()), "name": "a"}]}
    }));
    assert_eq!(mcp.whoami()["data"]["project"]["id"], project_a.as_str());

    // Notify roots changed; interleave a client ping before replying to roots/list to verify no deadlock.
    mcp.send(json!({"jsonrpc": "2.0", "method": "notifications/roots/list_changed"}));
    let asked_2 = mcp.read();
    assert_eq!(asked_2["method"], "roots/list");
    assert_ne!(
        asked_2["id"], asked_1["id"],
        "rebind must use a unique request id"
    );
    mcp.send(json!({"jsonrpc": "2.0", "id": 999, "method": "ping", "params": {}}));
    mcp.send(json!({
        "jsonrpc": "2.0",
        "id": asked_2["id"],
        "result": {"roots": [{"uri": to_uri(repo_b.path()), "name": "b"}]}
    }));
    let ping_reply = mcp.read();
    assert_eq!(ping_reply["id"], 999);
    assert_eq!(ping_reply["result"], json!({}));

    assert_eq!(mcp.whoami()["data"]["project"]["id"], project_b.as_str());
}

// --- init ---

fn init(cwd: &Path, data_dir: &Path, args: &[&str]) -> (i32, String, String) {
    let out = command(cwd)
        .args(["init", "--data-dir"])
        .arg(data_dir)
        .args(args)
        .output()
        .unwrap();
    (
        out.status.code().unwrap(),
        String::from_utf8_lossy(&out.stdout).into_owned(),
        String::from_utf8_lossy(&out.stderr).into_owned(),
    )
}

fn titles(data_dir: &Path) -> Vec<String> {
    let db = Db::open(data_dir.join("cboard.db")).unwrap();
    let conn = db.reader().unwrap();
    let mut stmt = conn
        .prepare("SELECT title FROM projects ORDER BY title")
        .unwrap();
    stmt.query_map([], |r| r.get(0))
        .unwrap()
        .map(Result::unwrap)
        .collect()
}

#[test]
fn init_is_a_no_op_when_the_repository_is_already_bound() {
    let (data, project) = database("Bound");
    let repo = repo(&format!("http://127.0.0.1:{}", CLOSED_PORT), Some(&project));
    let before = std::fs::read_to_string(repo.path().join(".cboard.json")).unwrap();
    let (code, out, err) = init(repo.path(), data.path(), &[]);
    assert_eq!(code, 0, "{err}");
    assert!(
        out.contains("already bound") && out.contains(&project),
        "{out}"
    );
    assert_eq!(
        std::fs::read_to_string(repo.path().join(".cboard.json")).unwrap(),
        before
    );
    assert!(!repo.path().join(".gitignore").exists());
    // Asking for another project is refused, not applied.
    let (code, _, err) = init(
        repo.path(),
        data.path(),
        &["--project", "019a4000-0000-7000-8000-0000000000ff"],
    );
    assert_eq!(code, 2);
    assert!(err.contains("already bound"), "{err}");
}

#[test]
fn init_matches_a_project_by_title_ignoring_case_or_creates_one() {
    let (data, existing) = database("My App");
    let server = format!("http://127.0.0.1:{}", CLOSED_PORT);

    let repo_a = repo(&server, None);
    let (code, out, err) = init(repo_a.path(), data.path(), &["--name", "my app"]);
    assert_eq!(code, 0, "{err}");
    assert!(out.contains("existing project"), "{out}");
    let config: Value =
        serde_json::from_str(&std::fs::read_to_string(repo_a.path().join(".cboard.json")).unwrap())
            .unwrap();
    assert_eq!(config["projectId"], existing.as_str());
    assert_eq!(config["server"], server.as_str());
    assert_eq!(titles(data.path()), ["My App"], "no duplicate was created");

    let repo_b = repo(&server, None);
    let (code, _, err) = init(repo_b.path(), data.path(), &["--name", "Brand New"]);
    assert_eq!(code, 0, "{err}");
    assert_eq!(titles(data.path()), ["Brand New", "My App"]);
    let config: Value =
        serde_json::from_str(&std::fs::read_to_string(repo_b.path().join(".cboard.json")).unwrap())
            .unwrap();
    assert!(config["projectId"].as_str().unwrap().len() == 36);
    // Only the config and the gitignore were written.
    let mut files: Vec<String> = std::fs::read_dir(repo_b.path())
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    files.sort();
    assert_eq!(files, [".cboard.json", ".gitignore"]);
    assert!(std::fs::read_to_string(repo_b.path().join(".gitignore"))
        .unwrap()
        .contains(".cboard/brief-cache.json"));
}

#[test]
fn init_refuses_an_ambiguous_title_and_writes_nothing() {
    let (data, _) = database("Dup Title");
    {
        let db = Db::open(data.path().join("cboard.db")).unwrap();
        let now = SystemClock.now();
        let user = ensure_local_user(&db, &SystemIdGen, now).unwrap();
        projects::create(&db, &SystemIdGen, now, &user, "dup title", "private").unwrap();
    }
    let repo = repo(&format!("http://127.0.0.1:{}", CLOSED_PORT), None);
    let before = std::fs::read_to_string(repo.path().join(".cboard.json")).unwrap();
    let (code, _, err) = init(repo.path(), data.path(), &["--name", "DUP TITLE"]);
    assert_eq!(code, 2);
    assert!(
        err.contains("ambiguous") && err.contains("Pass one by UUID")
            || err.contains("matching IDs"),
        "{err}"
    );
    assert_eq!(
        std::fs::read_to_string(repo.path().join(".cboard.json")).unwrap(),
        before
    );
    assert_eq!(titles(data.path()).len(), 2, "nothing was created");
}

#[test]
fn init_refuses_a_hosted_server() {
    let data = cboard_testdir::tempdir().unwrap();
    let repo = repo("https://cboard.example", None);
    let (code, _, err) = init(repo.path(), data.path(), &["--name", "x"]);
    assert_eq!(code, 2);
    assert!(err.contains("cboard connect"), "{err}");
    assert!(!data.path().join("cboard.db").exists());
}

#[test]
fn init_sync_hook_is_opt_in_and_installs_post_commit() {
    let (data, _) = database("Hooked");
    let dir = cboard_testdir::tempdir().unwrap();
    let git_ok = Command::new("git")
        .args(["init"])
        .current_dir(dir.path())
        .status()
        .unwrap()
        .success();
    assert!(git_ok);

    // Default init touches only .cboard.json and .gitignore, not hooks/post-commit.
    let (code, _, err) = init(dir.path(), data.path(), &["--name", "Hooked"]);
    assert_eq!(code, 0, "{err}");
    let hook_path = dir.path().join(".git").join("hooks").join("post-commit");
    assert!(!hook_path.exists());

    // Opt-in --sync-hook works even when the repo is already bound.
    let (code, out, err) = init(dir.path(), data.path(), &["--sync-hook"]);
    assert_eq!(code, 0, "{err}");
    assert!(out.contains("post-commit sync hook"), "{out}");
    let hook = std::fs::read_to_string(&hook_path).unwrap();
    assert!(hook.contains("# cboard:begin sync-hook"), "{hook}");
    assert!(hook.contains("# cboard:end sync-hook"), "{hook}");
}

#[tokio::test]
async fn mcp_explicit_data_dir_never_proxies_to_running_server() {
    // Server A holds project A; isolated data dir B holds project B. Even though .cboard.json
    // points at Server A, passing `--data-dir B` must answer strictly in-process from B and never
    // touch Server A.
    let (server_dir, server_project) = database("Server A");
    let (isolated_dir, isolated_project) = database("Isolated B");

    let db = Db::open(server_dir.path().join("cboard.db")).unwrap();
    let user = ensure_local_user(&db, &SystemIdGen, SystemClock.now()).unwrap();
    let mut cfg = ServerConfig::new(Arc::new(db), vec![7u8; 32], user);
    cfg.initial_active_project = Some(server_project.clone());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    cfg.allowed_origins = ServerConfig::loopback_origins(port);
    let app = build_app(cfg).unwrap();
    tokio::spawn(cboard_server::serve(
        listener,
        app,
        std::future::pending::<()>(),
    ));

    let repo = repo(&format!("http://127.0.0.1:{port}"), Some(&isolated_project));
    let repo_path = repo.path().to_path_buf();
    let iso_path = isolated_dir.path().to_path_buf();

    let (me, added) = tokio::task::spawn_blocking(move || {
        let mut mcp = Mcp::start(&repo_path, &iso_path, &[]);
        mcp.initialize();
        let me = mcp.whoami();
        let added = mcp.request(
            "tools/call",
            json!({
                "name": "write_scene_ops",
                "arguments": {"ops": [{
                    "op": "create",
                    "kind": "NotebookDoc",
                    "meta": {"title": "Must land in B only"}
                }]}
            }),
        );
        (me, added)
    })
    .await
    .unwrap();

    assert_eq!(me["data"]["project"]["id"], isolated_project.as_str());
    assert!(added.get("error").is_none(), "{added}");
    assert_ne!(
        added["result"]["isError"],
        json!(true),
        "tool call failed: {added}"
    );

    let count_notebooks = |dir: &Path| -> i64 {
        let db = Db::open(dir.join("cboard.db")).unwrap();
        let conn = db.reader().unwrap();
        conn.query_row(
            "SELECT COUNT(*) FROM scene_nodes WHERE title = 'Must land in B only'",
            [],
            |r| r.get(0),
        )
        .unwrap()
    };
    assert_eq!(count_notebooks(isolated_dir.path()), 1);
    assert_eq!(
        count_notebooks(server_dir.path()),
        0,
        "server A must remain untouched when --data-dir B is passed"
    );
}

#[tokio::test]
async fn init_explicit_data_dir_never_creates_project_on_running_server() {
    let (server_dir, _) = database("Server Existing");
    let db = Db::open(server_dir.path().join("cboard.db")).unwrap();
    let user = ensure_local_user(&db, &SystemIdGen, SystemClock.now()).unwrap();
    let mut cfg = ServerConfig::new(Arc::new(db), vec![7u8; 32], user);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    cfg.allowed_origins = ServerConfig::loopback_origins(port);
    let app = build_app(cfg).unwrap();
    tokio::spawn(cboard_server::serve(
        listener,
        app,
        std::future::pending::<()>(),
    ));

    let isolated_dir = cboard_testdir::tempdir().unwrap();
    let repo = repo(&format!("http://127.0.0.1:{port}"), None);
    let repo_path = repo.path().to_path_buf();
    let iso_path = isolated_dir.path().to_path_buf();
    let (code, _out, err) =
        tokio::task::spawn_blocking(move || init(&repo_path, &iso_path, &["--name", "Isolated"]))
            .await
            .unwrap();
    assert_eq!(code, 0, "{err}");
    assert_eq!(titles(isolated_dir.path()), ["Isolated"]);
    assert_eq!(
        titles(server_dir.path()),
        ["Server Existing"],
        "init --data-dir must not create a project on the running server"
    );
}

#[tokio::test]
async fn init_without_explicit_data_dir_uses_running_server_for_lookup_and_create() {
    let (server_dir, existing_id) = database("Server App");
    let db = Db::open(server_dir.path().join("cboard.db")).unwrap();
    let user = ensure_local_user(&db, &SystemIdGen, SystemClock.now()).unwrap();
    let mut cfg = ServerConfig::new(Arc::new(db), vec![7u8; 32], user);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    cfg.allowed_origins = ServerConfig::loopback_origins(port);
    let app = build_app(cfg).unwrap();
    tokio::spawn(cboard_server::serve(
        listener,
        app,
        std::future::pending::<()>(),
    ));

    let server_url = format!("http://127.0.0.1:{port}");
    let fallback_dir = cboard_testdir::tempdir().unwrap();
    let fallback_path = fallback_dir.path().to_path_buf();

    // 1. Existing title lookup goes through the running server without touching fallback_dir.
    let repo_a = repo(&server_url, None);
    let repo_a_path = repo_a.path().to_path_buf();
    let fb_a = fallback_path.clone();
    let out_a = tokio::task::spawn_blocking(move || {
        command(&repo_a_path)
            .env("CBOARD_DATA_DIR", &fb_a)
            .args(["init", "--name", "server app"])
            .output()
            .unwrap()
    })
    .await
    .unwrap();
    assert!(
        out_a.status.success(),
        "{}",
        String::from_utf8_lossy(&out_a.stderr)
    );
    let cfg_a: Value =
        serde_json::from_str(&std::fs::read_to_string(repo_a.path().join(".cboard.json")).unwrap())
            .unwrap();
    assert_eq!(cfg_a["projectId"], existing_id.as_str());
    assert!(
        !fallback_dir.path().join("cboard.db").exists(),
        "online init must not open or create local DB"
    );

    // 2. New title creation goes through the running server without touching fallback_dir.
    let repo_b = repo(&server_url, None);
    let repo_b_path = repo_b.path().to_path_buf();
    let fb_b = fallback_path.clone();
    let out_b = tokio::task::spawn_blocking(move || {
        command(&repo_b_path)
            .env("CBOARD_DATA_DIR", &fb_b)
            .args(["init", "--name", "Created Online"])
            .output()
            .unwrap()
    })
    .await
    .unwrap();
    assert!(
        out_b.status.success(),
        "{}",
        String::from_utf8_lossy(&out_b.stderr)
    );
    assert_eq!(titles(server_dir.path()), ["Created Online", "Server App"]);
    assert!(!fallback_dir.path().join("cboard.db").exists());
}

// --- setup ---

#[test]
fn setup_dry_run_through_the_binary_writes_nothing() {
    let home = cboard_testdir::tempdir().unwrap();
    std::fs::create_dir(home.path().join(".claude")).unwrap();
    let out = command(home.path())
        .args(["setup", "--dry-run", "--home"])
        .arg(home.path())
        .output()
        .unwrap();
    assert!(out.status.success());
    let text = String::from_utf8_lossy(&out.stdout);
    assert!(
        text.contains("would create") && text.contains("dry run: nothing written"),
        "{text}"
    );
    assert!(!home.path().join(".claude.json").exists());
    assert!(!home.path().join(".claude/settings.json").exists());
}

#[test]
fn setup_points_claude_desktop_at_the_running_binary() {
    let home = cboard_testdir::tempdir().unwrap();
    let dir = home.path().join(if cfg!(windows) {
        "AppData/Roaming/Claude"
    } else if cfg!(target_os = "macos") {
        "Library/Application Support/Claude"
    } else {
        ".config/Claude"
    });
    std::fs::create_dir_all(&dir).unwrap();
    let setup = || {
        let out = command(home.path())
            .args(["setup", "--home"])
            .arg(home.path())
            .output()
            .unwrap();
        assert!(out.status.success());
        String::from_utf8_lossy(&out.stdout).into_owned()
    };
    let first = setup();
    let text = std::fs::read_to_string(dir.join("claude_desktop_config.json")).unwrap();
    let config: serde_json::Value = serde_json::from_str(&text).unwrap();
    let written = std::path::Path::new(config["mcpServers"]["cboard"]["command"].as_str().unwrap());
    assert!(written.is_absolute(), "{written:?}");
    assert_eq!(
        std::fs::canonicalize(written).unwrap(),
        std::fs::canonicalize(env!("CARGO_BIN_EXE_cboard")).unwrap()
    );
    assert!(first.contains("restart Claude Desktop"), "{first}");
    let second = setup();
    assert!(!second.contains("restart Claude Desktop"), "{second}");
}
