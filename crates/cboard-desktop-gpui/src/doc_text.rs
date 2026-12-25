//! Pure helpers of typed documents: inline marks, `[[cite:…]]` chips and the `[[` picker's
//! candidates. No GPUI and no I/O; the view turns these into elements and the ops it writes.

use crate::notebooks_model::doc_edit_ops;
use cboard_core::{
    notes::Span,
    scene::{parse_links, valid_hex_color, LinkKind},
};
use cboard_notes::notes::{self, Block};
use serde_json::{json, Map, Value};
use std::ops::Range;

/// The inline marks the format bar and the keyboard offer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mark {
    Bold,
    Italic,
    Underline,
    Strike,
    Code,
    Link,
}

impl Mark {
    pub const ALL: [Mark; 6] = [
        Mark::Bold,
        Mark::Italic,
        Mark::Underline,
        Mark::Strike,
        Mark::Code,
        Mark::Link,
    ];

    /// The scene mark key (one of `cboard_core::scene::TEXT_MARKS`).
    pub fn key(self) -> &'static str {
        match self {
            Mark::Bold => "bold",
            Mark::Italic => "italic",
            Mark::Underline => "underline",
            Mark::Strike => "strike",
            Mark::Code => "code",
            Mark::Link => "link",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Mark::Bold => "B",
            Mark::Italic => "I",
            Mark::Underline => "U",
            Mark::Strike => "S",
            Mark::Code => "</>",
            Mark::Link => "Link",
        }
    }

    pub fn hint(self) -> &'static str {
        match self {
            Mark::Bold => "Bold (Ctrl+B)",
            Mark::Italic => "Italic (Ctrl+I)",
            Mark::Underline => "Underline (Ctrl+U)",
            Mark::Strike => "Strikethrough",
            Mark::Code => "Inline code (Ctrl+E)",
            Mark::Link => "Link (Ctrl+K)",
        }
    }
}

/// UTF-8 byte offset to a count of Unicode scalars (the unit of scene ops), clamped to the text.
pub fn byte_to_char(text: &str, byte: usize) -> usize {
    let byte = byte.min(text.len());
    (0..=byte)
        .rev()
        .find(|&i| text.is_char_boundary(i))
        .map_or(0, |i| text[..i].chars().count())
}

/// The line and the UTF-16 column of the caret after `chars` scalars (the position the text input
/// takes), clamped to the text.
pub fn line_col_utf16(text: &str, chars: usize) -> (u32, u32) {
    let head = &text[..char_to_byte(text, chars)];
    let line = head.matches('\n').count();
    let col = head
        .rsplit('\n')
        .next()
        .map_or(0, |l| l.chars().map(char::len_utf16).sum::<usize>());
    (line as u32, col as u32)
}

/// A count of scalars to the UTF-8 byte offset it starts at, clamped to the text.
pub fn char_to_byte(text: &str, chars: usize) -> usize {
    text.char_indices()
        .nth(chars)
        .map_or(text.len(), |(i, _)| i)
}

/// The spans of a block once its text becomes `new_text`: the one edit between them, so the marks
/// of untouched text stay and typed text takes the marks of the character before it (as on the
/// server). Emptied text has no spans.
pub fn spans_after_text(spans: &[Span], new_text: &str) -> Vec<Span> {
    if new_text.is_empty() {
        return Vec::new();
    }
    match notes::diff_edit(&notes::text_of(spans), new_text) {
        Some((pos, delete, insert)) => notes::apply_edit(spans, pos, delete, &insert),
        None => spans.to_vec(),
    }
}

/// The marks the selection (bytes of `text`) carries: all of it, or, for a caret, the character
/// before it.
pub fn active_marks(spans: &[Span], text: &str, sel: Range<usize>) -> Vec<Mark> {
    let (s, e) = (byte_to_char(text, sel.start), byte_to_char(text, sel.end));
    let (s, e) = if s == e {
        (s.saturating_sub(1), s)
    } else {
        (s, e)
    };
    Mark::ALL
        .into_iter()
        .filter(|m| e > s && notes::has_mark(spans, s, e, m.key()))
        .collect()
}

/// Only web and mail links are kept, as when a block is drawn on /next.
pub fn safe_href(href: &str) -> bool {
    let lower = href.trim().to_ascii_lowercase();
    lower.starts_with("https://") || lower.starts_with("http://") || lower.starts_with("mailto:")
}

/// What a typed address becomes: a web or mail link as typed, or `https://` added to a bare host.
pub fn normalize_link(input: &str) -> Option<String> {
    let s = input.trim();
    if s.is_empty() || s.chars().any(char::is_whitespace) {
        return None;
    }
    if safe_href(s) {
        return Some(s.to_owned());
    }
    (s.contains('.') && !s.contains(':') && !s.starts_with('.') && !s.ends_with('.'))
        .then(|| format!("https://{s}"))
}

/// The ops that toggle `mark` over the selection (bytes of `text`, the field's content), sent
/// with the pending text edit so the positions refer to the new text. `None` for a caret, and for
/// a link without an address when one is needed. `href` is used only to add a link: a selection
/// that is all linked loses it.
pub fn mark_ops(
    block: &Block,
    text: &str,
    sel: Range<usize>,
    mark: Mark,
    href: Option<&str>,
) -> Option<Vec<Value>> {
    let (s, e) = (byte_to_char(text, sel.start), byte_to_char(text, sel.end));
    if s >= e {
        return None;
    }
    let spans = spans_after_text(&block.spans, text);
    let value = match (mark, href) {
        (Mark::Link, Some(h)) => json!(h),
        (Mark::Link, None) if !notes::has_mark(&spans, s, e, "link") => return None,
        _ => json!(true),
    };
    let mut ops = doc_edit_ops(block, text);
    ops.extend(
        notes::toggle_mark_ops(&block.id, &spans, s, e, mark.key(), value)
            .iter()
            .filter_map(|op| serde_json::to_value(op).ok()),
    );
    Some(ops)
}

/// The two colour marks: text colour and the background behind it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ColorMark {
    Text,
    Highlight,
}

impl ColorMark {
    pub fn key(self) -> &'static str {
        match self {
            ColorMark::Text => "color",
            ColorMark::Highlight => "highlight",
        }
    }

    pub fn swatches(self) -> &'static [&'static str] {
        match self {
            ColorMark::Text => &TEXT_COLORS,
            ColorMark::Highlight => &HIGHLIGHT_COLORS,
        }
    }
}

pub const TEXT_COLORS: [&str; 10] = [
    "#111827", "#6b7280", "#dc2626", "#ea580c", "#ca8a04", "#16a34a", "#0d9488", "#2563eb",
    "#7c3aed", "#db2777",
];

pub const HIGHLIGHT_COLORS: [&str; 10] = [
    "#fef08a", "#fde68a", "#fed7aa", "#fecaca", "#fbcfe8", "#e9d5ff", "#bfdbfe", "#a5f3fc",
    "#bbf7d0", "#e5e7eb",
];

/// Sets `key` to `value` over the selection, or clears it for `None`, together with any text
/// typed since the last write. `None` for a caret.
pub fn set_mark_value_ops(
    block: &Block,
    text: &str,
    sel: Range<usize>,
    key: &str,
    value: Option<&str>,
) -> Option<Vec<Value>> {
    let (s, e) = (byte_to_char(text, sel.start), byte_to_char(text, sel.end));
    if s >= e {
        return None;
    }
    let mut ops = doc_edit_ops(block, text);
    ops.push(json!({
        "op": "mark", "node": block.id, "start": s, "end": e, "key": key,
        "value": value.map_or(Value::Null, |v| json!(v)),
    }));
    Some(ops)
}

/// The marks that Clear formatting removes: every inline mark but `cite`, which is the chip a
/// token draws, not a style.
const CLEARED_MARKS: [&str; 8] = [
    "bold",
    "italic",
    "underline",
    "strike",
    "code",
    "link",
    "color",
    "highlight",
];

/// The ops that strip every style mark from the selection (only the marks it carries), with the
/// pending text edit. Empty for a caret or an unstyled selection.
pub fn clear_marks_ops(block: &Block, text: &str, sel: Range<usize>) -> Vec<Value> {
    let (s, e) = (byte_to_char(text, sel.start), byte_to_char(text, sel.end));
    let mut ops = doc_edit_ops(block, text);
    if s >= e {
        return ops;
    }
    let spans = spans_after_text(&block.spans, text);
    for key in CLEARED_MARKS {
        if any_mark(&spans, s, e, key) {
            ops.push(json!({
                "op": "mark", "node": block.id, "start": s, "end": e, "key": key,
                "value": Value::Null,
            }));
        }
    }
    ops
}

/// Whether any character in `start..end` carries `key`.
pub fn any_mark(spans: &[Span], start: usize, end: usize, key: &str) -> bool {
    let mut pos = 0;
    spans.iter().any(|s| {
        let n = s.text.chars().count();
        let hit = pos < end && pos + n > start && s.marks.contains_key(key);
        pos += n;
        hit
    })
}

/// The value of mark `key` when all of the selection (or, for a caret, the character before it)
/// carries the same one.
pub fn uniform_mark_value(
    spans: &[Span],
    text: &str,
    sel: Range<usize>,
    key: &str,
) -> Option<String> {
    let (s, e) = (byte_to_char(text, sel.start), byte_to_char(text, sel.end));
    let (s, e) = if s == e {
        (s.saturating_sub(1), s)
    } else {
        (s, e)
    };
    let mut pos = 0;
    let mut found: Option<Option<String>> = None;
    for span in spans {
        let n = span.text.chars().count();
        if pos < e && pos + n > s {
            let v = span
                .marks
                .get(key)
                .and_then(Value::as_str)
                .map(str::to_owned);
            match &found {
                None => found = Some(v),
                Some(prev) if *prev != v => return None,
                _ => {}
            }
        }
        pos += n;
    }
    found.flatten()
}

/// A rich-text delta (`[{"insert", "attributes"}]`) of spans, as the server reads them back.
pub fn spans_to_delta(spans: &[Span]) -> Value {
    Value::Array(
        spans
            .iter()
            .filter(|s| !s.text.is_empty())
            .map(|s| {
                let mut d = Map::new();
                d.insert("insert".into(), json!(s.text));
                if !s.marks.is_empty() {
                    d.insert("attributes".into(), Value::Object(s.marks.clone()));
                }
                Value::Object(d)
            })
            .collect(),
    )
}

// ---- Drawing a block ----------------------------------------------------------------------

/// How one run of a block is drawn.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RunStyle {
    pub bold: bool,
    pub italic: bool,
    pub underline: bool,
    pub strike: bool,
    pub code: bool,
    /// A web or mail address (a link with any other value is drawn plain).
    pub href: Option<String>,
    /// Text and highlight colours, `#rrggbb` (anything else is drawn plain).
    pub color: Option<String>,
    pub highlight: Option<String>,
}

impl RunStyle {
    fn of(marks: &Map<String, Value>) -> Self {
        let on = |k: &str| marks.contains_key(k);
        Self {
            bold: on("bold"),
            italic: on("italic"),
            underline: on("underline"),
            strike: on("strike"),
            code: on("code"),
            href: marks
                .get("link")
                .and_then(Value::as_str)
                .filter(|h| safe_href(h))
                .map(str::to_owned),
            color: hex_mark(marks, "color"),
            highlight: hex_mark(marks, "highlight"),
        }
    }

    pub fn is_plain(&self) -> bool {
        *self == Self::default()
    }
}

fn hex_mark(marks: &Map<String, Value>, key: &str) -> Option<String> {
    marks
        .get(key)
        .and_then(Value::as_str)
        .filter(|v| valid_hex_color(v))
        .map(str::to_owned)
}

/// A `[[cite:…]]` or `[[wikilink:…]]` token drawn as one chip.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Chip {
    /// Where the chip's label sits in the drawn text (bytes).
    pub range: Range<usize>,
    pub target: String,
    pub cite: bool,
}

/// One stretch of the drawn text and the stretch of the block's text it stands for.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Piece {
    shown: Range<usize>,
    /// Scalars of the block's text.
    source: Range<usize>,
    /// A chip: the whole token, whatever part of the label is hit.
    atomic: bool,
}

/// A block's spans as drawn text: tokens replaced by their labels, with the style of each run.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Rendered {
    pub text: String,
    pub runs: Vec<(Range<usize>, RunStyle)>,
    pub chips: Vec<Chip>,
    pieces: Vec<Piece>,
}

impl Rendered {
    /// Whether anything is drawn other than plain text (marks, links or chips).
    pub fn is_rich(&self) -> bool {
        !self.chips.is_empty() || self.runs.iter().any(|(_, s)| !s.is_plain())
    }

    /// The scalar of the block's text under byte `at` of the drawn text: the nearer edge of a chip.
    pub fn source_char_at(&self, at: usize) -> usize {
        for p in &self.pieces {
            if at < p.shown.end || (at == p.shown.end && p.shown.end == self.text.len()) {
                if p.atomic {
                    let mid = (p.shown.start + p.shown.end) / 2;
                    return if at <= mid {
                        p.source.start
                    } else {
                        p.source.end
                    };
                }
                let head = self
                    .text
                    .get(p.shown.start..at.max(p.shown.start))
                    .unwrap_or("");
                return (p.source.start + head.chars().count()).min(p.source.end);
            }
        }
        self.pieces.last().map_or(0, |p| p.source.end)
    }

    /// The byte of the drawn text that stands for scalar `chars` of the block's text: the inverse of
    /// [source_char_at]. A chip is one stop, so a scalar inside its token lands on its near edge.
    pub fn shown_at_source_char(&self, chars: usize) -> usize {
        for p in &self.pieces {
            if chars < p.source.end || (chars == p.source.end && p.source.end >= self.source_len())
            {
                if p.atomic {
                    let mid = (p.source.start + p.source.end) / 2;
                    return if chars <= mid {
                        p.shown.start
                    } else {
                        p.shown.end
                    };
                }
                let head: usize = self
                    .text
                    .get(p.shown.start..)
                    .unwrap_or("")
                    .chars()
                    .take(chars.saturating_sub(p.source.start))
                    .map(char::len_utf8)
                    .sum();
                return (p.shown.start + head).min(p.shown.end);
            }
        }
        self.text.len()
    }

    /// How many scalars the block's text has.
    pub fn source_len(&self) -> usize {
        self.pieces.last().map_or(0, |p| p.source.end)
    }

    pub fn chip_at(&self, at: usize) -> Option<&Chip> {
        self.chips.iter().find(|c| c.range.contains(&at))
    }

    /// The address of the link under byte `at`.
    pub fn href_at(&self, at: usize) -> Option<&str> {
        self.runs
            .iter()
            .find(|(r, _)| r.contains(&at))
            .and_then(|(_, s)| s.href.as_deref())
    }
}

/// Draws `spans`; `label` names a token's target.
pub fn render_spans(spans: &[Span], label: &dyn Fn(&str) -> String) -> Rendered {
    let full = notes::text_of(spans);
    let links = parse_links(&full);
    let mut out = Rendered::default();
    let (mut at, mut chars) = (0usize, 0usize);
    let (mut link_ix, mut skip_to) = (0, 0);
    for span in spans {
        let style = RunStyle::of(&span.marks);
        let s_end = at + span.text.len();
        // A token that began in an earlier span has already been drawn: carry on after it.
        let mut cur = at.max(skip_to);
        let push_plain = |out: &mut Rendered, from: usize, to: usize, chars: &mut usize| {
            if from >= to {
                return;
            }
            let piece = &full[from..to];
            let n = piece.chars().count();
            let shown = out.text.len()..out.text.len() + piece.len();
            // shortcut: a soft line break (saved by the web editor) is drawn as a space, so the one
            // shaped line keeps the bytes the caret maps through; upgrade to rows per break.
            out.text.push_str(&piece.replace('\n', " "));
            out.runs.push((shown.clone(), style.clone()));
            out.pieces.push(Piece {
                shown,
                source: *chars..*chars + n,
                atomic: false,
            });
            *chars += n;
        };
        while cur < s_end {
            while links.get(link_ix).is_some_and(|l| l.end <= cur) {
                link_ix += 1;
            }
            match links.get(link_ix) {
                Some(l) if l.start < s_end => {
                    push_plain(&mut out, cur, l.start, &mut chars);
                    let n = full[l.start..l.end].chars().count();
                    let name = label(&l.target);
                    let name = if name.is_empty() {
                        l.target.clone()
                    } else {
                        name
                    };
                    let name = name.replace('\n', " ");
                    let shown = out.text.len()..out.text.len() + name.len();
                    out.text.push_str(&name);
                    out.runs.push((shown.clone(), style.clone()));
                    out.chips.push(Chip {
                        range: shown.clone(),
                        target: l.target.clone(),
                        cite: l.kind == LinkKind::Cite,
                    });
                    out.pieces.push(Piece {
                        shown,
                        source: chars..chars + n,
                        atomic: true,
                    });
                    chars += n;
                    skip_to = l.end;
                    cur = l.end;
                }
                _ => {
                    push_plain(&mut out, cur, s_end, &mut chars);
                    cur = s_end;
                }
            }
        }
        at = s_end;
    }
    out
}

// ---- Cite targets and the [[ picker --------------------------------------------------------

/// What a `[[cite:…]]` token points at. A graph node is its id; the other two carry a prefix.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CiteTarget {
    Graph(String),
    Document(String),
    Workspace(String),
}

const DOCUMENT_PREFIX: &str = "notebook:";
const WORKSPACE_PREFIX: &str = "ws:";

pub fn document_target(id: &str) -> String {
    format!("{DOCUMENT_PREFIX}{id}")
}

/// A repo file's token target. A token's target holds no whitespace, brackets or pipes, so those
/// (and `%`) are percent-encoded.
pub fn workspace_target(path: &str) -> String {
    let mut out = String::from(WORKSPACE_PREFIX);
    for c in path.chars() {
        if c.is_whitespace() || matches!(c, '[' | ']' | '|' | '%') {
            let mut b = [0u8; 4];
            for byte in c.encode_utf8(&mut b).bytes() {
                out.push_str(&format!("%{byte:02X}"));
            }
        } else {
            out.push(c);
        }
    }
    out
}

pub fn parse_target(target: &str) -> CiteTarget {
    if let Some(id) = target.strip_prefix(DOCUMENT_PREFIX) {
        return CiteTarget::Document(id.to_owned());
    }
    if let Some(enc) = target.strip_prefix(WORKSPACE_PREFIX) {
        let bytes = enc.as_bytes();
        let mut raw = Vec::with_capacity(bytes.len());
        let mut i = 0;
        while i < bytes.len() {
            let hex = (bytes[i] == b'%')
                .then(|| {
                    enc.get(i + 1..i + 3)
                        .and_then(|h| u8::from_str_radix(h, 16).ok())
                })
                .flatten();
            match hex {
                Some(b) => {
                    raw.push(b);
                    i += 3;
                }
                None => {
                    raw.push(bytes[i]);
                    i += 1;
                }
            }
        }
        return CiteTarget::Workspace(String::from_utf8_lossy(&raw).into_owned());
    }
    CiteTarget::Graph(target.to_owned())
}

/// A short stand-in for a target whose title is not known.
pub fn fallback_label(target: &str) -> String {
    match parse_target(target) {
        CiteTarget::Graph(id) => format!("Node {}", id.chars().take(8).collect::<String>()),
        CiteTarget::Document(_) => "Document".to_owned(),
        CiteTarget::Workspace(path) => path.rsplit('/').next().unwrap_or(&path).to_owned(),
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PickerKind {
    Workspace,
    Document,
    Graph,
}

impl PickerKind {
    pub fn label(self) -> &'static str {
        match self {
            PickerKind::Workspace => "Workspace doc",
            PickerKind::Document => "Document",
            PickerKind::Graph => "Graph node",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PickerItem {
    pub kind: PickerKind,
    pub target: String,
    pub title: String,
    pub detail: String,
}

/// The rows of the `[[` picker for `query`: workspace docs, then the user's documents, then graph
/// nodes (already searched by the server). Docs match by title or path; an empty query lists
/// docs only, as the graph is searched only for text.
pub fn picker_items(
    query: &str,
    workspace: &[(String, String)],
    documents: &[(String, String)],
    graph: &[(String, String, String)],
    limit: usize,
) -> Vec<PickerItem> {
    let q = query.trim().to_lowercase();
    let hit = |a: &str, b: &str| {
        q.is_empty() || a.to_lowercase().contains(&q) || b.to_lowercase().contains(&q)
    };
    let mut out = Vec::new();
    out.extend(
        workspace
            .iter()
            // A path whose token would be longer than the scene allows cannot be linked.
            .filter(|(p, _)| {
                workspace_target(p).chars().count() <= cboard_core::scene::MAX_LINK_TARGET
            })
            .filter(|(p, t)| hit(t, p))
            .map(|(path, title)| PickerItem {
                kind: PickerKind::Workspace,
                target: workspace_target(path),
                title: if title.is_empty() {
                    fallback_label(&workspace_target(path))
                } else {
                    title.clone()
                },
                detail: path.clone(),
            }),
    );
    out.extend(
        documents
            .iter()
            .filter(|(id, t)| hit(t, id))
            .map(|(id, title)| PickerItem {
                kind: PickerKind::Document,
                target: document_target(id),
                title: title.clone(),
                detail: String::new(),
            }),
    );
    if !q.is_empty() {
        out.extend(graph.iter().map(|(id, title, ty)| PickerItem {
            kind: PickerKind::Graph,
            target: id.clone(),
            title: if title.is_empty() {
                fallback_label(id)
            } else {
                title.clone()
            },
            detail: ty.clone(),
        }));
    }
    out.truncate(limit);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_soft_line_break_is_drawn_as_a_space_of_the_same_width() {
        let r = render_spans(&[span("one\ntwo", &[])], &|_| String::new());
        assert_eq!(r.text, "one two");
        assert_eq!(r.text.len(), "one\ntwo".len());
    }

    fn span(text: &str, marks: &[&str]) -> Span {
        Span {
            text: text.into(),
            marks: marks
                .iter()
                .map(|k| ((*k).to_owned(), json!(true)))
                .collect(),
        }
    }

    fn block(spans: Vec<Span>) -> Block {
        use cboard_core::scene::RichBlockKind;
        Block {
            id: "5@1".into(),
            kind: RichBlockKind::Paragraph,
            spans,
            pos: 0,
            level: 1,
            list: cboard_notes::notes::ListStyle::Bullet,
            checked: false,
            x: None,
            y: None,
            w: None,
            look: Default::default(),
        }
    }

    #[test]
    fn byte_and_scalar_offsets_convert_both_ways_on_multibyte_text() {
        let t = "a\u{1F600}é";
        assert_eq!(byte_to_char(t, 0), 0);
        assert_eq!(byte_to_char(t, 1), 1);
        assert_eq!(byte_to_char(t, 5), 2);
        assert_eq!(byte_to_char(t, 3), 1, "inside the emoji it rounds down");
        assert_eq!(byte_to_char(t, 99), 3);
        assert_eq!(char_to_byte(t, 2), 5);
        assert_eq!(char_to_byte(t, 9), t.len());
    }

    #[test]
    fn the_caret_position_counts_lines_and_utf16_columns() {
        let t = "ab\n\u{1F600}cd";
        assert_eq!(line_col_utf16(t, 0), (0, 0));
        assert_eq!(line_col_utf16(t, 2), (0, 2));
        assert_eq!(line_col_utf16(t, 3), (1, 0));
        assert_eq!(
            line_col_utf16(t, 4),
            (1, 2),
            "the emoji is two UTF-16 units"
        );
        assert_eq!(line_col_utf16(t, 99), (1, 4));
    }

    #[test]
    fn typing_inside_a_bold_run_stays_bold_and_emptying_clears_the_spans() {
        let spans = vec![span("ab", &["bold"]), span("cd", &[])];
        let after = spans_after_text(&spans, "aXbcd");
        assert_eq!(after, vec![span("aXb", &["bold"]), span("cd", &[])]);
        assert!(spans_after_text(&spans, "").is_empty());
        assert_eq!(spans_after_text(&spans, "abcd"), spans);
    }

    #[test]
    fn marks_toggle_over_a_selection_in_the_same_batch_as_the_typed_text() {
        let b = block(vec![Span::plain("hello")]);
        // "hello" is typed into "hello world", then "world" (bytes 6..11) is made bold.
        let ops = mark_ops(&b, "hello world", 6..11, Mark::Bold, None).unwrap();
        assert_eq!(ops[0]["op"], "edit_text");
        assert_eq!(
            (ops[0]["pos"].as_u64(), ops[0]["insert"].as_str()),
            (Some(5), Some(" world"))
        );
        assert_eq!(
            ops[1],
            json!({"op": "mark", "node": "5@1", "start": 6, "end": 11, "key": "bold", "value": true})
        );
        // A caret toggles nothing; a fully bold selection is unmarked again.
        assert!(mark_ops(&b, "hello", 2..2, Mark::Bold, None).is_none());
        let bold = block(vec![span("hello", &["bold"])]);
        let ops = mark_ops(&bold, "hello", 0..5, Mark::Bold, None).unwrap();
        assert_eq!(ops.len(), 1);
        assert_eq!(ops[0]["value"], Value::Null);
    }

    #[test]
    fn a_colour_is_set_cleared_read_back_and_drawn_only_when_valid() {
        let b = block(vec![Span::plain("hello world")]);
        let ops = set_mark_value_ops(&b, "hello world", 6..11, "color", Some("#dc2626")).unwrap();
        assert_eq!(
            ops,
            vec![
                json!({"op": "mark", "node": "5@1", "start": 6, "end": 11, "key": "color", "value": "#dc2626"})
            ]
        );
        // A caret has nothing to colour; clearing sends null.
        assert!(set_mark_value_ops(&b, "hello world", 3..3, "color", Some("#dc2626")).is_none());
        let cleared = set_mark_value_ops(&b, "hello world", 0..5, "highlight", None).unwrap();
        assert_eq!(cleared[0]["value"], Value::Null);

        let coloured = Span {
            text: "red".into(),
            marks: serde_json::from_value(json!({"color": "#dc2626", "highlight": "#fef08a"}))
                .unwrap(),
        };
        let spans = vec![Span::plain("a "), coloured.clone(), Span::plain(" b")];
        assert_eq!(
            uniform_mark_value(&spans, "a red b", 2..5, "color").as_deref(),
            Some("#dc2626")
        );
        assert_eq!(uniform_mark_value(&spans, "a red b", 0..5, "color"), None);
        // A caret reads the character before it.
        assert_eq!(
            uniform_mark_value(&spans, "a red b", 4..4, "highlight").as_deref(),
            Some("#fef08a")
        );
        let r = render_spans(&spans, &|t| t.to_owned());
        let run = r.runs.iter().find(|(_, s)| s.color.is_some()).unwrap();
        assert_eq!(run.1.color.as_deref(), Some("#dc2626"));
        assert_eq!(run.1.highlight.as_deref(), Some("#fef08a"));
        assert!(!run.1.is_plain());
        // Anything but #rrggbb is drawn plain, never trusted.
        let bad = Span {
            text: "x".into(),
            marks: serde_json::from_value(json!({"color": "red; bad", "highlight": 5})).unwrap(),
        };
        assert!(render_spans(&[bad], &|t| t.to_owned()).runs[0].1.is_plain());
    }

    #[test]
    fn clear_formatting_unmarks_only_what_the_selection_carries() {
        let marked = Span {
            text: "hello".into(),
            marks: serde_json::from_value(
                json!({"bold": true, "color": "#dc2626", "link": "https://a.example"}),
            )
            .unwrap(),
        };
        let b = block(vec![marked, Span::plain(" plain")]);
        let ops = clear_marks_ops(&b, "hello plain", 0..11);
        let keys: Vec<&str> = ops.iter().filter_map(|o| o["key"].as_str()).collect();
        assert_eq!(keys, ["bold", "link", "color"]);
        assert!(ops.iter().all(|o| o["value"].is_null()));
        // Selecting only the plain tail, or a caret, has no marks to strip.
        assert!(clear_marks_ops(&b, "hello plain", 6..11).is_empty());
        assert!(clear_marks_ops(&b, "hello plain", 2..2).is_empty());
        assert!(any_mark(&b.spans, 0, 1, "bold"));
        assert!(!any_mark(&b.spans, 5, 11, "bold"));
    }

    #[test]
    fn marks_count_scalars_not_bytes() {
        let b = block(vec![Span::plain("a\u{1F600}b")]);
        let ops = mark_ops(&b, "a\u{1F600}b", 1..5, Mark::Italic, None).unwrap();
        assert_eq!(
            (ops[0]["start"].as_u64(), ops[0]["end"].as_u64()),
            (Some(1), Some(2))
        );
    }

    #[test]
    fn a_link_needs_an_address_to_be_added_and_none_to_be_removed() {
        let b = block(vec![Span::plain("see docs")]);
        assert!(mark_ops(&b, "see docs", 4..8, Mark::Link, None).is_none());
        let ops = mark_ops(&b, "see docs", 4..8, Mark::Link, Some("https://a.dev")).unwrap();
        assert_eq!(ops[0]["key"], "link");
        assert_eq!(ops[0]["value"], "https://a.dev");
        let mut linked = span("docs", &[]);
        linked.marks.insert("link".into(), json!("https://a.dev"));
        let b = block(vec![Span::plain("see "), linked]);
        let ops = mark_ops(&b, "see docs", 4..8, Mark::Link, None).unwrap();
        assert_eq!(
            ops[0]["value"],
            Value::Null,
            "a linked selection is unlinked"
        );
        assert_eq!(normalize_link(" a.dev "), Some("https://a.dev".into()));
        assert_eq!(normalize_link("mailto:x@y.z"), Some("mailto:x@y.z".into()));
        assert_eq!(normalize_link("javascript:alert(1)"), None);
        assert_eq!(normalize_link("two words.dev"), None);
        assert_eq!(normalize_link(""), None);
    }

    #[test]
    fn active_marks_follow_the_selection_or_the_character_before_the_caret() {
        let spans = vec![span("ab", &["bold", "italic"]), span("cd", &["bold"])];
        let t = "abcd";
        assert_eq!(active_marks(&spans, t, 0..4), [Mark::Bold]);
        assert_eq!(active_marks(&spans, t, 0..2), [Mark::Bold, Mark::Italic]);
        assert_eq!(
            active_marks(&spans, t, 2..2),
            [Mark::Bold, Mark::Italic],
            "caret after b"
        );
        assert_eq!(
            active_marks(&spans, t, 0..0),
            Vec::<Mark>::new(),
            "nothing before the start"
        );
    }

    #[test]
    fn rendering_keeps_each_runs_marks_and_maps_clicks_back_to_scalars() {
        let spans = vec![
            Span::plain("a "),
            span("bold", &["bold"]),
            Span::plain(" z"),
        ];
        let r = render_spans(&spans, &|_| String::new());
        assert_eq!(r.text, "a bold z");
        assert!(r.is_rich());
        let bold: Vec<_> = r
            .runs
            .iter()
            .filter(|(_, s)| s.bold)
            .map(|(r, _)| r.clone())
            .collect();
        assert_eq!(bold, vec![2..6]);
        assert_eq!(r.source_char_at(0), 0);
        assert_eq!(r.source_char_at(3), 3);
        assert_eq!(r.source_char_at(8), 8, "past the end is the end");
        assert!(!render_spans(&[Span::plain("plain")], &|_| String::new()).is_rich());
    }

    #[test]
    fn a_cite_token_is_one_chip_and_clicks_land_on_its_nearer_edge() {
        let spans = vec![Span::plain("see [[cite:abc-1]] now")];
        let r = render_spans(&spans, &|t| {
            if t == "abc-1" {
                "Plan".into()
            } else {
                String::new()
            }
        });
        assert_eq!(r.text, "see Plan now");
        assert_eq!(r.chips.len(), 1);
        assert_eq!(
            (
                r.chips[0].range.clone(),
                r.chips[0].target.as_str(),
                r.chips[0].cite
            ),
            (4..8, "abc-1", true)
        );
        assert!(r.chip_at(5).is_some() && r.chip_at(3).is_none() && r.chip_at(8).is_none());
        // The token is 14 scalars ("[[cite:abc-1]]"): "see " is 4, the chip ends at 18.
        assert_eq!(r.source_char_at(4), 4);
        assert_eq!(r.source_char_at(7), 18);
        assert_eq!(r.source_char_at(8), 18);
        assert_eq!(r.source_char_at(9), 19, "the space after the chip");
        assert_eq!(r.runs.iter().map(|(r, _)| r.end).max(), Some(r.text.len()));
        // An unnamed target shows its id; a wikilink is not a cite.
        let r = render_spans(&[Span::plain("[[wikilink:n-1]]")], &|_| String::new());
        assert_eq!((r.text.as_str(), r.chips[0].cite), ("n-1", false));
    }

    #[test]
    fn drawn_bytes_and_block_scalars_map_both_ways_around_a_chip() {
        let spans = vec![span("héllo [[cite:abc]] end", &[])];
        let r = render_spans(&spans, &|_| "Title".to_owned());
        assert_eq!(r.text, "héllo Title end");
        // Every scalar of the block's text maps to a drawn byte and back (inside a chip: its edge).
        for chars in [0, 1, 2, 6, 17, 18, 19, 22] {
            let shown = r.shown_at_source_char(chars);
            assert!(r.text.is_char_boundary(shown), "{chars} -> {shown}");
            if chars <= 6 || chars >= 18 {
                assert_eq!(r.source_char_at(shown), chars, "{chars} -> {shown}");
            }
        }
        assert_eq!(r.shown_at_source_char(9), 7, "inside a chip: its near edge");
        assert_eq!(r.source_len(), 22);
        assert_eq!(
            render_spans(&[], &|_| String::new()).shown_at_source_char(0),
            0
        );
    }

    #[test]
    fn a_token_split_over_two_spans_still_draws_once() {
        let spans = vec![Span::plain("x [[cite:a"), span("b]] y", &["bold"])];
        let r = render_spans(&spans, &|_| "AB".into());
        assert_eq!(r.text, "x AB y");
        assert_eq!(r.chips.len(), 1);
    }

    #[test]
    fn links_draw_only_for_web_and_mail_addresses() {
        let mut ok = span("site", &[]);
        ok.marks.insert("link".into(), json!("https://a.dev"));
        let mut bad = span("evil", &[]);
        bad.marks
            .insert("link".into(), json!("javascript:alert(1)"));
        let r = render_spans(&[ok, bad], &|_| String::new());
        assert_eq!(r.href_at(1), Some("https://a.dev"));
        assert_eq!(r.href_at(5), None);
    }

    #[test]
    fn targets_round_trip_and_hold_no_forbidden_characters() {
        let t = workspace_target("docs/my plan [v2]|x%.md");
        assert!(!t
            .chars()
            .any(|c| c.is_whitespace() || matches!(c, '[' | ']' | '|')));
        assert_eq!(
            parse_target(&t),
            CiteTarget::Workspace("docs/my plan [v2]|x%.md".into())
        );
        assert_eq!(
            parse_target(&document_target("3@1")),
            CiteTarget::Document("3@1".into())
        );
        assert_eq!(parse_target("019a-b"), CiteTarget::Graph("019a-b".into()));
        assert_eq!(fallback_label("ws:docs/a.md"), "a.md");
        assert_eq!(fallback_label("0123456789"), "Node 01234567");
        assert_eq!(
            parse_links(&format!("[[cite:{t}]]")).len(),
            1,
            "the scene accepts the token"
        );
    }

    #[test]
    fn the_picker_lists_docs_first_and_searches_the_graph_only_for_text() {
        let ws = vec![
            ("docs/plan.md".to_owned(), "Plan".to_owned()),
            ("README.md".to_owned(), String::new()),
        ];
        let docs = vec![("3@1".to_owned(), "Spec".to_owned())];
        let graph = vec![(
            "g-1".to_owned(),
            "A decision".to_owned(),
            "decision".to_owned(),
        )];
        let all = picker_items("", &ws, &docs, &graph, 10);
        assert_eq!(
            all.iter().map(|i| i.kind).collect::<Vec<_>>(),
            [
                PickerKind::Workspace,
                PickerKind::Workspace,
                PickerKind::Document
            ]
        );
        assert_eq!(
            all[1].title, "README.md",
            "a file without a title shows its name"
        );
        let hits = picker_items("pla", &ws, &docs, &graph, 10);
        assert_eq!(
            hits.iter().map(|i| i.title.as_str()).collect::<Vec<_>>(),
            ["Plan", "A decision"]
        );
        assert_eq!(hits[1].target, "g-1");
        assert_eq!(picker_items("", &ws, &docs, &graph, 2).len(), 2);
    }

    #[test]
    fn a_workspace_path_too_long_for_a_token_is_not_offered() {
        let long = format!("docs/{}.md", "very long name ".repeat(12));
        let ws = vec![
            (long, "Long".to_owned()),
            ("docs/ok.md".to_owned(), "Ok".to_owned()),
        ];
        let items = picker_items("", &ws, &[], &[], 10);
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].title, "Ok");
    }

    #[test]
    fn spans_make_a_delta_without_empty_runs() {
        let d = spans_to_delta(&[span("a", &["bold"]), Span::plain(""), Span::plain("b")]);
        assert_eq!(
            d,
            json!([{"insert": "a", "attributes": {"bold": true}}, {"insert": "b"}])
        );
        assert_eq!(
            notes_spans(&d),
            vec![span("a", &["bold"]), Span::plain("b")]
        );
    }

    fn notes_spans(d: &Value) -> Vec<Span> {
        cboard_core::notes::spans_from_delta(d)
    }
}
