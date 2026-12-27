//! The Unified Notes editor's logic, free of the DOM (#283): notebooks and pages from scene rows,
//! local text edits on rich-text spans, `beforeinput` mapping to scene ops, the ~150 ms op batch,
//! which blocks a refetch may re-render, HTML rendering and the `[[` link picker. Offsets here
//! are Unicode scalars (scene `EditText`/`Mark`); the browser side converts from UTF-16.

use crate::model::{SceneNode, SceneResponse};
use cboard_canvas::ink::{stroke_box, Sample, MAX_STROKE_POINTS, PEN_WIDTH};
use cboard_canvas::{Aabb, Point};
use cboard_core::notes::{merge_block_ops, spans_from_delta, spans_len, split_block_ops, Span};
use cboard_core::scene::{
    PageTemplate, RichBlockKind, SceneOp, MAX_OPS_PER_CALL, PAGE_DEFAULT_H, PAGE_DEFAULT_W,
};
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashMap, HashSet};

/// Width of a free-placed text box created by a click, in world px.
pub const BOX_W: f64 = 300.0;
/// Batching window for text ops (#283: about 150 ms).
pub const BATCH_MS: i32 = 150;

/// Journal nodes and anything imported from legacy whiteboards or the journal stay hidden.
pub fn hidden_in_next(n: &SceneNode) -> bool {
    matches!(n.kind.as_str(), "JournalDay" | "JournalEntry")
        || n.meta.get("legacy_id").is_some_and(|v| !v.is_null())
}

#[derive(Debug, Clone, PartialEq)]
pub struct Notebook {
    pub id: String,
    pub title: String,
    /// Listed under Documents (#311): its first child by position is a `doc` page.
    pub document: bool,
}

/// Root `NotebookDoc`s, in server order.
pub fn notebooks(resp: &SceneResponse) -> Vec<Notebook> {
    resp.nodes
        .iter()
        .filter(|n| n.kind == "NotebookDoc" && n.parent.is_none() && !hidden_in_next(n))
        .map(|n| Notebook {
            id: n.id.clone(),
            title: if n.title.is_empty() {
                "Untitled notebook".into()
            } else {
                n.title.clone()
            },
            document: is_document(resp, &n.id),
        })
        .collect()
}

/// A notebook is a Document when its `meta.format` says so (#316). Rows without a valid format
/// (written before #316) fall back to the first child by position: a `SpatialCanvas` with the
/// `doc` template. A `PdfDocument` first, or no child at all (for example a truncated read), is
/// a Notebook. An explicit format is never overridden by pages, so reordering or inserting a PDF
/// cannot flip a notebook.
fn is_document(resp: &SceneResponse, notebook: &str) -> bool {
    let format = resp
        .nodes
        .iter()
        .find(|n| n.id == notebook)
        .and_then(|n| n.meta.get("format"))
        .and_then(Value::as_str);
    match format {
        Some("document") => return true,
        Some("notebook") => return false,
        _ => {}
    }
    resp.nodes
        .iter()
        .filter(|n| n.parent.as_deref() == Some(notebook) && !hidden_in_next(n))
        .min_by_key(|n| n.position)
        .is_some_and(|n| {
            n.kind == "SpatialCanvas"
                && n.meta.get("template").and_then(Value::as_str) == Some("doc")
        })
}

/// Which notes tab is showing (#311): until Phase 3 both list the same notebooks, filtered.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NotesFilter {
    Notebooks,
    Documents,
}

impl NotesFilter {
    pub fn shows(self, nb: &Notebook) -> bool {
        nb.document == (self == NotesFilter::Documents)
    }
}

/// Whether the open notebook stays open under `filter`. One missing from `list` stays: it was
/// just created or imported from this tab and its list entry has not arrived yet.
pub fn keeps_open(list: &[Notebook], current: Option<&str>, filter: NotesFilter) -> bool {
    let Some(id) = current else {
        return true;
    };
    list.iter()
        .find(|nb| nb.id == id)
        .is_none_or(|nb| filter.shows(nb))
}

/// After a list load while a notebook opened before its list entry existed (`pending`): whether
/// to close it, and whether it is still pending. A stale list without it keeps waiting; other
/// reloads never close the page area (a remote edit must not close the notebook being typed in).
pub fn classify_after_load(
    list: &[Notebook],
    current: Option<&str>,
    filter: NotesFilter,
    pending: bool,
) -> (bool, bool) {
    match current {
        Some(id) if pending => {
            if list.iter().any(|nb| nb.id == id) {
                (!keeps_open(list, current, filter), false)
            } else {
                (false, true)
            }
        }
        _ => (false, false),
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Block {
    pub id: String,
    pub kind: RichBlockKind,
    pub spans: Vec<Span>,
    /// Child index on the page (the server's `position`), used to insert after this block.
    pub pos: usize,
    /// Heading depth 1 to 3 (`meta.level`, #316); 1 when unset or out of range.
    pub level: u8,
    /// How a `list` block is marked (`meta.list`); a bullet when unset.
    pub list: ListStyle,
    /// Whether a task item is ticked (`meta.checked`).
    pub checked: bool,
    /// Free-placed boxes (non-`doc` pages) only; page-local.
    pub x: Option<f64>,
    pub y: Option<f64>,
    pub w: Option<f64>,
    /// Alignment, indent, font, size and divider of a document block: all optional meta, so a
    /// block written before they existed reads as the default.
    pub look: BlockLook,
    /// An `ImageNode` standing between the text blocks of a document (#342); it has no text.
    pub picture: Option<Box<Picture>>,
}

/// What an `ImageNode` of a document says about its picture. Agents write these too, so any part
/// may be missing or wrong.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Picture {
    /// The file's SHA-256, when `meta.asset` is one.
    pub asset: Option<String>,
    /// Width and height in pixels, when both are sensible.
    pub size: Option<(u32, u32)>,
    pub alt: String,
    pub caption: String,
    /// The file itself, only where an export needs it.
    pub data: Option<std::sync::Arc<Vec<u8>>>,
}

/// The largest width or height `meta` may claim for a picture.
const MAX_PICTURE_SIDE: f64 = 100_000.0;

fn picture_of(meta: &Value) -> Picture {
    let text = |key| {
        meta.get(key)
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned()
    };
    let side = |key| {
        num(meta, key)
            .filter(|v| (1.0..=MAX_PICTURE_SIDE).contains(v))
            .map(|v| v.round() as u32)
    };
    Picture {
        asset: meta
            .get("asset")
            .and_then(Value::as_str)
            .filter(|a| a.len() == 64 && a.bytes().all(|b| b.is_ascii_hexdigit()))
            .map(str::to_ascii_lowercase),
        size: side("w").zip(side("h")),
        alt: text("alt"),
        caption: text("caption"),
        data: None,
    }
}

/// How a block of a document is laid out (`meta.align`, `indent`, `font`, `size`, `divider`).
/// None is stored when it is the default, so older clients see the block as before.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct BlockLook {
    pub align: Align,
    /// Nesting depth, 0 to [`MAX_INDENT`].
    pub indent: u8,
    pub font: DocFont,
    /// Text size override in points (as in Google Docs: 11 pt is 14.67 px), 8 to 72; None keeps the
    /// block type's own size.
    pub size: Option<u8>,
    /// A horizontal rule: stored as an empty `paragraph` with `meta.divider`, so a client that
    /// does not know it shows a blank line (the server rejects unknown `block` kinds).
    pub divider: bool,
}

/// The deepest a block can be indented.
pub const MAX_INDENT: u8 = 8;
/// The size range of `meta.size`.
pub const SIZE_RANGE: std::ops::RangeInclusive<u8> = 8..=72;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Align {
    #[default]
    Left,
    Center,
    Right,
    Justify,
}

impl Align {
    pub const ALL: [Align; 4] = [Align::Left, Align::Center, Align::Right, Align::Justify];

    pub fn parse(s: &str) -> Self {
        match s {
            "center" => Self::Center,
            "right" => Self::Right,
            "justify" => Self::Justify,
            _ => Self::Left,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Left => "left",
            Self::Center => "center",
            Self::Right => "right",
            Self::Justify => "justify",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum DocFont {
    #[default]
    Sans,
    Serif,
    Mono,
}

impl DocFont {
    pub const ALL: [DocFont; 3] = [DocFont::Sans, DocFont::Serif, DocFont::Mono];

    pub fn parse(s: &str) -> Self {
        match s {
            "serif" => Self::Serif,
            "mono" => Self::Mono,
            _ => Self::Sans,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Sans => "sans",
            Self::Serif => "serif",
            Self::Mono => "mono",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Sans => "Sans",
            Self::Serif => "Serif",
            Self::Mono => "Mono",
        }
    }
}

impl BlockLook {
    /// Reads the look of a block from its meta; anything missing or out of range is the default.
    pub fn from_meta(meta: &Value) -> Self {
        let get = |k: &str| meta.get(k);
        Self {
            align: get("align")
                .and_then(Value::as_str)
                .map_or(Align::Left, Align::parse),
            indent: get("indent")
                .and_then(Value::as_u64)
                .map_or(0, |i| i.min(u64::from(MAX_INDENT)) as u8),
            font: get("font")
                .and_then(Value::as_str)
                .map_or(DocFont::Sans, DocFont::parse),
            size: get("size")
                .and_then(Value::as_u64)
                .and_then(|s| u8::try_from(s).ok())
                .filter(|s| SIZE_RANGE.contains(s)),
            divider: get("divider").and_then(Value::as_bool).unwrap_or(false),
        }
    }
}

/// The marker of a `list` block. Stored beside `meta.block: "list"` (the server rejects unknown
/// block kinds), so an older client still shows a numbered or task item as a bullet.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ListStyle {
    #[default]
    Bullet,
    Numbered,
    Task,
}

impl ListStyle {
    pub fn parse(s: &str) -> Self {
        match s {
            "numbered" => Self::Numbered,
            "task" => Self::Task,
            _ => Self::Bullet,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Bullet => "bullet",
            Self::Numbered => "numbered",
            Self::Task => "task",
        }
    }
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
            let style = (b.kind == RichBlockKind::List).then_some(b.list);
            let level = if style.is_some() {
                usize::from(b.look.indent)
            } else {
                0
            };
            if style == Some(ListStyle::Numbered) {
                runs[level] += 1;
                runs[level + 1..].fill(0);
                return ListMarker::Number(runs[level]);
            }
            runs[level..].fill(0);
            match style {
                Some(ListStyle::Bullet) => ListMarker::Bullet,
                Some(ListStyle::Task) => ListMarker::Task { checked: b.checked },
                _ => ListMarker::None,
            }
        })
        .collect()
}

#[derive(Debug, Clone, PartialEq)]
pub struct Page {
    pub id: String,
    pub template: PageTemplate,
    pub w: f64,
    pub h: f64,
    pub blocks: Vec<Block>,
    /// `InkLayer` ids, by position; a new stroke goes into the first.
    pub layers: Vec<String>,
    /// Strokes of every layer, by layer position then stroke position (ADR 0004).
    pub strokes: Vec<Stroke>,
    /// A `PdfPage` (#285): its image comes from the server; its text boxes are `TextNode`s.
    pub pdf: Option<PdfRef>,
}

/// Which rendered page a `PdfPage` shows: its document's asset hash and the page index.
#[derive(Debug, Clone, PartialEq)]
pub struct PdfRef {
    pub asset: String,
    pub index: u32,
}

/// A saved pen stroke (ADR 0004). `samples` are relative to the stroke origin.
#[derive(Debug, Clone, PartialEq)]
pub struct Stroke {
    pub id: String,
    /// The anchor block and the origin's offset from its top-left (`doc` pages).
    pub anchor: Option<(String, f64, f64)>,
    /// The page-local box when saved; its corner is the origin of an unanchored stroke.
    pub x: f64,
    pub y: f64,
    pub w: f64,
    pub h: f64,
    pub stroke_width: f64,
    pub color: String,
    /// Saved with `tool: "highlighter"` (#316): drawn wide, translucent and without pressure.
    pub highlighter: bool,
    pub samples: Vec<Sample>,
}

impl Stroke {
    /// The origin: the anchor block's top-left now plus `(ax, ay)`, or the saved `(x, y)` when
    /// the stroke has no anchor or its block is gone.
    pub fn origin(&self, anchor_top_left: Option<Point>) -> Point {
        match (&self.anchor, anchor_top_left) {
            (Some((_, ax, ay)), Some(tl)) => cboard_canvas::ink::place_anchored(tl, *ax, *ay),
            _ => Point::new(self.x, self.y),
        }
    }

    /// The samples in page coordinates for `origin`.
    pub fn placed(&self, origin: Point) -> Vec<Sample> {
        self.samples
            .iter()
            .map(|s| Sample::new(s.x + origin.x, s.y + origin.y, s.p))
            .collect()
    }
}

/// Reads stroke meta; `None` for an unknown version or bad points (never panics on peer data).
pub fn stroke_from_meta(id: &str, meta: &Value) -> Option<Stroke> {
    if meta.get("v").and_then(Value::as_i64) != Some(1) {
        return None;
    }
    let pts = meta.get("points")?.as_array()?;
    if pts.len() % 3 != 0 || pts.len() > 3 * MAX_STROKE_POINTS {
        return None;
    }
    let vals: Vec<f64> = pts
        .iter()
        .map(|v| v.as_f64().filter(|f| f.is_finite()))
        .collect::<Option<_>>()?;
    let anchor = match (
        meta.get("anchor").and_then(Value::as_str),
        num(meta, "ax"),
        num(meta, "ay"),
    ) {
        (Some(a), Some(ax), Some(ay)) => Some((a.to_owned(), ax, ay)),
        _ => None,
    };
    Some(Stroke {
        id: id.to_owned(),
        anchor,
        x: num(meta, "x")?,
        y: num(meta, "y")?,
        w: num(meta, "w")?,
        h: num(meta, "h")?,
        // Peer data: a huge width would mean a huge line and eraser reach.
        stroke_width: num(meta, "stroke_width")
            .filter(|w| *w > 0.0)
            .map_or(PEN_WIDTH, |w| w.clamp(0.1, 64.0)),
        color: meta
            .get("color")
            .and_then(Value::as_str)
            .filter(|c| c.len() == 7 && c.starts_with('#'))
            .unwrap_or(cboard_canvas::ink::PEN_COLOR)
            .to_owned(),
        highlighter: meta.get("tool").and_then(Value::as_str) == Some("highlighter"),
        samples: vals
            .chunks(3)
            .map(|c| Sample::new(c[0], c[1], c[2] as f32))
            .collect(),
    })
}

/// Whether `a` and `b` are the same drawn stroke, whatever their ids (a stroke has none until the
/// server's reply): tells if a save with no answer was written.
pub fn same_stroke(a: &Stroke, b: &Stroke) -> bool {
    let near = |x: f64, y: f64| (x - y).abs() < 0.005;
    a.color == b.color
        && a.highlighter == b.highlighter
        && near(a.stroke_width, b.stroke_width)
        && near(a.x, b.x)
        && near(a.y, b.y)
        && a.samples.len() == b.samples.len()
        && a.samples
            .iter()
            .zip(&b.samples)
            .all(|(p, q)| near(p.x, q.x) && near(p.y, q.y) && near(f64::from(p.p), f64::from(q.p)))
}

fn r2(v: f64) -> f64 {
    (v * 100.0).round() / 100.0
}

/// Stroke meta exactly as ADR 0004 defines it (`v: 1`, 0.01 rounding) from page-local `samples`. The
/// origin is the rounded box corner; `anchor` is the block id and its top-left now.
pub fn stroke_meta(
    samples: &[Sample],
    stroke_width: f64,
    color: &str,
    highlighter: bool,
    anchor: Option<(&str, Point)>,
) -> Option<Value> {
    let b = stroke_box(samples, stroke_width)?;
    let (x, y) = (r2(b.min.x), r2(b.min.y));
    let points: Vec<f64> = samples
        .iter()
        .flat_map(|s| [r2(s.x - x), r2(s.y - y), r2(f64::from(s.p.clamp(0.0, 1.0)))])
        .collect();
    let mut meta = json!({
        "v": 1, "x": x, "y": y, "w": r2(b.width()), "h": r2(b.height()),
        "points": points, "stroke_width": stroke_width, "color": color,
        "tool": if highlighter { "highlighter" } else { "pen" },
    });
    if let Some((id, tl)) = anchor {
        meta["anchor"] = json!(id);
        meta["ax"] = json!(r2(x - tl.x));
        meta["ay"] = json!(r2(y - tl.y));
    }
    Some(meta)
}

/// The pen-up batch: the stroke into `layer`, or a new `InkLayer` plus the stroke in one atomic
/// batch (`$layer` references the layer created earlier in the batch).
pub fn ink_create_ops(page: &str, layer: Option<&str>, meta: Value) -> Value {
    match layer {
        Some(l) => json!([{"op": "create", "kind": "InkStroke", "parent": l, "meta": meta}]),
        None => json!([
            {"op": "create", "kind": "InkLayer", "parent": page, "client_id": "layer"},
            {"op": "create", "kind": "InkStroke", "parent": "$layer", "meta": meta},
        ]),
    }
}

pub fn ink_delete_ops(ids: &[String]) -> Value {
    Value::Array(
        ids.iter()
            .map(|id| json!({"op": "delete", "node": id}))
            .collect(),
    )
}

/// The ids among `ids` that some page still has.
pub fn still_present(ids: &[String], pages: &[Page]) -> Vec<String> {
    let have: HashSet<&str> = pages
        .iter()
        .flat_map(|p| p.strokes.iter().map(|s| s.id.as_str()))
        .collect();
    ids.iter()
        .filter(|id| have.contains(id.as_str()))
        .cloned()
        .collect()
}

/// Eraser bookkeeping: hit strokes are hidden at once (`erased`), each id is sent once
/// (`sent`), and ids leave both sets when a read shows them gone or the delete gives up.
#[derive(Debug, Default)]
pub struct Eraser {
    pub erased: HashSet<String>,
    sent: HashSet<String>,
}

impl Eraser {
    pub fn hit(&mut self, id: &str) -> bool {
        self.erased.insert(id.to_owned())
    }

    /// Erased ids not sent yet; they count as sent from now on.
    pub fn take_unsent(&mut self) -> Vec<String> {
        let mut out: Vec<String> = self.erased.difference(&self.sent).cloned().collect();
        out.sort();
        self.sent.extend(out.iter().cloned());
        out
    }

    /// A delete that finally failed: the strokes show again.
    pub fn forget(&mut self, ids: &[String]) {
        for id in ids {
            self.erased.remove(id);
            self.sent.remove(id);
        }
    }

    /// After a full read: ids no page has any more are done.
    pub fn prune(&mut self, pages: &[Page]) {
        let all: Vec<String> = self.erased.iter().cloned().collect();
        let keep: HashSet<String> = still_present(&all, pages).into_iter().collect();
        self.erased.retain(|id| keep.contains(id));
        self.sent.retain(|id| keep.contains(id));
    }
}

fn num(meta: &Value, k: &str) -> Option<f64> {
    meta.get(k)
        .and_then(Value::as_f64)
        .filter(|v| v.is_finite())
}

fn block_of(n: &SceneNode) -> Block {
    let spans = if n.richtext.is_array() {
        spans_from_delta(&n.richtext)
    } else if n.text.is_empty() {
        Vec::new()
    } else {
        vec![Span::plain(&n.text)]
    };
    Block {
        id: n.id.clone(),
        kind: n
            .meta
            .get("block")
            .and_then(Value::as_str)
            .and_then(RichBlockKind::parse)
            .unwrap_or(RichBlockKind::Paragraph),
        spans,
        pos: usize::try_from(n.position).unwrap_or(0),
        level: n
            .meta
            .get("level")
            .and_then(Value::as_u64)
            .filter(|l| (1..=3).contains(l))
            .map_or(1, |l| l as u8),
        list: n
            .meta
            .get("list")
            .and_then(Value::as_str)
            .map_or(ListStyle::Bullet, ListStyle::parse),
        checked: n
            .meta
            .get("checked")
            .and_then(Value::as_bool)
            .unwrap_or(false),
        x: num(&n.meta, "x"),
        y: num(&n.meta, "y"),
        w: num(&n.meta, "w"),
        look: BlockLook::from_meta(&n.meta),
        picture: (n.kind == "ImageNode").then(|| Box::new(picture_of(&n.meta))),
    }
}

/// The pages of `notebook` (from a `?root=<notebook>` read) with their blocks, in child order. A
/// `PdfDocument` child contributes its `PdfPage`s there, together and in order.
pub fn pages_of(resp: &SceneResponse, notebook: &str) -> Vec<Page> {
    let rows = |parent: &str| {
        let mut v: Vec<&SceneNode> = resp
            .nodes
            .iter()
            .filter(|n| n.parent.as_deref() == Some(parent) && !hidden_in_next(n))
            .collect();
        v.sort_by_key(|n| n.position);
        v
    };
    rows(notebook)
        .into_iter()
        .flat_map(|n| match n.kind.as_str() {
            "SpatialCanvas" => vec![(n, None)],
            "PdfDocument" => match n.meta.get("asset").and_then(Value::as_str) {
                Some(asset) => rows(&n.id)
                    .into_iter()
                    .filter(|p| p.kind == "PdfPage")
                    .filter_map(|p| {
                        let index = p.meta.get("index").and_then(Value::as_u64)?;
                        Some((
                            p,
                            Some(PdfRef {
                                asset: asset.to_owned(),
                                index: u32::try_from(index).ok()?,
                            }),
                        ))
                    })
                    .collect(),
                None => Vec::new(),
            },
            _ => Vec::new(),
        })
        .map(|(p, pdf)| Page {
            id: p.id.clone(),
            template: p
                .meta
                .get("template")
                .and_then(Value::as_str)
                .and_then(PageTemplate::parse)
                .unwrap_or(PageTemplate::Blank),
            w: page_dim(&p.meta, "w", PAGE_DEFAULT_W),
            h: page_dim(&p.meta, "h", PAGE_DEFAULT_H),
            blocks: rows(&p.id)
                .into_iter()
                // A `RichBlock` may not sit under a `PdfPage`: a text box there is a `TextNode`.
                // A document's pictures stand between its blocks.
                .filter(|b| {
                    b.kind == "RichBlock"
                        || (pdf.is_some() && b.kind == "TextNode")
                        || (b.kind == "ImageNode"
                            && p.meta.get("template").and_then(Value::as_str) == Some("doc"))
                })
                .map(block_of)
                .collect(),
            layers: rows(&p.id)
                .into_iter()
                .filter(|l| l.kind == "InkLayer")
                .map(|l| l.id.clone())
                .collect(),
            strokes: rows(&p.id)
                .into_iter()
                .filter(|l| l.kind == "InkLayer")
                .flat_map(|l| rows(&l.id))
                .filter(|s| s.kind == "InkStroke")
                .filter_map(|s| stroke_from_meta(&s.id, &s.meta))
                .collect(),
            pdf,
        })
        .collect()
}

/// Percent-encodes a query value (everything but RFC 3986 unreserved characters).
pub fn query_escape(s: &str) -> String {
    s.bytes()
        .map(|b| match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' => {
                (b as char).to_string()
            }
            _ => format!("%{b:02X}"),
        })
        .collect()
}

/// `POST` target of a PDF import into `notebook` (or a new notebook when `None`). The title (the
/// file name) is cut to the server's 200 characters; a blank one becomes "PDF".
pub fn pdf_import_url(project: &str, notebook: Option<&str>, title: &str) -> String {
    let title: String = title.trim().chars().take(200).collect();
    let title = if title.trim().is_empty() {
        "PDF"
    } else {
        title.trim()
    };
    let mut url = format!("/v1/projects/{project}/pdf?title={}", query_escape(title));
    if let Some(nb) = notebook {
        url.push_str(&format!("&notebook={}", query_escape(nb)));
    }
    url
}

/// The page image at the device pixel ratio (the server snaps the scale to its buckets).
pub fn pdf_page_url(project: &str, pdf: &PdfRef, dpr: f64) -> String {
    let scale = if dpr.is_finite() {
        dpr.clamp(1.0, 3.0)
    } else {
        1.0
    };
    format!(
        "/v1/projects/{project}/pdf/{}/page/{}?scale={}",
        pdf.asset,
        pdf.index,
        (scale * 20.0).round() / 20.0
    )
}

/// Indices of the page boxes that meet the scrolled view (world px, `top` to `top + height`),
/// widened by one view height each way so the next page is already loading.
pub fn pages_near_view(boxes: &[Aabb], top: f64, height: f64) -> Vec<usize> {
    let view = Aabb::from_xywh(f64::MIN / 4.0, top - height, f64::MAX / 2.0, 3.0 * height);
    boxes
        .iter()
        .enumerate()
        .filter(|(_, b)| b.intersects(&view))
        .map(|(i, _)| i)
        .collect()
}

/// Largest page side the client lays out and draws; larger (peer-written) sizes are clamped so a
/// bad `w`/`h` cannot make the tab allocate a giant canvas.
pub const PAGE_MAX: f64 = 20_000.0;

fn page_dim(meta: &Value, k: &str, default: f64) -> f64 {
    num(meta, k)
        .filter(|v| *v > 0.0)
        .map_or(default, |v| v.clamp(1.0, PAGE_MAX))
}

fn page_meta(template: PageTemplate) -> Value {
    json!({"template": template.as_str(), "w": PAGE_DEFAULT_W, "h": PAGE_DEFAULT_H})
}

/// A new notebook whose first page has `template`: `doc` for a typed document, `ruled` for a
/// handwritten notebook. `meta.format` records which (#316), so later page changes never decide.
pub fn create_notebook_ops(title: &str, template: PageTemplate) -> Value {
    let format = if template == PageTemplate::Doc {
        "document"
    } else {
        "notebook"
    };
    json!([
        {"op": "create", "kind": "NotebookDoc", "client_id": "nb", "meta": {"title": title, "format": format}},
        {"op": "create", "kind": "SpatialCanvas", "parent": "$nb", "meta": page_meta(template)},
    ])
}

/// A page appended to `notebook`.
pub fn add_page_ops(notebook: &str, template: PageTemplate) -> Value {
    json!([{"op": "create", "kind": "SpatialCanvas", "parent": notebook, "meta": page_meta(template)}])
}

/// An empty paragraph: flowing at `index` on a `doc` page, or a box at page-local `at`.
pub fn add_block_ops(page: &str, index: Option<usize>, at: Option<(f64, f64)>) -> Value {
    let mut meta = json!({"block": "paragraph"});
    if let Some((x, y)) = at {
        meta["x"] = json!(x.round());
        meta["y"] = json!(y.round());
        meta["w"] = json!(BOX_W);
    }
    let mut op = json!({"op": "create", "kind": "RichBlock", "parent": page, "client_id": "b", "meta": meta});
    if let Some(i) = index {
        op["index"] = json!(i);
    }
    json!([op])
}

pub fn text_of(spans: &[Span]) -> String {
    spans.iter().map(|s| s.text.as_str()).collect()
}

/// Joins neighbours with equal marks and drops empty spans.
fn normalize(spans: Vec<Span>) -> Vec<Span> {
    let mut out: Vec<Span> = Vec::new();
    for s in spans.into_iter().filter(|s| !s.text.is_empty()) {
        match out.last_mut() {
            Some(l) if l.marks == s.marks => l.text.push_str(&s.text),
            _ => out.push(s),
        }
    }
    out
}

/// Splits spans at scalar `at` (no-op at a boundary).
fn cut(spans: &[Span], at: usize) -> (Vec<Span>, Vec<Span>) {
    let (mut l, mut r, mut pos) = (Vec::new(), Vec::new(), 0);
    for s in spans {
        let n = s.text.chars().count();
        if pos + n <= at {
            l.push(s.clone());
        } else if pos >= at {
            r.push(s.clone());
        } else {
            let k = at - pos;
            l.push(Span {
                text: s.text.chars().take(k).collect(),
                marks: s.marks.clone(),
            });
            r.push(Span {
                text: s.text.chars().skip(k).collect(),
                marks: s.marks.clone(),
            });
        }
        pos += n;
    }
    (l, r)
}

/// The local mirror of `EditText`: inserted text takes the style marks of the character before it
/// (Loro's `ExpandType::After`), never `link` or `cite` (`ExpandType::None`).
pub fn apply_edit(spans: &[Span], pos: usize, delete: usize, insert: &str) -> Vec<Span> {
    let len = spans_len(spans);
    let pos = pos.min(len);
    let (left, rest) = cut(spans, pos);
    let (_, right) = cut(&rest, delete.min(len - pos));
    let mut marks = left.last().map(|s| s.marks.clone()).unwrap_or_default();
    marks.retain(|k, _| k != "link" && k != "cite");
    let mut out = left;
    out.push(Span {
        text: insert.into(),
        marks,
    });
    out.extend(right);
    normalize(out)
}

/// The local mirror of `Mark` (null or false removes the key).
pub fn apply_mark(spans: &[Span], start: usize, end: usize, key: &str, value: &Value) -> Vec<Span> {
    let (left, rest) = cut(spans, start);
    let (mid, right) = cut(&rest, end.saturating_sub(start));
    let mut out = left;
    for mut s in mid {
        if value.is_null() || *value == Value::Bool(false) {
            s.marks.remove(key);
        } else {
            s.marks.insert(key.into(), value.clone());
        }
        out.push(s);
    }
    out.extend(right);
    normalize(out)
}

/// Whether every character in `start..end` carries `key`.
pub fn has_mark(spans: &[Span], start: usize, end: usize, key: &str) -> bool {
    let (_, rest) = cut(spans, start);
    let (mid, _) = cut(&rest, end.saturating_sub(start));
    !mid.is_empty() && mid.iter().all(|s| s.marks.contains_key(key))
}

/// Toggles `key` over a non-empty selection: removed when all of it has the mark, else set.
pub fn toggle_mark_ops(
    block: &str,
    spans: &[Span],
    start: usize,
    end: usize,
    key: &str,
    value: Value,
) -> Vec<SceneOp> {
    if start >= end {
        return Vec::new();
    }
    let value = if has_mark(spans, start, end, key) {
        Value::Null
    } else {
        value
    };
    vec![SceneOp::Mark {
        node: block.into(),
        start,
        end,
        key: key.into(),
        value,
    }]
}

/// What a `beforeinput` does to a block.
#[derive(Debug, Clone, PartialEq)]
pub enum InputAction {
    /// Ops to batch, and the caret (scalar) after them.
    Ops(Vec<SceneOp>, usize),
    /// Enter on a `doc` page: split at this scalar.
    Split(usize),
    /// Backspace at the start: merge into the previous block.
    MergeBack,
    /// Not handled; the caller lets the browser act (IME composition) or blocks it.
    Ignore,
}

fn edit(block: &str, pos: usize, delete: usize, insert: &str) -> SceneOp {
    SceneOp::EditText {
        node: block.into(),
        pos,
        delete,
        insert: insert.into(),
    }
}

fn word_start(chars: &[char], from: usize) -> usize {
    let mut i = from;
    while i > 0 && chars[i - 1].is_whitespace() {
        i -= 1;
    }
    while i > 0 && !chars[i - 1].is_whitespace() {
        i -= 1;
    }
    i
}

fn word_end(chars: &[char], from: usize) -> usize {
    let mut i = from;
    while i < chars.len() && chars[i].is_whitespace() {
        i += 1;
    }
    while i < chars.len() && !chars[i].is_whitespace() {
        i += 1;
    }
    i
}

/// Maps a `beforeinput` (`input_type`, `data`) on `block` with selection `sel` (scalars) to an
/// action. `flowing` is true on `doc` pages (Enter splits) and false in free boxes (Enter is a
/// line break).
pub fn input_action(
    input_type: &str,
    data: Option<&str>,
    block: &str,
    spans: &[Span],
    sel: (usize, usize),
    flowing: bool,
) -> InputAction {
    let len = spans_len(spans);
    let (start, end) = (sel.0.min(sel.1).min(len), sel.0.max(sel.1).min(len));
    let replace = |text: &str| {
        InputAction::Ops(
            vec![edit(block, start, end - start, text)],
            start + text.chars().count(),
        )
    };
    match input_type {
        "insertText" | "insertReplacementText" | "insertFromDrop" | "insertFromPaste" => {
            let text = data.unwrap_or_default();
            // Flowing blocks are single paragraphs: pasted newlines become spaces.
            let text = if flowing {
                text.replace(['\r', '\n'], " ")
            } else {
                text.replace('\r', "")
            };
            if text.is_empty() && start == end {
                InputAction::Ignore
            } else {
                replace(&text)
            }
        }
        "insertParagraph" if flowing => {
            if start == end {
                InputAction::Split(start)
            } else {
                replace("")
            }
        }
        "insertParagraph" | "insertLineBreak" => replace("\n"),
        "deleteContentBackward"
        | "deleteWordBackward"
        | "deleteSoftLineBackward"
        | "deleteHardLineBackward" => {
            if start != end {
                return replace("");
            }
            if start == 0 {
                return if flowing {
                    InputAction::MergeBack
                } else {
                    InputAction::Ignore
                };
            }
            let chars: Vec<char> = text_of(spans).chars().collect();
            let from = match input_type {
                "deleteContentBackward" => start - 1,
                "deleteWordBackward" => word_start(&chars, start),
                _ => 0,
            };
            InputAction::Ops(vec![edit(block, from, start - from, "")], from)
        }
        "deleteContentForward"
        | "deleteWordForward"
        | "deleteSoftLineForward"
        | "deleteHardLineForward" => {
            if start != end {
                return replace("");
            }
            if start == len {
                return InputAction::Ignore;
            }
            let chars: Vec<char> = text_of(spans).chars().collect();
            let to = match input_type {
                "deleteContentForward" => start + 1,
                "deleteWordForward" => word_end(&chars, start),
                _ => len,
            };
            InputAction::Ops(vec![edit(block, start, to - start, "")], start)
        }
        "deleteByCut" | "deleteByDrag" => replace(""),
        "formatBold" => InputAction::Ops(
            toggle_mark_ops(block, spans, start, end, "bold", json!(true)),
            end,
        ),
        "formatItalic" => InputAction::Ops(
            toggle_mark_ops(block, spans, start, end, "italic", json!(true)),
            end,
        ),
        "formatUnderline" => InputAction::Ops(
            toggle_mark_ops(block, spans, start, end, "underline", json!(true)),
            end,
        ),
        "formatStrikeThrough" => InputAction::Ops(
            toggle_mark_ops(block, spans, start, end, "strike", json!(true)),
            end,
        ),
        _ => InputAction::Ignore,
    }
}

/// Applies batched ops to a block's local spans (ops on other nodes are skipped).
pub fn apply_local(spans: &[Span], block: &str, ops: &[SceneOp]) -> Vec<Span> {
    let mut s = spans.to_vec();
    for op in ops {
        match op {
            SceneOp::EditText {
                node,
                pos,
                delete,
                insert,
            } if node == block => s = apply_edit(&s, *pos, *delete, insert),
            SceneOp::Mark {
                node,
                start,
                end,
                key,
                value,
            } if node == block => s = apply_mark(&s, *start, *end, key, value),
            _ => {}
        }
    }
    s
}

/// The single edit turning `old` into `new` (common prefix and suffix, in scalars); used after
/// IME composition, which the browser applies itself.
pub fn diff_edit(old: &str, new: &str) -> Option<(usize, usize, String)> {
    if old == new {
        return None;
    }
    let (a, b): (Vec<char>, Vec<char>) = (old.chars().collect(), new.chars().collect());
    let pre = a.iter().zip(&b).take_while(|(x, y)| x == y).count();
    let max_suf = a.len().min(b.len()) - pre;
    let suf = a
        .iter()
        .rev()
        .zip(b.iter().rev())
        .take(max_suf)
        .take_while(|(x, y)| x == y)
        .count();
    Some((
        pre,
        a.len() - pre - suf,
        b[pre..b.len() - suf].iter().collect(),
    ))
}

/// Where a block's unsent ops start from: its notebook, and its text before the first of them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Base {
    pub notebook: String,
    pub text: String,
}

/// The text ops of one POST. They are positional and the server has no idempotency key, so the
/// bases are kept to tell whether a POST that got no answer was written (see [`landed`]).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Outgoing {
    pub ops: Vec<SceneOp>,
    pub bases: BTreeMap<String, Base>,
}

impl Outgoing {
    pub fn blocks(&self) -> HashSet<String> {
        self.ops
            .iter()
            .filter_map(op_block)
            .map(str::to_owned)
            .collect()
    }

    /// `block`'s text once these ops are applied to its base.
    fn text_after(&self, block: &str, base: &Base) -> String {
        text_of(&apply_local(&plain(&base.text), block, &self.ops))
    }
}

fn plain(text: &str) -> Vec<Span> {
    if text.is_empty() {
        Vec::new()
    } else {
        vec![Span::plain(text)]
    }
}

/// Whether a POST with no usable answer was written.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Landed {
    Yes,
    /// Not written, or resending changes nothing (marks only).
    No,
    /// Someone else changed the same text meanwhile.
    Unclear,
}

/// Compares the server's block `texts` with those before and after `out`. A batch is atomic, so
/// one block decides for all. Where a peer changed the text too, the edit still counts as written
/// when it is there in its context.
pub fn landed(out: &Outgoing, texts: &HashMap<String, String>) -> Landed {
    let mut verdict = Landed::No;
    for (block, base) in &out.bases {
        let after = out.text_after(block, base);
        if after == base.text {
            continue;
        }
        match texts.get(block) {
            Some(t) if *t == after => return Landed::Yes,
            Some(t) if *t == base.text => return Landed::No,
            Some(t) if edit_shows(&base.text, &after, t) => return Landed::Yes,
            _ => verdict = Landed::Unclear,
        }
    }
    verdict
}

/// Whether `text` holds the edit turning `base` into `after`: the new characters with up to 8 of
/// the old ones around them, or beside them on one side, more often than `base` does. Matches
/// under 4 characters prove nothing.
fn edit_shows(base: &str, after: &str, text: &str) -> bool {
    const AROUND: usize = 8;
    const MIN: usize = 4;
    let Some((pos, _, insert)) = diff_edit(base, after) else {
        return false;
    };
    let chars: Vec<char> = after.chars().collect();
    let end = pos + insert.chars().count();
    let left = pos.saturating_sub(AROUND);
    let right = (end + AROUND).min(chars.len());
    let shows = |from: usize, to: usize| {
        let part: String = chars[from..to].iter().collect();
        to - from >= MIN && text.matches(&part).count() > base.matches(&part).count()
    };
    shows(left, right)
        || (pos - left >= MIN && shows(left, end))
        || (right - end >= MIN && shows(pos, right))
}

/// `out` and the ops `queued` after it, for the server's `texts`. Ops on blocks no one else changed
/// stay as they are; on the others the typing is placed as [`replay_plan`] does. For a notebook no
/// longer open; blocks the server lost are left out.
pub fn rebase(out: &Outgoing, queued: &[SceneOp], texts: &HashMap<String, String>) -> Outgoing {
    let mut new = Outgoing::default();
    for (block, base) in &out.bases {
        if let Some(text) = texts.get(block) {
            let (notebook, text) = (base.notebook.clone(), text.clone());
            new.bases.insert(block.clone(), Base { notebook, text });
        }
    }
    let same = |op: &&SceneOp| {
        op_block(op).is_some_and(|b| {
            out.bases
                .get(b)
                .is_some_and(|o| new.bases.get(b) == Some(o))
        })
    };
    let (mut kept, moved): (Vec<SceneOp>, Vec<SceneOp>) =
        out.ops.iter().cloned().partition(|op| same(&op));
    let (kept_queued, moved_queued): (Vec<SceneOp>, Vec<SceneOp>) =
        queued.iter().cloned().partition(|op| same(&op));
    kept.extend(kept_queued);
    let plan = replay_plan(&moved, &moved_queued);
    new.ops = kept;
    for (block, at, insert) in plan {
        if let Some(base) = new.bases.get(&block) {
            let at = at.min(base.text.chars().count());
            new.ops.push(edit(&block, at, 0, &insert));
        }
    }
    let used = new.blocks();
    new.bases.retain(|b, _| used.contains(b));
    new
}

/// Every block's text on `pages`.
pub fn block_texts(pages: &[Page]) -> HashMap<String, String> {
    pages
        .iter()
        .flat_map(|p| &p.blocks)
        .map(|b| (b.id.clone(), text_of(&b.spans)))
        .collect()
}

/// A block's server `spans` with its unsent ops applied again, for a notebook reopened before
/// they were saved. `None` when there are none, or when the server's text is not their base.
pub fn with_unsent(
    spans: &[Span],
    block: &str,
    sending: Option<&Outgoing>,
    batch: &Batch,
) -> Option<Vec<Span>> {
    let mut out: Option<Vec<Span>> = None;
    let sent = sending.map(|o| (&o.bases, &o.ops));
    for (bases, ops) in sent.into_iter().chain([(&batch.bases, &batch.ops)]) {
        let now = out.as_deref().unwrap_or(spans);
        if bases.get(block).is_some_and(|b| b.text == text_of(now)) {
            out = Some(apply_local(now, block, ops));
        }
    }
    out
}

/// Inserted text per POST, well inside the server's 2 MiB body limit.
const MAX_SEND_BYTES: usize = 1024 * 1024;

/// Text ops waiting for the next flush (#283: batched about every [`BATCH_MS`]).
#[derive(Debug, Default)]
pub struct Batch {
    ops: Vec<SceneOp>,
    blocks: HashSet<String>,
    bases: BTreeMap<String, Base>,
}

impl Batch {
    /// Notes `block`'s text before an op is pushed on it; only the first call per batch counts.
    pub fn base(&mut self, block: &str, notebook: &str, text: impl FnOnce() -> String) {
        if !self.bases.contains_key(block) {
            self.bases.insert(
                block.to_owned(),
                Base {
                    notebook: notebook.to_owned(),
                    text: text(),
                },
            );
        }
    }

    pub fn push(&mut self, ops: Vec<SceneOp>) {
        for op in ops {
            if let SceneOp::EditText { node, .. } | SceneOp::Mark { node, .. } = &op {
                self.blocks.insert(node.clone());
            }
            self.ops.push(op);
        }
    }

    pub fn is_empty(&self) -> bool {
        self.ops.is_empty()
    }

    pub fn pending(&self) -> &HashSet<String> {
        &self.blocks
    }

    /// The next POST. Usually everything; a batch grown past the server's limits (typing kept
    /// while it could not be reached) leaves the rest here for the POST after it, and so does one
    /// that goes on in another notebook: a conflict in one must not touch the other's edits.
    pub fn take(&mut self) -> Outgoing {
        let notebook = |op: &SceneOp| {
            let base = op_block(op).and_then(|b| self.bases.get(b));
            base.map(|b| b.notebook.as_str())
        };
        let first_notebook = self.ops.first().and_then(notebook);
        let mut bytes = 0;
        let fits = |op: &&SceneOp| {
            let first = bytes == 0;
            if let SceneOp::EditText { insert, .. } = op {
                bytes += insert.len();
            }
            first || bytes <= MAX_SEND_BYTES
        };
        let n = self
            .ops
            .iter()
            .take(MAX_OPS_PER_CALL)
            .take_while(|op| notebook(op) == first_notebook)
            .take_while(fits)
            .count();
        let rest = self.ops.split_off(n);
        let mut out = Outgoing {
            ops: std::mem::take(&mut self.ops),
            bases: std::mem::take(&mut self.bases),
        };
        self.blocks.clear();
        self.push(rest);
        for block in &self.blocks {
            if let Some(b) = out.bases.get(block) {
                let text = out.text_after(block, b);
                let notebook = b.notebook.clone();
                self.bases.insert(block.clone(), Base { notebook, text });
            }
        }
        let sent = out.blocks();
        out.bases.retain(|b, _| sent.contains(b));
        out
    }

    /// Removes only the text and mark ops on `blocks` (#298 replay); ops on other blocks stay.
    pub fn take_blocks(&mut self, blocks: &HashSet<String>) -> Vec<SceneOp> {
        let (taken, kept): (Vec<_>, Vec<_>) = std::mem::take(&mut self.ops)
            .into_iter()
            .partition(|op| op_block(op).is_some_and(|b| blocks.contains(b)));
        self.blocks.clear();
        self.bases.retain(|b, _| !blocks.contains(b));
        self.push(kept);
        taken
    }
}

/// The block a text or mark op edits.
pub fn op_block(op: &SceneOp) -> Option<&str> {
    match op {
        SceneOp::EditText { node, .. } | SceneOp::Mark { node, .. } => Some(node),
        _ => None,
    }
}

/// What to re-insert after a refused batch (#298): per block touched by an insert, `at` is the
/// smallest `pos` among the refused inserts (the smallest queued one when only queued ops touch
/// it) and `text` is the refused inserts then the queued ones, each op once. Marks and deletes
/// are dropped, empty texts omitted. `at` is unclamped: the caller clamps it to the server text.
pub fn replay_plan(refused: &[SceneOp], queued: &[SceneOp]) -> Vec<(String, usize, String)> {
    let mut order: Vec<String> = Vec::new();
    let mut plan: std::collections::HashMap<String, (Option<usize>, Option<usize>, String)> =
        std::collections::HashMap::new();
    for (is_refused, ops) in [(true, refused), (false, queued)] {
        for op in ops {
            let SceneOp::EditText {
                node, pos, insert, ..
            } = op
            else {
                continue;
            };
            if insert.is_empty() {
                continue;
            }
            let e = plan.entry(node.clone()).or_insert_with(|| {
                order.push(node.clone());
                (None, None, String::new())
            });
            let slot = if is_refused { &mut e.0 } else { &mut e.1 };
            *slot = Some(slot.map_or(*pos, |p| p.min(*pos)));
            e.2.push_str(insert);
        }
    }
    order
        .into_iter()
        .filter_map(|b| {
            let (r, q, text) = plan.remove(&b)?;
            Some((b, r.or(q)?, text))
        })
        .collect()
}

/// Whether a finished fetch may fold typing into the replay and clear `force` for the replaying
/// blocks: only a fetch that started after the refusal (`gen > replay_after`), for the notebook
/// that is still open. An earlier fetch could carry text from before the refusal.
pub fn replay_fetch_applies(gen: u64, replay_after: u64, current: Option<&str>, nb: &str) -> bool {
    gen > replay_after && current == Some(nb)
}

/// A structural op (split, merge) waiting on a flush is sent only when that flush was accepted:
/// after a refused one its positions were built from text the server never had.
pub fn structural_after_flush(flushed_ok: bool, ops: Vec<SceneOp>) -> Option<Vec<SceneOp>> {
    flushed_ok.then_some(ops)
}

/// What a `changed` hint does, in order: pending edits are sent before the refetch so their
/// positions still match the server's text.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HintStep {
    Flush,
    Refetch,
}

pub fn on_changed_hint(batch: &Batch) -> Vec<HintStep> {
    if batch.is_empty() {
        vec![HintStep::Refetch]
    } else {
        vec![HintStep::Flush, HintStep::Refetch]
    }
}

/// Blocks a refetch may re-render: never the focused one or one with unsent ops (they are
/// reconciled after the flush).
pub fn blocks_to_rerender<'a>(
    focused: Option<&str>,
    pending: &HashSet<String>,
    changed: impl IntoIterator<Item = &'a str>,
) -> Vec<String> {
    changed
        .into_iter()
        .filter(|id| Some(*id) != focused && !pending.contains(*id))
        .map(str::to_owned)
        .collect()
}

fn escape(s: &str) -> String {
    let mut o = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '&' => o.push_str("&amp;"),
            '<' => o.push_str("&lt;"),
            '>' => o.push_str("&gt;"),
            '"' => o.push_str("&quot;"),
            '\'' => o.push_str("&#39;"),
            _ => o.push(c),
        }
    }
    o
}

/// The address of a link mark, if it is a web or mail one: the only kinds that stay links.
pub(crate) fn web_href(v: &Value) -> Option<&str> {
    let s = v.as_str()?.trim();
    let lower = s.to_ascii_lowercase();
    (lower.starts_with("https://") || lower.starts_with("http://") || lower.starts_with("mailto:"))
        .then_some(s)
}

/// Only web and mail links become `href`s.
fn safe_href(v: &Value) -> Option<String> {
    web_href(v).map(escape)
}

/// `[[wikilink:…]]` / `[[cite:…]]` tokens of one span's text drawn as chips. The chip keeps the
/// raw token as its text, so DOM text offsets stay equal to the block's text.
fn chips(text: &str) -> String {
    let mut out = String::new();
    let mut last = 0;
    for l in cboard_core::scene::parse_links(text) {
        out.push_str(&escape(&text[last..l.start]));
        out.push_str(&format!(
            "<span class=\"chip {}\" data-target=\"{}\">{}</span>",
            l.kind.as_str(),
            escape(&l.target),
            escape(&text[l.start..l.end])
        ));
        last = l.end;
    }
    out.push_str(&escape(&text[last..]));
    out
}

/// The block's HTML: one element per mark around each span, link tokens as chips. A trailing
/// `<br>` keeps an empty or newline-ended block one line tall.
pub fn render_html(spans: &[Span]) -> String {
    let mut html = String::new();
    for s in spans {
        let mut open = String::new();
        let mut close = Vec::new();
        let m = &s.marks;
        let mut wrap = |o: String, c: &'static str| {
            open.push_str(&o);
            close.push(c);
        };
        if m.contains_key("bold") {
            wrap("<strong>".into(), "</strong>");
        }
        if m.contains_key("italic") {
            wrap("<em>".into(), "</em>");
        }
        if m.contains_key("underline") {
            wrap("<u>".into(), "</u>");
        }
        if m.contains_key("strike") {
            wrap("<s>".into(), "</s>");
        }
        if m.contains_key("code") {
            wrap("<code>".into(), "</code>");
        }
        if let Some(href) = m.get("link").and_then(safe_href) {
            wrap(
                format!("<a href=\"{href}\" target=\"_blank\" rel=\"noopener noreferrer\">"),
                "</a>",
            );
        }
        if let Some(id) = m.get("cite").and_then(Value::as_str) {
            wrap(
                format!("<span class=\"chip cite\" data-target=\"{}\">", escape(id)),
                "</span>",
            );
        }
        html.push_str(&open);
        html.push_str(&chips(&s.text));
        for c in close.into_iter().rev() {
            html.push_str(c);
        }
    }
    if spans.is_empty() || text_of(spans).ends_with('\n') {
        html.push_str("<br>");
    }
    html
}

/// Whether the two characters before `caret` are `[[` (opens the link picker).
pub fn picker_trigger(text: &str, caret: usize) -> bool {
    let chars: Vec<char> = text.chars().collect();
    caret >= 2 && caret <= chars.len() && chars[caret - 2] == '[' && chars[caret - 1] == '['
}

/// Replaces the `[[` before `caret` with a `[[wikilink:<id>]]` or `[[cite:<id>]]` token; returns the
/// ops and the caret after the token.
pub fn insert_link_ops(
    block: &str,
    caret: usize,
    cite: bool,
    target: &str,
) -> (Vec<SceneOp>, usize) {
    let token = format!("[[{}:{target}]]", if cite { "cite" } else { "wikilink" });
    let at = caret.saturating_sub(2);
    let n = token.chars().count();
    (vec![edit(block, at, caret - at, &token)], at + n)
}

/// Picker query URL on the existing graph read route (no new route, #283).
pub fn picker_url(project: &str, q: &str) -> String {
    let enc: String = q
        .bytes()
        .map(|b| match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                (b as char).to_string()
            }
            _ => format!("%{b:02X}"),
        })
        .collect();
    format!("/v1/graph/projects/{project}/query?text={enc}&limit=8")
}

/// Picker rows from a graph query reply: (id, title, type).
pub fn picker_rows(reply: &Value) -> Vec<(String, String, String)> {
    reply["data"]["nodes"]
        .as_array()
        .or_else(|| reply["nodes"].as_array())
        .into_iter()
        .flatten()
        .filter_map(|n| {
            Some((
                n["id"].as_str()?.to_owned(),
                n["title"].as_str().unwrap_or("").to_owned(),
                n["type"].as_str().unwrap_or("").to_owned(),
            ))
        })
        .collect()
}

/// Split and merge, re-exported for the browser side with the page context it knows. The new
/// block goes right after `b` by its real child index, which hidden or non-text siblings
/// (ink strokes) can make differ from its index among the page's blocks.
pub fn split_ops(page: &str, b: &Block, at: usize) -> Vec<SceneOp> {
    let mut ops = split_block_ops(&b.id, page, b.pos, Some(b.kind), &b.spans, at, "split");
    // The core builder copies only `meta.block`: a numbered or task item continues as one (unticked).
    if b.kind == RichBlockKind::List && b.list != ListStyle::Bullet {
        ops.push(SceneOp::SetMeta {
            node: "$split".into(),
            key: "list".into(),
            value: json!(b.list.as_str()),
        });
    }
    // Enter keeps the alignment, indent, font and size (not the divider: it has no text to split).
    let look = b.look;
    let carried = [
        (look.align != Align::Left).then(|| ("align", json!(look.align.as_str()))),
        (look.indent > 0).then(|| ("indent", json!(look.indent))),
        (look.font != DocFont::Sans).then(|| ("font", json!(look.font.as_str()))),
        look.size.map(|s| ("size", json!(s))),
    ];
    for (key, value) in carried.into_iter().flatten() {
        ops.push(SceneOp::SetMeta {
            node: "$split".into(),
            key: key.into(),
            value,
        });
    }
    ops
}

pub fn merge_ops(prev: &Block, cur: &Block) -> Vec<SceneOp> {
    merge_block_ops(&prev.id, &prev.spans, &cur.id, &cur.spans)
}

/// How long a notebook-list reload waits for more requests before it reads (#332).
pub const LIST_DEBOUNCE_MS: i32 = 150;

/// Coalesces notebook-list reloads. A request arms one [`LIST_DEBOUNCE_MS`] timer that later
/// requests join, so a write's `changed` push and the writer's own request become one read; one
/// read runs at a time, and a request during it re-reads once after it.
#[derive(Debug, Default)]
pub struct ListGate {
    waiting: bool,
    in_flight: bool,
    again: bool,
}

impl ListGate {
    /// A reload was asked: whether the caller arms the timer (otherwise one is already due).
    pub fn request(&mut self) -> bool {
        if self.waiting {
            return false;
        }
        if self.in_flight {
            self.again = true;
            return false;
        }
        self.waiting = true;
        true
    }

    /// The timer fired: the read starts.
    pub fn fire(&mut self) {
        self.waiting = false;
        self.in_flight = true;
    }

    /// The read ended (any outcome): whether the caller arms the timer for a request made meanwhile.
    pub fn done(&mut self) -> bool {
        self.in_flight = false;
        self.waiting = std::mem::take(&mut self.again);
        self.waiting
    }
}

/// One line break or join in flight at a time (#298 P1). Holding Enter or Backspace fires
/// `Split`/`MergeBack` faster than a round trip; each one built from the pre-op block made
/// concurrent ops on the same block, refused with `INVALID_RANGE` (splits) or `NODE_NOT_FOUND`
/// (a second join deleting the deleted block). While `busy`, every editor input is dropped. An
/// op stays busy until its POST and the refetch after it have both finished, so the next one is
/// built from the server's text. Each split has a `ticket`: only the current split's settle,
/// or its watchdog, ends `busy`. The `epoch` only silences focus and status of earlier splits.
#[derive(Debug, Default)]
pub struct SplitGate {
    busy: bool,
    ticket: u64,
    epoch: u64,
}

impl SplitGate {
    pub fn busy(&self) -> bool {
        self.busy
    }

    /// Starts a split when idle: its `(ticket, epoch)`. `None` while one is in flight.
    pub fn begin(&mut self) -> Option<(u64, u64)> {
        if self.busy {
            return None;
        }
        self.busy = true;
        self.ticket += 1;
        Some((self.ticket, self.epoch))
    }

    /// Split `ticket` finished (POST and refetch, any outcome). Returns whether it was current.
    pub fn settle(&mut self, ticket: u64) -> bool {
        let current = self.busy && ticket == self.ticket;
        if current {
            self.busy = false;
        }
        current
    }

    /// Focus and status of splits begun before now are dropped; a running split stays busy
    /// (a replay start, an IME composition).
    pub fn bump(&mut self) {
        self.epoch += 1;
    }

    /// Idle now and earlier splits silenced (a notebook switch).
    pub fn reset(&mut self) {
        self.busy = false;
        self.epoch += 1;
    }

    /// Split `ticket`'s watchdog fired: resets only when that split is still the busy one.
    pub fn expire(&mut self, ticket: u64) -> bool {
        let stuck = self.busy && ticket == self.ticket;
        if stuck {
            self.reset();
        }
        stuck
    }

    /// Whether replies of a split begun at `epoch` may still focus and report.
    pub fn live(&self, epoch: u64) -> bool {
        epoch == self.epoch
    }
}

/// The tool a notebook opens with, from its first page (#298/#300 UX split): a typed document
/// (`doc`) opens in Text; a handwritten notebook (`blank`/`ruled`/`grid`) opens in Pen so a tap
/// inks. `Some(true)` is Pen, `Some(false)` Text; `None` until ink is allowed (retry later).
pub fn default_pen(first: PageTemplate, ink_allowed: bool) -> Option<bool> {
    match (first, ink_allowed) {
        (PageTemplate::Doc, _) => Some(false),
        (_, true) => Some(true),
        (_, false) => None,
    }
}

/// The class of the scroll area: the tool, and `ink-hidden` only on a Document (the margin-ink
/// toggle exists there alone, so a Notebook's ink never inherits a hidden state).
pub fn pages_class(tool: &str, margin_hidden: bool, filter: NotesFilter) -> String {
    let hidden = margin_hidden && filter == NotesFilter::Documents;
    format!(
        "pages tool-{tool}{}",
        if hidden { " ink-hidden" } else { "" }
    )
}

/// Page templates the "+ Page" control offers on each tab (#316): a Document is typed pages only,
/// a Notebook is handwritten pages only (UI-enforced; the scene allows any).
pub fn page_templates(filter: NotesFilter) -> &'static [PageTemplate] {
    match filter {
        NotesFilter::Documents => &[PageTemplate::Doc],
        NotesFilter::Notebooks => &[PageTemplate::Ruled, PageTemplate::Grid, PageTemplate::Blank],
    }
}

/// The ops that make `block` a heading of `level`, or a paragraph again when it already is one
/// of that level (the H1 to H3 buttons toggle). `quote` and `list` toggle the same way.
pub fn block_style_ops(block: &Block, want: BlockStyle) -> Value {
    let same = match want {
        BlockStyle::Heading(l) => block.kind == RichBlockKind::Heading && block.level == l,
        BlockStyle::List => block.kind == RichBlockKind::List,
        BlockStyle::Quote => block.kind == RichBlockKind::Callout,
    };
    let (kind, level) = if same {
        ("paragraph", None)
    } else {
        match want {
            BlockStyle::Heading(l) => ("heading", Some(l)),
            BlockStyle::List => ("list", None),
            BlockStyle::Quote => ("callout", None),
        }
    };
    let set = |key: &str, value: Value| json!({"op": "set_meta", "node": block.id, "key": key, "value": value});
    json!([set("block", json!(kind)), set("level", json!(level))])
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BlockStyle {
    Heading(u8),
    List,
    Quote,
}

/// One heading of a document and the margin-ink strokes that belong to it.
#[derive(Debug, Clone, PartialEq)]
pub struct Heading {
    pub block: String,
    pub level: u8,
    pub title: String,
    pub marks: usize,
}

/// A document's outline and margin-ink counts (#316). A stroke counts under the last heading at
/// or before its anchor block; strokes before the first heading, or without an anchor, are
/// `intro_marks`.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct DocOutline {
    pub headings: Vec<Heading>,
    pub intro_marks: usize,
}

impl DocOutline {
    pub fn total_marks(&self) -> usize {
        self.intro_marks + self.headings.iter().map(|h| h.marks).sum::<usize>()
    }
}

pub fn doc_outline(pages: &[Page]) -> DocOutline {
    let mut out = DocOutline::default();
    // Block id to the index in `headings` of the heading in force there (None before the first).
    let mut in_force: HashMap<&str, Option<usize>> = HashMap::new();
    for page in pages.iter().filter(|p| p.template == PageTemplate::Doc) {
        for b in &page.blocks {
            if b.kind == RichBlockKind::Heading {
                let title = text_of(&b.spans);
                out.headings.push(Heading {
                    block: b.id.clone(),
                    level: b.level,
                    title: if title.trim().is_empty() {
                        "Untitled heading".into()
                    } else {
                        title
                    },
                    marks: 0,
                });
            }
            in_force.insert(&b.id, out.headings.len().checked_sub(1));
        }
    }
    for st in pages
        .iter()
        .filter(|p| p.template == PageTemplate::Doc)
        .flat_map(|p| &p.strokes)
    {
        let at = st
            .anchor
            .as_ref()
            .and_then(|(a, _, _)| in_force.get(a.as_str()).copied().flatten());
        match at {
            Some(i) => out.headings[i].marks += 1,
            None => out.intro_marks += 1,
        }
    }
    out
}

/// The page that shows most of the viewport `[top, top + height)` (the first on a tie).
pub fn current_page(boxes: &[Aabb], top: f64, height: f64) -> Option<usize> {
    let (a, z) = (top, top + height);
    boxes
        .iter()
        .enumerate()
        .map(|(i, b)| (i, (b.max.y.min(z) - b.min.y.max(a)).max(0.0)))
        .filter(|(_, v)| *v > 0.0)
        .fold(None, |best: Option<(usize, f64)>, c| match best {
            Some(b) if b.1 >= c.1 => Some(b),
            _ => Some(c),
        })
        .map(|(i, _)| i)
}

/// Clamps a flowing Document page's display width to the scroll container on narrow viewports,
/// keeping `gutter` px of breathing room on each side while preserving full `page_w` on desktop.
pub fn doc_page_width(page_w: f64, avail_w: f64, gutter: f64) -> f64 {
    if avail_w <= 0.0 || !avail_w.is_finite() {
        return page_w;
    }
    page_w.min((avail_w - 2.0 * gutter).max(240.0))
}

/// Fit-width zoom: the widest page across `avail` px, within the zoom range.
pub fn fit_zoom(avail: f64, widest: f64) -> f64 {
    if avail.is_finite() && widest.is_finite() && avail > 0.0 && widest > 0.0 {
        (avail / widest).clamp(ZOOM_MIN, ZOOM_MAX)
    } else {
        1.0
    }
}

pub const ZOOM_MIN: f64 = 0.25;
pub const ZOOM_MAX: f64 = 3.0;

/// One zoom step in or out (about 10 percentage points, within range).
pub fn step_zoom(z: f64, dir: i32) -> f64 {
    ((z * 10.0).round() / 10.0 + 0.1 * f64::from(dir)).clamp(ZOOM_MIN, ZOOM_MAX)
}

/// Whether `pt` is inside the closed polygon (even-odd rule).
pub fn in_polygon(poly: &[(f64, f64)], pt: (f64, f64)) -> bool {
    let mut inside = false;
    let mut j = poly.len().wrapping_sub(1);
    for i in 0..poly.len() {
        let (a, b) = (poly[i], poly[j]);
        if (a.1 > pt.1) != (b.1 > pt.1) && pt.0 < (b.0 - a.0) * (pt.1 - a.1) / (b.1 - a.1) + a.0 {
            inside = !inside;
        }
        j = i;
    }
    inside
}

/// The strokes (`id`, placed samples) a lasso selects: at least half of a stroke's samples lie
/// inside the polygon. Fewer than 3 polygon points select nothing.
pub fn lasso_hits<'a>(
    poly: &[(f64, f64)],
    strokes: impl IntoIterator<Item = (&'a str, &'a [Sample])>,
) -> Vec<String> {
    if poly.len() < 3 {
        return Vec::new();
    }
    strokes
        .into_iter()
        .filter(|(_, s)| {
            let inside = s.iter().filter(|p| in_polygon(poly, (p.x, p.y))).count();
            !s.is_empty() && inside * 2 >= s.len()
        })
        .map(|(id, _)| id.to_owned())
        .collect()
}

/// Moves saved strokes by `(dx, dy)`: one `set_meta` pair per stroke on its box corner (the
/// samples are relative to it). Anchored strokes keep their anchor offsets, so they are not moved.
pub fn lasso_move_ops(strokes: &[Stroke], ids: &[String], dx: f64, dy: f64) -> Value {
    let mut ops = Vec::new();
    for st in strokes
        .iter()
        .filter(|s| ids.contains(&s.id) && s.anchor.is_none())
    {
        let set = |key: &str, v: f64| json!({"op": "set_meta", "node": st.id, "key": key, "value": r2(v)});
        ops.push(set("x", st.x + dx));
        ops.push(set("y", st.y + dy));
    }
    Value::Array(ops)
}

/// Clicks this close (page px) to a block focus it instead of making a new box.
pub const NEAR_BLOCK_PX: f64 = 24.0;

/// The block a page click at `pt` belongs to: the first of `rects` (`x, y, w, h`, page-relative,
/// in block order) whose edge is at most `max` away (0 inside). Ties go to the earlier block.
pub fn nearest_block(rects: &[(f64, f64, f64, f64)], pt: (f64, f64), max: f64) -> Option<usize> {
    let mut best: Option<(usize, f64)> = None;
    for (i, &(x, y, w, h)) in rects.iter().enumerate() {
        let dx = (x - pt.0).max(pt.0 - (x + w)).max(0.0);
        let dy = (y - pt.1).max(pt.1 - (y + h)).max(0.0);
        let d = dx.hypot(dy);
        if d <= max && best.is_none_or(|(_, b)| d < b) {
            best = Some((i, d));
        }
    }
    best.map(|(i, _)| i)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_image_node_of_a_document_page_is_a_picture_among_its_blocks() {
        let hash = "ab".repeat(32);
        let resp = resp(json!([
            {"id": "nb", "kind": "NotebookDoc", "position": 0, "title": "", "meta": {"format": "document"}},
            {"id": "p", "kind": "SpatialCanvas", "parent": "nb", "position": 0, "title": "", "meta": {"template": "doc"}},
            {"id": "a", "kind": "RichBlock", "parent": "p", "position": 0, "title": "", "meta": {}},
            {"id": "i", "kind": "ImageNode", "parent": "p", "position": 1, "title": "",
             "meta": {"asset": hash.to_uppercase(), "w": 640, "h": 480, "alt": "A cat", "caption": "Tom", "indent": 1}},
            {"id": "bad", "kind": "ImageNode", "parent": "p", "position": 2, "title": "",
             "meta": {"asset": "../../x", "w": 1e300, "h": -4, "alt": 7}},
            {"id": "b", "kind": "RichBlock", "parent": "p", "position": 3, "title": "", "meta": {}},
            {"id": "c", "kind": "SpatialCanvas", "parent": "nb", "position": 1, "title": "", "meta": {"template": "ruled"}},
            {"id": "j", "kind": "ImageNode", "parent": "c", "position": 0, "title": "", "meta": {"asset": hash}},
        ]));
        let pages = pages_of(&resp, "nb");
        let ids: Vec<&str> = pages[0].blocks.iter().map(|b| b.id.as_str()).collect();
        assert_eq!(ids, ["a", "i", "bad", "b"]);
        let picture = pages[0].blocks[1].picture.as_deref().unwrap();
        assert_eq!(
            (
                picture.asset.as_deref(),
                picture.size,
                picture.alt.as_str(),
                picture.caption.as_str()
            ),
            (Some(hash.as_str()), Some((640, 480)), "A cat", "Tom")
        );
        assert_eq!(pages[0].blocks[1].look.indent, 1);
        assert!(pages[0].blocks[1].spans.is_empty());
        assert_eq!(
            pages[0].blocks[2].picture.as_deref(),
            Some(&Picture::default())
        );
        assert!(pages[0].blocks[0].picture.is_none());
        // Canvas pages keep to their boxes.
        assert!(pages[1].blocks.is_empty());
    }

    #[test]
    fn a_block_without_look_meta_reads_as_the_default_and_bad_values_are_ignored() {
        assert_eq!(
            BlockLook::from_meta(&json!({"block": "paragraph"})),
            BlockLook::default()
        );
        let look = BlockLook::from_meta(
            &json!({"align": "center", "indent": 3, "font": "serif", "size": 20, "divider": true}),
        );
        assert_eq!(
            look,
            BlockLook {
                align: Align::Center,
                indent: 3,
                font: DocFont::Serif,
                size: Some(20),
                divider: true,
            }
        );
        let odd = BlockLook::from_meta(
            &json!({"align": "diagonal", "indent": 99, "font": "comic", "size": 400, "divider": "yes"}),
        );
        assert_eq!(odd.align, Align::Left);
        assert_eq!(odd.indent, MAX_INDENT);
        assert_eq!(odd.font, DocFont::Sans);
        assert_eq!(odd.size, None);
        assert!(!odd.divider);
        for a in Align::ALL {
            assert_eq!(Align::parse(a.as_str()), a);
        }
        for f in DocFont::ALL {
            assert_eq!(DocFont::parse(f.as_str()), f);
        }
    }

    #[test]
    fn enter_keeps_the_alignment_indent_font_and_size_of_the_block() {
        let mut b = blk("4@1", RichBlockKind::List, 1, "abc");
        b.look = BlockLook {
            align: Align::Right,
            indent: 2,
            font: DocFont::Mono,
            size: Some(18),
            divider: false,
        };
        let ops = split_ops("2@1", &b, 1);
        let set: Vec<(&str, &Value)> = ops
            .iter()
            .filter_map(|op| match op {
                SceneOp::SetMeta { node, key, value } if node == "$split" => {
                    Some((key.as_str(), value))
                }
                _ => None,
            })
            .collect();
        assert_eq!(
            set,
            [
                ("align", &json!("right")),
                ("indent", &json!(2)),
                ("font", &json!("mono")),
                ("size", &json!(18)),
            ]
        );
        // A default block adds nothing.
        let plain = blk("5@1", RichBlockKind::Paragraph, 1, "abc");
        assert!(!split_ops("2@1", &plain, 1)
            .iter()
            .any(|op| matches!(op, SceneOp::SetMeta { .. })));
    }

    fn mark(key: &str, value: Value) -> serde_json::Map<String, Value> {
        let mut m = serde_json::Map::new();
        m.insert(key.into(), value);
        m
    }

    fn bold(t: &str) -> Span {
        Span {
            text: t.into(),
            marks: mark("bold", json!(true)),
        }
    }

    fn resp(nodes: Value) -> SceneResponse {
        serde_json::from_value(json!({"nodes": nodes, "truncated": false, "canvases": []})).unwrap()
    }

    #[test]
    fn notebooks_pages_and_blocks_from_rows_hiding_journal_and_legacy() {
        let r = resp(json!([
            {"id": "1@1", "kind": "NotebookDoc", "parent": null, "position": 0, "title": "N", "meta": {"title": "N"}},
            {"id": "9@1", "kind": "JournalDay", "parent": null, "position": 1, "title": "2026-01-01", "meta": {}},
            {"id": "8@1", "kind": "SpatialCanvas", "parent": null, "position": 2, "title": "Old", "meta": {"legacy_id": "board:x"}},
            {"id": "3@1", "kind": "SpatialCanvas", "parent": "1@1", "position": 1, "title": "", "meta": {"template": "ruled"}},
            {"id": "2@1", "kind": "SpatialCanvas", "parent": "1@1", "position": 0, "title": "", "meta": {"template": "doc", "w": 816, "h": 1200}},
            {"id": "4@1", "kind": "RichBlock", "parent": "2@1", "position": 0, "title": "", "text": "Hi",
             "meta": {"block": "heading"}, "richtext": [{"insert": "Hi", "attributes": {"bold": true}}]},
            {"id": "5@1", "kind": "RichBlock", "parent": "3@1", "position": 1, "title": "", "text": "box",
             "meta": {"x": 10, "y": 20, "w": 300}},
            {"id": "6@1", "kind": "InkStroke", "parent": "3@1", "position": 0, "title": "", "meta": {}},
            {"id": "7@1", "kind": "SpatialCanvas", "parent": "1@1", "position": 2, "title": "", "meta": {"template": "grid", "w": 1e12, "h": -5}}
        ]));
        assert_eq!(
            notebooks(&r),
            [Notebook {
                id: "1@1".into(),
                title: "N".into(),
                document: true,
            }]
        );
        let pages = pages_of(&r, "1@1");
        assert_eq!(pages.len(), 3);
        assert_eq!(
            (pages[2].w, pages[2].h),
            (PAGE_MAX, PAGE_DEFAULT_H),
            "huge sizes clamp, invalid ones fall back"
        );
        assert_eq!(
            (pages[0].id.as_str(), pages[0].template, pages[0].h),
            ("2@1", PageTemplate::Doc, 1200.0)
        );
        assert_eq!(
            (pages[1].template, pages[1].w),
            (PageTemplate::Ruled, PAGE_DEFAULT_W)
        );
        assert_eq!(pages[0].blocks[0].kind, RichBlockKind::Heading);
        assert_eq!(pages[0].blocks[0].spans, vec![bold("Hi")]);
        let b = &pages[1].blocks[0];
        assert_eq!((b.x, b.y, b.w), (Some(10.0), Some(20.0), Some(300.0)));
        assert_eq!(
            (pages[1].blocks.len(), b.pos),
            (1, 1),
            "ink is not a block, but the block keeps its child index"
        );
        assert_eq!(
            b.spans,
            vec![Span::plain("box")],
            "plain text without a delta"
        );
    }

    #[test]
    fn ops_builders_match_the_server_schema() {
        for v in [
            create_notebook_ops("N", PageTemplate::Doc),
            create_notebook_ops("N", PageTemplate::Ruled),
            add_page_ops("1@1", PageTemplate::Grid),
            add_block_ops("2@1", Some(3), None),
            add_block_ops("2@1", None, Some((10.4, 20.6))),
        ] {
            let ops: Vec<SceneOp> =
                serde_json::from_value(v.clone()).unwrap_or_else(|e| panic!("{v}: {e}"));
            assert!(!ops.is_empty());
        }
        let v = add_block_ops("2@1", None, Some((10.4, 20.6)));
        assert_eq!(
            v[0]["meta"],
            json!({"block": "paragraph", "x": 10.0, "y": 21.0, "w": BOX_W})
        );
    }

    #[test]
    fn local_edits_follow_loro_mark_expansion() {
        let s = vec![Span::plain("ab"), bold("cd")];
        assert_eq!(
            apply_edit(&s, 4, 0, "e"),
            vec![Span::plain("ab"), bold("cde")],
            "bold extends after"
        );
        assert_eq!(
            apply_edit(&s, 0, 0, "x"),
            vec![Span::plain("xab"), bold("cd")]
        );
        assert_eq!(apply_edit(&s, 1, 2, ""), vec![Span::plain("a"), bold("d")]);
        assert_eq!(
            apply_edit(&s, 99, 5, "z"),
            vec![Span::plain("ab"), bold("cdz")],
            "clamped"
        );
        let linked = vec![Span {
            text: "l".into(),
            marks: mark("link", json!("https://x")),
        }];
        assert_eq!(
            apply_edit(&linked, 1, 0, "m")[1],
            Span::plain("m"),
            "links do not extend"
        );
        let m = apply_mark(&s, 1, 3, "italic", &json!(true));
        assert_eq!(text_of(&m), "abcd");
        assert!(has_mark(&m, 1, 3, "italic") && !has_mark(&m, 0, 3, "italic"));
        assert_eq!(
            apply_mark(&s, 2, 4, "bold", &Value::Null),
            vec![Span::plain("abcd")]
        );
    }

    #[test]
    fn beforeinput_maps_to_ops_split_and_merge() {
        let s = vec![Span::plain("ab"), bold("\u{1F600}d")];
        let ops = |a: InputAction| match a {
            InputAction::Ops(o, c) => (o, c),
            o => panic!("{o:?}"),
        };
        let (o, c) = ops(input_action("insertText", Some("X"), "b", &s, (2, 2), true));
        assert_eq!((o, c), (vec![edit("b", 2, 0, "X")], 3));
        let (o, c) = ops(input_action("insertText", Some("Y"), "b", &s, (3, 1), true));
        assert_eq!(
            (o, c),
            (vec![edit("b", 1, 2, "Y")], 2),
            "a backwards selection is replaced"
        );
        assert_eq!(
            input_action("insertParagraph", None, "b", &s, (2, 2), true),
            InputAction::Split(2)
        );
        assert_eq!(
            ops(input_action(
                "insertParagraph",
                None,
                "b",
                &s,
                (2, 2),
                false
            ))
            .0,
            vec![edit("b", 2, 0, "\n")]
        );
        assert_eq!(
            input_action("deleteContentBackward", None, "b", &s, (0, 0), true),
            InputAction::MergeBack
        );
        assert_eq!(
            input_action("deleteContentBackward", None, "b", &s, (0, 0), false),
            InputAction::Ignore
        );
        assert_eq!(
            ops(input_action(
                "deleteContentBackward",
                None,
                "b",
                &s,
                (3, 3),
                true
            )),
            (vec![edit("b", 2, 1, "")], 2),
            "an emoji is one scalar"
        );
        assert_eq!(
            ops(input_action(
                "deleteContentForward",
                None,
                "b",
                &s,
                (0, 0),
                true
            ))
            .0,
            vec![edit("b", 0, 1, "")]
        );
        assert_eq!(
            input_action("deleteContentForward", None, "b", &s, (4, 4), true),
            InputAction::Ignore
        );
        let words = vec![Span::plain("one two  ")];
        assert_eq!(
            ops(input_action(
                "deleteWordBackward",
                None,
                "b",
                &words,
                (9, 9),
                true
            ))
            .0,
            vec![edit("b", 4, 5, "")]
        );
        assert_eq!(
            ops(input_action(
                "insertFromPaste",
                Some("a\r\nb"),
                "b",
                &s,
                (0, 0),
                true
            ))
            .0,
            vec![edit("b", 0, 0, "a  b")]
        );
        let (o, _) = ops(input_action("formatBold", None, "b", &s, (2, 4), true));
        assert_eq!(
            o,
            vec![SceneOp::Mark {
                node: "b".into(),
                start: 2,
                end: 4,
                key: "bold".into(),
                value: Value::Null
            }],
            "all bold: unbold"
        );
        let (o, _) = ops(input_action("formatBold", None, "b", &s, (0, 4), true));
        assert_eq!(
            o[0],
            SceneOp::Mark {
                node: "b".into(),
                start: 0,
                end: 4,
                key: "bold".into(),
                value: json!(true)
            }
        );
        assert_eq!(
            input_action("insertCompositionText", Some("k"), "b", &s, (0, 0), true),
            InputAction::Ignore
        );
        let after = apply_local(&s, "b", &[edit("b", 2, 0, "X"), edit("other", 0, 0, "Z")]);
        assert_eq!(text_of(&after), "abX\u{1F600}d");
    }

    #[test]
    fn composition_diff_finds_the_single_edit() {
        assert_eq!(diff_edit("abc", "abc"), None);
        assert_eq!(diff_edit("abc", "abXc"), Some((2, 0, "X".into())));
        assert_eq!(diff_edit("aaa", "aa"), Some((2, 1, String::new())));
        assert_eq!(diff_edit("ka", "\u{304B}"), Some((0, 2, "\u{304B}".into())));
    }

    #[test]
    fn batch_and_hint_order() {
        let mut b = Batch::default();
        assert_eq!(on_changed_hint(&b), [HintStep::Refetch]);
        b.push(vec![edit("1@1", 0, 0, "a"), edit("1@1", 1, 0, "b")]);
        assert_eq!(
            on_changed_hint(&b),
            [HintStep::Flush, HintStep::Refetch],
            "flush precedes the refetch"
        );
        assert!(b.pending().contains("1@1"));
        let sent = b.take().ops;
        assert_eq!(sent.len(), 2);
        assert!(b.is_empty() && b.pending().is_empty());
        assert_eq!(replay_plan(&sent, &[]), [("1@1".into(), 0, "ab".into())]);
    }

    #[test]
    fn rerender_skips_focused_and_pending_blocks() {
        let pending: HashSet<String> = ["p".to_owned()].into();
        let changed = ["f", "p", "x", "y"];
        assert_eq!(
            blocks_to_rerender(Some("f"), &pending, changed),
            ["x", "y"],
            "focused and pending kept"
        );
        assert_eq!(
            blocks_to_rerender(Some("f"), &HashSet::new(), changed),
            ["p", "x", "y"],
            "freed after the flush"
        );
        assert_eq!(blocks_to_rerender(None, &pending, ["f", "p"]), ["f"]);
    }

    #[test]
    fn html_escapes_marks_links_and_chips() {
        let spans = vec![
            Span::plain("<b>&\"'"),
            bold("B"),
            Span {
                text: "go".into(),
                marks: mark("link", json!("javascript:alert(1)")),
            },
            Span {
                text: "w".into(),
                marks: mark("link", json!("https://e.x/?a=1&b=2")),
            },
            Span::plain(" [[wikilink:n-1]] x"),
        ];
        let h = render_html(&spans);
        assert!(
            h.starts_with("&lt;b&gt;&amp;&quot;&#39;<strong>B</strong>go"),
            "{h}"
        );
        assert!(!h.contains("javascript"), "unsafe hrefs are dropped");
        assert!(h.contains("<a href=\"https://e.x/?a=1&amp;b=2\""));
        assert!(h.contains(
            "<span class=\"chip wikilink\" data-target=\"n-1\">[[wikilink:n-1]]</span> x"
        ));
        assert_eq!(render_html(&[]), "<br>");
        assert!(render_html(&[Span::plain("a\n")]).ends_with("a\n<br>"));
        let cite = render_html(&[Span {
            text: "c".into(),
            marks: mark("cite", json!("s\"1")),
        }]);
        assert_eq!(
            cite,
            "<span class=\"chip cite\" data-target=\"s&quot;1\">c</span>"
        );
    }

    #[test]
    fn picker_trigger_and_token_insert() {
        assert!(picker_trigger("see [[", 6));
        assert!(!picker_trigger("see [", 5));
        assert!(!picker_trigger("[[x", 3));
        let (ops, caret) = insert_link_ops("b", 6, false, "019a-1");
        assert_eq!(ops, vec![edit("b", 4, 2, "[[wikilink:019a-1]]")]);
        assert_eq!(caret, 4 + 19);
        let (ops, _) = insert_link_ops("b", 2, true, "s1");
        assert_eq!(ops, vec![edit("b", 0, 2, "[[cite:s1]]")]);
        assert_eq!(
            picker_url("p", "a b&c"),
            "/v1/graph/projects/p/query?text=a%20b%26c&limit=8"
        );
        let rows = picker_rows(
            &json!({"nodes": [{"id": "i", "title": "T", "type": "decision"}, {"title": "no id"}]}),
        );
        assert_eq!(rows, [("i".into(), "T".into(), "decision".into())]);
    }

    fn ins(b: &str, pos: usize, t: &str) -> SceneOp {
        SceneOp::EditText {
            node: b.into(),
            pos,
            delete: 0,
            insert: t.into(),
        }
    }

    #[test]
    fn take_blocks_takes_only_ops_on_the_given_blocks() {
        let mut batch = Batch::default();
        batch.push(vec![ins("a", 0, "x"), ins("b", 0, "y"), ins("a", 1, "z")]);
        let taken = batch.take_blocks(&HashSet::from(["a".to_owned()]));
        assert_eq!(taken, vec![ins("a", 0, "x"), ins("a", 1, "z")]);
        assert_eq!(batch.pending(), &HashSet::from(["b".to_owned()]));
        assert_eq!(batch.take().ops, vec![ins("b", 0, "y")]);
    }

    /// A batch typed on blocks of notebook `nb`, and the server's block texts.
    fn typed(blocks: &[(&str, &str)], ops: Vec<SceneOp>) -> Batch {
        let mut batch = Batch::default();
        for (id, text) in blocks {
            batch.base(id, "nb", || (*text).to_owned());
        }
        batch.push(ops);
        batch
    }

    fn texts(blocks: &[(&str, &str)]) -> HashMap<String, String> {
        blocks
            .iter()
            .map(|(id, t)| ((*id).to_owned(), (*t).to_owned()))
            .collect()
    }

    #[test]
    fn an_unanswered_post_is_told_apart_by_the_server_text() {
        let out = typed(
            &[("a", "héllo")],
            vec![ins("a", 5, "!"), edit("a", 0, 1, "J")],
        )
        .take();
        assert_eq!(landed(&out, &texts(&[("a", "Jéllo!")])), Landed::Yes);
        assert_eq!(landed(&out, &texts(&[("a", "héllo")])), Landed::No);
        assert_eq!(landed(&out, &texts(&[("a", "héllo you")])), Landed::Unclear);
        assert_eq!(landed(&out, &texts(&[])), Landed::Unclear, "block deleted");

        // One block of an atomic batch decides, even when a peer changed the other.
        let two = typed(
            &[("a", ""), ("b", "")],
            vec![ins("a", 0, "x"), ins("b", 0, "y")],
        )
        .take();
        assert_eq!(
            landed(&two, &texts(&[("a", "peer"), ("b", "y")])),
            Landed::Yes
        );
        assert_eq!(
            landed(&two, &texts(&[("a", "peer"), ("b", "")])),
            Landed::No
        );

        // Typed and deleted again: sending it twice changes nothing.
        let nil = typed(&[("a", "t")], vec![ins("a", 1, "x"), edit("a", 1, 1, "")]).take();
        assert_eq!(landed(&nil, &texts(&[("a", "other")])), Landed::No);
    }

    #[test]
    fn a_long_batch_goes_out_in_parts_that_keep_their_base() {
        let n = MAX_OPS_PER_CALL + 2;
        let mut batch = typed(&[("a", "")], (0..n).map(|i| ins("a", i, "x")).collect());
        let first = batch.take();
        assert_eq!(first.ops.len(), MAX_OPS_PER_CALL);
        assert_eq!(first.bases["a"].text, "");
        let rest = batch.take();
        assert_eq!(rest.ops.len(), 2);
        assert_eq!(rest.bases["a"].text, "x".repeat(MAX_OPS_PER_CALL));
        assert!(batch.is_empty() && batch.pending().is_empty());

        let big = "x".repeat(MAX_SEND_BYTES);
        let mut batch = typed(&[("a", "")], vec![ins("a", 0, &big), ins("a", 0, "y")]);
        assert_eq!(
            batch.take().ops.len(),
            1,
            "an oversized op still goes, alone"
        );
        assert_eq!(batch.take().ops, vec![ins("a", 0, "y")]);
    }

    #[test]
    fn rebase_keeps_the_typing_on_the_server_text() {
        let blocks = [("a", "hello"), ("gone", "")];
        let out = typed(&blocks, vec![ins("a", 5, " you"), ins("gone", 0, "z")]).take();
        let new = rebase(&out, &[ins("a", 9, "!")], &texts(&[("a", "hi")]));
        assert_eq!(new.ops, vec![ins("a", 2, " you!")]);
        assert_eq!(new.bases["a"].text, "hi");
        assert_eq!(landed(&new, &texts(&[("a", "hi you!")])), Landed::Yes);
    }

    #[test]
    fn a_peer_edit_beside_landed_typing_does_not_hide_it() {
        let out = typed(&[("a", "hello")], vec![ins("a", 5, " you")]).take();
        for t in ["hello you!", "oh, hello you", "hello you and me"] {
            assert_eq!(landed(&out, &texts(&[("a", t)])), Landed::Yes, "{t}");
        }
        for t in ["hello!", "hello, you", "you hello"] {
            assert_eq!(landed(&out, &texts(&[("a", t)])), Landed::Unclear, "{t}");
        }
        // Text that was there before is no evidence, and neither is a match this short.
        let again = typed(&[("a", "ab ab ab ")], vec![ins("a", 9, "ab ")]).take();
        assert_eq!(
            landed(&again, &texts(&[("a", "ab ab ab!")])),
            Landed::Unclear
        );
        let short = typed(&[("a", "")], vec![ins("a", 0, "e")]).take();
        assert_eq!(landed(&short, &texts(&[("a", "yes")])), Landed::Unclear);
    }

    #[test]
    fn a_post_never_mixes_notebooks() {
        let mut batch = Batch::default();
        batch.base("a", "A", || "x".to_owned());
        batch.push(vec![ins("a", 1, "1")]);
        batch.base("b", "B", || "hello".to_owned());
        batch.push(vec![edit("b", 0, 5, "bye")]);
        let (first, second) = (batch.take(), batch.take());
        assert_eq!(first.ops, vec![ins("a", 1, "1")]);
        assert_eq!(second.ops, vec![edit("b", 0, 5, "bye")]);
        assert_eq!(second.bases["b"].text, "hello");
        assert!(batch.is_empty());
    }

    #[test]
    fn rebase_leaves_blocks_no_one_else_changed_alone() {
        let blocks = [("a", "hello"), ("b", "hello")];
        let out = typed(&blocks, vec![edit("a", 0, 5, "bye"), ins("b", 5, "!")]).take();
        let new = rebase(
            &out,
            &[ins("a", 3, "?")],
            &texts(&[("a", "hello"), ("b", "hi")]),
        );
        assert_eq!(
            new.ops,
            vec![edit("a", 0, 5, "bye"), ins("a", 3, "?"), ins("b", 2, "!")]
        );
    }

    #[test]
    fn a_reopened_notebook_shows_its_unsent_typing() {
        let mut batch = typed(&[("a", "hi")], vec![ins("a", 2, " you")]);
        let sending = batch.take();
        batch.base("a", "nb", || "hi you".to_owned());
        batch.push(vec![ins("a", 6, "!")]);
        let show = |server: &str| {
            with_unsent(&plain(server), "a", Some(&sending), &batch).map(|s| text_of(&s))
        };
        assert_eq!(show("hi").as_deref(), Some("hi you!"));
        assert_eq!(
            show("hi you").as_deref(),
            Some("hi you!"),
            "already written"
        );
        assert_eq!(show("peer"), None);
        assert_eq!(with_unsent(&plain("hi"), "b", Some(&sending), &batch), None);
    }

    #[test]
    fn a_saved_stroke_is_recognised_without_its_id() {
        let at = |x: f64| [Sample::new(x, 2.0, 0.5), Sample::new(x + 7.13, 9.0, 0.7)];
        let read = |id: &str, x: f64, hl: bool| {
            let meta = stroke_meta(&at(x), 2.0, "#1e293b", hl, None).expect("meta");
            // As the server returns it.
            let meta: Value = serde_json::from_str(&meta.to_string()).expect("json");
            stroke_from_meta(id, &meta).expect("stroke")
        };
        let mine = read("", 1.0, false);
        assert!(same_stroke(&mine, &read("7@1", 1.0, false)));
        assert!(!same_stroke(&mine, &read("7@1", 4.0, false)), "moved");
        assert!(!same_stroke(&mine, &read("7@1", 1.0, true)), "highlighter");
    }

    #[test]
    fn replay_plan_folds_queued_typing_once_from_the_refused_start() {
        let mark = SceneOp::Mark {
            node: "a".into(),
            start: 0,
            end: 1,
            key: "bold".into(),
            value: json!(true),
        };
        let del = SceneOp::EditText {
            node: "a".into(),
            pos: 0,
            delete: 1,
            insert: String::new(),
        };
        let refused = vec![ins("a", 5, "b"), ins("a", 3, "a"), mark, del];
        let mut batch = Batch::default();
        batch.push(vec![
            ins("a", 7, "c"),
            ins("q", 9, "only"),
            ins("q", 2, "-"),
        ]);
        let queued = batch.take_blocks(&HashSet::from(["a".to_owned(), "q".to_owned()]));
        assert_eq!(
            replay_plan(&refused, &queued),
            vec![
                ("a".into(), 3, "bac".into()),
                ("q".into(), 2, "only-".into())
            ],
            "smallest refused pos, queued text once, marks and deletes dropped, queued-only block uses its smallest pos"
        );
        assert!(
            batch.is_empty(),
            "the queued typing is not sent a second time"
        );
        assert!(replay_plan(&[ins("a", 0, "")], &[]).is_empty());
    }

    #[test]
    fn replay_applies_only_to_later_fetches_of_the_open_notebook() {
        assert!(replay_fetch_applies(4, 3, Some("nb"), "nb"));
        assert!(
            !replay_fetch_applies(3, 3, Some("nb"), "nb"),
            "started before the refusal"
        );
        assert!(
            !replay_fetch_applies(4, 3, Some("other"), "nb"),
            "notebook switched"
        );
        assert!(!replay_fetch_applies(4, 3, None, "nb"));
    }

    #[test]
    fn a_refused_flush_sends_no_pending_split() {
        let split = vec![SceneOp::Delete { node: "x".into() }];
        assert_eq!(structural_after_flush(false, split.clone()), None);
        assert_eq!(structural_after_flush(true, split.clone()), Some(split));
    }

    fn page_with_ink() -> SceneResponse {
        let stroke = |v: i64, pts: Value| json!({"v": v, "x": 10, "y": 20, "w": 5, "h": 5, "points": pts, "stroke_width": 2, "color": "#000000", "tool": "pen"});
        resp(json!([
            {"id": "nb", "kind": "NotebookDoc", "parent": null, "position": 0, "title": "N", "meta": {}},
            {"id": "pg", "kind": "SpatialCanvas", "parent": "nb", "position": 0, "title": "", "meta": {"template": "blank"}},
            {"id": "L2", "kind": "InkLayer", "parent": "pg", "position": 2, "title": "", "meta": {}},
            {"id": "L1", "kind": "InkLayer", "parent": "pg", "position": 1, "title": "", "meta": {}},
            {"id": "s3", "kind": "InkStroke", "parent": "L2", "position": 0, "title": "", "meta": stroke(1, json!([0, 0, 0.5]))},
            {"id": "s2", "kind": "InkStroke", "parent": "L1", "position": 1, "title": "", "meta": stroke(1, json!([1, 1, 0.5]))},
            {"id": "s1", "kind": "InkStroke", "parent": "L1", "position": 0, "title": "", "meta": stroke(1, json!([2, 2, 0.5]))},
            {"id": "bad1", "kind": "InkStroke", "parent": "L1", "position": 3, "title": "", "meta": stroke(2, json!([0, 0, 0.5]))},
            {"id": "bad2", "kind": "InkStroke", "parent": "L1", "position": 4, "title": "", "meta": stroke(1, json!([0, 0]))},
            {"id": "bad3", "kind": "InkStroke", "parent": "L1", "position": 5, "title": "", "meta": stroke(1, json!([0, "x", 0.5]))},
            {"id": "bad4", "kind": "InkStroke", "parent": "L1", "position": 6, "title": "", "meta": {"v": 1, "points": [0, 0, 0.5]}}
        ]))
    }

    #[test]
    fn strokes_of_every_layer_in_order_and_bad_meta_skipped() {
        let pages = pages_of(&page_with_ink(), "nb");
        assert_eq!(pages[0].layers, ["L1", "L2"]);
        let ids: Vec<&str> = pages[0].strokes.iter().map(|s| s.id.as_str()).collect();
        assert_eq!(
            ids,
            ["s1", "s2", "s3"],
            "layer position, then stroke position"
        );
        assert_eq!(still_present(&["s2".into(), "gone".into()], &pages), ["s2"]);
    }

    #[test]
    fn stroke_meta_round_trips_and_places_anchored_strokes() {
        let samples = [
            Sample::new(100.0, 200.0, 0.5),
            Sample::new(110.004, 205.0, 1.0),
        ];
        let meta = stroke_meta(
            &samples,
            2.0,
            "#112233",
            false,
            Some(("blk", Point::new(72.0, 150.0))),
        )
        .unwrap();
        assert_eq!(
            (meta["x"].as_f64(), meta["y"].as_f64()),
            (Some(99.0), Some(199.0))
        );
        assert_eq!(meta["points"].as_array().unwrap().len(), 6);
        assert!(
            meta.get("width").is_none(),
            "width is node geometry for MCP readers"
        );
        let s = stroke_from_meta("id", &meta).unwrap();
        assert_eq!(s.anchor, Some(("blk".into(), 27.0, 49.0)));
        assert_eq!((s.stroke_width, s.color.as_str()), (2.0, "#112233"));
        let placed = s.placed(s.origin(Some(Point::new(72.0, 150.0))));
        assert_eq!(placed[0], samples[0]);
        assert!((placed[1].x - 110.0).abs() < 0.011);
        // The block moved down 100 px; a missing block falls back to the saved box corner.
        assert_eq!(
            s.origin(Some(Point::new(72.0, 250.0))),
            Point::new(99.0, 299.0)
        );
        assert_eq!(s.origin(None), Point::new(99.0, 199.0));
        assert!(stroke_meta(&[], 2.0, "#000000", false, None).is_none());
        let hl = stroke_meta(&samples, 14.0, "#fde047", true, None).unwrap();
        assert_eq!(hl["tool"], "highlighter");
        assert!(stroke_from_meta("h", &hl).unwrap().highlighter);
        assert!(!stroke_from_meta("p", &meta).unwrap().highlighter);
    }

    #[test]
    fn ink_ops_reference_the_new_layer_with_a_dollar() {
        let ops = ink_create_ops("pg", None, json!({"v": 1}));
        assert_eq!(ops[0]["client_id"], "layer");
        assert_eq!(ops[1]["parent"], "$layer");
        let ops: Vec<SceneOp> = serde_json::from_value(ops).unwrap();
        assert_eq!(ops.len(), 2);
        let one = ink_create_ops("pg", Some("L1"), json!({}));
        assert_eq!(
            (one[0]["parent"].as_str(), one.as_array().unwrap().len()),
            (Some("L1"), 1)
        );
        let del: Vec<SceneOp> = serde_json::from_value(ink_delete_ops(&["a".into()])).unwrap();
        assert_eq!(del, [SceneOp::Delete { node: "a".into() }]);
    }

    #[test]
    fn eraser_sends_each_id_once_and_forgets_on_failure() {
        let mut e = Eraser::default();
        assert!(e.hit("a") && e.hit("b") && !e.hit("a"));
        assert_eq!(e.take_unsent(), ["a", "b"]);
        e.hit("c");
        assert_eq!(e.take_unsent(), ["c"], "a and b were sent already");
        e.forget(&["c".into()]);
        assert!(!e.erased.contains("c"));
        let pages = pages_of(&page_with_ink(), "nb");
        e.hit("s1");
        e.prune(&pages);
        assert_eq!(
            e.erased,
            HashSet::from(["s1".to_owned()]),
            "a and b are gone"
        );
    }

    #[test]
    fn split_and_merge_use_the_core_builders() {
        let b = Block {
            id: "4@1".into(),
            kind: RichBlockKind::List,
            spans: vec![Span::plain("abc")],
            pos: 2,
            level: 1,
            list: ListStyle::Bullet,
            checked: false,
            x: None,
            y: None,
            w: None,
            look: BlockLook::default(),
            picture: None,
        };
        let ops = split_ops("2@1", &b, 1);
        assert!(
            matches!(&ops[0], SceneOp::Create { index: Some(3), meta, .. } if meta["block"] == "list"),
            "inserted after the block's real child index, not its index among blocks"
        );
        let prev = Block {
            id: "3@1".into(),
            ..b.clone()
        };
        assert_eq!(
            merge_ops(&prev, &b).last(),
            Some(&SceneOp::Delete { node: "4@1".into() })
        );
    }

    #[test]
    fn a_numbered_or_task_item_splits_into_the_same_list_style() {
        let item = |list| Block {
            list,
            checked: true,
            ..blk("4@1", RichBlockKind::List, 1, "abc")
        };
        let split_style = |b: &Block| {
            split_ops("2@1", b, 1).into_iter().find_map(|op| match op {
                SceneOp::SetMeta { node, key, value } if node == "$split" && key == "list" => {
                    Some(value)
                }
                _ => None,
            })
        };
        assert_eq!(
            split_style(&item(ListStyle::Numbered)),
            Some(json!("numbered"))
        );
        assert_eq!(split_style(&item(ListStyle::Task)), Some(json!("task")));
        assert_eq!(
            split_style(&item(ListStyle::Bullet)),
            None,
            "a bullet needs no marker"
        );
        let heading = Block {
            list: ListStyle::Numbered,
            ..blk("4@1", RichBlockKind::Heading, 1, "abc")
        };
        assert_eq!(
            split_style(&heading),
            None,
            "only list blocks carry a style"
        );
    }

    #[test]
    fn block_meta_reads_the_list_style_and_ticked_state() {
        let node = |meta: Value| SceneNode {
            id: "1@1".into(),
            kind: "RichBlock".into(),
            parent: None,
            position: 0,
            title: String::new(),
            text: "x".into(),
            meta,
            richtext: Value::Null,
        };
        let b = block_of(&node(
            json!({"block": "list", "list": "task", "checked": true}),
        ));
        assert_eq!((b.list, b.checked), (ListStyle::Task, true));
        let b = block_of(&node(json!({"block": "list", "list": "numbered"})));
        assert_eq!((b.list, b.checked), (ListStyle::Numbered, false));
        let b = block_of(&node(json!({"block": "list", "list": "bogus"})));
        assert_eq!(
            b.list,
            ListStyle::Bullet,
            "unknown styles fall back to a bullet"
        );
    }

    #[test]
    fn list_gate_turns_a_burst_into_one_read() {
        let mut g = ListGate::default();
        assert!(g.request(), "the first request arms the timer");
        assert!(
            !g.request(),
            "the socket push and the writer's own request join it"
        );
        assert!(!g.request());
        g.fire();
        assert!(!g.done(), "nothing was asked during the read");
        assert!(g.request(), "a later burst arms again");
    }

    #[test]
    fn list_gate_rereads_once_for_a_request_during_a_read() {
        let mut g = ListGate::default();
        assert!(g.request());
        g.fire();
        assert!(!g.request(), "a read is out: no timer, no second read yet");
        assert!(!g.request());
        assert!(g.done(), "one more read for everything asked meanwhile");
        assert!(!g.request(), "the re-read's timer is already armed");
        g.fire();
        assert!(!g.done());
    }

    #[test]
    fn split_gate_allows_one_split_in_flight() {
        let mut g = SplitGate::default();
        let (t1, e1) = g.begin().expect("idle");
        for _ in 0..40 {
            assert_eq!(g.begin(), None, "held Enter while busy is dropped");
        }
        assert!(g.busy());
        assert!(g.settle(t1));
        assert!(!g.busy() && g.live(e1));
        let (t2, _) = g.begin().expect("next split after the first settled");
        assert_ne!(t1, t2);
    }

    #[test]
    fn split_gate_epoch_bump_silences_but_keeps_busy() {
        let mut g = SplitGate::default();
        let (t, e) = g.begin().unwrap();
        g.bump(); // replay start or IME composition while the POST is out
        assert!(g.busy(), "a bump never lets a second split through");
        assert_eq!(g.begin(), None);
        assert!(!g.live(e), "the old split no longer focuses");
        assert!(g.settle(t), "it still ends busy when it settles");
        assert!(!g.busy());
    }

    #[test]
    fn split_gate_stale_tickets_never_free_a_newer_split() {
        // A notebook switch, then a split there, then the old split's late settle.
        let mut g = SplitGate::default();
        let (old, e0) = g.begin().unwrap();
        g.reset();
        assert!(!g.busy());
        assert!(!g.live(e0), "a notebook switch silences the old split");
        let (new, e) = g.begin().unwrap();
        assert!(!g.settle(old));
        assert!(g.busy(), "the new split stays guarded");
        assert!(g.live(e));
        // A watchdog reset, then a split, then the old split's settle and its old watchdog.
        assert!(g.expire(new));
        let (newer, _) = g.begin().unwrap();
        assert!(!g.settle(new));
        assert!(!g.expire(new), "an old watchdog is a no-op");
        assert!(g.busy());
        assert!(g.settle(newer));
    }

    #[test]
    fn split_gate_watchdog_resets_only_a_stuck_split() {
        let mut g = SplitGate::default();
        let (t, e) = g.begin().unwrap();
        assert!(g.expire(t));
        assert!(!g.busy() && !g.live(e));
        assert!(!g.expire(t), "already reset");
        let (t2, _) = g.begin().unwrap();
        assert!(g.settle(t2));
        assert!(!g.expire(t2), "settled splits are not reset");
    }

    #[test]
    fn nearest_block_inside_near_far_and_ties() {
        let rects = [(0.0, 0.0, 100.0, 20.0), (0.0, 40.0, 100.0, 20.0)];
        assert_eq!(
            nearest_block(&[], (5.0, 5.0), NEAR_BLOCK_PX),
            None,
            "no blocks"
        );
        assert_eq!(
            nearest_block(&rects, (50.0, 10.0), NEAR_BLOCK_PX),
            Some(0),
            "inside"
        );
        assert_eq!(nearest_block(&rects, (50.0, 55.0), NEAR_BLOCK_PX), Some(1));
        assert_eq!(
            nearest_block(&rects, (120.0, 50.0), NEAR_BLOCK_PX),
            Some(1),
            "20 px right"
        );
        assert_eq!(
            nearest_block(&rects, (50.0, 30.0), NEAR_BLOCK_PX),
            Some(0),
            "tie: earlier"
        );
        assert_eq!(
            nearest_block(&rects, (50.0, 90.0), NEAR_BLOCK_PX),
            None,
            "30 px below"
        );
        assert_eq!(
            nearest_block(&rects, (125.0, 10.0), NEAR_BLOCK_PX),
            None,
            "25 px right"
        );
    }

    #[test]
    fn pdf_pages_join_the_stream_in_order() {
        let r = resp(json!([
            {"id": "nb", "kind": "NotebookDoc", "parent": null, "position": 0, "title": "N", "meta": {}},
            {"id": "a", "kind": "SpatialCanvas", "parent": "nb", "position": 0, "title": "", "meta": {"template": "ruled"}},
            {"id": "doc", "kind": "PdfDocument", "parent": "nb", "position": 1, "title": "", "meta": {"asset": "ab12", "page_count": 2}},
            {"id": "p1", "kind": "PdfPage", "parent": "doc", "position": 1, "title": "", "meta": {"index": 1, "w": 400, "h": 533.33}},
            {"id": "p0", "kind": "PdfPage", "parent": "doc", "position": 0, "title": "", "meta": {"index": 0, "w": 816, "h": 1056}},
            {"id": "bad", "kind": "PdfPage", "parent": "doc", "position": 2, "title": "", "meta": {"w": 10, "h": 10}},
            {"id": "L", "kind": "InkLayer", "parent": "p0", "position": 0, "title": "", "meta": {}},
            {"id": "s", "kind": "InkStroke", "parent": "L", "position": 0, "title": "",
             "meta": {"v": 1, "x": 1, "y": 2, "w": 3, "h": 4, "points": [0, 0, 0.5]}},
            {"id": "noasset", "kind": "PdfDocument", "parent": "nb", "position": 2, "title": "", "meta": {}},
            {"id": "b", "kind": "SpatialCanvas", "parent": "nb", "position": 3, "title": "", "meta": {"template": "blank"}}
        ]));
        let pages = pages_of(&r, "nb");
        let ids: Vec<&str> = pages.iter().map(|p| p.id.as_str()).collect();
        assert_eq!(
            ids,
            ["a", "p0", "p1", "b"],
            "PDF pages sit where their document is"
        );
        let p0 = &pages[1];
        assert_eq!(
            p0.pdf,
            Some(PdfRef {
                asset: "ab12".into(),
                index: 0
            })
        );
        assert_eq!(
            (p0.w, p0.h, p0.template),
            (816.0, 1056.0, PageTemplate::Blank)
        );
        assert_eq!(
            (p0.layers.len(), p0.strokes.len()),
            (1, 1),
            "ink on a PDF page"
        );
        assert_eq!(pages[2].h, 533.33);
        assert!(pages[0].pdf.is_none() && pages[3].pdf.is_none());
    }

    /// `RichBlock` may not sit under a `PdfPage`, so a text box there is a `TextNode`.
    #[test]
    fn a_text_node_on_a_pdf_page_is_a_text_box() {
        let resp: SceneResponse = serde_json::from_value(json!({"nodes": [
            {"id": "nb", "kind": "NotebookDoc", "parent": null, "position": 0, "title": "n", "meta": {}},
            {"id": "doc", "kind": "PdfDocument", "parent": "nb", "position": 0, "title": "", "meta": {"asset": "ab"}},
            {"id": "p0", "kind": "PdfPage", "parent": "doc", "position": 0, "title": "", "meta": {"index": 0, "w": 816, "h": 1056}},
            {"id": "t", "kind": "TextNode", "parent": "p0", "position": 0, "title": "", "text": "on the page", "meta": {"x": 10, "y": 20}},
            {"id": "c", "kind": "SpatialCanvas", "parent": "nb", "position": 1, "title": "", "meta": {}},
            {"id": "d", "kind": "TextNode", "parent": "c", "position": 0, "title": "", "text": "design text", "meta": {}},
        ]}))
        .unwrap();
        let pages = pages_of(&resp, "nb");
        let boxes: Vec<(&str, Option<f64>)> = pages[0]
            .blocks
            .iter()
            .map(|b| (b.id.as_str(), b.x))
            .collect();
        assert_eq!(boxes, [("t", Some(10.0))]);
        assert_eq!(text_of(&pages[0].blocks[0].spans), "on the page");
        assert!(
            pages[1].blocks.is_empty(),
            "canvas pages read RichBlocks only"
        );
    }

    #[test]
    fn pdf_urls_and_lazy_page_window() {
        assert_eq!(query_escape("a b&c/ü.pdf"), "a%20b%26c%2F%C3%BC.pdf");
        assert_eq!(
            pdf_import_url("P", Some("3@4"), "x.pdf"),
            "/v1/projects/P/pdf?title=x.pdf&notebook=3%404"
        );
        assert_eq!(pdf_import_url("P", None, "x"), "/v1/projects/P/pdf?title=x");
        assert_eq!(
            pdf_import_url("P", None, "  "),
            "/v1/projects/P/pdf?title=PDF"
        );
        let long = pdf_import_url("P", None, &"é".repeat(300));
        assert_eq!(long.matches("%C3%A9").count(), 200);
        let r = PdfRef {
            asset: "ab".into(),
            index: 2,
        };
        assert_eq!(
            pdf_page_url("P", &r, 2.0),
            "/v1/projects/P/pdf/ab/page/2?scale=2"
        );
        assert_eq!(
            pdf_page_url("P", &r, 1.333),
            "/v1/projects/P/pdf/ab/page/2?scale=1.35"
        );
        assert_eq!(
            pdf_page_url("P", &r, f64::NAN),
            "/v1/projects/P/pdf/ab/page/2?scale=1"
        );
        assert_eq!(
            pdf_page_url("P", &r, 9.0),
            "/v1/projects/P/pdf/ab/page/2?scale=3"
        );
        // Ten letter pages stacked 1056 px apart; a 800 px view at the top loads pages 0 and 1.
        let boxes = cboard_canvas::layout_pages(&[(816.0, 1056.0); 10]);
        assert_eq!(pages_near_view(&boxes, 0.0, 800.0), [0, 1]);
        let mid = boxes[5].min.y;
        let near = pages_near_view(&boxes, mid, 800.0);
        assert!(
            near.contains(&4) && near.contains(&5) && near.contains(&6),
            "{near:?}"
        );
        assert!(!near.contains(&0) && !near.contains(&9));
        assert!(pages_near_view(&[], 0.0, 800.0).is_empty());
    }

    #[test]
    fn default_tool_follows_the_first_page() {
        assert_eq!(default_pen(PageTemplate::Doc, true), Some(false));
        assert_eq!(default_pen(PageTemplate::Doc, false), Some(false));
        for t in [PageTemplate::Ruled, PageTemplate::Grid, PageTemplate::Blank] {
            assert_eq!(default_pen(t, true), Some(true), "{t:?} opens in pen");
            assert_eq!(default_pen(t, false), None, "{t:?} waits for edit rights");
        }
    }

    fn nb(id: &str, document: bool) -> Notebook {
        Notebook {
            id: id.into(),
            title: id.into(),
            document,
        }
    }

    #[test]
    fn documents_follow_the_first_child_by_position() {
        let r = resp(json!([
            {"id": "d", "kind": "NotebookDoc", "parent": null, "position": 0, "title": "D", "meta": {}},
            {"id": "d2", "kind": "SpatialCanvas", "parent": "d", "position": 1, "title": "", "meta": {"template": "ruled"}},
            {"id": "d1", "kind": "SpatialCanvas", "parent": "d", "position": 0, "title": "", "meta": {"template": "doc"}},
            {"id": "r", "kind": "NotebookDoc", "parent": null, "position": 1, "title": "R", "meta": {}},
            {"id": "r1", "kind": "SpatialCanvas", "parent": "r", "position": 0, "title": "", "meta": {"template": "ruled"}},
            {"id": "r2", "kind": "SpatialCanvas", "parent": "r", "position": 1, "title": "", "meta": {"template": "doc"}},
            {"id": "p", "kind": "NotebookDoc", "parent": null, "position": 2, "title": "P", "meta": {}},
            {"id": "p0", "kind": "PdfDocument", "parent": "p", "position": 0, "title": "", "meta": {"asset": "ab"}},
            {"id": "p1", "kind": "SpatialCanvas", "parent": "p", "position": 1, "title": "", "meta": {"template": "doc"}},
            {"id": "e", "kind": "NotebookDoc", "parent": null, "position": 3, "title": "E", "meta": {}},
            {"id": "l", "kind": "NotebookDoc", "parent": null, "position": 4, "title": "L", "meta": {"legacy_id": "j:1"}},
            {"id": "l1", "kind": "SpatialCanvas", "parent": "l", "position": 0, "title": "", "meta": {"template": "doc"}}
        ]));
        let got: Vec<_> = notebooks(&r)
            .into_iter()
            .map(|n| (n.id, n.document))
            .collect();
        assert_eq!(
            got,
            [
                ("d".to_string(), true),
                ("r".to_string(), false),
                ("p".to_string(), false),
                ("e".to_string(), false)
            ],
            "doc first, ruled first, PDF first, no pages; legacy hidden"
        );
    }

    #[test]
    fn explicit_format_wins_over_pages_and_bad_values_fall_back() {
        let r = resp(json!([
            {"id": "n", "kind": "NotebookDoc", "parent": null, "position": 0, "title": "N", "meta": {"format": "notebook"}},
            {"id": "n1", "kind": "SpatialCanvas", "parent": "n", "position": 0, "title": "", "meta": {"template": "doc"}},
            {"id": "d", "kind": "NotebookDoc", "parent": null, "position": 1, "title": "D", "meta": {"format": "document"}},
            {"id": "d0", "kind": "PdfDocument", "parent": "d", "position": 0, "title": "", "meta": {"asset": "ab"}},
            {"id": "d1", "kind": "SpatialCanvas", "parent": "d", "position": 1, "title": "", "meta": {"template": "ruled"}},
            {"id": "b", "kind": "NotebookDoc", "parent": null, "position": 2, "title": "B", "meta": {"format": 7}},
            {"id": "b1", "kind": "SpatialCanvas", "parent": "b", "position": 0, "title": "", "meta": {"template": "doc"}}
        ]));
        let got: Vec<_> = notebooks(&r)
            .into_iter()
            .map(|n| (n.id, n.document))
            .collect();
        assert_eq!(
            got,
            [
                ("n".to_string(), false),
                ("d".to_string(), true),
                ("b".to_string(), true)
            ],
            "format beats the first page; a bad format uses the legacy rule"
        );
    }

    #[test]
    fn new_notebooks_record_their_format() {
        let fmt = |t| create_notebook_ops("N", t)[0]["meta"]["format"].clone();
        assert_eq!(fmt(PageTemplate::Doc), "document");
        for t in [PageTemplate::Ruled, PageTemplate::Grid, PageTemplate::Blank] {
            assert_eq!(fmt(t), "notebook");
        }
    }

    fn blk(id: &str, kind: RichBlockKind, level: u8, text: &str) -> Block {
        Block {
            id: id.into(),
            kind,
            spans: vec![Span::plain(text)],
            pos: 0,
            level,
            list: ListStyle::Bullet,
            checked: false,
            x: None,
            y: None,
            w: None,
            look: BlockLook::default(),
            picture: None,
        }
    }

    fn stroke_at(id: &str, anchor: Option<&str>, x: f64) -> Stroke {
        Stroke {
            id: id.into(),
            anchor: anchor.map(|a| (a.to_owned(), 1.0, 2.0)),
            x,
            y: 10.0,
            w: 4.0,
            h: 4.0,
            stroke_width: 2.0,
            color: "#000000".into(),
            highlighter: false,
            samples: vec![Sample::new(0.0, 0.0, 0.5), Sample::new(4.0, 4.0, 0.5)],
        }
    }

    fn doc_page(blocks: Vec<Block>, strokes: Vec<Stroke>) -> Page {
        Page {
            id: "p".into(),
            template: PageTemplate::Doc,
            w: 816.0,
            h: 1056.0,
            blocks,
            layers: vec![],
            strokes,
            pdf: None,
        }
    }

    #[test]
    fn outline_lists_headings_and_counts_margin_ink_under_the_heading_in_force() {
        use RichBlockKind::*;
        let page = doc_page(
            vec![
                blk("intro", Paragraph, 1, "hello"),
                blk("h1", Heading, 1, "One"),
                blk("a", Paragraph, 1, "text"),
                blk("h2", Heading, 2, ""),
                blk("b", Paragraph, 1, "more"),
            ],
            vec![
                stroke_at("s0", Some("intro"), 0.0),
                stroke_at("s1", Some("a"), 0.0),
                stroke_at("s2", Some("a"), 5.0),
                stroke_at("s3", Some("b"), 0.0),
                stroke_at("s4", Some("gone"), 0.0),
                stroke_at("s5", None, 0.0),
            ],
        );
        let ruled = Page {
            template: PageTemplate::Ruled,
            ..doc_page(
                vec![blk("x", Heading, 1, "Skip")],
                vec![stroke_at("sx", None, 0.0)],
            )
        };
        let o = doc_outline(&[page, ruled]);
        let got: Vec<_> = o
            .headings
            .iter()
            .map(|h| (h.title.as_str(), h.level, h.marks))
            .collect();
        assert_eq!(got, [("One", 1, 2), ("Untitled heading", 2, 1)]);
        assert_eq!(
            o.intro_marks, 3,
            "before the first heading, a missing anchor, no anchor"
        );
        assert_eq!(o.total_marks(), 6);
    }

    #[test]
    fn block_styles_toggle_back_to_a_paragraph() {
        use RichBlockKind::*;
        let para = blk("b", Paragraph, 1, "t");
        let ops = block_style_ops(&para, BlockStyle::Heading(2));
        assert_eq!(ops[0]["value"], "heading");
        assert_eq!(ops[1]["value"], 2);
        let parsed: Vec<SceneOp> = serde_json::from_value(ops).unwrap();
        assert_eq!(parsed.len(), 2);
        let h2 = blk("b", Heading, 2, "t");
        let again = block_style_ops(&h2, BlockStyle::Heading(2));
        assert_eq!(
            (again[0]["value"].clone(), again[1]["value"].clone()),
            (json!("paragraph"), Value::Null)
        );
        assert_eq!(block_style_ops(&h2, BlockStyle::Heading(3))[1]["value"], 3);
        assert_eq!(
            block_style_ops(&h2, BlockStyle::Quote)[0]["value"],
            "callout"
        );
        assert_eq!(
            block_style_ops(&blk("b", List, 1, ""), BlockStyle::List)[0]["value"],
            "paragraph"
        );
    }

    #[test]
    fn hidden_margin_ink_applies_to_documents_only() {
        assert_eq!(
            pages_class("pen", true, NotesFilter::Documents),
            "pages tool-pen ink-hidden"
        );
        assert_eq!(
            pages_class("pen", false, NotesFilter::Documents),
            "pages tool-pen"
        );
        assert_eq!(
            pages_class("lasso", true, NotesFilter::Notebooks),
            "pages tool-lasso"
        );
    }

    #[test]
    fn each_tab_offers_only_its_page_templates() {
        assert_eq!(page_templates(NotesFilter::Documents), [PageTemplate::Doc]);
        assert!(!page_templates(NotesFilter::Notebooks).contains(&PageTemplate::Doc));
        assert_eq!(page_templates(NotesFilter::Notebooks).len(), 3);
    }

    #[test]
    fn current_page_is_the_one_with_most_of_the_view() {
        let boxes = cboard_canvas::layout_pages(&[(816.0, 1000.0); 3]);
        assert_eq!(current_page(&boxes, 0.0, 600.0), Some(0));
        let second = boxes[1].min.y;
        assert_eq!(current_page(&boxes, second - 100.0, 600.0), Some(1));
        assert_eq!(
            current_page(&boxes, second - 400.0, 600.0),
            Some(0),
            "tie goes to the first"
        );
        assert_eq!(current_page(&[], 0.0, 600.0), None);
        assert_eq!(current_page(&boxes, 1.0e6, 600.0), None);
    }

    #[test]
    fn doc_page_width_is_fluid_on_narrow_viewports_and_capped_on_desktop() {
        assert_eq!(doc_page_width(816.0, 1100.0, 24.0), 816.0);
        assert_eq!(doc_page_width(816.0, 634.0, 16.0), 602.0);
        assert_eq!(doc_page_width(816.0, 390.0, 12.0), 366.0);
        assert_eq!(doc_page_width(816.0, 200.0, 12.0), 240.0);
        assert_eq!(doc_page_width(816.0, 0.0, 12.0), 816.0);
    }

    #[test]
    fn zoom_fits_steps_and_stays_in_range() {
        assert_eq!(fit_zoom(408.0, 816.0), 0.5);
        assert_eq!(fit_zoom(10.0, 816.0), ZOOM_MIN);
        assert_eq!(fit_zoom(1.0e6, 816.0), ZOOM_MAX);
        assert_eq!(fit_zoom(f64::NAN, 816.0), 1.0);
        assert_eq!(fit_zoom(800.0, 0.0), 1.0);
        assert_eq!(step_zoom(1.0, 1), 1.1);
        assert_eq!(step_zoom(0.25, -1), ZOOM_MIN);
        assert_eq!(step_zoom(3.0, 1), ZOOM_MAX);
    }

    #[test]
    fn lasso_selects_strokes_mostly_inside_and_moves_unanchored_ones() {
        let square = [(0.0, 0.0), (10.0, 0.0), (10.0, 10.0), (0.0, 10.0)];
        assert!(in_polygon(&square, (5.0, 5.0)) && !in_polygon(&square, (15.0, 5.0)));
        let inside = [Sample::new(1.0, 1.0, 0.5), Sample::new(9.0, 9.0, 0.5)];
        let half = [Sample::new(5.0, 5.0, 0.5), Sample::new(50.0, 50.0, 0.5)];
        let out = [Sample::new(50.0, 50.0, 0.5), Sample::new(60.0, 60.0, 0.5)];
        let hits = lasso_hits(
            &square,
            [("a", &inside[..]), ("b", &half[..]), ("c", &out[..])],
        );
        assert_eq!(hits, ["a", "b"]);
        assert!(
            lasso_hits(&square[..2], [("a", &inside[..])]).is_empty(),
            "no polygon yet"
        );
        let strokes = [
            stroke_at("a", None, 10.0),
            stroke_at("b", Some("blk"), 20.0),
        ];
        let ops = lasso_move_ops(&strokes, &["a".into(), "b".into()], 5.0, -2.0);
        let ops = ops.as_array().unwrap();
        assert_eq!(ops.len(), 2, "the anchored stroke stays");
        assert_eq!(
            (ops[0]["key"].clone(), ops[0]["value"].clone()),
            (json!("x"), json!(15.0))
        );
        assert_eq!(ops[1]["value"], 8.0);
        let parsed: Vec<SceneOp> = serde_json::from_value(Value::Array(ops.clone())).unwrap();
        assert_eq!(parsed.len(), 2);
    }

    #[test]
    fn keeps_open_matches_missing_or_nothing_open() {
        let list = [nb("doc", true), nb("ruled", false)];
        use NotesFilter::*;
        assert!(keeps_open(&list, None, Documents), "nothing open");
        assert!(keeps_open(&list, Some("doc"), Documents), "matches");
        assert!(!keeps_open(&list, Some("doc"), Notebooks), "mismatch");
        assert!(!keeps_open(&list, Some("ruled"), Documents), "mismatch");
        assert!(keeps_open(&list, Some("new"), Documents), "not listed yet");
        assert!(NotesFilter::Notebooks.shows(&list[1]) && !Documents.shows(&list[1]));
    }

    #[test]
    fn a_pending_notebook_is_classified_once_its_list_arrives() {
        use NotesFilter::*;
        let stale = [nb("doc", true)];
        assert_eq!(
            classify_after_load(&stale, Some("new"), Documents, true),
            (false, true),
            "a stale list keeps it open and pending"
        );
        let fresh = [nb("doc", true), nb("new", false)];
        assert_eq!(
            classify_after_load(&fresh, Some("new"), Documents, true),
            (true, false),
            "listed under the other tab: closed"
        );
        assert_eq!(
            classify_after_load(&fresh, Some("new"), Notebooks, true),
            (false, false)
        );
        assert_eq!(
            classify_after_load(&fresh, Some("new"), Documents, false),
            (false, false),
            "an ordinary reload never closes it"
        );
        assert_eq!(
            classify_after_load(&fresh, None, Documents, true),
            (false, false)
        );
    }
}
