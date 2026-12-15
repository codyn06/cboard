//! Pure-Rust logic for Repo-backed Workspace Docs and Active Runs (#312, #318): listing parsing,
//! error classification, search filtering, and safe read-only Markdown rendering with an interactive
//! heading outline. DOM wiring lives in `notes_web`.

use crate::shell::{api_message, esc};
use cboard_core::repo_path;
use serde::Deserialize;
use serde_json::Value;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WorkspaceSection {
    Docs,
    Runs,
}

impl WorkspaceSection {
    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "docs" => Some(WorkspaceSection::Docs),
            "runs" => Some(WorkspaceSection::Runs),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorkspaceDocEntry {
    pub section: WorkspaceSection,
    pub path: String,
    pub title: String,
    pub size: u64,
    pub mtime_ms: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WorkspaceDocsState {
    Loading,
    Unbound,
    MissingRoot,
    Loaded {
        entries: Vec<WorkspaceDocEntry>,
        truncated: bool,
    },
    Error(String),
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawEntry {
    section: String,
    path: String,
    #[serde(default)]
    title: String,
    #[serde(default)]
    size: u64,
    #[serde(default)]
    mtime_ms: u64,
}

/// Parses `GET /v1/projects/:p/workspace/docs`.
pub fn parse_workspace_docs(v: &Value) -> (Vec<WorkspaceDocEntry>, bool) {
    let truncated = v["truncated"].as_bool().unwrap_or(false);
    let entries = v["entries"]
        .as_array()
        .map(|arr| {
            arr.iter()
                .filter_map(|item| serde_json::from_value::<RawEntry>(item.clone()).ok())
                .filter_map(|raw| {
                    let section = WorkspaceSection::parse(&raw.section)?;
                    Some(WorkspaceDocEntry {
                        section,
                        path: raw.path,
                        title: raw.title,
                        size: raw.size,
                        mtime_ms: raw.mtime_ms,
                    })
                })
                .collect()
        })
        .unwrap_or_default();
    (entries, truncated)
}

/// Classifies an error from `/workspace/docs` or `/workspace/file`.
pub fn classify_workspace_error(err: &str) -> WorkspaceDocsState {
    if err.contains("WORKSPACE_UNBOUND") {
        WorkspaceDocsState::Unbound
    } else if err.contains("WORKSPACE_MISSING") {
        WorkspaceDocsState::MissingRoot
    } else {
        WorkspaceDocsState::Error(api_message(err))
    }
}

/// Strips the leading section folder (`docs/` or `.cboard/runs/`) for compact sidebar labels.
pub fn display_rel_path(entry: &WorkspaceDocEntry) -> &str {
    match entry.section {
        WorkspaceSection::Docs => entry.path.strip_prefix("docs/").unwrap_or(&entry.path),
        WorkspaceSection::Runs => entry
            .path
            .strip_prefix(".cboard/runs/")
            .unwrap_or(&entry.path),
    }
}

/// Splits workspace entries into `(docs, runs)` matching `query` (case-insensitive on path or title).
pub fn filter_entries<'a>(
    entries: &'a [WorkspaceDocEntry],
    query: &str,
) -> (Vec<&'a WorkspaceDocEntry>, Vec<&'a WorkspaceDocEntry>) {
    let q = query.trim().to_ascii_lowercase();
    let mut docs = Vec::new();
    let mut runs = Vec::new();
    for e in entries {
        let hit = q.is_empty()
            || e.path.to_ascii_lowercase().contains(&q)
            || e.title.to_ascii_lowercase().contains(&q);
        if !hit {
            continue;
        }
        match e.section {
            WorkspaceSection::Docs => docs.push(e),
            WorkspaceSection::Runs => runs.push(e),
        }
    }
    (docs, runs)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MdHeading {
    pub id: String,
    pub level: u8,
    pub text: String,
}

/// Renders Markdown into safe, escaped HTML plus a flat list of headings for the right Outline.
pub fn render_markdown(md: &str) -> (String, Vec<MdHeading>) {
    let lines: Vec<&str> = md.lines().collect();
    let mut html = String::new();
    let mut headings = Vec::new();
    let mut i = 0usize;

    while i < lines.len() {
        let line = lines[i];
        let trimmed = line.trim();

        if trimmed.is_empty() {
            i += 1;
            continue;
        }

        // Fenced code block (```).
        if let Some(fence_rest) = trimmed.strip_prefix("```") {
            let lang = fence_rest.trim();
            i += 1;
            let mut code = String::new();
            while i < lines.len() && !lines[i].trim_start().starts_with("```") {
                if !code.is_empty() {
                    code.push('\n');
                }
                code.push_str(lines[i]);
                i += 1;
            }
            if i < lines.len() {
                i += 1;
            }
            if lang.is_empty() {
                html.push_str("<pre><code>");
            } else {
                html.push_str(&format!("<pre><code data-lang=\"{}\">", esc(lang)));
            }
            html.push_str(&esc(&code));
            html.push_str("</code></pre>");
            continue;
        }

        // Horizontal rule.
        if is_hr(trimmed) {
            html.push_str("<hr>");
            i += 1;
            continue;
        }

        // ATX headings (# .. ######).
        if let Some((level, title)) = parse_heading(trimmed) {
            let id = format!("md-h-{}", headings.len() + 1);
            headings.push(MdHeading {
                id: id.clone(),
                level: level.min(4),
                text: title.to_owned(),
            });
            html.push_str(&format!(
                "<h{level} id=\"{id}\">{}</h{level}>",
                render_inline(title)
            ));
            i += 1;
            continue;
        }

        // Blockquote.
        if trimmed.starts_with('>') {
            let mut quote_lines = Vec::new();
            while i < lines.len() && lines[i].trim().starts_with('>') {
                let content = lines[i].trim().strip_prefix('>').unwrap_or("").trim_start();
                quote_lines.push(content);
                i += 1;
            }
            html.push_str("<blockquote>");
            html.push_str(&render_inline(&quote_lines.join(" ")));
            html.push_str("</blockquote>");
            continue;
        }

        // Markdown table (header + separator row).
        if line.contains('|') && i + 1 < lines.len() && is_table_separator(lines[i + 1].trim()) {
            let headers = split_table_row(line);
            i += 2;
            html.push_str("<div class=\"md-table-wrap\"><table><thead><tr>");
            for cell in headers {
                html.push_str(&format!("<th>{}</th>", render_inline(cell)));
            }
            html.push_str("</tr></thead><tbody>");
            while i < lines.len() && lines[i].contains('|') && !lines[i].trim().is_empty() {
                html.push_str("<tr>");
                for cell in split_table_row(lines[i]) {
                    html.push_str(&format!("<td>{}</td>", render_inline(cell)));
                }
                html.push_str("</tr>");
                i += 1;
            }
            html.push_str("</tbody></table></div>");
            continue;
        }

        // Unordered list (`- ` or `* `).
        if is_ul_line(trimmed) {
            html.push_str("<ul>");
            while i < lines.len() && is_ul_line(lines[i].trim()) {
                let item = lines[i].trim()[2..].trim_start();
                if let Some(rest) = item.strip_prefix("[ ] ") {
                    html.push_str(&format!(
                        "<li class=\"task\"><span class=\"task-box\" aria-hidden=\"true\"></span>{}</li>",
                        render_inline(rest)
                    ));
                } else if let Some(rest) = item
                    .strip_prefix("[x] ")
                    .or_else(|| item.strip_prefix("[X] "))
                {
                    html.push_str(&format!(
                        "<li class=\"task done\"><span class=\"task-box checked\" aria-hidden=\"true\"></span>{}</li>",
                        render_inline(rest)
                    ));
                } else {
                    html.push_str(&format!("<li>{}</li>", render_inline(item)));
                }
                i += 1;
            }
            html.push_str("</ul>");
            continue;
        }

        // Ordered list (`1. `).
        if parse_ol_line(trimmed).is_some() {
            html.push_str("<ol>");
            while i < lines.len() {
                if let Some(item) = parse_ol_line(lines[i].trim()) {
                    html.push_str(&format!("<li>{}</li>", render_inline(item)));
                    i += 1;
                } else {
                    break;
                }
            }
            html.push_str("</ol>");
            continue;
        }

        // Paragraph (joins consecutive non-block lines).
        let mut para = Vec::new();
        while i < lines.len() {
            let t = lines[i].trim();
            if t.is_empty()
                || t.starts_with("```")
                || t.starts_with('>')
                || is_hr(t)
                || parse_heading(t).is_some()
                || is_ul_line(t)
                || parse_ol_line(t).is_some()
            {
                break;
            }
            para.push(t);
            i += 1;
        }
        if !para.is_empty() {
            html.push_str(&format!("<p>{}</p>", render_inline(&para.join(" "))));
        }
    }

    (html, headings)
}

fn is_hr(t: &str) -> bool {
    (t.len() >= 3 && t.bytes().all(|b| b == b'-')) || (t.len() >= 3 && t.bytes().all(|b| b == b'*'))
}

fn parse_heading(t: &str) -> Option<(u8, &str)> {
    let hashes = t.bytes().take_while(|&b| b == b'#').count();
    if !(1..=6).contains(&hashes) {
        return None;
    }
    let rest = t[hashes..].strip_prefix(' ')?;
    let title = rest.trim();
    (!title.is_empty()).then_some((hashes as u8, title))
}

fn is_ul_line(t: &str) -> bool {
    t.starts_with("- ") || t.starts_with("* ")
}

fn parse_ol_line(t: &str) -> Option<&str> {
    let digits = t.bytes().take_while(|b| b.is_ascii_digit()).count();
    if digits == 0 {
        return None;
    }
    t[digits..].strip_prefix(". ").map(str::trim_start)
}

fn is_table_separator(t: &str) -> bool {
    t.contains('-')
        && t.contains('|')
        && t.chars().all(|c| matches!(c, '|' | '-' | ':' | ' ' | '\t'))
}

fn split_table_row(line: &str) -> Vec<&str> {
    let trimmed = line.trim().trim_start_matches('|').trim_end_matches('|');
    trimmed.split('|').map(str::trim).collect()
}

/// Renders inline code, bold, italic, strikethrough, and safe links, escaping all raw HTML.
fn render_inline(s: &str) -> String {
    let mut out = String::new();
    let mut i = 0usize;
    let bytes = s.as_bytes();
    while i < bytes.len() {
        match bytes[i] {
            b'`' => {
                if let Some(end) = s[i + 1..].find('`') {
                    out.push_str("<code>");
                    out.push_str(&esc(&s[i + 1..i + 1 + end]));
                    out.push_str("</code>");
                    i += end + 2;
                    continue;
                }
            }
            b'[' => {
                if let Some(close_bracket) = s[i + 1..].find("](") {
                    let text_end = i + 1 + close_bracket;
                    if let Some(close_paren) = s[text_end + 2..].find(')') {
                        let label = &s[i + 1..text_end];
                        let target = s[text_end + 2..text_end + 2 + close_paren].trim();
                        if let Some(link_html) = safe_link_html(label, target) {
                            out.push_str(&link_html);
                            i = text_end + 2 + close_paren + 1;
                            continue;
                        }
                    }
                }
            }
            b'*' if s[i..].starts_with("**") => {
                if let Some(end) = s[i + 2..].find("**") {
                    out.push_str("<strong>");
                    out.push_str(&render_inline(&s[i + 2..i + 2 + end]));
                    out.push_str("</strong>");
                    i += end + 4;
                    continue;
                }
            }
            b'*' => {
                if let Some(end) = s[i + 1..].find('*') {
                    if end > 0 {
                        out.push_str("<em>");
                        out.push_str(&render_inline(&s[i + 1..i + 1 + end]));
                        out.push_str("</em>");
                        i += end + 2;
                        continue;
                    }
                }
            }
            b'~' if s[i..].starts_with("~~") => {
                if let Some(end) = s[i + 2..].find("~~") {
                    out.push_str("<del>");
                    out.push_str(&render_inline(&s[i + 2..i + 2 + end]));
                    out.push_str("</del>");
                    i += end + 4;
                    continue;
                }
            }
            _ => {}
        }
        let ch = s[i..].chars().next().expect("valid utf8 boundary");
        let mut buf = [0u8; 4];
        out.push_str(&esc(ch.encode_utf8(&mut buf)));
        i += ch.len_utf8();
    }
    out
}

fn safe_link_html(label: &str, target: &str) -> Option<String> {
    let clean_label = esc(label);
    if repo_path::parse(target).is_ok() {
        return Some(format!(
            "<button type=\"button\" class=\"ws-inline-link\" data-ws-doc=\"{}\">{clean_label}</button>",
            esc(target)
        ));
    }
    if (target.starts_with("https://") || target.starts_with("http://"))
        && !target.chars().any(|c| c.is_control() || c.is_whitespace())
    {
        return Some(format!(
            "<a href=\"{}\" target=\"_blank\" rel=\"noopener noreferrer\">{clean_label}</a>",
            esc(target)
        ));
    }
    let lower = target.to_ascii_lowercase();
    if lower.starts_with("javascript:")
        || lower.starts_with("data:")
        || lower.starts_with("vbscript:")
    {
        return Some(clean_label);
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn parses_workspace_docs_and_filters_by_section() {
        let raw = json!({
            "entries": [
                {"section": "docs", "path": "docs/product-definition.md", "title": "Product Definition", "size": 1200, "mtimeMs": 1},
                {"section": "runs", "path": ".cboard/runs/egm_lite_318.md", "title": "EGM Lite 318", "size": 400, "mtimeMs": 2}
            ],
            "truncated": false
        });
        let (entries, truncated) = parse_workspace_docs(&raw);
        assert!(!truncated);
        assert_eq!(entries.len(), 2);
        assert_eq!(display_rel_path(&entries[0]), "product-definition.md");
        assert_eq!(display_rel_path(&entries[1]), "egm_lite_318.md");
        let (docs, runs) = filter_entries(&entries, "product");
        assert_eq!(docs.len(), 1);
        assert!(runs.is_empty());
    }

    #[test]
    fn classifies_workspace_errors() {
        assert_eq!(
            classify_workspace_error(
                "409 {\"error\":{\"code\":\"WORKSPACE_UNBOUND\",\"message\":\"unbound\"}}"
            ),
            WorkspaceDocsState::Unbound
        );
        assert_eq!(
            classify_workspace_error(
                "409 {\"error\":{\"code\":\"WORKSPACE_MISSING\",\"message\":\"missing\"}}"
            ),
            WorkspaceDocsState::MissingRoot
        );
        assert!(matches!(
            classify_workspace_error("500 {\"error\":{\"message\":\"Boom\"}}"),
            WorkspaceDocsState::Error(msg) if msg == "Boom"
        ));
    }

    #[test]
    fn markdown_renders_structure_and_blocks_xss() {
        let md = "# Title\n\n## Details\n\nParagraph with **bold**, `code`, [doc](docs/product-definition.md), [bad](javascript:alert(1)) and <script>x</script>.\n\n- [x] Done\n- [ ] Todo\n\n| A | B |\n|---|---|\n| 1 | 2 |\n";
        let (html, headings) = render_markdown(md);
        assert_eq!(headings.len(), 2);
        assert_eq!(headings[0].id, "md-h-1");
        assert_eq!(headings[1].level, 2);
        assert!(html.contains("<strong>bold</strong>"));
        assert!(html.contains("<code>code</code>"));
        assert!(html.contains("data-ws-doc=\"docs/product-definition.md\""));
        assert!(!html.contains("javascript:"));
        assert!(!html.contains("<script>"));
        assert!(html.contains("&lt;script&gt;x&lt;/script&gt;"));
        assert!(html.contains("<table>"));
    }
}
