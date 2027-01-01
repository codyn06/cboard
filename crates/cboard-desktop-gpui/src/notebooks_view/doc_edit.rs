//! The editor of a document: one selection over every block, in one coordinate space
//! ([de::Pos]: block index and byte of the block's source text). The blocks of the open page are
//! the one copy of the text, so a key changes them in the same frame it is pressed; the server is
//! written by a diff of that copy against what it last held ([de::plan_sync]), a moment later and
//! one write at a time. Text is drawn by [DocText], an element that shapes the marks into text runs
//! itself and paints the selection and the caret, so the pixels the pointer hits are the pixels the
//! caret sits on.

use super::*;
use crate::doc_editor::{self as de, EditKind, History, Pos, Sel, Snapshot, TempIds};
use gpui_kit::{
    AvailableSpace, Element, ElementId, ElementInputHandler, EntityInputHandler, GlobalElementId,
    InspectorElementId, LayoutId, SharedString, Size, Style, TextAlign, TextRun, TextStyle,
    UTF16Selection, WrappedLine,
};
use serde_json::{json, Map};
use std::{cell::Cell, ops::Range, time::Duration};
use tokio::sync::Mutex as AsyncMutex;

/// How long the pointer rests after the last edit before it is written (typing is batched).
const SAVE_DELAY: Duration = Duration::from_millis(150);
/// Retries of a failed write (2 s, then 4 s, then 8 s) before it waits for the next edit.
const MAX_RETRIES: u32 = 3;
/// How many ops one write carries (the server takes 500).
const WRITE_CHUNK: usize = cboard_core::scene::MAX_OPS_PER_CALL * 4 / 5;

// ---- State ------------------------------------------------------------------------------------

/// What the editor holds besides the blocks themselves.
pub(super) struct DocEd {
    /// The selection: anchor and head. The head is where the caret is.
    pub sel: Sel,
    /// Whether a caret exists (a click or a key put it there; Escape and Annotate take it away).
    pub active: bool,
    /// Whether the editor held the keyboard focus at the last frame.
    pub focused: bool,
    pub focus: FocusHandle,
    /// The caret is drawn at the end of the row above a wrap, not at the start of the row below.
    pub upstream: bool,
    /// The x the caret keeps over a run of Up and Down.
    pub goal_x: Option<Pixels>,
    /// Marks a bare caret was told to type with (Bold toggled with nothing selected).
    pub pending: Option<Map<String, Value>>,
    pub ids: TempIds,
    pub history: History,
    /// The blocks the server holds, as of the last write or read.
    pub base: Vec<Block>,
    /// The page those blocks are on, and the notebook it is in.
    pub page: String,
    pub notebook: String,
    pub seq: u64,
    pub dirty: bool,
    pub in_flight: bool,
    /// A write that may or may not be stored: it is sent again before anything new is planned.
    /// `dirty` stays set with it.
    unsure: Option<Write>,
    /// What the save in flight knows of the server, for the exit to go on from.
    saving: Option<Arc<AsyncMutex<Held>>>,
    /// The app is ending: the last write is on its way, and nothing may be sent after it.
    exiting: bool,
    pub again: bool,
    /// Bumped by every edit and every write step: a read begun before it is stale.
    pub epoch: u64,
    pub timer: Option<Task<()>>,
    /// Where each block's text was last painted.
    pub layouts: Rc<RefCell<HashMap<String, BlockLayout>>>,
    /// The caret is to be scrolled into view when it next paints.
    pub reveal: Rc<Cell<bool>>,
    /// The anchor of a drag with the button down, and the last pointer position.
    pub drag: Option<Point<Pixels>>,
    pub drag_task: Option<Task<()>>,
    /// What was last copied here with a picture in it, and the text the clipboard got for it:
    /// other apps take only that.
    pub copied: Option<(String, Vec<Block>)>,
    /// Text an input method has marked (composition): the range it covers, in source bytes.
    pub marked: Option<(usize, Range<usize>)>,
    /// Failed writes in a row (the retry waits longer each time and gives up after a few).
    pub failures: u32,
    /// A read that arrived during a write was dropped: ask again once the write is settled.
    pub skipped_read: bool,
    /// A document the writer asked for while a write was in flight: opened once it settles.
    pub switch_to: Option<String>,
    /// New document asked for while a write was in flight: made once it settles.
    pub create_after: bool,
}

impl DocEd {
    pub(super) fn new(focus: FocusHandle) -> Self {
        Self {
            sel: Sel::default(),
            active: false,
            focused: false,
            focus,
            upstream: false,
            goal_x: None,
            pending: None,
            ids: TempIds::default(),
            history: History::default(),
            base: Vec::new(),
            page: String::new(),
            notebook: String::new(),
            seq: 0,
            dirty: false,
            in_flight: false,
            unsure: None,
            saving: None,
            exiting: false,
            again: false,
            epoch: 0,
            timer: None,
            layouts: Rc::new(RefCell::new(HashMap::new())),
            reveal: Rc::new(Cell::new(false)),
            drag: None,
            drag_task: None,
            copied: None,
            marked: None,
            failures: 0,
            skipped_read: false,
            switch_to: None,
            create_after: false,
        }
    }

    /// Edits the server has not got yet, or is getting.
    pub(super) fn busy(&self) -> bool {
        self.dirty || self.in_flight
    }
}

/// One request of a save.
#[derive(Clone)]
struct Write {
    /// Names the write, so the server stores a repeat of it once.
    key: String,
    ops: Value,
    steps: Vec<de::Step>,
}

fn plan_writes(plan: de::SyncPlan) -> Vec<Write> {
    de::chunk_groups(plan.groups, WRITE_CHUNK)
        .into_iter()
        .map(|groups| Write {
            key: uuid::Uuid::now_v7().to_string(),
            ops: groups
                .iter()
                .flat_map(|g| &g.ops)
                .filter_map(|o| serde_json::to_value(o).ok())
                .collect(),
            steps: groups.into_iter().map(|g| g.step).collect(),
        })
        .collect()
}

/// What the server holds of a page, as far as its answers tell. A save moves it on write by write.
struct Held {
    page: String,
    base: Vec<Block>,
    /// The real id of each block created since the save began, by its temporary one.
    real: HashMap<String, String>,
    unsure: Option<Write>,
}

impl Held {
    fn stored(&mut self, write: &Write, created: impl Iterator<Item = (Option<String>, String)>) {
        let made = created.filter_map(|(client, id)| Some((client?, id)));
        let real = de::advance(&mut self.base, &write.steps, &made.collect());
        self.real.extend(real);
    }

    async fn send(
        &mut self,
        api: &ApiClient,
        project: &str,
        write: Write,
        sent_before: bool,
    ) -> Result<(), String> {
        // Until an answer comes, also if this is cut off.
        let write = self.unsure.insert(write).clone();
        let answer = api
            .write_scene_ops_once(project, &write.ops, &write.key)
            .await;
        match answer {
            Ok(reply) => {
                self.unsure = None;
                let created = reply.created.into_iter();
                self.stored(&write, created.map(|c| (c.client_id, c.node_id)));
                Ok(())
            }
            Err(e) => {
                if e.refused(sent_before) {
                    self.unsure = None;
                }
                Err(e.message)
            }
        }
    }

    /// Learns whether the write without an answer is stored, by sending it again.
    async fn settle(&mut self, api: &ApiClient, project: &str) -> Result<(), String> {
        match self.unsure.clone() {
            Some(write) => self.send(api, project, write, true).await,
            None => Ok(()),
        }
    }

    async fn send_all(
        &mut self,
        api: &ApiClient,
        project: &str,
        writes: Vec<Write>,
    ) -> Result<(), String> {
        for write in writes {
            self.send(api, project, write, false).await?;
        }
        Ok(())
    }
}

fn name_blocks(blocks: &mut [Block], real: &HashMap<String, String>) {
    for b in blocks {
        if let Some(n) = real.get(&b.id) {
            b.id = n.clone();
        }
    }
}

// ---- Layout of one block -----------------------------------------------------------------------

/// Where one block's text sits on screen, as it was painted.
#[derive(Clone)]
pub(super) struct BlockLayout {
    pub bounds: Bounds<Pixels>,
    pub line_height: Pixels,
    pub line: Rc<WrappedLine>,
    pub rendered: Rc<Rendered>,
    pub align: TextAlign,
}

/// One visual row of a wrapped block: the byte it starts at and the x of its first and last edge on
/// the unwrapped line.
struct Row {
    start: usize,
    x0: Pixels,
    x1: Pixels,
}

impl BlockLayout {
    fn rows(&self) -> Vec<Row> {
        let u = &self.line.unwrapped_layout;
        let mut starts: Vec<(usize, Pixels)> = vec![(0, px(0.0))];
        for b in &self.line.wrap_boundaries {
            let g = &u.runs[b.run_ix].glyphs[b.glyph_ix];
            starts.push((g.index, g.position.x));
        }
        (0..starts.len())
            .map(|i| Row {
                start: starts[i].0,
                x0: starts[i].1,
                x1: starts.get(i + 1).map_or(u.width, |s| s.1),
            })
            .collect()
    }

    /// How far a row is pushed right by its alignment.
    fn offset(&self, row: &Row) -> Pixels {
        let free = (self.bounds.size.width - (row.x1 - row.x0)).max(px(0.0));
        match self.align {
            TextAlign::Left => px(0.0),
            TextAlign::Center => free / 2.0,
            TextAlign::Right => free,
        }
    }

    fn row_of(rows: &[Row], shown: usize, upstream: bool) -> usize {
        let at = rows.iter().rposition(|r| r.start <= shown).unwrap_or(0);
        if upstream && at > 0 && rows[at].start == shown {
            at - 1
        } else {
            at
        }
    }

    pub fn row_count(&self) -> usize {
        self.line.wrap_boundaries.len() + 1
    }

    /// The row a drawn byte is on.
    pub fn row_at(&self, shown: usize, upstream: bool) -> usize {
        Self::row_of(&self.rows(), shown, upstream)
    }

    /// The top-left of the caret at a drawn byte, in window space.
    pub fn caret_point(&self, shown: usize, upstream: bool) -> Point<Pixels> {
        let rows = self.rows();
        let r = Self::row_of(&rows, shown, upstream);
        let x = self.line.unwrapped_layout.x_for_index(shown) - rows[r].x0 + self.offset(&rows[r]);
        point(
            self.bounds.origin.x + x,
            self.bounds.origin.y + self.line_height * r as f32,
        )
    }

    /// The drawn byte under a point (window space), and whether it is the end of a wrapped row.
    pub fn index_at(&self, at: Point<Pixels>) -> (usize, bool) {
        let rows = self.rows();
        let rel = at - self.bounds.origin;
        let r = ((rel.y / self.line_height).floor().max(0.0) as usize).min(rows.len() - 1);
        let x = rel.x - self.offset(&rows[r]) + rows[r].x0;
        let len = self.line.len();
        let end = rows.get(r + 1).map_or(len, |n| n.start);
        let i = self.nearest_boundary(x, rows[r].start, end);
        if i >= end && r + 1 < rows.len() {
            (end, true)
        } else {
            (i.clamp(rows[r].start, end), false)
        }
    }

    /// The character boundary of drawn bytes `from..to` whose x is closest to `x`. GPUI's own
    /// search never answers a glyph on the last row's end, so a click on the left half of the
    /// last character would land after it.
    fn nearest_boundary(&self, x: Pixels, from: usize, to: usize) -> usize {
        let text = &self.rendered.text;
        let bounds: Vec<usize> = (from..=to.min(text.len()))
            .filter(|b| text.is_char_boundary(*b))
            .collect();
        let layout = &self.line.unwrapped_layout;
        let at = |b: usize| layout.x_for_index(b);
        let after = bounds.partition_point(|&b| at(b) < x);
        match (after.checked_sub(1).map(|i| bounds[i]), bounds.get(after)) {
            (Some(lo), Some(&hi)) => {
                if x - at(lo) < at(hi) - x {
                    lo
                } else {
                    hi
                }
            }
            (Some(lo), None) => lo,
            (None, Some(&hi)) => hi,
            (None, None) => from,
        }
    }

    /// The chip under a point, as an index into the rendered block's chips.
    pub fn chip_under(&self, rendered: &Rendered, at: Point<Pixels>) -> Option<usize> {
        rendered.chips.iter().position(|c| {
            let a = self.caret_point(c.range.start, false);
            let b = self.caret_point(c.range.end, true);
            at.y >= a.y && at.y < a.y + self.line_height && at.x >= a.x && at.x <= b.x.max(a.x)
        })
    }

    /// The drawn bytes of the row a byte is on.
    pub fn row_span(&self, shown: usize, upstream: bool) -> Range<usize> {
        let rows = self.rows();
        let r = Self::row_of(&rows, shown, upstream);
        rows[r].start..rows.get(r + 1).map_or(self.line.len(), |n| n.start)
    }
}

// ---- The text element --------------------------------------------------------------------------

/// What [DocText] shapes: the text, the runs the marks make of it, and the size.
pub(super) struct Shape {
    text: SharedString,
    runs: Vec<TextRun>,
    font_size: Pixels,
}

impl Shape {
    fn lines(&self, width: Pixels, window: &mut Window) -> Rc<WrappedLine> {
        let shaped = window
            .text_system()
            .shape_text(
                self.text.clone(),
                self.font_size,
                &self.runs,
                Some(width),
                None,
            )
            .ok()
            .and_then(|mut l| (!l.is_empty()).then(|| l.remove(0)));
        Rc::new(shaped.unwrap_or_default())
    }
}

/// One block's text: shaped into runs, with its selection and caret painted over and under it.
pub(super) struct DocText {
    pub id: String,
    pub rendered: Rc<Rendered>,
    pub highlights: Vec<(Range<usize>, HighlightStyle)>,
    pub line_height: Pixels,
    pub align: TextAlign,
    /// The selected drawn bytes of this block, and whether the selection goes on past its end.
    pub sel: Option<(Range<usize>, bool)>,
    /// The caret: a drawn byte and whether it sits at the end of the row above.
    pub caret: Option<(usize, bool)>,
    pub sel_color: Hsla,
    pub caret_color: Hsla,
    pub layouts: Rc<RefCell<HashMap<String, BlockLayout>>>,
}

fn text_runs(
    r: &Rendered,
    hl: &[(Range<usize>, HighlightStyle)],
    base: &TextStyle,
) -> Vec<TextRun> {
    let mut out = Vec::new();
    let mut at = 0;
    for (range, style) in hl {
        if range.start > at {
            out.push(base.to_run(range.start - at));
        }
        out.push(base.clone().highlight(*style).to_run(range.len()));
        at = range.end;
    }
    if at < r.text.len() {
        out.push(base.to_run(r.text.len() - at));
    }
    out
}

impl Element for DocText {
    type RequestLayoutState = Rc<Shape>;
    type PrepaintState = Rc<WrappedLine>;

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static std::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        window: &mut Window,
        _cx: &mut gpui_kit::App,
    ) -> (LayoutId, Self::RequestLayoutState) {
        let style = window.text_style();
        let font_size = style.font_size.to_pixels(window.rem_size());
        let shape = Rc::new(Shape {
            text: SharedString::from(self.rendered.text.clone()),
            runs: text_runs(&self.rendered, &self.highlights, &style),
            font_size,
        });
        let line_height = self.line_height;
        let measured = Rc::clone(&shape);
        let mut layout = Style::default();
        layout.size.width = gpui_kit::relative(1.0).into();
        let id = window.request_measured_layout(
            layout,
            move |known: Size<Option<Pixels>>, avail: Size<AvailableSpace>, window, _| {
                let width = known.width.unwrap_or(match avail.width {
                    AvailableSpace::Definite(w) => w,
                    _ => px(10_000.0),
                });
                let line = measured.lines(width, window);
                Size {
                    width,
                    height: line_height * line.wrap_boundaries.len().saturating_add(1) as f32,
                }
            },
        );
        (id, shape)
    }

    fn prepaint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        shape: &mut Self::RequestLayoutState,
        window: &mut Window,
        _: &mut gpui_kit::App,
    ) -> Self::PrepaintState {
        shape.lines(bounds.size.width, window)
    }

    fn paint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _: &mut Self::RequestLayoutState,
        line: &mut Self::PrepaintState,
        window: &mut Window,
        cx: &mut gpui_kit::App,
    ) {
        let here = BlockLayout {
            bounds,
            line_height: self.line_height,
            line: Rc::clone(line),
            rendered: Rc::clone(&self.rendered),
            align: self.align,
        };
        let rows = here.rows();
        if let Some((range, past)) = &self.sel {
            let len = line.len();
            for (i, row) in rows.iter().enumerate() {
                let end = rows.get(i + 1).map_or(len, |n| n.start);
                let (a, b) = (range.start.max(row.start), range.end.min(end));
                let last = i + 1 == rows.len();
                // An empty row inside a selection, and the line break after the last row, get a
                // sliver so the selection reads as unbroken.
                let tail = if *past && last && range.end >= len {
                    px(6.0)
                } else {
                    px(0.0)
                };
                if a >= b && tail == px(0.0) {
                    continue;
                }
                let xa = if a < b {
                    here.caret_point(a, false).x
                } else {
                    here.caret_point(end, true).x
                };
                let xb = if a < b {
                    here.caret_point(b, true).x
                } else {
                    xa
                } + tail;
                let top = bounds.origin.y + self.line_height * i as f32;
                window.paint_quad(gpui_kit::fill(
                    Bounds::new(
                        point(xa, top),
                        size((xb - xa).max(px(2.0)), self.line_height),
                    ),
                    self.sel_color,
                ));
            }
        }
        let _ = line.paint_background(
            bounds.origin,
            self.line_height,
            self.align,
            Some(bounds),
            window,
            cx,
        );
        let _ = line.paint(
            bounds.origin,
            self.line_height,
            self.align,
            Some(bounds),
            window,
            cx,
        );
        if let Some((at, up)) = self.caret {
            let p = here.caret_point(at, up);
            window.paint_quad(gpui_kit::fill(
                Bounds::new(p, size(px(1.5), self.line_height)),
                self.caret_color,
            ));
        }
        self.layouts.borrow_mut().insert(self.id.clone(), here);
    }
}

// ---- Reading the editor -------------------------------------------------------------------------

/// A pointer position as the editor reads it.
pub(super) struct Spot {
    pub pos: Pos,
    pub upstream: bool,
    pub block: usize,
    /// The drawn byte, when the block has text on screen.
    pub shown: Option<usize>,
}

/// A step of the caret.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Move {
    Left,
    Right,
    Up,
    Down,
    WordLeft,
    WordRight,
    Home,
    End,
    DocStart,
    DocEnd,
    PageUp,
    PageDown,
}

fn utf16_len(s: &str) -> usize {
    s.encode_utf16().count()
}

/// The text of a UTF-16 range of the document as the input method sees it: the blocks' own text,
/// one line each.
fn slice_utf16(s: &str, r: Range<usize>) -> String {
    let (mut at, mut out) = (0, String::new());
    for c in s.chars() {
        let n = c.len_utf16();
        if at >= r.start && at + n <= r.end {
            out.push(c);
        }
        at += n;
    }
    out
}

fn utf16_of(blocks: &[Block], pos: Pos) -> usize {
    let mut at = 0;
    for b in blocks.iter().take(pos.block) {
        at += utf16_len(&de::text_of(b)) + 1;
    }
    let text = blocks.get(pos.block).map(de::text_of).unwrap_or_default();
    at + utf16_len(text.get(..pos.byte.min(text.len())).unwrap_or(""))
}

fn pos_at_utf16(blocks: &[Block], off: usize) -> Pos {
    let mut left = off;
    for (i, b) in blocks.iter().enumerate() {
        let text = de::text_of(b);
        let n = utf16_len(&text);
        if left <= n || i + 1 == blocks.len() {
            let mut units = 0;
            for (byte, c) in text.char_indices() {
                if units >= left {
                    return Pos::new(i, byte);
                }
                units += c.len_utf16();
            }
            return Pos::new(i, text.len());
        }
        left -= n + 1;
    }
    Pos::default()
}

impl NotebooksView {
    pub(super) fn ed_blocks(&self) -> &[Block] {
        self.state
            .pages
            .first()
            .map_or(&[], |p| p.blocks.as_slice())
    }

    /// The selection of the editor.
    pub fn doc_sel(&self) -> Sel {
        self.ed.sel
    }

    /// The source text of every block of the open document, in order.
    pub fn doc_block_texts(&self) -> Vec<String> {
        self.ed_blocks().iter().map(de::text_of).collect()
    }

    /// The caret of the editor, if it has one.
    pub fn doc_caret(&self) -> Option<Pos> {
        self.ed.active.then_some(self.ed.sel.head)
    }

    /// The text the selection covers, blocks joined by line breaks.
    pub fn doc_selected_text(&self) -> String {
        let s = self.ed.sel;
        de::text_between(self.ed_blocks(), s.start(), s.end())
    }

    /// The block the format bar acts on: the one holding the caret, as last left. None on a rule.
    pub(super) fn doc_target(&self) -> Option<String> {
        self.ed_blocks()
            .get(self.ed.sel.head.block)
            .filter(|b| !b.look.divider)
            .map(|b| b.id.clone())
    }

    /// Where the [[ picker opens: under the caret.
    pub(super) fn picker_at(&self) -> Point<Pixels> {
        let head = self.ed.sel.head;
        let lh = self.doc_line_height_at(head.block).unwrap_or(px(24.0));
        self.doc_caret_point()
            .map(|p| p + point(px(0.0), lh + px(6.0)))
            .unwrap_or_default()
    }

    /// The block holding the caret.
    pub fn editing_block(&self) -> Option<&str> {
        if !self.documents {
            return self.editing.as_deref();
        }
        let blocks = self.ed_blocks();
        (self.documents && self.ed.active)
            .then(|| blocks.get(self.ed.sel.head.block))
            .flatten()
            .map(|b| b.id.as_str())
    }

    pub fn is_editing_block(&self) -> bool {
        if self.documents {
            self.ed.active
        } else {
            self.editing.is_some()
        }
    }

    /// Whether the whole document is selected.
    pub fn doc_all(&self) -> bool {
        let blocks = self.ed_blocks();
        self.ed.active && !self.ed.sel.is_empty() && self.ed.sel == de::select_all(blocks)
    }

    /// The ids of the blocks a range selection touches.
    pub fn selected_blocks(&self) -> Vec<String> {
        if self.ed.sel.is_empty() {
            return Vec::new();
        }
        let blocks = self.ed_blocks();
        let (a, b) = (self.ed.sel.start().block, self.ed.sel.end().block);
        blocks
            .iter()
            .enumerate()
            .filter(|(i, _)| (a..=b).contains(i))
            .map(|(_, b)| b.id.clone())
            .collect()
    }

    /// The block as drawn, with its source text's chips named.
    fn ed_render(&self, b: &Block) -> Rendered {
        render_spans(&b.spans, &|t| self.cite_label(t))
    }

    /// The painted layout of block ix, only when it is the layout of the block's text as it is now.
    pub(super) fn ed_geometry(&self, ix: usize) -> Option<(BlockLayout, Rendered)> {
        let b = self.ed_blocks().get(ix)?;
        let layout = self.ed.layouts.borrow().get(&b.id).cloned()?;
        let fresh = self.ed_render(b);
        (layout.rendered.text == fresh.text && layout.line.len() == fresh.text.len())
            .then_some((layout, fresh))
    }

    /// The source byte of a drawn byte of block ix.
    fn ed_source_byte(&self, ix: usize, rendered: &Rendered, shown: usize) -> usize {
        let text = self
            .ed_blocks()
            .get(ix)
            .map(de::text_of)
            .unwrap_or_default();
        let scalar = rendered.source_char_at(shown);
        de::snap_nearest(&text, doc_text::char_to_byte(&text, scalar))
    }

    /// The drawn byte of a source byte of block ix.
    fn ed_shown_byte(&self, ix: usize, rendered: &Rendered, byte: usize) -> usize {
        let text = self
            .ed_blocks()
            .get(ix)
            .map(de::text_of)
            .unwrap_or_default();
        rendered.shown_at_source_char(doc_text::byte_to_char(&text, byte.min(text.len())))
    }

    /// What is under a window-space point: the block whose row holds it, else the nearest row.
    pub(super) fn ed_hit(&self, at: Point<Pixels>) -> Option<Spot> {
        let blocks = self.ed_blocks();
        if blocks.is_empty() {
            return None;
        }
        let rects = self.block_rects.borrow();
        let mut best: Option<(usize, Pixels)> = None;
        for (i, b) in blocks.iter().enumerate() {
            let Some(r) = rects.get(&b.id) else {
                continue;
            };
            let gap = if at.y < r.top() {
                r.top() - at.y
            } else if at.y > r.bottom() {
                at.y - r.bottom()
            } else {
                px(0.0)
            };
            if best.is_none_or(|(_, g)| gap < g) {
                best = Some((i, gap));
            }
        }
        let (ix, gap) = best?;
        // Past the first or last block the caret goes to the document's start or end.
        let edge = if gap > px(0.0) {
            rects
                .get(&blocks[ix].id)
                .map(|r| (at.y < r.top(), at.y > r.bottom()))
        } else {
            None
        };
        drop(rects);
        match edge {
            Some((true, _)) if ix == 0 => {
                return Some(Spot {
                    pos: Pos::new(0, 0),
                    upstream: false,
                    block: 0,
                    shown: None,
                });
            }
            Some((_, true)) if ix + 1 == blocks.len() => {
                let end = de::doc_end(blocks);
                return Some(Spot {
                    pos: end,
                    upstream: false,
                    block: ix,
                    shown: None,
                });
            }
            _ => {}
        }
        let Some((layout, rendered)) = self.ed_geometry(ix) else {
            return Some(Spot {
                pos: Pos::new(ix, 0),
                upstream: false,
                block: ix,
                shown: None,
            });
        };
        // Above the first row or below the last one the caret goes to the block's start or end.
        let (shown, upstream) = layout.index_at(at);
        let pos = Pos::new(ix, self.ed_source_byte(ix, &rendered, shown));
        Some(Spot {
            pos,
            upstream,
            block: ix,
            shown: Some(shown),
        })
    }

    /// Where the caret is on screen (top-left, window space), from the last frame.
    pub fn doc_caret_point(&self) -> Option<Point<Pixels>> {
        let head = self.ed.sel.head;
        let (layout, rendered) = self.ed_geometry(head.block)?;
        let shown = self.ed_shown_byte(head.block, &rendered, head.byte);
        Some(layout.caret_point(shown, self.ed.upstream))
    }

    /// The top-left of the drawn byte of source byte at, for tests and the picker.
    pub fn doc_point_of(&self, pos: Pos) -> Option<Point<Pixels>> {
        let (layout, rendered) = self.ed_geometry(pos.block)?;
        let shown = self.ed_shown_byte(pos.block, &rendered, pos.byte);
        Some(layout.caret_point(shown, false))
    }

    /// The position a window-space point reads as (for tests).
    pub fn doc_pos_at(&self, at: Point<Pixels>) -> Option<Pos> {
        self.ed_hit(at).map(|h| h.pos)
    }

    pub fn doc_line_height_at(&self, ix: usize) -> Option<Pixels> {
        self.ed_geometry(ix).map(|(l, _)| l.line_height)
    }

    // ---- Changing the document ------------------------------------------------------------------

    /// Runs an edit on the blocks and selection, shows it in this frame, files it for undo and
    /// queues the write. The closure gives the selection after it, or None when nothing changed.
    pub(super) fn ed_edit(
        &mut self,
        kind: EditKind,
        new_word: bool,
        cx: &mut Context<Self>,
        edit: impl FnOnce(&mut Vec<Block>, Sel, &mut TempIds) -> Option<Sel>,
    ) -> bool {
        if !self.docs_live() {
            return false;
        }
        let Some(page) = self.state.pages.first_mut() else {
            return false;
        };
        // A key that goes into the step already open needs no copy of the document.
        let now = cx.background_executor().now();
        let before = (!self.ed.history.continues(kind, new_word, now)).then(|| Snapshot {
            blocks: page.blocks.clone(),
            sel: self.ed.sel,
        });
        let mut ids = std::mem::take(&mut self.ed.ids);
        let out = edit(&mut page.blocks, self.ed.sel, &mut ids);
        self.ed.ids = ids;
        let Some(sel) = out else {
            return false;
        };
        let sel = Sel {
            anchor: de::clamp(&page.blocks, sel.anchor),
            head: de::clamp(&page.blocks, sel.head),
        };
        let changed = before
            .as_ref()
            .is_none_or(|b| !de::same_content(&b.blocks, &page.blocks));
        if changed {
            match before {
                Some(b) => self.ed.history.record(b, kind, new_word, now),
                None => self.ed.history.touch(kind, now),
            }
        }
        self.ed.sel = sel;
        self.ed.active = true;
        self.ed.upstream = false;
        self.ed.goal_x = None;
        self.ed.marked = None;
        self.ed.reveal.set(true);
        if changed {
            self.ed_changed(cx);
        }
        cx.notify();
        true
    }

    /// The blocks changed: write them soon.
    pub(super) fn ed_changed(&mut self, cx: &mut Context<Self>) {
        self.ed.dirty = true;
        self.ed.failures = 0;
        self.ed.epoch += 1;
        self.ed_schedule(cx);
    }

    fn ed_schedule(&mut self, cx: &mut Context<Self>) {
        if self.ed.in_flight {
            self.ed.again = true;
            return;
        }
        self.ed.timer = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(SAVE_DELAY).await;
            let _ = this.update(cx, |view, cx| view.ed_flush(cx));
        }));
    }

    /// Types text over the selection (a line break starts a block).
    pub(super) fn ed_type(&mut self, text: &str, composing: bool, cx: &mut Context<Self>) {
        if text.is_empty() || !self.docs_live() {
            return;
        }
        let marks = self.ed.pending.take();
        let sel = self.ed.sel;
        let blocks = self.ed_blocks();
        let head = de::clamp(blocks, sel.start());
        let before = blocks
            .get(head.block)
            .map_or(0, |b| de::text_of(b).chars().count());
        let kind = EditKind::Typing;
        // A word starts a step after a space, so Ctrl+Z leaves the space and takes the word.
        let after_space = blocks.get(head.block).is_some_and(|b| {
            de::text_of(b)[..head.byte.min(de::text_of(b).len())].ends_with(char::is_whitespace)
        });
        // Typing over a selection starts a step the next keys continue.
        let new_word = text.contains('\n')
            || (!sel.is_empty() && !composing)
            || (after_space
                && !text.starts_with(char::is_whitespace)
                && self.ed.history.word_seen());
        let typed = text.to_owned();
        let done = self.ed_edit(kind, new_word, cx, |blocks, sel, ids| {
            de::ensure_block(blocks, ids);
            let at = if sel.is_empty() {
                sel.start()
            } else {
                de::delete_range(blocks, sel.start(), sel.end())
            };
            // A rule is not text: writing on it opens a paragraph after it.
            let at = if blocks.get(at.block).is_some_and(de::is_divider) {
                blocks.insert(at.block + 1, de::blank(ids.next()));
                Pos::new(at.block + 1, 0)
            } else {
                at
            };
            Some(Sel::caret(de::insert_text(
                blocks,
                at,
                &typed,
                marks.as_ref(),
                ids,
            )))
        });
        if done && text.contains(|c: char| !c.is_whitespace()) {
            self.ed.history.mark_word();
        }
        if done && !composing && !text.contains('\n') {
            self.ed_after_typing(before, cx);
        }
    }

    /// A Markdown prefix typed at the start of a paragraph becomes its block; "[[" opens the picker.
    fn ed_after_typing(&mut self, before: usize, cx: &mut Context<Self>) {
        let head = self.ed.sel.head;
        let Some(b) = self.ed_blocks().get(head.block) else {
            return;
        };
        let text = de::text_of(b);
        let caret = doc_text::byte_to_char(&text, head.byte);
        if DocBlock::of(b) == DocBlock::Paragraph && !b.look.divider {
            if let Some((kind, len)) = doc_tools::shortcut_fired(&text, caret, before) {
                let ix = head.block;
                self.ed_edit(EditKind::Other, true, cx, |blocks, _, _| {
                    let spans = cboard_notes::notes::apply_edit(&blocks[ix].spans, 0, len, "");
                    blocks[ix].spans = spans;
                    de::set_type(&mut blocks[ix], kind);
                    Some(Sel::caret(Pos::new(ix, 0)))
                });
                return;
            }
        }
        if self.picker.is_none() && cboard_notes::notes::picker_trigger(&text, caret) {
            self.picker = Some(Picker {
                block: b.id.clone(),
                caret,
                query: String::new(),
                selected: 0,
            });
            self.pending_picker_focus = true;
            self.graph_hits.clear();
            self.load_workspace_docs(cx);
            cx.notify();
        }
    }

    /// Enter: split the block at the caret; on an empty list item or heading step out of it; three
    /// dashes make a rule.
    pub(super) fn ed_enter(&mut self, cx: &mut Context<Self>) {
        if !self.docs_live() {
            return;
        }
        let sel = self.ed.sel;
        let blocks = self.ed_blocks();
        let Some(b) = blocks.get(de::clamp(blocks, sel.head).block) else {
            // Nothing to split (an emptied page): Enter starts the first paragraph.
            self.ed_edit(EditKind::Other, true, cx, |blocks, _, ids| {
                de::ensure_block(blocks, ids);
                Some(Sel::caret(Pos::new(0, 0)))
            });
            return;
        };
        let ix = de::clamp(blocks, sel.head).block;
        let text = de::text_of(b);
        let kind = DocBlock::of(b);
        if sel.is_empty() && !b.look.divider {
            if text.is_empty() && kind != DocBlock::Paragraph {
                self.ed_edit(EditKind::Other, true, cx, |blocks, _, _| {
                    de::backspace_at_start(blocks, ix).map(Sel::caret)
                });
                return;
            }
            if kind == DocBlock::Paragraph
                && doc_tools::is_divider_text(&text)
                && sel.head.byte == text.len()
            {
                self.ed_edit(EditKind::Other, true, cx, |blocks, _, ids| {
                    blocks[ix].spans.clear();
                    blocks[ix].look.divider = true;
                    blocks.insert(ix + 1, de::blank(ids.next()));
                    Some(Sel::caret(Pos::new(ix + 1, 0)))
                });
                return;
            }
        }
        self.ed_edit(EditKind::Other, true, cx, |blocks, sel, ids| {
            let at = if sel.is_empty() {
                sel.start()
            } else {
                de::delete_range(blocks, sel.start(), sel.end())
            };
            Some(Sel::caret(de::split_at(blocks, at, ids)))
        });
    }

    pub(super) fn ed_backspace(&mut self, word: bool, cx: &mut Context<Self>) {
        let sel = self.ed.sel;
        let blocks = self.ed_blocks();
        let head = de::clamp(blocks, sel.head);
        let from = (word && sel.is_empty() && head.byte > 0)
            .then(|| blocks.get(head.block).map(de::text_of))
            .flatten()
            .map(|t| Pos::new(head.block, de::prev_word(&t, head.byte)));
        let kind = if sel.is_empty() && from.is_none() {
            EditKind::Deleting
        } else {
            EditKind::Other
        };
        self.ed_edit(kind, false, cx, |blocks, sel, _| match from {
            Some(a) => Some(Sel::caret(de::delete_range(blocks, a, sel.head))),
            None => de::backspace(blocks, sel).map(Sel::caret),
        });
    }

    pub(super) fn ed_delete(&mut self, word: bool, cx: &mut Context<Self>) {
        let sel = self.ed.sel;
        let blocks = self.ed_blocks();
        let head = de::clamp(blocks, sel.head);
        let to = blocks
            .get(head.block)
            .map(de::text_of)
            .filter(|t| word && sel.is_empty() && head.byte < t.len());
        let to = to.map(|t| Pos::new(head.block, de::next_word(&t, head.byte)));
        let kind = if sel.is_empty() && to.is_none() {
            EditKind::Deleting
        } else {
            EditKind::Other
        };
        self.ed_edit(kind, false, cx, |blocks, sel, _| match to {
            Some(b) => Some(Sel::caret(de::delete_range(blocks, sel.head, b))),
            None => de::delete_forward(blocks, sel).map(Sel::caret),
        });
    }

    /// Ctrl+A: the whole document, on the first press.
    pub(super) fn ed_select_all(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.documents || self.annotate {
            return;
        }
        let blocks = self.ed_blocks();
        if blocks.is_empty() {
            return;
        }
        self.ed.sel = de::select_all(blocks);
        self.ed.active = true;
        self.ed.upstream = false;
        self.ed.goal_x = None;
        self.ed.pending = None;
        self.ed.history.break_run();
        self.doc_menu = None;
        self.ed.focus.focus(window, cx);
        cx.notify();
    }

    pub(super) fn ed_copy(&mut self, cut: bool, cx: &mut Context<Self>) {
        let sel = self.ed.sel;
        let blocks = self.ed_blocks();
        // A picture is selected by the caret standing on it.
        let on_picture = self.ed.active && blocks.get(sel.head.block).is_some_and(de::is_picture);
        if !self.documents || (sel.is_empty() && !on_picture) {
            return;
        }
        let text = self.doc_selected_text();
        let part = de::blocks_between(blocks, sel.start(), sel.end());
        self.ed.copied = part
            .iter()
            .any(de::is_picture)
            .then(|| (text.clone(), part));
        cx.write_to_clipboard(gpui_kit::ClipboardItem::new_string(text));
        if cut {
            self.ed_backspace(false, cx);
        }
    }

    pub(super) fn ed_paste(&mut self, cx: &mut Context<Self>) {
        if self.paste_pictures(cx) {
            return;
        }
        let text = cx.read_from_clipboard().and_then(|c| c.text());
        let copied = self.ed.copied.as_ref();
        if let Some((_, part)) = copied.filter(|(of, _)| *of == *text.as_deref().unwrap_or("")) {
            let part = part.clone();
            self.ed.pending = None;
            self.ed_edit(EditKind::Other, true, cx, |blocks, sel, ids| {
                let at = de::delete_range(blocks, sel.start(), sel.end());
                Some(Sel::caret(de::insert_blocks(blocks, at, &part, ids)))
            });
            return;
        }
        if let Some(text) = text {
            self.ed.pending = None;
            // A pasted line break is a new block: its own step, never merged into typing.
            let lines = text.replace("\r\n", "\n").replace('\r', "\n");
            self.ed_type_paste(&lines, cx);
        }
    }

    pub(super) fn ed_type_paste(&mut self, text: &str, cx: &mut Context<Self>) {
        if text.is_empty() || !self.docs_live() {
            return;
        }
        let typed = text.to_owned();
        self.ed_edit(EditKind::Other, true, cx, |blocks, sel, ids| {
            let at = if sel.is_empty() {
                sel.start()
            } else {
                de::delete_range(blocks, sel.start(), sel.end())
            };
            Some(Sel::caret(de::insert_text(blocks, at, &typed, None, ids)))
        });
    }

    // ---- Moving the caret -----------------------------------------------------------------------

    fn ed_set(&mut self, sel: Sel, upstream: bool, keep_goal: bool, cx: &mut Context<Self>) {
        self.ed.sel = sel;
        self.ed.active = true;
        self.ed.upstream = upstream;
        if !keep_goal {
            self.ed.goal_x = None;
        }
        self.ed.pending = None;
        self.ed.marked = None;
        self.ed.history.break_run();
        self.ed.reveal.set(true);
        cx.notify();
    }

    fn block_end(&self, ix: usize) -> Pos {
        let len = self.ed_blocks().get(ix).map_or(0, |b| de::text_of(b).len());
        Pos::new(ix, len)
    }

    pub(super) fn ed_move(&mut self, mv: Move, extend: bool, cx: &mut Context<Self>) {
        if !self.documents || self.annotate {
            return;
        }
        let blocks = self.ed_blocks();
        if blocks.is_empty() {
            return;
        }
        let (n, doc_end) = (blocks.len(), de::doc_end(blocks));
        let sel = self.ed.sel;
        let head = de::clamp(blocks, sel.head);
        let text = blocks.get(head.block).map(de::text_of).unwrap_or_default();
        let mut upstream = false;
        let mut keep_goal = false;
        let to = match mv {
            Move::Left if !extend && !sel.is_empty() => sel.start(),
            Move::Right if !extend && !sel.is_empty() => sel.end(),
            Move::Left if head.byte > 0 => Pos::new(head.block, de::prev_stop(&text, head.byte)),
            Move::Left if head.block > 0 => self.block_end(head.block - 1),
            Move::Right if head.byte < text.len() => {
                Pos::new(head.block, de::next_stop(&text, head.byte))
            }
            Move::Right if head.block + 1 < n => Pos::new(head.block + 1, 0),
            Move::WordLeft if head.byte > 0 => {
                Pos::new(head.block, de::prev_word(&text, head.byte))
            }
            Move::WordLeft if head.block > 0 => self.block_end(head.block - 1),
            Move::WordRight if head.byte < text.len() => {
                Pos::new(head.block, de::next_word(&text, head.byte))
            }
            Move::WordRight if head.block + 1 < n => Pos::new(head.block + 1, 0),
            Move::Home | Move::End => {
                let row = self.ed_geometry(head.block).map(|(layout, rendered)| {
                    let shown = self.ed_shown_byte(head.block, &rendered, head.byte);
                    (
                        layout.row_span(shown, self.ed.upstream),
                        rendered,
                        layout.line.len(),
                    )
                });
                match (row, mv) {
                    (Some((span, rendered, _)), Move::Home) => Pos::new(
                        head.block,
                        self.ed_source_byte(head.block, &rendered, span.start),
                    ),
                    (Some((span, rendered, len)), _) => {
                        upstream = span.end < len;
                        Pos::new(
                            head.block,
                            self.ed_source_byte(head.block, &rendered, span.end),
                        )
                    }
                    (None, Move::Home) => Pos::new(head.block, 0),
                    (None, _) => self.block_end(head.block),
                }
            }
            Move::DocStart => de::doc_start(),
            Move::DocEnd => doc_end,
            Move::Up | Move::Down => {
                keep_goal = true;
                match self.ed_vertical(mv == Move::Down, head) {
                    Some(p) => p,
                    None if mv == Move::Down => doc_end,
                    None => de::doc_start(),
                }
            }
            Move::PageUp | Move::PageDown => {
                keep_goal = true;
                let h: f32 = self.scroll.bounds().size.height.into();
                let dy = px((h - 48.0).max(80.0)) * if mv == Move::PageDown { 1.0 } else { -1.0 };
                let cp = self.doc_caret_point();
                let goal = self.ed.goal_x.or(cp.map(|p| p.x));
                if let (Some(cp), Some(goal)) = (cp, goal) {
                    self.ed.goal_x = Some(goal);
                    let o = self.scroll.offset();
                    let max: f32 = self.scroll.max_offset().y.into();
                    let y: f32 = o.y.into();
                    let moved = (y - f32::from(dy)).clamp(-max.max(0.0), 0.0);
                    self.scroll.set_offset(point(o.x, px(moved)));
                    self.ed_hit(point(goal, cp.y + dy + px(8.0)))
                        .map_or(head, |h| h.pos)
                } else if mv == Move::PageDown {
                    doc_end
                } else {
                    de::doc_start()
                }
            }
            _ => head,
        };
        let mut to = de::clamp(self.ed_blocks(), to);
        // A rule has no caret to draw: a plain move goes past it (a selection may cover it).
        if !extend && self.ed_blocks().get(to.block).is_some_and(de::is_divider) {
            let blocks = self.ed_blocks();
            let back = matches!(mv, Move::Left | Move::WordLeft | Move::Up | Move::PageUp);
            let step = if back {
                (0..to.block)
                    .rev()
                    .find(|&i| !de::is_divider(&blocks[i]))
                    .map(|i| self.block_end(i))
            } else {
                (to.block + 1..blocks.len())
                    .find(|&i| !de::is_divider(&blocks[i]))
                    .map(|i| Pos::new(i, 0))
            };
            to = step.unwrap_or(head);
        }
        self.ed_set(sel.moved(to, extend), upstream, keep_goal, cx);
    }

    /// One visual row up or down from head, keeping the x the caret had when the run began.
    fn ed_vertical(&mut self, down: bool, head: Pos) -> Option<Pos> {
        let blocks = self.ed_blocks();
        let (next, prev) = (
            (head.block + 1..blocks.len()).find(|&i| !de::is_divider(&blocks[i])),
            (0..head.block).rev().find(|&i| !de::is_divider(&blocks[i])),
        );
        let Some((layout, rendered)) = self.ed_geometry(head.block) else {
            // Nothing drawn to measure (a rule, or a block not laid out yet): go to the next text.
            return if down { next } else { prev }
                .map(|b| Pos::new(b, 0))
                .or(Some(head));
        };
        let shown = self.ed_shown_byte(head.block, &rendered, head.byte);
        let here = layout.caret_point(shown, self.ed.upstream);
        let goal = self.ed.goal_x.unwrap_or(here.x);
        self.ed.goal_x = Some(goal);
        let row = layout.row_at(shown, self.ed.upstream);
        let (block, row) = if down && row + 1 < layout.row_count() {
            (head.block, row + 1)
        } else if !down && row > 0 {
            (head.block, row - 1)
        } else if down && next.is_some() {
            (next.unwrap_or(head.block), 0)
        } else if !down && prev.is_some() {
            (prev.unwrap_or(head.block), usize::MAX)
        } else {
            return None;
        };
        let Some((l, r)) = self.ed_geometry(block) else {
            return Some(Pos::new(block, 0));
        };
        let row = row.min(l.row_count() - 1);
        let y = l.bounds.origin.y + l.line_height * row as f32 + l.line_height / 2.0;
        let (shown, _) = l.index_at(point(goal, y));
        Some(Pos::new(block, self.ed_source_byte(block, &r, shown)))
    }

    // ---- Pointer ----------------------------------------------------------------------------------

    pub(super) fn ed_mouse_down(
        &mut self,
        ev: &MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.docs_live() || ev.button != MouseButton::Left {
            return;
        }
        self.ed.focus.focus(window, cx);
        self.doc_menu = None;
        self.save_description(cx);
        if self.ed_blocks().is_empty() && !self.state.pages.is_empty() {
            // A new document has no block yet: the first click makes the paragraph to write in.
            self.ed_edit(EditKind::Other, true, cx, |blocks, _, ids| {
                blocks.push(de::blank(ids.next()));
                Some(Sel::caret(Pos::new(0, 0)))
            });
            return;
        }
        let Some(hit) = self.ed_hit(ev.position) else {
            return;
        };
        let m = ev.modifiers;
        if ev.click_count == 1 && !m.shift {
            if let (Some(shown), Some((layout, rendered))) =
                (hit.shown, self.ed_geometry(hit.block))
            {
                if let Some(chip) = layout.chip_under(&rendered, ev.position) {
                    let target = rendered.chips[chip].target.clone();
                    self.open_target(&target, cx);
                    return;
                }
                if m.control || m.platform {
                    if let Some(href) = rendered
                        .href_at(shown)
                        .or_else(|| rendered.href_at(shown.saturating_sub(1)))
                    {
                        cx.open_url(href);
                        return;
                    }
                }
            }
        }
        let blocks = self.ed_blocks();
        let text = blocks.get(hit.block).map(de::text_of).unwrap_or_default();
        let sel = match ev.click_count {
            0 | 1 => {
                if self.ed.active {
                    self.ed.sel.moved(hit.pos, m.shift)
                } else {
                    Sel::caret(hit.pos)
                }
            }
            2 => {
                let r = de::word_at(&text, hit.pos.byte);
                Sel {
                    anchor: Pos::new(hit.block, r.start),
                    head: Pos::new(hit.block, r.end),
                }
            }
            _ => Sel {
                anchor: Pos::new(hit.block, 0),
                head: Pos::new(hit.block, text.len()),
            },
        };
        // A click below the last block opens a paragraph to write in, unless that one is empty.
        let below = self
            .block_rects
            .borrow()
            .get(&blocks.last().map(|b| b.id.clone()).unwrap_or_default())
            .is_some_and(|r| ev.position.y > r.bottom());
        if below
            && !ev.modifiers.shift
            && ev.click_count <= 1
            && blocks
                .last()
                .is_some_and(|b| de::is_object(b) || !de::text_of(b).is_empty())
        {
            self.ed_edit(EditKind::Other, true, cx, |blocks, _, ids| {
                blocks.push(de::blank(ids.next()));
                Some(Sel::caret(Pos::new(blocks.len() - 1, 0)))
            });
        } else {
            self.ed_set(sel, hit.upstream, false, cx);
        }
        self.ed.reveal.set(false);
        self.ed.drag = Some(ev.position);
    }

    pub(super) fn ed_mouse_move(&mut self, ev: &MouseMoveEvent, cx: &mut Context<Self>) {
        if self.ed.drag.is_none() {
            return;
        }
        if ev.pressed_button != Some(MouseButton::Left) {
            self.ed.drag = None;
            self.ed.drag_task = None;
            return;
        }
        self.ed.drag = Some(ev.position);
        self.ed_drag_to(ev.position, cx);
        self.ed_autoscroll(cx);
    }

    fn ed_drag_to(&mut self, at: Point<Pixels>, cx: &mut Context<Self>) {
        if let Some(hit) = self.ed_hit(at) {
            let sel = Sel {
                anchor: self.ed.sel.anchor,
                head: hit.pos,
            };
            if sel != self.ed.sel || hit.upstream != self.ed.upstream {
                self.ed.sel = sel;
                self.ed.upstream = hit.upstream;
                self.ed.goal_x = None;
                cx.notify();
            }
        }
    }

    pub(super) fn ed_mouse_up(&mut self) {
        self.ed.drag = None;
        self.ed.drag_task = None;
    }

    /// How far past the viewport's edge the pointer is while it drags (0 inside).
    fn ed_edge_overshoot(&self) -> Pixels {
        let Some(at) = self.ed.drag else {
            return px(0.0);
        };
        let view = self.scroll.bounds();
        let (top, bottom) = (view.top() + px(24.0), view.bottom() - px(24.0));
        if at.y < top {
            at.y - top
        } else if at.y > bottom {
            at.y - bottom
        } else {
            px(0.0)
        }
    }

    /// A drag that rests outside the viewport keeps scrolling: a timer, since no mouse event comes.
    fn ed_autoscroll(&mut self, cx: &mut Context<Self>) {
        if self.ed.drag_task.is_some() || self.ed_edge_overshoot() == px(0.0) {
            return;
        }
        self.ed.drag_task = Some(cx.spawn(async move |this, cx| loop {
            cx.background_executor()
                .timer(Duration::from_millis(16))
                .await;
            if !this
                .update(cx, |view, cx| view.ed_scroll_step(cx))
                .unwrap_or(false)
            {
                break;
            }
        }));
    }

    fn ed_scroll_step(&mut self, cx: &mut Context<Self>) -> bool {
        let over = self.ed_edge_overshoot();
        let Some(at) = self.ed.drag.filter(|_| over != px(0.0)) else {
            self.ed.drag_task = None;
            return false;
        };
        let step = f32::from(over / 4.0).clamp(-40.0, 40.0);
        let o = self.scroll.offset();
        let max: f32 = self.scroll.max_offset().y.into();
        let y: f32 = o.y.into();
        self.scroll
            .set_offset(point(o.x, px((y - step).clamp(-max.max(0.0), 0.0))));
        self.ed_drag_to(at, cx);
        cx.notify();
        true
    }

    // ---- Marks, looks and types -----------------------------------------------------------------

    /// The marks the format bar shows lit: the selection's, or those a bare caret will type with.
    pub fn active_doc_marks(&self, _cx: &gpui_kit::App) -> Vec<Mark> {
        if !self.ed.active {
            return Vec::new();
        }
        if let (true, Some(p)) = (self.ed.sel.is_empty(), &self.ed.pending) {
            return Mark::ALL
                .into_iter()
                .filter(|m| p.contains_key(m.key()))
                .collect();
        }
        de::marks_at(self.ed_blocks(), self.ed.sel)
    }

    /// The text or highlight colour of the selection, when it is one colour.
    pub(super) fn active_color(&self, kind: ColorMark, _cx: &gpui_kit::App) -> Option<String> {
        if !self.ed.active {
            return None;
        }
        de::uniform_value(self.ed_blocks(), self.ed.sel, kind.key())
    }

    /// Ctrl+B, Ctrl+I, Ctrl+U, Ctrl+E, Ctrl+K and the format bar: toggles mark over the selection;
    /// at a bare caret the next typed text takes it.
    pub fn toggle_mark(&mut self, mark: Mark, window: &mut Window, cx: &mut Context<Self>) {
        if !self.docs_live() || !self.ed.active {
            return;
        }
        if mark == Mark::Link {
            self.begin_link(window, cx);
            return;
        }
        if self.ed.sel.is_empty() {
            let mut map = self.ed.pending.clone().unwrap_or_else(|| {
                let mut m = Map::new();
                for k in de::marks_at(self.ed_blocks(), self.ed.sel) {
                    m.insert(k.key().to_owned(), json!(true));
                }
                for kind in [ColorMark::Text, ColorMark::Highlight] {
                    if let Some(v) = de::uniform_value(self.ed_blocks(), self.ed.sel, kind.key()) {
                        m.insert(kind.key().to_owned(), json!(v));
                    }
                }
                m
            });
            if map.remove(mark.key()).is_none() {
                map.insert(mark.key().to_owned(), json!(true));
            }
            self.ed.pending = Some(map);
        } else {
            self.ed_edit(EditKind::Other, true, cx, |blocks, sel, _| {
                de::toggle_mark(blocks, sel, mark, None).then_some(sel)
            });
        }
        self.ed.focus.focus(window, cx);
        cx.notify();
    }

    /// A swatch of a colour palette (None clears): colours the selection.
    pub fn apply_color(
        &mut self,
        kind: ColorMark,
        value: Option<&str>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.doc_menu = None;
        cx.notify();
        if !self.docs_live() || !self.ed.active {
            return;
        }
        let v = value.map_or(Value::Null, |c| json!(c));
        if self.ed.sel.is_empty() {
            let mut map = self.ed.pending.clone().unwrap_or_default();
            if v.is_null() {
                map.remove(kind.key());
            } else {
                map.insert(kind.key().to_owned(), v);
            }
            self.ed.pending = Some(map);
        } else {
            self.ed_edit(EditKind::Other, true, cx, |blocks, sel, _| {
                de::set_mark(blocks, sel, kind.key(), &v).then_some(sel)
            });
        }
        self.ed.focus.focus(window, cx);
    }

    /// Ctrl+K on a selection that is all linked removes the link; otherwise the address field opens.
    fn begin_link(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let sel = self.ed.sel;
        if sel.is_empty() {
            return;
        }
        if de::all_have(self.ed_blocks(), sel, "link") {
            self.ed_edit(EditKind::Other, true, cx, |blocks, sel, _| {
                de::toggle_mark(blocks, sel, Mark::Link, None).then_some(sel)
            });
            self.ed.focus.focus(window, cx);
            return;
        }
        self.link_entry = Some(sel);
        self.pending_link_focus = true;
        cx.notify();
    }

    pub(super) fn commit_link(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(sel) = self.link_entry else {
            return;
        };
        let typed = self.link_input.read(cx).value().to_string();
        let Some(href) = normalize_link(&typed) else {
            self.error = Some("Enter a web or mail address, like https://example.com.".into());
            cx.notify();
            return;
        };
        self.link_entry = None;
        self.ed.sel = sel;
        self.ed_edit(EditKind::Other, true, cx, |blocks, sel, _| {
            de::toggle_mark(blocks, sel, Mark::Link, Some(&href)).then_some(sel)
        });
        self.ed.focus.focus(window, cx);
        cx.notify();
    }

    pub(super) fn cancel_link(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.link_entry.take().is_some() {
            self.ed.focus.focus(window, cx);
            cx.notify();
        }
    }

    /// Ticks or unticks a task item without moving the caret or the focus.
    pub(super) fn toggle_task(&mut self, id: &str, cx: &mut Context<Self>) {
        let Some(ix) = self.ed_blocks().iter().position(|b| b.id == id) else {
            return;
        };
        let sel = self.ed.sel;
        self.ed_edit(EditKind::Other, true, cx, |blocks, _, _| {
            blocks[ix].checked = !blocks[ix].checked;
            Some(sel)
        });
    }

    /// Changes the look of every block the selection touches: build makes the meta ops, or none.
    pub(super) fn change_look(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
        build: impl Fn(&Block) -> Option<Value>,
    ) {
        if !self.docs_live() || !self.ed.active {
            return;
        }
        self.ed_edit(EditKind::Other, true, cx, |blocks, sel, _| {
            let mut any = false;
            for ix in de::blocks_in(blocks, sel) {
                let Some(v) = build(&blocks[ix]) else {
                    continue;
                };
                let ops = match v {
                    Value::Array(a) => a,
                    one => vec![one],
                };
                let id = blocks[ix].id.clone();
                blocks[ix].look = look_after(blocks[ix].look, &id, &ops);
                any = true;
            }
            any.then_some(sel)
        });
        self.ed.focus.focus(window, cx);
    }

    /// The format bar: turns every block the selection touches into the type.
    pub(super) fn set_doc_block(
        &mut self,
        to: DocBlock,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.docs_live() || !self.ed.active {
            return;
        }
        self.ed_edit(EditKind::Other, true, cx, |blocks, sel, _| {
            let mut any = false;
            for ix in de::blocks_in(blocks, sel) {
                if DocBlock::of(&blocks[ix]) != to {
                    de::set_type(&mut blocks[ix], to);
                    any = true;
                }
            }
            any.then_some(sel)
        });
        self.ed.focus.focus(window, cx);
    }

    /// Clear formatting: no marks over the selection, plain paragraphs, the default look.
    pub fn clear_formatting(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.docs_live() || !self.ed.active {
            return;
        }
        if self.ed.sel.is_empty() {
            self.ed.pending = Some(Map::new());
        }
        self.ed_edit(EditKind::Other, true, cx, |blocks, sel, _| {
            let mut any = de::clear_marks(blocks, sel);
            for ix in de::blocks_in(blocks, sel) {
                let b = &mut blocks[ix];
                let plain = DocBlock::of(b) == DocBlock::Paragraph;
                let look = crate::notebooks_model::clear_look_ops(b);
                if !plain || !look.is_empty() {
                    de::set_type(b, DocBlock::Paragraph);
                    b.look = look_after(b.look, &b.id.clone(), &look);
                    any = true;
                }
            }
            any.then_some(sel)
        });
        self.ed.focus.focus(window, cx);
    }

    /// The bar's divider: a rule after the block with the caret (it replaces an empty paragraph),
    /// then a paragraph to carry on in.
    pub fn insert_divider(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.docs_live() {
            return;
        }
        let ix = if self.ed.active {
            self.ed.sel.head.block
        } else {
            self.ed_blocks().len().saturating_sub(1)
        };
        self.ed_edit(EditKind::Other, true, cx, |blocks, _, ids| {
            if blocks.is_empty() {
                return None;
            }
            let ix = ix.min(blocks.len() - 1);
            let empty = de::text_of(&blocks[ix]).is_empty()
                && DocBlock::of(&blocks[ix]) == DocBlock::Paragraph
                && !de::is_object(&blocks[ix]);
            let rule = if empty {
                blocks[ix].look.divider = true;
                ix
            } else {
                let mut b = de::blank(ids.next());
                b.look.divider = true;
                blocks.insert(ix + 1, b);
                ix + 1
            };
            blocks.insert(rule + 1, de::blank(ids.next()));
            Some(Sel::caret(Pos::new(rule + 1, 0)))
        });
        self.ed.focus.focus(window, cx);
    }

    // ---- Undo -----------------------------------------------------------------------------------

    fn ed_snapshot(&self) -> Snapshot {
        Snapshot {
            blocks: self.ed_blocks().to_vec(),
            sel: self.ed.sel,
        }
    }

    fn ed_restore(&mut self, snap: Snapshot, cx: &mut Context<Self>) {
        if let Some(page) = self.state.pages.first_mut() {
            page.blocks = snap.blocks;
        }
        self.ed.sel = Sel {
            anchor: de::clamp(self.ed_blocks(), snap.sel.anchor),
            head: de::clamp(self.ed_blocks(), snap.sel.head),
        };
        self.ed.active = true;
        self.ed.upstream = false;
        self.ed.goal_x = None;
        self.ed.pending = None;
        self.ed.marked = None;
        self.ed.reveal.set(true);
        self.ed_changed(cx);
        cx.notify();
    }

    /// Ink in the margin is undone by the scene's own history; text by the editor's.
    pub fn can_doc_undo(&self, _cx: &gpui_kit::App) -> bool {
        self.editable
            && if self.annotate {
                self.can_undo()
            } else {
                self.ed.history.can_undo()
            }
    }

    pub fn can_doc_redo(&self) -> bool {
        self.editable
            && if self.annotate {
                self.can_redo()
            } else {
                self.ed.history.can_redo()
            }
    }

    pub fn doc_undo(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.annotate {
            self.undo(cx);
            return;
        }
        if !self.docs_live() || self.state.pages.is_empty() {
            return;
        }
        let current = self.ed_snapshot();
        if let Some(prev) = self.ed.history.undo(current) {
            self.ed_restore(prev, cx);
        }
        self.ed.focus.focus(window, cx);
    }

    pub fn doc_redo(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.annotate {
            self.redo(cx);
            return;
        }
        if !self.docs_live() || self.state.pages.is_empty() {
            return;
        }
        let current = self.ed_snapshot();
        if let Some(next) = self.ed.history.redo(current) {
            self.ed_restore(next, cx);
        }
        self.ed.focus.focus(window, cx);
    }

    // ---- Find and Replace -----------------------------------------------------------------------

    /// What each block draws: what Find reads.
    pub(super) fn doc_rendered(&self, _cx: &gpui_kit::App) -> Vec<(String, Rendered)> {
        self.ed_blocks()
            .iter()
            .filter(|b| !b.look.divider)
            .map(|b| (b.id.clone(), self.ed_render(b)))
            .collect()
    }

    /// Changes the text of every hit in place.
    pub(super) fn ed_replace(
        &mut self,
        hits: &[&doc_tools::Hit],
        with: &str,
        cx: &mut Context<Self>,
    ) {
        let ops = doc_tools::replace_ops(hits, with);
        let Ok(parsed) = parse_ops(&Value::Array(ops)) else {
            return;
        };
        let ids: HashSet<String> = hits.iter().map(|h| h.block.clone()).collect();
        let was = self.ed.sel;
        self.ed_edit(EditKind::Other, true, cx, |blocks, _, _| {
            for b in blocks.iter_mut().filter(|b| ids.contains(&b.id)) {
                b.spans = cboard_notes::notes::apply_local(&b.spans, &b.id.clone(), &parsed);
            }
            Some(was)
        });
    }

    // ---- Saving ---------------------------------------------------------------------------------

    /// Starts a fresh editor for the page now open (a document was opened or replaced), or only
    /// notes what the server holds when it is the same page.
    pub(super) fn ed_rebase(&mut self) {
        let Some(page) = self.state.pages.first() else {
            self.ed.base.clear();
            self.ed.page.clear();
            return;
        };
        if self.ed.page != page.id {
            self.ed.page = page.id.clone();
            self.ed.notebook = self.state.selection.notebook.clone().unwrap_or_default();
            self.ed.sel = Sel::default();
            self.ed.active = false;
            self.ed.history.clear();
            self.ed.pending = None;
            self.ed.marked = None;
            self.ed.drag = None;
            self.ed.failures = 0;
            self.ed.skipped_read = false;
            self.ed.dirty = false;
            self.ed.again = false;
            self.ed.unsure = None;
            self.ed.timer = None;
        }
        self.ed.base = page.blocks.clone();
        self.ed.sel = Sel {
            anchor: de::clamp(&page.blocks, self.ed.sel.anchor),
            head: de::clamp(&page.blocks, self.ed.sel.head),
        };
        self.ed.dirty = false;
    }

    /// Writes what changed now (the pause after the last edit, leaving the document, a test).
    pub fn ed_flush(&mut self, cx: &mut Context<Self>) {
        self.ed.timer = None;
        if !self.documents || !self.editable || self.ed.exiting {
            return;
        }
        if self.ed.in_flight {
            self.ed.again = true;
            return;
        }
        let Some(page) = self.state.pages.first() else {
            return;
        };
        if page.id != self.ed.page {
            return;
        }
        let page_id = page.id.clone();
        // What was typed since a write without an answer is planned once that write is settled.
        let writes = if self.ed.unsure.is_some() {
            Vec::new()
        } else {
            let plan = de::plan_sync(&page_id, &self.ed.base, &page.blocks, &mut self.ed.seq);
            if plan.is_empty() {
                self.ed.dirty = false;
                self.ed_settled(cx);
                return;
            }
            plan_writes(plan)
        };
        let mut held = Held {
            page: page_id.clone(),
            base: self.ed.base.clone(),
            real: HashMap::new(),
            unsure: self.ed.unsure.clone(),
        };
        if let Some(local) = self.local.as_mut() {
            for write in &writes {
                match apply_local_ordered(local, &write.ops, &mut self.local_seq) {
                    Ok(created) => {
                        let created = created.into_iter();
                        held.stored(write, created.map(|c| (c.client_id, c.node_id)));
                    }
                    Err(e) => {
                        self.error = Some(e);
                        self.ed_take(&held);
                        cx.notify();
                        return;
                    }
                }
            }
            self.ed_take(&held);
            self.ed_saved(&page_id, cx);
            return;
        }
        let Some(api) = self.api.clone() else {
            return;
        };
        let project = self.project.clone();
        let call = Arc::clone(&api);
        let saving = Arc::new(AsyncMutex::new(held));
        // Held until the save ends, so the exit can wait for it.
        let Ok(mut held) = Arc::clone(&saving).try_lock_owned() else {
            return;
        };
        let Some(job) = api.spawn_write(async move {
            held.settle(&call, &project).await?;
            held.send_all(&call, &project, writes).await
        }) else {
            return;
        };
        self.ed.saving = Some(Arc::clone(&saving));
        self.ed.in_flight = true;
        self.ed.epoch += 1;
        self.writes_in_flight += 1;
        cx.spawn(async move |this, cx| {
            let result = job.await.unwrap_or_else(|e| Err(e.to_string()));
            let _ = this.update(cx, |view, cx| {
                view.writes_in_flight = view.writes_in_flight.saturating_sub(1);
                view.ed.in_flight = false;
                view.ed.saving = None;
                // Only the exit can hold it now, and then nothing is planned here any more.
                if let Ok(held) = saving.try_lock() {
                    view.ed_take(&held);
                }
                match result {
                    Ok(()) => view.ed_saved(&page_id, cx),
                    Err(e) => {
                        view.ed.failures += 1;
                        view.ed.again = false;
                        if view.ed.switch_to.take().is_some() {
                            view.reveal = None;
                        }
                        view.ed.create_after = false;
                        if view.ed.failures <= MAX_RETRIES {
                            view.error = Some(format!("Could not save, trying again: {e}"));
                            let wait = Duration::from_secs(2 << (view.ed.failures - 1));
                            view.ed.timer = Some(cx.spawn(async move |this, cx| {
                                cx.background_executor().timer(wait).await;
                                let _ = this.update(cx, |view, cx| view.ed_flush(cx));
                            }));
                        } else {
                            // The edits stay on screen; the next edit tries again.
                            view.error =
                                Some(format!("Could not save: {e}. Your edits are kept here."));
                        }
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// The app ends now, and this thread handles no more answers: what a write in flight does not
    /// hold is sent from the network thread, once that write is answered.
    pub fn save_before_exit(&mut self, cx: &mut Context<Self>) {
        if !self.documents || !self.editable || self.ed.exiting {
            return;
        }
        if !self.ed.in_flight {
            self.ed_flush(cx);
        }
        let (Some(saving), Some(api)) = (self.ed.saving.take(), self.api.clone()) else {
            return;
        };
        let Some(page) = self.state.pages.first() else {
            return;
        };
        if page.id != self.ed.page {
            return;
        }
        self.ed.exiting = true;
        let (page_id, mut blocks) = (page.id.clone(), page.blocks.clone());
        let (base, mut seq) = (self.ed.base.clone(), self.ed.seq);
        let project = self.project.clone();
        let call = Arc::clone(&api);
        // Not awaited: it counts as in flight, which is what the exit waits for.
        drop(api.spawn_write(async move {
            let mut held = saving.lock_owned().await;
            if let Err(e) = held.settle(&call, &project).await {
                if held.unsure.is_some() {
                    return Err(e);
                }
            }
            if held.page != page_id {
                held.base = base;
            }
            name_blocks(&mut blocks, &held.real);
            let plan = de::plan_sync(&page_id, &held.base, &blocks, &mut seq);
            held.send_all(&call, &project, plan_writes(plan)).await
        }));
    }

    /// Takes up what a save learned: what the server holds now, and the real ids of new blocks,
    /// which replace the temporary ones wherever they are held (the screen, the undo steps).
    fn ed_take(&mut self, held: &Held) {
        self.ed.epoch += 1;
        if self.ed.page != held.page {
            return; // The document was left while this was written.
        }
        self.ed.base = held.base.clone();
        self.ed.unsure = held.unsure.clone();
        let real = &held.real;
        if let Some(page) = self.state.pages.first_mut() {
            name_blocks(&mut page.blocks, real);
        }
        self.ed.history.remap(real);
        if let Some(p) = self.picker.as_mut() {
            if let Some(n) = real.get(&p.block) {
                p.block = n.clone();
            }
        }
        if let Some(id) = self.pictures.describing.as_mut() {
            if let Some(n) = real.get(id) {
                *id = n.clone();
            }
        }
    }

    /// The save of `page_id` ended well: sends what was typed meanwhile, or settles.
    fn ed_saved(&mut self, page_id: &str, cx: &mut Context<Self>) {
        if self
            .error
            .as_deref()
            .is_some_and(|e| e.starts_with("Could not save"))
        {
            self.error = None;
        }
        if self.ed.page != page_id {
            // The document was left while this was written: nothing here is the editor's now.
            if std::mem::take(&mut self.ed.again) {
                self.ed_flush(cx);
            }
            self.ed_settled(cx);
            return;
        }
        if let Some(page) = self.state.pages.first() {
            self.ed.dirty = !de::same_content(&self.ed.base, &page.blocks);
        }
        self.ed.failures = 0;
        if self.ed.dirty || std::mem::take(&mut self.ed.again) {
            self.ed_flush(cx);
            return;
        }
        self.ed_settled(cx);
    }

    /// Nothing is unsaved or in flight: take up what waited for that, a read the writes made stale
    /// (strokes, a queued undo) and a document the writer moved to.
    pub(super) fn ed_settled(&mut self, cx: &mut Context<Self>) {
        if self.ed.busy() {
            return;
        }
        if std::mem::take(&mut self.ed.skipped_read) || self.queued_replay.is_some() {
            self.fetch_pages(cx);
        }
        if let Some(id) = self.ed.switch_to.take() {
            self.select_notebook(&id, cx);
        } else if std::mem::take(&mut self.ed.create_after) {
            self.create_notebook(cx);
        }
    }

    /// A replacement the input method sends: over its marked text, else over `range`, else over the
    /// selection. While it composes, the keys are one undo step and the shortcuts wait.
    fn ed_replace_in(
        &mut self,
        range: Option<Range<usize>>,
        text: &str,
        marking: bool,
        cx: &mut Context<Self>,
    ) {
        if !self.docs_live() {
            return;
        }
        let composing = marking;
        if let Some((block, r)) = self.ed.marked.take() {
            self.ed.sel = Sel {
                anchor: Pos::new(block, r.start),
                head: Pos::new(block, r.end),
            };
        } else if let Some(r) = range {
            let blocks = self.ed_blocks();
            let sel = Sel {
                anchor: pos_at_utf16(blocks, r.start),
                head: pos_at_utf16(blocks, r.end),
            };
            if sel != self.ed.sel {
                self.ed.sel = sel;
            }
        }
        if text.is_empty() {
            // The input method cancelled or emptied its text: what it had marked goes.
            if !self.ed.sel.is_empty() {
                self.ed_backspace(false, cx);
            }
            return;
        }
        self.ed_type(text, composing, cx);
    }

    // ---- Positions the input method speaks in ----------------------------------------------------

    fn doc_utf16_text(&self) -> String {
        self.ed_blocks()
            .iter()
            .map(de::text_of)
            .collect::<Vec<_>>()
            .join("\n")
    }
}

impl EntityInputHandler for NotebooksView {
    fn text_for_range(
        &mut self,
        range: Range<usize>,
        adjusted: &mut Option<Range<usize>>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<String> {
        let all = self.doc_utf16_text();
        let total = utf16_len(&all);
        let r = range.start.min(total)..range.end.min(total);
        *adjusted = Some(r.clone());
        Some(slice_utf16(&all, r))
    }

    fn selected_text_range(
        &mut self,
        _: bool,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<UTF16Selection> {
        let blocks = self.ed_blocks();
        let (a, h) = (
            utf16_of(blocks, self.ed.sel.anchor),
            utf16_of(blocks, self.ed.sel.head),
        );
        Some(UTF16Selection {
            range: a.min(h)..a.max(h),
            reversed: h < a,
        })
    }

    fn marked_text_range(&self, _: &mut Window, _: &mut Context<Self>) -> Option<Range<usize>> {
        let (block, r) = self.ed.marked.clone()?;
        let blocks = self.ed_blocks();
        Some(utf16_of(blocks, Pos::new(block, r.start))..utf16_of(blocks, Pos::new(block, r.end)))
    }

    fn unmark_text(&mut self, _: &mut Window, _: &mut Context<Self>) {
        self.ed.marked = None;
    }

    fn replace_text_in_range(
        &mut self,
        range: Option<Range<usize>>,
        text: &str,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.ed_replace_in(range, text, false, cx);
    }

    fn replace_and_mark_text_in_range(
        &mut self,
        range: Option<Range<usize>>,
        new_text: &str,
        _: Option<Range<usize>>,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.docs_live() {
            return;
        }
        self.ed_replace_in(range, new_text, true, cx);
        let head = self.ed.sel.head;
        if !new_text.is_empty() && !new_text.contains('\n') && head.byte >= new_text.len() {
            self.ed.marked = Some((head.block, head.byte - new_text.len()..head.byte));
        }
    }

    fn bounds_for_range(
        &mut self,
        range: Range<usize>,
        _: Bounds<Pixels>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<Bounds<Pixels>> {
        let pos = pos_at_utf16(self.ed_blocks(), range.start);
        let at = self.doc_point_of(pos)?;
        let lh = self.doc_line_height_at(pos.block)?;
        Some(Bounds::new(at, size(px(1.0), lh)))
    }

    fn character_index_for_point(
        &mut self,
        at: Point<Pixels>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<usize> {
        let hit = self.ed_hit(at)?;
        Some(utf16_of(self.ed_blocks(), hit.pos))
    }
}

/// Where the editor takes the keyboard: registered once per frame over the sheet, and the place
/// the caret is scrolled into view once it has been painted.
pub(super) fn input_layer(
    focus: FocusHandle,
    entity: Entity<NotebooksView>,
    layouts: Rc<RefCell<HashMap<String, BlockLayout>>>,
    reveal: Rc<Cell<bool>>,
    scroll: ScrollHandle,
    caret: Option<(String, usize, bool)>,
) -> gpui_kit::Canvas<Bounds<Pixels>> {
    gpui_kit::canvas(
        |bounds, _, _| bounds,
        move |_, bounds, window, cx| {
            window.handle_input(&focus, ElementInputHandler::new(bounds, entity), cx);
            if !reveal.get() {
                return;
            }
            let Some((id, shown, upstream)) = caret else {
                return;
            };
            let Some(layout) = layouts.borrow().get(&id).cloned() else {
                return;
            };
            reveal.set(false);
            let at = layout.caret_point(shown, upstream);
            let view = scroll.bounds();
            let o = scroll.offset();
            let margin = px(32.0);
            let lh = layout.line_height;
            let dy = if at.y < view.top() + margin {
                view.top() + margin - at.y
            } else if at.y + lh > view.bottom() - margin {
                view.bottom() - margin - (at.y + lh)
            } else {
                px(0.0)
            };
            if dy != px(0.0) {
                let max: f32 = scroll.max_offset().y.into();
                let y: f32 = (o.y + dy).into();
                scroll.set_offset(point(o.x, px(y.clamp(-max.max(0.0), 0.0))));
                window.refresh();
            }
        },
    )
}

// ---- Keys --------------------------------------------------------------------------------------

macro_rules! moves {
    ($el:expr, $cx:expr, $($act:ident => ($mv:expr, $extend:expr)),* $(,)?) => {{
        let mut el = $el;
        $(
            el = el.on_action($cx.listener(|view, _: &$act, window, cx| {
                if view.ed.focus.is_focused(window) {
                    view.ed_move($mv, $extend, cx)
                }
            }));
        )*
        el
    }};
}

impl NotebooksView {
    /// The sheet takes the keyboard and the pointer: one focus handle, one key context, and the
    /// actions its bindings (see shell_view) name.
    pub(super) fn doc_keys(
        &self,
        sheet: gpui_kit::Stateful<gpui_kit::Div>,
        cx: &mut Context<Self>,
    ) -> gpui_kit::Stateful<gpui_kit::Div> {
        let sheet = sheet
            .track_focus(&self.ed.focus)
            .key_context(DOC_FIELD_CONTEXT)
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|view, ev: &MouseDownEvent, window, cx| {
                    view.ed_mouse_down(ev, window, cx)
                }),
            );
        let sheet = moves!(sheet, cx,
            DocLeft => (Move::Left, false),
            DocRight => (Move::Right, false),
            DocUp => (Move::Up, false),
            DocDown => (Move::Down, false),
            DocWordLeft => (Move::WordLeft, false),
            DocWordRight => (Move::WordRight, false),
            DocHome => (Move::Home, false),
            DocEnd => (Move::End, false),
            DocTop => (Move::DocStart, false),
            DocBottom => (Move::DocEnd, false),
            DocPageUp => (Move::PageUp, false),
            DocPageDown => (Move::PageDown, false),
            DocSelectLeft => (Move::Left, true),
            DocSelectRight => (Move::Right, true),
            DocSelectUp => (Move::Up, true),
            DocSelectDown => (Move::Down, true),
            DocSelectWordLeft => (Move::WordLeft, true),
            DocSelectWordRight => (Move::WordRight, true),
            DocSelectHome => (Move::Home, true),
            DocSelectEnd => (Move::End, true),
            DocSelectTop => (Move::DocStart, true),
            DocSelectBottom => (Move::DocEnd, true),
            DocSelectPageUp => (Move::PageUp, true),
            DocSelectPageDown => (Move::PageDown, true),
        );
        sheet
            .on_action(cx.listener(|view, _: &DocBackspace, window, cx| {
                if view.ed.focus.is_focused(window) {
                    view.ed_backspace(false, cx)
                }
            }))
            .on_action(cx.listener(|view, _: &DocWordBackspace, window, cx| {
                if view.ed.focus.is_focused(window) {
                    view.ed_backspace(true, cx)
                }
            }))
            .on_action(cx.listener(|view, _: &DocDelete, window, cx| {
                if view.ed.focus.is_focused(window) {
                    view.ed_delete(false, cx)
                }
            }))
            .on_action(cx.listener(|view, _: &DocWordDelete, window, cx| {
                if view.ed.focus.is_focused(window) {
                    view.ed_delete(true, cx)
                }
            }))
            .on_action(cx.listener(|view, _: &DocEnter, window, cx| {
                if view.ed.focus.is_focused(window) {
                    view.ed_enter(cx)
                }
            }))
            .on_action(cx.listener(|view, _: &DocTab, window, cx| {
                if view.ed.focus.is_focused(window) {
                    view.indent_block(1, window, cx)
                }
            }))
            .on_action(cx.listener(|view, _: &DocShiftTab, window, cx| {
                if view.ed.focus.is_focused(window) {
                    view.indent_block(-1, window, cx)
                }
            }))
            .on_action(cx.listener(|view, _: &DocCopy, window, cx| {
                if view.ed.focus.is_focused(window) {
                    view.ed_copy(false, cx)
                }
            }))
            .on_action(cx.listener(|view, _: &DocCut, window, cx| {
                if view.ed.focus.is_focused(window) {
                    view.ed_copy(true, cx)
                }
            }))
            .on_action(cx.listener(|view, _: &DocPaste, window, cx| {
                if view.ed.focus.is_focused(window) {
                    view.ed_paste(cx)
                }
            }))
            .on_action(cx.listener(|view, _: &ToggleBold, window, cx| {
                if view.ed.focus.is_focused(window) {
                    view.toggle_mark(Mark::Bold, window, cx)
                }
            }))
            .on_action(cx.listener(|view, _: &ToggleItalic, window, cx| {
                if view.ed.focus.is_focused(window) {
                    view.toggle_mark(Mark::Italic, window, cx)
                }
            }))
            .on_action(cx.listener(|view, _: &ToggleUnderline, window, cx| {
                if view.ed.focus.is_focused(window) {
                    view.toggle_mark(Mark::Underline, window, cx)
                }
            }))
            .on_action(cx.listener(|view, _: &ToggleStrike, window, cx| {
                if view.ed.focus.is_focused(window) {
                    view.toggle_mark(Mark::Strike, window, cx)
                }
            }))
            .on_action(cx.listener(|view, _: &ToggleCode, window, cx| {
                if view.ed.focus.is_focused(window) {
                    view.toggle_mark(Mark::Code, window, cx)
                }
            }))
            .on_action(cx.listener(|view, _: &ToggleLink, window, cx| {
                if view.ed.focus.is_focused(window) {
                    view.toggle_mark(Mark::Link, window, cx)
                }
            }))
    }

    /// The divider's close button: the rule goes.
    pub(super) fn delete_divider(&mut self, id: &str, cx: &mut Context<Self>) {
        let Some(ix) = self.ed_blocks().iter().position(|b| b.id == id) else {
            return;
        };
        let sel = self.ed.sel;
        self.ed_edit(EditKind::Other, true, cx, |blocks, _, ids| {
            blocks.remove(ix);
            if blocks.is_empty() {
                blocks.push(de::blank(ids.next()));
            }
            let at = Pos::new(ix.min(blocks.len() - 1), 0);
            Some(if sel.head.block > ix {
                Sel::caret(Pos::new(sel.head.block - 1, sel.head.byte))
            } else if sel.head.block < ix {
                Sel::caret(sel.head)
            } else {
                Sel::caret(at)
            })
        });
    }
}
