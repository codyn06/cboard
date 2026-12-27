//! Writes a typed document out as a file. Pure: blocks in, text or bytes out.

use crate::notes::{list_markers, text_of, web_href, Block, ListMarker, Page};
use cboard_core::scene::{parse_links, valid_hex_color};
use serde_json::{Map, Value};

mod docx;
mod markdown;
#[cfg(test)]
mod tests;

pub use docx::to_docx;
pub use markdown::to_markdown;

/// Names what a `[[cite:…]]` or `[[wikilink:…]]` token points at.
pub type Label<'a> = &'a dyn Fn(&str) -> String;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExportFormat {
    Docx,
    Markdown,
}

impl ExportFormat {
    pub const ALL: [ExportFormat; 2] = [ExportFormat::Docx, ExportFormat::Markdown];

    pub fn extension(self) -> &'static str {
        match self {
            Self::Docx => "docx",
            Self::Markdown => "md",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Docx => "Word (.docx)",
            Self::Markdown => "Markdown (.md)",
        }
    }
}

/// The bytes of the file for `pages` in `format`.
pub fn export_document(
    format: ExportFormat,
    pages: &[Page],
    label: Label,
) -> Result<Vec<u8>, String> {
    match format {
        ExportFormat::Docx => to_docx(pages, label),
        ExportFormat::Markdown => Ok(to_markdown(pages, label).into_bytes()),
    }
}

/// Room left under the 255 bytes a file name may take, for the extension and a "(1)".
const MAX_STEM_BYTES: usize = 200;

/// A file name for a document titled `title` that Windows, macOS and Linux all accept.
pub fn file_name(title: &str, extension: &str) -> String {
    let spaced: String = title
        .chars()
        // Direction overrides can make a name read as another type of file.
        .filter(|c| !matches!(c, '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}'))
        .map(|c| match c {
            '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|' => ' ',
            c if c.is_control() => ' ',
            c => c,
        })
        .collect();
    let joined = spaced.split_whitespace().collect::<Vec<_>>().join(" ");
    let edge = |c: char| c == '.' || c == ' ';
    let trimmed = joined.trim_matches(edge);
    let mut end = trimmed.len().min(MAX_STEM_BYTES);
    while !trimmed.is_char_boundary(end) {
        end -= 1;
    }
    let mut stem = trimmed[..end].trim_end_matches(edge).to_owned();
    if stem.is_empty() {
        stem = "Untitled document".into();
    }
    // Windows keeps device names for itself, with any extension.
    let device_end = stem.find('.').unwrap_or(stem.len());
    let device = stem[..device_end].trim_end().to_ascii_uppercase();
    let numbered = ["COM", "LPT"].iter().any(|port| {
        device.strip_prefix(port).is_some_and(|n| {
            n.chars().count() == 1 && n.chars().all(|c| c.is_ascii_digit() || "¹²³".contains(c))
        })
    });
    if numbered || ["CON", "PRN", "AUX", "NUL", "CONIN$", "CONOUT$"].contains(&device.as_str()) {
        stem.insert(device_end, '_');
    }
    format!("{stem}.{extension}")
}

/// The type of a picture's file, by its first bytes.
fn mime(data: &[u8]) -> Option<&'static str> {
    Some(match data {
        [0x89, b'P', b'N', b'G', ..] => "image/png",
        [0xff, 0xd8, 0xff, ..] => "image/jpeg",
        [b'R', b'I', b'F', b'F', _, _, _, _, b'W', b'E', b'B', b'P', ..] => "image/webp",
        _ => return None,
    })
}

/// Every block of the document in order, with what leads it.
fn blocks(pages: &[Page]) -> impl Iterator<Item = (&Block, ListMarker)> {
    pages
        .iter()
        .flat_map(|p| p.blocks.iter().zip(list_markers(&p.blocks)))
}

#[derive(Debug, Clone, Default, PartialEq)]
struct Style {
    bold: bool,
    italic: bool,
    underline: bool,
    strike: bool,
    code: bool,
    color: Option<String>,
    highlight: Option<String>,
    href: Option<String>,
}

impl Style {
    fn of(marks: &Map<String, Value>) -> Self {
        let on = |k: &str| marks.contains_key(k);
        let hex = |k: &str| {
            marks
                .get(k)
                .and_then(Value::as_str)
                .filter(|v| valid_hex_color(v))
                .map(str::to_owned)
        };
        Self {
            bold: on("bold"),
            italic: on("italic"),
            underline: on("underline"),
            strike: on("strike"),
            code: on("code"),
            color: hex("color"),
            highlight: hex("highlight"),
            href: marks.get("link").and_then(web_href).map(str::to_owned),
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
struct Run {
    text: String,
    style: Style,
}

/// Adds `text`, joined to the last run when both look the same.
fn push_run(runs: &mut Vec<Run>, text: &str, style: &Style) {
    // Control characters are not allowed in XML and mean nothing in a text file.
    let text: String = text
        .chars()
        .filter(|&c| {
            matches!(c, '\n' | '\t') || !(c.is_control() || matches!(c, '\u{fffe}' | '\u{ffff}'))
        })
        .collect();
    if text.is_empty() {
        return;
    }
    match runs.last_mut() {
        Some(last) if last.style == *style => last.text.push_str(&text),
        _ => runs.push(Run {
            text,
            style: style.clone(),
        }),
    }
}

/// The styled runs of a block, each link token replaced by the title of what it points at.
fn runs(block: &Block, label: Label) -> Vec<Run> {
    let full = text_of(&block.spans);
    let links = parse_links(&full);
    let mut links = links.iter().peekable();
    let mut out = Vec::new();
    // Bytes of `full`: where the span starts, and how far is written (a token may cross spans).
    let (mut at, mut done) = (0, 0);
    for span in &block.spans {
        let style = Style::of(&span.marks);
        let end = at + span.text.len();
        let mut from = done.max(at);
        while from < end {
            match links.peek() {
                Some(link) if link.start < end => {
                    push_run(&mut out, &full[from..link.start], &style);
                    let name = label(&link.target);
                    let name = if name.is_empty() { &link.target } else { &name };
                    push_run(&mut out, &name.replace('\n', " "), &style);
                    from = link.end;
                    links.next();
                }
                _ => {
                    push_run(&mut out, &full[from..end], &style);
                    from = end;
                }
            }
        }
        done = from;
        at = end;
    }
    out
}

/// A link address with the characters in `unsafe_chars` percent-encoded.
fn encode_url(url: &str, unsafe_chars: &str) -> String {
    let mut out = String::with_capacity(url.len());
    for c in url.chars() {
        if c.is_ascii() && (c.is_ascii_control() || unsafe_chars.contains(c)) {
            out.push_str(&format!("%{:02X}", c as u32));
        } else {
            out.push(c);
        }
    }
    out
}
