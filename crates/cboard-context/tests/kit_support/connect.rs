//! Helpers for the connect tests: injected dependencies (never the real home, network or agent CLIs)
//! and a mock server speaking the device flow and the MCP calls connect makes.
#![allow(dead_code)]

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use base64::Engine;
use cboard_context::kit::connect::{run_command, CmdOut, ConnectDeps, OpenSetting, RunOpts};
use cboard_context::kit::device::encrypt_token;
use serde_json::{json, Value};
use tempfile::TempDir;

use super::{mcp_ok, Mock, Req, Resp};

pub const LOGIN_PROJECT: &str = "11111111-2222-7333-8444-55555555555a";
pub const LOGIN_TOKEN: &str = "cbp_DEVICEFLOWSECRETDEVICEFLOWSECRETDEVICEFLOW1";

/// An empty home directory for every test that does not care about it. One folder in Cargo's scratch
/// space: a `static` TempDir is never dropped, so it would stay behind after each run.
fn shared_home() -> PathBuf {
    let home = Path::new(env!("CARGO_TARGET_TMPDIR")).join("connect-home");
    std::fs::create_dir_all(&home).unwrap();
    home
}

pub fn home_env(home: &Path) -> Vec<(String, String)> {
    let h = home.to_string_lossy().into_owned();
    vec![("HOME".into(), h.clone()), ("USERPROFILE".into(), h)]
}

pub type Calls = Arc<Mutex<Vec<Vec<String>>>>;

/// Dependencies with a fixed environment, a fake home, no agent CLI on PATH, no browser and
/// instant sleeps. Git is the real git (the repositories are real); every other command fails.
pub fn deps(env: &[(&str, &str)]) -> ConnectDeps {
    let mut pairs: Vec<(String, String)> = home_env(&shared_home());
    for (k, v) in env {
        pairs.retain(|(name, _)| name != k);
        pairs.push((k.to_string(), v.to_string()));
    }
    ConnectDeps {
        env: Arc::new(move |name| {
            pairs
                .iter()
                .find(|(k, _)| k == name)
                .map(|(_, v)| v.clone())
        }),
        has_command: Arc::new(|_| false),
        run: Arc::new(|cmd, args, opts| {
            if cmd == "git" {
                run_command(cmd, args, opts)
            } else {
                CmdOut {
                    status: 1,
                    stdout: String::new(),
                    stderr: "not available in tests".into(),
                }
            }
        }),
        interactive: Some(false),
        open: OpenSetting::Off,
        print: Arc::new(|_| {}),
        sleep: Some(Arc::new(|_| Box::pin(async {}))),
        now: None,
        oauth_check_timeout: Duration::from_secs(5),
    }
}

/// `deps` with a home of its own.
pub fn deps_home(home: &Path, env: &[(&str, &str)]) -> ConnectDeps {
    let mut all: Vec<(String, String)> = home_env(home);
    all.extend(env.iter().map(|(k, v)| (k.to_string(), v.to_string())));
    let refs: Vec<(&str, &str)> = all.iter().map(|(k, v)| (k.as_str(), v.as_str())).collect();
    deps(&refs)
}

/// Replaces the non-git runner (and whether agy is on PATH); each call is recorded.
pub fn with_runner(
    mut d: ConnectDeps,
    has: impl Fn(&str) -> bool + Send + Sync + 'static,
    runner: impl Fn(&str, &[String]) -> CmdOut + Send + Sync + 'static,
) -> (ConnectDeps, Calls) {
    let calls: Calls = Arc::new(Mutex::new(Vec::new()));
    let log = calls.clone();
    d.has_command = Arc::new(has);
    d.run = Arc::new(move |cmd, args, opts: &RunOpts| {
        if cmd == "git" {
            return run_command(cmd, args, opts);
        }
        let mut call = vec![cmd.to_string()];
        call.extend(args.iter().cloned());
        log.lock().unwrap().push(call);
        runner(cmd, args)
    });
    (d, calls)
}

pub fn ok(stdout: &str) -> CmdOut {
    CmdOut {
        status: 0,
        stdout: stdout.into(),
        stderr: String::new(),
    }
}

/// A fresh Git repository (real `git init`).
pub fn git_repo() -> TempDir {
    let dir = tempfile::Builder::new()
        .prefix("cboard-connect-")
        .tempdir()
        .unwrap();
    git(dir.path(), &["init", "-q"]);
    dir
}

/// A folder without Git.
pub fn plain_dir() -> TempDir {
    tempfile::Builder::new()
        .prefix("cboard-connect-")
        .tempdir()
        .unwrap()
}

pub fn git(dir: &Path, args: &[&str]) -> String {
    let out = std::process::Command::new("git")
        .args([
            "-c",
            "user.name=F",
            "-c",
            "user.email=f@example.invalid",
            "-C",
        ])
        .arg(dir)
        .args(args)
        .output()
        .unwrap();
    assert!(out.status.success(), "git {args:?}: {out:?}");
    String::from_utf8_lossy(&out.stdout).trim().to_string()
}

/// Every file below `dir` (except .git) with its content.
pub fn snapshot(dir: &Path) -> BTreeMap<String, String> {
    fn walk(root: &Path, sub: &Path, out: &mut BTreeMap<String, String>) {
        for entry in std::fs::read_dir(root.join(sub)).unwrap() {
            let entry = entry.unwrap();
            let name = entry.file_name().to_string_lossy().into_owned();
            if name == ".git" {
                continue;
            }
            let rel = sub.join(&name);
            if entry.file_type().unwrap().is_dir() {
                walk(root, &rel, out);
            } else {
                out.insert(
                    rel.to_string_lossy().replace('\\', "/"),
                    String::from_utf8_lossy(&std::fs::read(entry.path()).unwrap()).into_owned(),
                );
            }
        }
    }
    let mut out = BTreeMap::new();
    walk(dir, Path::new(""), &mut out);
    out
}

#[derive(Clone, Default)]
pub struct ServerOptions {
    pub code_status: Option<u16>,
    pub mcp_status: Option<u16>,
    /// Answers list_projects with these ids (and whoami) instead of a 404.
    pub mcp_projects: Option<Vec<String>>,
    /// How many token polls answer authorization_pending before the grant.
    pub pending: u32,
    pub denied: bool,
}

pub struct LoginServer {
    pub mock: Mock,
    pub code_bodies: Arc<Mutex<Vec<Value>>>,
    pub token_calls: Arc<AtomicU32>,
}

impl LoginServer {
    /// The Authorization header of every /mcp call.
    pub fn mcp_auth(&self) -> Vec<String> {
        self.mock
            .requests()
            .iter()
            .filter(|r| r.path == "/mcp")
            .map(|r| r.auth.clone())
            .collect()
    }
}

/// The server half of cboard-device-v1 (real encryption), plus the MCP calls connect makes.
pub async fn login_server(options: ServerOptions) -> LoginServer {
    let client_key = Arc::new(Mutex::new(String::new()));
    let code_bodies = Arc::new(Mutex::new(Vec::new()));
    let token_calls = Arc::new(AtomicU32::new(0));
    let (cb, tc) = (code_bodies.clone(), token_calls.clone());
    let mock = Mock::start(move |req: &Req| match req.path.as_str() {
        "/mcp" => {
            if let Some(status) = options.mcp_status {
                return Resp::json(status, json!({"error": "unauthorized"}));
            }
            // This server wants a token, unlike the default local one (see tokenless_server).
            if req.auth.is_empty() {
                return Resp::json(401, json!({"error": "unauthorized"}));
            }
            match (&options.mcp_projects, super::tool_name(req).as_deref()) {
                (Some(_), Some("whoami")) => mcp_ok(&json!({"data": {
                    "scopes": ["graph:read"], "readOnly": false,
                    "expiresAt": "2027-01-01T00:00:00Z", "daysRemaining": 90,
                }})),
                (Some(ids), _) => mcp_ok(
                    &json!({"data": ids.iter().map(|id| json!({"id": id})).collect::<Vec<_>>()}),
                ),
                (None, _) => Resp::json(404, json!({"error": "not found"})),
            }
        }
        "/v1/device/code" => {
            cb.lock().unwrap().push(req.body.clone());
            if let Some(status) = options.code_status {
                return Resp::json(status, json!({"error": {"code": "X"}}));
            }
            *client_key.lock().unwrap() = req.body["client_public_key"]
                .as_str()
                .unwrap_or("")
                .to_string();
            Resp::json(
                200,
                json!({
                    "device_code": "dev-code", "user_code": "ABCD-EFGH",
                    "verification_uri": "https://app.example/device",
                    "verification_uri_complete": "https://app.example/device?code=ABCD-EFGH",
                    "expires_in": 600, "interval": 1,
                }),
            )
        }
        "/v1/device/token" => {
            let call = tc.fetch_add(1, Ordering::SeqCst);
            if options.denied {
                return Resp::json(400, json!({"error": "access_denied"}));
            }
            if call < options.pending {
                return Resp::json(
                    400,
                    json!({"error": "authorization_pending", "interval": 1}),
                );
            }
            let key = base64::engine::general_purpose::URL_SAFE_NO_PAD
                .decode(client_key.lock().unwrap().as_str())
                .unwrap();
            let mut seed = [0u8; 32];
            getrandom::fill(&mut seed).unwrap();
            let encrypted =
                encrypt_token(key.try_into().unwrap(), seed, [9u8; 12], LOGIN_TOKEN).unwrap();
            Resp::json(
                200,
                json!({
                    "encrypted_token": encrypted, "project_id": LOGIN_PROJECT,
                    "scopes": ["graph:read", "graph:contribute", "graph:context"],
                    "token_id": "tok", "expires_at": "2027-01-01T00:00:00.000Z",
                }),
            )
        }
        _ => Resp::json(404, json!({"error": "not found"})),
    })
    .await;
    LoginServer {
        mock,
        code_bodies,
        token_calls,
    }
}
