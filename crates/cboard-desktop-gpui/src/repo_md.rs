//! Pure helpers for the workspace-doc reader: the sections a Markdown file splits into at its
//! headings (each with a GitHub-style id), where a relative link points, and how many graph nodes
//! point at a file.

use serde_json::Value;
use std::collections::{HashMap, HashSet};

/// One stretch of a file: a heading and the text under it, or the text before the first heading.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Section {
    /// The heading's id (`None` for the text before the first heading).
    pub id: Option<String>,
    pub title: String,
    pub level: u8,
    /// The Markdown of the section, heading line included.
    pub text: String,
}

/// The ATX heading on `line` outside a code fence: its level and the text after the hashes.
fn atx_heading(line: &str) -> Option<(u8, &str)> {
    let rest = line.trim_start_matches(' ');
    if line.len() - rest.len() > 3 {
        return None;
    }
    let hashes = rest.bytes().take_while(|b| *b == b'#').count();
    if !(1..=6).contains(&hashes) {
        return None;
    }
    let after = &rest[hashes..];
    if !(after.is_empty() || after.starts_with([' ', '\t'])) {
        return None;
    }
    let title = after.trim();
    // A closing run of hashes is not part of the title.
    let closed = title.trim_end_matches('#');
    let title =
        if closed.len() < title.len() && (closed.is_empty() || closed.ends_with([' ', '\t'])) {
            closed.trim_end()
        } else {
            title
        };
    Some((hashes as u8, title))
}

/// The level a setext underline (`===` or `---`) gives the paragraph line above it.
fn setext_level(line: &str) -> Option<u8> {
    let rest = line.trim_start_matches(' ');
    if line.len() - rest.len() > 3 {
        return None;
    }
    let rest = rest.trim_end();
    match rest.chars().next()? {
        '=' if rest.chars().all(|c| c == '=') => Some(1),
        '-' if rest.chars().all(|c| c == '-') => Some(2),
        _ => None,
    }
}

/// True when `line` can be the text of a one-line setext heading.
fn setext_text(line: &str) -> bool {
    let t = line.trim_start();
    !t.is_empty()
        && line.len() == t.len()
        && atx_heading(line).is_none()
        && fence(line).is_none()
        && !is_link_definition(line)
        && !t.starts_with(['>', '-', '*', '+', '|', '<'])
        && !t.starts_with(|c: char| c.is_ascii_digit())
}

/// The fence a line opens or closes: its character and length.
fn fence(line: &str) -> Option<(char, usize)> {
    let t = line.trim_start_matches(' ');
    if line.len() - t.len() > 3 {
        return None;
    }
    let c = t.chars().next().filter(|c| matches!(c, '\x60' | '~'))?;
    let n = t.chars().take_while(|x| *x == c).count();
    (n >= 3).then_some((c, n))
}

/// The text of a heading without its inline Markdown (code ticks, emphasis, link targets).
fn plain_inline(title: &str) -> String {
    let mut out = String::new();
    let mut chars = title.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '\x60' | '*' | '~' => {}
            '[' => {
                // [text](url) keeps the text only.
                let mut text = String::new();
                let mut closed = false;
                for t in chars.by_ref() {
                    if t == ']' {
                        closed = true;
                        break;
                    }
                    text.push(t);
                }
                if closed && chars.peek() == Some(&'(') {
                    for t in chars.by_ref() {
                        if t == ')' {
                            break;
                        }
                    }
                    out.push_str(&text);
                } else {
                    out.push('[');
                    out.push_str(&text);
                    if closed {
                        out.push(']');
                    }
                }
            }
            _ => out.push(c),
        }
    }
    out
}

/// The id GitHub gives a heading: lowercase, spaces to hyphens, punctuation dropped.
pub fn slugify(title: &str) -> String {
    plain_inline(title)
        .trim()
        .chars()
        .flat_map(char::to_lowercase)
        .filter_map(|c| match c {
            ' ' | '\t' => Some('-'),
            '-' | '_' => Some(c),
            c if c.is_alphanumeric() => Some(c),
            _ => None,
        })
        .collect()
}

/// Splits `src` at its ATX headings (not inside code fences). Ids repeat as `name`, `name-1`,
/// `name-2` like GitHub's. A one-line setext heading (underlined with `===` or `---`) splits too.
pub fn sections(src: &str) -> Vec<Section> {
    let mut out: Vec<Section> = Vec::new();
    let mut seen: HashMap<String, usize> = HashMap::new();
    let mut used: HashSet<String> = HashSet::new();
    let mut defs = String::new();
    let mut open_fence: Option<(char, usize)> = None;
    let mut current = Section {
        id: None,
        title: String::new(),
        level: 0,
        text: String::new(),
    };
    for line in src.split_inclusive('\n') {
        let bare = line.trim_end_matches(['\n', '\r']);
        let f = fence(bare);
        match (open_fence, f) {
            (None, Some(f)) => open_fence = Some(f),
            (Some((c, n)), Some((fc, fnn))) if fc == c && fnn >= n && bare.trim().len() == fnn => {
                open_fence = None
            }
            _ => {}
        }
        let mut heading: Option<(u8, String)> = if open_fence.is_none() && f.is_none() {
            atx_heading(bare).map(|(l, t)| (l, t.to_owned()))
        } else {
            None
        };
        // The text line above a setext underline becomes the heading's first line.
        let mut carried = String::new();
        if heading.is_none() && open_fence.is_none() {
            if let Some(level) = setext_level(bare) {
                let raw = current.text.clone();
                let text = raw.trim_end_matches(['\n', '\r']).to_owned();
                // The underline must touch the text line: a blank line between them is a rule.
                let touching = matches!(&raw[text.len()..], "\n" | "\r\n");
                let cut = text.rfind('\n').map_or(0, |i| i + 1);
                let (before, last) = text.split_at(cut);
                if touching
                    && setext_text(last)
                    && (before.is_empty()
                        || before.ends_with("\n\n")
                        || before.lines().last().is_some_and(|l| l.trim().is_empty()))
                {
                    carried = format!("{last}{}", &raw[text.len()..]);
                    let keep = before.len();
                    current.text.truncate(keep);
                    heading = Some((level, last.trim().to_owned()));
                }
            }
        }
        if open_fence.is_none() && f.is_none() && is_link_definition(bare) {
            defs.push_str(bare);
            defs.push('\n');
        }
        if let Some((level, title)) = heading {
            if current.id.is_some() || !current.text.trim().is_empty() {
                out.push(std::mem::replace(
                    &mut current,
                    Section {
                        id: None,
                        title: String::new(),
                        level: 0,
                        text: String::new(),
                    },
                ));
            } else {
                current.text.clear();
            }
            let mut base = slugify(&title);
            if base.is_empty() {
                base = "section".to_owned();
            }
            // `name`, then `name-1`, `name-2`; a heading that is itself called `name-1` is not reused.
            let n = seen.entry(base.clone()).or_insert(0);
            let mut id = if *n == 0 {
                base.clone()
            } else {
                format!("{base}-{n}")
            };
            *n += 1;
            while !used.insert(id.clone()) {
                let n = seen.entry(base.clone()).or_insert(0);
                id = format!("{base}-{n}");
                *n += 1;
            }
            current.id = Some(id);
            current.title = plain_inline(&title).trim().to_owned();
            current.level = level;
        }
        current.text.push_str(&carried);
        current.text.push_str(line);
    }
    if current.id.is_some() || !current.text.trim().is_empty() {
        out.push(current);
    }
    // Each section is drawn on its own, so a `[x][ref]` link finds its `[ref]: url` line in the
    // same text. Definitions draw nothing; only the ones a section uses are copied in.
    if !defs.is_empty() {
        for s in &mut out {
            let lower = fold_label(&s.text);
            for line in defs.lines() {
                let label = line
                    .trim_start()
                    .strip_prefix('[')
                    .and_then(|l| l.split_once("]:"))
                    .map_or("", |(l, _)| l)
                    .to_lowercase();
                if lower.contains(&format!("[{}]", fold_label(&label)))
                    && !s.text.lines().any(|l| l == line)
                {
                    if !s.text.ends_with('\n') {
                        s.text.push('\n');
                    }
                    s.text.push('\n');
                    s.text.push_str(line);
                }
            }
        }
    }
    out
}

/// A label as CommonMark compares it: case folded, runs of whitespace as one space.
fn fold_label(s: &str) -> String {
    s.to_lowercase()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

/// A reference-style link definition: `[label]: target` (not a footnote, `[^1]: …`).
fn is_link_definition(line: &str) -> bool {
    let t = line.trim_start_matches(' ');
    if line.len() - t.len() > 3 || !t.starts_with('[') || t.starts_with("[^") {
        return false;
    }
    match t.split_once("]:") {
        Some((label, target)) => {
            let label = &label[1..];
            !label.is_empty() && !label.contains('[') && !target.trim().is_empty()
        }
        None => false,
    }
}

/// Where a link in a workspace doc goes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LinkTarget {
    /// A web address, opened outside the app.
    External(String),
    /// A file in the workspace listing, and the heading id after `#`.
    Doc {
        path: String,
        fragment: Option<String>,
    },
    /// A heading of the file being read.
    Anchor(String),
    /// Anything else (another scheme, a file that is not listed, a path leaving the workspace).
    Unresolved,
}

fn percent_decode(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        let hex = (b[i] == b'%')
            .then(|| {
                s.get(i + 1..i + 3)
                    .and_then(|h| u8::from_str_radix(h, 16).ok())
            })
            .flatten();
        match hex {
            Some(v) => {
                out.push(v);
                i += 3;
            }
            None => {
                out.push(b[i]);
                i += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// Resolves `href` found in the file `from` (a workspace path). `known` says whether a path is a
/// listed file.
pub fn resolve_link(from: &str, href: &str, known: &dyn Fn(&str) -> bool) -> LinkTarget {
    let href = href.trim();
    if href.is_empty() || href.starts_with("//") {
        return LinkTarget::Unresolved;
    }
    if let Some(frag) = href.strip_prefix('#') {
        return LinkTarget::Anchor(percent_decode(frag).to_lowercase());
    }
    let lower = href.to_ascii_lowercase();
    if lower.starts_with("http://") || lower.starts_with("https://") {
        return LinkTarget::External(href.to_owned());
    }
    // A scheme (mailto:, file:, C:\) before any path separator is not a workspace path.
    if let Some(colon) = href.find(':') {
        if !href[..colon].contains(['/', '?', '#']) {
            return LinkTarget::Unresolved;
        }
    }
    let (path_part, fragment) = match href.split_once('#') {
        Some((p, f)) => (
            p,
            Some(percent_decode(f).to_lowercase()).filter(|f| !f.is_empty()),
        ),
        None => (href, None),
    };
    let path_part = path_part.split('?').next().unwrap_or("");
    if path_part.is_empty() {
        return LinkTarget::Unresolved;
    }
    let decoded = percent_decode(path_part).replace('\\', "/");
    let mut parts: Vec<&str> = if let Some(root) = decoded.strip_prefix('/') {
        root.split('/').collect()
    } else {
        let dir = from.rsplit_once('/').map_or("", |(d, _)| d);
        dir.split('/').chain(decoded.split('/')).collect()
    };
    let mut stack: Vec<&str> = Vec::new();
    for part in parts.drain(..) {
        match part {
            "" | "." => {}
            ".." => {
                if stack.pop().is_none() {
                    return LinkTarget::Unresolved;
                }
            }
            p => stack.push(p),
        }
    }
    let path = stack.join("/");
    if path.is_empty() || !known(&path) {
        return LinkTarget::Unresolved;
    }
    if path == from {
        return match fragment {
            Some(f) => LinkTarget::Anchor(f),
            None => LinkTarget::Unresolved,
        };
    }
    LinkTarget::Doc { path, fragment }
}

/// Adds the nodes of one graph query page to `acc`: for each workspace file, the ids of the nodes
/// that point at it, by repo provenance path or by an import key (`doc:<path>#<anchor>`).
pub fn add_pointers(reply: &Value, acc: &mut HashMap<String, HashSet<String>>) {
    let Some(nodes) = reply["nodes"].as_array() else {
        return;
    };
    for n in nodes {
        let Some(id) = n["id"].as_str() else {
            continue;
        };
        if let Some(prov) = n["provenance"].as_array() {
            for p in prov.iter().filter(|p| p["kind"] == "repo") {
                if let Some(path) = p["path"].as_str() {
                    acc.entry(path.trim_start_matches("./").to_owned())
                        .or_default()
                        .insert(id.to_owned());
                }
            }
        }
        if let Some(key) = n["clientKey"].as_str().and_then(|k| k.strip_prefix("doc:")) {
            let path = key.split_once('#').map_or(key, |(p, _)| p);
            acc.entry(path.to_owned())
                .or_default()
                .insert(id.to_owned());
        }
    }
}

/// "1 node cites this file" / "N nodes cite this file"; "N+" when the read stopped at its limit.
pub fn pointer_label(n: usize, partial: bool) -> String {
    let more = if partial { "+" } else { "" };
    if n == 1 && !partial {
        "1 node cites this file".to_owned()
    } else {
        format!("{n}{more} nodes cite this file")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn headings_split_the_file_and_get_github_ids() {
        let s = sections("intro\n\n# Plan\ntext\n## Step *one*: Go!\n## Step *one*: Go!\n");
        let ids: Vec<_> = s.iter().map(|x| x.id.clone()).collect();
        assert_eq!(
            ids,
            [
                None,
                Some("plan".into()),
                Some("step-one-go".into()),
                Some("step-one-go-1".into())
            ]
        );
        assert_eq!(s[0].text, "intro\n\n");
        assert_eq!((s[1].level, s[1].title.as_str()), (1, "Plan"));
        assert_eq!(s[2].title, "Step one: Go!");
        let joined: String = s.iter().map(|x| x.text.as_str()).collect();
        assert_eq!(
            joined,
            "intro\n\n# Plan\ntext\n## Step *one*: Go!\n## Step *one*: Go!\n"
        );
    }

    #[test]
    fn heading_ids_stay_unique_and_never_empty() {
        let ids =
            |src: &str| -> Vec<String> { sections(src).into_iter().filter_map(|s| s.id).collect() };
        assert_eq!(
            ids("# A\n# A\n# A-1\n"),
            ["a", "a-1", "a-1-1"].map(String::from)
        );
        assert_eq!(
            ids("# ???\n# !!!\n"),
            ["section", "section-1"].map(String::from)
        );
    }

    #[test]
    fn reference_link_definitions_follow_into_the_sections_that_use_them() {
        let s = sections(
            "# A\nsee [x][R]\n# B\nplain\n# C\ntext [r]\n\n[r]: https://x.dev\n[^1]: a note\n",
        );
        assert!(
            s[0].text.contains("[r]: https://x.dev"),
            "A resolves [x][R]"
        );
        assert!(
            !s[1].text.contains("[r]:"),
            "B does not use it, so gets nothing"
        );
        assert_eq!(
            s[2].text.matches("[r]: https://x.dev").count(),
            1,
            "once where it is"
        );
        assert!(!s[0].text.contains("[^1]"), "footnotes are not links");
    }

    #[test]
    fn one_line_setext_headings_get_ids_and_sections() {
        let s = sections("intro\n\nTitle\n=====\nbody\n\nSub *x*\n---\nmore\n\n---\nrule\n");
        let ids: Vec<_> = s.iter().filter_map(|s| s.id.clone()).collect();
        assert_eq!(ids, ["title", "sub-x"]);
        assert_eq!((s[1].level, s[2].level), (1, 2));
        assert!(s[1].text.starts_with("Title\n=====\n"));
        assert!(
            s[0].text.starts_with("intro"),
            "text above stays out of the heading"
        );
        assert!(
            s[2].text.contains("rule"),
            "a bare `---` after a blank line is a rule, not a heading"
        );
        // A blank line between the text and the underline makes it a rule.
        for src in [
            "## A\n\npara\n\n---\n",
            "intro\n\n===\n",
            "## A\n\npara\n\n---\r\nx\n",
        ] {
            let s = sections(src);
            assert_eq!(
                s.iter().filter(|s| s.id.is_some()).count(),
                usize::from(src.starts_with("##")),
                "{src:?}"
            );
            assert!(
                s.iter().all(|s| s.title != "para" && s.title != "intro"),
                "{src:?}"
            );
        }
        assert_eq!(
            sections("# H\n\nPara one.\n\n---\n\nPara two.").len(),
            1,
            "one section, rule kept"
        );
        // Indented text is left alone; CRLF files split mid-file too.
        assert!(sections("  Title\n---\n").iter().all(|s| s.id.is_none()));
        let s = sections("intro\r\n\r\nTitle\r\n===\r\n");
        assert_eq!(s[1].id.as_deref(), Some("title"));
        // CRLF files still split.
        let s = sections("Title\r\n=====\r\nbody\r\n");
        assert_eq!(s[0].id.as_deref(), Some("title"));
        assert!(s[0].text.starts_with("Title\r\n=====\r\n"));
    }

    #[test]
    fn link_definition_labels_match_like_commonmark() {
        let s =
            sections("# A\nsee [text][my   REF]\n# B\nnone\n# C\nend\n\n[My Ref]: https://x.dev\n");
        assert!(s[0].text.contains("[My Ref]: https://x.dev"));
        assert!(!s[1].text.contains("[My Ref]"));
    }

    #[test]
    fn a_hash_inside_a_code_fence_is_not_a_heading() {
        let src = "# A\n\x60\x60\x60sh\n# not a heading\n\x60\x60\x60\n## B\n";
        let ids: Vec<_> = sections(src).into_iter().filter_map(|s| s.id).collect();
        assert_eq!(ids, ["a", "b"]);
        assert!(
            sections("#hashtag\n").iter().all(|s| s.id.is_none()),
            "no space, no heading"
        );
        assert_eq!(sections("## Done ##\n")[0].title, "Done");
    }

    #[test]
    fn links_resolve_against_the_file_they_are_in() {
        let known = |p: &str| matches!(p, "docs/a.md" | "docs/plans/b.md" | "README.md");
        let r = |h: &str| resolve_link("docs/plans/b.md", h, &known);
        assert_eq!(
            r("https://x.dev/a"),
            LinkTarget::External("https://x.dev/a".into())
        );
        assert_eq!(r("#Top"), LinkTarget::Anchor("top".into()));
        assert_eq!(
            r("../a.md#Setup"),
            LinkTarget::Doc {
                path: "docs/a.md".into(),
                fragment: Some("setup".into())
            }
        );
        assert_eq!(
            r("/README.md"),
            LinkTarget::Doc {
                path: "README.md".into(),
                fragment: None
            }
        );
        assert_eq!(
            r("./b.md#x"),
            LinkTarget::Anchor("x".into()),
            "the same file is an anchor"
        );
        assert_eq!(r("../../../outside.md"), LinkTarget::Unresolved);
        assert_eq!(r("missing.md"), LinkTarget::Unresolved);
        assert_eq!(r("mailto:a@b.c"), LinkTarget::Unresolved);
        assert_eq!(r("file:///C:/x"), LinkTarget::Unresolved);
        assert_eq!(r("//evil.test/x"), LinkTarget::Unresolved);
        assert_eq!(r(""), LinkTarget::Unresolved);
    }

    #[test]
    fn pointers_count_each_node_once_by_provenance_path_or_import_key() {
        let page = json!({"nodes": [
            {"id": "n1", "provenance": [{"kind": "repo", "path": "docs/a.md", "startLine": 1}], "clientKey": "doc:docs/a.md#D-1"},
            {"id": "n2", "provenance": [{"kind": "url", "ref": "https://x"}], "clientKey": "doc:docs/a.md#D-2"},
            {"id": "n3", "provenance": [{"kind": "repo", "path": "./docs/b.md"}]},
            {"id": "n4"}
        ]});
        let mut acc = HashMap::new();
        add_pointers(&page, &mut acc);
        assert_eq!(
            acc["docs/a.md"].len(),
            2,
            "n1 once even though two things name the file"
        );
        assert_eq!(acc["docs/b.md"].len(), 1);
        assert_eq!(pointer_label(1, false), "1 node cites this file");
        assert_eq!(pointer_label(3, false), "3 nodes cite this file");
        assert_eq!(pointer_label(3, true), "3+ nodes cite this file");
    }
}
