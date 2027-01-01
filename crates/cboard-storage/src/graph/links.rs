//! Relations that active knowledge probably lacks, from fixed rules. The agent picks the relation:
//! the server never calls an AI model.

use super::read::Session;
use super::visibility::{hand_written, marked, node_visible};
use super::*;
use cboard_core::graph::registry::knowledge_types;
use serde_json::json;
use std::collections::{BTreeMap, HashMap, HashSet};

/// Suggestions, best rule first, then by node ids: `{rule, from, to, shared}`, where `from` and `to`
/// are `{id, type, title, status, revision}` and `shared` is what the rule matched on. Rules:
/// - `citesIssue`: `from` cites the GitHub issue that `to` (an `open_issue` node) stands for.
/// - `replacement`: every relation of `from` leads to retired nodes; `to` replaced one of them.
/// - `sameSource`: both cite the same issue or pull request, which at most 5 active nodes cite.
/// - `sameFile`: both cite the same repository file, which at most 5 active nodes cite. A weak hint.
///
/// INV: both nodes are active knowledge that the reader can see, no active relation that the
/// reader can see joins them in either direction, and a pair is listed once, under its best rule.
pub(crate) fn suggest(s: &Session<'_>) -> GResult<Vec<Value>> {
    let ks = candidates(s)?;
    let mut links = Links {
        ks: &ks,
        joined: HashSet::new(),
        found: HashMap::new(),
    };
    let ends = ends(s)?;
    let mut neighbours: HashMap<String, Vec<String>> = HashMap::new();
    let mut successors: HashMap<String, Vec<String>> = HashMap::new();
    for (from, to, ty, hidden) in edges(s)? {
        // For this reader a hidden relation does not exist: a missing suggestion would reveal it.
        if hidden {
            continue;
        }
        links.joined.insert(pair(&from, &to));
        if from == to || !ends.contains_key(&from) || !ends.contains_key(&to) {
            continue;
        }
        if ty == "supersedes" && ends[&from].lifecycle != "withdrawn" {
            successors.entry(to.clone()).or_default().push(from.clone());
        }
        neighbours.entry(from.clone()).or_default().push(to.clone());
        neighbours.entry(to).or_default().push(from);
    }
    for (id, end) in &ends {
        if let Some(target) = &end.merged_into {
            if ends.contains_key(target) {
                successors
                    .entry(id.clone())
                    .or_default()
                    .push(target.clone());
            }
        }
    }

    let (issues, files) = citations(s, &ks)?;
    cites_issue(&mut links, &issues);
    replacement(&mut links, &ends, neighbours, &successors);
    for (key, citers) in &issues {
        if citers.len() > MAX_CITERS {
            continue;
        }
        for (i, a) in citers.iter().enumerate() {
            for b in &citers[i + 1..] {
                let (from, to) = later_first(&ks, a, b);
                let shared = url(key, &to.1);
                links.offer(SAME_SOURCE, from.0, to.0, shared);
            }
        }
    }
    for ((_, path), citers) in &files {
        if citers.len() > MAX_CITERS {
            continue;
        }
        for (i, &a) in citers.iter().enumerate() {
            for &b in &citers[i + 1..] {
                let later = (&ks[a].created_at, &ks[a].id) > (&ks[b].created_at, &ks[b].id);
                let (from, to) = if later { (a, b) } else { (b, a) };
                links.offer(SAME_FILE, from, to, path.clone());
            }
        }
    }

    let mut found: Vec<Found> = links.found.into_values().collect();
    found.sort_by(|a, b| {
        (a.rule, &ks[a.from].id, &ks[a.to].id).cmp(&(b.rule, &ks[b.from].id, &ks[b.to].id))
    });
    Ok(found
        .iter()
        .map(|f| {
            json!({"rule": RULES[f.rule], "from": ks[f.from].item(), "to": ks[f.to].item(), "shared": f.shared})
        })
        .collect())
}

const RULES: [&str; 4] = ["citesIssue", "replacement", "sameSource", "sameFile"];
const CITES_ISSUE: usize = 0;
const REPLACEMENT: usize = 1;
const SAME_SOURCE: usize = 2;
const SAME_FILE: usize = 3;
/// A source cited by more nodes than this is too general to relate any two of them.
const MAX_CITERS: usize = 5;
const MAX_CHAIN: usize = 10;

struct Candidate {
    id: String,
    ty: String,
    title: String,
    status: Option<String>,
    revision: i64,
    created_at: String,
}

impl Candidate {
    fn item(&self) -> Value {
        json!({"id": self.id, "type": self.ty, "title": self.title, "status": self.status, "revision": self.revision})
    }
}

struct End {
    lifecycle: String,
    merged_into: Option<String>,
}

/// Owner, repository (both lower case) and issue or pull request number.
type Issue = (String, String, u64);

/// How one node spells an issue it cites.
struct Spelling {
    owner: String,
    repo: String,
    number: u64,
    kind: &'static str,
}

struct Found {
    rule: usize,
    from: usize,
    to: usize,
    shared: String,
}

struct Links<'a> {
    ks: &'a [Candidate],
    joined: HashSet<(String, String)>,
    found: HashMap<(usize, usize), Found>,
}

impl Links<'_> {
    fn offer(&mut self, rule: usize, from: usize, to: usize, shared: String) {
        if from == to
            || self
                .joined
                .contains(&pair(&self.ks[from].id, &self.ks[to].id))
        {
            return;
        }
        let new = Found {
            rule,
            from,
            to,
            shared,
        };
        let key = (from.min(to), from.max(to));
        let order = |f: &Found| (f.rule, &self.ks[f.from].id, f.shared.clone());
        match self.found.get(&key) {
            Some(old) if order(old) <= order(&new) => {}
            _ => {
                self.found.insert(key, new);
            }
        }
    }
}

fn pair(a: &str, b: &str) -> (String, String) {
    let (a, b) = if a <= b { (a, b) } else { (b, a) };
    (a.to_owned(), b.to_owned())
}

fn later_first<'a, T>(
    ks: &[Candidate],
    a: &'a (usize, T),
    b: &'a (usize, T),
) -> (&'a (usize, T), &'a (usize, T)) {
    let age = |i: usize| (&ks[i].created_at, &ks[i].id);
    if age(a.0) > age(b.0) {
        (a, b)
    } else {
        (b, a)
    }
}

fn url(key: &Issue, to: &Spelling) -> String {
    format!(
        "https://github.com/{}/{}/{}/{}",
        to.owner, to.repo, to.kind, key.2
    )
}

fn github(reference: &str) -> Option<Spelling> {
    const HOST: &str = "https://github.com/";
    let end = reference.find(['#', '?']).unwrap_or(reference.len());
    let reference = &reference[..end];
    if !reference.get(..HOST.len())?.eq_ignore_ascii_case(HOST) {
        return None;
    }
    let path = &reference[HOST.len()..];
    let mut parts = path.strip_suffix('/').unwrap_or(path).split('/');
    let (owner, repo, kind, n) = (parts.next()?, parts.next()?, parts.next()?, parts.next()?);
    let kind = ["issues", "pull"]
        .into_iter()
        .find(|k| kind.eq_ignore_ascii_case(k))?;
    if parts.next().is_some()
        || owner.is_empty()
        || repo.is_empty()
        || !n.bytes().all(|b| b.is_ascii_digit())
    {
        return None;
    }
    Some(Spelling {
        owner: owner.to_owned(),
        repo: repo.to_owned(),
        number: n.parse().ok()?,
        kind,
    })
}

fn candidates(s: &Session<'_>) -> GResult<Vec<Candidate>> {
    let types: Vec<String> = knowledge_types()
        .into_iter()
        .filter(|t| !["status_update", "handoff_note"].contains(t))
        .map(str::to_owned)
        .collect();
    let hw = hand_written(
        "n",
        "(SELECT layer FROM graph_node_types WHERE type=n.type)",
    );
    let mk = marked("n");
    s.rows(
        &format!(
            "SELECT n.id, n.type, n.title, n.status, n.revision,
               (SELECT min(f.created_at) FROM graph_nodes f WHERE f.project_id=n.project_id AND f.id=n.id)
             FROM graph_node_heads h
             JOIN graph_nodes n ON n.project_id=h.project_id AND n.id=h.id AND n.revision=h.revision
             WHERE n.project_id=:pid AND n.lifecycle='active' AND n.type IN (SELECT value FROM json_each(:types))
               AND (:ctx OR ({hw} AND {mk}))"
        ),
        vec![(":types", list(Some(&types)))],
        |r| {
            Ok(Candidate {
                id: r.get(0)?,
                ty: r.get(1)?,
                title: r.get(2)?,
                status: r.get(3)?,
                revision: r.get(4)?,
                created_at: r.get(5)?,
            })
        },
    )
}

/// The head of every node the reader can see, of any type and lifecycle.
fn ends(s: &Session<'_>) -> GResult<HashMap<String, End>> {
    let rows = s.rows(
        &format!(
            "SELECT n.id, n.lifecycle, n.merged_into FROM graph_node_heads r
             JOIN graph_nodes n ON n.project_id=r.project_id AND n.id=r.id AND n.revision=r.revision
             WHERE n.project_id=:pid AND (:ctx OR {})",
            node_visible("n.id", true, "1")
        ),
        vec![],
        |r| {
            let end = End {
                lifecycle: r.get(1)?,
                merged_into: r.get(2)?,
            };
            Ok((r.get::<_, String>(0)?, end))
        },
    )?;
    Ok(rows.into_iter().collect())
}

/// Active relations as `(from, to, type, hidden from the reader)`.
fn edges(s: &Session<'_>) -> GResult<Vec<(String, String, String, bool)>> {
    s.rows(
        "SELECT e.from_id, e.to_id, e.type, NOT :ctx AND EXISTS (SELECT 1 FROM graph_edge_provenance p WHERE p.project_id=e.project_id AND p.id=e.id AND p.revision=e.revision AND json_extract(p.locator,'$.kind')='repo')
         FROM graph_edge_heads h JOIN graph_edges e ON e.project_id=h.project_id AND e.id=h.id AND e.revision=h.revision
         WHERE e.project_id=:pid AND e.lifecycle='active'",
        vec![],
        |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
    )
}

type Issues = BTreeMap<Issue, Vec<(usize, Spelling)>>;
type Files = BTreeMap<(String, String), Vec<usize>>;

/// One form for the spellings of a repository, in lowercase: `owner/name` on GitHub, which a
/// spelling without a host means too, and `host/path` elsewhere. The port of an SSH address is left
/// out, because no other spelling has it.
pub(super) fn repository(repo: &str) -> String {
    let repo = repo.trim().replace('\\', "/").to_lowercase();
    let repo = repo.trim_end_matches('/');
    let repo = repo.strip_suffix(".git").unwrap_or(repo);
    let repo = repo.trim_end_matches('/');
    let (scheme, rest) = repo.split_once("://").unwrap_or(("", repo));
    let rest = match rest.split_once('@') {
        Some((user, host)) if !user.contains('/') => host,
        _ => rest,
    };
    let place = match rest.split_once(':') {
        // `host:path`
        Some((host, path)) if scheme.is_empty() => {
            format!("{host}/{}", path.trim_start_matches('/'))
        }
        Some((host, port)) if scheme == "ssh" && !host.contains('/') => {
            let path = port.split_once('/').map_or("", |(_, path)| path);
            format!("{host}/{path}")
        }
        _ => rest.to_owned(),
    };
    // GitHub takes SSH on port 443 at a host of its own.
    ["github.com/", "ssh.github.com/"]
        .iter()
        .find_map(|host| place.strip_prefix(host))
        .unwrap_or(&place)
        .to_owned()
}

/// Which candidates cite each issue (with their first spelling of it) and each repository file.
fn citations(s: &Session<'_>, ks: &[Candidate]) -> GResult<(Issues, Files)> {
    let index: HashMap<&str, usize> = ks
        .iter()
        .enumerate()
        .map(|(i, k)| (k.id.as_str(), i))
        .collect();
    let rows = s.rows(
        "SELECT p.id, json_extract(p.locator,'$.kind'), json_extract(p.locator,'$.ref'),
           json_extract(p.locator,'$.repo'), json_extract(p.locator,'$.path')
         FROM graph_node_heads h
         JOIN graph_node_provenance p ON p.project_id=h.project_id AND p.id=h.id AND p.revision=h.revision
         WHERE h.project_id=:pid ORDER BY p.id, p.ordinal",
        vec![],
        |r| {
            let text = |i| r.get::<_, Option<String>>(i);
            Ok((r.get::<_, String>(0)?, text(1)?, text(2)?, text(3)?, text(4)?))
        },
    )?;
    let (mut issues, mut files) = (Issues::new(), Files::new());
    for (id, kind, reference, repo, path) in rows {
        let Some(&node) = index.get(id.as_str()) else {
            continue;
        };
        match (kind.as_deref(), reference, repo, path) {
            (Some("url"), Some(reference), ..) => {
                let Some(spelling) = github(&reference) else {
                    continue;
                };
                let key = (
                    spelling.owner.to_lowercase(),
                    spelling.repo.to_lowercase(),
                    spelling.number,
                );
                let citers = issues.entry(key).or_default();
                // Rows of one node are adjacent, so a repeat is the last entry.
                if citers.last().is_none_or(|c| c.0 != node) {
                    citers.push((node, spelling));
                }
            }
            (Some("repo"), _, Some(repo), Some(path)) => {
                let citers = files.entry((repository(&repo), path)).or_default();
                if citers.last() != Some(&node) {
                    citers.push(node);
                }
            }
            _ => {}
        }
    }
    Ok((issues, files))
}

fn cites_issue(links: &mut Links<'_>, issues: &Issues) {
    let mut cited: HashMap<usize, usize> = HashMap::new();
    for (node, _) in issues.values().flatten() {
        *cited.entry(*node).or_default() += 1;
    }
    let ks = links.ks;
    for (key, citers) in issues {
        let prefix = format!("#{} ", key.2);
        let issue_nodes = citers.iter().filter(|(i, _)| {
            ks[*i].ty == "open_issue" && (ks[*i].title.starts_with(&prefix) || cited[i] == 1)
        });
        for (to, spelling) in issue_nodes {
            for (from, _) in citers {
                if ks[*from].ty != "open_issue" {
                    links.offer(CITES_ISSUE, *from, *to, url(key, spelling));
                }
            }
        }
    }
}

fn replacement(
    links: &mut Links<'_>,
    ends: &HashMap<String, End>,
    neighbours: HashMap<String, Vec<String>>,
    successors: &HashMap<String, Vec<String>>,
) {
    let ks = links.ks;
    let index: HashMap<&str, usize> = ks
        .iter()
        .enumerate()
        .map(|(i, k)| (k.id.as_str(), i))
        .collect();
    let mut replacing: HashMap<&str, Vec<usize>> = HashMap::new();
    for (from, k) in ks.iter().enumerate() {
        let Some(others) = neighbours.get(&k.id) else {
            continue;
        };
        if others.iter().any(|o| ends[o].lifecycle == "active") {
            continue;
        }
        for retired in others {
            let found = replacing
                .entry(retired)
                .or_insert_with(|| replacements(retired, successors, &index));
            for &to in found.iter() {
                links.offer(REPLACEMENT, from, to, retired.clone());
            }
        }
    }
}

/// The candidates that replaced `retired`, at most `MAX_CHAIN` steps away.
fn replacements(
    retired: &str,
    successors: &HashMap<String, Vec<String>>,
    index: &HashMap<&str, usize>,
) -> Vec<usize> {
    let mut seen = HashSet::from([retired]);
    let mut frontier = vec![retired];
    let mut found = Vec::new();
    for _ in 0..MAX_CHAIN {
        let mut next = Vec::new();
        for id in frontier {
            for by in successors.get(id).into_iter().flatten() {
                if seen.insert(by) {
                    next.push(by.as_str());
                    found.extend(index.get(by.as_str()));
                }
            }
        }
        frontier = next;
    }
    found
}
