//! Code snapshot extraction from a committed git tree.
//! Port of `packages/code-context/src/extract.ts`.

use std::collections::{HashMap, HashSet};
use std::fmt;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use serde::ser::{Serialize, SerializeMap, Serializer};
use serde_json::{Map, Value};
use sha2::{Digest, Sha256};
use tree_sitter::Node;

use crate::adapters::{
    adapter_for, posix, Adapter, AdapterError, ImportFiles, OpenAdapter, WalkContext,
};
use crate::languages::{glob_matcher, language_of};
use crate::model::{EdgeInput, Location, NodeInput, Snapshot};

/// Every git subprocess is killed after this long.
pub const GIT_TIMEOUT: Duration = Duration::from_secs(120);

/// `.cboard.json` `code` block: globs relative to the repository root.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CodeConfig {
    pub include: Option<Vec<String>>,
    pub exclude: Option<Vec<String>>,
    pub max_file_bytes: Option<u64>,
}

/// Why a tracked file got no file node, in summary order.
pub const SKIP_REASONS: [&str; 8] = [
    "unknown-language",
    "binary",
    "minified",
    "generated",
    "vendored",
    "too-large",
    "excluded-dir",
    "excluded-glob",
];

pub const DEFAULT_MAX_FILE_BYTES: u64 = 1_000_000;

const EXCLUDED_DIRS: [&str; 15] = [
    "node_modules",
    ".git",
    ".claude",
    "vendor",
    "dist",
    "build",
    "target",
    "coverage",
    ".next",
    ".venv",
    "venv",
    "__pycache__",
    "bin",
    "obj",
    "generated",
];
const MAX_LINE_CHARS: usize = 10_000;
const SNIPPET_BYTES: usize = 7800;

/// Named counts that keep their insertion order (a JS object): serialized as a JSON object.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Counts(pub Vec<(String, u64)>);

impl Counts {
    pub fn get(&self, name: &str) -> u64 {
        self.0
            .iter()
            .find(|(n, _)| n == name)
            .map_or(0, |(_, c)| *c)
    }
    fn increment(&mut self, name: &str) {
        match self.0.iter_mut().find(|(n, _)| n == name) {
            Some(entry) => entry.1 += 1,
            None => self.0.push((name.to_string(), 1)),
        }
    }
}

impl Serialize for Counts {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(Some(self.0.len()))?;
        for (name, count) in &self.0 {
            map.serialize_entry(name, count)?;
        }
        map.end()
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Summary {
    /// Files by language, in the order languages were first seen.
    pub files: Counts,
    pub symbols: u64,
    pub edges: u64,
    /// Skipped files by reason, every reason of [`SKIP_REASONS`] in that order.
    pub skipped: Counts,
    pub parse_errors: Vec<String>,
    /// The working tree had uncommitted changes; they were not synced (the commit was read).
    pub dirty: bool,
}

/// Repository identity: `repo` (credential-free origin URL or `local:...`), commit, namespace.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Identity {
    pub repo: String,
    pub commit: String,
    pub namespace: String,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Extracted {
    pub snapshot: Snapshot,
    pub namespace: String,
    pub repo: String,
    pub commit: String,
    pub summary: Summary,
}

#[derive(Debug)]
pub enum ExtractError {
    /// The git program could not be started.
    GitNotFound {
        program: PathBuf,
    },
    /// A git command exited non-zero.
    Git {
        command: String,
        stderr: String,
    },
    /// A git command ran past [`GIT_TIMEOUT`] and was killed.
    GitTimeout {
        command: String,
    },
    /// The revision does not resolve (for `HEAD`: a repository without commits).
    NoCommit {
        rev: String,
        detail: String,
    },
    InvalidRev(String),
    InvalidCommit,
    InvalidUrl,
    Identity(String),
    Blob(String),
    Parse(String),
    Adapter(AdapterError),
    Io(std::io::Error),
}

impl fmt::Display for ExtractError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::GitNotFound { program } => write!(
                f,
                "git is required to read the repository but could not be started ({}); install git and make sure it is on PATH",
                program.display()
            ),
            Self::Git { command, stderr } => {
                write!(f, "Command failed: {command}")?;
                if !stderr.trim().is_empty() {
                    write!(f, "\n{}", stderr.trim())?;
                }
                Ok(())
            }
            Self::GitTimeout { command } => write!(
                f,
                "Command timed out after {} s: {command}",
                GIT_TIMEOUT.as_secs()
            ),
            Self::NoCommit { rev, detail } => write!(
                f,
                "Cannot read {rev}: the repository has no such commit (a new repository needs a first commit). git: {}",
                detail.trim()
            ),
            Self::InvalidRev(rev) => write!(f, "Invalid revision: {rev}"),
            Self::InvalidCommit => f.write_str("Invalid repository commit"),
            Self::InvalidUrl => f.write_str("Invalid URL"),
            Self::Identity(path) => write!(f, "Repository identity exceeds graph limits: {path}"),
            Self::Blob(sha) => write!(f, "Cannot read blob {sha}"),
            Self::Parse(path) => write!(f, "Parse failed: {path}"),
            Self::Adapter(e) => e.fmt(f),
            Self::Io(e) => e.fmt(f),
        }
    }
}

impl std::error::Error for ExtractError {}

impl From<AdapterError> for ExtractError {
    fn from(e: AdapterError) -> Self {
        Self::Adapter(e)
    }
}

// ---- git ----------------------------------------------------------------------------------------

struct Git<'a> {
    program: &'a Path,
    root: &'a Path,
}

impl Git<'_> {
    /// Runs git in the repository; a non-zero exit is an error carrying stderr.
    fn run(&self, args: &[&str], input: Option<Vec<u8>>) -> Result<Vec<u8>, ExtractError> {
        let command = format!("git {}", args.join(" "));
        let mut child = Command::new(self.program)
            .args(args)
            .current_dir(self.root)
            .stdin(if input.is_some() {
                Stdio::piped()
            } else {
                Stdio::null()
            })
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|e| {
                if e.kind() == std::io::ErrorKind::NotFound {
                    ExtractError::GitNotFound {
                        program: self.program.to_path_buf(),
                    }
                } else {
                    ExtractError::Io(e)
                }
            })?;
        let writer = input.map(|bytes| {
            let mut stdin = child.stdin.take().expect("stdin is piped");
            std::thread::spawn(move || {
                // A closed pipe means git stopped reading; its exit status reports why.
                let _ = stdin.write_all(&bytes);
            })
        });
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
        let deadline = Instant::now() + GIT_TIMEOUT;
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
        if let Some(writer) = writer {
            let _ = writer.join();
        }
        let stdout = out.join().unwrap_or_default();
        let stderr = String::from_utf8_lossy(&err.join().unwrap_or_default()).into_owned();
        if !status.success() {
            return Err(ExtractError::Git { command, stderr });
        }
        Ok(stdout)
    }

    /// `execFileSync(...).trim()` as text.
    fn text(&self, args: &[&str]) -> Result<String, ExtractError> {
        Ok(String::from_utf8_lossy(&self.run(args, None)?)
            .trim()
            .to_string())
    }

    /// Reads blobs in one `git cat-file --batch` process; returns contents in request order.
    fn read_blobs(&self, shas: &[&str]) -> Result<Vec<Vec<u8>>, ExtractError> {
        if shas.is_empty() {
            return Ok(Vec::new());
        }
        let out = self.run(
            &["cat-file", "--batch"],
            Some(format!("{}\n", shas.join("\n")).into_bytes()),
        )?;
        let mut blobs = Vec::with_capacity(shas.len());
        let mut offset = 0;
        for sha in shas {
            let end = out[offset.min(out.len())..]
                .iter()
                .position(|b| *b == b'\n')
                .map(|p| offset + p)
                .ok_or_else(|| ExtractError::Blob(sha.to_string()))?;
            let header = String::from_utf8_lossy(&out[offset..end]).into_owned();
            let mut fields = header.split(' ');
            let (_, kind, size) = (fields.next(), fields.next(), fields.next());
            let size: usize = match (kind, size.and_then(|s| s.parse().ok())) {
                (Some("blob"), Some(size)) => size,
                _ => return Err(ExtractError::Blob(sha.to_string())),
            };
            let start = end + 1;
            let stop = (start + size).min(out.len());
            blobs.push(out[start..stop].to_vec());
            offset = start + size + 1;
        }
        Ok(blobs)
    }
}

// ---- repository identity ----------------------------------------------------------------------

static WARNED_LOCAL: AtomicBool = AtomicBool::new(false);

/// Stable identity that `connect` stores in `.cboard.json` (the root commit hash).
fn configured_repo_id(root: &Path) -> String {
    std::fs::read_to_string(root.join(".cboard.json"))
        .ok()
        .and_then(|text| serde_json::from_str::<Value>(&text).ok())
        .and_then(|v| v.get("repoId").and_then(Value::as_str).map(str::to_string))
        .unwrap_or_default()
}

fn sha256_hex(bytes: impl AsRef<[u8]>) -> String {
    let digest = Sha256::digest(bytes.as_ref());
    digest.iter().map(|b| format!("{b:02x}")).collect()
}

/// Removes credentials, query and fragment from an origin URL (WHATWG URL, as the JS did).
fn strip_credentials(repo: &str) -> Result<String, ExtractError> {
    let mut url = url::Url::parse(repo).map_err(|_| ExtractError::InvalidUrl)?;
    let _ = url.set_username("");
    let _ = url.set_password(None);
    url.set_query(None);
    url.set_fragment(None);
    Ok(url.to_string())
}

fn absolute_root(root: &Path) -> PathBuf {
    std::path::absolute(root).unwrap_or_else(|_| root.to_path_buf())
}

/// Resolves `dir` to the enclosing Git working tree's toplevel (`git rev-parse --show-toplevel`),
/// falling back to `absolute_root(dir)` outside a work tree (for example bare repositories or
/// non-git paths, which downstream git calls report with their usual errors).
pub fn git_toplevel(dir: &Path, git_program: &Path) -> PathBuf {
    let abs = absolute_root(dir);
    let git = Git {
        program: git_program,
        root: &abs,
    };
    match git.text(&["rev-parse", "--show-toplevel"]) {
        Ok(top) if !top.is_empty() => absolute_root(Path::new(&top)),
        _ => abs,
    }
}

/// Repository identity at `HEAD` using `git` from PATH.
pub fn repository(root: &Path) -> Result<Identity, ExtractError> {
    repository_at(root, "HEAD", Path::new("git"))
}

/// Repository identity at a revision, with an explicit git program.
pub fn repository_at(root: &Path, rev: &str, git_program: &Path) -> Result<Identity, ExtractError> {
    let root = git_toplevel(root, git_program);
    let git = Git {
        program: git_program,
        root: &root,
    };
    identity(&git, rev)
}

fn identity(git: &Git, rev: &str) -> Result<Identity, ExtractError> {
    if rev.is_empty() || rev.starts_with('-') {
        return Err(ExtractError::InvalidRev(rev.to_string()));
    }
    let commit = match git.text(&[
        "rev-parse",
        "--verify",
        "--quiet",
        &format!("{rev}^{{commit}}"),
    ]) {
        Ok(commit) => commit,
        Err(ExtractError::Git { stderr, .. }) => {
            return Err(ExtractError::NoCommit {
                rev: rev.to_string(),
                detail: if stderr.trim().is_empty() {
                    format!("{rev} does not name a commit")
                } else {
                    stderr
                },
            })
        }
        Err(e) => return Err(e),
    };
    if commit.len() != 40
        || !commit
            .bytes()
            .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
    {
        return Err(ExtractError::InvalidCommit);
    }
    let mut repo = match git.text(&["remote", "get-url", "origin"]) {
        Ok(url) => url,
        Err(ExtractError::Git { .. }) => String::new(),
        Err(e) => return Err(e),
    };
    // Strip credentials before persisting identities or provenance.
    if repo.contains("://") {
        repo = strip_credentials(&repo)?;
    }
    if repo.is_empty() {
        let repo_id = configured_repo_id(git.root);
        if !repo_id.is_empty() {
            repo = format!("local:{repo_id}");
        } else {
            let common = git.text(&["rev-parse", "--path-format=absolute", "--git-common-dir"])?;
            repo = format!("local:{}", common.replace('\\', "/"));
            if !WARNED_LOCAL.swap(true, Ordering::SeqCst) {
                eprintln!(
                    "cboard: no origin remote and no repoId in .cboard.json; this clone gets its own namespace. Run \x60cboard connect\x60 to store a stable repoId."
                );
            }
        }
    }
    let namespace = format!("code:{}", &sha256_hex(&repo)[..32]);
    Ok(Identity {
        repo,
        commit,
        namespace,
    })
}

/// The optional `code` block of the repository's `.cboard.json`; malformed values are ignored.
pub fn code_config(root: &Path) -> CodeConfig {
    let Some(parsed) = std::fs::read_to_string(root.join(".cboard.json"))
        .ok()
        .and_then(|text| serde_json::from_str::<Value>(&text).ok())
    else {
        return CodeConfig::default();
    };
    let code = match parsed.get("code") {
        Some(Value::Object(code)) => code,
        _ => return CodeConfig::default(),
    };
    let globs = |value: Option<&Value>| match value {
        Some(Value::Array(items)) => Some(
            items
                .iter()
                .filter_map(|v| v.as_str().map(str::to_string))
                .collect(),
        ),
        _ => None,
    };
    CodeConfig {
        include: globs(code.get("include")),
        exclude: globs(code.get("exclude")),
        // Sizes are whole bytes, so `size > 10.5` is `size > 10`.
        max_file_bytes: code
            .get("maxFileBytes")
            .and_then(Value::as_f64)
            .filter(|n| *n > 0.0)
            .map(|n| n.floor() as u64),
    }
}

/// `.gitattributes` at the repository root only (no nested files, macro attributes or quoted
/// patterns). Supports `linguist-generated` and `linguist-vendored` set, `=true`, unset
/// (`-attr`, `!attr`) or `=false`; the last matching line wins.
struct AttributeRules(Vec<(crate::languages::GlobMatcher, Vec<String>)>);

impl AttributeRules {
    fn parse(text: &str) -> Self {
        let mut rules = Vec::new();
        for line in text.split('\n') {
            let line = line.strip_suffix('\r').unwrap_or(line);
            let mut words = line.split_whitespace();
            if let Some(pattern) = words.next() {
                if !pattern.starts_with('#') {
                    rules.push((glob_matcher(pattern), words.map(str::to_string).collect()));
                }
            }
        }
        Self(rules)
    }
    fn get(&self, path: &str, attr: &str) -> bool {
        let mut value = false;
        for (matcher, attrs) in &self.0 {
            if matcher.is_match(path) {
                for a in attrs {
                    if a == attr || *a == format!("{attr}=true") {
                        value = true;
                    } else if *a == format!("-{attr}")
                        || *a == format!("!{attr}")
                        || *a == format!("{attr}=false")
                    {
                        value = false;
                    }
                }
            }
        }
        value
    }
}

/// Source text kept in a symbol body: at most 7800 UTF-8 bytes, cut on a character boundary.
fn source_snippet(text: &str) -> String {
    if text.len() <= SNIPPET_BYTES {
        return text.to_string();
    }
    let mut end = 0;
    for (i, c) in text.char_indices() {
        if i + c.len_utf8() > SNIPPET_BYTES {
            break;
        }
        end = i + c.len_utf8();
    }
    text[..end].to_string()
}

/// The graph's limits for a client key, a title and a provenance path, in UTF-16 units.
const MAX_KEY: usize = 1024;
const MAX_TITLE: usize = 300;
const MAX_PATH: usize = 2048;

/// JS string length (UTF-16 code units).
fn js_len(text: &str) -> usize {
    text.encode_utf16().count()
}

/// `text.slice(0, n)` in UTF-16 code units (whole characters only).
fn js_head(text: &str, n: usize) -> &str {
    let mut units = 0;
    for (i, c) in text.char_indices() {
        units += c.len_utf16();
        if units > n {
            return &text[..i];
        }
    }
    text
}

fn is_generated_path(path: &str) -> bool {
    path.ends_with(".d.ts")
        || path.ends_with(".d.cts")
        || path.ends_with(".d.mts")
        || path.contains(".generated.")
        || path.ends_with(".g.dart")
}

// ---- extraction -------------------------------------------------------------------------------

struct Tracked {
    path: String,
    sha: String,
    size: u64,
}

struct Loaded {
    text: String,
    language: &'static str,
}

struct ImportItem {
    from: String,
    source: String,
    path: String,
    line: usize,
}

struct UseItem {
    from: String,
    name: String,
    scope: Vec<String>,
    path: String,
    line: usize,
    kind: &'static str,
}

/// Nodes and edges under construction, with the lookups the JS kept beside them.
struct Builder {
    repo: String,
    commit: String,
    namespace: String,
    nodes: Vec<NodeInput>,
    edges: Vec<EdgeInput>,
    by_key: HashMap<String, usize>,
}

impl Builder {
    /// INV: at most `MAX_KEY` units; a longer key is cut and ends in the hash of the whole one.
    fn key(&self, path: &str, symbol: &str) -> String {
        let key = if symbol.is_empty() {
            format!("{}:{path}", self.namespace)
        } else {
            format!("{}:{path}#{symbol}", self.namespace)
        };
        if js_len(&key) <= MAX_KEY {
            return key;
        }
        let hash = &sha256_hex(&key)[..16];
        format!("{}~{hash}", js_head(&key, MAX_KEY - 17))
    }

    fn provenance(&self, path: &str, start: usize, end: usize) -> Vec<Location> {
        vec![Location {
            kind: "repo".to_string(),
            repo: self.repo.clone(),
            commit: self.commit.clone(),
            path: path.to_string(),
            start_line: start as u64,
            end_line: end as u64,
        }]
    }

    #[allow(clippy::too_many_arguments)]
    fn add(
        &mut self,
        path: &str,
        node_type: &str,
        title: &str,
        start: usize,
        end: usize,
        symbol: &str,
        properties: Map<String, Value>,
    ) -> Result<String, ExtractError> {
        let client_key = self.key(path, symbol);
        // Qualified paths plus a stable suffix distinguish punctuation-normalized paths
        // and identical layouts in different repository roots.
        let hash = format!(" [{}]", &sha256_hex(&client_key)[..16]);
        let room = MAX_TITLE - hash.len();
        let title = if js_len(title) > room {
            format!("{}…{hash}", js_head(title, room - 1))
        } else {
            format!("{title}{hash}")
        };
        if js_len(path) > MAX_PATH {
            return Err(ExtractError::Identity(path.to_string()));
        }
        let node = NodeInput {
            reference: None,
            client_key: client_key.clone(),
            namespace: self.namespace.clone(),
            node_type: node_type.to_string(),
            title,
            body: String::new(),
            status: None,
            properties,
            provenance: self.provenance(path, start, end),
            derivation: "extracted".to_string(),
        };
        self.by_key
            .entry(client_key.clone())
            .or_insert(self.nodes.len());
        self.nodes.push(node);
        Ok(client_key)
    }

    fn edge(&mut self, edge_type: &str, from: &str, to: &str, path: &str, line: usize) {
        self.edges.push(EdgeInput {
            edge_type: edge_type.to_string(),
            from: from.to_string(),
            to: to.to_string(),
            provenance: self.provenance(path, line, line),
            derivation: "extracted".to_string(),
            properties: Map::new(),
        });
    }
}

/// Reads the committed tree of `rev` (`"HEAD"` for a normal sync) with `git` from PATH.
pub fn extract(root: &Path, rev: &str, config: &CodeConfig) -> Result<Extracted, ExtractError> {
    extract_with_git(root, rev, config, Path::new("git"))
}

/// [`extract`] with an explicit git program. A dirty working tree is not an error: the commit is
/// read and `summary.dirty` says so. Non-UTF-8 and oversized files are skipped; syntax errors are
/// recorded in `summary.parseErrors`.
pub fn extract_with_git(
    root: &Path,
    rev: &str,
    config: &CodeConfig,
    git_program: &Path,
) -> Result<Extracted, ExtractError> {
    let root = git_toplevel(root, git_program);
    let git = Git {
        program: git_program,
        root: &root,
    };
    let Identity {
        repo,
        commit,
        namespace,
    } = identity(&git, rev)?;
    let dirty = !git
        .text(&["status", "--porcelain", "--untracked-files=all"])?
        .is_empty();
    let mut summary = Summary {
        skipped: Counts(SKIP_REASONS.iter().map(|r| (r.to_string(), 0)).collect()),
        dirty,
        ..Summary::default()
    };
    let mut b = Builder {
        repo: repo.clone(),
        commit: commit.clone(),
        namespace: namespace.clone(),
        nodes: Vec::new(),
        edges: Vec::new(),
        by_key: HashMap::new(),
    };
    let repo_key = b.add(
        ".",
        "repository",
        &format!("Repository {repo}"),
        1,
        1,
        "",
        Map::new(),
    )?;
    let mut directories: HashMap<String, String> = HashMap::from([(".".to_string(), repo_key)]);

    // `-l` gives each blob's size so oversized files are skipped without reading them.
    let listing = git.run(&["ls-tree", "-r", "-l", "-z", &commit], None)?;
    let listing = String::from_utf8_lossy(&listing);
    let tracked: Vec<Tracked> = listing
        .split('\0')
        .filter(|e| !e.is_empty())
        .filter_map(|entry| {
            let tab = entry.find('\t')?;
            let mut meta = entry[..tab].split_whitespace();
            let (mode, kind, sha, size) = (meta.next()?, meta.next()?, meta.next()?, meta.next());
            // Skip submodules (commit entries) and symlinks.
            (kind == "blob" && mode != "120000" && !sha.is_empty()).then(|| Tracked {
                path: entry[tab + 1..].to_string(),
                sha: sha.to_string(),
                size: size.and_then(|s| s.parse().ok()).unwrap_or(0),
            })
        })
        .collect();
    let attributes = match tracked.iter().find(|e| e.path == ".gitattributes") {
        Some(entry) => {
            let blob = git.read_blobs(&[&entry.sha])?;
            AttributeRules::parse(&String::from_utf8_lossy(
                blob.first().map_or(&[][..], |b| b),
            ))
        }
        None => AttributeRules(Vec::new()),
    };
    let max_bytes = config.max_file_bytes.unwrap_or(DEFAULT_MAX_FILE_BYTES);
    let includes: Vec<_> = config
        .include
        .iter()
        .flatten()
        .map(|p| glob_matcher(p))
        .collect();
    let excludes: Vec<_> = config
        .exclude
        .iter()
        .flatten()
        .map(|p| glob_matcher(p))
        .collect();
    let mut candidates: Vec<&Tracked> = Vec::new();
    for entry in &tracked {
        let path = entry.path.as_str();
        let dirs: Vec<&str> = path.split('/').collect();
        let reason = if dirs[..dirs.len() - 1]
            .iter()
            .any(|p| EXCLUDED_DIRS.contains(p))
        {
            "excluded-dir"
        } else if (!includes.is_empty() && !includes.iter().any(|m| m.is_match(path)))
            || excludes.iter().any(|m| m.is_match(path))
        {
            "excluded-glob"
        } else if is_generated_path(path) || attributes.get(path, "linguist-generated") {
            "generated"
        } else if attributes.get(path, "linguist-vendored") {
            "vendored"
        } else if posix::basename(path).contains(".min.") {
            "minified"
        } else if entry.size > max_bytes {
            "too-large"
        } else {
            candidates.push(entry);
            continue;
        };
        summary.skipped.increment(reason);
    }
    let shas: Vec<&str> = candidates.iter().map(|c| c.sha.as_str()).collect();
    let contents = git.read_blobs(&shas)?;

    // go.mod: no language, but import resolution reads it.
    let mut manifests: HashMap<String, String> = HashMap::new();
    let mut loaded: HashMap<String, Loaded> = HashMap::new();
    let mut files: Vec<String> = Vec::new();
    let mut file_props: Vec<(String, u64, String)> = Vec::new();
    for (entry, buffer) in candidates.iter().zip(contents) {
        let path = &entry.path;
        let text = match (buffer.contains(&0), String::from_utf8(buffer)) {
            (false, Ok(text)) => text,
            _ => {
                summary.skipped.increment("binary");
                continue;
            }
        };
        if posix::basename(path) == "go.mod" {
            manifests.insert(path.clone(), text.clone());
        }
        let Some(language) = language_of(path, js_head(&text, 200)) else {
            summary.skipped.increment("unknown-language");
            continue;
        };
        if text
            .split('\n')
            .any(|line| line.len() > MAX_LINE_CHARS && js_len(line) > MAX_LINE_CHARS)
        {
            summary.skipped.increment("minified");
            continue;
        }
        files.push(path.clone());
        file_props.push((sha256_hex(text.as_bytes()), text.len() as u64, path.clone()));
        loaded.insert(path.clone(), Loaded { text, language });
    }

    let mut imports: Vec<ImportItem> = Vec::new();
    let mut uses: Vec<UseItem> = Vec::new();
    let mut symbols: HashMap<String, String> = HashMap::new();
    let mut open: HashMap<Adapter, OpenAdapter> = HashMap::new();
    for (sha256, bytes, path) in file_props {
        let Loaded { text, language } = &loaded[&path];
        summary.files.increment(language);
        let line_count = text.split('\n').count();
        let lines = if text.is_empty() {
            0
        } else {
            line_count - usize::from(text.ends_with('\n'))
        };
        let mut properties = Map::new();
        properties.insert("language".into(), Value::from(*language));
        properties.insert("sha256".into(), Value::from(sha256));
        properties.insert("bytes".into(), Value::from(bytes));
        properties.insert("lines".into(), Value::from(lines));
        let file = b.add(
            &path,
            "file",
            &format!("File {path}"),
            1,
            line_count,
            "",
            properties,
        )?;
        let file_index = b.by_key[&file];
        let dir = ensure_dir(&mut b, &mut directories, &posix::dirname(&path))?;
        b.edge("contains", &dir, &file, &path, 1);
        if posix::basename(&path) == "package.json" {
            let Ok(manifest) = serde_json::from_str::<Value>(text) else {
                // Same policy as syntax errors below: keep the file node, flag it, carry on.
                flag_parse_error(&mut b, &mut summary, file_index, &path);
                continue;
            };
            package_manifest(&mut b, &path, text, &file, manifest)?;
            continue;
        }
        // Languages without an adapter get file nodes only.
        let Some(adapter) = adapter_for(language) else {
            continue;
        };
        let opened = match open.entry(adapter) {
            std::collections::hash_map::Entry::Occupied(o) => o.into_mut(),
            std::collections::hash_map::Entry::Vacant(v) => v.insert(adapter.open()?),
        };
        let tree = opened
            .parser
            .parse(text, None)
            .ok_or_else(|| ExtractError::Parse(path.clone()))?;
        let root_node = tree.root_node();
        // A file with syntax errors keeps its file node, flagged parseError, with no symbols or
        // imports (a partial tree would give misleading declarations); the sync carries on and the
        // summary lists the file.
        if root_node.has_error() {
            flag_parse_error(&mut b, &mut summary, file_index, &path);
            continue;
        }
        let declarations = opened.symbol_nodes(root_node, text);
        let statements = opened.import_nodes(root_node, text);
        let mut walk = Walk {
            b: &mut b,
            adapter,
            src: text,
            path: &path,
            file: &file,
            declarations: &declarations,
            statements: &statements,
            imports: &mut imports,
            uses: &mut uses,
            symbols: &mut symbols,
        };
        walk.run(root_node)?;
    }

    let mut seen_uses: HashSet<(String, String, String)> = HashSet::new();
    for item in &uses {
        let mut target: Option<&String> = None;
        for depth in (0..=item.scope.len()).rev() {
            let mut qualified = item.scope[..depth].to_vec();
            qualified.push(item.name.clone());
            target = symbols.get(&format!("{}#{}", item.path, qualified.join(".")));
            if target.is_some() {
                break;
            }
        }
        let Some(target) = target else { continue };
        let signature = (item.kind.to_string(), item.from.clone(), target.clone());
        if *target != item.from && seen_uses.insert(signature) {
            let mut properties = Map::new();
            properties.insert(
                "resolution".into(),
                Value::from("same-file lexical name heuristic"),
            );
            let provenance = b.provenance(&item.path, item.line, item.line);
            b.edges.push(EdgeInput {
                edge_type: item.kind.to_string(),
                from: item.from.clone(),
                to: target.clone(),
                provenance,
                derivation: "inferred".to_string(),
                properties,
            });
        }
    }
    let mut texts: HashMap<&str, &str> = manifests
        .iter()
        .map(|(path, text)| (path.as_str(), text.as_str()))
        .collect();
    texts.extend(
        loaded
            .iter()
            .map(|(path, l)| (path.as_str(), l.text.as_str())),
    );
    let import_files = ImportFiles::new(&files, texts);
    for item in &imports {
        let Some(adapter) = loaded.get(&item.path).and_then(|l| adapter_for(l.language)) else {
            continue;
        };
        for to in adapter.resolve_import(&item.source, &item.path, &import_files) {
            let key = b.key(&to, "");
            b.edge("imports", &item.from, &key, &item.path, item.line);
        }
    }
    summary.symbols = b.nodes.iter().filter(|n| n.node_type == "symbol").count() as u64;
    summary.edges = b.edges.len() as u64;
    Ok(Extracted {
        snapshot: Snapshot {
            nodes: b.nodes,
            edges: b.edges,
        },
        namespace,
        repo,
        commit,
        summary,
    })
}

fn flag_parse_error(b: &mut Builder, summary: &mut Summary, file_index: usize, path: &str) {
    b.nodes[file_index]
        .properties
        .insert("parseError".into(), Value::Bool(true));
    summary.parse_errors.push(path.to_string());
}

fn ensure_dir(
    b: &mut Builder,
    directories: &mut HashMap<String, String>,
    path: &str,
) -> Result<String, ExtractError> {
    if let Some(old) = directories.get(path) {
        return Ok(old.clone());
    }
    let parent = ensure_dir(b, directories, &posix::dirname(path))?;
    let id = b.add(
        path,
        "module",
        &format!("Module {path}"),
        1,
        1,
        "",
        Map::new(),
    )?;
    directories.insert(path.to_string(), id.clone());
    b.edge("contains", &parent, &id, path, 1);
    Ok(id)
}

/// JS `String(value)` for the values a package.json dependency map holds.
fn js_string(value: &Value) -> String {
    match value {
        Value::String(s) => s.clone(),
        Value::Null => "null".to_string(),
        Value::Bool(b) => b.to_string(),
        Value::Number(n) => n.to_string(),
        Value::Array(items) => items
            .iter()
            .map(|v| {
                if v.is_null() {
                    String::new()
                } else {
                    js_string(v)
                }
            })
            .collect::<Vec<_>>()
            .join(","),
        Value::Object(_) => "[object Object]".to_string(),
    }
}

/// UTF-16 code-unit order (JS default sort).
fn js_cmp(a: &str, b: &str) -> std::cmp::Ordering {
    a.encode_utf16().cmp(b.encode_utf16())
}

/// `Object.entries(manifest[section] ?? {})` for a JSON value.
fn js_entries(value: Option<&Value>) -> Vec<(String, Value)> {
    match value {
        Some(Value::Object(map)) => map.iter().map(|(k, v)| (k.clone(), v.clone())).collect(),
        Some(Value::Array(items)) => items
            .iter()
            .enumerate()
            .map(|(i, v)| (i.to_string(), v.clone()))
            .collect(),
        Some(Value::String(s)) => s
            .encode_utf16()
            .enumerate()
            .map(|(i, unit)| {
                let text = String::from_utf16_lossy(&[unit]);
                (i.to_string(), Value::from(text))
            })
            .collect(),
        _ => Vec::new(),
    }
}

fn package_manifest(
    b: &mut Builder,
    path: &str,
    text: &str,
    file: &str,
    manifest: Value,
) -> Result<(), ExtractError> {
    let line_count = text.split('\n').count();
    let mut properties = Map::new();
    properties.insert("manifest".into(), manifest.clone());
    let config = b.add(
        path,
        "config",
        &format!("Package configuration {path}"),
        1,
        line_count,
        "manifest",
        properties,
    )?;
    b.edge("contains", file, &config, path, 1);
    for section in [
        "dependencies",
        "devDependencies",
        "peerDependencies",
        "optionalDependencies",
    ] {
        let mut entries = js_entries(manifest.get(section));
        // `.sort()` of [name, version] pairs compares their `String()` forms.
        entries.sort_by(|(an, av), (bn, bv)| {
            js_cmp(
                &format!("{an},{}", js_string(av)),
                &format!("{bn},{}", js_string(bv)),
            )
        });
        for (name, version) in entries {
            let mut properties = Map::new();
            properties.insert("name".into(), Value::from(name.clone()));
            properties.insert("version".into(), version);
            properties.insert("section".into(), Value::from(section));
            let dependency = b.add(
                path,
                "dependency",
                &format!("{path} {section} {name}"),
                1,
                1,
                &format!("{section}:{name}"),
                properties,
            )?;
            b.edge("depends_on", &config, &dependency, path, 1);
        }
    }
    Ok(())
}

/// The declaration walk over one parsed file (pre-order, like the JS recursion).
struct Walk<'a> {
    b: &'a mut Builder,
    adapter: Adapter,
    src: &'a str,
    path: &'a str,
    file: &'a str,
    declarations: &'a HashMap<usize, Option<&'static str>>,
    statements: &'a HashMap<usize, crate::adapters::ImportMatch>,
    imports: &'a mut Vec<ImportItem>,
    uses: &'a mut Vec<UseItem>,
    symbols: &'a mut HashMap<String, String>,
}

struct Frame<'t> {
    node: Node<'t>,
    scope: Vec<String>,
    parent: String,
    exported: bool,
}

impl Walk<'_> {
    fn run(&mut self, root: Node) -> Result<(), ExtractError> {
        let mut stack = vec![Frame {
            node: root,
            scope: Vec::new(),
            parent: self.file.to_string(),
            exported: false,
        }];
        while let Some(frame) = stack.pop() {
            let children = self.visit(&frame)?;
            stack.extend(children.into_iter().rev());
        }
        Ok(())
    }

    /// Handles one node and returns its children's frames in source order.
    fn visit<'t>(&mut self, frame: &Frame<'t>) -> Result<Vec<Frame<'t>>, ExtractError> {
        let node = frame.node;
        let src = self.src;
        let is_export = frame.exported || node.kind() == "export_statement";
        let children_with = |scope: &[String], parent: &str, exported: bool| {
            crate::adapters::named_children(node)
                .into_iter()
                .map(|child| Frame {
                    node: child,
                    scope: scope.to_vec(),
                    parent: parent.to_string(),
                    exported,
                })
                .collect::<Vec<_>>()
        };
        if let Some(captured_kind) = self.declarations.get(&node.id()) {
            let custom = self.adapter.declaration(node, src);
            let name = custom
                .as_ref()
                .map(|c| c.name.clone())
                .or_else(|| self.adapter.symbol_name(node, src))
                .or_else(|| {
                    node.child_by_field_name("name")
                        .map(|n| crate::adapters::text(n, src).to_string())
                })
                .or_else(|| {
                    node.parent()
                        .filter(|p| p.kind() == "export_statement")
                        .map(|_| "default".to_string())
                });
            if let Some(name) = name.filter(|n| !n.is_empty()) {
                let mut qualified = frame.scope.clone();
                qualified.push(name.clone());
                let symbol = qualified.join(".");
                let node_text = crate::adapters::text(node, src);
                // Overload declarations share an identity; retain one entity with all declaration ranges.
                let key = self.b.key(self.path, &symbol);
                if let Some(&index) = self.b.by_key.get(&key) {
                    let old = &mut self.b.nodes[index];
                    if let Some(first) = old.provenance.first_mut() {
                        first.end_line = node.end_position().row as u64 + 1;
                    }
                    let previous = js_value_string(old.properties.get("sha256"));
                    old.properties.insert(
                        "sha256".into(),
                        Value::from(sha256_hex(format!("{previous}{node_text}"))),
                    );
                    old.body = source_snippet(&format!("{}\n{node_text}", old.body));
                    let truncated = old.body.len() + 1 + node_text.len() > SNIPPET_BYTES;
                    old.properties
                        .insert("bodyTruncated".into(), Value::Bool(truncated));
                    let client_key = old.client_key.clone();
                    return Ok(children_with(&qualified, &client_key, false));
                }
                let kind = captured_kind
                    .map(str::to_string)
                    .or_else(|| custom.as_ref().and_then(|c| c.kind.clone()))
                    .unwrap_or_else(|| node.kind().to_string());
                let exported = custom.as_ref().and_then(|c| c.exported).unwrap_or_else(|| {
                    is_export || self.adapter.is_exported(node, &name, src).unwrap_or(false)
                });
                let mut properties = Map::new();
                properties.insert("kind".into(), Value::from(kind));
                properties.insert("exported".into(), Value::Bool(exported));
                properties.insert("sha256".into(), Value::from(sha256_hex(node_text)));
                let start = node.start_position().row + 1;
                let id = self.b.add(
                    self.path,
                    "symbol",
                    &format!("{}#{symbol}", self.path),
                    start,
                    node.end_position().row + 1,
                    &symbol,
                    properties,
                )?;
                let index = self.b.by_key[&id];
                let created = &mut self.b.nodes[index];
                created.body = source_snippet(node_text);
                created.properties.insert(
                    "bodyTruncated".into(),
                    Value::Bool(node_text.len() > SNIPPET_BYTES),
                );
                self.symbols
                    .insert(format!("{}#{symbol}", self.path), id.clone());
                self.b
                    .edge("contains", &frame.parent, &id, self.path, start);
                return Ok(children_with(&qualified, &id, false));
            }
        }
        if let Some(statement) = self.statements.get(&node.id()) {
            self.imports.push(ImportItem {
                from: self.file.to_string(),
                source: statement.source.clone(),
                path: self.path.to_string(),
                line: statement.line,
            });
        }
        let context = WalkContext {
            file: self.file,
            parent: &frame.parent,
        };
        for found in self.adapter.uses(node, &context, src) {
            self.uses.push(UseItem {
                from: frame.parent.clone(),
                name: found.name,
                scope: frame.scope.clone(),
                path: self.path.to_string(),
                line: found.line,
                kind: found.kind,
            });
        }
        Ok(children_with(&frame.scope, &frame.parent, is_export))
    }
}

/// JS `String(value)` of a stored property (`"undefined"` when absent).
fn js_value_string(value: Option<&Value>) -> String {
    match value {
        None => "undefined".to_string(),
        Some(v) => js_string(v),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn snippets_cut_on_character_boundaries() {
        assert_eq!(source_snippet("abc"), "abc");
        let long = "é".repeat(4000);
        let cut = source_snippet(&long);
        assert_eq!(cut.len(), 7800);
        let odd = format!("a{}", "é".repeat(4000));
        assert_eq!(source_snippet(&odd).len(), 7799);
    }

    #[test]
    fn js_helpers_match_js() {
        // JS would keep a lone surrogate here; only whole characters can be kept.
        assert_eq!(js_head("ab😀c", 3), "ab");
        assert_eq!(js_head("ab😀c", 4), "ab😀");
        assert_eq!(js_head("ab😀c", 2), "ab");
        assert_eq!(js_len("😀"), 2);
        assert_eq!(js_string(&serde_json::json!([1, null, "x"])), "1,,x");
        assert!(is_generated_path("a/b.d.ts") && is_generated_path("x.d.mts"));
        assert!(!is_generated_path("a/b.ts"));
    }

    #[test]
    fn dependency_sort_uses_joined_strings() {
        let manifest = serde_json::json!({"foo": "1", "foo+x": "1", "foo-bar": "1"});
        let mut entries = js_entries(Some(&manifest));
        entries.sort_by(|(an, av), (bn, bv)| {
            js_cmp(
                &format!("{an},{}", js_string(av)),
                &format!("{bn},{}", js_string(bv)),
            )
        });
        let names: Vec<&str> = entries.iter().map(|(n, _)| n.as_str()).collect();
        assert_eq!(
            names,
            ["foo+x", "foo,", "foo-bar"].map(|n| n.trim_end_matches(','))
        );
    }

    #[test]
    fn credentials_are_stripped_from_origin_urls() {
        assert_eq!(
            strip_credentials("https://user:secret@github.com/o/r.git?x=1#frag").unwrap(),
            "https://github.com/o/r.git"
        );
        assert!(matches!(
            strip_credentials("https://"),
            Err(ExtractError::InvalidUrl)
        ));
    }
}
