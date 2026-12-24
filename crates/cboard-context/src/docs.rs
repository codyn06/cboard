//! Markdown docs import.
//! Port of `packages/code-context/src/docs.ts`.

use std::collections::{HashMap, HashSet};
use std::io::Write;
use std::path::Path;
use std::sync::Arc;

use serde_json::{json, Map, Value};
use sha2::{Digest, Sha256};

use crate::api::{reconcile, ContextApi, ContextApiOptions};
use crate::cache::{FileHeadStore, HeadStore};
use crate::config::{options, process_env, resolve_sync, sync_deadline, with_timeout_hint};
use crate::docs_parse::{is_js_space, js_trim, re, ulen};
use crate::extract::repository_at;
use crate::issues::{
    issues_namespace, parse_github_remote, run_blocking, Env, GithubRepo, SyncError,
    PROCESS_TIMEOUT,
};
use crate::languages::glob_matcher;
use crate::model::{EdgeInput, Location, NodeInput, Snapshot};

/// `.cboard.json` `docs` block: globs relative to the repository root.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DocsConfig {
    pub include: Option<Vec<String>>,
    pub exclude: Option<Vec<String>>,
}

const DEFAULT_INCLUDE: [&str; 5] = [
    "README.md",
    "docs/**/*.md",
    "docs/adr/**",
    "adr/**",
    "docs/decisions/**",
];
const ADR: [&str; 3] = ["docs/adr/**", "adr/**", "docs/decisions/**"];
/// The server stores 8192 bytes; leave room like the code layer does. Only ADR file nodes keep
/// their text up to this cap (#312); every other docs node holds an excerpt.
const BODY_BYTES: usize = 7800;
/// Docs nodes are lightweight pointers into the repo (#312): a short excerpt keeps graph search
/// and older readers working, and the full text is read from `path` at the provenance commit.
pub const EXCERPT_BYTES: usize = 512;

/// The optional `docs` block of `.cboard.json`; malformed values are ignored.
pub fn docs_config(root: &Path) -> DocsConfig {
    let parsed = std::fs::read_to_string(root.join(".cboard.json"))
        .ok()
        .and_then(|t| serde_json::from_str::<Value>(&t).ok());
    let Some(Value::Object(docs)) = parsed.as_ref().and_then(|p| p.get("docs")) else {
        return DocsConfig::default();
    };
    let globs = |value: Option<&Value>| {
        value.and_then(Value::as_array).map(|a| {
            a.iter()
                .filter_map(|v| v.as_str().map(String::from))
                .collect::<Vec<_>>()
        })
    };
    DocsConfig {
        include: globs(docs.get("include")),
        exclude: globs(docs.get("exclude")),
    }
}

fn strip_bom(text: &str) -> &str {
    text.strip_prefix('\u{feff}').unwrap_or(text)
}

fn cap_body(text: &str) -> (String, bool) {
    if text.len() <= BODY_BYTES {
        return (text.to_string(), false);
    }
    let mut bytes = 0;
    let mut body = String::new();
    for c in text.chars() {
        let size = c.len_utf8();
        if bytes + size > BODY_BYTES {
            break;
        }
        bytes += size;
        body.push(c);
    }
    (body, true)
}

/// The excerpt a docs pointer node stores: a leading YAML front-matter block is skipped, then whole
/// paragraphs (blank-line separated) are kept while the excerpt fits [`EXCERPT_BYTES`]. When the
/// first paragraph is over the cap, or is only a heading line, the next text is cut cleanly (at a
/// word boundary, else a char boundary) to fill the budget. `true` when any text was left out.
pub fn excerpt(text: &str) -> (String, bool) {
    let text = match re!(r"\A---\r?\n(?:(?s:.*?)\r?\n)?---[ \t]*(?:\r?\n|\z)").find(text) {
        Some(m) => &text[m.end()..],
        None => text,
    };
    let mut out = String::new();
    let paragraphs = re!(r"\r?\n(?:[ \t]*\r?\n)+")
        .split(text)
        .map(|p| p.trim_matches(['\r', '\n']))
        .filter(|p| !p.trim().is_empty());
    for p in paragraphs {
        // Paragraphs are rejoined with the line ending their text used.
        let sep = if out.is_empty() {
            ""
        } else if text.contains("\r\n") {
            "\r\n\r\n"
        } else {
            "\n\n"
        };
        if out.len() + sep.len() + p.len() <= EXCERPT_BYTES {
            out.push_str(sep);
            out.push_str(p);
            continue;
        }
        // Nothing yet, or only a heading line (a section's text starts with its heading): fill
        // the rest of the budget with this paragraph, cut cleanly, so search gets real text.
        let heading_only = !out.contains('\n') && out.trim_start().starts_with('#');
        if out.is_empty() || heading_only {
            let cut = cut_clean(p, EXCERPT_BYTES.saturating_sub(out.len() + sep.len()));
            if !cut.is_empty() {
                out.push_str(sep);
                out.push_str(cut);
            }
        }
        return (out, true);
    }
    (out, false)
}

/// The longest prefix of \`p\` within \`room\` bytes, ending at a word boundary when there is one
/// (else at a char boundary).
fn cut_clean(p: &str, room: usize) -> &str {
    if p.len() <= room {
        return p;
    }
    let mut end = room;
    while !p.is_char_boundary(end) {
        end -= 1;
    }
    match p[..end].rfind(char::is_whitespace) {
        Some(space) if space > 0 => p[..space].trim_end(),
        _ => &p[..end],
    }
}

fn plain(s: &str) -> String {
    let s = s.replace("**", "").replace('`', "");
    let s = re!(r"\[([^\]]+)\]\([^)]*\)").replace_all(&s, "$1");
    js_trim(&re!(r"\s+").replace_all(&s, " ")).to_string()
}

fn slug_of(s: &str) -> String {
    let lower = plain(s).to_lowercase();
    let dashed = re!("[^a-z0-9]+").replace_all(&lower, "-");
    let trimmed = dashed.trim_matches('-');
    // ASCII by now: bytes are UTF-16 units.
    let cut = &trimmed[..trimmed.len().min(60)];
    if cut.is_empty() {
        "section".into()
    } else {
        cut.to_string()
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Section {
    pub heading: String,
    /// Heading line plus content, H3 and deeper folded in.
    pub text: String,
    pub start_line: usize,
    pub end_line: usize,
    /// No content except headings.
    pub heading_only: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Markdown {
    pub title: Option<String>,
    pub intro: String,
    pub sections: Vec<Section>,
}

fn fence_mark(line: &str) -> Option<String> {
    re!(r"^\s*(```+|~~~+)")
        .captures(line)
        .map(|m| m[1].to_string())
}

fn split_lines(text: &str) -> Vec<&str> {
    let pieces: Vec<&str> = text.split('\n').collect();
    let last = pieces.len() - 1;
    pieces
        .into_iter()
        .enumerate()
        // Only a CR that precedes an LF is part of the separator.
        .map(|(i, l)| {
            if i < last {
                l.strip_suffix('\r').unwrap_or(l)
            } else {
                l
            }
        })
        .collect()
}

/// Splits Markdown at H2 headings (fenced code is skipped). Merges heading-only fragments.
pub fn parse_markdown(text: &str) -> Markdown {
    struct Raw {
        heading: String,
        lines: Vec<String>,
        start: usize,
        content: bool,
    }
    let mut title: Option<String> = None;
    let mut intro_lines: Vec<&str> = Vec::new();
    let mut raw: Vec<Raw> = Vec::new();
    let mut fence = String::new();
    for (index, line) in split_lines(text).into_iter().enumerate() {
        let mark = fence_mark(line);
        let mut heading: Option<(usize, String)> = None;
        if let Some(mark) = mark {
            if fence.is_empty() {
                fence = mark;
            } else if mark == fence {
                fence.clear();
            }
        } else if fence.is_empty() {
            heading = re!(r"^(#{1,6})\s+(.+?)\s*#*\s*$")
                .captures(line)
                .map(|m| (m[1].len(), m[2].to_string()));
        }
        let has_current = !raw.is_empty();
        match &heading {
            Some((1, text)) if title.as_deref().is_none_or(str::is_empty) && !has_current => {
                title = Some(plain(text));
            }
            Some((level, text)) if *level <= 2 => raw.push(Raw {
                heading: plain(text),
                lines: vec![line.to_string()],
                start: index + 1,
                content: false,
            }),
            _ => {
                if let Some(current) = raw.last_mut() {
                    current.lines.push(line.to_string());
                    if heading.is_none() && !js_trim(line).is_empty() {
                        current.content = true;
                    }
                } else {
                    intro_lines.push(line);
                }
            }
        }
    }
    let sections: Vec<Section> = raw
        .into_iter()
        .map(|r| Section {
            heading: r.heading,
            text: r.lines.join("\n").trim_end_matches(is_js_space).to_string(),
            start_line: r.start,
            end_line: r.start + r.lines.len() - 1,
            heading_only: !r.content,
        })
        .collect();
    // A heading-only fragment joins the section before it (its parent), else the one after it.
    let mut merged: Vec<Section> = Vec::new();
    let mut pending: Vec<Section> = Vec::new();
    for mut s in sections {
        if s.heading_only {
            if let Some(previous) = merged.last_mut() {
                previous.text.push_str(&format!("\n\n{}", s.text));
                previous.end_line = s.end_line;
            } else {
                pending.push(s);
            }
            continue;
        }
        if !pending.is_empty() {
            let head = pending
                .iter()
                .map(|p| p.text.as_str())
                .collect::<Vec<_>>()
                .join("\n\n");
            s.text = format!("{head}\n\n{}", s.text);
            s.start_line = pending[0].start_line;
            pending.clear();
        }
        merged.push(s);
    }
    Markdown {
        title,
        intro: js_trim(&intro_lines.join("\n")).to_string(),
        sections: merged,
    }
}

/// Maps an ADR status to the decision vocabulary; unknown wording gives no status.
pub fn adr_status(text: &str) -> Option<&'static str> {
    let value = re!(r"(?im)^\s*[*_]*status[*_]*\s*:[*_]*\s*(.+)$")
        .captures(text)
        .or_else(|| re!(r"(?im)^#{1,6}\s+status\s*\r?\n+\s*(\S.*)$").captures(text))
        .map(|m| m[1].to_string());
    let word = value.map_or(String::new(), |v| plain(&v).to_lowercase());
    if re!(r"^(accepted|approved|adopted)").is_match(&word) {
        Some("accepted")
    } else if word.starts_with("decided") {
        Some("decided")
    } else if re!(r"^(proposed|draft|pending)").is_match(&word) {
        Some("proposed")
    } else if word.starts_with("rejected") {
        Some("rejected")
    } else if re!(r"^(superseded|deprecated|obsolete)").is_match(&word) {
        Some("superseded")
    } else {
        None
    }
}

/// Text without fenced code and inline code, so examples are not mistaken for references.
fn without_code(text: &str) -> String {
    let mut fence = String::new();
    let mut out: Vec<String> = Vec::new();
    for line in split_lines(text) {
        if let Some(mark) = fence_mark(line) {
            if fence.is_empty() {
                fence = mark;
            } else if mark == fence {
                fence.clear();
            }
        } else if fence.is_empty() {
            out.push(re!("`[^`]*`").replace_all(line, "").to_string());
        }
    }
    out.join("\n")
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DocLink {
    pub path: String,
    pub anchor: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct References {
    pub links: Vec<DocLink>,
    pub issues: Vec<u64>,
}

const ISSUE_URL: &str = r"(?i)https?://github\.com/([^/\s]+)/([^/\s#?)]+)/issues/(\d+)";

/// Relative links (`path`, `anchor`; path "" is the same file) and issue numbers of this
/// repository (`#123` or its github.com issue URL) found in prose. Other URLs are ignored.
pub fn references(text: &str, github: Option<&GithubRepo>) -> References {
    let mut links: Vec<DocLink> = Vec::new();
    let mut issues: Vec<u64> = Vec::new();
    let mut add = |n: u64| {
        if !issues.contains(&n) {
            issues.push(n);
        }
    };
    let same = |owner: &str, name: &str| {
        github.is_some_and(|g| {
            owner.to_lowercase() == g.owner.to_lowercase()
                && name.to_lowercase() == g.name.to_lowercase()
        })
    };
    let issue_urls = |value: &str, add: &mut dyn FnMut(u64)| -> String {
        for m in re!(ISSUE_URL).captures_iter(value) {
            if same(&m[1], &m[2]) {
                add(m[3].parse().unwrap_or(u64::MAX));
            }
        }
        re!(ISSUE_URL).replace_all(value, " ").to_string()
    };
    let stripped = without_code(text);
    let rest = re!(r#"\[([^\]]*)\]\(\s*<?([^)\s>]+)>?(?:\s+["'][^)]*["'])?\s*\)"#).replace_all(
        &stripped,
        |m: &regex::Captures| {
            let href = &m[2];
            if re!(r"(?i)^[a-z][a-z0-9+.-]*:").is_match(href) {
                issue_urls(href, &mut add);
            } else {
                let (path, anchor) = match href.find('#') {
                    Some(h) => (&href[..h], &href[h + 1..]),
                    None => (href, ""),
                };
                if !path.is_empty() || !anchor.is_empty() {
                    links.push(DocLink {
                        path: path.into(),
                        anchor: anchor.into(),
                    });
                }
            }
            m[1].to_string()
        },
    );
    if github.is_some() {
        // shortcut: prose like "priority #1" still links when issue 1 is mirrored; only #N glued to a
        // word, "#" or "&" is skipped. Upgrade to a Markdown-aware parser if that misfires.
        let rest = issue_urls(&rest, &mut add);
        for m in re!(r"#(\d+)\b").captures_iter(&rest) {
            let at = m.get(0).expect("match").start();
            let before = rest[..at].chars().next_back();
            if before.is_none_or(|c| is_js_space(c) || c == '(' || c == '[') {
                add(m[1].parse().unwrap_or(u64::MAX));
            }
        }
    }
    References { links, issues }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct DocsSummary {
    pub files: usize,
    pub sections: usize,
    pub truncated: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IssueRef {
    pub from: String,
    pub number: u64,
    pub path: String,
}

/// The docs-layer snapshot of the committed HEAD tree, with what `sync_docs` needs besides it.
#[derive(Debug, Clone, PartialEq)]
pub struct DocsExtraction {
    pub snapshot: Snapshot,
    pub repo: String,
    pub commit: String,
    pub namespace: String,
    pub code_namespace: String,
    /// Client key of the code sync's repository node, which file nodes link to (not in `nodes`).
    pub repo_key: String,
    /// `#123` / issue URL references by linking node; `sync_docs` turns known ones into edges.
    pub issue_refs: Vec<IssueRef>,
    pub summary: DocsSummary,
}

// --- node:path posix helpers ---------------------------------------------------------------

fn posix_normalize(path: &str) -> String {
    if path.is_empty() {
        return ".".into();
    }
    let absolute = path.starts_with('/');
    let trailing = path.ends_with('/');
    let mut stack: Vec<&str> = Vec::new();
    for seg in path.split('/') {
        match seg {
            "" | "." => {}
            ".." => {
                if stack.last().is_some_and(|l| *l != "..") {
                    stack.pop();
                } else if !absolute {
                    stack.push("..");
                }
            }
            s => stack.push(s),
        }
    }
    let mut joined = stack.join("/");
    if joined.is_empty() {
        return if absolute {
            "/".into()
        } else if trailing {
            "./".into()
        } else {
            ".".into()
        };
    }
    if trailing {
        joined.push('/');
    }
    if absolute {
        joined.insert(0, '/');
    }
    joined
}

fn posix_dirname(path: &str) -> String {
    let trimmed = path.trim_end_matches('/');
    match trimmed.rfind('/') {
        None => ".".into(),
        Some(0) => "/".into(),
        Some(i) => trimmed[..i].trim_end_matches('/').to_string(),
    }
}

fn posix_join(a: &str, b: &str) -> String {
    let joined = [a, b]
        .iter()
        .filter(|s| !s.is_empty())
        .copied()
        .collect::<Vec<_>>()
        .join("/");
    posix_normalize(&joined)
}

/// `decodeURIComponent`; malformed input is an error.
fn decode_uri_component(s: &str) -> Option<String> {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            let hex = s.get(i + 1..i + 3)?;
            out.push(u8::from_str_radix(hex, 16).ok()?);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8(out).ok()
}

/// Reads the committed HEAD tree and builds the docs-layer snapshot.
pub fn extract_docs(root: &Path, config: &DocsConfig) -> Result<DocsExtraction, SyncError> {
    extract_docs_at(root, "HEAD", config)
}

/// `extract_docs` for the commit `rev` names (the JS reads HEAD only; tests pin a commit).
pub fn extract_docs_at(
    root: &Path,
    rev: &str,
    config: &DocsConfig,
) -> Result<DocsExtraction, SyncError> {
    let root = crate::extract::git_toplevel(root, Path::new("git"));
    let identity = repository_at(&root, rev, Path::new("git"))?;
    let (repo, commit, code_namespace) = (identity.repo, identity.commit, identity.namespace);
    // No GitHub origin: issue references are not resolvable.
    let github = parse_github_remote(&repo).ok();
    let namespace = match code_namespace.strip_prefix("code:") {
        Some(rest) => format!("docs:{rest}"),
        None => code_namespace.clone(),
    };
    let mut nodes: Vec<NodeInput> = Vec::new();
    let mut edges: Vec<EdgeInput> = Vec::new();
    let mut summary = DocsSummary::default();
    let location = |path: &str, start_line: u64, end_line: u64| {
        vec![Location {
            kind: "repo".into(),
            repo: repo.clone(),
            commit: commit.clone(),
            path: path.into(),
            start_line,
            end_line,
        }]
    };
    let link = |edges: &mut Vec<EdgeInput>, edge_type: &str, from: &str, to: &str, path: &str| {
        edges.push(EdgeInput {
            edge_type: edge_type.into(),
            from: from.into(),
            to: to.into(),
            provenance: location(path, 1, 1),
            derivation: "extracted".into(),
            properties: Map::new(),
        });
    };
    // One repository node for every layer: the code sync's (`cboard sync` creates it; docs sync requires it).
    let repo_key = format!("{code_namespace}:.");
    let mut issue_refs: Vec<IssueRef> = Vec::new();
    struct FileLink {
        from: String,
        path: String,
        target: String,
        anchor: String,
    }
    let mut file_links: Vec<FileLink> = Vec::new();
    let mut file_keys: HashMap<String, String> = HashMap::new();
    let mut section_keys: HashMap<String, HashMap<String, String>> = HashMap::new();
    let mut scan = |from: &str, path: &str, text: &str| {
        let found = references(text, github.as_ref());
        for number in found.issues {
            issue_refs.push(IssueRef {
                from: from.into(),
                number,
                path: path.into(),
            });
        }
        for l in found.links {
            let target = decode_uri_component(&l.path).unwrap_or(l.path);
            let target = match target.strip_prefix('/') {
                Some(t) => t.to_string(),
                None => posix_join(&posix_dirname(path), &target),
            };
            file_links.push(FileLink {
                from: from.into(),
                path: path.into(),
                target: posix_normalize(&target),
                anchor: l.anchor,
            });
        }
    };

    let include: Vec<_> = match config.include.as_deref() {
        Some(list) if !list.is_empty() => list.iter().map(|g| glob_matcher(g)).collect(),
        _ => DEFAULT_INCLUDE.iter().map(|g| glob_matcher(g)).collect(),
    };
    let exclude: Vec<_> = config
        .exclude
        .iter()
        .flatten()
        .map(|g| glob_matcher(g))
        .collect();
    let adr: Vec<_> = ADR.iter().map(|g| glob_matcher(g)).collect();
    let plan = glob_matcher("docs/plans/**");
    let git = Path::new("git");
    let listing = run_blocking(
        git,
        &["ls-tree", "-r", "-z", &commit],
        &root,
        PROCESS_TIMEOUT,
    )?;
    let mut tracked: Vec<(String, String)> = String::from_utf8_lossy(&listing)
        .split('\0')
        .filter(|e| !e.is_empty())
        .filter_map(|entry| {
            let tab = entry.find('\t')?;
            let mut head = entry[..tab].split_whitespace();
            let (mode, kind, sha) = (head.next()?, head.next()?, head.next()?);
            let path = &entry[tab + 1..];
            (kind == "blob"
                && mode != "120000"
                && re!(r"(?i)\.(md|markdown)$").is_match(path)
                && include.iter().any(|m| m.is_match(path))
                && !exclude.iter().any(|m| m.is_match(path)))
            .then(|| (path.to_string(), sha.to_string()))
        })
        .collect();
    tracked.sort_by(|a, b| a.0.encode_utf16().cmp(b.0.encode_utf16()));

    for (path, sha) in &tracked {
        let blob = run_blocking(git, &["cat-file", "blob", sha], &root, PROCESS_TIMEOUT)?;
        let text = String::from_utf8_lossy(&blob);
        let text = strip_bom(&text);
        let parsed = parse_markdown(text);
        let is_adr = adr.iter().any(|m| m.is_match(path));
        let node_type = if is_adr {
            "decision"
        } else if plan.is_match(path) {
            "plan"
        } else {
            "source"
        };
        let status = if is_adr {
            adr_status(text)
        } else if node_type == "plan" {
            Some("planned")
        } else {
            Some("recorded")
        };
        let line_count = split_lines(text).len();
        let basename = path.rsplit('/').next().unwrap_or(path).to_string();
        let mut add = |symbol: &str,
                       node_type: &str,
                       title: String,
                       body: &str,
                       start: usize,
                       end: usize,
                       status: Option<&str>,
                       properties: Map<String, Value>|
         -> Result<String, SyncError> {
            let client_key = if symbol.is_empty() {
                format!("{namespace}:{path}")
            } else {
                format!("{namespace}:{path}#{symbol}")
            };
            // ADR file nodes keep their whole text (agents read decisions over MCP); every other
            // node is a pointer with an excerpt. contentSha256 is an opaque change token over the
            // uncapped text, so an edit past the excerpt still writes a revision (and the
            // provenance commit stays current) while unchanged content writes none.
            let full = is_adr && symbol.is_empty();
            let content = format!("{:x}", Sha256::digest(body.as_bytes()));
            let (body, truncated) = if full { cap_body(body) } else { excerpt(body) };
            let title = if ulen(&title) > 300 {
                let units: Vec<u16> = title.encode_utf16().take(299).collect();
                format!("{}…", String::from_utf16_lossy(&units))
            } else {
                title
            };
            if ulen(&client_key) > 1024 {
                return Err(SyncError(format!(
                    "Document identity exceeds graph limits: {path}"
                )));
            }
            let mut properties = properties;
            properties.insert("pointer".into(), Value::String("repo".into()));
            properties.insert("contentSha256".into(), Value::String(content));
            if truncated {
                let flag = if full {
                    "bodyTruncated"
                } else {
                    "excerptTruncated"
                };
                properties.insert(flag.into(), Value::Bool(true));
                summary.truncated += 1;
            }
            nodes.push(NodeInput {
                reference: None,
                client_key: client_key.clone(),
                namespace: namespace.clone(),
                node_type: node_type.into(),
                title,
                body,
                status: status.map(String::from),
                properties,
                provenance: location(path, start as u64, end as u64),
                derivation: "extracted".into(),
            });
            Ok(client_key)
        };
        let props = |pairs: &[(&str, &str)]| -> Map<String, Value> {
            pairs
                .iter()
                .map(|(k, v)| (k.to_string(), Value::String(v.to_string())))
                .collect()
        };
        let file_key = add(
            "",
            node_type,
            parsed
                .title
                .clone()
                .filter(|t| !t.is_empty())
                .unwrap_or(basename),
            if is_adr { text } else { &parsed.intro },
            1,
            line_count,
            status,
            props(&[("path", path)]),
        )?;
        summary.files += 1;
        link(&mut edges, "derived_from", &file_key, &repo_key, path);
        file_keys.insert(path.clone(), file_key.clone());
        scan(&file_key, path, &parsed.intro);
        let mut by_slug: HashMap<String, String> = HashMap::new();
        let mut used: HashMap<String, usize> = HashMap::new();
        for section in &parsed.sections {
            let base = slug_of(&section.heading);
            let n = used.get(&base).copied().unwrap_or(0) + 1;
            used.insert(base.clone(), n);
            let symbol = if n > 1 {
                format!("{base}-{n}")
            } else {
                base.clone()
            };
            let section_key = add(
                &symbol,
                "excerpt",
                format!("{path}: {}", section.heading),
                &section.text,
                section.start_line,
                section.end_line,
                None,
                props(&[("path", path), ("heading", &section.heading)]),
            )?;
            summary.sections += 1;
            link(&mut edges, "part_of", &section_key, &file_key, path);
            if n == 1 {
                by_slug.insert(base, section_key.clone());
            }
            scan(&section_key, path, &section.text);
        }
        section_keys.insert(path.clone(), by_slug);
    }
    // A relative link to another imported file (or one of its sections) is a `mentions` edge:
    // the link alone does not say whether it means depends-on or see-also.
    let mut seen: HashSet<(String, String)> = HashSet::new();
    for l in &file_links {
        let target_file = if l.target == "." { &l.path } else { &l.target };
        let Some(file) = file_keys.get(target_file) else {
            continue;
        };
        let section = if l.anchor.is_empty() {
            None
        } else {
            section_keys
                .get(target_file)
                .and_then(|s| s.get(&slug_of(&l.anchor)))
        };
        let to = section.unwrap_or(file);
        let own = file_keys.get(&l.path);
        // A section pointing at its own file repeats part_of.
        if *to == l.from || (Some(to) == own && Some(&l.from) != own) {
            continue;
        }
        if !seen.insert((l.from.clone(), to.clone())) {
            continue;
        }
        link(&mut edges, "mentions", &l.from, to, &l.path);
    }
    Ok(DocsExtraction {
        snapshot: Snapshot { nodes, edges },
        repo,
        commit,
        namespace,
        code_namespace,
        repo_key,
        issue_refs,
        summary,
    })
}

/// The code sync's active repository node id; docs sync never creates it.
async fn repository_node_id(api: &ContextApi, e: &DocsExtraction) -> Result<String, SyncError> {
    api.all(&[
        ("namespace", e.code_namespace.as_str()),
        ("types", "repository"),
    ])
    .await?
    .nodes
    .into_iter()
    .find(|n| n.node.client_key == e.repo_key && n.lifecycle == "active")
    .map(|n| n.id)
    .ok_or_else(|| {
        SyncError("The repository node is missing from the graph; run `cboard sync` first".into())
    })
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DocsSynced {
    pub contributions: usize,
    /// Edges of the snapshot plus the issue edges added here.
    pub edges: usize,
}

/// Reconciles an extracted docs snapshot, linking to the shared repository and mirrored issues.
pub async fn sync_docs(
    api: &ContextApi,
    snapshot: &DocsExtraction,
) -> Result<DocsSynced, SyncError> {
    let mut anchors: HashMap<String, String> = HashMap::from([(
        snapshot.repo_key.clone(),
        repository_node_id(api, snapshot).await?,
    )]);
    let mut edges = snapshot.snapshot.edges.clone();
    // Issue references link to mirrored issue nodes; numbers not in the graph are skipped.
    if !snapshot.issue_refs.is_empty() {
        let namespace = issues_namespace(&snapshot.repo);
        let mirrored: HashMap<String, String> = api
            .all(&[("namespace", namespace.as_str()), ("types", "open_issue")])
            .await?
            .nodes
            .into_iter()
            .filter(|n| n.lifecycle == "active")
            .map(|n| (n.node.client_key, n.id))
            .collect();
        let mut seen: HashSet<(String, String)> = HashSet::new();
        for r in &snapshot.issue_refs {
            let to = format!("{namespace}:#{}", r.number);
            let Some(id) = mirrored.get(&to) else {
                continue;
            };
            if !seen.insert((r.from.clone(), to.clone())) {
                continue;
            }
            anchors.insert(to.clone(), id.clone());
            edges.push(EdgeInput {
                edge_type: "mentions".into(),
                from: r.from.clone(),
                to,
                provenance: vec![Location {
                    kind: "repo".into(),
                    repo: snapshot.repo.clone(),
                    commit: snapshot.commit.clone(),
                    path: r.path.clone(),
                    start_line: 1,
                    end_line: 1,
                }],
                derivation: "extracted".into(),
                properties: Map::new(),
            });
        }
    }
    let total = edges.len();
    let full = Snapshot {
        nodes: snapshot.snapshot.nodes.clone(),
        edges,
    };
    let result = reconcile(
        api,
        &full,
        &snapshot.namespace,
        true,
        &anchors,
        &HashMap::new(),
    )
    .await?;
    Ok(DocsSynced {
        contributions: result.contributions,
        edges: total,
    })
}

/// `cboard docs sync` with an injected environment, head store and output stream.
pub async fn docs_sync(
    argv: &[String],
    env: Env<'_>,
    heads: Arc<dyn HeadStore>,
    out: &mut (dyn Write + Send),
) -> Result<(), SyncError> {
    let args = options(argv)?;
    let requested = std::path::absolute(args.get("repo").map_or(Path::new("."), Path::new))
        .map_err(|e| SyncError(e.to_string()))?;
    let root = crate::extract::git_toplevel(&requested, Path::new("git"));
    let resolved = resolve_sync(&args, &root, env)?;
    let deadline = sync_deadline(&args, resolved.local)?;
    let snapshot = extract_docs(&root, &docs_config(&root))?;
    let api = ContextApi::new(
        &resolved.server,
        &resolved.project,
        resolved.token,
        ContextApiOptions {
            heads: Some(heads),
            local: resolved.local,
            deadline: Some(deadline),
            ..ContextApiOptions::default()
        },
    )?;
    let result = sync_docs(&api, &snapshot)
        .await
        .map_err(|e| SyncError(with_timeout_hint(e.to_string())))?;
    let line = format!(
        r#"{{"commit":{},"nodes":{},"edges":{},"contributions":{},"summary":{}}}"#,
        json!(snapshot.commit),
        snapshot.snapshot.nodes.len(),
        result.edges,
        result.contributions,
        format_args!(
            r#"{{"files":{},"sections":{},"truncated":{}}}"#,
            snapshot.summary.files, snapshot.summary.sections, snapshot.summary.truncated
        ),
    );
    writeln!(out, "{line}").map_err(|e| SyncError(e.to_string()))
}

/// `cboard docs sync`: the process entry point. `argv` excludes "docs sync". Prints the JSON
/// result to stdout; an error prints its message to stderr and gives exit code 1.
pub async fn run_docs_sync(argv: &[String]) -> i32 {
    let heads: Arc<dyn HeadStore> =
        Arc::new(FileHeadStore::new(FileHeadStore::default_dir(&process_env)));
    let mut out = std::io::stdout();
    match docs_sync(argv, &process_env, heads, &mut out).await {
        Ok(()) => 0,
        Err(e) => {
            eprintln!("{e}");
            1
        }
    }
}
