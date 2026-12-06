//! Markdown serialiser for document pages (ADR 0002): one function behind render_view and export.

use super::documents::{cite_matches, is_uuid_shape};
use std::collections::HashMap;

pub struct MarkdownCitation {
    pub title: String,
    pub sources: Vec<String>,
}

pub struct MarkdownPage<'a> {
    pub title: &'a str,
    pub body: &'a str,
    /// Heading level of the page title: 1 for a lone page, 2 for a page in a document, 3 for a subpage.
    pub level: usize,
}

fn one_line(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Push body headings below the page title; fenced code is left alone.
fn shift_headings(body: &str, by: usize) -> String {
    if by == 0 {
        return body.to_owned();
    }
    let mut fenced = false;
    body.split('\n')
        .map(|line| {
            let t = line.trim_start();
            if t.starts_with("```") || t.starts_with("~~~") {
                fenced = !fenced;
            }
            if fenced {
                return line.to_owned();
            }
            let hashes = line.bytes().take_while(|c| *c == b'#').count();
            if (1..=6).contains(&hashes) && line[hashes..].starts_with(char::is_whitespace) {
                return format!("{}{}", "#".repeat((hashes + by).min(6)), &line[hashes..]);
            }
            line.to_owned()
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// Pages and their citations as Markdown: `[[cite:id]]` becomes `[^n]` (numbered by first
/// appearance) and a footnote list closes the text. `citations` is keyed by lower-case node id.
pub fn serialise_document(
    title: Option<&str>,
    pages: &[MarkdownPage<'_>],
    citations: &HashMap<String, MarkdownCitation>,
) -> String {
    let mut numbers: Vec<String> = Vec::new();
    let mut body = |text: &str| -> String {
        let mut out = String::new();
        let mut at = 0;
        for (s, e, token) in cite_matches(text) {
            out.push_str(&text[at..s]);
            at = e;
            if is_uuid_shape(token) {
                let id = token.to_ascii_lowercase();
                let n = match numbers.iter().position(|x| *x == id) {
                    Some(i) => i + 1,
                    None => {
                        numbers.push(id);
                        numbers.len()
                    }
                };
                out.push_str(&format!("[^{n}]"));
            }
        }
        out.push_str(&text[at..]);
        out
    };
    let mut parts: Vec<String> = Vec::new();
    if let Some(t) = title.filter(|t| !t.is_empty()) {
        parts.push(format!("# {}", one_line(t)));
    }
    for page in pages {
        parts.push(format!(
            "{} {}",
            "#".repeat(page.level),
            one_line(page.title)
        ));
        parts.push(
            body(&shift_headings(page.body, page.level - 1))
                .trim()
                .to_owned(),
        );
    }
    let notes: Vec<String> = numbers
        .iter()
        .enumerate()
        .map(|(i, id)| {
            let c = citations.get(id);
            let sources = match c {
                Some(c) if !c.sources.is_empty() => format!(
                    " Sources: {}",
                    c.sources
                        .iter()
                        .map(|s| one_line(s))
                        .collect::<Vec<_>>()
                        .join("; ")
                ),
                _ => String::new(),
            };
            format!(
                "[^{}]: {}.{}",
                i + 1,
                one_line(c.map_or("Unavailable node", |c| c.title.as_str())),
                sources
            )
        })
        .collect();
    if !notes.is_empty() {
        parts.push(notes.join("\n"));
    }
    parts.retain(|p| !p.is_empty());
    parts.join("\n\n") + "\n"
}

#[cfg(test)]
mod tests {
    use super::*;

    const A: &str = "0190f3c0-a1b2-7cc0-a1b2-c3d4e5f60718";

    #[test]
    fn numbers_citations_and_shifts_headings() {
        let mut c = HashMap::new();
        c.insert(
            A.to_owned(),
            MarkdownCitation {
                title: "Cited  node".into(),
                sources: vec!["a.rs:1-2 @ abc".into()],
            },
        );
        let body = format!("## Sub\n\nFact [[cite:{A}]] and again [[cite:{A}]] [[cite:bad]].");
        let md = serialise_document(
            Some("Doc"),
            &[MarkdownPage {
                title: "Page",
                body: &body,
                level: 2,
            }],
            &c,
        );
        assert_eq!(
            md,
            "# Doc\n\n## Page\n\n### Sub\n\nFact [^1] and again [^1] .\n\n[^1]: Cited node. Sources: a.rs:1-2 @ abc\n"
        );
    }
}
