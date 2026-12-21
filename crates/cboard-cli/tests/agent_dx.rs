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

/// A port nothing listens on.
fn closed_port() -> u16 {
    std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port()
}

/// A database with one project; returns (data dir, project id).
fn database(title: &str) -> (tempfile::TempDir, String) {
    let dir = tempfile::tempdir().unwrap();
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

fn repo(server: &str, project: Option<&str>) -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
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
    let repo = repo(
        &format!("http://127.0.0.1:{}", closed_port()),
        Some(&project),
    );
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
    let repo = repo(
        &format!("http://127.0.0.1:{}", closed_port()),
        Some(&project),
    );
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
    let empty = tempfile::tempdir().unwrap();
    let empty_path: PathBuf = empty.path().to_path_buf();
    let repo_path = repo.path().to_path_buf();
    let seen = tokio::task::spawn_blocking(move || {
        let mut mcp = Mcp::start(&repo_path, &empty_path, &[]);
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
    let data = tempfile::tempdir().unwrap();
    let repo = repo(
        "https://cboard.invalid",
        Some("019a4000-0000-7000-8000-000000000011"),
    );
    let mut mcp = Mcp::start(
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
    let data = tempfile::tempdir().unwrap();
    let repo = repo(
        "https://cboard.invalid",
        Some("019a4000-0000-7000-8000-000000000011"),
    );
    let mut mcp = Mcp::start(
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
    let repo = repo(
        &format!("http://127.0.0.1:{}", closed_port()),
        Some(&project),
    );
    let sub = repo.path().join("src");
    std::fs::create_dir(&sub).unwrap();
    // The server runs in a folder with no .cboard.json; only the roots point at the repository.
    let elsewhere = tempfile::tempdir().unwrap();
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
    let repo = repo(
        &format!("http://127.0.0.1:{}", closed_port()),
        Some(&project),
    );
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
    let server = format!("http://127.0.0.1:{}", closed_port());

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
    let repo = repo(&format!("http://127.0.0.1:{}", closed_port()), None);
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
    let data = tempfile::tempdir().unwrap();
    let repo = repo("https://cboard.example", None);
    let (code, _, err) = init(repo.path(), data.path(), &["--name", "x"]);
    assert_eq!(code, 2);
    assert!(err.contains("cboard connect"), "{err}");
    assert!(!data.path().join("cboard.db").exists());
}

// --- setup ---

#[test]
fn setup_dry_run_through_the_binary_writes_nothing() {
    let home = tempfile::tempdir().unwrap();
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
