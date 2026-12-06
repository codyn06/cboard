//! Pure rules for `document_page` nodes (ADR 0002, docs/agents/document-convention.md).

use serde_json::{Map, Value};

pub const CORE_DOCUMENTS: &[&str] = &["prd", "research", "plan", "handoff"];
/// At most this many top-level pages per document and subpages per page (warning, not rejection).
pub const MAX_PAGES: usize = 8;

const OPEN: &str = "[[cite:";

/// `8-4-4-4-4-12` hex, any case, any version (the JS `UUID` regexes).
pub fn is_uuid_shape(s: &str) -> bool {
    let b = s.as_bytes();
    b.len() == 36
        && b.iter().enumerate().all(|(i, c)| match i {
            8 | 13 | 18 | 23 => *c == b'-',
            _ => c.is_ascii_hexdigit(),
        })
}

/// Every `[[cite:TOKEN]]` in `body` (TOKEN holds no `]` or whitespace), as (start, end, token).
pub fn cite_matches(body: &str) -> Vec<(usize, usize, &str)> {
    let mut out = Vec::new();
    let mut at = 0;
    while let Some(p) = body[at..].find(OPEN) {
        let start = at + p;
        let tok_start = start + OPEN.len();
        let rest = &body[tok_start..];
        let tok_len = rest
            .char_indices()
            .find(|(_, c)| *c == ']' || c.is_whitespace())
            .map_or(rest.len(), |(i, _)| i);
        if rest[tok_len..].starts_with("]]") {
            let end = tok_start + tok_len + 2;
            out.push((start, end, &body[tok_start..tok_start + tok_len]));
            at = end;
        } else {
            at = start + 1;
        }
    }
    out
}

/// Citations in a page body: `[[cite:<node-uuid>]]`. Ids come back lower-cased, de-duplicated, in
/// order of first use; `malformed` lists tokens that are not UUIDs.
pub fn parse_citations(body: &str) -> (Vec<String>, Vec<String>) {
    let mut ids: Vec<String> = Vec::new();
    let mut malformed = Vec::new();
    for (_, _, token) in cite_matches(body) {
        if !is_uuid_shape(token) {
            malformed.push(token.to_owned());
        } else {
            let l = token.to_ascii_lowercase();
            if !ids.contains(&l) {
                ids.push(l);
            }
        }
    }
    (ids, malformed)
}

fn starts_block(text: &str) -> bool {
    let b = text.as_bytes();
    let hashes = b.iter().take_while(|c| **c == b'#').count();
    if (1..=6).contains(&hashes) && text[hashes..].starts_with(char::is_whitespace) {
        return true;
    }
    if matches!(b.first(), Some(b'-' | b'*' | b'+')) && text[1..].starts_with(char::is_whitespace) {
        return true;
    }
    let digits = b.iter().take_while(|c| c.is_ascii_digit()).count();
    if digits > 0
        && matches!(b.get(digits), Some(b'.' | b')'))
        && text[digits + 1..].starts_with(char::is_whitespace)
    {
        return true;
    }
    matches!(b.first(), Some(b'|' | b'>'))
}

/// Plain prose paragraphs (blank-line separated) with no citation, as (1-based paragraph number,
/// first 60 characters). Headings, lists, tables, block quotes and fenced code are skipped.
pub fn uncited_paragraphs(body: &str) -> Vec<(usize, String)> {
    let mut out = Vec::new();
    let mut fenced = false;
    let mut current: Vec<&str> = Vec::new();
    let mut index = 0;
    let mut flush = |current: &mut Vec<&str>| {
        let text = current.join(" ");
        let text = text.trim();
        let empty = text.is_empty();
        let owned = text.to_owned();
        current.clear();
        if empty {
            return;
        }
        index += 1;
        if starts_block(&owned) {
            return;
        }
        if cite_matches(&owned).is_empty() {
            out.push((index, owned.chars().take(60).collect()));
        }
    };
    for line in body.split('\n') {
        let line = line.strip_suffix('\r').unwrap_or(line);
        let t = line.trim_start();
        if t.starts_with("```") || t.starts_with("~~~") {
            if !fenced {
                flush(&mut current);
            }
            fenced = !fenced;
            continue;
        }
        if fenced {
            continue;
        }
        if line.trim().is_empty() {
            flush(&mut current);
        } else {
            current.push(line.trim());
        }
    }
    flush(&mut current);
    out
}

fn is_slug(s: &str) -> bool {
    !s.is_empty()
        && s.bytes()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == b'-')
}

/// JS `Number.isInteger` over a JSON value.
pub fn is_integer(v: &Value) -> bool {
    match v {
        Value::Number(n) => {
            n.is_i64() || n.is_u64() || n.as_f64().is_some_and(|f| f.fract() == 0.0)
        }
        _ => false,
    }
}

/// Property problems for a page, as messages (empty when valid).
pub fn document_page_problems(properties: &Map<String, Value>) -> Vec<String> {
    let mut problems = Vec::new();
    let document = properties.get("document");
    let title = properties.get("documentTitle");
    let non_empty = |v: Option<&Value>| {
        v.and_then(Value::as_str)
            .is_some_and(|s| !s.trim().is_empty())
    };
    match document.and_then(Value::as_str) {
        Some(d) if is_slug(d) => {
            if !CORE_DOCUMENTS.contains(&d) && !non_empty(title) {
                problems.push(
                    "properties.documentTitle is required unless document is prd, research, plan or handoff."
                        .to_owned(),
                );
            }
        }
        _ => problems.push("properties.document must be a slug matching [a-z0-9-]+.".to_owned()),
    }
    if title.is_some() && !non_empty(title) {
        problems.push("properties.documentTitle must be a non-empty string.".to_owned());
    }
    if !properties.get("order").is_some_and(is_integer) {
        problems.push("properties.order must be an integer.".to_owned());
    }
    if properties.get("overview").is_some_and(|v| !v.is_boolean()) {
        problems.push("properties.overview must be a boolean.".to_owned());
    }
    problems
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const A: &str = "0190f3c0-a1b2-7cc0-a1b2-c3d4e5f60718";

    #[test]
    fn citations_dedupe_lowercase_and_flag_malformed() {
        let body = format!(
            "x [[cite:{}]] y [[cite:{A}]] z [[cite:nope]] [[cite:]] [[cite:a b]]",
            A.to_uppercase()
        );
        let (ids, bad) = parse_citations(&body);
        assert_eq!(ids, vec![A.to_owned()]);
        assert_eq!(bad, vec!["nope".to_owned(), String::new()]);
    }

    #[test]
    fn uncited_skips_blocks_and_fences() {
        let body = format!(
            "# Title\n\nPlain fact here.\n\n- list item\n\n```\ncode\n```\n\nCited [[cite:{A}]].\n\nSecond plain\nspanning lines.\n"
        );
        let u = uncited_paragraphs(&body);
        assert_eq!(u.len(), 2);
        assert_eq!(u[0].1, "Plain fact here.");
        assert_eq!(u[1].1, "Second plain spanning lines.");
        assert_eq!(u[1].0, 5);
    }

    #[test]
    fn page_problems() {
        let ok = json!({"document": "prd", "order": 1})
            .as_object()
            .unwrap()
            .clone();
        assert!(document_page_problems(&ok).is_empty());
        let bad = json!({"document": "My Doc", "order": 1.5, "overview": "y"})
            .as_object()
            .unwrap()
            .clone();
        assert_eq!(document_page_problems(&bad).len(), 3);
        let custom = json!({"document": "arch", "order": 2})
            .as_object()
            .unwrap()
            .clone();
        assert_eq!(document_page_problems(&custom).len(), 1);
    }
}
