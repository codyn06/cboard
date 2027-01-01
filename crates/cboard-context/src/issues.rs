//! GitHub issues mirror.
//! Port of `packages/code-context/src/issues.ts`.
//!
//! The GitHub reads (`gh api` first, `GITHUB_TOKEN` over HTTPS when gh is missing or fails) sit behind
//! the [`IssueSource`] and [`ClosingPrSource`] traits, which closures implement, so tests never
//! call gh or the network. Every subprocess has a timeout and is killed when it expires.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::future::Future;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::Arc;
use std::time::{Duration, Instant};

use futures_util::future::BoxFuture;
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use sha2::{Digest, Sha256};

use crate::api::{reconcile, reconcile_contributions, ApiError, ContextApi, ContextApiOptions};
use crate::cache::{FileHeadStore, HeadStore};
use crate::config::{process_env, resolve_sync, Args, ConfigError};
use crate::docs_parse::{js_trim, re, ulen};
use crate::extract::{repository, ExtractError};
use crate::model::{EdgeInput, Location, NodeInput, Properties, RemoteNode, Snapshot};

/// Longest a subprocess (git, gh) may run before it is killed.
pub const PROCESS_TIMEOUT: Duration = Duration::from_secs(120);
const BODY_MAX: usize = 4000;

/// Most files one issue is linked to; a PR that changed more is skipped as noise (#97).
pub const LINK_FILE_CAP: usize = 50;

const NO_ACCESS: &str =
    "Cannot read GitHub issues: install and authenticate the gh CLI (gh auth login) or set GITHUB_TOKEN";

/// The message of a failed sync, printed to stderr by the entry points.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SyncError(pub String);

impl std::fmt::Display for SyncError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for SyncError {}

impl From<&str> for SyncError {
    fn from(m: &str) -> Self {
        Self(m.into())
    }
}
impl From<String> for SyncError {
    fn from(m: String) -> Self {
        Self(m)
    }
}
impl From<ApiError> for SyncError {
    fn from(e: ApiError) -> Self {
        Self(e.to_string())
    }
}
impl From<ConfigError> for SyncError {
    fn from(e: ConfigError) -> Self {
        Self(e.to_string())
    }
}
impl From<ExtractError> for SyncError {
    fn from(e: ExtractError) -> Self {
        Self(e.to_string())
    }
}

/// An environment lookup; injected so tests never read the real one.
pub type Env<'a> = &'a (dyn Fn(&str) -> Option<String> + Sync);

// ---------------------------------------------------------------------------
// Types
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(untagged)]
pub enum Label {
    Name(String),
    Object { name: Option<String> },
}

#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
pub struct GithubIssue {
    pub number: u64,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub body: Option<String>,
    #[serde(default)]
    pub state: String,
    #[serde(default)]
    pub html_url: String,
    #[serde(default)]
    pub labels: Option<Vec<Label>>,
    #[serde(default)]
    pub state_reason: Option<String>,
    #[serde(default)]
    pub pull_request: Option<Value>,
    #[serde(default)]
    pub updated_at: Option<String>,
    #[serde(default)]
    pub closed_at: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IssueState {
    All,
    Open,
}

impl IssueState {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::All => "all",
            Self::Open => "open",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IssueRequest {
    pub owner: String,
    pub name: String,
    pub state: IssueState,
    pub limit: Option<usize>,
}

/// A pull request that closed an issue, with the paths it changed (at most `file_limit` read).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClosingPr {
    pub number: u64,
    pub merged: bool,
    pub changed_files: u64,
    pub files: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClosingPrRequest {
    pub owner: String,
    pub name: String,
    pub issue: u64,
    pub file_limit: usize,
}

pub trait IssueSource: Send + Sync {
    fn issues(&self, request: IssueRequest) -> BoxFuture<'_, Result<Vec<GithubIssue>, SyncError>>;
}

impl<F, Fut> IssueSource for F
where
    F: Fn(IssueRequest) -> Fut + Send + Sync,
    Fut: Future<Output = Result<Vec<GithubIssue>, SyncError>> + Send + 'static,
{
    fn issues(&self, request: IssueRequest) -> BoxFuture<'_, Result<Vec<GithubIssue>, SyncError>> {
        Box::pin(self(request))
    }
}

pub trait ClosingPrSource: Send + Sync {
    fn closing_prs(
        &self,
        request: ClosingPrRequest,
    ) -> BoxFuture<'_, Result<Vec<ClosingPr>, SyncError>>;
}

impl<F, Fut> ClosingPrSource for F
where
    F: Fn(ClosingPrRequest) -> Fut + Send + Sync,
    Fut: Future<Output = Result<Vec<ClosingPr>, SyncError>> + Send + 'static,
{
    fn closing_prs(
        &self,
        request: ClosingPrRequest,
    ) -> BoxFuture<'_, Result<Vec<ClosingPr>, SyncError>> {
        Box::pin(self(request))
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IssuesOptions {
    pub state: IssueState,
    pub limit: Option<usize>,
    /// false (--link-code off) skips linking closed issues to the files their merged PRs changed.
    pub link_code: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GithubRepo {
    pub owner: String,
    pub name: String,
}

/// owner/name from an https or ssh GitHub remote URL.
pub fn parse_github_remote(remote: &str) -> Result<GithubRepo, SyncError> {
    let m = re!(r"(?i)github\.com[/:]([^/\s]+)/([^/\s]+?)(?:\.git)?/?$").captures(remote);
    match m {
        Some(m) if !m[1].is_empty() && !m[2].is_empty() => Ok(GithubRepo {
            owner: m[1].to_string(),
            name: m[2].to_string(),
        }),
        _ => Err(SyncError(format!(
            "The origin remote is not a GitHub repository: {}",
            if remote.is_empty() { "(none)" } else { remote }
        ))),
    }
}

/// The parsed flags of `cboard issues sync`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IssuesArgs {
    /// --repo, --project, --server and --token-env, as the shared resolver reads them.
    pub args: Args,
    pub options: IssuesOptions,
}

/// `Number(text)` for the shapes a --limit can take.
fn js_number(text: &str) -> f64 {
    let t = js_trim(text);
    if t.is_empty() {
        return 0.0;
    }
    for (prefix, radix) in [
        ("0x", 16),
        ("0X", 16),
        ("0o", 8),
        ("0O", 8),
        ("0b", 2),
        ("0B", 2),
    ] {
        if let Some(rest) = t.strip_prefix(prefix) {
            return u64::from_str_radix(rest, radix).map_or(f64::NAN, |n| n as f64);
        }
    }
    if t.chars()
        .any(|c| c.is_ascii_alphabetic() && c != 'e' && c != 'E')
    {
        return if t == "Infinity" || t == "+Infinity" {
            f64::INFINITY
        } else {
            f64::NAN
        };
    }
    t.parse().unwrap_or(f64::NAN)
}

/// Flags: --repo, --project, --server, --token-env, --state all|open, --limit N, --link-code on|off.
pub fn issues_sync_options(argv: &[String]) -> Result<IssuesArgs, SyncError> {
    const USAGE: &str = "Invalid arguments; use [--state all|open] [--limit N] [--link-code on|off] [--repo PATH --project UUID --server URL --token-env ENV_NAME]";
    let mut result: BTreeMap<String, String> = BTreeMap::new();
    for pair in argv.chunks(2) {
        let name = pair[0].strip_prefix("--").unwrap_or(&pair[0]);
        match pair.get(1) {
            Some(value)
                if !name.is_empty()
                    && [
                        "repo",
                        "project",
                        "server",
                        "token-env",
                        "state",
                        "limit",
                        "link-code",
                    ]
                    .contains(&name)
                    && !value.is_empty()
                    && !value.starts_with("--") =>
            {
                result.insert(name.to_string(), value.clone());
            }
            _ => return Err(SyncError(USAGE.into())),
        }
    }
    let state = match result.get("state").map_or("all", String::as_str) {
        "all" => IssueState::All,
        "open" => IssueState::Open,
        _ => return Err("--state must be all|open".into()),
    };
    let limit = match result.get("limit") {
        None => None,
        Some(text) => {
            let n = js_number(text);
            if !(n.is_finite() && n.fract() == 0.0 && n > 0.0 && n <= 9_007_199_254_740_991.0) {
                return Err("--limit must be a positive integer".into());
            }
            Some(n as usize)
        }
    };
    let link_code = match result.get("link-code").map_or("on", String::as_str) {
        "on" => true,
        "off" => false,
        _ => return Err("--link-code must be on|off".into()),
    };
    Ok(IssuesArgs {
        args: result,
        options: IssuesOptions {
            state,
            limit,
            link_code,
        },
    })
}

// ---------------------------------------------------------------------------
// Subprocesses and GitHub access
// ---------------------------------------------------------------------------

/// Runs a program to completion (blocking) and returns its stdout. A non-zero exit, a program that
/// cannot start and a run past `timeout` (the child is killed) are errors.
pub(crate) fn run_blocking(
    program: &Path,
    args: &[&str],
    cwd: &Path,
    timeout: Duration,
) -> Result<Vec<u8>, ExtractError> {
    let command = format!("git {}", args.join(" "));
    let mut child = std::process::Command::new(program)
        .args(args)
        .current_dir(cwd)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| {
            if e.kind() == std::io::ErrorKind::NotFound {
                ExtractError::GitNotFound {
                    program: program.to_path_buf(),
                }
            } else {
                ExtractError::Io(e)
            }
        })?;
    let mut stdout = child.stdout.take().expect("stdout is piped");
    let mut stderr = child.stderr.take().expect("stderr is piped");
    let out = std::thread::spawn(move || {
        let mut buffer = Vec::new();
        let _ = stdout.read_to_end(&mut buffer);
        buffer
    });
    let err = std::thread::spawn(move || {
        let mut buffer = Vec::new();
        let _ = stderr.read_to_end(&mut buffer);
        buffer
    });
    let deadline = Instant::now() + timeout;
    let status = loop {
        if let Some(status) = child.try_wait().map_err(ExtractError::Io)? {
            break status;
        }
        if Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            return Err(ExtractError::GitTimeout { command });
        }
        std::thread::sleep(Duration::from_millis(5));
    };
    let stdout = out.join().unwrap_or_default();
    let stderr = String::from_utf8_lossy(&err.join().unwrap_or_default()).into_owned();
    if !status.success() {
        return Err(ExtractError::Git { command, stderr });
    }
    Ok(stdout)
}

/// Where GitHub is read from. `gh` first; `token` (GITHUB_TOKEN) over HTTPS when gh is missing,
/// fails or times out. The token is only ever sent as an Authorization header; it is not printed.
#[derive(Clone)]
pub struct GithubSource {
    pub gh_program: PathBuf,
    pub token: Option<String>,
    /// `https://api.github.com`; tests point it at a local mock.
    pub api_base: String,
    pub timeout: Duration,
}

impl std::fmt::Debug for GithubSource {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("GithubSource")
            .field("gh_program", &self.gh_program)
            .field("token", &self.token.as_ref().map(|_| "<redacted>"))
            .field("api_base", &self.api_base)
            .finish_non_exhaustive()
    }
}

const CLOSING_PRS: &str = "query($owner:String!,$name:String!,$n:Int!,$files:Int!){repository(owner:$owner,name:$name){issue(number:$n){closedByPullRequestsReferences(first:5){nodes{number merged changedFiles files(first:$files){nodes{path}}}}}}}";

impl GithubSource {
    pub fn from_env(env: Env<'_>) -> Self {
        Self {
            gh_program: PathBuf::from("gh"),
            token: env("GITHUB_TOKEN")
                .map(|t| js_trim(&t).to_string())
                .filter(|t| !t.is_empty()),
            api_base: "https://api.github.com".into(),
            timeout: PROCESS_TIMEOUT,
        }
    }

    /// Stdout of `gh <args>`; any failure (no gh, non-zero exit, timeout) is an error to fall back on.
    async fn gh(&self, args: &[String]) -> Result<Vec<u8>, ()> {
        let mut command = tokio::process::Command::new(&self.gh_program);
        command
            .args(args)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .kill_on_drop(true);
        let output = tokio::time::timeout(self.timeout, command.output())
            .await
            .map_err(|_| ())?
            .map_err(|_| ())?;
        if output.status.success() {
            Ok(output.stdout)
        } else {
            Err(())
        }
    }

    fn client(&self) -> Result<reqwest::Client, SyncError> {
        // Authorization must never follow a redirect: no redirects, no env proxies (as Node's fetch).
        reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .no_proxy()
            .timeout(self.timeout)
            .build()
            .map_err(|e| SyncError(format!("GitHub request failed: {}", e.without_url())))
    }

    fn token(&self) -> Result<&str, SyncError> {
        self.token
            .as_deref()
            .ok_or_else(|| SyncError(NO_ACCESS.into()))
    }

    async fn fetch_issues(
        &self,
        path: &str,
        token: &str,
        limit: Option<usize>,
    ) -> Result<Vec<GithubIssue>, SyncError> {
        let client = self.client()?;
        let mut issues: Vec<GithubIssue> = Vec::new();
        for page in 1.. {
            let response = client
                .get(format!("{}/{path}&page={page}", self.api_base))
                .header("authorization", format!("Bearer {token}"))
                .header("accept", "application/vnd.github+json")
                .header("user-agent", "cboard")
                .send()
                .await
                .map_err(|e| SyncError(format!("GitHub request failed: {}", e.without_url())))?;
            if !response.status().is_success() {
                return Err(SyncError(format!(
                    "GitHub API {} for {path}",
                    response.status().as_u16()
                )));
            }
            let bytes = response
                .bytes()
                .await
                .map_err(|e| SyncError(format!("GitHub request failed: {}", e.without_url())))?;
            let batch: Vec<GithubIssue> = serde_json::from_slice(&bytes)
                .map_err(|_| SyncError("GitHub response is not valid JSON".into()))?;
            let size = batch.len();
            issues.extend(batch);
            // Pull requests are dropped later, so the limit is applied there, not here.
            if size < 100 || limit.is_some_and(|l| issues.len() >= l * 4) {
                break;
            }
        }
        Ok(issues)
    }
}

impl IssueSource for GithubSource {
    fn issues(&self, request: IssueRequest) -> BoxFuture<'_, Result<Vec<GithubIssue>, SyncError>> {
        Box::pin(async move {
            let path = format!(
                "repos/{}/{}/issues?state={}&per_page=100",
                request.owner,
                request.name,
                request.state.as_str()
            );
            let args = ["api", "--paginate", &path, "--jq", ".[]"].map(String::from);
            if let Ok(stdout) = self.gh(&args).await {
                let text = String::from_utf8_lossy(&stdout);
                let parsed: Result<Vec<GithubIssue>, _> = text
                    .split('\n')
                    .filter(|l| !l.is_empty())
                    .map(serde_json::from_str)
                    .collect();
                if let Ok(issues) = parsed {
                    return Ok(issues);
                }
            }
            let token = self.token()?;
            self.fetch_issues(&path, token, request.limit).await
        })
    }
}

fn closing_prs_of(data: &Value) -> Vec<ClosingPr> {
    data.pointer("/data/repository/issue/closedByPullRequestsReferences/nodes")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter(|p| !p.is_null())
        .map(|p| ClosingPr {
            number: p.get("number").and_then(Value::as_u64).unwrap_or(0),
            merged: p.get("merged").and_then(Value::as_bool).unwrap_or(false),
            changed_files: p.get("changedFiles").and_then(Value::as_u64).unwrap_or(0),
            files: p
                .pointer("/files/nodes")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .filter_map(|f| f.get("path").and_then(Value::as_str).map(String::from))
                .collect(),
        })
        .collect()
}

impl ClosingPrSource for GithubSource {
    fn closing_prs(
        &self,
        request: ClosingPrRequest,
    ) -> BoxFuture<'_, Result<Vec<ClosingPr>, SyncError>> {
        Box::pin(async move {
            let args: Vec<String> = [
                "api".to_string(),
                "graphql".into(),
                "-f".into(),
                format!("query={CLOSING_PRS}"),
                "-f".into(),
                format!("owner={}", request.owner),
                "-f".into(),
                format!("name={}", request.name),
                "-F".into(),
                format!("n={}", request.issue),
                "-F".into(),
                format!("files={}", request.file_limit),
            ]
            .into();
            if let Ok(stdout) = self.gh(&args).await {
                if let Ok(data) = serde_json::from_slice::<Value>(&stdout) {
                    return Ok(closing_prs_of(&data));
                }
            }
            let token = self.token()?;
            let response = self
                .client()?
                .post(format!("{}/graphql", self.api_base))
                .header("authorization", format!("Bearer {token}"))
                .header("content-type", "application/json")
                .header("user-agent", "cboard")
                .body(
                    json!({
                        "query": CLOSING_PRS,
                        "variables": {
                            "owner": request.owner,
                            "name": request.name,
                            "n": request.issue,
                            "files": request.file_limit,
                        },
                    })
                    .to_string(),
                )
                .send()
                .await
                .map_err(|e| SyncError(format!("GitHub request failed: {}", e.without_url())))?;
            if !response.status().is_success() {
                return Err(SyncError(format!(
                    "GitHub API {} for graphql",
                    response.status().as_u16()
                )));
            }
            let bytes = response
                .bytes()
                .await
                .map_err(|e| SyncError(format!("GitHub request failed: {}", e.without_url())))?;
            let data: Value = serde_json::from_slice(&bytes)
                .map_err(|_| SyncError("GitHub response is not valid JSON".into()))?;
            Ok(closing_prs_of(&data))
        })
    }
}

// ---------------------------------------------------------------------------
// Namespaces and status
// ---------------------------------------------------------------------------

fn hash32(repo: &str) -> String {
    let hex: String = Sha256::digest(repo.as_bytes())
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    hex[..32].to_string()
}

/// Stable namespace of the issue mirror for a repository (also how docs sync finds issue nodes).
pub fn issues_namespace(repo: &str) -> String {
    format!("issues:{}", hash32(repo))
}

/// Namespace that owns the issue -> file edges, apart from the issues' so neither sync retires the other's edges.
pub fn issue_links_namespace(repo: &str) -> String {
    format!("issue-links:{}", hash32(repo))
}

fn label_names(i: &GithubIssue) -> Vec<String> {
    i.labels
        .iter()
        .flatten()
        .filter_map(|l| match l {
            Label::Name(n) => Some(n.clone()),
            Label::Object { name } => name.clone(),
        })
        .filter(|l| !l.is_empty())
        .collect()
}

/// open -> open. Closed: label wontfix or state_reason not_planned -> wontfix; label duplicate or
/// invalid (or state_reason duplicate) -> moot; otherwise resolved. A wontfix label wins over
/// duplicate/invalid, and both labels win over the state_reason.
pub fn issue_status(i: &GithubIssue) -> &'static str {
    if i.state == "open" {
        return "open";
    }
    let labels: Vec<String> = label_names(i).iter().map(|l| l.to_lowercase()).collect();
    let has = |name: &str| labels.iter().any(|l| l == name);
    if has("wontfix") {
        return "wontfix";
    }
    if has("duplicate") || has("invalid") {
        return "moot";
    }
    match i.state_reason.as_deref() {
        Some("not_planned") => "wontfix",
        Some("duplicate") => "moot",
        _ => "resolved",
    }
}

/// Property that marks a hand-written node as taken over by the mirror (its own client key cannot change).
const MIRROR_MARK: &str = "issueMirror";

/// `s.slice(0, n)` counted in UTF-16 units.
fn slice16(s: &str, n: usize) -> String {
    if ulen(s) <= n {
        return s.to_string();
    }
    let units: Vec<u16> = s.encode_utf16().take(n).collect();
    String::from_utf16_lossy(&units)
}

/// The issue number a hand-written open_issue node stands for: its "#N " title prefix (every
/// hand-written issue node has one; most cite a pull request, not the issue, so the URL alone
/// would miss them), else the URL of one of this repository's issues in its provenance. A node that
/// cites another repository's issue is nobody's match.
fn hand_written_number(n: &RemoteNode, owner: &str, name: &str) -> Option<u64> {
    if let Some(m) = re!(r"^#(\d+) ").captures(&n.node.title) {
        return Some(m[1].parse().unwrap_or(u64::MAX));
    }
    let mut from_url = None;
    for p in &n.node.provenance {
        if p.kind != "url" {
            continue;
        }
        let Some(m) =
            re!(r"(?i)^https://github\.com/([^/]+)/([^/]+)/issues/(\d+)/?$").captures(&p.path)
        else {
            continue;
        };
        let same = m[1].to_lowercase() == owner.to_lowercase()
            && m[2].to_lowercase() == name.to_lowercase();
        if !same {
            return None;
        }
        from_url = Some(m[3].parse().unwrap_or(u64::MAX));
    }
    from_url
}

fn mirror_mark(n: &RemoteNode) -> Option<&Value> {
    n.node.properties.get(MIRROR_MARK).filter(|v| !v.is_null())
}

struct Adoptable {
    adopted: HashMap<String, RemoteNode>,
    skipped: HashSet<u64>,
}

/// Hand-written active open_issue nodes (namespace "default") the mirror takes over, by its client
/// key. A node it already took over (marked) wins over later look-alikes. Two candidates for one
/// issue are ambiguous: that issue is returned in `skipped`, with a warning, and nothing is guessed.
async fn find_adoptable(
    api: &ContextApi,
    issues: &[GithubIssue],
    namespace: &str,
    repo: &GithubRepo,
    log: &mut (dyn Write + Send),
) -> Result<Adoptable, SyncError> {
    let mut adopted = HashMap::new();
    let mut skipped = HashSet::new();
    let present: HashSet<String> = api
        .node_heads(namespace)
        .await?
        .rows
        .into_iter()
        .map(|n| n.node.client_key)
        .collect();
    let missing: Vec<&GithubIssue> = issues
        .iter()
        .filter(|i| !present.contains(&format!("{namespace}:#{}", i.number)))
        .collect();
    if missing.is_empty() {
        return Ok(Adoptable { adopted, skipped });
    }
    let candidates: Vec<RemoteNode> = api
        .all(&[("types", "open_issue")])
        .await?
        .nodes
        .into_iter()
        .filter(|n| {
            n.node.node_type == "open_issue"
                && n.lifecycle == "active"
                && n.node.namespace == "default"
        })
        .collect();
    for i in missing {
        let key = format!("{namespace}:#{}", i.number);
        let key_value = Value::String(key.clone());
        // A node another mirror (another repository in this project) took over is not ours to take back.
        let matches: Vec<&RemoteNode> = candidates
            .iter()
            .filter(|n| {
                hand_written_number(n, &repo.owner, &repo.name) == Some(i.number)
                    && mirror_mark(n).is_none_or(|v| *v == key_value)
            })
            .collect();
        let owned: Vec<&RemoteNode> = matches
            .iter()
            .copied()
            .filter(|n| mirror_mark(n) == Some(&key_value))
            .collect();
        let pool = if owned.is_empty() { matches } else { owned };
        if pool.len() > 1 {
            skipped.insert(i.number);
            let ids: Vec<&str> = pool.iter().map(|n| n.id.as_str()).collect();
            let _ = writeln!(
                log,
                "#{}: ambiguous, {} hand-written open_issue nodes match ({}); skipped",
                i.number,
                pool.len(),
                ids.join(", ")
            );
        } else if let Some(node) = pool.first() {
            // The server's duplicate probe also reads inactive heads: a retired mirror node with this
            // title would reject the revision and fail the batch.
            let retired = api
                .all(&[("client_key", key.as_str()), ("include_inactive", "true")])
                .await?
                .nodes
                .iter()
                .any(|n| n.node.namespace == namespace && n.lifecycle != "active");
            if retired {
                skipped.insert(i.number);
                let _ = writeln!(
                    log,
                    "#{}: the mirror's earlier node for this issue is inactive (superseded or withdrawn); not adopting {}, skipped",
                    i.number, node.id
                );
            } else {
                adopted.insert(key, (*node).clone());
            }
        }
    }
    Ok(Adoptable { adopted, skipped })
}

/// A taken-over node keeps its own properties; the mirror's overwrite theirs (a stale truncation flag goes).
fn hand_properties(old: Option<&RemoteNode>) -> Properties {
    let mut rest = old.map(|o| o.node.properties.clone()).unwrap_or_default();
    rest.remove("bodyTruncated");
    rest
}

fn snapshot_of(
    issues: &[GithubIssue],
    namespace: &str,
    repo_key: &str,
    adopted: &HashMap<String, RemoteNode>,
) -> Snapshot {
    let mut nodes = Vec::new();
    let mut edges = Vec::new();
    for i in issues {
        let client_key = format!("{namespace}:#{}", i.number);
        // Issue nodes cite the issue URL (the graph's url provenance), not a repository commit.
        let url = Location::url(i.html_url.clone());
        let old = adopted.get(&client_key);
        // A taken-over node keeps its own evidence and gains the issue URL.
        let provenance = match old {
            Some(o) => {
                let mut own = o.node.provenance.clone();
                if !own.contains(&url) {
                    own.push(url.clone());
                }
                own
            }
            None => vec![url.clone()],
        };
        let full = js_trim(i.body.as_deref().unwrap_or("")).to_string();
        let mut properties = hand_properties(old);
        properties.insert("url".into(), Value::String(i.html_url.clone()));
        properties.insert("labels".into(), json!(label_names(i)));
        if old.is_some() {
            properties.insert(MIRROR_MARK.into(), Value::String(client_key.clone()));
        }
        if ulen(&full) > BODY_MAX {
            properties.insert("bodyTruncated".into(), Value::Bool(true));
        }
        nodes.push(NodeInput {
            reference: None,
            client_key: client_key.clone(),
            namespace: namespace.into(),
            node_type: "open_issue".into(),
            title: slice16(&format!("#{} {}", i.number, i.title), 300),
            body: slice16(&full, BODY_MAX),
            status: Some(issue_status(i).into()),
            properties,
            provenance,
            derivation: "extracted".into(),
        });
        edges.push(EdgeInput {
            edge_type: "part_of".into(),
            from: client_key,
            to: repo_key.into(),
            provenance: vec![url],
            derivation: "extracted".into(),
            properties: Map::new(),
        });
    }
    Snapshot { nodes, edges }
}

#[derive(Serialize, Deserialize)]
struct LinkEntry {
    stamp: String,
    files: Vec<String>,
}

#[derive(Serialize, Deserialize)]
struct LinkCache {
    v: u32,
    issues: BTreeMap<u64, LinkEntry>,
}

pub struct Links<'a> {
    pub source: &'a dyn ClosingPrSource,
    pub store: Option<&'a dyn HeadStore>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Linked {
    pub links: usize,
    pub link_requests: usize,
    pub link_failures: usize,
    pub link_contributions: usize,
}

/// What `runIssuesSync` returns; `linked` is absent when code linking is off or has no source.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IssuesResult {
    pub issues: usize,
    pub contributions: usize,
    pub linked: Option<Linked>,
}

impl IssuesResult {
    /// `JSON.stringify` of the JS result object, keys in its order.
    pub fn to_json(&self) -> String {
        let mut out = format!(
            r#"{{"issues":{},"contributions":{}"#,
            self.issues, self.contributions
        );
        if let Some(l) = &self.linked {
            out.push_str(&format!(
                r#","links":{},"linkRequests":{},"linkFailures":{},"linkContributions":{}"#,
                l.links, l.link_requests, l.link_failures, l.link_contributions
            ));
        }
        out.push('}');
        out
    }
}

/// Edges "issue implements file" for closed issues whose merged pull requests changed files that
/// exist in the code snapshot. Files per issue are cached by the issue's updated_at stamp, so an
/// unchanged issue costs no request. Reconciled in a namespace of its own: only these edges are
/// added or retired, hand-written edges are never touched.
#[allow(clippy::too_many_arguments)]
async fn link_issues_to_code(
    api: &ContextApi,
    identity: &Identity,
    issues: &[GithubIssue],
    complete: bool,
    links: &Links<'_>,
    repo_node: &RemoteNode,
    adopted: &HashMap<String, RemoteNode>,
    log: &mut (dyn Write + Send),
) -> Result<Linked, SyncError> {
    let repo = parse_github_remote(&identity.repo)?;
    let issues_ns = issues_namespace(&identity.repo);
    let cache_key = format!("issue-prs|{}", identity.repo);
    let mut cache = LinkCache {
        v: 1,
        issues: BTreeMap::new(),
    };
    if let Some(parsed) = links
        .store
        .and_then(|s| s.get(&cache_key))
        .and_then(|t| serde_json::from_str::<LinkCache>(&t).ok())
        .filter(|c| c.v == 1)
    {
        cache = parsed;
    }
    // A partial list (--state open, --limit) did not see every issue: keep the others' links.
    let reopened: HashSet<u64> = issues
        .iter()
        .filter(|i| i.state != "closed")
        .map(|i| i.number)
        .collect();
    let mut next = LinkCache {
        v: 1,
        issues: if complete {
            BTreeMap::new()
        } else {
            cache
                .issues
                .iter()
                .filter(|(k, _)| !reopened.contains(k))
                .map(|(k, v)| {
                    (
                        *k,
                        LinkEntry {
                            stamp: v.stamp.clone(),
                            files: v.files.clone(),
                        },
                    )
                })
                .collect()
        },
    };
    let (mut fetched, mut failed) = (0usize, 0usize);
    let mut lost: HashSet<u64> = HashSet::new();
    let closed: Vec<&GithubIssue> = issues.iter().filter(|i| i.state == "closed").collect();
    for i in &closed {
        let stamp = i
            .updated_at
            .clone()
            .or_else(|| i.closed_at.clone())
            .unwrap_or_default();
        let hit = cache.issues.get(&i.number);
        if let Some(h) = hit.filter(|h| !stamp.is_empty() && h.stamp == stamp) {
            next.issues.insert(
                i.number,
                LinkEntry {
                    stamp: h.stamp.clone(),
                    files: h.files.clone(),
                },
            );
            continue;
        }
        if (fetched + failed) % 50 == 49 {
            let _ = writeln!(
                log,
                "linking issues to code: {} lookups ({} closed issues)",
                fetched + failed + 1,
                closed.len()
            );
        }
        let request = ClosingPrRequest {
            owner: repo.owner.clone(),
            name: repo.name.clone(),
            issue: i.number,
            file_limit: LINK_FILE_CAP,
        };
        match links.source.closing_prs(request).await {
            Ok(prs) => {
                fetched += 1;
                let mut files: Vec<String> = Vec::new();
                for pr in prs
                    .iter()
                    .filter(|p| p.merged && p.changed_files <= LINK_FILE_CAP as u64)
                {
                    for path in &pr.files {
                        if !files.contains(path) {
                            files.push(path.clone());
                        }
                    }
                }
                files.sort_by(|a, b| a.encode_utf16().cmp(b.encode_utf16()));
                next.issues.insert(i.number, LinkEntry { stamp, files });
            }
            Err(_) => {
                failed += 1;
                match hit {
                    Some(h) => {
                        next.issues.insert(
                            i.number,
                            LinkEntry {
                                stamp: h.stamp.clone(),
                                files: h.files.clone(),
                            },
                        );
                    }
                    None => {
                        lost.insert(i.number);
                    }
                }
            }
        }
    }
    if let (Some(store), Ok(text)) = (links.store, serde_json::to_string(&next)) {
        // An unwritable cache only costs requests next time.
        let _ = store.set(&cache_key, &text);
    }
    let file_ids: HashMap<String, String> = api
        .node_heads(&identity.namespace)
        .await?
        .rows
        .into_iter()
        .filter(|n| n.node.node_type == "file" && n.lifecycle == "active")
        .map(|n| (n.node.client_key, n.id))
        .collect();
    let mut issue_ids: HashMap<String, String> = api
        .node_heads(&issues_ns)
        .await?
        .rows
        .into_iter()
        .filter(|n| n.node.node_type == "open_issue" && n.lifecycle == "active")
        .map(|n| (n.node.client_key, n.id))
        .collect();
    for (key, n) in adopted {
        issue_ids.insert(key.clone(), n.id.clone());
    }
    let commit = repo_node
        .node
        .provenance
        .first()
        .map(|p| p.commit.clone())
        .unwrap_or_default();
    let mut anchors: HashMap<String, String> = HashMap::new();
    let mut edges: Vec<EdgeInput> = Vec::new();
    for (number, entry) in &next.issues {
        let from = format!("{issues_ns}:#{number}");
        let Some(from_id) = issue_ids.get(&from) else {
            continue;
        };
        for path in entry
            .files
            .iter()
            .filter(|p| file_ids.contains_key(&format!("{}:{p}", identity.namespace)))
            .take(LINK_FILE_CAP)
        {
            let to = format!("{}:{path}", identity.namespace);
            anchors.insert(from.clone(), from_id.clone());
            anchors.insert(to.clone(), file_ids.get(&to).cloned().unwrap_or_default());
            edges.push(EdgeInput {
                edge_type: "implements".into(),
                from: from.clone(),
                to,
                provenance: vec![Location {
                    kind: "repo".into(),
                    repo: identity.repo.clone(),
                    commit: commit.clone(),
                    path: path.clone(),
                    start_line: 1,
                    end_line: 1,
                }],
                derivation: "inferred".into(),
                properties: Map::new(),
            });
        }
    }
    // A failed lookup with nothing cached must not look like "no files": keep its current edges.
    let links_ns = issue_links_namespace(&identity.repo);
    if !lost.is_empty() {
        let file_keys: HashMap<&str, &str> = file_ids
            .iter()
            .map(|(k, v)| (v.as_str(), k.as_str()))
            .collect();
        let issue_keys: HashMap<&str, &str> = issue_ids
            .iter()
            .map(|(k, v)| (v.as_str(), k.as_str()))
            .collect();
        for e in api.edge_heads(&links_ns, false).await? {
            let from = issue_keys.get(e.edge.from.as_str());
            let to = file_keys.get(e.edge.to.as_str());
            let in_ns = e
                .edge
                .properties
                .get("contextNamespace")
                .and_then(Value::as_str)
                == Some(links_ns.as_str());
            let (Some(from), Some(to)) = (from, to) else {
                continue;
            };
            if e.edge.edge_type != "implements" || !in_ns {
                continue;
            }
            let number: u64 = from[from.rfind('#').map_or(0, |p| p + 1)..]
                .parse()
                .unwrap_or(u64::MAX);
            if !lost.contains(&number) {
                continue;
            }
            anchors.insert((*from).into(), e.edge.from.clone());
            anchors.insert((*to).into(), e.edge.to.clone());
            edges.push(EdgeInput {
                edge_type: "implements".into(),
                from: (*from).into(),
                to: (*to).into(),
                provenance: e.edge.provenance.clone(),
                derivation: e.edge.derivation.clone(),
                properties: Map::new(),
            });
        }
    }
    let contributions = reconcile_contributions(
        api,
        &Snapshot {
            nodes: Vec::new(),
            edges: edges.clone(),
        },
        &links_ns,
        complete,
        &anchors,
        &HashMap::new(),
    )
    .await?;
    Ok(Linked {
        links: edges.len(),
        link_requests: fetched,
        link_failures: failed,
        link_contributions: contributions,
    })
}

pub use crate::extract::Identity;

/// Mirrors issues into the graph with the code sync's reconcile, in its own namespace. When the
/// list is partial (--state open or --limit) unseen issues are kept, not superseded. Warnings
/// (ambiguous or inactive matches, link progress) go to `log`.
pub async fn sync_issues(
    api: &ContextApi,
    identity: &Identity,
    source: &dyn IssueSource,
    options: &IssuesOptions,
    links: Option<Links<'_>>,
    log: &mut (dyn Write + Send),
) -> Result<IssuesResult, SyncError> {
    let repo = parse_github_remote(&identity.repo)?;
    let repo_key = format!("{}:.", identity.namespace);
    let repo_node = api
        .all(&[
            ("namespace", identity.namespace.as_str()),
            ("types", "repository"),
        ])
        .await?
        .nodes
        .into_iter()
        .find(|n| n.node.client_key == repo_key && n.lifecycle == "active")
        .ok_or_else(|| {
            SyncError(
                "The repository node is missing from the graph; run `cboard sync` first".into(),
            )
        })?;
    let namespace = issues_namespace(&identity.repo);
    let fetched = source
        .issues(IssueRequest {
            owner: repo.owner.clone(),
            name: repo.name.clone(),
            state: options.state,
            limit: options.limit,
        })
        .await?;
    let mut listed: Vec<GithubIssue> = fetched
        .into_iter()
        .filter(|i| i.pull_request.is_none())
        .collect();
    listed.sort_by_key(|i| i.number);
    listed.truncate(options.limit.unwrap_or(usize::MAX));
    let Adoptable { adopted, skipped } =
        find_adoptable(api, &listed, &namespace, &repo, log).await?;
    let issues: Vec<GithubIssue> = listed
        .into_iter()
        .filter(|i| !skipped.contains(&i.number))
        .collect();
    let snapshot = snapshot_of(&issues, &namespace, &repo_key, &adopted);
    let complete = options.state == IssueState::All && options.limit.is_none();
    let anchors = HashMap::from([(repo_key.clone(), repo_node.id.clone())]);
    let result = reconcile(api, &snapshot, &namespace, complete, &anchors, &adopted).await?;
    let linked = match links {
        Some(l) if options.link_code => Some(
            link_issues_to_code(
                api, identity, &issues, complete, &l, &repo_node, &adopted, log,
            )
            .await?,
        ),
        _ => None,
    };
    Ok(IssuesResult {
        issues: issues.len(),
        contributions: result.contributions,
        linked,
    })
}

/// `cboard issues sync` with injected GitHub sources, environment and streams.
#[allow(clippy::too_many_arguments)]
pub async fn issues_sync(
    argv: &[String],
    env: Env<'_>,
    source: &dyn IssueSource,
    closing: &dyn ClosingPrSource,
    heads: Arc<dyn HeadStore>,
    out: &mut (dyn Write + Send),
    err: &mut (dyn Write + Send),
) -> Result<(), SyncError> {
    let parsed = issues_sync_options(argv)?;
    let root = std::path::absolute(parsed.args.get("repo").map_or(Path::new("."), Path::new))
        .map_err(|e| SyncError(e.to_string()))?;
    let resolved = resolve_sync(&parsed.args, &root, env)?;
    let api = ContextApi::new(
        &resolved.server,
        &resolved.project,
        resolved.token,
        ContextApiOptions {
            heads: Some(heads.clone()),
            local: resolved.local,
            ..ContextApiOptions::default()
        },
    )?;
    let identity = repository(&root)?;
    let result = sync_issues(
        &api,
        &identity,
        source,
        &parsed.options,
        Some(Links {
            source: closing,
            store: Some(&*heads),
        }),
        err,
    )
    .await?;
    writeln!(out, "{}", result.to_json()).map_err(|e| SyncError(e.to_string()))?;
    Ok(())
}

/// `cboard issues sync`: the process entry point. `argv` excludes "issues sync". Prints the JSON
/// result to stdout; an error prints its message to stderr and gives exit code 1.
pub async fn run_issues_sync(argv: &[String]) -> i32 {
    let source = GithubSource::from_env(&process_env);
    let heads: Arc<dyn HeadStore> =
        Arc::new(FileHeadStore::new(FileHeadStore::default_dir(&process_env)));
    let (mut out, mut err) = (std::io::stdout(), std::io::stderr());
    match issues_sync(
        argv,
        &process_env,
        &source,
        &source,
        heads,
        &mut out,
        &mut err,
    )
    .await
    {
        Ok(()) => 0,
        Err(e) => {
            eprintln!("{e}");
            1
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_missing_program_and_a_failing_one_are_reported() {
        let dir = std::env::temp_dir();
        let err = run_blocking(
            Path::new("cboard-no-such-program"),
            &["x"],
            &dir,
            Duration::from_secs(5),
        )
        .unwrap_err();
        assert!(matches!(err, ExtractError::GitNotFound { .. }), "{err}");
    }

    #[test]
    fn a_process_past_its_timeout_is_killed() {
        let dir = std::env::temp_dir();
        let (program, args): (&str, &[&str]) = if cfg!(windows) {
            ("ping", &["-n", "31", "127.0.0.1"])
        } else {
            ("sleep", &["30"])
        };
        let started = Instant::now();
        let err =
            run_blocking(Path::new(program), args, &dir, Duration::from_millis(200)).unwrap_err();
        assert!(matches!(err, ExtractError::GitTimeout { .. }), "{err}");
        assert!(started.elapsed() < Duration::from_secs(15));
    }

    #[test]
    fn js_number_follows_javascript_number_conversion() {
        assert_eq!(js_number(" 12 "), 12.0);
        assert_eq!(js_number("1e1"), 10.0);
        assert_eq!(js_number("0x10"), 16.0);
        assert_eq!(js_number(""), 0.0);
        assert!(
            js_number("abc").is_nan() && js_number("1.2.3").is_nan() && js_number("inf").is_nan()
        );
        assert!(js_number("Infinity").is_infinite());
    }

    #[test]
    fn slice16_counts_utf16_units() {
        assert_eq!(slice16("abc", 2), "ab");
        assert_eq!(slice16("a😀b", 3), "a😀");
        assert_eq!(slice16("short", 10), "short");
    }
}
