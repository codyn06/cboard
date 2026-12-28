//! The Documents editor, as one piece: a single caret and selection over every block of the
//! document (M3c.4). This module holds the parts with no GPUI in them, so they can be tested without a
//! window: the position space, the edits (type, Enter, Backspace, delete, paste, marks, block looks),
//! the undo history, and the plan that turns the local document into scene ops. The element that
//! draws it and the input handler are in `notebooks_view/doc_edit.rs`.
//!
//! The document is the blocks of its page, held locally and changed synchronously: what is on screen
//! never waits for the server. [plan_sync] diffs those blocks against what the server is known to
//! hold and writes the difference through the usual scene ops; a read that comes back while edits are
//! unsaved is not applied over them.
//!
//! Units. A [Pos] is a block index and a UTF-8 byte offset into that block's text, which includes
//! the raw "[[cite:...]]" tokens, so it is the unit the scene stores. Ops count Unicode scalars
//! ([byte_to_char]); the platform's text input counts UTF-16 (see the input handler).

use crate::doc_text::{byte_to_char, char_to_byte, Mark};
use crate::notebooks_model::DocBlock;
use cboard_core::{
    notes::Span,
    scene::{parse_links, RichBlockKind, SceneNodeKind, SceneOp},
};
use cboard_notes::notes::{self, Align, Block, BlockLook, DocFont, ListStyle, Picture};
use serde_json::{json, Map, Value};
use std::{collections::HashMap, ops::Range, time::Instant};

// ---- Positions ------------------------------------------------------------------------------

/// A place in the document: a block, and a byte offset into its text.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Pos {
    pub block: usize,
    pub byte: usize,
}

impl Pos {
    pub fn new(block: usize, byte: usize) -> Self {
        Self { block, byte }
    }
}

/// The selection: where it began and where the caret is now. Equal for a bare caret.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Sel {
    pub anchor: Pos,
    pub head: Pos,
}

impl Sel {
    pub fn caret(at: Pos) -> Self {
        Self {
            anchor: at,
            head: at,
        }
    }

    pub fn is_empty(&self) -> bool {
        self.anchor == self.head
    }

    pub fn start(&self) -> Pos {
        self.anchor.min(self.head)
    }

    pub fn end(&self) -> Pos {
        self.anchor.max(self.head)
    }

    /// The caret moved to `to`, keeping the anchor when extending.
    pub fn moved(self, to: Pos, extend: bool) -> Self {
        if extend {
            Self {
                anchor: self.anchor,
                head: to,
            }
        } else {
            Self::caret(to)
        }
    }
}

/// Names for new blocks until the server gives them ids. A "~" cannot start a server id.
#[derive(Clone, Debug, Default)]
pub struct TempIds(u64);

impl TempIds {
    #[allow(clippy::should_implement_trait)] // shortcut: not an Iterator, it never ends
    pub fn next(&mut self) -> String {
        self.0 += 1;
        format!("~{}", self.0)
    }
}

pub fn is_temp(id: &str) -> bool {
    id.starts_with('~')
}

// ---- Text helpers ---------------------------------------------------------------------------

pub fn text_of(b: &Block) -> String {
    notes::text_of(&b.spans)
}

fn scalars(spans: &[Span]) -> usize {
    spans.iter().map(|s| s.text.chars().count()).sum()
}

/// The byte ranges of the "[[cite:...]]" tokens of `text`. A caret never sits inside one.
fn tokens(text: &str) -> Vec<Range<usize>> {
    if !text.contains("[[") {
        return Vec::new();
    }
    parse_links(text)
        .into_iter()
        .map(|l| l.start..l.end)
        .collect()
}

fn floor_boundary(text: &str, byte: usize) -> usize {
    let mut b = byte.min(text.len());
    while !text.is_char_boundary(b) {
        b -= 1;
    }
    b
}

/// `byte` moved out of a token, to its start (`forward` false) or its end.
pub fn snap(text: &str, byte: usize, forward: bool) -> usize {
    let byte = floor_boundary(text, byte);
    for t in tokens(text) {
        if byte > t.start && byte < t.end {
            return if forward { t.end } else { t.start };
        }
    }
    byte
}

/// Like [snap], to whichever edge of a token is nearer (a click).
pub fn snap_nearest(text: &str, byte: usize) -> usize {
    let byte = floor_boundary(text, byte);
    for t in tokens(text) {
        if byte > t.start && byte < t.end {
            return if byte - t.start <= t.end - byte {
                t.start
            } else {
                t.end
            };
        }
    }
    byte
}

/// A character that rides on the one before it (combining accent, variation selector, joiner).
fn extends(c: char) -> bool {
    matches!(c, '\u{300}'..='\u{36f}' | '\u{fe00}'..='\u{fe0f}' | '\u{200d}' | '\u{1f3fb}'..='\u{1f3ff}')
}

/// The stop before `byte`: a character (with what rides on it), or a whole token.
pub fn prev_stop(text: &str, byte: usize) -> usize {
    let byte = snap(text, byte, false);
    if byte == 0 {
        return 0;
    }
    if let Some(t) = tokens(text).into_iter().find(|t| t.end == byte) {
        return t.start;
    }
    let mut at = byte;
    while let Some(c) = text[..at].chars().next_back() {
        at -= c.len_utf8();
        let joined = text[..at].ends_with('\u{200d}');
        if !(extends(c) || joined) {
            break;
        }
    }
    at
}

/// The stop after `byte`.
pub fn next_stop(text: &str, byte: usize) -> usize {
    let byte = snap(text, byte, true);
    if byte >= text.len() {
        return text.len();
    }
    if let Some(t) = tokens(text).into_iter().find(|t| t.start == byte) {
        return t.end;
    }
    let mut at = byte;
    for (i, c) in text[byte..].chars().enumerate() {
        if i > 0 && !extends(c) && !text[..at].ends_with('\u{200d}') {
            break;
        }
        at += c.len_utf8();
    }
    at
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Class {
    Word,
    Space,
    Punct,
}

fn class(c: char) -> Class {
    if c.is_alphanumeric() || c == '_' {
        Class::Word
    } else if c.is_whitespace() {
        Class::Space
    } else {
        Class::Punct
    }
}

/// Ctrl+Left: the start of the word at or before `byte`.
pub fn prev_word(text: &str, byte: usize) -> usize {
    let at = snap(text, byte, false);
    let head: Vec<(usize, char)> = text[..at].char_indices().collect();
    let mut i = head.len();
    while i > 0 && class(head[i - 1].1) == Class::Space {
        i -= 1;
    }
    if i > 0 {
        let c = class(head[i - 1].1);
        while i > 0 && class(head[i - 1].1) == c {
            i -= 1;
        }
    }
    snap(text, head.get(i).map_or(0, |(b, _)| *b), false)
}

/// Ctrl+Right: the start of the next word.
pub fn next_word(text: &str, byte: usize) -> usize {
    let at = snap(text, byte, true);
    let rest: Vec<(usize, char)> = text[at..].char_indices().collect();
    let mut i = 0;
    if let Some((_, first)) = rest.first() {
        let c = class(*first);
        if c != Class::Space {
            while i < rest.len() && class(rest[i].1) == c {
                i += 1;
            }
        }
    }
    while i < rest.len() && class(rest[i].1) == Class::Space {
        i += 1;
    }
    snap(text, rest.get(i).map_or(text.len(), |(b, _)| at + b), true)
}

/// The word under `byte` (a double click): the run of the same kind of character around it, or the
/// token it touches.
pub fn word_at(text: &str, byte: usize) -> Range<usize> {
    let byte = floor_boundary(text, byte);
    if let Some(t) = tokens(text)
        .into_iter()
        .find(|t| (t.start <= byte && byte < t.end) || (byte == t.end && byte == text.len()))
    {
        return t;
    }
    let after = text[byte..].chars().next();
    let before = text[..byte].chars().next_back();
    let basis = match (before, after) {
        (_, Some(a)) if class(a) != Class::Space => a,
        (Some(b), _) if class(b) != Class::Space => b,
        (_, Some(a)) => a,
        (Some(b), None) => b,
        (None, None) => return byte..byte,
    };
    let c = class(basis);
    let mut start = byte;
    for ch in text[..byte].chars().rev() {
        if class(ch) != c {
            break;
        }
        start -= ch.len_utf8();
    }
    let mut end = byte;
    for ch in text[byte..].chars() {
        if class(ch) != c {
            break;
        }
        end += ch.len_utf8();
    }
    snap(text, start, false)..snap(text, end, true)
}

// ---- Spans ----------------------------------------------------------------------------------

/// Joins neighbours with equal marks and drops empty runs.
pub fn normalize(spans: Vec<Span>) -> Vec<Span> {
    let mut out: Vec<Span> = Vec::new();
    for s in spans.into_iter().filter(|s| !s.text.is_empty()) {
        match out.last_mut() {
            Some(l) if l.marks == s.marks => l.text.push_str(&s.text),
            _ => out.push(s),
        }
    }
    out
}

/// What is left of `spans` before scalar `at`.
pub fn head_spans(spans: &[Span], at: usize) -> Vec<Span> {
    let len = scalars(spans);
    let at = at.min(len);
    notes::apply_edit(spans, at, len - at, "")
}

/// What is left of `spans` from scalar `at` on.
pub fn tail_spans(spans: &[Span], at: usize) -> Vec<Span> {
    notes::apply_edit(spans, 0, at.min(scalars(spans)), "")
}

// ---- The document ---------------------------------------------------------------------------

pub fn is_picture(b: &Block) -> bool {
    b.picture.is_some()
}

/// A rule or a picture: a block with no text of its own.
pub fn is_object(b: &Block) -> bool {
    is_divider(b) || is_picture(b)
}

pub fn is_divider(b: &Block) -> bool {
    b.look.divider
}

/// `p` made valid: in range, on a character boundary, outside any token.
pub fn clamp(blocks: &[Block], p: Pos) -> Pos {
    if blocks.is_empty() {
        return Pos::default();
    }
    let block = p.block.min(blocks.len() - 1);
    let text = text_of(&blocks[block]);
    Pos::new(block, snap_nearest(&text, p.byte.min(text.len())))
}

pub fn doc_start() -> Pos {
    Pos::default()
}

pub fn doc_end(blocks: &[Block]) -> Pos {
    match blocks.len() {
        0 => Pos::default(),
        n => Pos::new(n - 1, text_of(&blocks[n - 1]).len()),
    }
}

pub fn select_all(blocks: &[Block]) -> Sel {
    Sel {
        anchor: doc_start(),
        head: doc_end(blocks),
    }
}

/// The text of `a..b`, one line per block (what Copy puts on the clipboard).
pub fn text_between(blocks: &[Block], a: Pos, b: Pos) -> String {
    if blocks.is_empty() {
        return String::new();
    }
    let (a, b) = (clamp(blocks, a.min(b)), clamp(blocks, a.max(b)));
    let mut out = String::new();
    for (ix, block) in blocks.iter().enumerate().take(b.block + 1).skip(a.block) {
        let text = text_of(block);
        let from = if ix == a.block { a.byte } else { 0 };
        let to = if ix == b.block { b.byte } else { text.len() };
        if ix > a.block {
            out.push('\n');
        }
        out.push_str(text.get(from..to).unwrap_or(""));
    }
    out
}

/// The blocks of `a..b`, the first and last cut to what the range covers.
pub fn blocks_between(blocks: &[Block], a: Pos, b: Pos) -> Vec<Block> {
    if blocks.is_empty() {
        return Vec::new();
    }
    let (a, b) = (clamp(blocks, a.min(b)), clamp(blocks, a.max(b)));
    let mut out = blocks[a.block..=b.block].to_vec();
    // The end first: cutting the start would move it.
    if let Some(last) = out.last_mut() {
        let text = text_of(last);
        last.spans = head_spans(&last.spans, byte_to_char(&text, b.byte));
    }
    let text = text_of(&out[0]);
    out[0].spans = tail_spans(&out[0].spans, byte_to_char(&text, a.byte));
    out
}

/// Puts copied blocks in at `at`: the first joins the text before it and the last the text after
/// it, except where one of the two is a rule or a picture. Returns the caret after them.
pub fn insert_blocks(blocks: &mut Vec<Block>, at: Pos, copied: &[Block], ids: &mut TempIds) -> Pos {
    if blocks.is_empty() || copied.is_empty() {
        return at;
    }
    let mut at = clamp(blocks, at);
    if is_object(&blocks[at.block]) {
        at = split_at(blocks, at, ids);
    }
    let here = blocks[at.block].clone();
    let s = byte_to_char(&text_of(&here), at.byte);
    let (head, tail) = (head_spans(&here.spans, s), tail_spans(&here.spans, s));
    let mut new: Vec<Block> = copied
        .iter()
        .map(|b| Block {
            id: ids.next(),
            ..b.clone()
        })
        .collect();
    let empty = scalars(&head) == 0;
    if is_object(&new[0]) {
        if !empty {
            new.insert(
                0,
                Block {
                    spans: head,
                    ..here.clone()
                },
            );
        }
    } else if empty {
        new[0].id = here.id.clone();
    } else {
        let spans = head.into_iter().chain(std::mem::take(&mut new[0].spans));
        new[0] = Block {
            spans: normalize(spans.collect()),
            ..here.clone()
        };
    }
    let end = new.len() - 1;
    let caret = if is_object(&new[end]) {
        let kept = new.iter().any(|b| b.id == here.id);
        let id = if kept { ids.next() } else { here.id.clone() };
        new.push(new_block(id, &here, here.kind, tail));
        Pos::new(at.block + end + 1, 0)
    } else {
        let caret = Pos::new(at.block + end, text_of(&new[end]).len());
        let spans = std::mem::take(&mut new[end].spans).into_iter().chain(tail);
        new[end].spans = normalize(spans.collect());
        caret
    };
    blocks.splice(at.block..=at.block, new);
    caret
}

/// Deletes `a..b`, joining its two ends into one block (the first block's type stays; a rule at the
/// start goes). Returns where the caret lands.
pub fn delete_range(blocks: &mut Vec<Block>, a: Pos, b: Pos) -> Pos {
    if blocks.is_empty() {
        return Pos::default();
    }
    let (a, b) = (clamp(blocks, a.min(b)), clamp(blocks, a.max(b)));
    if a == b {
        return a;
    }
    if a.block == b.block {
        let text = text_of(&blocks[a.block]);
        let (s, e) = (byte_to_char(&text, a.byte), byte_to_char(&text, b.byte));
        blocks[a.block].spans = notes::apply_edit(&blocks[a.block].spans, s, e - s, "");
        return a;
    }
    if is_picture(&blocks[b.block]) && is_object(&blocks[a.block]) {
        // Nothing with text is left of the range.
        blocks.drain(a.block..b.block);
        remove_picture(blocks, a.block);
        return clamp(blocks, Pos::new(a.block, 0));
    }
    let tail_text = text_of(&blocks[b.block]);
    let tail = tail_spans(&blocks[b.block].spans, byte_to_char(&tail_text, b.byte));
    if is_object(&blocks[a.block]) {
        // The rule or picture goes; the block that holds the end of the range keeps its own type.
        blocks[b.block].spans = tail;
        blocks.drain(a.block..b.block);
        return Pos::new(a.block, 0);
    }
    let head_text = text_of(&blocks[a.block]);
    let head = head_spans(&blocks[a.block].spans, byte_to_char(&head_text, a.byte));
    blocks[a.block].spans = normalize(head.into_iter().chain(tail).collect());
    blocks.drain(a.block + 1..=b.block);
    a
}

fn new_block(id: String, from: &Block, kind: RichBlockKind, spans: Vec<Span>) -> Block {
    Block {
        id,
        kind,
        spans,
        pos: 0,
        level: if kind == RichBlockKind::Heading {
            from.level
        } else {
            1
        },
        list: if kind == RichBlockKind::List {
            from.list
        } else {
            ListStyle::Bullet
        },
        checked: false,
        x: None,
        y: None,
        w: None,
        look: BlockLook {
            divider: false,
            ..from.look
        },
        picture: None,
    }
}

/// An empty paragraph.
pub fn blank(id: String) -> Block {
    Block {
        id,
        kind: RichBlockKind::Paragraph,
        spans: Vec::new(),
        pos: 0,
        level: 1,
        list: ListStyle::Bullet,
        checked: false,
        x: None,
        y: None,
        w: None,
        look: BlockLook::default(),
        picture: None,
    }
}

/// A document always has a block to write in.
pub fn ensure_block(blocks: &mut Vec<Block>, ids: &mut TempIds) {
    if blocks.is_empty() {
        blocks.push(blank(ids.next()));
    }
}

/// Enter at `at`. The tail becomes a new block that continues the type (a heading continues as a
/// paragraph) and keeps alignment, indent, font and size. At the start of a block with text the new
/// block goes above it instead and the caret stays with the text. Returns the caret.
pub fn split_at(blocks: &mut Vec<Block>, at: Pos, ids: &mut TempIds) -> Pos {
    if blocks.is_empty() {
        return Pos::default();
    }
    let at = clamp(blocks, at);
    let b = blocks[at.block].clone();
    if is_object(&b) {
        let plain = new_block(ids.next(), &b, RichBlockKind::Paragraph, Vec::new());
        blocks.insert(at.block + 1, plain);
        return Pos::new(at.block + 1, 0);
    }
    let text = text_of(&b);
    if at.byte == 0 && !text.is_empty() {
        let above = new_block(ids.next(), &b, b.kind, Vec::new());
        blocks.insert(at.block, above);
        return Pos::new(at.block + 1, 0);
    }
    let s = byte_to_char(&text, at.byte);
    let next_kind = match b.kind {
        RichBlockKind::Heading => RichBlockKind::Paragraph,
        k => k,
    };
    let new = new_block(ids.next(), &b, next_kind, tail_spans(&b.spans, s));
    blocks[at.block].spans = head_spans(&b.spans, s);
    blocks.insert(at.block + 1, new);
    Pos::new(at.block + 1, 0)
}

/// The marks a bare caret can carry into typed text.
pub const MARK_KEYS: [&str; 7] = [
    "bold",
    "italic",
    "underline",
    "strike",
    "code",
    "color",
    "highlight",
];

/// Types `text` at `at`; a line break starts a new block, as Enter does. The typed text takes the
/// marks of the character before it, or `marks` when the writer toggled some at a bare caret.
/// Returns the caret after it.
pub fn insert_text(
    blocks: &mut Vec<Block>,
    at: Pos,
    text: &str,
    marks: Option<&Map<String, Value>>,
    ids: &mut TempIds,
) -> Pos {
    if blocks.is_empty() {
        return Pos::default();
    }
    let normalized = text.replace("\r\n", "\n").replace('\r', "\n");
    let mut at = clamp(blocks, at);
    for (i, line) in normalized.split('\n').enumerate() {
        if i > 0 {
            at = split_at(blocks, at, ids);
        }
        if line.is_empty() {
            continue;
        }
        if is_picture(&blocks[at.block]) {
            at = split_at(blocks, at, ids);
        }
        if is_divider(&blocks[at.block]) {
            blocks[at.block].look.divider = false;
        }
        let cur = text_of(&blocks[at.block]);
        let s = byte_to_char(&cur, at.byte);
        let mut spans = notes::apply_edit(&blocks[at.block].spans, s, 0, line);
        if let Some(marks) = marks {
            let n = line.chars().count();
            for key in MARK_KEYS {
                let value = marks.get(key).cloned().unwrap_or(Value::Null);
                spans = notes::apply_mark(&spans, s, s + n, key, &value);
            }
        }
        blocks[at.block].spans = spans;
        at.byte += line.len();
    }
    at
}

/// Backspace with a bare caret at the start of block `ix`. A heading, list item, quote or code block
/// with no text (or nothing above it), and any list item, goes back one step: an indented list item
/// steps out, the rest become a paragraph (the bullet goes, the text stays). Otherwise the block joins the one above (a rule above is removed instead).
/// `None` when there is nothing to do. Returns the caret.
pub fn backspace_at_start(blocks: &mut Vec<Block>, ix: usize) -> Option<Pos> {
    let cur = blocks.get(ix)?.clone();
    if is_picture(&cur) {
        remove_picture(blocks, ix);
        let above = ix.saturating_sub(1);
        let end = if ix == 0 {
            0
        } else {
            text_of(&blocks[above]).len()
        };
        return Some(Pos::new(above, end));
    }
    let empty = text_of(&cur).is_empty();
    let kind = DocBlock::of(&cur);
    if kind != DocBlock::Paragraph && !is_divider(&cur) && (empty || ix == 0 || kind.is_list()) {
        let b = &mut blocks[ix];
        if kind.is_list() && b.look.indent > 0 {
            b.look.indent -= 1;
        } else {
            set_type(b, DocBlock::Paragraph);
        }
        return Some(Pos::new(ix, 0));
    }
    if ix == 0 {
        return None;
    }
    if is_divider(&blocks[ix - 1]) {
        blocks.remove(ix - 1);
        return Some(Pos::new(ix - 1, 0));
    }
    // A picture above is selected first; the next press removes it.
    if is_picture(&blocks[ix - 1]) {
        if empty {
            blocks.remove(ix);
        }
        return Some(Pos::new(ix - 1, 0));
    }
    if is_divider(&cur) {
        blocks.remove(ix);
        return Some(Pos::new(ix - 1, text_of(&blocks[ix - 1]).len()));
    }
    let prev_len = text_of(&blocks[ix - 1]).len();
    let tail = blocks.remove(ix).spans;
    let prev = &mut blocks[ix - 1];
    prev.spans = normalize(prev.spans.drain(..).chain(tail).collect());
    Some(Pos::new(ix - 1, prev_len))
}

/// Backspace: the selection, or the stop before the caret, or the step back at a block's start.
pub fn backspace(blocks: &mut Vec<Block>, sel: Sel) -> Option<Pos> {
    if blocks.is_empty() {
        return None;
    }
    if !sel.is_empty() {
        return Some(delete_range(blocks, sel.start(), sel.end()));
    }
    let at = clamp(blocks, sel.head);
    if at.byte == 0 {
        return backspace_at_start(blocks, at.block);
    }
    let text = text_of(&blocks[at.block]);
    let from = prev_stop(&text, at.byte);
    Some(delete_range(blocks, Pos::new(at.block, from), at))
}

/// Delete: the selection, or the stop after the caret, or the join with the block below.
pub fn delete_forward(blocks: &mut Vec<Block>, sel: Sel) -> Option<Pos> {
    if blocks.is_empty() {
        return None;
    }
    if !sel.is_empty() {
        return Some(delete_range(blocks, sel.start(), sel.end()));
    }
    let at = clamp(blocks, sel.head);
    if is_picture(&blocks[at.block]) {
        remove_picture(blocks, at.block);
        return Some(clamp(blocks, Pos::new(at.block, 0)));
    }
    let text = text_of(&blocks[at.block]);
    if at.byte < text.len() {
        let to = next_stop(&text, at.byte);
        return Some(delete_range(blocks, at, Pos::new(at.block, to)));
    }
    if at.block + 1 >= blocks.len() {
        return None;
    }
    if is_divider(&blocks[at.block + 1]) {
        blocks.remove(at.block + 1);
        return Some(at);
    }
    if is_picture(&blocks[at.block + 1]) {
        if text.is_empty() {
            blocks.remove(at.block);
            return Some(at);
        }
        return Some(Pos::new(at.block + 1, 0));
    }
    Some(delete_range(blocks, at, Pos::new(at.block + 1, 0)))
}

/// Puts `picture` in the document after block `ix`, or in the place of an empty line, with a block
/// after it to write in. Returns the caret, at the start of that block.
pub fn insert_picture(
    blocks: &mut Vec<Block>,
    ix: usize,
    picture: Picture,
    ids: &mut TempIds,
) -> Pos {
    ensure_block(blocks, ids);
    let ix = ix.min(blocks.len() - 1);
    let empty_line = !is_object(&blocks[ix])
        && text_of(&blocks[ix]).is_empty()
        && DocBlock::of(&blocks[ix]) == DocBlock::Paragraph;
    let at = if empty_line { ix } else { ix + 1 };
    let mut block = blank(ids.next());
    block.picture = Some(Box::new(picture));
    blocks.insert(at, block);
    if at + 1 == blocks.len() {
        blocks.push(blank(ids.next()));
    }
    Pos::new(at + 1, 0)
}

/// Removes the picture at `ix`; a document keeps a block to write in.
fn remove_picture(blocks: &mut Vec<Block>, ix: usize) {
    blocks.remove(ix);
    if blocks.is_empty() {
        blocks.push(blank("~empty".into()));
    }
}

// ---- Block types and looks ------------------------------------------------------------------

/// Turns `b` into type `to` (what the scene ops of a type change leave).
pub fn set_type(b: &mut Block, to: DocBlock) {
    b.kind = match to {
        DocBlock::Paragraph => RichBlockKind::Paragraph,
        DocBlock::Heading(level) => {
            b.level = level;
            RichBlockKind::Heading
        }
        DocBlock::List | DocBlock::Numbered | DocBlock::Task => RichBlockKind::List,
        DocBlock::Quote => RichBlockKind::Callout,
        DocBlock::Code => RichBlockKind::Code,
    };
    b.list = match to {
        DocBlock::Numbered => ListStyle::Numbered,
        DocBlock::Task => ListStyle::Task,
        _ => ListStyle::Bullet,
    };
    if to != DocBlock::Task {
        b.checked = false;
    }
}

/// The blocks a selection touches that can take a type or look: no rules or pictures.
pub fn blocks_in(blocks: &[Block], sel: Sel) -> Vec<usize> {
    if blocks.is_empty() {
        return Vec::new();
    }
    let (a, b) = (clamp(blocks, sel.start()), clamp(blocks, sel.end()));
    (a.block..=b.block)
        .filter(|&i| !is_object(&blocks[i]))
        .collect()
}

/// The scalar ranges `(block, from, to)` a selection covers, one per block with text in it.
pub fn segments(blocks: &[Block], sel: Sel) -> Vec<(usize, usize, usize)> {
    if blocks.is_empty() || sel.is_empty() {
        return Vec::new();
    }
    let (a, b) = (clamp(blocks, sel.start()), clamp(blocks, sel.end()));
    let mut out = Vec::new();
    for (ix, block) in blocks.iter().enumerate().take(b.block + 1).skip(a.block) {
        if is_divider(block) {
            continue;
        }
        let text = text_of(block);
        let from = if ix == a.block { a.byte } else { 0 };
        let to = if ix == b.block { b.byte } else { text.len() };
        let (s, e) = (byte_to_char(&text, from), byte_to_char(&text, to));
        if e > s {
            out.push((ix, s, e));
        }
    }
    out
}

/// Whether every character of the selection carries `key`.
pub fn all_have(blocks: &[Block], sel: Sel, key: &str) -> bool {
    let segs = segments(blocks, sel);
    !segs.is_empty()
        && segs
            .iter()
            .all(|&(ix, s, e)| notes::has_mark(&blocks[ix].spans, s, e, key))
}

/// Sets `key` to `value` over the selection (null clears it). False when nothing is selected.
pub fn set_mark(blocks: &mut [Block], sel: Sel, key: &str, value: &Value) -> bool {
    let segs = segments(blocks, sel);
    for &(ix, s, e) in &segs {
        blocks[ix].spans = notes::apply_mark(&blocks[ix].spans, s, e, key, value);
    }
    !segs.is_empty()
}

/// Toggles a style mark over the selection: off when all of it has the mark, else on. A link needs
/// `href` to be added. False when a bare caret or a link without an address changed nothing.
pub fn toggle_mark(blocks: &mut [Block], sel: Sel, mark: Mark, href: Option<&str>) -> bool {
    let key = mark.key();
    let on = all_have(blocks, sel, key);
    let value = match (mark, on, href) {
        (_, true, _) => Value::Null,
        (Mark::Link, false, Some(h)) => json!(h),
        (Mark::Link, false, None) => return false,
        _ => json!(true),
    };
    set_mark(blocks, sel, key, &value)
}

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

/// Strips every style mark (not the cite chips) from the selection.
pub fn clear_marks(blocks: &mut [Block], sel: Sel) -> bool {
    let mut changed = false;
    for key in CLEARED_MARKS {
        for (ix, s, e) in segments(blocks, sel) {
            if crate::doc_text::any_mark(&blocks[ix].spans, s, e, key) {
                blocks[ix].spans = notes::apply_mark(&blocks[ix].spans, s, e, key, &Value::Null);
                changed = true;
            }
        }
    }
    changed
}

/// The marks carried by the selection, or by the character before a bare caret.
pub fn marks_at(blocks: &[Block], sel: Sel) -> Vec<Mark> {
    if blocks.is_empty() {
        return Vec::new();
    }
    if sel.is_empty() {
        let at = clamp(blocks, sel.head);
        let text = text_of(&blocks[at.block]);
        return crate::doc_text::active_marks(&blocks[at.block].spans, &text, at.byte..at.byte);
    }
    Mark::ALL
        .into_iter()
        .filter(|m| all_have(blocks, sel, m.key()))
        .collect()
}

/// The value of colour mark `key` when all of the selection (or the character before a caret)
/// carries the same one.
pub fn uniform_value(blocks: &[Block], sel: Sel, key: &str) -> Option<String> {
    if blocks.is_empty() {
        return None;
    }
    if sel.is_empty() {
        let at = clamp(blocks, sel.head);
        let text = text_of(&blocks[at.block]);
        return crate::doc_text::uniform_mark_value(
            &blocks[at.block].spans,
            &text,
            at.byte..at.byte,
            key,
        );
    }
    let mut found: Option<String> = None;
    for (ix, s, e) in segments(blocks, sel) {
        let text = text_of(&blocks[ix]);
        let v = crate::doc_text::uniform_mark_value(
            &blocks[ix].spans,
            &text,
            char_to_byte(&text, s)..char_to_byte(&text, e),
            key,
        )?;
        match &found {
            None => found = Some(v),
            Some(prev) if *prev != v => return None,
            _ => {}
        }
    }
    found
}

// ---- Undo -----------------------------------------------------------------------------------

/// The document and selection at one moment.
#[derive(Clone, Debug, PartialEq)]
pub struct Snapshot {
    pub blocks: Vec<Block>,
    pub sel: Sel,
}

/// What an edit is, for grouping: typing goes a word at a time, anything else is a step of its own.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EditKind {
    Typing,
    Deleting,
    Other,
}

/// Undo and redo over snapshots of the whole document. A snapshot is cheap next to a frame, and a
/// restore is synchronous, so Ctrl+Z never waits on a write.
#[derive(Clone, Debug, Default)]
pub struct History {
    undo: Vec<Snapshot>,
    redo: Vec<Snapshot>,
    last: Option<(EditKind, Instant)>,
    /// The step being typed holds a word already, so the next word starts a new one.
    word_seen: bool,
}

/// A pause in typing this long starts a new undo step.
pub const UNDO_PAUSE: std::time::Duration = std::time::Duration::from_millis(900);
const HISTORY_CAP: usize = 200;

impl History {
    /// Notes the state before an edit. Typing and deleting of the same kind continue one step until a
    /// word ends (`new_word`), the writer pauses or moves the caret.
    pub fn record(&mut self, before: Snapshot, kind: EditKind, new_word: bool, now: Instant) {
        let continues = self.continues(kind, new_word, now);
        self.last = Some((kind, now));
        self.redo.clear();
        if continues {
            return;
        }
        self.word_seen = false;
        self.undo.push(before);
        if self.undo.len() > HISTORY_CAP {
            self.undo.remove(0);
        }
    }

    pub fn word_seen(&self) -> bool {
        self.word_seen
    }

    /// The step being typed now holds a word.
    pub fn mark_word(&mut self) {
        self.word_seen = true;
    }

    /// Whether an edit of `kind` now goes into the step already open, so it needs no snapshot.
    pub fn continues(&self, kind: EditKind, new_word: bool, now: Instant) -> bool {
        !self.undo.is_empty()
            && matches!(self.last, Some((k, at))
                if k == kind && kind != EditKind::Other && !new_word && now.duration_since(at) < UNDO_PAUSE)
    }

    /// An edit went into the open step: keep it open and drop the redo.
    pub fn touch(&mut self, kind: EditKind, now: Instant) {
        self.last = Some((kind, now));
        self.redo.clear();
    }

    /// The caret moved or the document was replaced: the next typing is a step of its own.
    pub fn break_run(&mut self) {
        self.last = None;
    }

    pub fn can_undo(&self) -> bool {
        !self.undo.is_empty()
    }

    pub fn can_redo(&self) -> bool {
        !self.redo.is_empty()
    }

    pub fn undo(&mut self, current: Snapshot) -> Option<Snapshot> {
        let prev = self.undo.pop()?;
        self.redo.push(current);
        self.last = None;
        Some(prev)
    }

    pub fn redo(&mut self, current: Snapshot) -> Option<Snapshot> {
        let next = self.redo.pop()?;
        self.undo.push(current);
        self.last = None;
        Some(next)
    }

    pub fn clear(&mut self) {
        *self = Self::default();
    }

    /// Blocks the server has named since a step was filed: the step keeps them under their new ids.
    pub fn remap(&mut self, real: &HashMap<String, String>) {
        if real.is_empty() {
            return;
        }
        for snap in self.undo.iter_mut().chain(self.redo.iter_mut()) {
            for b in &mut snap.blocks {
                if let Some(n) = real.get(&b.id) {
                    b.id = n.clone();
                }
            }
        }
    }
}

// ---- Saving ---------------------------------------------------------------------------------

/// Whether two block lists hold the same content (ids, types, looks, text and marks; not positions).
pub fn same_content(a: &[Block], b: &[Block]) -> bool {
    a.len() == b.len()
        && a.iter().zip(b).all(|(x, y)| {
            x.id == y.id
                && x.kind == y.kind
                && (x.kind != RichBlockKind::Heading || x.level == y.level)
                && x.list == y.list
                && x.checked == y.checked
                && x.look == y.look
                && x.picture == y.picture
                && normalize(x.spans.clone()) == normalize(y.spans.clone())
        })
}

fn kind_name(kind: RichBlockKind) -> Value {
    serde_json::to_value(kind).unwrap_or_else(|_| json!("paragraph"))
}

fn set_meta(node: &str, key: &str, value: Value) -> SceneOp {
    SceneOp::SetMeta {
        node: node.into(),
        key: key.into(),
        value,
    }
}

/// The meta of a new `ImageNode`.
fn picture_meta(b: &Block, picture: &Picture) -> Map<String, Value> {
    let mut meta = Map::new();
    if let Some(asset) = &picture.asset {
        meta.insert("asset".into(), json!(asset));
    }
    if let Some((w, h)) = picture.size {
        meta.insert("w".into(), json!(w));
        meta.insert("h".into(), json!(h));
    }
    for (key, value) in [("alt", &picture.alt), ("caption", &picture.caption)] {
        if !value.is_empty() {
            meta.insert(key.into(), json!(value));
        }
    }
    if b.look.align != Align::Left {
        meta.insert("align".into(), json!(b.look.align.as_str()));
    }
    if b.look.indent > 0 {
        meta.insert("indent".into(), json!(b.look.indent));
    }
    meta
}

/// The meta of a new block of the page.
fn create_meta(b: &Block) -> Map<String, Value> {
    if let Some(picture) = &b.picture {
        return picture_meta(b, picture);
    }
    let mut meta = Map::new();
    meta.insert("block".into(), kind_name(b.kind));
    if b.kind == RichBlockKind::Heading {
        meta.insert("level".into(), json!(b.level));
    }
    if b.list != ListStyle::Bullet {
        meta.insert("list".into(), json!(b.list.as_str()));
    }
    if b.checked {
        meta.insert("checked".into(), json!(true));
    }
    let look = b.look;
    if look.align != Align::Left {
        meta.insert("align".into(), json!(look.align.as_str()));
    }
    if look.indent > 0 {
        meta.insert("indent".into(), json!(look.indent));
    }
    if look.font != DocFont::Sans {
        meta.insert("font".into(), json!(look.font.as_str()));
    }
    if let Some(s) = look.size {
        meta.insert("size".into(), json!(s));
    }
    if look.divider {
        meta.insert("divider".into(), json!(true));
    }
    meta
}

/// The meta ops that turn `from` into `to` (the same block). A default clears its key, so a block
/// that was never styled reads exactly as before.
fn meta_ops(from: &Block, to: &Block) -> Vec<SceneOp> {
    let id = &from.id;
    let mut ops = Vec::new();
    if from.kind != to.kind {
        ops.push(set_meta(id, "block", kind_name(to.kind)));
    }
    if to.kind == RichBlockKind::Heading && (from.kind != to.kind || from.level != to.level) {
        ops.push(set_meta(id, "level", json!(to.level)));
    }
    if from.list != to.list {
        ops.push(set_meta(
            id,
            "list",
            if to.list == ListStyle::Bullet {
                Value::Null
            } else {
                json!(to.list.as_str())
            },
        ));
    }
    if from.checked != to.checked {
        ops.push(set_meta(
            id,
            "checked",
            if to.checked { json!(true) } else { Value::Null },
        ));
    }
    let (a, b) = (from.look, to.look);
    if a.align != b.align {
        ops.push(set_meta(
            id,
            "align",
            if b.align == Align::Left {
                Value::Null
            } else {
                json!(b.align.as_str())
            },
        ));
    }
    if a.indent != b.indent {
        ops.push(set_meta(
            id,
            "indent",
            if b.indent == 0 {
                Value::Null
            } else {
                json!(b.indent)
            },
        ));
    }
    if a.font != b.font {
        ops.push(set_meta(
            id,
            "font",
            if b.font == DocFont::Sans {
                Value::Null
            } else {
                json!(b.font.as_str())
            },
        ));
    }
    if a.size != b.size {
        ops.push(set_meta(
            id,
            "size",
            b.size.map_or(Value::Null, |s| json!(s)),
        ));
    }
    if a.divider != b.divider {
        ops.push(set_meta(
            id,
            "divider",
            if b.divider { json!(true) } else { Value::Null },
        ));
    }
    if let (Some(a), Some(b)) = (&from.picture, &to.picture) {
        // A picture is only aligned, indented and described.
        ops.retain(
            |op| matches!(op, SceneOp::SetMeta { key, .. } if key == "align" || key == "indent"),
        );
        for (key, old, new) in [("alt", &a.alt, &b.alt), ("caption", &a.caption, &b.caption)] {
            if old != new {
                let value = if new.is_empty() {
                    Value::Null
                } else {
                    json!(new)
                };
                ops.push(set_meta(id, key, value));
            }
        }
    }
    ops
}

type Cut<'a> = (usize, usize, &'a Map<String, Value>);

fn cuts(spans: &[Span]) -> Vec<Cut<'_>> {
    let mut at = 0;
    spans
        .iter()
        .map(|s| {
            let n = s.text.chars().count();
            let r = (at, at + n, &s.marks);
            at += n;
            r
        })
        .collect()
}

/// The mark ops that turn spans `have` into spans `want` (the same text): one op per run where a
/// mark differs, so an untouched mark is not written again.
fn mark_ops(node: &str, have: &[Span], want: &[Span]) -> Vec<SceneOp> {
    let (a, b) = (cuts(have), cuts(want));
    let mut points: Vec<usize> = a.iter().chain(&b).flat_map(|(s, e, _)| [*s, *e]).collect();
    points.sort_unstable();
    points.dedup();
    fn at<'a>(cuts: &[Cut<'a>], x: usize) -> Option<&'a Map<String, Value>> {
        cuts.iter().find(|(s, e, _)| *s <= x && x < *e).map(|c| c.2)
    }
    let empty = Map::new();
    let mut ops: Vec<SceneOp> = Vec::new();
    let mut last: HashMap<String, usize> = HashMap::new();
    for w in points.windows(2) {
        let (s, e) = (w[0], w[1]);
        let (ma, mb) = (at(&a, s).unwrap_or(&empty), at(&b, s).unwrap_or(&empty));
        let keys: std::collections::BTreeSet<&String> = ma.keys().chain(mb.keys()).collect();
        for key in keys {
            let (va, vb) = (ma.get(key), mb.get(key));
            if va == vb {
                continue;
            }
            let value = vb.cloned().unwrap_or(Value::Null);
            // A run that continues with the same key and value extends the op before it.
            if let Some(&i) = last.get(key) {
                if let SceneOp::Mark { end, value: v, .. } = &mut ops[i] {
                    if *end == s && *v == value {
                        *end = e;
                        continue;
                    }
                }
            }
            last.insert(key.clone(), ops.len());
            ops.push(SceneOp::Mark {
                node: node.into(),
                start: s,
                end: e,
                key: key.clone(),
                value,
            });
        }
    }
    ops
}

/// The ops one block needs to go from `from` to `to`.
fn block_ops(from: &Block, to: &Block) -> Vec<SceneOp> {
    let mut ops = meta_ops(from, to);
    let (old, new) = (text_of(from), text_of(to));
    let mut spans = from.spans.clone();
    if let Some((pos, delete, insert)) = notes::diff_edit(&old, &new) {
        spans = notes::apply_edit(&spans, pos, delete, &insert);
        ops.push(SceneOp::EditText {
            node: from.id.clone(),
            pos,
            delete,
            insert,
        });
    }
    ops.extend(mark_ops(&from.id, &spans, &to.spans));
    ops
}

/// What one group of ops does to the blocks the server holds.
#[derive(Debug, Clone)]
pub enum Step {
    Delete(String),
    Change(Block),
    /// A new block, still under its "~" name, and its client id.
    Create(Block, String),
}

/// Ops that must be sent in one write, all on one block.
#[derive(Debug, Clone)]
pub struct Group {
    pub ops: Vec<SceneOp>,
    pub step: Step,
}

/// The groups that write the difference, in the order to send.
#[derive(Debug, Clone)]
pub struct SyncPlan {
    pub groups: Vec<Group>,
}

impl SyncPlan {
    pub fn is_empty(&self) -> bool {
        self.groups.is_empty()
    }

    pub fn op_count(&self) -> usize {
        self.groups.iter().map(|g| g.ops.len()).sum()
    }
}

/// The ops that turn `base` (the blocks the server holds, with their child positions) into `local`,
/// both the blocks of `page`. `seq` numbers the client ids so no two writes share one.
pub fn plan_sync(page: &str, base: &[Block], local: &[Block], seq: &mut u64) -> SyncPlan {
    let mut groups: Vec<Group> = Vec::new();
    let by_id: HashMap<&str, &Block> = base.iter().map(|b| (b.id.as_str(), b)).collect();
    let kept: std::collections::HashSet<&str> = local.iter().map(|b| b.id.as_str()).collect();
    // The child position of every block the server holds, as the plan changes them.
    let mut pos: HashMap<String, usize> = base.iter().map(|b| (b.id.clone(), b.pos)).collect();
    for b in base.iter().filter(|b| !kept.contains(b.id.as_str())) {
        let gone = pos.remove(&b.id).unwrap_or(b.pos);
        for p in pos.values_mut().filter(|p| **p > gone) {
            *p -= 1;
        }
        groups.push(Group {
            ops: vec![SceneOp::Delete { node: b.id.clone() }],
            step: Step::Delete(b.id.clone()),
        });
    }
    let first_kept = local
        .iter()
        .find_map(|b| by_id.contains_key(b.id.as_str()).then(|| pos[&b.id]));
    let mut prev: Option<usize> = None;
    for b in local {
        match by_id.get(b.id.as_str()) {
            Some(old) => {
                let ops = block_ops(old, b);
                if !ops.is_empty() {
                    groups.push(Group {
                        ops,
                        step: Step::Change(b.clone()),
                    });
                }
                prev = Some(pos[&b.id]);
            }
            None => {
                *seq += 1;
                let client = format!("t{seq}");
                let at = match (prev, first_kept) {
                    (Some(p), _) => p + 1,
                    (None, Some(f)) => f,
                    (None, None) => 0,
                };
                for p in pos.values_mut().filter(|p| **p >= at) {
                    *p += 1;
                }
                let text = text_of(b);
                let mut ops = vec![SceneOp::Create {
                    kind: if is_picture(b) {
                        SceneNodeKind::ImageNode
                    } else {
                        SceneNodeKind::RichBlock
                    },
                    parent: Some(page.into()),
                    index: Some(at),
                    client_id: Some(client.clone()),
                    meta: create_meta(b),
                    text: (!text.is_empty()).then(|| text.clone()),
                }];
                let reference = format!("{}{client}", '$');
                let plain = if text.is_empty() {
                    Vec::new()
                } else {
                    vec![Span::plain(&text)]
                };
                ops.extend(mark_ops(&reference, &plain, &b.spans));
                pos.insert(b.id.clone(), at);
                prev = Some(at);
                let mut made = b.clone();
                made.pos = at;
                groups.push(Group {
                    ops,
                    step: Step::Create(made, client),
                });
            }
        }
    }
    SyncPlan { groups }
}

/// Moves `base` on by the steps of a stored write. `made` has the real id of each client id; returns
/// the real id of each "~" name.
pub fn advance(
    base: &mut Vec<Block>,
    steps: &[Step],
    made: &HashMap<String, String>,
) -> HashMap<String, String> {
    let mut real = HashMap::new();
    for step in steps {
        match step {
            Step::Delete(id) => {
                if let Some(i) = base.iter().position(|b| b.id == *id) {
                    let gone = base.remove(i).pos;
                    for b in base.iter_mut().filter(|b| b.pos > gone) {
                        b.pos -= 1;
                    }
                }
            }
            Step::Change(to) => {
                if let Some(b) = base.iter_mut().find(|b| b.id == to.id) {
                    let pos = b.pos;
                    *b = to.clone();
                    b.pos = pos;
                }
            }
            Step::Create(new, client) => {
                for b in base.iter_mut().filter(|b| b.pos >= new.pos) {
                    b.pos += 1;
                }
                let mut new = new.clone();
                if let Some(id) = made.get(client) {
                    real.insert(std::mem::replace(&mut new.id, id.clone()), id.clone());
                }
                base.push(new);
            }
        }
    }
    base.sort_by_key(|b| b.pos);
    real
}

/// Cuts a plan into writes of at most `max` ops each (a group is never cut, so a block created in a
/// write is always marked in the same one).
pub fn chunk_groups(groups: Vec<Group>, max: usize) -> Vec<Vec<Group>> {
    let mut out: Vec<Vec<Group>> = Vec::new();
    let mut len = 0;
    for g in groups {
        len += g.ops.len();
        match out.last_mut() {
            Some(last) if len <= max => last.push(g),
            _ => {
                len = g.ops.len();
                out.push(vec![g]);
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::notebooks_model::{apply_local_ordered, create_document_ops, empty_scene};
    use cboard_notes::model::SceneResponse;

    fn blk(id: &str, text: &str) -> Block {
        Block {
            id: id.into(),
            kind: RichBlockKind::Paragraph,
            spans: if text.is_empty() {
                Vec::new()
            } else {
                vec![Span::plain(text)]
            },
            pos: 0,
            level: 1,
            list: ListStyle::Bullet,
            checked: false,
            x: None,
            y: None,
            w: None,
            look: BlockLook::default(),
            picture: None,
        }
    }

    fn bold(text: &str) -> Span {
        let mut s = Span::plain(text);
        s.marks.insert("bold".into(), json!(true));
        s
    }

    fn texts(blocks: &[Block]) -> Vec<String> {
        blocks.iter().map(text_of).collect()
    }

    fn doc(texts: &[&str]) -> Vec<Block> {
        texts
            .iter()
            .enumerate()
            .map(|(i, t)| {
                let mut b = blk(&format!("{i}@1"), t);
                b.pos = i;
                b
            })
            .collect()
    }

    #[test]
    fn stops_step_over_tokens_accents_and_words() {
        let t = "ab [[cite:xyz]] cd";
        assert_eq!(next_stop(t, 3), 15, "a token is one stop");
        assert_eq!(prev_stop(t, 15), 3);
        assert_eq!(snap(t, 8, true), 15);
        assert_eq!(snap(t, 8, false), 3);
        assert_eq!(snap_nearest(t, 5), 3);
        assert_eq!(snap_nearest(t, 13), 15);
        let e = "e\u{301}x";
        assert_eq!(next_stop(e, 0), 3, "an accent rides on its letter");
        assert_eq!(prev_stop(e, 3), 0);
        let w = "foo  bar, baz";
        assert_eq!(next_word(w, 0), 5);
        assert_eq!(next_word(w, 5), 8);
        assert_eq!(prev_word(w, 13), 10);
        assert_eq!(prev_word(w, 10), 8);
        assert_eq!(prev_word(w, 5), 0);
        assert_eq!(word_at(w, 1), 0..3);
        assert_eq!(word_at(w, 5), 5..8);
        assert_eq!(word_at("a [[cite:x]] b", 5), 2..12, "a token is a word");
    }

    #[test]
    fn enter_splits_mid_line_and_keeps_the_tail_marks_type_and_look() {
        let mut blocks = doc(&["Hello brave world"]);
        blocks[0].spans = vec![Span::plain("Hello "), bold("brave"), Span::plain(" world")];
        blocks[0].look.align = Align::Center;
        let mut ids = TempIds::default();
        let at = split_at(&mut blocks, Pos::new(0, 8), &mut ids);
        assert_eq!(at, Pos::new(1, 0));
        assert_eq!(texts(&blocks), ["Hello br", "ave world"]);
        assert_eq!(blocks[1].spans, vec![bold("ave"), Span::plain(" world")]);
        assert_eq!(blocks[1].look.align, Align::Center);
        assert!(is_temp(&blocks[1].id) && !is_temp(&blocks[0].id));
        // A heading continues as a paragraph; a numbered item continues numbered.
        let mut h = doc(&["Title text"]);
        set_type(&mut h[0], DocBlock::Heading(2));
        split_at(&mut h, Pos::new(0, 5), &mut ids);
        assert_eq!(DocBlock::of(&h[1]), DocBlock::Paragraph);
        let mut n = doc(&["one"]);
        set_type(&mut n[0], DocBlock::Numbered);
        split_at(&mut n, Pos::new(0, 3), &mut ids);
        assert_eq!(DocBlock::of(&n[1]), DocBlock::Numbered);
        // Enter at the start of a block with text opens an empty block above it.
        let mut s = doc(&["text"]);
        let at = split_at(&mut s, Pos::new(0, 0), &mut ids);
        assert_eq!(texts(&s), ["", "text"]);
        assert_eq!(at, Pos::new(1, 0));
        assert_eq!(s[1].id, "0@1", "the text keeps its block");
    }

    #[test]
    fn backspace_joins_steps_back_and_removes_a_rule() {
        let mut blocks = doc(&["Hello ", "world"]);
        blocks[1].spans = vec![bold("world")];
        let at = backspace(&mut blocks, Sel::caret(Pos::new(1, 0))).unwrap();
        assert_eq!(at, Pos::new(0, 6));
        assert_eq!(texts(&blocks), ["Hello world"]);
        assert_eq!(blocks[0].spans, vec![Span::plain("Hello "), bold("world")]);
        // The first block has nothing above it.
        assert!(backspace(&mut blocks, Sel::caret(Pos::new(0, 0))).is_none());
        // A heading, an indented list item and an empty quote step back before they join.
        let mut h = doc(&["a", "Title"]);
        set_type(&mut h[1], DocBlock::Heading(1));
        assert_eq!(
            backspace(&mut h, Sel::caret(Pos::new(1, 0))),
            Some(Pos::new(0, 1))
        );
        assert_eq!(
            texts(&h),
            ["aTitle"],
            "a heading with text and a block above joins it"
        );
        let mut e = doc(&["a", ""]);
        set_type(&mut e[1], DocBlock::Heading(1));
        assert_eq!(
            backspace(&mut e, Sel::caret(Pos::new(1, 0))),
            Some(Pos::new(1, 0))
        );
        assert_eq!(DocBlock::of(&e[1]), DocBlock::Paragraph);
        let mut l = doc(&["a", "item"]);
        set_type(&mut l[1], DocBlock::List);
        l[1].look.indent = 1;
        backspace(&mut l, Sel::caret(Pos::new(1, 0)));
        assert_eq!((l[1].look.indent, DocBlock::of(&l[1])), (0, DocBlock::List));
        backspace(&mut l, Sel::caret(Pos::new(1, 0)));
        assert_eq!(DocBlock::of(&l[1]), DocBlock::Paragraph);
        // A rule above goes.
        let mut r = doc(&["a", "", "b"]);
        r[1].look.divider = true;
        assert_eq!(
            backspace(&mut r, Sel::caret(Pos::new(2, 0))),
            Some(Pos::new(1, 0))
        );
        assert_eq!(texts(&r), ["a", "b"]);
        // Backspace inside text deletes one character; a token goes whole.
        let mut c = doc(&["xy [[cite:q]]"]);
        let at = backspace(&mut c, Sel::caret(Pos::new(0, 13))).unwrap();
        assert_eq!((texts(&c)[0].as_str(), at), ("xy ", Pos::new(0, 3)));
    }

    #[test]
    fn a_selection_across_blocks_deletes_as_one_and_joins_its_ends() {
        let mut blocks = doc(&["alpha beta", "gamma", "delta epsilon"]);
        blocks[2].spans = vec![Span::plain("delta "), bold("epsilon")];
        set_type(&mut blocks[1], DocBlock::Quote);
        let sel = Sel {
            anchor: Pos::new(0, 6),
            head: Pos::new(2, 6),
        };
        let at = backspace(&mut blocks, sel).unwrap();
        assert_eq!(at, Pos::new(0, 6));
        assert_eq!(texts(&blocks), ["alpha epsilon"]);
        assert_eq!(
            blocks[0].spans,
            vec![Span::plain("alpha "), bold("epsilon")]
        );
        assert_eq!(blocks[0].id, "0@1");
        // Whole-document delete leaves one empty block.
        let mut all = doc(&["a", "b", "c"]);
        let end = doc_end(&all);
        let at = delete_range(&mut all, doc_start(), end);
        assert_eq!((texts(&all), at), (vec![String::new()], Pos::new(0, 0)));
        // Delete at the end of a block takes the next one in.
        let mut d = doc(&["ab", "cd"]);
        assert_eq!(
            delete_forward(&mut d, Sel::caret(Pos::new(0, 2))),
            Some(Pos::new(0, 2))
        );
        assert_eq!(texts(&d), ["abcd"]);
        assert!(delete_forward(&mut d, Sel::caret(Pos::new(0, 4))).is_none());
    }

    #[test]
    fn a_multi_line_paste_splits_into_blocks_and_typed_text_takes_the_marks_before_it() {
        let mut ids = TempIds::default();
        let mut blocks = doc(&["startend"]);
        let at = insert_text(&mut blocks, Pos::new(0, 5), "A\nB\r\nC", None, &mut ids);
        assert_eq!(texts(&blocks), ["startA", "B", "Cend"]);
        assert_eq!(at, Pos::new(2, 1));
        // A pasted blank line makes a blank block.
        let mut b = doc(&["x"]);
        insert_text(&mut b, Pos::new(0, 1), "\n\ny", None, &mut ids);
        assert_eq!(texts(&b), ["x", "", "y"]);
        // Typing after bold stays bold; a caret toggle overrides it.
        let mut m = doc(&["go"]);
        m[0].spans = vec![bold("go")];
        insert_text(&mut m, Pos::new(0, 2), "!", None, &mut ids);
        assert_eq!(m[0].spans, vec![bold("go!")]);
        let mut off = Map::new();
        off.insert("italic".into(), json!(true));
        insert_text(&mut m, Pos::new(0, 3), "?", Some(&off), &mut ids);
        assert_eq!(text_of(&m[0]), "go!?");
        assert!(
            !notes::has_mark(&m[0].spans, 3, 4, "bold"),
            "bold was toggled off"
        );
        assert!(notes::has_mark(&m[0].spans, 3, 4, "italic"));
        // Typing over a rule makes it a paragraph again.
        let mut r = doc(&[""]);
        r[0].look.divider = true;
        insert_text(&mut r, Pos::new(0, 0), "q", None, &mut ids);
        assert!(!r[0].look.divider);
    }

    #[test]
    fn marks_toggle_over_a_selection_that_spans_blocks_and_read_back() {
        let mut blocks = doc(&["one two", "three"]);
        let sel = Sel {
            anchor: Pos::new(0, 4),
            head: Pos::new(1, 3),
        };
        assert!(toggle_mark(&mut blocks, sel, Mark::Bold, None));
        assert!(all_have(&blocks, sel, "bold"));
        assert_eq!(marks_at(&blocks, sel), vec![Mark::Bold]);
        assert!(
            toggle_mark(&mut blocks, sel, Mark::Bold, None),
            "all bold: off"
        );
        assert!(!all_have(&blocks, sel, "bold"));
        // A link needs an address; a bare caret changes nothing.
        assert!(!toggle_mark(&mut blocks, sel, Mark::Link, None));
        assert!(toggle_mark(
            &mut blocks,
            sel,
            Mark::Link,
            Some("https://a.io")
        ));
        assert!(!toggle_mark(
            &mut blocks,
            Sel::caret(Pos::new(0, 1)),
            Mark::Bold,
            None
        ));
        set_mark(&mut blocks, sel, "color", &json!("#dc2626"));
        assert_eq!(
            uniform_value(&blocks, sel, "color").as_deref(),
            Some("#dc2626")
        );
        assert!(clear_marks(&mut blocks, sel));
        assert!(marks_at(&blocks, sel).is_empty());
    }

    #[test]
    fn undo_groups_a_word_of_typing_and_makes_structure_a_step_of_its_own() {
        let mut h = History::default();
        let snap = |n: usize| Snapshot {
            blocks: doc(&[&"x".repeat(n)]),
            sel: Sel::caret(Pos::new(0, n)),
        };
        let t0 = Instant::now();
        h.record(snap(0), EditKind::Typing, false, t0);
        h.record(snap(1), EditKind::Typing, false, t0);
        h.record(snap(2), EditKind::Typing, true, t0);
        h.record(snap(3), EditKind::Other, false, t0);
        assert!(h.can_undo() && !h.can_redo());
        assert_eq!(
            h.undo(snap(4)).unwrap(),
            snap(3),
            "structure is its own step"
        );
        assert_eq!(
            h.undo(snap(3)).unwrap(),
            snap(2),
            "a new word started a step"
        );
        assert_eq!(
            h.undo(snap(2)).unwrap(),
            snap(0),
            "the first word is one step"
        );
        assert!(!h.can_undo());
        assert_eq!(h.redo(snap(0)).unwrap(), snap(2));
        // A pause ends the step too.
        let mut p = History::default();
        p.record(snap(0), EditKind::Typing, false, t0);
        p.record(snap(1), EditKind::Typing, false, t0 + UNDO_PAUSE * 2);
        assert_eq!(p.undo(snap(2)).unwrap(), snap(1));
        assert_eq!(p.undo(snap(1)).unwrap(), snap(0));
    }

    fn photo(alt: &str) -> Picture {
        Picture {
            asset: Some("ab".repeat(32)),
            size: Some((40, 30)),
            alt: alt.into(),
            ..Picture::default()
        }
    }

    fn shape(blocks: &[Block]) -> Vec<String> {
        blocks
            .iter()
            .map(|b| match &b.picture {
                Some(p) => format!("<{}>", p.alt),
                None => text_of(b),
            })
            .collect()
    }

    fn with_picture(texts: &[&str], at: usize) -> Vec<Block> {
        let mut blocks = doc(texts);
        let mut b = blk("p@1", "");
        b.picture = Some(Box::new(photo("p")));
        blocks.insert(at, b);
        blocks
    }

    #[test]
    fn a_picture_goes_in_after_the_block_at_the_caret_with_a_place_to_write_after_it() {
        let mut ids = TempIds::default();
        let mut blocks = doc(&["one", "two"]);
        let at = insert_picture(&mut blocks, 0, photo("p"), &mut ids);
        assert_eq!(
            (shape(&blocks), at),
            (
                vec!["one".into(), "<p>".into(), "two".into()],
                Pos::new(2, 0)
            )
        );
        let mut blocks = doc(&["one"]);
        let at = insert_picture(&mut blocks, 0, photo("p"), &mut ids);
        assert_eq!(
            (shape(&blocks), at),
            (vec!["one".into(), "<p>".into(), "".into()], Pos::new(2, 0))
        );
        // An empty line becomes the place after the picture.
        let mut blocks = doc(&["one", "", "two"]);
        let at = insert_picture(&mut blocks, 1, photo("p"), &mut ids);
        assert_eq!(shape(&blocks), ["one", "<p>", "", "two"]);
        assert_eq!(at, Pos::new(2, 0));
    }

    #[test]
    fn writing_at_a_picture_goes_below_it_and_never_into_it() {
        let mut ids = TempIds::default();
        let mut blocks = with_picture(&["one"], 1);
        let at = split_at(&mut blocks, Pos::new(1, 0), &mut ids);
        assert_eq!(
            (shape(&blocks), at),
            (vec!["one".into(), "<p>".into(), "".into()], Pos::new(2, 0))
        );
        let mut blocks = with_picture(&["one"], 0);
        let at = insert_text(&mut blocks, Pos::new(0, 0), "hi\nthere", None, &mut ids);
        assert_eq!(shape(&blocks), ["<p>", "hi", "there", "one"]);
        assert_eq!(at, Pos::new(2, 5));
    }

    #[test]
    fn the_keyboard_selects_a_picture_first_and_then_deletes_it() {
        let gone = |blocks: &mut Vec<Block>, at: Pos, back: bool| {
            let sel = Sel::caret(at);
            let to = if back {
                backspace(blocks, sel)
            } else {
                delete_forward(blocks, sel)
            };
            (shape(blocks), to)
        };
        // On the picture: it goes.
        let mut b = with_picture(&["one", "two"], 1);
        assert_eq!(
            gone(&mut b, Pos::new(1, 0), true),
            (vec!["one".into(), "two".into()], Some(Pos::new(0, 3)))
        );
        let mut b = with_picture(&["one", "two"], 1);
        assert_eq!(
            gone(&mut b, Pos::new(1, 0), false),
            (vec!["one".into(), "two".into()], Some(Pos::new(1, 0)))
        );
        let mut b = with_picture(&[], 0);
        assert_eq!(
            gone(&mut b, Pos::new(0, 0), true).0,
            [""],
            "a document keeps a block"
        );
        // Beside it: it is selected, and an empty line in between is removed.
        let mut b = with_picture(&["one", "two"], 1);
        assert_eq!(
            gone(&mut b, Pos::new(2, 0), true),
            (
                vec!["one".into(), "<p>".into(), "two".into()],
                Some(Pos::new(1, 0))
            )
        );
        assert_eq!(
            gone(&mut b, Pos::new(0, 3), false),
            (
                vec!["one".into(), "<p>".into(), "two".into()],
                Some(Pos::new(1, 0))
            )
        );
        let mut b = with_picture(&["one", ""], 1);
        assert_eq!(
            gone(&mut b, Pos::new(2, 0), true),
            (vec!["one".into(), "<p>".into()], Some(Pos::new(1, 0)))
        );
        let mut b = with_picture(&["", "two"], 1);
        assert_eq!(
            gone(&mut b, Pos::new(0, 0), false),
            (vec!["<p>".into(), "two".into()], Some(Pos::new(0, 0)))
        );
    }

    #[test]
    fn copied_blocks_with_pictures_go_back_in_as_they_were() {
        let mut ids = TempIds::default();
        let source = with_picture(&["one", "two"], 1);
        let part = blocks_between(&source, Pos::new(0, 1), Pos::new(2, 2));
        assert_eq!(shape(&part), ["ne", "<p>", "tw"]);
        let alone = blocks_between(&source, Pos::new(1, 0), Pos::new(1, 0));
        assert_eq!(shape(&alone), ["<p>"]);
        assert_eq!(
            shape(&blocks_between(&source, Pos::new(0, 1), Pos::new(0, 2))),
            ["n"]
        );

        let mut put = |texts: &[&str], at: Pos, copied: &[Block]| {
            let mut blocks = doc(texts);
            let caret = insert_blocks(&mut blocks, at, copied, &mut ids);
            let mut seen = std::collections::HashSet::new();
            assert!(blocks.iter().all(|b| seen.insert(b.id.clone())));
            (shape(&blocks).join("|"), caret)
        };
        assert_eq!(
            put(&["abcd"], Pos::new(0, 2), &part),
            ("abne|<p>|twcd".into(), Pos::new(2, 2))
        );
        assert_eq!(
            put(&[""], Pos::new(0, 0), &part),
            ("ne|<p>|tw".into(), Pos::new(2, 2))
        );
        assert_eq!(
            put(&["abcd"], Pos::new(0, 2), &alone),
            ("ab|<p>|cd".into(), Pos::new(2, 0))
        );
        assert_eq!(
            put(&["ab"], Pos::new(0, 2), &alone),
            ("ab|<p>|".into(), Pos::new(2, 0))
        );
        assert_eq!(
            put(&["", "x"], Pos::new(0, 0), &alone),
            ("<p>||x".into(), Pos::new(1, 0))
        );
        // At a picture they go below it.
        let mut blocks = with_picture(&["x"], 0);
        let caret = insert_blocks(&mut blocks, Pos::new(0, 0), &part, &mut ids);
        assert_eq!(shape(&blocks), ["<p>", "ne", "<p>", "tw", "x"]);
        assert_eq!(caret, Pos::new(3, 2));
        assert_eq!(
            insert_blocks(&mut blocks, Pos::new(1, 0), &[], &mut ids),
            Pos::new(1, 0)
        );
    }

    #[test]
    fn a_selection_over_pictures_takes_them_with_it() {
        let mut b = with_picture(&["one", "two"], 1);
        delete_range(&mut b, Pos::new(0, 1), Pos::new(2, 1));
        assert_eq!(shape(&b), ["owo"]);
        let mut b = with_picture(&["one"], 0);
        delete_range(&mut b, Pos::new(0, 0), Pos::new(1, 1));
        assert_eq!(shape(&b), ["ne"]);
        let mut b = with_picture(&["one"], 1);
        delete_range(&mut b, Pos::new(0, 1), Pos::new(1, 0));
        assert_eq!(shape(&b), ["o"]);
        let mut b = with_picture(&[], 0);
        b.extend(with_picture(&["mid"], 1));
        delete_range(&mut b, Pos::new(0, 0), Pos::new(2, 0));
        assert_eq!(shape(&b), [""]);
    }

    #[test]
    fn saving_a_picture_its_words_and_its_removal_reads_back_as_shown() {
        let got = saves_as_shown(&["Alpha", "Bravo"], |b, ids| {
            insert_picture(b, 0, photo("first"), ids);
        });
        assert_eq!(shape(&got), ["Alpha", "<first>", "Bravo"]);
        assert_eq!(got[1].picture.as_deref(), Some(&photo("first")));

        // Save, then change its words, delete it, and bring it back as undo does.
        let (mut scene, nb, page, mut seq) = scene_with(&["Alpha"]);
        let mut save = |base: &[Block], local: &[Block]| {
            let plan = plan_sync(&page, base, local, &mut seq);
            let ops: Vec<SceneOp> = plan.groups.into_iter().flat_map(|g| g.ops).collect();
            let ops = serde_json::to_value(ops).unwrap();
            apply_local_ordered(&mut scene, &ops, &mut seq).unwrap();
            read(&scene, &nb)
        };
        let mut ids = TempIds::default();
        let start = save(&[], &[]);
        let mut local = start.clone();
        insert_picture(&mut local, 0, photo("x"), &mut ids);
        let with = save(&start, &local);
        let mut local = with.clone();
        let p = local[1].picture.as_mut().unwrap();
        (p.alt, p.caption) = ("A cat".into(), "Tom".into());
        local[1].look.align = Align::Center;
        let named = save(&with, &local);
        assert!(same_content(&named, &local), "{named:#?}");
        let mut local = named.clone();
        backspace(&mut local, Sel::caret(Pos::new(1, 0)));
        let without = save(&named, &local);
        assert_eq!(shape(&without), ["Alpha", ""]);
        let back = save(&without, &named);
        assert_eq!(shape(&back), ["Alpha", "<A cat>", ""]);
        assert_eq!(back[1].picture, named[1].picture);
        assert_eq!(back[1].look, named[1].look);
    }

    // ---- The plan writes what the screen shows ----------------------------------------------

    fn scene_with(texts: &[&str]) -> (SceneResponse, String, String, u64) {
        let mut scene = empty_scene();
        let mut seq = 0;
        let named =
            crate::notebooks_model::apply_local(&mut scene, &create_document_ops("D"), &mut seq)
                .unwrap();
        let nb = named["nb"].clone();
        let page = scene
            .nodes
            .iter()
            .find(|n| n.kind == "SpatialCanvas")
            .unwrap()
            .id
            .clone();
        for (i, t) in texts.iter().enumerate() {
            let ops = json!([{"op": "create", "kind": "RichBlock", "parent": page, "index": i,
                "meta": {"block": "paragraph"}, "text": t}]);
            apply_local_ordered(&mut scene, &ops, &mut seq).unwrap();
        }
        (scene, nb, page, seq)
    }

    fn read(scene: &SceneResponse, nb: &str) -> Vec<Block> {
        notes::pages_of(scene, nb).remove(0).blocks
    }

    /// Edits the document locally, plans the save, applies the plan to the scene and checks that the
    /// scene reads back as what the screen showed (positions included).
    fn saves_as_shown(
        texts: &[&str],
        edit: impl FnOnce(&mut Vec<Block>, &mut TempIds),
    ) -> Vec<Block> {
        let (mut scene, nb, page, mut seq) = scene_with(texts);
        let base = read(&scene, &nb);
        let mut local = base.clone();
        let mut ids = TempIds::default();
        edit(&mut local, &mut ids);
        let mut want = base.clone();
        let mut names = HashMap::new();
        // Each write moves the base to what the scene then holds.
        for write in chunk_groups(plan_sync(&page, &base, &local, &mut seq).groups, 3) {
            let ops: Vec<&SceneOp> = write.iter().flat_map(|g| &g.ops).collect();
            let ops = serde_json::to_value(ops).unwrap();
            let made = apply_local_ordered(&mut scene, &ops, &mut seq).unwrap();
            let made = made
                .into_iter()
                .filter_map(|c| Some((c.client_id?, c.node_id)));
            let steps: Vec<Step> = write.into_iter().map(|g| g.step).collect();
            names.extend(advance(&mut want, &steps, &made.collect()));
            let got = read(&scene, &nb);
            assert!(same_content(&want, &got), "want {want:#?}\ngot  {got:#?}");
        }
        for b in &mut local {
            if let Some(id) = names.get(&b.id) {
                b.id = id.clone();
            }
        }
        assert!(same_content(&want, &local), "all of the edit is written");
        let got = read(&scene, &nb);
        assert!(
            same_content(&want, &got),
            "the scene does not read back as the screen showed:\nwant {want:#?}\ngot  {got:#?}"
        );
        assert_eq!(
            want.iter().map(|b| b.pos).collect::<Vec<_>>(),
            got.iter().map(|b| b.pos).collect::<Vec<_>>(),
            "child positions"
        );
        got
    }

    #[test]
    fn saving_an_enter_a_join_and_typing_reads_back_as_shown() {
        let got = saves_as_shown(&["Alpha", "Bravo", "Charlie"], |b, ids| {
            let at = split_at(b, Pos::new(1, 2), ids);
            insert_text(b, at, "XY", None, ids);
        });
        assert_eq!(texts(&got), ["Alpha", "Br", "XYavo", "Charlie"]);
        let got = saves_as_shown(&["Alpha", "Bravo", "Charlie"], |b, _| {
            backspace_at_start(b, 1);
        });
        assert_eq!(texts(&got), ["AlphaBravo", "Charlie"]);
        let got = saves_as_shown(&["Alpha", "Bravo", "Charlie"], |b, ids| {
            delete_range(b, Pos::new(0, 3), Pos::new(2, 4));
            insert_text(b, Pos::new(0, 3), "!", None, ids);
        });
        assert_eq!(texts(&got), ["Alp!lie"]);
    }

    #[test]
    fn saving_marks_types_looks_and_a_pasted_block_reads_back_as_shown() {
        let got = saves_as_shown(&["one two three", "four"], |b, ids| {
            let sel = Sel {
                anchor: Pos::new(0, 4),
                head: Pos::new(1, 2),
            };
            toggle_mark(b, sel, Mark::Bold, None);
            set_mark(b, sel, "color", &json!("#2563eb"));
            set_type(&mut b[1], DocBlock::Numbered);
            b[0].look.align = Align::Center;
            b[1].look.indent = 2;
            b[1].look.size = Some(18);
            let at = insert_text(b, Pos::new(1, 4), "\nnew *line*\nlast", None, ids);
            assert_eq!(at.block, 3);
            b[2].look.divider = false;
            set_type(&mut b[3], DocBlock::Heading(2));
        });
        assert_eq!(texts(&got), ["one two three", "four", "new *line*", "last"]);
        assert_eq!(DocBlock::of(&got[1]), DocBlock::Numbered);
        assert_eq!(DocBlock::of(&got[3]), DocBlock::Heading(2));
        assert_eq!(got[0].look.align, Align::Center);
        assert!(notes::has_mark(&got[0].spans, 4, 13, "bold"));
        assert!(!notes::has_mark(&got[0].spans, 0, 4, "bold"));
        // A second save of an unchanged document writes nothing.
        let (scene, nb, page, mut seq) = scene_with(&["a", "b"]);
        let base = read(&scene, &nb);
        assert!(plan_sync(&page, &base, &base.clone(), &mut seq).is_empty());
    }

    #[test]
    fn saving_a_rule_and_a_new_first_block_and_a_ticked_task() {
        let got = saves_as_shown(&["a", "b"], |b, ids| {
            let mut rule = blank(ids.next());
            rule.look.divider = true;
            b.insert(1, rule);
            b.insert(0, blank(ids.next()));
            set_type(&mut b[3], DocBlock::Task);
            b[3].checked = true;
        });
        assert_eq!(got.len(), 4);
        assert!(got[2].look.divider && got[0].spans.is_empty());
        assert!(got[3].checked && DocBlock::of(&got[3]) == DocBlock::Task);
        // Emptying a document keeps a block to write in.
        let mut ids = TempIds::default();
        let mut gone: Vec<Block> = Vec::new();
        ensure_block(&mut gone, &mut ids);
        assert_eq!(gone.len(), 1);
    }

    #[test]
    fn plan_ops_stay_under_the_server_limit_when_chunked() {
        let (scene, nb, page, mut seq) = scene_with(&[]);
        let base = read(&scene, &nb);
        let mut ids = TempIds::default();
        let local: Vec<Block> = (0..400)
            .map(|i| {
                let mut b = blank(ids.next());
                b.spans = vec![Span::plain(&format!("line {i}")), bold("!")];
                b
            })
            .collect();
        let plan = plan_sync(&page, &base, &local, &mut seq);
        assert!(plan.op_count() > 500);
        let count = plan.op_count();
        let chunks: Vec<usize> = chunk_groups(plan.groups, 500)
            .iter()
            .map(|c| c.iter().map(|g| g.ops.len()).sum())
            .collect();
        assert!(chunks.iter().all(|c| *c <= 500) && chunks.len() > 1);
        assert_eq!(chunks.iter().sum::<usize>(), count);
    }
}
