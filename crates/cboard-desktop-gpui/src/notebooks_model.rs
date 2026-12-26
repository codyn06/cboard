//! Pure state and op builders of the Notebooks surface (M3b): no GPUI, no I/O. The list, page and
//! block rules come from `cboard_notes::notes` so the native and web clients read one scene the
//! same way; this module adds only the selection that survives surface switches and the few
//! writes the native surface makes (create, rename, delete, add a page or text box, edit text).

use cboard_canvas::{
    ink::{cap_points, epsilon, erase_hits, smooth, Sample, ERASER_TOL, SMOOTH_STEPS},
    Point, GRID_SPACING, RULE_SPACING, RULE_TOP,
};
use cboard_core::{
    scene::{PageTemplate, RichBlockKind, SceneNodeKind, SceneOp},
    undo::{CreatedNode, MarkRun, NodeState, Pending, SceneSnapshot, UndoHistory},
};
use cboard_notes::{
    model::{SceneNode, SceneResponse},
    notes::{
        self, Align, Block, BlockLook, DocFont, ListStyle, Notebook, NotesFilter, Page, Stroke,
        MAX_INDENT, SIZE_RANGE,
    },
};
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use std::collections::{HashMap, HashSet};

#[cfg(test)]
mod pending_oracle;

/// Which notebook and page are open. It lives on the app, not the view, so switching to another
/// surface and back reopens the same page.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct NotebookSelection {
    pub notebook: Option<String>,
    pub page: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum LoadState {
    #[default]
    Loading,
    Ready,
    Failed(String),
}

#[derive(Debug, Default)]
pub struct NotebookState {
    pub load: LoadState,
    /// Handwritten notebooks, or typed documents when `documents` is set (#316).
    pub list: Vec<Notebook>,
    /// Lists `meta.format: "document"` notebooks instead of handwritten ones.
    pub documents: bool,
    pub selection: NotebookSelection,
    pub pages: Vec<Page>,
    /// `meta.color` of the text boxes that have one (`#rrggbb`), by block id.
    pub block_colors: HashMap<String, String>,
    /// The last read of the open notebook's tree: what undo and redo check their edits against.
    pub scene: Option<SceneResponse>,
    /// A notebook just created whose list entry has not arrived yet stays open meanwhile.
    awaiting_list: bool,
}

impl NotebookState {
    pub fn with_selection(selection: NotebookSelection) -> Self {
        Self {
            selection,
            ..Self::default()
        }
    }

    /// A state that lists typed documents rather than notebooks.
    pub fn for_documents(selection: NotebookSelection) -> Self {
        Self {
            documents: true,
            ..Self::with_selection(selection)
        }
    }

    /// Takes a full scene read. Opens the first notebook when none is open or the open one is
    /// gone; a truncated read or a notebook still awaiting its list entry never closes it.
    pub fn apply_list(&mut self, resp: &SceneResponse) {
        self.list = notes::notebooks(resp)
            .into_iter()
            .filter(|nb| {
                if self.documents {
                    NotesFilter::Documents
                } else {
                    NotesFilter::Notebooks
                }
                .shows(nb)
            })
            .collect();
        self.load = LoadState::Ready;
        let open = self.selection.notebook.clone();
        match open {
            Some(id) if self.list.iter().any(|n| n.id == id) => self.awaiting_list = false,
            Some(_) if self.awaiting_list || resp.truncated => {}
            _ => {
                self.selection = NotebookSelection {
                    notebook: self.list.first().map(|n| n.id.clone()),
                    page: None,
                };
                self.pages.clear();
                self.scene = None;
            }
        }
    }

    /// Takes the `?root=<notebook>` read of the open notebook. Ignored when another notebook
    /// has been opened since the read began.
    pub fn apply_pages(&mut self, notebook: &str, resp: &SceneResponse) -> bool {
        if self.selection.notebook.as_deref() != Some(notebook) {
            return false;
        }
        let open_ix = self.selected_page_index();
        self.pages = notes::pages_of(resp, notebook);
        self.block_colors = resp
            .nodes
            .iter()
            .filter(|n| n.kind == "RichBlock")
            .filter_map(|n| {
                let c = n.meta.get("color")?.as_str()?;
                valid_color(c).then(|| (n.id.clone(), c.to_owned()))
            })
            .collect();
        self.scene = Some(resp.clone());
        let keep = self
            .selection
            .page
            .as_ref()
            .is_some_and(|id| self.pages.iter().any(|p| &p.id == id));
        if !keep {
            // The page that took the place of a deleted one is the page on screen.
            let ix = open_ix.unwrap_or(0).min(self.pages.len().saturating_sub(1));
            self.selection.page = self.pages.get(ix).map(|p| p.id.clone());
        }
        true
    }

    pub fn fail(&mut self, message: String) {
        self.load = LoadState::Failed(message);
    }

    pub fn select_notebook(&mut self, id: &str) -> bool {
        if self.selection.notebook.as_deref() == Some(id) {
            return false;
        }
        self.selection = NotebookSelection {
            notebook: Some(id.to_owned()),
            page: None,
        };
        self.pages.clear();
        self.scene = None;
        true
    }

    pub fn select_page(&mut self, id: &str) -> bool {
        if self.selection.page.as_deref() == Some(id) || !self.pages.iter().any(|p| p.id == id) {
            return false;
        }
        self.selection.page = Some(id.to_owned());
        true
    }

    /// Opens a notebook this client just created, before the list read shows it.
    pub fn open_created(&mut self, id: String) {
        self.selection = NotebookSelection {
            notebook: Some(id),
            page: None,
        };
        self.pages.clear();
        self.scene = None;
        self.awaiting_list = true;
    }

    pub fn selected_notebook(&self) -> Option<&Notebook> {
        let id = self.selection.notebook.as_deref()?;
        self.list.iter().find(|n| n.id == id)
    }

    pub fn selected_page_index(&self) -> Option<usize> {
        let id = self.selection.page.as_deref()?;
        self.pages.iter().position(|p| p.id == id)
    }

    pub fn selected_page(&self) -> Option<&Page> {
        self.selected_page_index().map(|i| &self.pages[i])
    }

    pub fn block(&self, id: &str) -> Option<&Block> {
        self.pages
            .iter()
            .flat_map(|p| p.blocks.iter())
            .find(|b| b.id == id)
    }

    /// Shows an edit before the server's read confirms it: the block takes the plain new text (its
    /// marks come back with the next read) or leaves the page when emptied.
    pub fn set_block_text(&mut self, id: &str, text: &str) {
        for page in &mut self.pages {
            if text.is_empty() {
                page.blocks.retain(|b| b.id != id);
            } else if let Some(b) = page.blocks.iter_mut().find(|b| b.id == id) {
                b.spans = vec![cboard_core::notes::Span::plain(text)];
            }
        }
    }

    /// Shows marks the server has not read back yet.
    pub fn set_block_spans(&mut self, id: &str, spans: Vec<cboard_core::notes::Span>) {
        if let Some(b) = self
            .pages
            .iter_mut()
            .flat_map(|p| p.blocks.iter_mut())
            .find(|b| b.id == id)
        {
            b.spans = spans;
        }
    }

    /// Shows a block's new type before the server's read confirms it.
    pub fn show_block_type(&mut self, id: &str, to: DocBlock) {
        if let Some(b) = self
            .pages
            .iter_mut()
            .flat_map(|p| p.blocks.iter_mut())
            .find(|b| b.id == id)
        {
            b.kind = match to {
                DocBlock::Paragraph => RichBlockKind::Paragraph,
                DocBlock::Heading(level) => {
                    b.level = level;
                    RichBlockKind::Heading
                }
                DocBlock::List | DocBlock::Numbered | DocBlock::Task => {
                    b.list = to.list_style();
                    RichBlockKind::List
                }
                DocBlock::Quote => RichBlockKind::Callout,
                DocBlock::Code => RichBlockKind::Code,
            };
            if to != DocBlock::Task {
                b.checked = false;
            }
        }
    }

    /// Shows a block's new alignment, indent, font or size before the server's read confirms it.
    pub fn set_block_look(&mut self, id: &str, look: BlockLook) {
        if let Some(b) = self
            .pages
            .iter_mut()
            .flat_map(|p| p.blocks.iter_mut())
            .find(|b| b.id == id)
        {
            b.look = look;
        }
    }

    /// Shows a task's tick before the server's read confirms it.
    pub fn set_block_checked(&mut self, id: &str, checked: bool) {
        if let Some(b) = self
            .pages
            .iter_mut()
            .flat_map(|p| p.blocks.iter_mut())
            .find(|b| b.id == id)
        {
            b.checked = checked;
        }
    }

    /// Like `set_block_text` for a document, where an emptied paragraph stays on the page.
    pub fn set_doc_block_text(&mut self, id: &str, text: &str) {
        if let Some(b) = self
            .pages
            .iter_mut()
            .flat_map(|p| p.blocks.iter_mut())
            .find(|b| b.id == id)
        {
            b.spans = crate::doc_text::spans_after_text(&b.spans, text);
        }
    }

    /// The block before `id` on its page, and the one after it, for arrow-key and Backspace
    /// moves across a document. A page break is not crossed.
    pub fn doc_neighbours(&self, id: &str) -> (Option<&Block>, Option<&Block>) {
        for page in &self.pages {
            if let Some(i) = page.blocks.iter().position(|b| b.id == id) {
                let before = i.checked_sub(1).and_then(|j| page.blocks.get(j));
                return (before, page.blocks.get(i + 1));
            }
        }
        (None, None)
    }

    /// Shows a moved text box before the server's read confirms it.
    pub fn set_block_pos(&mut self, id: &str, (x, y): (f64, f64)) {
        for b in self.pages.iter_mut().flat_map(|p| p.blocks.iter_mut()) {
            if b.id == id {
                b.x = Some(x);
                b.y = Some(y);
            }
        }
    }

    pub fn set_title(&mut self, id: &str, title: &str) {
        if let Some(nb) = self.list.iter_mut().find(|n| n.id == id) {
            nb.title = title.trim().to_owned();
        }
    }

    /// The first "Notebook N" (or "Document N") not already a title in the list.
    pub fn next_notebook_title(&self) -> String {
        let word = if self.documents {
            "Document"
        } else {
            "Notebook"
        };
        (self.list.len() + 1..)
            .map(|n| format!("{word} {n}"))
            .find(|t| !self.list.iter().any(|nb| &nb.title == t))
            .unwrap_or_else(|| format!("{word} 1"))
    }
}

pub fn empty_scene() -> SceneResponse {
    serde_json::from_value(json!({ "nodes": [] })).expect("an empty scene is valid")
}

/// A new handwritten notebook: ruled first page, `meta.format: "notebook"` (#316).
pub fn create_notebook_ops(title: &str) -> Value {
    notes::create_notebook_ops(title.trim(), PageTemplate::Ruled)
}

/// A new typed document: one flowing `doc` page, `meta.format: "document"` (#316).
pub fn create_document_ops(title: &str) -> Value {
    notes::create_notebook_ops(title.trim(), PageTemplate::Doc)
}

/// The block types the document bar offers, each one a `meta.block` (and `level`, `list`) value.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DocBlock {
    Paragraph,
    Heading(u8),
    List,
    Numbered,
    Task,
    Quote,
    Code,
}

impl DocBlock {
    pub const ALL: [DocBlock; 9] = [
        DocBlock::Paragraph,
        DocBlock::Heading(1),
        DocBlock::Heading(2),
        DocBlock::Heading(3),
        DocBlock::List,
        DocBlock::Numbered,
        DocBlock::Task,
        DocBlock::Quote,
        DocBlock::Code,
    ];

    pub fn label(self) -> &'static str {
        match self {
            DocBlock::Paragraph => "P",
            DocBlock::Heading(1) => "H1",
            DocBlock::Heading(2) => "H2",
            DocBlock::Heading(_) => "H3",
            DocBlock::List => "• List",
            DocBlock::Numbered => "1. List",
            DocBlock::Task => "Tasks",
            DocBlock::Quote => "Quote",
            DocBlock::Code => "Code",
        }
    }

    pub fn id(self) -> &'static str {
        match self {
            DocBlock::Paragraph => "paragraph",
            DocBlock::Heading(1) => "h1",
            DocBlock::Heading(2) => "h2",
            DocBlock::Heading(_) => "h3",
            DocBlock::List => "list",
            DocBlock::Numbered => "numbered",
            DocBlock::Task => "task",
            DocBlock::Quote => "quote",
            DocBlock::Code => "code",
        }
    }

    /// The type a block already has.
    pub fn of(block: &Block) -> DocBlock {
        match block.kind {
            RichBlockKind::Heading => DocBlock::Heading(block.level.clamp(1, 3)),
            RichBlockKind::List => match block.list {
                ListStyle::Bullet => DocBlock::List,
                ListStyle::Numbered => DocBlock::Numbered,
                ListStyle::Task => DocBlock::Task,
            },
            RichBlockKind::Callout => DocBlock::Quote,
            RichBlockKind::Code => DocBlock::Code,
            _ => DocBlock::Paragraph,
        }
    }

    /// Whether the block is a list item of any style.
    pub fn is_list(self) -> bool {
        matches!(self, DocBlock::List | DocBlock::Numbered | DocBlock::Task)
    }

    fn meta_block(self) -> &'static str {
        match self {
            DocBlock::Paragraph => "paragraph",
            DocBlock::Heading(_) => "heading",
            DocBlock::List | DocBlock::Numbered | DocBlock::Task => "list",
            DocBlock::Quote => "callout",
            DocBlock::Code => "code",
        }
    }

    fn list_style(self) -> ListStyle {
        match self {
            DocBlock::Numbered => ListStyle::Numbered,
            DocBlock::Task => ListStyle::Task,
            _ => ListStyle::Bullet,
        }
    }
}

/// Changes a block's type. `None` when it already has it. A list style is stored beside
/// `block: "list"` (`meta.list`), so leaving a numbered or task list clears it and its tick.
pub fn set_block_type_ops(block: &Block, to: DocBlock) -> Option<Value> {
    if DocBlock::of(block) == to {
        return None;
    }
    let set = |key: &str, value: Value| json!({"op": "set_meta", "node": block.id, "key": key, "value": value});
    let mut ops = vec![set("block", json!(to.meta_block()))];
    if let DocBlock::Heading(level) = to {
        ops.push(set("level", json!(level)));
    }
    let style = to.list_style();
    if block.list != style {
        ops.push(set(
            "list",
            if style == ListStyle::Bullet {
                Value::Null
            } else {
                json!(style.as_str())
            },
        ));
    }
    if block.checked && to != DocBlock::Task {
        ops.push(set("checked", Value::Null));
    }
    Some(Value::Array(ops))
}

/// Ticks or unticks a task item.
pub fn toggle_task_ops(block: &Block) -> Value {
    json!([{"op": "set_meta", "node": block.id, "key": "checked", "value": !block.checked}])
}

fn set_meta_op(block: &str, key: &str, value: Value) -> Value {
    json!({"op": "set_meta", "node": block, "key": key, "value": value})
}

/// Aligns a block. `None` when it already is. Left (the default) clears the key, so a block
/// that was never aligned reads exactly as before.
pub fn align_ops(block: &Block, to: Align) -> Option<Value> {
    (block.look.align != to && !block.look.divider).then(|| {
        json!([set_meta_op(
            &block.id,
            "align",
            if to == Align::Left {
                Value::Null
            } else {
                json!(to.as_str())
            }
        )])
    })
}

/// Indents (`delta` > 0) or outdents a block by `delta` levels, within 0 to [`MAX_INDENT`].
/// `None` when that changes nothing.
pub fn indent_ops(block: &Block, delta: i8) -> Option<Value> {
    let to =
        (i16::from(block.look.indent) + i16::from(delta)).clamp(0, i16::from(MAX_INDENT)) as u8;
    (to != block.look.indent && !block.look.divider).then(|| {
        json!([set_meta_op(
            &block.id,
            "indent",
            if to == 0 { Value::Null } else { json!(to) }
        )])
    })
}

/// Sets a block's font family. Sans (the default) clears the key.
pub fn font_ops(block: &Block, to: DocFont) -> Option<Value> {
    (block.look.font != to && !block.look.divider).then(|| {
        json!([set_meta_op(
            &block.id,
            "font",
            if to == DocFont::Sans {
                Value::Null
            } else {
                json!(to.as_str())
            }
        )])
    })
}

/// Sets a block's text size in px (clamped to [`SIZE_RANGE`]); `None` back to the block type's
/// own size. `None` result when that changes nothing.
pub fn size_ops(block: &Block, to: Option<u8>) -> Option<Value> {
    let to = to.map(|s| s.clamp(*SIZE_RANGE.start(), *SIZE_RANGE.end()));
    (block.look.size != to && !block.look.divider).then(|| {
        json!([set_meta_op(
            &block.id,
            "size",
            to.map_or(Value::Null, |s| json!(s))
        )])
    })
}

/// The ops that put a block's alignment, indent, font and size back to the default.
pub fn clear_look_ops(block: &Block) -> Vec<Value> {
    let look = block.look;
    [
        (look.align != Align::Left, "align"),
        (look.indent > 0, "indent"),
        (look.font != DocFont::Sans, "font"),
        (look.size.is_some(), "size"),
    ]
    .into_iter()
    .filter(|(set, _)| *set)
    .map(|(_, key)| set_meta_op(&block.id, key, Value::Null))
    .collect()
}

/// The look of a block once `ops` (as written to the server) have applied: the optimistic copy a
/// block shows until the read-back confirms it.
pub fn look_after(look: BlockLook, block: &str, ops: &[Value]) -> BlockLook {
    let mut look = look;
    for op in ops {
        if op["op"] != "set_meta" || op["node"] != block {
            continue;
        }
        let v = &op["value"];
        match op["key"].as_str() {
            Some("align") => look.align = v.as_str().map_or(Align::Left, Align::parse),
            Some("indent") => {
                look.indent = v.as_u64().map_or(0, |i| i.min(u64::from(MAX_INDENT)) as u8)
            }
            Some("font") => look.font = v.as_str().map_or(DocFont::Sans, DocFont::parse),
            Some("size") => look.size = v.as_u64().and_then(|s| u8::try_from(s).ok()),
            Some("divider") => look.divider = v.as_bool().unwrap_or(false),
            _ => {}
        }
    }
    look
}

/// A horizontal rule after child `index` of `page` (an empty paragraph with `meta.divider`),
/// and the empty paragraph that follows it, created as `b` so it opens for typing.
pub fn divider_ops(page: &str, index: usize) -> Value {
    json!([
        {"op": "create", "kind": "RichBlock", "parent": page, "index": index,
         "meta": {"block": "paragraph", "divider": true}},
        {"op": "create", "kind": "RichBlock", "parent": page, "index": index + 1,
         "client_id": "b", "meta": {"block": "paragraph"}},
    ])
}

/// The ops that turn a block into a divider: its text goes and `meta.divider` is set.
pub fn make_divider_ops(block: &Block) -> Vec<Value> {
    let mut ops = doc_edit_ops(block, "");
    ops.push(set_meta_op(&block.id, "divider", json!(true)));
    ops
}

/// What leads a block of a document: nothing, a bullet, its number in a run of numbered items
/// (it restarts at 1 after any other block, and a deeper level counts on its own), or a task box.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ListMarker {
    None,
    Bullet,
    Number(usize),
    Task { checked: bool },
}

pub fn list_markers(blocks: &[Block]) -> Vec<ListMarker> {
    // One counter per indent level: a numbered item counts on its level and restarts the deeper
    // ones; any other block restarts its own level and every deeper one (a paragraph is level 0).
    let mut runs = [0usize; MAX_INDENT as usize + 1];
    blocks
        .iter()
        .map(|b| {
            let kind = DocBlock::of(b);
            let level = if kind.is_list() {
                usize::from(b.look.indent)
            } else {
                0
            };
            if kind == DocBlock::Numbered {
                runs[level] += 1;
                runs[level + 1..].fill(0);
                return ListMarker::Number(runs[level]);
            }
            runs[level..].fill(0);
            match kind {
                DocBlock::List => ListMarker::Bullet,
                DocBlock::Task => ListMarker::Task { checked: b.checked },
                _ => ListMarker::None,
            }
        })
        .collect()
}

/// A numbered item's label: 1., a., i. by depth (then 1. again), as in Google Docs.
pub fn number_label(n: usize, level: u8) -> String {
    match level % 3 {
        1 => format!("{}.", letters(n)),
        2 => format!("{}.", roman(n)),
        _ => format!("{n}."),
    }
}

fn letters(mut n: usize) -> String {
    let mut out = Vec::new();
    while n > 0 {
        n -= 1;
        out.push((b'a' + (n % 26) as u8) as char);
        n /= 26;
    }
    out.iter().rev().collect()
}

fn roman(mut n: usize) -> String {
    let mut out = String::new();
    for (v, s) in [
        (1000, "m"),
        (900, "cm"),
        (500, "d"),
        (400, "cd"),
        (100, "c"),
        (90, "xc"),
        (50, "l"),
        (40, "xl"),
        (10, "x"),
        (9, "ix"),
        (5, "v"),
        (4, "iv"),
        (1, "i"),
    ] {
        while n >= v {
            out.push_str(s);
            n -= v;
        }
    }
    out
}

/// The ops that turn a block's text into `new_text` in a document. Unlike a notebook's text box, an
/// emptied paragraph is kept (it is a blank line), so only the characters are removed.
pub fn doc_edit_ops(block: &Block, new_text: &str) -> Vec<Value> {
    let old = notes::text_of(&block.spans);
    match notes::diff_edit(&old, new_text) {
        Some((pos, delete, insert)) => vec![
            json!({"op": "edit_text", "node": block.id, "pos": pos, "delete": delete, "insert": insert}),
        ],
        None => Vec::new(),
    }
}

/// A typed run of more words than this is one undo step (a paste, not typing).
const MAX_TYPING_STEPS: usize = 40;

/// `text` cut after each run of spaces: "Brand new line" is "Brand ", "new ", "line" (and
/// " today" stays whole).
fn word_chunks(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut after_space = false;
    for ch in text.chars() {
        // Spaces before the first word belong to it: " today" is one chunk.
        if after_space && !ch.is_whitespace() && cur.chars().any(|c| !c.is_whitespace()) {
            out.push(std::mem::take(&mut cur));
        }
        cur.push(ch);
        after_space = ch.is_whitespace();
    }
    if !cur.is_empty() {
        out.push(cur);
    }
    out
}

/// The ops that turn a block's text into `new_text`, as undo steps: text typed in (nothing
/// replaced) is one step per word, so Ctrl+Z after Enter or a click away takes back a word, not
/// the whole line; any other edit is one step. Each step is a list of ops for one write.
pub fn typing_steps(block: &Block, new_text: &str) -> Vec<Vec<Value>> {
    let old = notes::text_of(&block.spans);
    let Some((pos, delete, insert)) = notes::diff_edit(&old, new_text) else {
        return Vec::new();
    };
    let chunks = if delete == 0 {
        word_chunks(&insert)
    } else {
        Vec::new()
    };
    if chunks.len() < 2 || chunks.len() > MAX_TYPING_STEPS {
        return vec![doc_edit_ops(block, new_text)];
    }
    let mut at = pos;
    chunks
        .into_iter()
        .map(|chunk| {
            let step = vec![json!({
                "op": "edit_text", "node": block.id, "pos": at, "delete": 0, "insert": chunk,
            })];
            at += chunk.chars().count();
            step
        })
        .collect()
}

/// Captures each group of ops as an undo step of its own, each against the scene the groups
/// before it leave (the server has not applied them yet). Empty when a group cannot be captured.
pub fn capture_steps(
    history: &mut UndoHistory,
    scene: &SceneResponse,
    groups: &[Value],
) -> Vec<Pending> {
    let mut later: Option<SceneResponse> = None;
    let mut seq = u64::MAX / 2; // ids of the nodes a group creates in the scratch copy
    let mut out = Vec::new();
    for (i, group) in groups.iter().enumerate() {
        let Ok(parsed) = parse_ops(group) else {
            return Vec::new();
        };
        let before = later.as_ref().unwrap_or(scene);
        let Ok(pending) = history.capture(&SceneView(before), &parsed) else {
            return Vec::new();
        };
        out.push(pending);
        if i + 1 < groups.len() {
            let scratch = later.get_or_insert_with(|| scene.clone());
            if apply_local_ordered(scratch, group, &mut seq).is_err() {
                return Vec::new();
            }
        }
    }
    out
}

/// Records captured steps once their one write succeeded: the nodes it created go to the steps in
/// order.
pub fn record_steps(history: &mut UndoHistory, steps: Vec<Pending>, created: &[CreatedNode]) {
    let mut rest = created;
    for step in steps {
        let (mine, tail) = rest.split_at(step.create_count().min(rest.len()));
        let _ = history.record(step, mine);
        rest = tail;
    }
}

/// Space above and below a block of a document, in logical pixels: headings open a section,
/// paragraphs and list items sit close, quotes and code stand off a little.
pub fn doc_block_spacing(block: DocBlock) -> (f32, f32) {
    match block {
        DocBlock::Heading(1) => (22.0, 6.0),
        DocBlock::Heading(2) => (18.0, 4.0),
        DocBlock::Heading(_) => (14.0, 2.0),
        DocBlock::List | DocBlock::Numbered | DocBlock::Task => (0.0, 2.0),
        DocBlock::Quote | DocBlock::Code => (8.0, 8.0),
        DocBlock::Paragraph => (0.0, 8.0),
    }
}

/// Text size (in points, as in Google Docs: body text is 11), bold and monospace for a block of
/// a document. [pt_to_px] gives what it is drawn at.
pub fn doc_block_style(block: DocBlock) -> (f32, bool, bool) {
    match block {
        DocBlock::Heading(1) => (20.0, true, false),
        DocBlock::Heading(2) => (16.0, true, false),
        DocBlock::Heading(_) => (14.0, true, false),
        DocBlock::Code => (10.0, false, true),
        _ => (11.0, false, false),
    }
}

/// A size in points as logical pixels: 11 pt is 14.67 px and 12 pt is 16 px.
pub fn pt_to_px(pt: f32) -> f32 {
    pt * (4.0 / 3.0)
}

pub fn add_page_ops(notebook: &str) -> Value {
    notes::add_page_ops(notebook, PageTemplate::Ruled)
}

/// `None` when the title is blank or unchanged.
pub fn rename_ops(id: &str, current: &str, title: &str) -> Option<Value> {
    let title = title.trim();
    (!title.is_empty() && title != current)
        .then(|| json!([{"op": "set_meta", "node": id, "key": "title", "value": title}]))
}

pub fn delete_ops(id: &str) -> Value {
    json!([{"op": "delete", "node": id}])
}

// ---- Tools, ink and layout (GoodNotes-style editing) -----------------------------------------

/// What a pointer does on a page.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Tool {
    #[default]
    Pen,
    Highlighter,
    Eraser,
    Text,
    Select,
}

impl Tool {
    pub const ALL: [Tool; 5] = [
        Tool::Pen,
        Tool::Highlighter,
        Tool::Eraser,
        Tool::Text,
        Tool::Select,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Tool::Pen => "Pen",
            Tool::Highlighter => "Highlighter",
            Tool::Eraser => "Eraser",
            Tool::Text => "Text",
            Tool::Select => "Lasso",
        }
    }

    pub fn key(self) -> &'static str {
        match self {
            Tool::Pen => "pen",
            Tool::Highlighter => "highlighter",
            Tool::Eraser => "eraser",
            Tool::Text => "text",
            Tool::Select => "select",
        }
    }

    /// Pen and highlighter lay down a stroke; the eraser takes strokes away.
    pub fn draws(self) -> bool {
        matches!(self, Tool::Pen | Tool::Highlighter)
    }

    /// Whether the pointer is captured by a page-wide overlay (ink tools) instead of reaching text.
    pub fn inks(self) -> bool {
        matches!(self, Tool::Pen | Tool::Highlighter | Tool::Eraser)
    }

    /// Select only reads and moves around; every other tool changes the notebook.
    pub fn mutates(self) -> bool {
        self != Tool::Select
    }

    /// Whether the colour swatches apply (the eraser has no colour).
    pub fn has_color(self) -> bool {
        self != Tool::Eraser && self != Tool::Select
    }

    /// Whether the size presets apply: nib widths, or the eraser's radius.
    pub fn has_width(self) -> bool {
        self.inks()
    }
}

/// Swatches shared by pen, highlighter and text (the same five the web client offers).
pub const INK_COLORS: [&str; 5] = ["#1e293b", "#2563eb", "#dc2626", "#16a34a", "#ca8a04"];
pub const HIGHLIGHT_ALPHA: f32 = 0.35;
/// A mouse has no pressure; the web client records 0.5 for it too, so strokes look alike.
pub const POINTER_PRESSURE: f32 = 0.5;
/// Pages a template switcher offers for a handwritten page.
pub const TEMPLATES: [PageTemplate; 4] = [
    PageTemplate::Blank,
    PageTemplate::Ruled,
    PageTemplate::Grid,
    PageTemplate::Dotted,
];

/// The three sizes each ink tool offers, in page px: the nib widths of pen and highlighter, and the
/// eraser's radius.
#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
pub struct InkPresets {
    pub pen: [f64; 3],
    pub highlighter: [f64; 3],
    pub eraser: [f64; 3],
}

impl Default for InkPresets {
    fn default() -> Self {
        Self {
            pen: [2.0, 4.0, 8.0],
            highlighter: [12.0, 24.0, 48.0],
            eraser: [6.0, 12.0, 24.0],
        }
    }
}

impl InkPresets {
    /// The smallest and largest size of `tool`; None for a tool that has no sizes.
    pub fn range(tool: Tool) -> Option<(f64, f64)> {
        match tool {
            Tool::Pen => Some((1.0, 24.0)),
            Tool::Highlighter => Some((4.0, 64.0)),
            Tool::Eraser => Some((2.0, 64.0)),
            Tool::Text | Tool::Select => None,
        }
    }

    fn sizes(&self, tool: Tool) -> Option<&[f64; 3]> {
        match tool {
            Tool::Pen => Some(&self.pen),
            Tool::Highlighter => Some(&self.highlighter),
            Tool::Eraser => Some(&self.eraser),
            Tool::Text | Tool::Select => None,
        }
    }

    fn sizes_mut(&mut self, tool: Tool) -> Option<&mut [f64; 3]> {
        match tool {
            Tool::Pen => Some(&mut self.pen),
            Tool::Highlighter => Some(&mut self.highlighter),
            Tool::Eraser => Some(&mut self.eraser),
            Tool::Text | Tool::Select => None,
        }
    }

    /// The size in `slot` (the last one past the end); 0 for a tool that has no sizes.
    pub fn get(&self, tool: Tool, slot: usize) -> f64 {
        self.sizes(tool).map_or(0.0, |s| s[slot.min(2)])
    }

    /// Sets one slot, rounded to a whole px and kept inside the tool's range. A value that is not
    /// finite gives the slot its default.
    pub fn set(&mut self, tool: Tool, slot: usize, value: f64) {
        let Some((min, max)) = Self::range(tool) else {
            return;
        };
        let slot = slot.min(2);
        let value = if value.is_finite() {
            value.round().clamp(min, max)
        } else {
            Self::default().get(tool, slot)
        };
        if let Some(sizes) = self.sizes_mut(tool) {
            sizes[slot] = value;
        }
    }

    /// Every slot put through [`Self::set`].
    pub fn sanitized(mut self) -> Self {
        for tool in Tool::ALL {
            for slot in 0..3 {
                self.set(tool, slot, self.get(tool, slot));
            }
        }
        self
    }
}

/// Lenient, slot by slot: what is missing or not a number keeps its default, so a damaged entry
/// never costs the rest of the prefs file.
impl<'de> Deserialize<'de> for InkPresets {
    fn deserialize<D: serde::Deserializer<'de>>(de: D) -> Result<Self, D::Error> {
        let saved = Value::deserialize(de)?;
        let mut out = Self::default();
        for (tool, name) in [
            (Tool::Pen, "pen"),
            (Tool::Highlighter, "highlighter"),
            (Tool::Eraser, "eraser"),
        ] {
            for slot in 0..3 {
                let size = saved.get(name).and_then(|l| l.get(slot));
                if let Some(size) = size.and_then(Value::as_f64) {
                    out.set(tool, slot, size);
                }
            }
        }
        Ok(out)
    }
}

pub fn valid_color(code: &str) -> bool {
    code.len() == 7 && code.starts_with('#') && code[1..].bytes().all(|b| b.is_ascii_hexdigit())
}

/// Colour and nib width (page px) a new stroke takes.
pub fn nib(tool: Tool, color: usize, slot: usize, presets: &InkPresets) -> (&'static str, f64) {
    let c = INK_COLORS[color.min(INK_COLORS.len() - 1)];
    (c, presets.get(tool, slot))
}

/// The create batch of one stroke: into the page's first ink layer, or into a new layer made in
/// the same batch. Both creates carry a `client_id` so undo can capture them.
pub fn stroke_create_ops(page: &Page, meta: Value) -> Value {
    match page.layers.first() {
        Some(layer) => json!([{
            "op": "create", "kind": "InkStroke", "parent": layer, "client_id": "s", "meta": meta
        }]),
        None => json!([
            {"op": "create", "kind": "InkLayer", "parent": page.id, "client_id": "layer"},
            {"op": "create", "kind": "InkStroke", "parent": "$layer", "client_id": "s", "meta": meta},
        ]),
    }
}

/// Pen-up: smooth, thin out, then one create batch. `None` for no samples.
pub fn finish_stroke_ops(
    page: &Page,
    raw: &[Sample],
    highlighter: bool,
    color: &str,
    width: f64,
) -> Option<Value> {
    finish_anchored_stroke_ops(page, raw, highlighter, color, width, None)
}

/// [finish_stroke_ops] for margin ink on a document: `anchor` is the block the stroke belongs to
/// and where its top-left is on the sheet now, so the stroke follows the block when text above it
/// grows or shrinks.
pub fn finish_anchored_stroke_ops(
    page: &Page,
    raw: &[Sample],
    highlighter: bool,
    color: &str,
    width: f64,
    anchor: Option<(&str, (f64, f64))>,
) -> Option<Value> {
    let samples = cap_points(&smooth(raw, SMOOTH_STEPS), epsilon(1.0));
    let anchor = anchor.map(|(id, (x, y))| (id, cboard_canvas::Point::new(x, y)));
    let meta = notes::stroke_meta(&samples, width, color, highlighter, anchor)?;
    Some(stroke_create_ops(page, meta))
}

/// The stroke as it is shown until the server's read replaces it.
pub fn local_stroke(id: &str, meta: &Value) -> Option<Stroke> {
    notes::stroke_from_meta(id, meta)
}

/// Strokes of `page` in page coordinates, not counting the ids in `hidden` (erased, delete
/// not yet confirmed).
pub fn placed_strokes<'a>(
    page: &'a Page,
    hidden: &HashSet<String>,
) -> Vec<(&'a str, Vec<Sample>, f64)> {
    page.strokes
        .iter()
        .filter(|s| !hidden.contains(&s.id))
        .map(|s| {
            let mut samples = s.placed(s.origin(None));
            // A highlighter is painted at its full width, whatever the pressure.
            if s.highlighter {
                samples.iter_mut().for_each(|s| s.p = 1.0);
            }
            (s.id.as_str(), samples, s.stroke_width)
        })
        .collect()
}

/// Ids of the strokes an eraser of `radius` touches at any of `pts` (page-local), each once, in
/// page order.
pub fn erase_at(
    page: &Page,
    hidden: &HashSet<String>,
    pts: &[(f64, f64)],
    radius: f64,
) -> Vec<String> {
    let placed = placed_strokes(page, hidden);
    let mut out: Vec<String> = Vec::new();
    for (x, y) in pts {
        let hits = erase_hits(
            placed.iter().map(|(id, s, w)| (*id, s.as_slice(), *w)),
            Point::new(*x, *y),
            radius,
        );
        for id in hits {
            if !out.iter().any(|o| o == id) {
                out.push(id.to_owned());
            }
        }
    }
    out
}

/// How far apart the points of an eraser drag may be for `radius`.
pub fn sweep_step(radius: f64) -> f64 {
    (radius / 2.0).min(4.0)
}

/// Points from `a` (excluded) to `b` (included) at most `step` apart: a fast eraser sweep
/// must not skip over a thin stroke between two mouse events.
pub fn sweep(a: (f64, f64), b: (f64, f64), step: f64) -> Vec<(f64, f64)> {
    let d = ((b.0 - a.0).powi(2) + (b.1 - a.1).powi(2)).sqrt();
    if !d.is_finite() || d == 0.0 {
        return vec![b];
    }
    let n = (d / step.max(0.5)).ceil().clamp(1.0, 4096.0) as usize;
    (1..=n)
        .map(|i| {
            let t = i as f64 / n as f64;
            (a.0 + (b.0 - a.0) * t, a.1 + (b.1 - a.1) * t)
        })
        .collect()
}

/// Delete batches for erased strokes, split at the server's per-call limit.
pub fn erase_ops(ids: &[String]) -> Vec<Value> {
    ids.chunks(cboard_core::scene::MAX_OPS_PER_CALL)
        .map(notes::ink_delete_ops)
        .collect()
}

/// `None` when the page already has `template`.
pub fn set_template_ops(page: &Page, template: PageTemplate) -> Option<Value> {
    (page.template != template).then(|| {
        json!([{"op": "set_meta", "node": page.id, "key": "template", "value": template.as_str()}])
    })
}

/// Smallest text box edge kept on the page when one is placed or dragged.
const BOX_MARGIN: f64 = 24.0;

/// A page-local top-left clamped so a text box keeps at least a corner on the page.
pub fn clamp_box(page: &Page, x: f64, y: f64) -> (f64, f64) {
    let max_x = (page.w - BOX_MARGIN).max(0.0);
    let max_y = (page.h - BOX_MARGIN).max(0.0);
    (
        if x.is_finite() {
            x.clamp(0.0, max_x)
        } else {
            0.0
        },
        if y.is_finite() {
            y.clamp(0.0, max_y)
        } else {
            0.0
        },
    )
}

/// A new text box at page-local `at` (clamped), with `color` when it is not the default ink.
pub fn new_text_box_ops(page: &Page, at: (f64, f64), color: Option<&str>) -> Value {
    let mut ops = notes::add_block_ops(&page.id, None, Some(clamp_box(page, at.0, at.1)));
    // In the create's own meta, so undo captures the box and its colour as one create.
    if let Some(c) = color.filter(|c| valid_color(c)) {
        ops[0]["meta"]["color"] = json!(c);
    }
    ops
}

pub fn recolor_ops(block: &str, color: &str) -> Option<Value> {
    valid_color(color)
        .then(|| json!([{"op": "set_meta", "node": block, "key": "color", "value": color}]))
}

/// The box moved to page-local `(x, y)`: two `set_meta` ops in one batch (so one undo step).
/// `None` when it has not really moved.
pub fn move_block_ops(page: &Page, block: &Block, x: f64, y: f64) -> Option<Value> {
    let (x, y) = clamp_box(page, x, y);
    let (x, y) = ((x * 10.0).round() / 10.0, (y * 10.0).round() / 10.0);
    let same = |a: Option<f64>, b: f64| a.is_some_and(|a| (a - b).abs() < 0.05);
    if same(block.x, x) && same(block.y, y) {
        return None;
    }
    Some(json!([
        {"op": "set_meta", "node": block.id, "key": "x", "value": x},
        {"op": "set_meta", "node": block.id, "key": "y", "value": y},
    ]))
}

/// Ids of the strokes a freehand lasso (page-local polygon) selects: at least half of a stroke's
/// samples inside it, as on /next. Strokes still waiting for their saved id are left out.
pub fn lasso_select(page: &Page, hidden: &HashSet<String>, path: &[(f64, f64)]) -> Vec<String> {
    let placed = placed_strokes(page, hidden);
    notes::lasso_hits(path, placed.iter().map(|(id, s, _)| (*id, s.as_slice())))
        .into_iter()
        .filter(|id| !is_pending(id))
        .collect()
}

/// The topmost stroke under a click at `pt`, if any.
pub fn stroke_at(page: &Page, hidden: &HashSet<String>, pt: (f64, f64)) -> Option<String> {
    erase_at(page, hidden, &[pt], ERASER_TOL)
        .into_iter()
        .rev()
        .find(|id| !is_pending(id))
}

fn is_pending(id: &str) -> bool {
    id.starts_with("pending-")
}

/// Strokes drawn here that no page read has shown yet. Each has a client key that is also in its
/// create op's `meta.client_key`, so a read that holds the saved stroke can be told from one that
/// does not.
#[derive(Debug, Clone, Default)]
pub struct PendingStrokes {
    list: Vec<PendingStroke>,
}

#[derive(Debug, Clone)]
struct PendingStroke {
    key: String,
    page: String,
    stroke: Stroke,
    /// The newest page read begun when the server accepted the write; None until it has.
    confirm_gen: Option<u64>,
}

impl PendingStrokes {
    /// Shows `stroke` on `page` under an id that starts with `pending-`, until a read or a failure
    /// settles it.
    pub fn push(&mut self, pages: &mut [Page], key: &str, page: &str, mut stroke: Stroke) {
        stroke.id = pending_id(key);
        show_on(pages, page, &stroke);
        self.list.push(PendingStroke {
            key: key.to_owned(),
            page: page.to_owned(),
            stroke,
            confirm_gen: None,
        });
    }

    /// The server accepted the write while `pages_gen` was the newest page read. The stroke stays as
    /// it is until [`Self::merge`] drops it.
    pub fn confirm(&mut self, key: &str, pages_gen: u64) {
        if let Some(e) = self.list.iter_mut().find(|e| e.key == key) {
            e.confirm_gen = Some(pages_gen);
        }
    }

    /// The write failed: takes that one stroke off the list and the page.
    pub fn fail(&mut self, pages: &mut [Page], key: &str) {
        self.forget(key);
        let id = pending_id(key);
        for p in pages {
            p.strokes.retain(|s| s.id != id);
        }
    }

    /// Takes the stroke off the list and leaves the pages alone: for a write whose read-back
    /// replaces them at once.
    pub fn forget(&mut self, key: &str) {
        self.list.retain(|e| e.key != key);
    }

    /// Run on the pages of every read (`resp`, begun as number `read_gen`): drops the strokes the
    /// read settles and puts the others back on their pages.
    pub fn merge(&mut self, pages: &mut [Page], resp: &SceneResponse, read_gen: u64) {
        self.list.retain(|e| {
            let saved = resp.nodes.iter().any(|n| {
                n.kind == "InkStroke"
                    && n.meta.get("client_key").and_then(Value::as_str) == Some(e.key.as_str())
            });
            // A read begun after the reply is the truth, with the stroke or without it.
            !saved && e.confirm_gen.is_none_or(|gen| read_gen <= gen)
        });
        for e in &self.list {
            show_on(pages, &e.page, &e.stroke);
        }
    }

    pub fn is_empty(&self) -> bool {
        self.list.is_empty()
    }
}

fn pending_id(key: &str) -> String {
    format!("pending-{key}")
}

/// Puts `stroke` on page `page` if that page is here and does not have it.
fn show_on(pages: &mut [Page], page: &str, stroke: &Stroke) {
    if let Some(p) = pages.iter_mut().find(|p| p.id == page) {
        if !p.strokes.iter().any(|s| s.id == stroke.id) {
            p.strokes.push(stroke.clone());
        }
    }
}

/// Selection frame `(x, y, w, h)` around the strokes `ids`, page-local, a few px wider than
/// the ink. `None` when none of them is on the page.
pub fn selection_box(page: &Page, ids: &[String]) -> Option<(f64, f64, f64, f64)> {
    let (mut x0, mut y0, mut x1, mut y1) = (f64::MAX, f64::MAX, f64::MIN, f64::MIN);
    let mut any = false;
    for s in page.strokes.iter().filter(|s| ids.contains(&s.id)) {
        let pad = s.stroke_width / 2.0;
        for p in s.placed(s.origin(None)) {
            any = true;
            x0 = x0.min(p.x - pad);
            y0 = y0.min(p.y - pad);
            x1 = x1.max(p.x + pad);
            y1 = y1.max(p.y + pad);
        }
    }
    any.then_some((x0 - 4.0, y0 - 4.0, x1 - x0 + 8.0, y1 - y0 + 8.0))
}

/// Where a new text box's top edge goes for a click at page-local `y`: on a ruled page the box
/// takes the ruled row the click is in, so its text sits on a rule (as /next's 32 px lines do);
/// elsewhere it is centred on the pointer.
pub fn text_box_top(template: PageTemplate, y: f64) -> f64 {
    if template == PageTemplate::Ruled {
        let row = ((y - RULE_TOP) / RULE_SPACING).floor();
        RULE_TOP + row * RULE_SPACING + 2.0
    } else {
        y - RULE_SPACING / 2.0
    }
}

/// Moves the selected strokes by `(dx, dy)` in one batch (one undo step). `None` for a move
/// of under a pixel or when no selected stroke can move.
pub fn move_strokes_ops(page: &Page, ids: &[String], dx: f64, dy: f64) -> Option<Value> {
    if !dx.is_finite() || !dy.is_finite() || dx.hypot(dy) < 1.0 {
        return None;
    }
    let ids: Vec<String> = ids.iter().filter(|i| !is_pending(i)).cloned().collect();
    let ops = notes::lasso_move_ops(&page.strokes, &ids, dx, dy);
    ops.as_array().is_some_and(|l| !l.is_empty()).then_some(ops)
}

/// Shows the selected strokes at their new place until the read-back brings the saved ones.
pub fn shift_strokes(page: &mut Page, ids: &[String], dx: f64, dy: f64) {
    for s in page
        .strokes
        .iter_mut()
        .filter(|s| ids.contains(&s.id) && s.anchor.is_none())
    {
        s.x += dx;
        s.y += dy;
    }
}

/// Zoom range, one-step change and fit-width zoom: the web client's, so both clients agree.
pub use notes::{fit_zoom, step_zoom, ZOOM_MAX, ZOOM_MIN};

/// A zoom (`new / old` is the factor) that keeps the document point under the pointer fixed:
/// the scroll offset after zooming, given the offset before, the pointer's position in the
/// viewport and the old and new zoom. Content scales about the column's top-left, so this is
/// exact for the page body and a close fit for the fixed padding.
pub fn zoom_anchored_offset(offset: f32, pointer: f32, old: f32, new: f32) -> f32 {
    if old <= 0.0 || !old.is_finite() || !new.is_finite() {
        return offset;
    }
    let doc = pointer - offset;
    pointer - doc * (new / old)
}

/// Dotted-page dot diameter in page px.
const DOT_DIAMETER: f64 = 1.6;
/// Rules closer than this many device px are thinned out (every 2nd, 4th... line is kept).
pub const MIN_RULE_GAP_DEV: f64 = 6.0;
/// A dot thinner than this many device px is not drawn.
pub const MIN_DOT_DEV: f32 = 0.4;

/// Template lines of one page as device-px offsets from the card's top-left corner.
#[derive(Debug, Default, PartialEq)]
pub struct TemplateLines {
    /// y of every horizontal rule.
    pub rows: Vec<f32>,
    /// x of every vertical rule (grid and dotted only).
    pub cols: Vec<f32>,
}

/// Every second line, fourth line... survives while the true gap `sigma` (device px) is under
/// [MIN_RULE_GAP_DEV], so a zoomed-out page does not turn into a solid fill.
fn lod_stride(sigma: f64) -> usize {
    let mut stride = 1;
    while sigma * stride as f64 <= MIN_RULE_GAP_DEV - 1e-9 && stride < 64 {
        stride *= 2;
    }
    stride
}

/// Where the template lines of a `w` x `h` page (page px) fall at zoom `z` on a display with
/// `s` device px per logical px.
///
/// Each line is placed from its own page coordinate (ruled: `RULE_TOP + (k - 1) * RULE_SPACING`;
/// grid and dotted: `k * GRID_SPACING`) with the camera the ink uses, then rounded to a device
/// pixel on its own. The error is at most half a device pixel and never accumulates, so the
/// ruling stays locked to ink and text at any zoom; the gaps are only ever
/// `floor(sigma)` or `ceil(sigma)`, spread as evenly as the display allows.
pub fn template_lines_dev(template: PageTemplate, w: f64, h: f64, z: f32, s: f32) -> TemplateLines {
    let to_dev = |page: f64| (page * f64::from(z) * f64::from(s)).round() as f32;
    let mut out = TemplateLines::default();
    match template {
        PageTemplate::Ruled => {
            let stride = lod_stride(RULE_SPACING * f64::from(z) * f64::from(s));
            let mut k = 0usize;
            loop {
                let y = RULE_TOP + k as f64 * RULE_SPACING;
                if y > h - RULE_SPACING / 2.0 {
                    break;
                }
                if k.is_multiple_of(stride) {
                    out.rows.push(to_dev(y));
                }
                k += 1;
            }
        }
        PageTemplate::Grid | PageTemplate::Dotted => {
            let stride = lod_stride(GRID_SPACING * f64::from(z) * f64::from(s));
            // The page edge is the card's own border: lines start one cell in.
            let along = |len: f64| -> Vec<f32> {
                (1usize..)
                    .map(|k| (k, k as f64 * GRID_SPACING))
                    .take_while(|(_, p)| *p < len - 0.5)
                    .filter(|&(k, _)| k.is_multiple_of(stride))
                    .map(|(_, p)| to_dev(p))
                    .collect()
            };
            out.rows = along(h);
            out.cols = along(w);
        }
        PageTemplate::Blank | PageTemplate::Doc => {}
    }
    out
}

/// Diameter of a dotted-page dot in device px: scales continuously with the zoom, so dots grow
/// smoothly instead of jumping between whole pixel sizes.
pub fn dot_diameter_dev(z: f32, s: f32) -> f32 {
    (DOT_DIAMETER * f64::from(z) * f64::from(s)) as f32
}

/// Zoom step of the - / + buttons in "crisp" units: zoom values where the ruled (32 px) and
/// grid (24 px) gaps are whole device pixels, `8 * z * s` a whole number. About 10% per step
/// at any display scale.
fn crisp_unit(s: f32) -> f64 {
    let s = f64::from(s.max(0.5));
    let n = (0.8 * s).round().max(1.0);
    n / (8.0 * s)
}

/// The next crisp zoom above (`dir > 0`) or below (`dir < 0`) `z`, within the zoom range.
pub fn step_zoom_crisp(z: f64, dir: i32, s: f32) -> f64 {
    let u = crisp_unit(s);
    let q = z / u;
    let next = if dir >= 0 {
        (q + 1e-6).floor() + 1.0
    } else {
        (q - 1e-6).ceil() - 1.0
    };
    (next * u).clamp(ZOOM_MIN, ZOOM_MAX)
}

/// A fit-width zoom rounded down to a crisp stop (one stop is 1 / (8 s)), so the page still
/// fits and its ruling is on whole pixels.
pub fn crisp_fit(z: f64, s: f32) -> f64 {
    let u = 1.0 / (8.0 * f64::from(s.max(0.5)));
    ((z / u + 1e-6).floor() * u).clamp(ZOOM_MIN, ZOOM_MAX)
}

/// Gap above the first page and between pages, in screen px.
pub const PAGE_PAD: f32 = 28.0;

/// `(top, height)` of every page card in the scrolled column, screen px at `zoom`.
pub fn page_layout(pages: &[Page], zoom: f32) -> Vec<(f32, f32)> {
    let mut top = PAGE_PAD;
    pages
        .iter()
        .map(|p| {
            let h = p.h as f32 * zoom;
            let at = (top, h);
            top += h + PAGE_PAD;
            at
        })
        .collect()
}

/// Total height of the column, including the padding below the last page.
pub fn content_height(layout: &[(f32, f32)]) -> f32 {
    layout.last().map_or(0.0, |(t, h)| t + h + PAGE_PAD)
}

/// The page that fills most of the viewport `[scroll, scroll + view]`; the first on a tie.
pub fn active_page(layout: &[(f32, f32)], scroll: f32, view: f32) -> Option<usize> {
    let (lo, hi) = (scroll, scroll + view);
    let mut best: Option<(usize, f32)> = None;
    for (i, (top, h)) in layout.iter().enumerate() {
        let seen = (hi.min(top + h) - lo.max(*top)).max(0.0);
        if seen > 0.0 && best.is_none_or(|(_, b)| seen > b + 0.5) {
            best = Some((i, seen));
        }
    }
    best.map(|(i, _)| i)
}

/// Scroll position that puts page `ix` at the top of the viewport (with its padding), kept
/// within `[0, max]`.
pub fn scroll_target(layout: &[(f32, f32)], ix: usize, max: f32) -> Option<f32> {
    let (top, _) = layout.get(ix)?;
    Some((top - PAGE_PAD).clamp(0.0, max.max(0.0)))
}

/// Whether a page card at `(top, height)` is within `margin` of the viewport.
pub fn near_view(card: (f32, f32), scroll: f32, view: f32, margin: f32) -> bool {
    card.0 < scroll + view + margin && card.0 + card.1 > scroll - margin
}

// ---- Undo over the last read ------------------------------------------------------------------

/// The last read of the notebook as an undo [`SceneSnapshot`].
pub struct SceneView<'a>(pub &'a SceneResponse);

impl SceneSnapshot for SceneView<'_> {
    fn node(&self, id: &str) -> Option<NodeState> {
        let n = self.0.nodes.iter().find(|n| n.id == id)?;
        let kind = SceneNodeKind::parse(&n.kind)?;
        Some(NodeState {
            kind,
            parent: n.parent.clone(),
            meta: n.meta.as_object().cloned().unwrap_or_default(),
            text: kind.has_text().then(|| n.text.clone()),
        })
    }

    fn children(&self, parent: Option<&str>) -> Vec<String> {
        let mut kids: Vec<&SceneNode> = self
            .0
            .nodes
            .iter()
            .filter(|n| n.parent.as_deref() == parent)
            .collect();
        kids.sort_by_key(|n| n.position);
        kids.into_iter().map(|n| n.id.clone()).collect()
    }

    fn mark_runs(&self, node: &str, key: &str) -> Vec<MarkRun> {
        let Some(n) = self.0.nodes.iter().find(|n| n.id == node) else {
            return Vec::new();
        };
        // Undo of a mark (a colour, Clear formatting) is only admitted against the runs it saw.
        let mut runs: Vec<MarkRun> = Vec::new();
        let mut at = 0;
        for span in node_spans(n) {
            let len = span.text.chars().count();
            if let Some(v) = span.marks.get(key).filter(|v| !v.is_null()) {
                match runs.last_mut() {
                    Some(l) if l.end == at && l.value == *v => l.end += len,
                    _ => runs.push(MarkRun {
                        start: at,
                        end: at + len,
                        value: v.clone(),
                    }),
                }
            }
            at += len;
        }
        runs
    }
}

pub fn parse_ops(ops: &Value) -> Result<Vec<SceneOp>, String> {
    serde_json::from_value(ops.clone()).map_err(|e| e.to_string())
}

/// Ops turning `block`'s text into `new_text`: one `EditText` over the changed range (Unicode
/// scalars, as the server counts them), or a delete when the text is emptied. `None` when
/// nothing changed.
pub fn edit_block_ops(block: &Block, new_text: &str) -> Option<Value> {
    let old = notes::text_of(&block.spans);
    if old == new_text {
        return None;
    }
    if new_text.is_empty() {
        return Some(json!([{"op": "delete", "node": block.id}]));
    }
    let (pos, delete, insert) = notes::diff_edit(&old, new_text)?;
    Some(
        json!([{"op": "edit_text", "node": block.id, "pos": pos, "delete": delete, "insert": insert}]),
    )
}

fn find<'a>(resp: &'a mut SceneResponse, id: &str) -> Option<&'a mut SceneNode> {
    resp.nodes.iter_mut().find(|n| n.id == id)
}

/// Applies `ops` to a local copy of the scene, for a client with no server (tests). The
/// connected path never does this: it writes through the API and reads the scene back. Returns
/// the id given to each created node, by `client_id`.
pub fn apply_local(
    resp: &mut SceneResponse,
    ops: &Value,
    seq: &mut u64,
) -> Result<HashMap<String, String>, String> {
    Ok(apply_local_ordered(resp, ops, seq)?
        .into_iter()
        .filter_map(|c| Some((c.client_id?, c.node_id)))
        .collect())
}

/// The spans of a node as the notes surface reads them: its rich text, else its plain text.
fn node_spans(n: &SceneNode) -> Vec<cboard_core::notes::Span> {
    if n.richtext.is_array() {
        cboard_core::notes::spans_from_delta(&n.richtext)
    } else if n.text.is_empty() {
        Vec::new()
    } else {
        vec![cboard_core::notes::Span::plain(&n.text)]
    }
}

/// A node's `richtext` for spans: null unless some text is marked.
fn marked_delta(spans: &[cboard_core::notes::Span]) -> Value {
    if spans.iter().any(|s| !s.marks.is_empty()) {
        crate::doc_text::spans_to_delta(spans)
    } else {
        Value::Null
    }
}

/// [`apply_local`] returning every created node in operation order, as a server reply lists
/// them (undo needs the order).
pub fn apply_local_ordered(
    resp: &mut SceneResponse,
    ops: &Value,
    seq: &mut u64,
) -> Result<Vec<CreatedNode>, String> {
    let mut created: Vec<CreatedNode> = Vec::new();
    let ops: Vec<SceneOp> = serde_json::from_value(ops.clone()).map_err(|e| e.to_string())?;
    let mut named: HashMap<String, String> = HashMap::new();
    let resolve = |named: &HashMap<String, String>, r: &str| match r.strip_prefix('$') {
        Some(key) => named.get(key).cloned().unwrap_or_else(|| r.to_owned()),
        None => r.to_owned(),
    };
    for op in ops {
        match op {
            SceneOp::Create {
                kind,
                parent,
                index,
                client_id,
                meta,
                text,
            } => {
                *seq += 1;
                let id = format!("{seq}@local");
                let parent = parent.map(|p| resolve(&named, &p));
                let mut siblings: Vec<&mut SceneNode> = resp
                    .nodes
                    .iter_mut()
                    .filter(|n| n.parent == parent)
                    .collect();
                let at = index.unwrap_or(siblings.len()).min(siblings.len());
                for s in siblings.iter_mut().filter(|s| s.position >= at as i64) {
                    s.position += 1;
                }
                let title = meta
                    .get("title")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_owned();
                resp.nodes.push(SceneNode {
                    id: id.clone(),
                    kind: kind.as_str().to_owned(),
                    parent,
                    position: at as i64,
                    title,
                    text: text.unwrap_or_default(),
                    meta: Value::Object(meta),
                    richtext: Value::Null,
                });
                created.push(CreatedNode {
                    client_id: client_id.clone(),
                    node_id: id.clone(),
                });
                if let Some(c) = client_id {
                    named.insert(c, id);
                }
            }
            SceneOp::SetMeta { node, key, value } => {
                let node = resolve(&named, &node);
                let n = find(resp, &node).ok_or(format!("node not found: {node}"))?;
                let mut meta = n.meta.as_object().cloned().unwrap_or_else(Map::new);
                if value.is_null() {
                    meta.remove(&key);
                } else {
                    meta.insert(key.clone(), value.clone());
                }
                if key == "title" {
                    n.title = value.as_str().unwrap_or_default().to_owned();
                }
                n.meta = Value::Object(meta);
            }
            SceneOp::Delete { node } => {
                let node = resolve(&named, &node);
                let parent = find(resp, &node).and_then(|n| n.parent.clone());
                let mut doomed = vec![node];
                let mut i = 0;
                while i < doomed.len() {
                    let parent = doomed[i].clone();
                    doomed.extend(
                        resp.nodes
                            .iter()
                            .filter(|n| n.parent.as_deref() == Some(parent.as_str()))
                            .map(|n| n.id.clone()),
                    );
                    i += 1;
                }
                resp.nodes.retain(|n| !doomed.contains(&n.id));
                // Siblings close the gap, as child positions do on the server.
                let mut left: Vec<&mut SceneNode> = resp
                    .nodes
                    .iter_mut()
                    .filter(|n| n.parent.is_some() && n.parent == parent)
                    .collect();
                left.sort_by_key(|n| n.position);
                for (i, n) in left.into_iter().enumerate() {
                    n.position = i as i64;
                }
            }
            SceneOp::EditText {
                node,
                pos,
                delete,
                insert,
            } => {
                let node = resolve(&named, &node);
                let n = find(resp, &node).ok_or(format!("node not found: {node}"))?;
                let chars: Vec<char> = n.text.chars().collect();
                if pos > chars.len() || pos + delete > chars.len() {
                    return Err(format!("text range out of bounds on {node}"));
                }
                // The marks of the untouched text stay, as on the server.
                let spans = notes::apply_edit(&node_spans(n), pos, delete, &insert);
                n.text = notes::text_of(&spans);
                n.richtext = marked_delta(&spans);
            }
            SceneOp::Mark {
                node,
                start,
                end,
                key,
                value,
            } => {
                // The server's rules: a key it does not know, or a colour it cannot read, is refused.
                if !cboard_core::scene::TEXT_MARKS.contains(&key.as_str()) {
                    return Err(format!("unknown text mark {key}"));
                }
                cboard_core::scene::check_mark_value(&key, &value).map_err(|e| e.to_string())?;
                let node = resolve(&named, &node);
                let n = find(resp, &node).ok_or(format!("node not found: {node}"))?;
                if start > end || end > n.text.chars().count() {
                    return Err(format!("mark range out of bounds on {node}"));
                }
                let spans = notes::apply_mark(&node_spans(n), start, end, &key, &value);
                n.richtext = marked_delta(&spans);
            }
            SceneOp::Move { .. } => {
                return Err("unsupported local op".into());
            }
        }
    }
    Ok(created)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn block(kind: RichBlockKind, level: u8) -> Block {
        Block {
            id: "9@1".into(),
            kind,
            spans: Vec::new(),
            pos: 0,
            level,
            list: ListStyle::Bullet,
            checked: false,
            x: None,
            y: None,
            w: None,
            look: Default::default(),
        }
    }

    #[test]
    fn a_document_is_a_doc_page_and_the_list_filters_by_mode() {
        let ops = create_document_ops("  Plan ");
        assert_eq!(ops[0]["meta"]["format"], "document");
        assert_eq!(ops[0]["meta"]["title"], "Plan");
        assert_eq!(ops[1]["meta"]["template"], "doc");

        let resp: SceneResponse = serde_json::from_value(json!({"nodes": [
            {"id": "1@1", "kind": "NotebookDoc", "parent": null, "position": 0, "title": "Alpha", "meta": {"title": "Alpha", "format": "notebook"}},
            {"id": "3@1", "kind": "NotebookDoc", "parent": null, "position": 2, "title": "Typed", "meta": {"title": "Typed", "format": "document"}}
        ]})).unwrap();
        let mut docs = NotebookState::for_documents(NotebookSelection::default());
        docs.apply_list(&resp);
        assert_eq!(
            docs.list
                .iter()
                .map(|n| n.title.as_str())
                .collect::<Vec<_>>(),
            ["Typed"]
        );
        assert_eq!(docs.next_notebook_title(), "Document 2");
        assert_eq!(docs.selection.notebook.as_deref(), Some("3@1"));
        let mut books = NotebookState::default();
        books.apply_list(&resp);
        assert_eq!(books.list.len(), 1);
        assert_eq!(books.next_notebook_title(), "Notebook 2");
    }

    #[test]
    fn block_types_write_meta_and_skip_a_no_op() {
        let para = block(RichBlockKind::Paragraph, 1);
        assert!(set_block_type_ops(&para, DocBlock::Paragraph).is_none());
        let h2 = set_block_type_ops(&para, DocBlock::Heading(2)).unwrap();
        assert_eq!(h2[0]["value"], "heading");
        assert_eq!(h2[1]["key"], "level");
        assert_eq!(h2[1]["value"], 2);
        assert_eq!(
            set_block_type_ops(&para, DocBlock::Quote).unwrap()[0]["value"],
            "callout"
        );
        let head = block(RichBlockKind::Heading, 2);
        assert_eq!(DocBlock::of(&head), DocBlock::Heading(2));
        assert!(set_block_type_ops(&head, DocBlock::Heading(2)).is_none());
        assert_eq!(
            set_block_type_ops(&head, DocBlock::Heading(3))
                .unwrap()
                .as_array()
                .unwrap()
                .len(),
            2
        );
        assert!(doc_block_style(DocBlock::Heading(1)).0 > doc_block_style(DocBlock::Paragraph).0);
        assert!(doc_block_style(DocBlock::Code).2);
    }

    fn resp(nodes: Value) -> SceneResponse {
        serde_json::from_value(json!({ "nodes": nodes })).unwrap()
    }

    fn two_notebooks() -> SceneResponse {
        resp(json!([
            {"id": "1@1", "kind": "NotebookDoc", "parent": null, "position": 0, "title": "Alpha", "meta": {"title": "Alpha", "format": "notebook"}},
            {"id": "2@1", "kind": "NotebookDoc", "parent": null, "position": 1, "title": "Beta", "meta": {"title": "Beta", "format": "notebook"}},
            {"id": "3@1", "kind": "NotebookDoc", "parent": null, "position": 2, "title": "Typed", "meta": {"title": "Typed", "format": "document"}},
            {"id": "4@1", "kind": "SpatialCanvas", "parent": "2@1", "position": 0, "meta": {"template": "ruled"}},
            {"id": "5@1", "kind": "SpatialCanvas", "parent": "2@1", "position": 1, "meta": {"template": "grid"}},
            {"id": "6@1", "kind": "RichBlock", "parent": "4@1", "position": 0, "text": "héllo", "meta": {"block": "paragraph", "x": 10, "y": 20, "w": 300}}
        ]))
    }

    #[test]
    fn list_shows_notebooks_only_and_opens_the_first() {
        let r = two_notebooks();
        let mut st = NotebookState::default();
        st.apply_list(&r);
        let titles: Vec<_> = st.list.iter().map(|n| n.title.as_str()).collect();
        assert_eq!(titles, ["Alpha", "Beta"]);
        assert_eq!(st.selection.notebook.as_deref(), Some("1@1"));
        assert_eq!(st.load, LoadState::Ready);
    }

    #[test]
    fn selection_survives_a_reload_and_falls_back_when_the_notebook_is_gone() {
        let r = two_notebooks();
        let mut st = NotebookState::with_selection(NotebookSelection {
            notebook: Some("2@1".into()),
            page: Some("5@1".into()),
        });
        st.apply_list(&r);
        assert!(st.apply_pages("2@1", &r));
        assert_eq!(st.selection.notebook.as_deref(), Some("2@1"));
        assert_eq!(st.selection.page.as_deref(), Some("5@1"));
        assert_eq!(st.pages.len(), 2);

        let mut gone = r.clone();
        gone.nodes.retain(|n| n.id != "2@1");
        st.apply_list(&gone);
        assert_eq!(st.selection.notebook.as_deref(), Some("1@1"));
        assert!(st.pages.is_empty());
    }

    #[test]
    fn deleting_the_open_page_opens_the_one_that_takes_its_place() {
        let mut r = two_notebooks();
        r.nodes.push(
            serde_json::from_value(json!({"id": "7@1", "kind": "SpatialCanvas", "parent": "2@1", "position": 2, "title": "", "text": "", "meta": {}}))
                .unwrap(),
        );
        for (open, next) in [("4@1", "5@1"), ("5@1", "7@1"), ("7@1", "5@1")] {
            let mut st = NotebookState::with_selection(NotebookSelection {
                notebook: Some("2@1".into()),
                page: Some(open.into()),
            });
            st.apply_pages("2@1", &r);
            assert_eq!(st.selection.page.as_deref(), Some(open));
            let mut gone = r.clone();
            gone.nodes.retain(|n| n.id != open);
            st.apply_pages("2@1", &gone);
            assert_eq!(st.selection.page.as_deref(), Some(next), "after {open}");
        }
    }

    #[test]
    fn a_stale_page_read_for_another_notebook_is_ignored() {
        let r = two_notebooks();
        let mut st = NotebookState::default();
        st.apply_list(&r);
        assert!(st.select_notebook("2@1"));
        assert!(!st.apply_pages("1@1", &r));
        assert!(st.pages.is_empty());
        assert!(!st.select_notebook("2@1"));
    }

    #[test]
    fn a_created_notebook_stays_open_until_its_list_entry_arrives() {
        let r = two_notebooks();
        let mut st = NotebookState::default();
        st.apply_list(&r);
        st.open_created("9@1".into());
        st.apply_list(&r);
        assert_eq!(st.selection.notebook.as_deref(), Some("9@1"));
        let mut with = r.clone();
        with.nodes.push(
            serde_json::from_value(json!({"id": "9@1", "kind": "NotebookDoc", "parent": null, "position": 3, "title": "New", "meta": {"format": "notebook"}})).unwrap(),
        );
        st.apply_list(&with);
        assert_eq!(st.selection.notebook.as_deref(), Some("9@1"));
        let mut truncated = r.clone();
        truncated.truncated = true;
        st.apply_list(&truncated);
        assert_eq!(st.selection.notebook.as_deref(), Some("9@1"));
    }

    #[test]
    fn titles_and_ops_match_the_server_schema() {
        let r = two_notebooks();
        let mut st = NotebookState::default();
        st.apply_list(&r);
        assert_eq!(st.next_notebook_title(), "Notebook 3");
        let ops = create_notebook_ops(" Fresh ");
        assert_eq!(ops[0]["meta"]["format"], "notebook");
        assert_eq!(ops[0]["meta"]["title"], "Fresh");
        assert_eq!(ops[1]["meta"]["template"], "ruled");
        assert_eq!(ops[1]["parent"], "$nb");
        assert!(rename_ops("1@1", "Alpha", "  ").is_none());
        assert!(rename_ops("1@1", "Alpha", "Alpha").is_none());
        assert_eq!(
            rename_ops("1@1", "Alpha", "Gamma").unwrap()[0]["value"],
            "Gamma"
        );
        assert_eq!(delete_ops("1@1")[0]["op"], "delete");
    }

    #[test]
    fn edits_count_unicode_scalars_not_bytes() {
        let r = two_notebooks();
        let mut st = NotebookState::default();
        st.apply_list(&r);
        st.select_notebook("2@1");
        st.apply_pages("2@1", &r);
        let block = st.block("6@1").unwrap().clone();
        assert!(edit_block_ops(&block, "héllo").is_none());
        let ops = edit_block_ops(&block, "héllo wörld").unwrap();
        assert_eq!(ops[0]["pos"], 5);
        assert_eq!(ops[0]["delete"], 0);
        assert_eq!(ops[0]["insert"], " wörld");
        let ops = edit_block_ops(&block, "hllo").unwrap();
        assert_eq!(
            (ops[0]["pos"].clone(), ops[0]["delete"].clone()),
            (json!(1), json!(1))
        );
        assert_eq!(edit_block_ops(&block, "").unwrap()[0]["op"], "delete");
    }

    #[test]
    fn local_apply_creates_renames_edits_and_deletes() {
        let mut r = two_notebooks();
        let mut seq = 100;
        let named = apply_local(&mut r, &create_notebook_ops("Fresh"), &mut seq).unwrap();
        let nb = named["nb"].clone();
        let mut st = NotebookState::default();
        st.apply_list(&r);
        assert!(st.list.iter().any(|n| n.id == nb && n.title == "Fresh"));
        st.select_notebook(&nb);
        st.apply_pages(&nb, &r);
        assert_eq!(st.pages.len(), 1);

        let page = st.pages[0].clone();
        let named = apply_local(
            &mut r,
            &new_text_box_ops(&page, (48.0, 48.0), None),
            &mut seq,
        )
        .unwrap();
        st.apply_pages(&nb, &r);
        let b = named["b"].clone();
        assert_eq!(st.block(&b).unwrap().x, Some(48.0));
        let block = st.block(&b).unwrap().clone();
        apply_local(&mut r, &edit_block_ops(&block, "héllo").unwrap(), &mut seq).unwrap();
        st.apply_pages(&nb, &r);
        assert_eq!(notes::text_of(&st.block(&b).unwrap().spans), "héllo");

        apply_local(
            &mut r,
            &rename_ops(&nb, "Fresh", "Renamed").unwrap(),
            &mut seq,
        )
        .unwrap();
        st.apply_list(&r);
        assert!(st.list.iter().any(|n| n.title == "Renamed"));

        apply_local(&mut r, &delete_ops(&nb), &mut seq).unwrap();
        assert!(r.nodes.iter().all(|n| n.id != b && n.id != nb));
    }

    // ---- GoodNotes-style editing -------------------------------------------------------------

    /// A one-page notebook in a local scene, read back into a state.
    fn fresh() -> (SceneResponse, NotebookState, String, u64) {
        let mut r = empty_scene();
        let mut seq = 0;
        let named = apply_local(&mut r, &create_notebook_ops("N"), &mut seq).unwrap();
        let nb = named["nb"].clone();
        let mut st = NotebookState::default();
        st.apply_list(&r);
        st.apply_pages(&nb, &r);
        (r, st, nb, seq)
    }

    fn reload(r: &SceneResponse, st: &mut NotebookState, nb: &str) {
        st.apply_pages(nb, r);
    }

    fn line(x0: f64, y0: f64, x1: f64, y1: f64) -> Vec<Sample> {
        (0..=10)
            .map(|i| {
                let t = f64::from(i) / 10.0;
                Sample::new(x0 + (x1 - x0) * t, y0 + (y1 - y0) * t, POINTER_PRESSURE)
            })
            .collect()
    }

    #[test]
    fn tools_know_what_they_change() {
        assert_eq!(Tool::default(), Tool::Pen);
        assert_eq!(Tool::ALL.len(), 5);
        assert!(Tool::Pen.draws() && Tool::Highlighter.draws());
        assert!(Tool::Eraser.inks() && !Tool::Eraser.draws());
        assert!(!Tool::Text.inks() && Tool::Text.mutates());
        assert!(!Tool::Select.mutates() && !Tool::Select.inks());
        assert!(Tool::Text.has_color() && !Tool::Eraser.has_color());
        assert!(Tool::Pen.has_width() && !Tool::Text.has_width());
        let keys: HashSet<_> = Tool::ALL.iter().map(|t| t.key()).collect();
        assert_eq!(keys.len(), 5);
    }

    #[test]
    fn nib_takes_the_preset_and_widens_a_highlighter() {
        let presets = InkPresets::default();
        assert_eq!(nib(Tool::Pen, 1, 2, &presets), ("#2563eb", 8.0));
        assert_eq!(nib(Tool::Highlighter, 4, 0, &presets), ("#ca8a04", 12.0));
        assert_eq!(
            nib(Tool::Pen, 99, 99, &presets),
            ("#ca8a04", 8.0),
            "out of range clamps"
        );
        assert!(INK_COLORS.iter().all(|c| valid_color(c)));
        assert!(!valid_color("red") && !valid_color("#12345") && !valid_color("#12345g"));
    }

    #[test]
    fn a_stroke_persists_into_one_layer_and_reads_back() {
        let (mut r, mut st, nb, mut seq) = fresh();
        let page = st.pages[0].clone();
        assert!(page.layers.is_empty());
        let ops = finish_stroke_ops(&page, &line(10.0, 10.0, 110.0, 60.0), false, "#2563eb", 4.0)
            .unwrap();
        assert_eq!(ops.as_array().unwrap().len(), 2, "new layer plus stroke");
        assert_eq!(ops[1]["parent"], "$layer");
        assert_eq!(ops[1]["client_id"], "s", "undo needs a client id");
        apply_local(&mut r, &ops, &mut seq).unwrap();
        reload(&r, &mut st, &nb);
        let page = st.pages[0].clone();
        assert_eq!(page.layers.len(), 1);
        assert_eq!(page.strokes.len(), 1);
        let s = &page.strokes[0];
        assert_eq!(
            (s.color.as_str(), s.stroke_width, s.highlighter),
            ("#2563eb", 4.0, false)
        );
        assert!(s.samples.len() >= 2 && s.samples.len() <= 4096);

        // The second stroke goes into the layer that now exists.
        let ops = finish_stroke_ops(
            &page,
            &line(10.0, 100.0, 90.0, 100.0),
            true,
            "#ca8a04",
            12.0,
        )
        .unwrap();
        assert_eq!(ops.as_array().unwrap().len(), 1);
        assert_eq!(ops[0]["parent"], page.layers[0].as_str());
        apply_local(&mut r, &ops, &mut seq).unwrap();
        reload(&r, &mut st, &nb);
        let page = &st.pages[0];
        assert_eq!(page.layers.len(), 1, "no second layer");
        assert_eq!(page.strokes.len(), 2);
        assert!(page.strokes[1].highlighter);
        // A tap is a dot, and nothing at all is no stroke.
        assert!(
            finish_stroke_ops(page, &line(5.0, 5.0, 5.0, 5.0)[..1], false, "#000000", 2.0)
                .is_some()
        );
        assert!(finish_stroke_ops(page, &[], false, "#000000", 2.0).is_none());
    }

    #[test]
    fn the_eraser_hits_strokes_it_touches_and_a_sweep_leaves_no_gaps() {
        let (mut r, mut st, nb, mut seq) = fresh();
        for (a, b) in [
            ((100.0, 100.0), (100.0, 300.0)),
            ((300.0, 100.0), (300.0, 300.0)),
        ] {
            let page = st.pages[0].clone();
            let ops =
                finish_stroke_ops(&page, &line(a.0, a.1, b.0, b.1), false, "#1e293b", 2.0).unwrap();
            apply_local(&mut r, &ops, &mut seq).unwrap();
            reload(&r, &mut st, &nb);
        }
        let page = st.pages[0].clone();
        let (left, right) = (page.strokes[0].id.clone(), page.strokes[1].id.clone());
        let none = HashSet::new();
        assert_eq!(
            erase_at(&page, &none, &[(100.0, 200.0)], ERASER_TOL),
            std::slice::from_ref(&left)
        );
        assert_eq!(
            erase_at(&page, &none, &[(104.0, 200.0)], ERASER_TOL),
            std::slice::from_ref(&left),
            "within reach"
        );
        assert!(
            erase_at(&page, &none, &[(200.0, 200.0)], ERASER_TOL).is_empty(),
            "between them"
        );
        assert!(
            erase_at(&page, &none, &[(100.0, 400.0)], ERASER_TOL).is_empty(),
            "past the end"
        );
        // Hidden (already erased) strokes are not hit again.
        let hidden: HashSet<String> = [left.clone()].into();
        assert!(erase_at(&page, &hidden, &[(100.0, 200.0)], ERASER_TOL).is_empty());

        // Two sparse mouse events 400 px apart: without sweeping, both strokes are missed.
        assert!(erase_at(&page, &none, &[(0.0, 200.0), (400.0, 200.0)], ERASER_TOL).is_empty());
        let pts = sweep((0.0, 200.0), (400.0, 200.0), 4.0);
        assert_eq!(pts.last(), Some(&(400.0, 200.0)));
        assert!(pts
            .windows(2)
            .all(|w| (w[1].0 - w[0].0).abs() <= 4.0 + 1e-9));
        assert_eq!(
            erase_at(&page, &none, &pts, ERASER_TOL),
            [left.clone(), right.clone()]
        );
        assert_eq!(sweep((5.0, 5.0), (5.0, 5.0), 4.0), [(5.0, 5.0)]);

        // Persist: one delete batch removes exactly those strokes.
        let batches = erase_ops(std::slice::from_ref(&left));
        assert_eq!(batches.len(), 1);
        apply_local(&mut r, &batches[0], &mut seq).unwrap();
        reload(&r, &mut st, &nb);
        let ids: Vec<_> = st.pages[0].strokes.iter().map(|s| s.id.clone()).collect();
        assert_eq!(ids, [right]);
        let many: Vec<String> = (0..1200).map(|i| format!("s{i}")).collect();
        let sizes: Vec<usize> = erase_ops(&many)
            .iter()
            .map(|b| b.as_array().unwrap().len())
            .collect();
        assert_eq!(sizes, [500, 500, 200], "split at the per-call limit");
    }

    // ---- Preset sizes, the eraser's reach and its sweep ---------------------------------------

    const SIZED: [Tool; 3] = [Tool::Pen, Tool::Highlighter, Tool::Eraser];

    /// A page with one stroke through `samples`, as the server gives it back.
    fn page_with(samples: &[Sample], highlighter: bool, width: f64) -> Page {
        let (_, st, _, _) = fresh();
        let mut page = st.pages[0].clone();
        let ops = finish_stroke_ops(&page, samples, highlighter, "#1e293b", width).unwrap();
        let meta = &ops.as_array().unwrap().last().unwrap()["meta"];
        page.strokes = vec![local_stroke("s", meta).unwrap()];
        page
    }

    fn erases(page: &Page, at: (f64, f64), radius: f64) -> bool {
        !erase_at(page, &HashSet::new(), &[at], radius).is_empty()
    }

    #[test]
    fn each_ink_tool_has_three_sizes_and_a_range() {
        let p = InkPresets::default();
        assert_eq!(p.pen, [2.0, 4.0, 8.0]);
        assert_eq!(p.highlighter, [12.0, 24.0, 48.0]);
        assert_eq!(p.eraser, [6.0, 12.0, 24.0], "radii");
        assert_eq!(InkPresets::range(Tool::Pen), Some((1.0, 24.0)));
        assert_eq!(InkPresets::range(Tool::Highlighter), Some((4.0, 64.0)));
        assert_eq!(InkPresets::range(Tool::Eraser), Some((2.0, 64.0)));
        for tool in Tool::ALL {
            let sized = SIZED.contains(&tool);
            assert_eq!(tool.has_width(), sized, "{tool:?}");
            assert_eq!(InkPresets::range(tool).is_some(), sized, "{tool:?}");
        }
        for (tool, sizes) in SIZED.into_iter().zip([p.pen, p.highlighter, p.eraser]) {
            assert_eq!([0, 1, 2].map(|i| p.get(tool, i)), sizes, "{tool:?}");
        }
    }

    #[test]
    fn a_preset_is_set_to_the_nearest_whole_px_inside_the_range() {
        for tool in SIZED {
            let (min, max) = InkPresets::range(tool).expect("a sized tool");
            for slot in 0..3 {
                // Quarter steps from well under every range to well over it.
                for quarter in -40..=400 {
                    let asked = f64::from(quarter) / 4.0;
                    let before = InkPresets::default();
                    let mut p = before;
                    p.set(tool, slot, asked);
                    let got = p.get(tool, slot);
                    let what = format!("{tool:?} slot {slot}: asked {asked}, got {got}");
                    assert_eq!(got.fract(), 0.0, "{what}");
                    if asked <= min {
                        assert_eq!(got, min, "{what}");
                    } else if asked >= max {
                        assert_eq!(got, max, "{what}");
                    } else {
                        assert!((got - asked).abs() <= 0.5, "{what}");
                    }
                    // Nothing else moves, and setting the result again changes nothing.
                    for (t, i) in SIZED.into_iter().flat_map(|t| [(t, 0), (t, 1), (t, 2)]) {
                        if (t, i) != (tool, slot) {
                            assert_eq!(p.get(t, i), before.get(t, i), "{what} moved {t:?} {i}");
                        }
                    }
                    let mut again = p;
                    again.set(tool, slot, got);
                    assert_eq!(again, p, "{what}");
                }
                for odd in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
                    let mut p = InkPresets::default();
                    p.set(tool, slot, odd);
                    let got = p.get(tool, slot);
                    assert!((min..=max).contains(&got), "{tool:?}: {odd} gave {got}");
                }
            }
        }
    }

    #[test]
    fn the_widest_pen_and_highlighter_are_saved_and_read_unchanged() {
        for tool in [Tool::Pen, Tool::Highlighter] {
            let (_, max) = InkPresets::range(tool).expect("a sized tool");
            let highlighter = tool == Tool::Highlighter;
            let samples = line(100.0, 100.0, 200.0, 100.0);
            let meta = notes::stroke_meta(&samples, max, "#1e293b", highlighter, None).unwrap();
            // Through text, as the server stores it.
            let meta: Value = serde_json::from_str(&meta.to_string()).unwrap();
            let s = notes::stroke_from_meta("s", &meta).unwrap();
            assert_eq!(
                (s.stroke_width, s.highlighter),
                (max, highlighter),
                "{tool:?}"
            );
        }
    }

    #[test]
    fn the_eraser_reaches_its_radius_past_the_painted_edge_and_no_further() {
        // A mouse has half pressure: an 8 px pen paints 5 px wide, 2.5 px each side of its line.
        let pen = page_with(&line(200.0, 100.0, 200.0, 300.0), false, 8.0);
        for radius in [2.0, 6.0, 12.0, 24.0, 64.0] {
            let edge = 2.5 + radius;
            for side in [-1.0, 1.0] {
                assert!(
                    erases(&pen, (200.0 + side * (edge - 0.05), 200.0), radius),
                    "{radius}"
                );
                assert!(
                    !erases(&pen, (200.0 + side * (edge + 0.05), 200.0), radius),
                    "{radius}"
                );
            }
            // Past the end of the line it is round.
            assert!(
                erases(&pen, (200.0, 300.0 + edge - 0.05), radius),
                "{radius}"
            );
            assert!(
                !erases(&pen, (200.0, 300.0 + edge + 0.05), radius),
                "{radius}"
            );
        }
        // Picking a stroke with a click keeps its own reach of 6 px, whatever the eraser is.
        let none = HashSet::new();
        assert!(stroke_at(&pen, &none, (200.0 + 8.45, 200.0)).is_some());
        assert!(stroke_at(&pen, &none, (200.0 + 8.55, 200.0)).is_none());
    }

    #[test]
    fn a_highlighter_is_hit_up_to_its_painted_edge() {
        // Painted without pressure: 24 px wide is 12 px each side.
        let page = page_with(&line(100.0, 200.0, 300.0, 200.0), true, 24.0);
        for radius in [2.0, 6.0, 24.0] {
            let edge = 12.0 + radius;
            assert!(
                erases(&page, (200.0, 200.0 + edge - 0.05), radius),
                "{radius}"
            );
            assert!(
                !erases(&page, (200.0, 200.0 + edge + 0.05), radius),
                "{radius}"
            );
        }
        let none = HashSet::new();
        assert!(
            stroke_at(&page, &none, (200.0, 217.95)).is_some(),
            "the click pick too"
        );
        assert!(stroke_at(&page, &none, (200.0, 218.05)).is_none());
    }

    #[test]
    fn a_small_eraser_leaves_no_gap_between_two_sweep_points() {
        for (radius, step) in [(2.0, 1.0), (3.0, 1.5), (6.0, 3.0), (8.0, 4.0), (64.0, 4.0)] {
            assert_eq!(sweep_step(radius), step, "radius {radius}");
        }
        // Radius 2 over a 2 px pen (1.25 px painted): it reaches 2.625 px. Both marks sit 90% of
        // that off the path, level with the middle of two points 4 px apart.
        let y = 100.0 + 0.9 * 2.625;
        let dot = page_with(&[Sample::new(42.0, y, POINTER_PRESSURE)], false, 2.0);
        let end = page_with(&line(42.0, y, 42.0, y + 60.0), false, 2.0);
        let swept = |page: &Page, radius: f64| {
            let pts = sweep((0.0, 100.0), (120.0, 100.0), sweep_step(radius));
            !erase_at(page, &HashSet::new(), &pts, radius).is_empty()
        };
        assert!(swept(&dot, 2.0), "a dot between two points");
        assert!(swept(&end, 2.0), "a stroke end between two points");

        // Any size, wherever the dot falls between two points: at 96.8% of the reach it is always
        // caught, and past the reach never.
        for radius in [2.0, 3.0, 5.0, 6.0, 12.0, 24.0, 64.0] {
            let reach = radius + 0.625;
            for tenth in 0..=40 {
                let x = 60.0 + f64::from(tenth) / 10.0;
                for (off, caught) in [(0.968 * reach - 0.01, true), (reach + 0.05, false)] {
                    let dot = Sample::new(x, 100.0 + off, POINTER_PRESSURE);
                    let page = page_with(&[dot], false, 2.0);
                    assert_eq!(
                        swept(&page, radius),
                        caught,
                        "radius {radius}, x {x}, off {off}"
                    );
                }
            }
        }
    }

    #[test]
    fn a_sweep_keeps_its_step_across_a_page_and_stops_at_the_point_cap() {
        let widest_gap = |pts: &[(f64, f64)]| {
            pts.windows(2)
                .map(|w| (w[1].0 - w[0].0).hypot(w[1].1 - w[0].1))
                .fold(0.0, f64::max)
        };
        // Corner to corner of a tall page in one mouse move, at the smallest eraser's step.
        let pts = sweep((0.0, 0.0), (1200.0, 3500.0), 1.0);
        assert!(widest_gap(&pts) <= 1.0 + 1e-9, "gap {}", widest_gap(&pts));
        assert_eq!(pts.last(), Some(&(1200.0, 3500.0)));
        let far = sweep((0.0, 0.0), (1e7, 0.0), 1.0);
        assert_eq!(far.len(), 4096);
        assert_eq!(far.last(), Some(&(1e7, 0.0)));
    }

    #[test]
    fn a_page_switches_between_all_four_templates() {
        let (mut r, mut st, nb, mut seq) = fresh();
        assert_eq!(st.pages[0].template, PageTemplate::Ruled);
        assert!(
            set_template_ops(&st.pages[0], PageTemplate::Ruled).is_none(),
            "already ruled"
        );
        for t in TEMPLATES {
            if let Some(ops) = set_template_ops(&st.pages[0].clone(), t) {
                assert_eq!(ops[0]["value"], t.as_str());
                apply_local(&mut r, &ops, &mut seq).unwrap();
            }
            reload(&r, &mut st, &nb);
            assert_eq!(st.pages[0].template, t);
            assert_eq!(PageTemplate::parse(t.as_str()), Some(t));
        }
        let names: Vec<_> = TEMPLATES.iter().map(|t| t.as_str()).collect();
        assert_eq!(names, ["blank", "ruled", "grid", "dotted"]);
    }

    #[test]
    fn a_text_box_is_placed_clamped_colored_and_moved() {
        let (mut r, mut st, nb, mut seq) = fresh();
        let page = st.pages[0].clone();
        assert_eq!(clamp_box(&page, -5.0, 1e9), (0.0, page.h - 24.0));
        assert_eq!(clamp_box(&page, f64::NAN, 10.0), (0.0, 10.0));
        let ops = new_text_box_ops(&page, (200.4, 300.6), Some("#dc2626"));
        let named = apply_local(&mut r, &ops, &mut seq).unwrap();
        reload(&r, &mut st, &nb);
        let b = named["b"].clone();
        let block = st.block(&b).unwrap().clone();
        assert_eq!((block.x, block.y), (Some(200.0), Some(301.0)));
        assert_eq!(st.block_colors.get(&b).map(String::as_str), Some("#dc2626"));
        assert_eq!(
            new_text_box_ops(&page, (1.0, 1.0), None)
                .as_array()
                .unwrap()
                .len(),
            1
        );
        assert!(
            new_text_box_ops(&page, (1.0, 1.0), Some("javascript:"))
                .as_array()
                .unwrap()
                .len()
                == 1
        );

        let page = st.pages[0].clone();
        assert!(
            move_block_ops(&page, &block, 200.0, 301.0).is_none(),
            "not moved"
        );
        assert!(
            move_block_ops(&page, &block, 200.02, 300.98).is_none(),
            "sub-pixel jitter"
        );
        let ops = move_block_ops(&page, &block, 123.46, -40.0).unwrap();
        assert_eq!(ops.as_array().unwrap().len(), 2, "x and y in one batch");
        apply_local(&mut r, &ops, &mut seq).unwrap();
        reload(&r, &mut st, &nb);
        let moved = st.block(&b).unwrap();
        assert_eq!((moved.x, moved.y), (Some(123.5), Some(0.0)));
        assert!(recolor_ops(&b, "#16a34a").is_some() && recolor_ops(&b, "green").is_none());
    }

    #[test]
    fn pages_scroll_as_one_column_and_the_page_in_view_is_active() {
        let (mut r, mut st, nb, mut seq) = fresh();
        for _ in 0..2 {
            apply_local(&mut r, &add_page_ops(&nb), &mut seq).unwrap();
        }
        reload(&r, &mut st, &nb);
        assert_eq!(st.pages.len(), 3);
        let layout = page_layout(&st.pages, 0.5);
        let h = 1056.0 * 0.5;
        assert_eq!(layout[0], (PAGE_PAD, h));
        assert_eq!(layout[1], (PAGE_PAD * 2.0 + h, h));
        assert_eq!(content_height(&layout), PAGE_PAD * 4.0 + h * 3.0);
        assert_eq!(content_height(&[]), 0.0);

        let view = 400.0;
        assert_eq!(active_page(&layout, 0.0, view), Some(0));
        // Half way through the gap, the page with more on screen wins.
        let into_second = layout[1].0 - 100.0;
        assert_eq!(active_page(&layout, into_second, view), Some(1));
        assert_eq!(active_page(&layout, layout[2].0, view), Some(2));
        assert_eq!(active_page(&[], 0.0, view), None);
        assert_eq!(
            active_page(&layout, 1e6, view),
            None,
            "scrolled past everything"
        );

        let max = content_height(&layout) - view;
        assert_eq!(scroll_target(&layout, 0, max), Some(0.0));
        assert_eq!(scroll_target(&layout, 1, max), Some(layout[1].0 - PAGE_PAD));
        assert_eq!(
            scroll_target(&layout, 2, 10.0),
            Some(10.0),
            "clamped to the end"
        );
        assert_eq!(scroll_target(&layout, 3, max), None);

        assert!(near_view(layout[0], 0.0, view, 0.0));
        assert!(!near_view(layout[2], 0.0, view, 100.0));
        assert!(near_view(layout[2], layout[1].0 + 300.0, view, 100.0));
    }

    #[test]
    fn sizes_are_points_drawn_at_four_thirds_of_a_pixel_each() {
        assert!((pt_to_px(11.0) - 14.666_666).abs() < 1e-4);
        assert_eq!(pt_to_px(12.0), 16.0);
        assert_eq!(
            doc_block_style(DocBlock::Paragraph).0,
            11.0,
            "body text is 11 pt"
        );
        assert_eq!(doc_block_style(DocBlock::Quote).0, 11.0);
    }

    #[test]
    fn typed_text_is_a_step_per_word_and_only_when_nothing_is_replaced() {
        assert_eq!(word_chunks("Brand new line"), ["Brand ", "new ", "line"]);
        assert_eq!(word_chunks(" today"), [" today"]);
        assert_eq!(word_chunks("a  b "), ["a  ", "b "]);
        let mut b = block(RichBlockKind::Paragraph, 0);
        b.spans = vec![cboard_core::notes::Span::plain("Ship it")];
        let steps = typing_steps(&b, "Ship it is new here");
        let inserted: Vec<&str> = steps
            .iter()
            .map(|s| s[0]["insert"].as_str().unwrap())
            .collect();
        assert_eq!(inserted, [" is ", "new ", "here"]);
        let at: Vec<u64> = steps
            .iter()
            .map(|s| s[0]["pos"].as_u64().unwrap())
            .collect();
        assert_eq!(at, [7, 11, 15], "each lands after the one before");
        // A word typed over another, a deletion and a one-word insert are one step each.
        assert_eq!(typing_steps(&b, "Ship at").len(), 1);
        assert_eq!(typing_steps(&b, "Ship").len(), 1);
        assert_eq!(typing_steps(&b, "Ship it now").len(), 1);
        assert!(typing_steps(&b, "Ship it").is_empty(), "nothing changed");
        // A pasted wall of text is one step, not forty.
        let wall = "w ".repeat(60);
        assert_eq!(typing_steps(&b, &format!("Ship it {wall}")).len(), 1);
    }

    #[test]
    fn ink_edits_undo_and_redo_through_the_scene_history() {
        use cboard_core::undo::UndoHistory;
        let (mut r, mut st, nb, mut seq) = fresh();
        let mut history = UndoHistory::new();
        let page = st.pages[0].clone();
        let ops =
            finish_stroke_ops(&page, &line(10.0, 10.0, 80.0, 80.0), false, "#1e293b", 2.0).unwrap();
        // Capture before the write, record with the nodes it created.
        let pending = history
            .capture(&SceneView(&r), &parse_ops(&ops).unwrap())
            .unwrap();
        let created = apply_local_ordered(&mut r, &ops, &mut seq).unwrap();
        history.record(pending, &created).unwrap();
        reload(&r, &mut st, &nb);
        assert_eq!(st.pages[0].strokes.len(), 1);

        let undo = history.undo(&SceneView(&r)).unwrap().unwrap();
        let ops = serde_json::to_value(&undo.ops).unwrap();
        let created = apply_local_ordered(&mut r, &ops, &mut seq).unwrap();
        history.resolve(&undo, &created);
        reload(&r, &mut st, &nb);
        assert!(st.pages[0].strokes.is_empty(), "undo removed the stroke");

        let redo = history.redo(&SceneView(&r)).unwrap().unwrap();
        let ops = serde_json::to_value(&redo.ops).unwrap();
        let created = apply_local_ordered(&mut r, &ops, &mut seq).unwrap();
        history.resolve(&redo, &created);
        reload(&r, &mut st, &nb);
        assert_eq!(st.pages[0].strokes.len(), 1, "redo brought it back");

        // Erasing is undoable too: the stroke comes back (under a new id).
        let id = st.pages[0].strokes[0].id.clone();
        let del = erase_ops(&[id]);
        let pending = history
            .capture(&SceneView(&r), &parse_ops(&del[0]).unwrap())
            .unwrap();
        apply_local_ordered(&mut r, &del[0], &mut seq).unwrap();
        history.record(pending, &[]).unwrap();
        reload(&r, &mut st, &nb);
        assert!(st.pages[0].strokes.is_empty());
        let undo = history.undo(&SceneView(&r)).unwrap().unwrap();
        let created =
            apply_local_ordered(&mut r, &serde_json::to_value(&undo.ops).unwrap(), &mut seq)
                .unwrap();
        history.resolve(&undo, &created);
        reload(&r, &mut st, &nb);
        assert_eq!(st.pages[0].strokes.len(), 1, "erase undone");
    }

    #[test]
    fn a_lasso_selects_moves_and_deletes_strokes_through_the_scene_ops() {
        let (mut resp, mut st, nb, mut nonce) = fresh();
        let page = st.selected_page().unwrap().clone();
        for pts in [
            line(100.0, 100.0, 200.0, 100.0),
            line(100.0, 400.0, 200.0, 400.0),
        ] {
            let ops = finish_stroke_ops(&page, &pts, false, "#1e293b", 4.0).unwrap();
            apply_local(&mut resp, &ops, &mut nonce).unwrap();
        }
        reload(&resp, &mut st, &nb);
        let page = st.selected_page().unwrap().clone();
        let none = HashSet::new();
        // A lasso around the first stroke only.
        let around = [(80.0, 80.0), (220.0, 80.0), (220.0, 130.0), (80.0, 130.0)];
        let ids = lasso_select(&page, &none, &around);
        assert_eq!(ids.len(), 1);
        // Fewer than 3 points select nothing.
        assert!(lasso_select(&page, &none, &around[..2]).is_empty());
        // A click on the stroke picks it; a click on empty paper picks nothing.
        assert_eq!(
            stroke_at(&page, &none, (150.0, 100.0)),
            Some(ids[0].clone())
        );
        assert_eq!(stroke_at(&page, &none, (150.0, 250.0)), None);
        // The frame wraps the ink with a margin.
        let (x, y, w, h) = selection_box(&page, &ids).unwrap();
        assert!(x < 100.0 && y < 100.0 && x + w > 200.0 && y + h > 100.0);
        // Moving: under a pixel is no move; otherwise one set_meta pair for the stroke.
        assert!(move_strokes_ops(&page, &ids, 0.2, 0.3).is_none());
        let ops = move_strokes_ops(&page, &ids, 30.0, 10.0).unwrap();
        assert_eq!(ops.as_array().unwrap().len(), 2);
        apply_local(&mut resp, &ops, &mut nonce).unwrap();
        reload(&resp, &mut st, &nb);
        let moved = st.selected_page().unwrap().clone();
        let again = selection_box(&moved, &ids).unwrap();
        assert!((again.0 - x - 30.0).abs() < 0.5 && (again.1 - y - 10.0).abs() < 0.5);
        // Delete: one batch, and the stroke is gone from the read-back.
        let del = erase_ops(&ids);
        assert_eq!(del.len(), 1);
        apply_local(&mut resp, &del[0], &mut nonce).unwrap();
        reload(&resp, &mut st, &nb);
        assert_eq!(st.selected_page().unwrap().strokes.len(), 1);
    }

    #[test]
    fn a_text_box_on_ruled_paper_takes_the_row_of_the_click() {
        // Rules are at 96, 128, 160...: a click anywhere in 128..160 gives the row from 128.
        for y in [129.0, 144.0, 159.0] {
            assert_eq!(text_box_top(PageTemplate::Ruled, y), 130.0);
        }
        assert_eq!(text_box_top(PageTemplate::Ruled, 96.0), 98.0);
        // Above the first rule the rows continue upward.
        assert_eq!(text_box_top(PageTemplate::Ruled, 90.0), 66.0);
        // Other templates centre the 32 px line on the pointer.
        assert_eq!(text_box_top(PageTemplate::Grid, 200.0), 184.0);
        assert_eq!(text_box_top(PageTemplate::Blank, 200.0), 184.0);
    }

    #[test]
    fn template_lines_stay_on_their_page_coordinate_at_any_zoom_and_scale() {
        for s in [1.0_f32, 1.25, 1.5, 2.0] {
            let mut z = ZOOM_MIN as f32;
            while z <= ZOOM_MAX as f32 {
                for (template, w, h) in [
                    (PageTemplate::Ruled, 816.0, 1056.0),
                    (PageTemplate::Grid, 816.0, 1056.0),
                ] {
                    let sigma = if template == PageTemplate::Ruled {
                        32.0
                    } else {
                        24.0
                    } * f64::from(z)
                        * f64::from(s);
                    let lines = template_lines_dev(template, w, h, z, s);
                    let step = lod_stride(sigma);
                    for (i, y) in lines.rows.iter().enumerate() {
                        let k = (i * step) as f64;
                        let exact = if template == PageTemplate::Ruled {
                            (96.0 + k * 32.0) * f64::from(z) * f64::from(s)
                        } else {
                            (k + step as f64) * 24.0 * f64::from(z) * f64::from(s)
                        };
                        assert!(
                            (f64::from(*y) - exact).abs() <= 0.5 + 1e-3,
                            "{template:?} z={z} s={s} line {i}: {y} vs {exact}"
                        );
                    }
                    // Gaps are floor or ceil of the true gap.
                    let gap = sigma * step as f64;
                    for pair in lines.rows.windows(2) {
                        let g = f64::from(pair[1] - pair[0]);
                        assert!(
                            g >= gap.floor() - 1e-3 && g <= gap.ceil() + 1e-3,
                            "{template:?} z={z} s={s}: gap {g} vs {gap}"
                        );
                    }
                }
                z += 0.0371;
            }
        }
    }

    #[test]
    fn template_line_count_is_constant_while_lines_are_not_thinned() {
        // Ruled: rules at 96, 128, ... 1024 on a 1056 page = 30 lines at every zoom that keeps
        // them 6 device px apart or more.
        for s in [1.0_f32, 1.25, 2.0] {
            for z in [0.25_f32, 0.4, 0.5, 0.9, 1.0, 1.237, 2.0, 3.0] {
                if 32.0 * f64::from(z) * f64::from(s) < MIN_RULE_GAP_DEV {
                    continue;
                }
                let n = template_lines_dev(PageTemplate::Ruled, 816.0, 1056.0, z, s)
                    .rows
                    .len();
                assert_eq!(n, 30, "ruled lines at z={z} s={s}");
            }
        }
        // Grid: 24 px cells, edges excluded: 43 rows and 33 columns on 816 x 1056.
        let g = template_lines_dev(PageTemplate::Grid, 816.0, 1056.0, 1.0, 1.0);
        assert_eq!((g.rows.len(), g.cols.len()), (43, 33));
        // A zoomed-out page thins its lines out instead of filling solid.
        let far = template_lines_dev(PageTemplate::Grid, 816.0, 1056.0, 0.2, 1.0);
        assert!(far.rows.len() < 43);
        assert!(
            template_lines_dev(PageTemplate::Blank, 816.0, 1056.0, 1.0, 1.0)
                .rows
                .is_empty()
        );
    }

    #[test]
    fn dot_diameter_grows_smoothly_with_the_zoom() {
        let mut last = 0.0_f32;
        let mut z = 0.25_f32;
        while z <= 3.0 {
            let d = dot_diameter_dev(z, 1.25);
            assert!(d >= last, "monotonic at {z}");
            assert!((d - 1.6 * z * 1.25).abs() < 1e-4, "no integer clamp");
            last = d;
            z += 0.01;
        }
    }

    #[test]
    fn button_zoom_lands_on_crisp_stops() {
        for s in [1.0_f32, 1.25, 1.5, 2.0] {
            let mut z = 1.0_f64;
            for _ in 0..40 {
                z = step_zoom_crisp(z, 1, s);
                let ruled = 32.0 * z * f64::from(s);
                let grid = 24.0 * z * f64::from(s);
                if z < ZOOM_MAX {
                    assert!(
                        (ruled - ruled.round()).abs() < 1e-6,
                        "ruled gap at {z} x {s}"
                    );
                    assert!((grid - grid.round()).abs() < 1e-6, "grid gap at {z} x {s}");
                }
            }
            assert_eq!(z, ZOOM_MAX);
            for _ in 0..80 {
                z = step_zoom_crisp(z, -1, s);
            }
            assert_eq!(z, ZOOM_MIN);
        }
        // Steps are about 10% at every display scale, and a wheel zoom off a stop snaps to the next.
        assert!((step_zoom_crisp(1.0, 1, 1.25) - 1.1).abs() < 1e-9);
        assert!(step_zoom_crisp(1.237, 1, 1.25) > 1.237);
        assert!(step_zoom_crisp(1.237, -1, 1.25) < 1.237);
        // Fit rounds down to a stop, so the page still fits.
        let f = crisp_fit(0.7351, 1.0);
        assert!(f <= 0.7351 && 0.7351 - f < 0.125);
    }

    #[test]
    fn zoom_keeps_the_point_under_the_pointer_still_and_stays_in_range() {
        // A pointer 100 px into the view, content scrolled 300 px: doc point 400 stays at 100.
        let off = zoom_anchored_offset(-300.0, 100.0, 1.0, 2.0);
        assert!((100.0 - (400.0 * 2.0 + off)).abs() < 0.001);
        assert_eq!(zoom_anchored_offset(-300.0, 100.0, 1.0, 1.0), -300.0);
        assert_eq!(zoom_anchored_offset(-300.0, 100.0, 0.0, 1.0), -300.0);
        assert!(
            (ZOOM_MIN, ZOOM_MAX) == (0.25, 3.0),
            "the web client's range"
        );
        assert!((step_zoom(1.0, 1) - 1.1).abs() < 1e-9);
        assert_eq!(step_zoom(ZOOM_MAX, 1), ZOOM_MAX);
        assert_eq!(fit_zoom(600.0, 800.0), 0.75);
    }

    #[test]
    fn a_document_edit_keeps_an_emptied_paragraph_and_headings_open_space() {
        let block = Block {
            id: "a".into(),
            kind: cboard_core::scene::RichBlockKind::Paragraph,
            spans: vec![cboard_core::notes::Span::plain("hello")],
            pos: 0,
            level: 1,
            list: ListStyle::Bullet,
            checked: false,
            x: None,
            y: None,
            w: None,
            look: Default::default(),
        };
        // Emptying the text removes the characters but never the block.
        assert_eq!(
            doc_edit_ops(&block, ""),
            vec![json!({"op": "edit_text", "node": "a", "pos": 0, "delete": 5, "insert": ""})]
        );
        assert!(doc_edit_ops(&block, "hello").is_empty());
        let (top1, _) = doc_block_spacing(DocBlock::Heading(1));
        let (top2, _) = doc_block_spacing(DocBlock::Heading(2));
        let (top_p, _) = doc_block_spacing(DocBlock::Paragraph);
        assert!(
            top1 > top2 && top2 > top_p,
            "bigger headings open more space"
        );
    }

    fn list_item(id: &str, list: ListStyle, checked: bool) -> Block {
        Block {
            id: id.into(),
            kind: RichBlockKind::List,
            list,
            checked,
            ..block(RichBlockKind::List, 1)
        }
    }

    #[test]
    fn numbered_and_task_items_are_their_own_block_types_stored_beside_list() {
        let bullet = list_item("1@1", ListStyle::Bullet, false);
        let numbered = list_item("2@1", ListStyle::Numbered, false);
        let task = list_item("3@1", ListStyle::Task, true);
        assert_eq!(DocBlock::of(&bullet), DocBlock::List);
        assert_eq!(DocBlock::of(&numbered), DocBlock::Numbered);
        assert_eq!(DocBlock::of(&task), DocBlock::Task);
        assert!(DocBlock::ALL.iter().filter(|b| b.is_list()).count() == 3);
        assert_eq!(DocBlock::Numbered.label(), "1. List");

        // A paragraph becomes a numbered item: the server only knows `list`, so the style is meta.
        let para = block(RichBlockKind::Paragraph, 1);
        let ops = set_block_type_ops(&para, DocBlock::Numbered).unwrap();
        assert_eq!(ops[0]["value"], "list");
        assert_eq!(
            (ops[1]["key"].as_str(), ops[1]["value"].as_str()),
            (Some("list"), Some("numbered"))
        );
        // A bullet needs no marker; leaving a task clears the marker and the tick.
        let ops = set_block_type_ops(&para, DocBlock::List).unwrap();
        assert_eq!(ops.as_array().unwrap().len(), 1);
        let ops = set_block_type_ops(&task, DocBlock::Paragraph).unwrap();
        let keys: Vec<_> = ops
            .as_array()
            .unwrap()
            .iter()
            .map(|o| o["key"].as_str().unwrap())
            .collect();
        assert_eq!(keys, ["block", "list", "checked"]);
        assert_eq!(ops[1]["value"], Value::Null);
        // Task to numbered keeps nothing of the tick; the same type is a no-op.
        assert!(set_block_type_ops(&numbered, DocBlock::Numbered).is_none());
        let ops = set_block_type_ops(&task, DocBlock::Numbered).unwrap();
        assert_eq!(ops.as_array().unwrap().last().unwrap()["key"], "checked");
        // Bullet to numbered changes only the marker.
        let ops = set_block_type_ops(&bullet, DocBlock::Numbered).unwrap();
        assert_eq!(ops[1]["value"], "numbered");
    }

    #[test]
    fn a_numbered_run_counts_from_one_and_restarts_after_any_other_block() {
        let n = |id: &str| list_item(id, ListStyle::Numbered, false);
        let blocks = vec![
            n("1@1"),
            n("2@1"),
            block(RichBlockKind::Paragraph, 1),
            n("3@1"),
            list_item("4@1", ListStyle::Task, true),
            list_item("5@1", ListStyle::Task, false),
            list_item("6@1", ListStyle::Bullet, false),
            n("7@1"),
        ];
        assert_eq!(
            list_markers(&blocks),
            [
                ListMarker::Number(1),
                ListMarker::Number(2),
                ListMarker::None,
                ListMarker::Number(1),
                ListMarker::Task { checked: true },
                ListMarker::Task { checked: false },
                ListMarker::Bullet,
                ListMarker::Number(1),
            ]
        );
    }

    #[test]
    fn ticking_a_task_flips_meta_checked() {
        let open = list_item("3@1", ListStyle::Task, false);
        assert_eq!(toggle_task_ops(&open)[0]["value"], true);
        let done = list_item("3@1", ListStyle::Task, true);
        assert_eq!(toggle_task_ops(&done)[0]["value"], false);
    }

    #[test]
    fn the_local_scene_applies_marks_and_edits_keep_them() {
        let mut resp: SceneResponse = serde_json::from_value(json!({"nodes": [
            {"id": "1@1", "kind": "NotebookDoc", "parent": null, "position": 0, "title": "D"},
            {"id": "2@1", "kind": "SpatialCanvas", "parent": "1@1", "position": 0, "meta": {"template": "doc"}},
            {"id": "3@1", "kind": "RichBlock", "parent": "2@1", "position": 0, "text": "hello world"}
        ]})).unwrap();
        let mut seq = 0;
        apply_local_ordered(
            &mut resp,
            &json!([{"op": "mark", "node": "3@1", "start": 6, "end": 11, "key": "bold", "value": true}]),
            &mut seq,
        )
        .unwrap();
        let spans = |r: &SceneResponse| node_spans(r.nodes.iter().find(|n| n.id == "3@1").unwrap());
        let bold = |t: &str| {
            let mut s = cboard_core::notes::Span::plain(t);
            s.marks.insert("bold".into(), json!(true));
            s
        };
        assert_eq!(
            spans(&resp),
            vec![cboard_core::notes::Span::plain("hello "), bold("world")]
        );
        // Typing at the start leaves the bold run alone; the text is the plain text of the spans.
        apply_local_ordered(
            &mut resp,
            &json!([{"op": "edit_text", "node": "3@1", "pos": 0, "insert": "oh "}]),
            &mut seq,
        )
        .unwrap();
        let node = resp.nodes.iter().find(|n| n.id == "3@1").unwrap();
        assert_eq!(node.text, "oh hello world");
        assert_eq!(spans(&resp).last(), Some(&bold("world")));
        // Unmarking everything returns to plain text.
        apply_local_ordered(
            &mut resp,
            &json!([{"op": "mark", "node": "3@1", "start": 9, "end": 14, "key": "bold", "value": null}]),
            &mut seq,
        )
        .unwrap();
        assert!(resp
            .nodes
            .iter()
            .find(|n| n.id == "3@1")
            .unwrap()
            .richtext
            .is_null());
        assert!(apply_local_ordered(
            &mut resp,
            &json!([{"op": "mark", "node": "3@1", "start": 0, "end": 99, "key": "bold", "value": true}]),
            &mut seq
        )
        .is_err());
    }

    fn looked(id: &str, kind: RichBlockKind, list: ListStyle, indent: u8) -> Block {
        Block {
            id: id.into(),
            kind,
            list,
            look: cboard_notes::notes::BlockLook {
                indent,
                ..Default::default()
            },
            ..block(kind, 1)
        }
    }

    #[test]
    fn nested_numbered_items_count_on_their_own_level_and_restart_under_a_new_parent() {
        let n = |id: &str, indent| looked(id, RichBlockKind::List, ListStyle::Numbered, indent);
        let bullet = looked("bu", RichBlockKind::List, ListStyle::Bullet, 1);
        let para = looked("p", RichBlockKind::Paragraph, ListStyle::Bullet, 0);
        let blocks = [
            n("a", 0),
            n("b", 1),
            n("c", 1),
            n("d", 0),
            n("e", 1),
            bullet,
            n("f", 1),
            para,
            n("g", 0),
        ];
        let numbers: Vec<Option<usize>> = list_markers(&blocks)
            .into_iter()
            .map(|m| match m {
                ListMarker::Number(n) => Some(n),
                _ => None,
            })
            .collect();
        assert_eq!(
            numbers,
            [
                Some(1),
                Some(1),
                Some(2),
                Some(2),
                Some(1),
                None,
                Some(1), // a bullet at its level ends that level's run
                None,
                Some(1) // a paragraph ends every run
            ]
        );
        assert_eq!(
            [
                number_label(3, 0),
                number_label(3, 1),
                number_label(4, 2),
                number_label(27, 1)
            ],
            ["3.", "c.", "iv.", "aa."]
        );
    }

    #[test]
    fn look_ops_set_clear_and_skip_no_ops() {
        let mut b = block(RichBlockKind::Paragraph, 1);
        assert!(align_ops(&b, Align::Left).is_none());
        assert_eq!(
            align_ops(&b, Align::Center).unwrap(),
            json!([{"op": "set_meta", "node": "9@1", "key": "align", "value": "center"}])
        );
        b.look.align = Align::Center;
        assert_eq!(align_ops(&b, Align::Left).unwrap()[0]["value"], Value::Null);
        // Indent steps within 0..=MAX_INDENT and never writes a no-op.
        assert!(indent_ops(&b, -1).is_none());
        assert_eq!(indent_ops(&b, 1).unwrap()[0]["value"], json!(1));
        b.look.indent = MAX_INDENT;
        assert!(indent_ops(&b, 1).is_none());
        assert_eq!(
            indent_ops(&b, -1).unwrap()[0]["value"],
            json!(MAX_INDENT - 1)
        );
        b.look.indent = 1;
        assert_eq!(indent_ops(&b, -1).unwrap()[0]["value"], Value::Null);
        assert_eq!(font_ops(&b, DocFont::Serif).unwrap()[0]["value"], "serif");
        assert!(font_ops(&b, DocFont::Sans).is_none());
        assert_eq!(size_ops(&b, Some(200)).unwrap()[0]["value"], json!(72));
        assert_eq!(size_ops(&b, Some(2)).unwrap()[0]["value"], json!(8));
        assert!(size_ops(&b, None).is_none());
        b.look.font = DocFont::Mono;
        b.look.size = Some(20);
        let cleared = clear_look_ops(&b);
        let keys: Vec<&str> = cleared.iter().filter_map(|o| o["key"].as_str()).collect();
        assert_eq!(keys, ["align", "indent", "font", "size"]);
        // A divider takes none of them.
        b.look.divider = true;
        assert!(align_ops(&b, Align::Right).is_none());
        assert!(indent_ops(&b, 1).is_none());
    }

    #[test]
    fn a_divider_is_an_empty_paragraph_with_meta_divider_and_a_paragraph_after_it() {
        let ops = divider_ops("pg", 3);
        assert_eq!(
            ops[0]["meta"],
            json!({"block": "paragraph", "divider": true})
        );
        assert_eq!(
            (ops[0]["index"].as_u64(), ops[1]["index"].as_u64()),
            (Some(3), Some(4))
        );
        assert_eq!(ops[1]["client_id"], "b");
        let parsed = parse_ops(&ops).unwrap();
        assert_eq!(parsed.len(), 2);
        // Turning a typed "---" into one drops the text.
        let mut b = block(RichBlockKind::Paragraph, 1);
        b.spans = vec![cboard_core::notes::Span::plain("---")];
        let ops = make_divider_ops(&b);
        assert_eq!(ops[0]["delete"], json!(3));
        assert_eq!(
            ops[1],
            json!({"op": "set_meta", "node": "9@1", "key": "divider", "value": true})
        );
    }

    #[test]
    fn the_local_scene_refuses_what_the_server_refuses() {
        let (mut r, _, _, mut seq) = fresh();
        let page = r
            .nodes
            .iter()
            .find(|n| n.kind == "SpatialCanvas")
            .map(|n| n.id.clone())
            .expect("a notebook starts with a page");
        let ops = json!([{"op": "create", "kind": "RichBlock", "parent": page, "client_id": "b",
            "meta": {"block": "paragraph"}, "text": "hello"}]);
        let made = apply_local(&mut r, &ops, &mut seq).unwrap();
        let id = made["b"].clone();
        let mark = |key: &str, value: Value| json!([{"op": "mark", "node": id, "start": 0, "end": 3, "key": key, "value": value}]);
        assert!(apply_local(&mut r, &mark("color", json!("#dc2626")), &mut seq).is_ok());
        assert!(apply_local(&mut r, &mark("highlight", json!("#fef08a")), &mut seq).is_ok());
        assert!(apply_local(&mut r, &mark("color", json!("red")), &mut seq).is_err());
        assert!(apply_local(&mut r, &mark("fontsize", json!(14)), &mut seq).is_err());
    }
}
