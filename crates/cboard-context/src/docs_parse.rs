//! Markdown parsing for the docs import.
//! Port of `packages/code-context/src/docs-parse.ts`: deterministic (no AI) parsers that turn
//! cboard's own Markdown docs into graph nodes and edges. Pure functions: no I/O, no clock.
//!
//! Indices that JavaScript counts in UTF-16 units (lengths, `slice`) are counted the same way
//! here; `\s`, `\d` and `\b` in the ported patterns keep their JavaScript meaning (see [`rx`]).

use std::collections::{HashMap, HashSet};

use regex::Regex;

use crate::api::locale_cmp;

/// `\s` of a JavaScript regular expression (WhiteSpace and LineTerminator, including U+FEFF).
const JS_SPACE: &str = "\\t\\n\\x0B\\x0C\\r \\x{a0}\\x{1680}\\x{2000}-\\x{200a}\\x{2028}\\x{2029}\\x{202f}\\x{205f}\\x{3000}\\x{feff}";

/// Compiles a JavaScript-flavoured pattern: `\s`, `\S`, `\d` and `\b` get their JavaScript (ASCII or
/// JS-whitespace) meaning instead of the Unicode meaning of the `regex` crate. `\S` is not allowed inside a class.
pub(crate) fn rx(pattern: &str) -> Regex {
    let mut out = String::with_capacity(pattern.len() + 32);
    let mut in_class = false;
    let mut chars = pattern.chars();
    while let Some(c) = chars.next() {
        match c {
            '\\' => match chars.next() {
                Some('s') if in_class => out.push_str(JS_SPACE),
                Some('s') => {
                    out.push('[');
                    out.push_str(JS_SPACE);
                    out.push(']');
                }
                Some('S') => {
                    assert!(!in_class, "\\S inside a class");
                    out.push_str("[^");
                    out.push_str(JS_SPACE);
                    out.push(']');
                }
                Some('d') if in_class => out.push_str("0-9"),
                Some('d') => out.push_str("[0-9]"),
                Some('b') => out.push_str("(?-u:\\b)"),
                Some(other) => {
                    out.push('\\');
                    out.push(other);
                }
                None => out.push('\\'),
            },
            '[' if !in_class => {
                in_class = true;
                out.push(c);
            }
            ']' if in_class => {
                in_class = false;
                out.push(c);
            }
            _ => out.push(c),
        }
    }
    Regex::new(&out).unwrap_or_else(|e| panic!("invalid pattern {pattern}: {e}"))
}

/// A lazily compiled, shared [`rx`] pattern.
macro_rules! re {
    ($pattern:expr) => {{
        static CELL: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
        CELL.get_or_init(|| $crate::docs_parse::rx($pattern))
    }};
}
pub(crate) use re;

/// JavaScript whitespace (what `String.prototype.trim` removes).
pub(crate) fn is_js_space(c: char) -> bool {
    matches!(
        c,
        '\t' | '\n' | '\u{b}' | '\u{c}' | '\r' | ' ' | '\u{a0}' | '\u{1680}' | '\u{2000}'
            ..='\u{200a}'
                | '\u{2028}'
                | '\u{2029}'
                | '\u{202f}'
                | '\u{205f}'
                | '\u{3000}'
                | '\u{feff}'
    )
}

/// `String.prototype.trim`.
pub(crate) fn js_trim(s: &str) -> &str {
    s.trim_matches(is_js_space)
}

/// UTF-16 length, as `String.length`.
pub(crate) fn ulen(s: &str) -> usize {
    s.encode_utf16().count()
}

fn from16(units: &[u16]) -> String {
    String::from_utf16_lossy(units)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DocFile {
    /// Repo-relative POSIX path, for example `docs/plans/local-milestone.md`.
    pub path: String,
    pub text: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedNode {
    /// Stable client key, for example `doc:docs/plans/local-milestone.md#T6`.
    pub key: String,
    pub node_type: String,
    pub title: String,
    pub body: String,
    pub status: Option<String>,
    pub path: String,
    /// 1-based inclusive line range in `path`.
    pub start_line: usize,
    pub end_line: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedEdge {
    pub edge_type: String,
    /// Client keys of the endpoint nodes.
    pub from: String,
    pub to: String,
    pub path: String,
    pub line: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Mismatch {
    pub wanted: String,
    pub used: String,
    pub reason: String,
    pub count: usize,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ParsedDocs {
    pub nodes: Vec<ParsedNode>,
    pub edges: Vec<ParsedEdge>,
    pub mismatches: Vec<Mismatch>,
    pub notes: Vec<String>,
}

/// Mirrors the server's MAX_BODY_BYTES (the client must not import server code).
pub const MAX_BODY_BYTES: usize = 8192;

// ---------------------------------------------------------------------------
// Small helpers
// ---------------------------------------------------------------------------

const TAG: &str = r"\[(Req|Choice|Deferred|Impl|Open)\b[^\]]*\]";

/// `text.split(/\r?\n/)`.
pub fn split_lines(text: &str) -> Vec<String> {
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
            .to_string()
        })
        .collect()
}

pub fn strip_md(s: &str) -> String {
    let s = s.replace("**", "").replace('`', "");
    let s = re!(r"\[([^\]]+)\]\([^)]*\)").replace_all(&s, "$1");
    js_trim(&re!(r"\s+").replace_all(&s, " ")).to_string()
}

pub fn slug(s: &str) -> String {
    let lower = strip_md(s).to_lowercase();
    let dashed = re!("[^a-z0-9]+").replace_all(&lower, "-");
    let trimmed = dashed.trim_matches('-');
    // The text is ASCII now, so bytes are UTF-16 units.
    let cut = &trimmed[..trimmed.len().min(48)];
    cut.trim_end_matches('-').to_string()
}

fn trunc_words(s: &str, max: usize) -> String {
    let units: Vec<u16> = s.encode_utf16().collect();
    if units.len() <= max {
        return s.to_string();
    }
    let cut = &units[..max];
    let space = cut.iter().rposition(|&u| u == u16::from(b' '));
    let base = match space {
        Some(sp) if sp as f64 > max as f64 / 2.0 => &cut[..sp],
        _ => cut,
    };
    let base = from16(base);
    let base = base.trim_end_matches(|c: char| is_js_space(c) || ",;:(-".contains(c));
    format!("{base}…")
}

fn trunc_bytes(s: &str, max: usize) -> (String, bool) {
    if s.len() <= max {
        return (s.to_string(), false);
    }
    let marker = "\n\n[truncated: body exceeds MAX_BODY_BYTES]";
    let mut units: Vec<u16> = s.encode_utf16().collect();
    while from16(&units).len() + marker.len() > max {
        let keep = (units.len() as f64 * 0.95).floor() as usize;
        units.truncate(keep);
    }
    (from16(&units) + marker, true)
}

fn tags_of(s: &str) -> Vec<String> {
    re!(TAG)
        .captures_iter(s)
        .map(|m| m[1].to_lowercase())
        .collect()
}

fn is_marker(s: &str) -> bool {
    re!(r"^\[?(Req|Choice|Deferred|Impl|Open)").is_match(s)
}

/// First segment of a text, used as a short title when no bold lead exists.
fn lead_of(text: &str) -> String {
    if let Some(bold) = re!(r"^\*\*(.+?)\*\*").captures(text) {
        let inner = strip_md(&bold[1]);
        let inner = re!(r"[.:]+$").replace(&inner, "").to_string();
        if !inner.is_empty() && !is_marker(&inner) {
            return inner;
        }
    }
    let plain = strip_md(&re!(TAG).replace_all(text, ""));
    let seg = re!(r"^(.+?)(?::\s|;\s|\.\s|$)")
        .captures(&plain)
        .map(|m| m[1].to_string())
        .unwrap_or_else(|| plain.clone());
    trunc_words(js_trim(&seg), 64)
}

#[derive(Default)]
struct Collector {
    nodes: Vec<ParsedNode>,
    edges: Vec<ParsedEdge>,
    notes: Vec<String>,
    titles: HashSet<String>,
    keys: HashSet<String>,
    mismatches: Vec<Mismatch>,
    mismatch_index: HashMap<String, usize>,
    edge_keys: HashSet<(String, String, String)>,
    by_key: HashMap<String, usize>,
}

impl Collector {
    fn mismatch(&mut self, wanted: &str, used: &str, reason: &str) {
        let k = format!("{wanted}>{used}>{reason}");
        if let Some(&i) = self.mismatch_index.get(&k) {
            self.mismatches[i].count += 1;
        } else {
            self.mismatch_index.insert(k, self.mismatches.len());
            self.mismatches.push(Mismatch {
                wanted: wanted.into(),
                used: used.into(),
                reason: reason.into(),
                count: 1,
            });
        }
    }

    fn add(&mut self, n: ParsedNode) -> ParsedNode {
        let norm = |ty: &str, t: &str| {
            format!(
                "{ty}|{}",
                re!("[^a-z0-9]+").replace_all(&t.to_lowercase(), " ")
            )
        };
        let mut title = n.title.clone();
        let mut i = 2;
        while self.titles.contains(&norm(&n.node_type, &title)) {
            title = format!("{} ({})", n.title, i);
            i += 1;
        }
        self.titles.insert(norm(&n.node_type, &title));
        let mut key = n.key.clone();
        let mut j = 2;
        while self.keys.contains(&key) {
            key = format!("{}-{}", n.key, j);
            j += 1;
        }
        self.keys.insert(key.clone());
        let (body, cut) = trunc_bytes(&n.body, MAX_BODY_BYTES);
        if cut {
            self.mismatch(
                "body larger than MAX_BODY_BYTES",
                "truncated body",
                &format!(
                    "no way to attach a long document section; body cut at {MAX_BODY_BYTES} bytes"
                ),
            );
        }
        let out = ParsedNode {
            key: key.clone(),
            title,
            body,
            ..n
        };
        self.by_key.insert(key, self.nodes.len());
        self.nodes.push(out.clone());
        out
    }

    fn get(&self, key: &str) -> Option<&ParsedNode> {
        self.by_key.get(key).map(|&i| &self.nodes[i])
    }

    fn edge(&mut self, e: ParsedEdge) {
        if e.from == e.to {
            return;
        }
        let k = (e.edge_type.clone(), e.from.clone(), e.to.clone());
        if !self.edge_keys.insert(k) {
            return;
        }
        self.edges.push(e);
    }

    fn has_edge_between(&self, a: &str, b: &str) -> bool {
        self.edge_keys
            .iter()
            .any(|(_, f, t)| (f == a && t == b) || (f == b && t == a))
    }

    fn result(self) -> ParsedDocs {
        ParsedDocs {
            nodes: self.nodes,
            edges: self.edges,
            mismatches: self.mismatches,
            notes: self.notes,
        }
    }
}

// ---------------------------------------------------------------------------
// Unit splitter: top-level bullets, numbered items, table rows and paragraphs
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UnitKind {
    Bullet,
    Number,
    Para,
    Row,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Unit {
    pub kind: UnitKind,
    /// Leading number of a numbered item.
    pub num: Option<String>,
    /// 0-based inclusive line indexes.
    pub start: usize,
    pub end: usize,
    pub lines: Vec<String>,
    /// Header cells when `kind` is a row.
    pub headers: Option<Vec<String>>,
}

fn is_separator(l: &str) -> bool {
    re!(r"^\|[\s:|-]+\|\s*$").is_match(l)
}

pub fn split_cells(line: &str) -> Vec<String> {
    let t = js_trim(line);
    let t = t.strip_prefix('|').unwrap_or(t);
    let t = t.strip_suffix('|').unwrap_or(t);
    t.split('|').map(|c| js_trim(c).to_string()).collect()
}

pub fn split_units(lines: &[String], from: usize, to: usize) -> Vec<Unit> {
    let mut units: Vec<Unit> = Vec::new();
    let mut cur: Option<Unit> = None;
    let mut blanks: Vec<String> = Vec::new();
    let mut headers: Option<Vec<String>> = None;
    let line_at = |i: usize| lines.get(i).map(String::as_str).unwrap_or("");
    for i in from..to {
        let line = line_at(i);
        if js_trim(line).is_empty() {
            blanks.push(line.to_string());
            continue;
        }
        let pending = std::mem::take(&mut blanks);
        if re!(r"^#{1,6}\s").is_match(line) {
            units.extend(cur.take());
            continue;
        }
        if line.starts_with('|') {
            units.extend(cur.take());
            if is_separator(line) {
                continue;
            }
            if is_separator(line_at(i + 1)) {
                headers = Some(split_cells(line));
                continue;
            }
            units.push(Unit {
                kind: UnitKind::Row,
                num: None,
                start: i,
                end: i,
                lines: vec![line.to_string()],
                headers: headers.clone(),
            });
            continue;
        }
        headers = None;
        let bullet = line.starts_with("- ");
        let number = re!(r"^(\d+)\. ").captures(line).map(|m| m[1].to_string());
        if bullet || number.is_some() {
            units.extend(cur.take());
            cur = Some(Unit {
                kind: if bullet {
                    UnitKind::Bullet
                } else {
                    UnitKind::Number
                },
                num: number,
                start: i,
                end: i,
                lines: vec![line.to_string()],
                headers: None,
            });
            continue;
        }
        let indented = re!(r"^\s").is_match(line);
        if let Some(c) = cur.as_mut() {
            if indented || pending.is_empty() {
                c.lines.extend(pending);
                c.lines.push(line.to_string());
                c.end = i;
                continue;
            }
        }
        units.extend(cur.take());
        cur = Some(Unit {
            kind: UnitKind::Para,
            num: None,
            start: i,
            end: i,
            lines: vec![line.to_string()],
            headers: None,
        });
    }
    units.extend(cur.take());
    units
}

pub fn unit_text(u: &Unit) -> String {
    let first = u.lines.first().map(String::as_str).unwrap_or("");
    let head = match u.kind {
        UnitKind::Bullet => re!(r"^- ").replace(first, "").to_string(),
        UnitKind::Number => re!(r"^\d+\. ").replace(first, "").to_string(),
        _ => first.to_string(),
    };
    let mut parts = vec![head];
    parts.extend(
        u.lines
            .iter()
            .skip(1)
            .map(|l| re!(r"^ {1,2}").replace(l, "").to_string()),
    );
    js_trim(&parts.join("\n")).to_string()
}

// ---------------------------------------------------------------------------
// docs/product-definition.md
// ---------------------------------------------------------------------------

struct Section {
    level: usize,
    num: String,
    tag: Option<String>,
    start: usize,
    end: usize,
}

fn sections_of(lines: &[String]) -> Vec<Section> {
    let mut out: Vec<Section> = Vec::new();
    for (i, l) in lines.iter().enumerate() {
        if let Some(m) = re!(r"^(#{2,3}) (\d+(?:\.\d+)?)\.? (.*)$").captures(l) {
            out.push(Section {
                level: m[1].len(),
                num: m[2].to_string(),
                tag: tags_of(&m[3]).into_iter().next(),
                start: i,
                end: lines.len(),
            });
        }
    }
    for i in 0..out.len() {
        if let Some(next) = out.get(i + 1) {
            out[i].end = next.start;
        }
        // A level-3 heading inherits its level-2 parent's tag.
        if out[i].level == 3 && out[i].tag.is_none() {
            let parent = out[..i].iter().rev().find(|p| p.level == 2);
            out[i].tag = parent.and_then(|p| p.tag.clone());
        }
    }
    out
}

#[allow(clippy::too_many_arguments)]
fn node(
    key: String,
    node_type: &str,
    title: String,
    body: String,
    status: Option<&str>,
    path: &str,
    start_line: usize,
    end_line: usize,
) -> ParsedNode {
    ParsedNode {
        key,
        node_type: node_type.into(),
        title,
        body,
        status: status.map(String::from),
        path: path.into(),
        start_line,
        end_line,
    }
}

fn parse_product_definition(c: &mut Collector, file: &DocFile) {
    let lines = split_lines(&file.text);
    for sec in sections_of(&lines) {
        let top: u32 = sec.num.split('.').next().unwrap_or("").parse().unwrap_or(0);
        let units = split_units(&lines, sec.start + 1, sec.end);
        if top == 11 {
            for u in &units {
                let (UnitKind::Number, Some(num)) = (u.kind, &u.num) else {
                    continue;
                };
                let text = unit_text(u);
                let own = re!(r"^\[(?:Open[^\]]*)\]\s*").replace(&text, "");
                let own = re!(r"^\(D-\d+\)\s*").replace(&own, "").to_string();
                let resolved = re!(r"(?i)^\[Resolved\b").is_match(&text);
                c.add(node(
                    format!("doc:{}#open-{num}", file.path),
                    "open_issue",
                    format!("OD-{num} {}", lead_of_open(&own)),
                    text,
                    Some(if resolved { "resolved" } else { "open" }),
                    &file.path,
                    u.start + 1,
                    u.end + 1,
                ));
            }
            continue;
        }
        if !(2..=9).contains(&top) {
            continue;
        }
        for u in &units {
            let text = unit_text(u);
            let own = tags_of(&text);
            let mut inherited: Option<String> = None;
            if own.is_empty() {
                let Some(tag) = &sec.tag else { continue };
                // Plain paragraphs only inherit a heading tag when they are substantial prose.
                if u.kind == UnitKind::Para && ulen(&text) < 120 {
                    continue;
                }
                inherited = Some(tag.clone());
            }
            let tag = own
                .first()
                .cloned()
                .or_else(|| inherited.clone())
                .unwrap_or_else(|| "req".into());
            let mut body = text.clone();
            let title = match u.kind {
                UnitKind::Row => {
                    let cells = split_cells(u.lines.first().map(String::as_str).unwrap_or(""));
                    body = cells
                        .iter()
                        .enumerate()
                        .map(|(i, cell)| {
                            let h = u
                                .headers
                                .as_ref()
                                .and_then(|h| h.get(i).cloned())
                                .unwrap_or_else(|| format!("col {}", i + 1));
                            format!("{h}: {cell}")
                        })
                        .collect::<Vec<_>>()
                        .join("\n");
                    format!(
                        "§{} {}",
                        sec.num,
                        trunc_words(
                            &strip_md(cells.first().map(String::as_str).unwrap_or("")),
                            64
                        )
                    )
                }
                UnitKind::Number => format!(
                    "§{} Rule {}: {}",
                    sec.num,
                    u.num.as_deref().unwrap_or(""),
                    lead_of(&text)
                ),
                _ => format!("§{} {}", sec.num, lead_of(&text)),
            };
            if let Some(t) = &inherited {
                body.push_str(&format!("\n\n(tag {t} inherited from the section heading)"));
            }
            let rest = re!(r"^§[\d.]+ ").replace(&title, "").to_string();
            c.add(node(
                format!("doc:{}#s{}-{}", file.path, sec.num, slug(&rest)),
                "requirement",
                title,
                body,
                Some(&tag),
                &file.path,
                u.start + 1,
                u.end + 1,
            ));
        }
    }
}

fn lead_of_open(text: &str) -> String {
    let cleaned = re!(TAG).replace_all(text, "");
    let cleaned = re!(r"^\(D-\d+\)\s*").replace(&cleaned, "").to_string();
    let plain = strip_md(&cleaned);
    let first = re!(r";|\.\s")
        .split(&plain)
        .next()
        .unwrap_or("")
        .to_string();
    trunc_words(&first, 64)
}

// ---------------------------------------------------------------------------
// docs/decisions/product-redefinition-2026-11-02.md
// ---------------------------------------------------------------------------

const ORDINALS: &str = "First|Second|Third|Fourth|Fifth|Sixth|Seventh|Eighth";

fn parse_decisions(c: &mut Collector, file: &DocFile) {
    let lines = split_lines(&file.text);
    let mut round = "First round (initial answers)".to_string();
    let mut headers: Vec<String> = Vec::new();
    let round_re = rx(&format!(r"^({ORDINALS}) round\b[^:.]*"));
    for (i, line) in lines.iter().enumerate() {
        if let Some(r) = round_re.find(line) {
            round = js_trim(r.as_str()).to_string();
        }
        if !line.starts_with('|') {
            continue;
        }
        let cells = split_cells(line);
        let first = cells.first().map(String::as_str).unwrap_or("");
        if !re!(r"^\d+$").is_match(first) {
            if !is_separator(line)
                && is_separator(lines.get(i + 1).map(String::as_str).unwrap_or(""))
            {
                headers = cells;
            }
            continue;
        }
        let n = first.to_string();
        let cell = |k: usize| cells.get(k).cloned().unwrap_or_default();
        let rest = [
            cell(1),
            cell(2),
            cells
                .iter()
                .skip(3)
                .cloned()
                .collect::<Vec<_>>()
                .join(" | "),
        ];
        let mut body = vec![format!("Round: {round}")];
        for (k, cell) in rest.iter().enumerate() {
            let h = headers
                .get(k + 1)
                .cloned()
                .unwrap_or_else(|| format!("col {}", k + 2));
            body.push(format!("{h}: {cell}"));
        }
        c.add(node(
            format!("doc:{}#D-{n}", file.path),
            "decision",
            format!("D-{n} {}", trunc_words(&strip_md(&rest[0]), 70)),
            body.join("\n"),
            Some("decided"),
            &file.path,
            i + 1,
            i + 1,
        ));
    }
    c.mismatch(
        "decision options/rationale fields and partial supersession",
        "decision body text + qualifies/supersedes edge",
        "Decision nodes have no options/answer/consequence fields; supersession is whole-node, but D-10/D-6 are superseded only for graph/documents",
    );
}

/// Longest numeric range a reference like `D-1..D-9` may expand to (a guard JavaScript lacks).
const MAX_RANGE: u64 = 100_000;

pub fn d_refs(s: &str) -> Vec<u64> {
    let mut out = Vec::new();
    for m in re!(r"\bD-(\d+)(?:\s*\.\.\s*D-(\d+))?").captures_iter(s) {
        let a: u64 = m[1].parse().unwrap_or(u64::MAX);
        let b: u64 = m
            .get(2)
            .map_or(a, |x| x.as_str().parse().unwrap_or(u64::MAX));
        let hi = b.max(a).min(a.saturating_add(MAX_RANGE));
        out.extend(a..=hi);
    }
    out
}

pub fn t_refs(s: &str) -> Vec<String> {
    re!(r"\bT(\d+[bc]?)\b")
        .captures_iter(s)
        .map(|m| format!("T{}", &m[1]))
        .collect()
}

fn decision_relations(c: &mut Collector, file: &DocFile) {
    let d_key = |n: u64| format!("doc:{}#D-{n}", file.path);
    let amend = re!(
        r"(?i)\b(amends|amended by|extends|extended by|refines|refined by|supersedes|superseded by|reverses|reversed by)\b([^.|\n]{0,200})"
    );
    let decisions: Vec<ParsedNode> = c
        .nodes
        .iter()
        .filter(|n| n.node_type == "decision" && n.path == file.path)
        .cloned()
        .collect();
    for node in decisions {
        let Some(me) = re!(r"^D-(\d+)")
            .captures(&node.title)
            .map(|m| m[1].to_string())
        else {
            continue;
        };
        let me: u64 = me.parse().unwrap_or(u64::MAX);
        for m in amend.captures_iter(&node.body) {
            let verb = m[1].to_lowercase();
            let edge_type = if re!("supersede|revers").is_match(&verb) {
                "supersedes"
            } else {
                "qualifies"
            };
            let passive = verb.ends_with(" by");
            for n in d_refs(m.get(2).map_or("", |x| x.as_str())) {
                if n == me || c.get(&d_key(n)).is_none() {
                    continue;
                }
                let (from, to) = if passive {
                    (d_key(n), d_key(me))
                } else {
                    (d_key(me), d_key(n))
                };
                c.edge(ParsedEdge {
                    edge_type: edge_type.into(),
                    from,
                    to,
                    path: node.path.clone(),
                    line: node.start_line,
                });
            }
        }
    }
}

// ---------------------------------------------------------------------------
// docs/plans/local-milestone.md
// ---------------------------------------------------------------------------

fn sentence_after(text: &str, label: &str) -> Option<String> {
    let at = text.find(label)?;
    let from = at + label.len();
    let rest: Vec<char> = text[from..].chars().collect();
    let mut depth = 0usize;
    for (i, &ch) in rest.iter().enumerate() {
        match ch {
            '(' => depth += 1,
            ')' => depth = depth.saturating_sub(1),
            '.' if depth == 0 && rest.get(i + 1).is_none_or(|&n| is_js_space(n)) => {
                return Some(rest[..i].iter().collect());
            }
            _ => {}
        }
    }
    Some(rest.iter().collect())
}

/// `parseInt(s, 10)`: the leading digits.
fn parse_int(s: &str) -> u64 {
    let digits: String = s.chars().take_while(char::is_ascii_digit).collect();
    digits.parse().unwrap_or(0)
}

fn expand_rows(list: &str, row_keys: &[String]) -> (Vec<String>, Vec<String>) {
    let mut rows = Vec::new();
    let mut ambiguous = Vec::new();
    for tok in rx(r",|\band\b").split(list) {
        let Some(m) = re!(r"^\s*(\d+[a-d]?)(?:\s*[–-]\s*(\d+[a-d]?))?\s*$").captures(tok) else {
            continue;
        };
        let a = m[1].to_string();
        let Some(b) = m.get(2) else {
            rows.push(a);
            continue;
        };
        let lo = parse_int(&a);
        let hi = parse_int(b.as_str()).min(lo.saturating_add(MAX_RANGE));
        rows.extend((lo..=hi).map(|k| k.to_string()));
        for key in row_keys {
            let n = parse_int(key);
            if re!(r"^\d+[a-d]$").is_match(key) && n >= lo && n <= hi {
                ambiguous.push(key.clone());
            }
        }
    }
    (rows, ambiguous)
}

fn parse_plan(c: &mut Collector, file: &DocFile) {
    let lines = split_lines(&file.text);
    let mut heads: Vec<(usize, usize, String)> = Vec::new();
    for (i, l) in lines.iter().enumerate() {
        if let Some(m) = re!(r"^(#{1,6}) (.*)$").captures(l) {
            heads.push((i, m[1].len(), m[2].to_string()));
        }
    }
    let section_end = |i: usize| heads.iter().find(|h| h.0 > i).map_or(lines.len(), |h| h.0);

    // Tasks
    struct Task {
        id: String,
        node: ParsedNode,
        text: String,
    }
    let mut tasks: Vec<Task> = Vec::new();
    let task_starts: Vec<(usize, String, String)> = lines
        .iter()
        .enumerate()
        .filter_map(|(i, l)| {
            re!(r"^\*\*(T\d+[bc]?)\.\s+(.+?)\*\*")
                .captures(l)
                .map(|m| (i, m[1].to_string(), m[2].to_string()))
        })
        .collect();
    for (k, (ti, id, raw)) in task_starts.iter().enumerate() {
        let mut end = task_starts
            .get(k + 1)
            .map_or(lines.len(), |t| t.0)
            .min(section_end(*ti));
        while end > ti + 1 && js_trim(&lines[end - 1]).is_empty() {
            end -= 1;
        }
        let name = re!(r"\s+—\s+DEFERRED.*$")
            .replace(&strip_md(raw), "")
            .to_string();
        let name = re!(r"\.$").replace(&name, "").to_string();
        let deferred = raw.contains("DEFERRED");
        let wave = heads
            .iter()
            .rev()
            .find(|h| h.0 < *ti && re!(r"^Wave\b").is_match(&h.2))
            .map(|h| h.2.clone());
        let text = lines[*ti..end].join("\n");
        let body = match &wave {
            Some(w) => format!("{text}\n\nWave: {w}"),
            None => text.clone(),
        };
        let added = c.add(node(
            format!("doc:{}#{id}", file.path),
            "task",
            format!("{id} {name}"),
            body,
            Some(if deferred { "deferred" } else { "planned" }),
            &file.path,
            ti + 1,
            end,
        ));
        tasks.push(Task {
            id: id.clone(),
            node: added,
            text: re!(r"\s+").replace_all(&text, " ").to_string(),
        });
    }

    // Acceptance rows (section 3 table)
    let mut row_keys: Vec<String> = Vec::new();
    if let Some(acc) = heads.iter().find(|h| re!(r"^3\.").is_match(&h.2)) {
        for u in split_units(&lines, acc.0 + 1, section_end(acc.0)) {
            if u.kind != UnitKind::Row {
                continue;
            }
            let cells = split_cells(u.lines.first().map(String::as_str).unwrap_or(""));
            let id = cells.first().cloned().unwrap_or_default();
            if !re!(r"^\d+[a-d]?$").is_match(&id) {
                continue;
            }
            let test = if cells.len() >= 2 {
                cells[1..cells.len() - 1].join(" | ")
            } else {
                String::new()
            };
            let kind = cells.last().cloned().unwrap_or_default();
            if !row_keys.contains(&id) {
                row_keys.push(id.clone());
            }
            c.mismatch(
                "acceptance_test",
                "requirement",
                "registry has no acceptance-test node type (nor 'verifies' relation); acceptance rows stored as requirements with status planned/deferred",
            );
            c.add(node(
                format!("doc:{}#AT-{id}", file.path),
                "requirement",
                format!("AT-{id} {}", trunc_words(&strip_md(&test), 60)),
                format!("{test}\nTest type: {kind}"),
                Some(if re!(r"^DEFERRED").is_match(&test) {
                    "deferred"
                } else {
                    "planned"
                }),
                &file.path,
                u.start + 1,
                u.end + 1,
            ));
        }
    }

    // depends_on and section-3 row citations
    for t in &tasks {
        if let Some(deps) = sentence_after(&t.text, "Deps:") {
            let mut seen: Vec<String> = Vec::new();
            for d in t_refs(&deps) {
                if seen.contains(&d) {
                    continue;
                }
                seen.push(d.clone());
                let to = format!("doc:{}#{d}", file.path);
                if c.get(&to).is_some() && d != t.id {
                    c.edge(ParsedEdge {
                        edge_type: "depends_on".into(),
                        from: t.node.key.clone(),
                        to,
                        path: file.path.clone(),
                        line: t.node.end_line,
                    });
                }
            }
        }
        for m in re!(r"section 3 rows?\s+([0-9][0-9a-d\s,–-]*)").captures_iter(&t.text) {
            let (rows, ambiguous) = expand_rows(&m[1], &row_keys);
            for r in rows {
                let to = format!("doc:{}#AT-{r}", file.path);
                if c.get(&to).is_some() {
                    c.edge(ParsedEdge {
                        edge_type: "references".into(),
                        from: t.node.key.clone(),
                        to,
                        path: file.path.clone(),
                        line: t.node.start_line,
                    });
                }
            }
            if !ambiguous.is_empty() {
                c.notes.push(format!(
                    "{}: \"rows {}\" is a numeric range; lettered rows {} lie inside it but were NOT linked (ambiguous).",
                    t.id,
                    js_trim(&m[1]),
                    ambiguous.join(", ")
                ));
            }
        }
    }

    // Risks (section 7)
    if let Some(risk) = heads.iter().find(|h| re!(r"^7\.").is_match(&h.2)) {
        let mut n = 0;
        for u in split_units(&lines, risk.0 + 1, section_end(risk.0)) {
            if u.kind != UnitKind::Bullet {
                continue;
            }
            n += 1;
            let text = unit_text(&u);
            let plain = strip_md(&text);
            let first = re!(r"[;.]\s")
                .split(&plain)
                .next()
                .unwrap_or(&text)
                .to_string();
            c.add(node(
                format!("doc:{}#risk-{n}", file.path),
                "risk",
                format!("Risk: {}", trunc_words(&first, 64)),
                text,
                Some("open"),
                &file.path,
                u.start + 1,
                u.end + 1,
            ));
        }
    }
}

// ---------------------------------------------------------------------------
// docs/research/*.md
// ---------------------------------------------------------------------------

fn first_sentence(text: &str) -> String {
    let plain = strip_md(text);
    re!(r"^(.+?[.!?])(\s|$)")
        .captures(&plain)
        .map_or_else(|| plain.clone(), |m| m[1].to_string())
}

fn claim_title(text: &str) -> String {
    let bold = re!(r"(?s)^\*\*(.+?)\*\*[:.]?\s*(.*)$").captures(text);
    let label = bold
        .as_ref()
        .map(|b| re!(r"[.:]+$").replace(&strip_md(&b[1]), "").to_string())
        .unwrap_or_default();
    let tail = bold
        .as_ref()
        .map_or("", |b| b.get(2).map_or("", |x| x.as_str()));
    let t = if !tail.is_empty() && ulen(&label) <= 40 {
        format!("{label}: {}", first_sentence(tail))
    } else {
        first_sentence(text)
    };
    let t = re!(r":\s+([,(])").replace_all(&t, " $1");
    let t = re!(r"\s+,").replace_all(&t, ",");
    trunc_words(&t, 110)
}

fn parse_research(c: &mut Collector, file: &DocFile) {
    let lines = split_lines(&file.text);
    let base = file.path.rsplit('/').next().unwrap_or(&file.path);
    let short = re!(r"\.md$").replace(base, "").to_string();
    let h1 = lines.iter().position(|l| l.starts_with("# "));
    let first_h2 = lines.iter().position(|l| l.starts_with("## "));
    let title = strip_md(&match h1 {
        Some(i) => lines[i].replacen("# ", "", 1),
        None => file.path.clone(),
    });
    let intro_end = match first_h2 {
        Some(i) if i > 0 => i,
        _ => lines.len().min(20),
    };
    let intro_from = h1.map_or(0, |i| i + 1);
    let intro = if intro_from < intro_end {
        js_trim(&lines[intro_from..intro_end].join("\n")).to_string()
    } else {
        String::new()
    };
    let source = c.add(node(
        format!("doc:{}#source", file.path),
        "source",
        title,
        intro,
        Some("recorded"),
        &file.path,
        h1.unwrap_or(0) + 1,
        intro_end,
    ));
    c.mismatch(
        "document / section node",
        "source (one per file)",
        "registry has no document or section type; each research file is a Source and individual sections cannot be targets",
    );

    let mut candidates: Vec<(Unit, String)> = Vec::new();
    let mut seen: HashSet<usize> = HashSet::new();
    // (a) top-level items of the first (Summary) section, at most 6
    if let Some(h2) = first_h2 {
        let sec_end = lines
            .iter()
            .enumerate()
            .position(|(i, l)| i > h2 && l.starts_with("## "));
        let mut taken = 0;
        for u in split_units(&lines, h2 + 1, sec_end.unwrap_or(lines.len())) {
            if !matches!(u.kind, UnitKind::Bullet | UnitKind::Number) || taken >= 6 {
                continue;
            }
            let text = unit_text(&u);
            if ulen(&text) < 40 {
                continue;
            }
            seen.insert(u.start);
            candidates.push((u, text));
            taken += 1;
        }
    }
    // (b) explicit Recommendation lines anywhere, at most 4
    let mut recs = 0;
    for u in split_units(&lines, 0, lines.len()) {
        if recs >= 4 || seen.contains(&u.start) || u.kind == UnitKind::Row {
            continue;
        }
        let text = unit_text(&u);
        if !re!(r"^(\*\*Recommendation\b|Recommendation:)").is_match(&text) || ulen(&text) < 40 {
            continue;
        }
        if text.contains("a proposal, not a fact") {
            continue; // the label legend, not a finding
        }
        candidates.push((u, text));
        recs += 1;
    }
    for (u, text) in candidates {
        let claim = c.add(node(
            format!("doc:{}#claim-{}", file.path, slug(&claim_title(&text))),
            "claim",
            format!("[{short}] {}", claim_title(&text)),
            text,
            Some("recorded"),
            &file.path,
            u.start + 1,
            u.end + 1,
        ));
        c.edge(ParsedEdge {
            edge_type: "derived_from".into(),
            from: claim.key,
            to: source.key.clone(),
            path: file.path.clone(),
            line: u.start + 1,
        });
    }
}

// ---------------------------------------------------------------------------
// docs/invariants.md
// ---------------------------------------------------------------------------

const INVARIANTS: &str = "docs/invariants.md";

pub fn inv_refs(s: &str) -> Vec<String> {
    re!(r"\bINV-(\d+)\b")
        .captures_iter(s)
        .map(|m| format!("INV-{}", &m[1]))
        .collect()
}

/// Definitions table plus the current 2026-11-02 implications; other sections are Phase 0 history.
fn parse_invariants(c: &mut Collector, file: &DocFile) {
    let lines = split_lines(&file.text);
    let h2: Vec<usize> = lines
        .iter()
        .enumerate()
        .filter(|(_, l)| l.starts_with("## "))
        .map(|(i, _)| i)
        .collect();
    let first_h2 = h2.first().copied().unwrap_or(lines.len());
    for u in split_units(&lines, 0, first_h2) {
        if u.kind != UnitKind::Row {
            continue;
        }
        let cells = split_cells(u.lines.first().map(String::as_str).unwrap_or(""));
        let id = cells.first().cloned().unwrap_or_default();
        let definition = cells.get(1).cloned().unwrap_or_default();
        if !re!(r"^INV-\d+$").is_match(&id) {
            continue;
        }
        c.add(node(
            format!("doc:{}#{id}", file.path),
            "requirement",
            format!("{id} {}", trunc_words(&strip_md(&definition), 70)),
            format!("Definition: {definition}"),
            Some("req"),
            &file.path,
            u.start + 1,
            u.end + 1,
        ));
    }
    for (k, &start) in h2.iter().enumerate() {
        let end = h2.get(k + 1).copied().unwrap_or(lines.len());
        let heading = &lines[start];
        if !re!(r"^## Implications of the 2026-11-02 product definition").is_match(heading) {
            c.notes.push(format!(
                "{}: section \"{}\" is historical and not imported.",
                file.path,
                heading.replacen("## ", "", 1)
            ));
            continue;
        }
        for u in split_units(&lines, start + 1, end) {
            if u.kind != UnitKind::Bullet {
                continue;
            }
            let text = unit_text(&u);
            let own = re!(r"(?s)^\*\*(INV-\d+)\.\*\*\s*(.*)$").captures(&text);
            let id = own.as_ref().map(|m| m[1].to_string());
            let defines = id
                .as_ref()
                .is_some_and(|id| c.get(&format!("doc:{}#{id}", file.path)).is_none());
            let lead = lead_of(&text);
            let (key, title) = match (&id, defines) {
                (Some(id), true) => (
                    format!("doc:{}#{id}", file.path),
                    format!(
                        "{id} {}",
                        trunc_words(
                            &strip_md(
                                own.as_ref()
                                    .and_then(|m| m.get(2))
                                    .map_or("", |x| x.as_str())
                            ),
                            70
                        )
                    ),
                ),
                _ => (
                    format!("doc:{}#implication-{}", file.path, slug(&lead)),
                    format!("INV implication: {lead}"),
                ),
            };
            c.add(node(
                key,
                "requirement",
                title,
                text,
                Some(if re!(r"(?i)\bdeferred\b").is_match(&lead) {
                    "deferred"
                } else {
                    "req"
                }),
                &file.path,
                u.start + 1,
                u.end + 1,
            ));
        }
    }
}

// ---------------------------------------------------------------------------
// Entry point
// ---------------------------------------------------------------------------

fn cross_references(c: &mut Collector) {
    let mut task_keys: HashMap<String, String> = HashMap::new();
    let mut decision_keys: HashMap<u64, String> = HashMap::new();
    let mut invariant_keys: HashMap<String, String> = HashMap::new();
    let inv_prefix = format!("doc:{INVARIANTS}#");
    for n in &c.nodes {
        if n.key.starts_with(&inv_prefix) {
            if let Some(m) = re!(r"#(INV-\d+)$").captures(&n.key) {
                invariant_keys.insert(m[1].to_string(), n.key.clone());
            }
        }
        if n.node_type == "task" {
            if let Some(m) = re!(r"^(T\d+[bc]?)\b").captures(&n.title) {
                task_keys.insert(m[1].to_string(), n.key.clone());
            }
        }
        if n.node_type == "decision" {
            if let Some(m) = re!(r"^D-(\d+)").captures(&n.title) {
                decision_keys.insert(m[1].parse().unwrap_or(u64::MAX), n.key.clone());
            }
        }
    }
    let nodes = c.nodes.clone();
    for n in nodes {
        if !["requirement", "decision", "task", "risk", "open_issue"]
            .contains(&n.node_type.as_str())
        {
            continue;
        }
        let text = format!("{}\n{}", n.title, n.body);
        let edge_type = if n.node_type == "task" || n.key.contains("#AT-") {
            "references"
        } else {
            "mentions"
        };
        let mut targets: Vec<String> = Vec::new();
        targets.extend(
            d_refs(&text)
                .iter()
                .filter_map(|d| decision_keys.get(d).cloned()),
        );
        targets.extend(
            t_refs(&text)
                .iter()
                .filter_map(|t| task_keys.get(t).cloned()),
        );
        targets.extend(
            inv_refs(&text)
                .iter()
                .filter_map(|i| invariant_keys.get(i).cloned()),
        );
        let mut done: HashSet<String> = HashSet::new();
        for to in targets {
            if !done.insert(to.clone()) || to == n.key || c.has_edge_between(&n.key, &to) {
                continue;
            }
            c.edge(ParsedEdge {
                edge_type: edge_type.into(),
                from: n.key.clone(),
                to,
                path: n.path.clone(),
                line: n.start_line,
            });
        }
    }
}

/// Parse the cboard docs. Files not present in `files` are skipped; order of `files` does not matter.
pub fn parse_docs(files: &[DocFile]) -> ParsedDocs {
    let mut c = Collector::default();
    let mut sorted: Vec<&DocFile> = files.iter().collect();
    sorted.sort_by(|a, b| locale_cmp(&a.path, &b.path));
    let find = |p: &str| sorted.iter().find(|f| f.path == p).copied();
    if let Some(def) = find("docs/product-definition.md") {
        parse_product_definition(&mut c, def);
    }
    if let Some(dec) = find("docs/decisions/product-redefinition-2026-11-02.md") {
        parse_decisions(&mut c, dec);
        decision_relations(&mut c, dec);
    }
    if let Some(plan) = find("docs/plans/local-milestone.md") {
        parse_plan(&mut c, plan);
    }
    for f in &sorted {
        if re!(r"^docs/research/[^/]+\.md$").is_match(&f.path) {
            parse_research(&mut c, f);
        }
    }
    if let Some(inv) = find(INVARIANTS) {
        parse_invariants(&mut c, inv);
    }
    cross_references(&mut c);
    if c.nodes.iter().any(|n| n.node_type == "requirement") {
        c.notes.push(
            "section citations (for example 'section 4') are not linked: the registry has no section/document node to point at."
                .into(),
        );
    }
    c.result()
}

pub fn provenance_detail(n: &ParsedNode, commit: &str) -> String {
    format!("lines {}-{} @ {commit}", n.start_line, n.end_line)
}
