//! The Notebooks surface (M3b): a left rail of notebooks and their pages, a tool ribbon, and the
//! open notebook's pages drawn at their saved size in one continuous scroll, each with its ruling,
//! ink and text boxes. Strokes, erasures, templates, text and box positions are all written as
//! scene ops through [ApiClient]; the list, page and block rules are cboard_notes::notes (see
//! [crate::notebooks_model]), so both clients read one scene the same way.

mod doc_edit;
mod export;
mod images;
mod ink_pictures;
mod narrow;
mod own_ink;
mod pdf;
mod pictures;
mod simplify;
mod touch;
pub use export::NotesExport;

use crate::context_menu::{self, PendingPress};
use crate::{
    api::{AbortOnDrop, ApiClient},
    color_picker::{ColorPickerEvent, ColorPickerView},
    doc_text::{
        self, fallback_label, normalize_link, parse_target, picker_items, render_spans, CiteTarget,
        ColorMark, Mark, PickerItem, PickerKind, Rendered,
    },
    doc_tools::{self, Hit},
    notebooks_model::{
        active_page, add_page_ops, align_ops, apply_local_ordered, content_height,
        create_notebook_ops, delete_ops, edit_block_ops, empty_scene, erase_at, erase_ops,
        finish_anchored_stroke_ops, font_ops, indent_ops, local_stroke, look_after, move_block_ops,
        near_view, new_text_box_ops, nib, number_label, page_layout, parse_ops, pt_to_px,
        recolor_ops, rename_ops, scroll_target, set_template_ops, size_ops, sweep, sweep_step,
        valid_color, DocBlock, InkPresets, LoadState, NotebookSelection, NotebookState,
        PendingStrokes, SceneView, Tool, HIGHLIGHT_ALPHA, INK_COLORS, POINTER_PRESSURE, TEMPLATES,
        {
            crisp_fit, dot_diameter_dev, fit_zoom, lasso_select, move_strokes_ops, selection_box,
            shift_strokes, step_zoom_crisp, stroke_at, template_lines_dev, text_box_top,
            zoom_anchored_offset, MIN_DOT_DEV,
        },
    },
    theme::{hex, palette, AppThemeMode, Palette},
};
#[cfg(test)]
use cboard_canvas::ink::ERASER_TOL;
use cboard_canvas::ink::{smooth, width_at, Sample, SMOOTH_STEPS};
use cboard_core::{
    scene::PageTemplate,
    undo::{Pending, UndoHistory},
};
use cboard_notes::{
    model::SceneResponse,
    notes::{
        nearest_block, text_of, Align, Block, DocFont, Eraser, Page, Stroke, BOX_W, NEAR_BLOCK_PX,
        SIZE_RANGE,
    },
};
use doc_edit::DocText;
use gpui_kit::{
    actions, anchored,
    assets::IconName as AssetIcon,
    canvas,
    component::{
        input::{Input, InputEvent, InputState, MoveDown, MoveUp},
        slider::{Slider, SliderEvent, SliderState},
        theme::Theme,
        Icon, Sizable as _,
    },
    deferred, div, fill, point,
    prelude::FluentBuilder as _,
    px, size, AnyElement, AppContext as _, Bounds, Context, Entity, EventEmitter, ExternalPaths,
    FocusHandle, Focusable as _, FontStyle, FontWeight, HighlightStyle, Hsla,
    InteractiveElement as _, IntoElement, KeyDownEvent, KeyUpEvent, MouseButton, MouseDownEvent,
    MouseMoveEvent, MouseUpEvent, ParentElement as _, Path, PathBuilder, PinchEvent, Pixels, Point,
    Render, ScrollEvent, ScrollHandle, StatefulInteractiveElement as _, StrikethroughStyle,
    Styled as _, Subscription, Task, TestSupportExt as _, UnderlineStyle, Window,
};
use serde_json::Value;
use std::{
    cell::RefCell,
    collections::{hash_map::DefaultHasher, HashMap, HashSet},
    hash::{Hash, Hasher},
    rc::Rc,
    sync::Arc,
    time::Instant,
};

actions!(
    cboard_doc,
    [
        ToggleBold,
        ToggleItalic,
        ToggleUnderline,
        ToggleStrike,
        ToggleCode,
        ToggleLink,
        ClearFormatting,
        AlignLeft,
        AlignCenter,
        AlignRight,
        AlignJustify,
        FindInDoc,
        ReplaceInDoc,
        ToggleStats,
        DocUndo,
        DocRedo,
        DocSelectAll,
        DocLeft,
        DocRight,
        DocUp,
        DocDown,
        DocWordLeft,
        DocWordRight,
        DocHome,
        DocEnd,
        DocTop,
        DocBottom,
        DocPageUp,
        DocPageDown,
        DocSelectLeft,
        DocSelectRight,
        DocSelectUp,
        DocSelectDown,
        DocSelectWordLeft,
        DocSelectWordRight,
        DocSelectHome,
        DocSelectEnd,
        DocSelectTop,
        DocSelectBottom,
        DocSelectPageUp,
        DocSelectPageDown,
        DocBackspace,
        DocDelete,
        DocWordBackspace,
        DocWordDelete,
        DocEnter,
        DocTab,
        DocShiftTab,
        DocCopy,
        DocCut,
        DocPaste
    ]
);

/// The key context of the Documents view: the shortcuts that need no block open (Find, undo and
/// redo, the word count, alignment) bind here.
pub const DOCS_VIEW_CONTEXT: &str = "DocsView";

/// The key context of a document block's field: the mark shortcuts bind here, deeper than the
/// app-wide Ctrl+K palette, so they win while a block is being edited.
pub const DOC_FIELD_CONTEXT: &str = "DocField";

/// A `[[cite:…]]` chip that points outside this view was clicked: a graph node id, or a workspace
/// doc as `ws:<path>` (see [doc_text::parse_target]). The app switches surface.
pub struct OpenCiteTarget(pub String);
impl EventEmitter<OpenCiteTarget> for NotebooksView {}

/// The open notebook or page changed; the app keeps it for the next visit.
pub struct NotebookSelectionChanged(pub NotebookSelection);
impl EventEmitter<NotebookSelectionChanged> for NotebooksView {}

pub struct StartNotebooksSidebarResize(pub f32);
impl EventEmitter<StartNotebooksSidebarResize> for NotebooksView {}

/// A width or eraser size was changed by hand: the sizes to save.
pub struct InkPresetsChanged(pub InkPresets);
impl EventEmitter<InkPresetsChanged> for NotebooksView {}

/// The custom ink colour and the text size. The app keeps them until it closes, as the view itself
/// goes away with its tab.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct InkSession {
    pub custom: Option<String>,
    pub text_pt: Option<u8>,
}

pub struct InkSessionChanged(pub InkSession);
impl EventEmitter<InkSessionChanged> for NotebooksView {}

struct Reveal {
    notebook: String,
    page: Option<String>,
    block: Option<String>,
    /// Frames spent waiting for the block to be painted.
    frames: u8,
}

/// The open popover of a width dot: the slot it sets and its slider.
struct WidthPopover {
    tool: Tool,
    slot: usize,
    slider: Entity<SliderState>,
    _events: Subscription,
}

/// Where a tool's chosen slot is kept in `width_ix`.
fn width_tool_ix(tool: Tool) -> usize {
    match tool {
        Tool::Highlighter => 1,
        Tool::Eraser => 2,
        Tool::Pen | Tool::Text | Tool::Select => 0,
    }
}

const ZOOM_MIN: f32 = crate::notebooks_model::ZOOM_MIN as f32;
const ZOOM_MAX: f32 = crate::notebooks_model::ZOOM_MAX as f32;
/// Ruled pages keep a vertical margin line this far from the left edge (page px).
/// How far from the viewport a page still paints its ink and text (screen px).
const PAINT_MARGIN: f32 = 600.0;
const SCROLL_MS: f32 = 220.0;
/// A press that moves less than this (screen px) is a click, not a drag.
const DRAG_SLOP: f32 = 4.0;
/// Standing in for a text box that has not been saved yet (it exists only while it is edited).
const DRAFT_ID: &str = "draft";

/// Line height of a page-local text box: one ruled line.
const TEXT_LINE: f64 = 32.0;

/// What to do once a write has been accepted and its created ids are known.
#[derive(Clone, PartialEq, Eq)]
enum After {
    Nothing,
    OpenNotebook,
    ShowNewPage,
    /// Strokes the eraser sent for deletion; they show again if the write fails.
    Erase(Vec<String>),
    /// A new stroke, shown under this client key until a read holds it.
    Stroke(String),
}

/// A local-mode write a test holds back, as a server that has not answered yet would.
#[cfg(any(test, feature = "test-seams"))]
struct HeldWrite {
    ops: Value,
    after: After,
    pending: Option<(String, Vec<Pending>)>,
}

/// The pointer gesture in progress, from press to release.
enum Gesture {
    Draw {
        page: String,
        samples: Vec<Sample>,
        highlighter: bool,
        color: String,
        width: f64,
    },
    Erase {
        page: String,
        last: (f64, f64),
    },
    /// A free-hand lasso in Select mode: the page-local polygon so far.
    Lasso {
        page: String,
        path: Vec<(f64, f64)>,
    },
    /// Dragging the selected strokes: where the press was and how far the pointer has gone.
    MoveSel {
        page: String,
        from: (f64, f64),
        delta: (f64, f64),
    },
    /// Space + drag, or the middle button: the pointer drags the pages.
    Pan {
        button: MouseButton,
        down: Point<Pixels>,
        /// Scroll offset at the press (screen px, zero or negative).
        start: (f32, f32),
    },
    DragBox {
        page: String,
        block: String,
        /// Pointer offset inside the box at the press (page px).
        grab: (f64, f64),
        down: Point<Pixels>,
        moved: bool,
        /// Where the box would land (page px).
        to: (f64, f64),
    },
}

/// The strokes picked in Select mode, on one page.
struct Selection {
    page: String,
    ids: Vec<String>,
}

/// The open custom ink colour picker.
struct InkPicker {
    view: Entity<ColorPickerView>,
    _events: Subscription,
}

/// A notebook text box's size in px when it has none of its own.
fn box_text_px(kind: cboard_core::scene::RichBlockKind, level: u8) -> f32 {
    match (kind, level) {
        (cboard_core::scene::RichBlockKind::Heading, 1) => 24.0,
        (cboard_core::scene::RichBlockKind::Heading, 2) => 20.0,
        (cboard_core::scene::RichBlockKind::Heading, _) => 18.0,
        _ => 16.0,
    }
}

/// A text box's size in px.
fn block_text_px(b: &Block) -> f32 {
    b.look.size.map_or_else(
        || box_text_px(b.kind, b.level),
        |pt| pt_to_px(f32::from(pt)),
    )
}

/// The height of one line of text at this size, in px.
fn text_line_px(size_px: f32) -> f32 {
    (TEXT_LINE as f32).max(size_px * 1.3)
}

/// A plain text box's own size in points (16 px).
const BOX_PT: i32 = 12;

/// A text box that is being typed but is not in the scene yet.
struct Draft {
    page: String,
    at: (f64, f64),
}

struct ScrollAnim {
    /// The page it goes to.
    page: String,
    from: f32,
    to: f32,
    start: Instant,
}

/// One stroke ready to paint: page-space points, nib width and colour.
struct PaintStroke {
    pts: Vec<(f32, f32)>,
    width: f32,
    color: Hsla,
    highlighter: bool,
}

/// What a page's canvases paint, built once per change of strokes or template.
struct PagePaint {
    template: PageTemplate,
    w: f64,
    h: f64,
    /// Under the text boxes.
    highlights: InkLayer,
    /// Over the text boxes.
    pens: InkLayer,
}

/// The bounds of a centre line in page space: left, top, right, bottom.
type InkBox = (f32, f32, f32, f32);

/// `None` when a point is not finite (or there is none): such a stroke is not painted, because
/// the path builder panics on it in debug builds.
fn ink_box(pts: &[(f32, f32)]) -> Option<InkBox> {
    pts.iter().try_fold(
        (f32::MAX, f32::MAX, f32::MIN, f32::MIN),
        |(l, t, r, b), &(x, y)| {
            (x.is_finite() && y.is_finite()).then(|| (l.min(x), t.min(y), r.max(x), b.max(y)))
        },
    )
}

/// The strokes of one layer of a page, with what painting them again can reuse.
struct InkLayer {
    strokes: Arc<[PaintStroke]>,
    /// Filled for the layer that has a picture.
    marks: std::cell::OnceCell<Arc<[u64]>>,
    boxes: Vec<Option<InkBox>>,
    built: RefCell<BuiltInk>,
}

/// A built path cannot be moved or scaled, so these hold for one origin, zoom and display scale.
#[derive(Default)]
struct BuiltInk {
    /// The [reuse_key].
    at: [u32; 4],
    /// One per stroke, filled when it is first painted. The inner `None` is a failed build.
    paths: Vec<Option<Option<Path>>>,
}

impl InkLayer {
    fn new(strokes: Vec<PaintStroke>) -> Self {
        Self {
            boxes: strokes.iter().map(|s| ink_box(&s.pts)).collect(),
            strokes: strokes.into(),
            marks: Default::default(),
            built: RefCell::default(),
        }
    }
}

/// A stroke as the canvas paints it, shifted by `by` (a selection being dragged).
fn paint_stroke(s: &Stroke, by: (f64, f64)) -> PaintStroke {
    let placed = s.placed(s.origin(None));
    let mean = placed.iter().map(|p| p.p).sum::<f32>() / placed.len().max(1) as f32;
    PaintStroke {
        pts: placed
            .iter()
            .map(|p| ((p.x + by.0) as f32, (p.y + by.1) as f32))
            .collect(),
        width: if s.highlighter {
            s.stroke_width as f32
        } else {
            width_at(s.stroke_width, mean) as f32
        },
        color: color(&s.color),
        highlighter: s.highlighter,
    }
}

/// The stroke under the pointer, as wide as it will be once saved. `color` and `width` are the
/// nib's.
fn live_stroke(samples: &[Sample], highlighter: bool, code: &str, width: f64) -> PaintStroke {
    PaintStroke {
        pts: smooth(samples, SMOOTH_STEPS)
            .iter()
            .map(|s| (s.x as f32, s.y as f32))
            .collect(),
        width: if highlighter {
            width as f32
        } else {
            width_at(width, POINTER_PRESSURE) as f32
        },
        color: color(code),
        highlighter,
    }
}

fn build_paint(page: &Page, hidden: &HashSet<String>) -> PagePaint {
    let mut paint = PagePaint {
        // A PDF page brings its own paper.
        template: match page.pdf {
            Some(_) => PageTemplate::Blank,
            None => page.template,
        },
        w: page.w,
        h: page.h,
        highlights: InkLayer::new(Vec::new()),
        pens: InkLayer::new(Vec::new()),
    };
    let (mut highlights, mut pens) = (Vec::new(), Vec::new());
    for s in page.strokes.iter().filter(|s| !hidden.contains(&s.id)) {
        let stroke = paint_stroke(s, (0.0, 0.0));
        if s.highlighter {
            highlights.push(stroke);
        } else {
            pens.push(stroke);
        }
    }
    paint.highlights = InkLayer::new(highlights);
    paint.pens = InkLayer::new(pens);
    paint
}

/// Everything [build_paint] reads, so that no change to it leaves old ink on screen. Runs for every
/// page on every render, so the samples are mixed by hand: a hasher call for each costs far more.
fn paint_signature(page: &Page, hidden: &HashSet<String>) -> u64 {
    let mut h = DefaultHasher::new();
    page.template.as_str().hash(&mut h);
    page.pdf.is_some().hash(&mut h);
    (page.w.to_bits(), page.h.to_bits()).hash(&mut h);
    for s in page.strokes.iter().filter(|s| !hidden.contains(&s.id)) {
        s.id.hash(&mut h);
        (s.x.to_bits(), s.y.to_bits(), s.stroke_width.to_bits()).hash(&mut h);
        (&s.color, s.highlighter, s.samples.len()).hash(&mut h);
        let mix = |m: u64, v: u64| (m.rotate_left(5) ^ v).wrapping_mul(0x517c_c1b7_2722_0a95);
        h.write_u64(s.samples.iter().fold(0, |m, p| {
            mix(
                mix(mix(m, p.x.to_bits()), p.y.to_bits()),
                p.p.to_bits().into(),
            )
        }));
    }
    h.finish()
}

pub struct NotebooksView {
    api: Option<Arc<ApiClient>>,
    project: String,
    state: NotebookState,
    /// The scene held locally when there is no server (tests); None when connected.
    local: Option<SceneResponse>,
    local_seq: u64,
    /// Local-mode writes waiting for a test to answer them, oldest first; None applies each at once.
    #[cfg(any(test, feature = "test-seams"))]
    held_writes: Option<std::collections::VecDeque<HeldWrite>>,
    sidebar_open: bool,
    sidebar_width: f32,
    editable: bool,
    zoom: f32,
    /// Device pixels per logical pixel, noted at each render for the zoom buttons.
    scale: f32,
    error: Option<String>,
    tool: Tool,
    color_ix: usize,
    /// A colour from the picker, used instead of the swatch. Kept for this session only.
    ink_custom: Option<String>,
    /// The colour being dragged in the picker: shown, never written.
    ink_preview: Option<String>,
    ink_picker: Option<InkPicker>,
    /// The size of new text boxes in points; `None` for their own.
    text_pt: Option<u8>,
    /// The chosen size slot of the pen, the highlighter and the eraser.
    width_ix: [usize; 3],
    presets: InkPresets,
    /// The sizes last given to or taken from the shell.
    emitted_presets: InkPresets,
    width_popover: Option<WidthPopover>,
    /// Tracked by the popover's panel, to tell whether its slider holds the focus.
    popover_focus: FocusHandle,
    /// The popover closed since the last render.
    popover_closed: bool,
    /// Where each width dot's button was last painted.
    dot_rects: Rc<RefCell<[Bounds<Pixels>; 3]>>,
    /// Strokes drawn here that no page read has shown yet.
    pending: PendingStrokes,
    seen: own_ink::Seen,
    gesture: Option<Gesture>,
    /// The strokes picked in Select mode.
    selection: Option<Selection>,
    /// The pages area holds keyboard focus (Space, Delete, Escape) when no text box does.
    focus: FocusHandle,
    /// Focus anywhere in this view (ribbon, pages); hover only takes focus from inside it.
    view_focus: FocusHandle,
    /// Space is held: a drag pans the pages whatever the tool.
    space_down: bool,
    /// Each painted page card's bounds in window space, for turning pointer positions into page
    /// coordinates.
    page_bounds: Rc<RefCell<HashMap<String, Bounds<Pixels>>>>,
    scroll: ScrollHandle,
    scroll_anim: Option<ScrollAnim>,
    pending_scroll: Option<(String, bool)>,
    /// The place asked for by `open_at`, until it is on screen.
    reveal: Option<Reveal>,
    last_scroll_y: f32,
    paint_cache: HashMap<String, (u64, Rc<PagePaint>)>,
    /// The same, for the page strip's thumbnails (its own cache: no erased or dragged strokes).
    thumb_cache: HashMap<String, (u64, Rc<PagePaint>)>,
    ink_pictures: ink_pictures::Pictures,
    /// Whether the page thumbnail strip is open (the « toggle collapses it).
    strip_open: bool,
    narrow_strip: crate::narrow::Parked,
    touch: touch::Touch,
    eraser: Eraser,
    /// Undo and redo per notebook, over the last read of its tree.
    histories: HashMap<String, UndoHistory>,
    writes_in_flight: usize,
    replaying: bool,
    queued_replay: Option<bool>,
    /// The text box being edited (or [DRAFT_ID]), and the input that holds its text.
    editing: Option<String>,
    draft: Option<Draft>,
    input: Entity<InputState>,
    pending_edit_text: Option<String>,
    /// The notebook being renamed, and its input.
    renaming: Option<String>,
    rename_input: Entity<InputState>,
    pending_rename_text: Option<String>,
    /// A notebook or page whose delete was chosen once: it waits for a confirm.
    delete_armed: Option<String>,
    /// The right-click or long-press menu of a notebook row or page thumbnail.
    context_menu: Option<NbMenu>,
    /// A press on a row or thumbnail that becomes a menu if it is held.
    press: Option<PendingPress<NbTarget>>,
    /// A long press just opened the menu: the release that ends it is not a click.
    suppress_click: bool,
    /// Typed documents (`meta.format: "document"`) instead of handwritten notebooks.
    documents: bool,
    /// The address field of the Link mark, and the selection it will link.
    link_input: Entity<InputState>,
    link_entry: Option<crate::doc_editor::Sel>,
    pending_link_focus: bool,
    /// Titles of graph nodes and workspace docs that `[[cite:…]]` chips show.
    cite_titles: HashMap<String, String>,
    requested_titles: HashSet<String>,
    title_tasks: Vec<Task<()>>,
    /// The `[[` picker, its search field, and what it can list.
    picker: Option<Picker>,
    picker_input: Entity<InputState>,
    pending_picker_focus: bool,
    workspace_docs: Vec<(String, String)>,
    graph_hits: Vec<(String, String, String)>,
    picker_task: Option<Task<()>>,
    /// Annotate mode: a drag on the sheet inks into the margin instead of editing text.
    annotate: bool,
    /// Where each document block and the sheet were last painted, in window space.
    block_rects: Rc<RefCell<HashMap<String, Bounds<Pixels>>>>,
    /// The format bar's open popover, and where each popover button was last painted.
    doc_menu: Option<DocMenu>,
    bar_rects: Rc<RefCell<HashMap<&'static str, Bounds<Pixels>>>>,
    /// The bar buttons that did not fit the row, for the "more" menu drawn after the bar.
    bar_overflow: RefCell<Vec<AnyElement>>,
    /// Find and Replace: whether the bar is open, its two fields, and the hit in view.
    find_open: bool,
    find_input: Entity<InputState>,
    replace_input: Entity<InputState>,
    find_cur: usize,
    /// Text to put in the find field and the field to focus (true: Replace) when it next renders.
    pending_find: Option<(Option<String>, bool)>,
    /// What the last Replace did ("Replaced 3"), shown where the counter is until the query changes.
    find_note: Option<String>,
    /// The word and character count under the sheet.
    stats_open: bool,
    /// The document whose title is being edited in the header, in its own field.
    title_edit: Option<String>,
    title_input: Entity<InputState>,
    pending_title_text: Option<String>,
    /// The project takes edits again: the next render saves the fields that kept their text and
    /// have lost the focus. No blur will come for those.
    save_left_fields: bool,
    /// An export that has been asked for, waiting for what it reads to load.
    pending_export: Option<NotesExport>,
    /// The editor of a document: selection, undo and the save queue.
    ed: doc_edit::DocEd,
    pictures: pictures::PictureUi,
    emitted: NotebookSelection,
    select_last_page: bool,
    /// A notebook was asked for before the list was read: its title depends on the others'.
    create_when_listed: bool,
    list_gen: u64,
    pages_gen: u64,
    list_task: Option<Task<()>>,
    pages_task: Option<Task<()>>,
    refresh_again: bool,
    pdf: pdf::PdfViews,
}

/// A popover of the format bar.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum DocMenu {
    TextColor,
    Highlight,
    Font,
    Style,
    Align,
    More,
    Export,
}

impl DocMenu {
    fn id(self) -> &'static str {
        match self {
            DocMenu::TextColor => "doc-text-color",
            DocMenu::Highlight => "doc-highlight",
            DocMenu::Font => "doc-font",
            DocMenu::Style => "doc-style",
            DocMenu::Align => "doc-align",
            DocMenu::More => "doc-more",
            DocMenu::Export => "doc-export",
        }
    }
}

/// The `[[` picker over the block being edited: where it opened, the characters before the caret
/// (the picker replaces the two brackets), what is typed, and the highlighted row.
struct Picker {
    block: String,
    /// The caret, in scalars, right after the two brackets.
    caret: usize,
    query: String,
    selected: usize,
}

/// What a context menu acts on.
#[derive(Clone, Debug, PartialEq)]
enum NbTarget {
    Notebook(String),
    Page(String),
}

#[derive(Clone, Debug)]
struct NbMenu {
    target: NbTarget,
    position: Point<Pixels>,
}

impl NotebooksView {
    pub fn new(
        api: Option<Arc<ApiClient>>,
        project: String,
        selection: NotebookSelection,
        seed: Option<SceneResponse>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        Self::build(false, api, project, selection, seed, window, cx)
    }

    /// The Documents tab's own list: typed documents, edited as flowing text on a sheet.
    pub fn new_documents(
        api: Option<Arc<ApiClient>>,
        project: String,
        selection: NotebookSelection,
        seed: Option<SceneResponse>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        Self::build(true, api, project, selection, seed, window, cx)
    }

    fn build(
        documents: bool,
        api: Option<Arc<ApiClient>>,
        project: String,
        selection: NotebookSelection,
        seed: Option<SceneResponse>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let input = cx.new(|cx| InputState::new(window, cx).placeholder("Text"));
        cx.subscribe(&input, |view, _, ev: &InputEvent, cx| match ev {
            // The picker takes the focus; the box stays open for the colour it commits.
            InputEvent::Blur if view.ink_picker.is_some() => {}
            InputEvent::PressEnter { shift: false, .. } | InputEvent::Blur => {
                view.commit_edit(cx);
            }
            _ => {}
        })
        .detach();
        let link_input = cx.new(|cx| InputState::new(window, cx).placeholder("https://"));
        cx.subscribe_in(
            &link_input,
            window,
            |view, _, ev: &InputEvent, window, cx| {
                if let InputEvent::PressEnter { .. } = ev {
                    view.commit_link(window, cx);
                }
            },
        )
        .detach();
        let picker_input =
            cx.new(|cx| InputState::new(window, cx).placeholder("Link to a doc or graph node…"));
        cx.subscribe_in(
            &picker_input,
            window,
            |view, _, ev: &InputEvent, window, cx| match ev {
                InputEvent::Change => view.picker_query_changed(cx),
                InputEvent::PressEnter { .. } => view.pick_selected(window, cx),
                _ => {}
            },
        )
        .detach();
        let rename_input = cx.new(|cx| InputState::new(window, cx).placeholder("Notebook name"));
        cx.subscribe(&rename_input, |view, _, ev: &InputEvent, cx| match ev {
            InputEvent::PressEnter { .. } | InputEvent::Blur => view.commit_rename(cx),
            _ => {}
        })
        .detach();
        let find_input = cx.new(|cx| InputState::new(window, cx).placeholder("Find"));
        cx.subscribe_in(
            &find_input,
            window,
            |view, _, ev: &InputEvent, window, cx| match ev {
                InputEvent::Change => view.find_changed(window, cx),
                InputEvent::PressEnter { shift, .. } => view.find_step(!*shift, window, cx),
                _ => {}
            },
        )
        .detach();
        let replace_input = cx.new(|cx| InputState::new(window, cx).placeholder("Replace with"));
        cx.subscribe_in(
            &replace_input,
            window,
            |view, _, ev: &InputEvent, window, cx| {
                if let InputEvent::PressEnter { .. } = ev {
                    view.replace_current(window, cx);
                }
            },
        )
        .detach();
        let title_input = cx.new(|cx| InputState::new(window, cx).placeholder("Untitled document"));
        cx.subscribe(&title_input, |view, _, ev: &InputEvent, cx| match ev {
            InputEvent::PressEnter { .. } | InputEvent::Blur => view.commit_title(cx),
            _ => {}
        })
        .detach();
        let local = api.is_none().then(|| seed.unwrap_or_else(empty_scene));
        let mut view = Self {
            emitted: selection.clone(),
            state: if documents {
                NotebookState::for_documents(selection)
            } else {
                NotebookState::with_selection(selection)
            },
            documents,
            api,
            project,
            local,
            local_seq: 0,
            #[cfg(any(test, feature = "test-seams"))]
            held_writes: None,
            sidebar_open: true,
            sidebar_width: 240.0,
            editable: true,
            // A document is one sheet at 100%: its ink coordinates are page pixels.
            zoom: if documents { 1.0 } else { 0.9 },
            scale: 1.0,
            error: None,
            tool: Tool::Pen,
            color_ix: 0,
            ink_custom: None,
            ink_preview: None,
            ink_picker: None,
            text_pt: None,
            width_ix: [0; 3],
            presets: InkPresets::default(),
            emitted_presets: InkPresets::default(),
            width_popover: None,
            popover_focus: cx.focus_handle(),
            popover_closed: false,
            dot_rects: Rc::default(),
            pending: PendingStrokes::default(),
            seen: Default::default(),
            gesture: None,
            selection: None,
            focus: cx.focus_handle(),
            view_focus: cx.focus_handle(),
            space_down: false,
            page_bounds: Rc::default(),
            scroll: ScrollHandle::new(),
            scroll_anim: None,
            pending_scroll: None,
            reveal: None,
            last_scroll_y: 0.0,
            paint_cache: HashMap::new(),
            thumb_cache: HashMap::new(),
            ink_pictures: Default::default(),
            strip_open: true,
            narrow_strip: Default::default(),
            touch: Default::default(),
            eraser: Eraser::default(),
            histories: HashMap::new(),
            writes_in_flight: 0,
            replaying: false,
            queued_replay: None,
            editing: None,
            draft: None,
            input,
            link_input,
            link_entry: None,
            pending_link_focus: false,
            cite_titles: HashMap::new(),
            requested_titles: HashSet::new(),
            title_tasks: Vec::new(),
            picker: None,
            picker_input,
            pending_picker_focus: false,
            workspace_docs: Vec::new(),
            graph_hits: Vec::new(),
            picker_task: None,
            annotate: false,
            block_rects: Rc::default(),
            doc_menu: None,
            bar_rects: Rc::default(),
            bar_overflow: RefCell::default(),
            find_open: false,
            find_input,
            replace_input,
            find_cur: 0,
            pending_find: None,
            find_note: None,
            stats_open: true,
            title_edit: None,
            save_left_fields: false,
            title_input,
            pending_title_text: None,
            pending_edit_text: None,
            pending_export: None,
            ed: doc_edit::DocEd::new(cx.focus_handle()),
            pictures: pictures::PictureUi::new(window, cx),
            renaming: None,
            rename_input,
            pending_rename_text: None,
            delete_armed: None,
            context_menu: None,
            press: None,
            suppress_click: false,
            select_last_page: false,
            create_when_listed: false,
            list_gen: 0,
            pages_gen: 0,
            list_task: None,
            pages_task: None,
            refresh_again: false,
            pdf: pdf::PdfViews::new(),
        };
        if view.local.is_some() {
            view.reapply_local();
            view.emitted = view.state.selection.clone();
        } else {
            view.refresh(cx);
        }
        view.pending_scroll = view.state.selection.page.clone().map(|p| (p, false));
        cx.on_release(|view, cx| {
            for image in view.ink_pictures.borrow_mut().drain() {
                cx.drop_image(image, None);
            }
            for image in view.pdf.cache.drain() {
                cx.drop_image(image, None);
            }
        })
        .detach();
        view
    }

    pub fn state(&self) -> &NotebookState {
        &self.state
    }

    pub fn zoom(&self) -> f32 {
        self.zoom
    }

    /// The tool in force: Select whatever was chosen while the project is read only.
    pub fn tool(&self) -> Tool {
        self.active_tool()
    }

    /// Index of the chosen colour swatch and width preset.
    pub fn nib_choice(&self) -> (usize, usize) {
        (self.color_ix, self.chosen_width(self.active_tool()))
    }

    /// How far the page column is scrolled, in screen px.
    pub fn scroll_top(&self) -> f32 {
        self.scroll_y()
    }

    /// The sizes the width dots offer.
    pub fn ink_presets(&self) -> InkPresets {
        self.presets
    }

    /// Takes the saved sizes. For creating the view (and tests) only: a later call would overwrite a
    /// slider being dragged.
    pub fn set_ink_presets(&mut self, presets: InkPresets, cx: &mut Context<Self>) {
        self.presets = presets;
        self.emitted_presets = presets;
        cx.notify();
    }

    pub fn can_undo(&self) -> bool {
        self.history().is_some_and(UndoHistory::can_undo)
    }

    pub fn can_redo(&self) -> bool {
        self.history().is_some_and(UndoHistory::can_redo)
    }

    fn history(&self) -> Option<&UndoHistory> {
        self.histories
            .get(self.state.selection.notebook.as_deref()?)
    }

    /// The tool in force: a read-only project can only look.
    fn active_tool(&self) -> Tool {
        if self.editable {
            self.tool
        } else {
            Tool::Select
        }
    }

    pub fn set_sidebar(&mut self, open: bool, width: f32, cx: &mut Context<Self>) {
        let width = if width.is_finite() { width } else { 240.0 };
        if self.sidebar_open != open || (self.sidebar_width - width).abs() > 0.5 {
            self.sidebar_open = open;
            self.sidebar_width = width;
            cx.notify();
        }
    }

    pub fn set_editable(&mut self, editable: bool, cx: &mut Context<Self>) {
        if self.editable != editable {
            self.editable = editable;
            if !editable {
                self.close_width_popover(cx);
                self.ink_picker = None;
                self.ink_preview = None;
                self.gesture = None;
                self.delete_armed = None;
                // Typed text stays in its field until it can be saved; an untouched field closes.
                if !self.box_typed_in(cx) {
                    self.cancel_edit(cx);
                }
                if !self.rename_typed_in(cx) {
                    self.cancel_rename(cx);
                }
                if !self.title_typed_in(cx) {
                    self.cancel_title(cx);
                }
                if !self.description_typed_in(cx) {
                    self.pictures.describing = None;
                }
            } else {
                self.save_left_fields = true;
            }
            cx.notify();
        }
    }

    pub fn set_tool(&mut self, tool: Tool, cx: &mut Context<Self>) {
        if tool.mutates() && !self.editable {
            return;
        }
        if self.tool != tool {
            self.close_width_popover(cx);
            self.ink_picker = None;
            self.ink_preview = None;
            self.commit_edit(cx);
            self.gesture = None;
            self.selection = None;
            self.tool = tool;
            cx.notify();
        }
    }

    // ---- Reading ----------------------------------------------------------------------------

    fn reapply_local(&mut self) {
        let Some(local) = self.local.as_ref() else {
            return;
        };
        self.state.apply_list(local);
        if let Some(nb) = self.state.selection.notebook.clone() {
            // Edits not saved yet are the truth of an open document; the scene catches up.
            if !(self.documents && self.ed.dirty && self.ed.notebook == nb)
                && self.state.apply_pages(&nb, local)
            {
                self.pending
                    .merge(&mut self.state.pages, local, self.pages_gen);
            }
        }
        self.drop_missing_reveal();
        self.after_pages_applied();
    }

    /// Reads the notebook list, then the open notebook's pages. A request made while one is in
    /// flight runs once more when it ends, so a change is never missed.
    pub fn refresh(&mut self, cx: &mut Context<Self>) {
        let Some(api) = self.api.clone() else {
            return;
        };
        if self.list_task.is_some() {
            self.refresh_again = true;
            return;
        }
        // A page that could not be loaded may have arrived since.
        self.pdf.cache.retry_failed();
        self.list_gen += 1;
        let gen = self.list_gen;
        self.seen.list_read_starts();
        let project = self.project.clone();
        let api_call = Arc::clone(&api);
        let Some(job) =
            api.spawn_future(async move { own_ink::read_list(&api_call, &project).await })
        else {
            return;
        };
        let abort = AbortOnDrop(job.abort_handle());
        self.list_task = Some(cx.spawn(async move |this, cx| {
            let _abort = abort;
            let result = job.await.unwrap_or_else(|e| Err(e.to_string()));
            let _ = this.update(cx, |view, cx| {
                view.list_task = None;
                if gen == view.list_gen {
                    match result {
                        Ok((resp, revision)) => {
                            view.state.apply_list(&resp);
                            view.seen.list_applied(revision);
                            view.error = None;
                            view.drop_missing_reveal();
                            view.emit_selection(cx);
                            view.fetch_pages(cx);
                            if std::mem::take(&mut view.create_when_listed) {
                                view.create_notebook(cx);
                            }
                        }
                        Err(e) => {
                            view.create_when_listed = false;
                            view.state.fail(e);
                        }
                    }
                }
                if std::mem::take(&mut view.refresh_again) {
                    view.refresh(cx);
                }
                cx.notify();
            });
        }));
    }

    fn fetch_pages(&mut self, cx: &mut Context<Self>) {
        let (Some(api), Some(notebook)) = (self.api.clone(), self.state.selection.notebook.clone())
        else {
            return;
        };
        self.pages_gen += 1;
        let gen = self.pages_gen;
        let epoch = self.ed.epoch;
        self.seen.pages_read_starts();
        let project = self.project.clone();
        let api_call = Arc::clone(&api);
        let nb = notebook.clone();
        let Some(job) =
            api.spawn_future(async move { own_ink::read_pages(&api_call, &project, &nb).await })
        else {
            return;
        };
        let abort = AbortOnDrop(job.abort_handle());
        self.pages_task = Some(cx.spawn(async move |this, cx| {
            let _abort = abort;
            let result = job.await.unwrap_or_else(|e| Err(e.to_string()));
            let _ = this.update(cx, |view, cx| {
                let revision = result.as_ref().ok().and_then(|(_, r)| *r);
                let result = result.map(|(scene, _)| scene);
                view.pages_arrived(gen, epoch, &notebook, result, revision, cx);
            });
        }));
    }

    /// Takes the answer of page read `gen`; an answer that a newer read has overtaken is dropped.
    fn pages_arrived(
        &mut self,
        gen: u64,
        epoch: u64,
        notebook: &str,
        result: Result<SceneResponse, String>,
        revision: Option<u64>,
        cx: &mut Context<Self>,
    ) {
        if gen != self.pages_gen {
            return;
        }
        self.pages_task = None;
        match result {
            Ok(resp) => {
                // A read that began before an edit would put the older text back.
                let stale = self.documents
                    && (self.ed.busy() || self.ed.epoch != epoch)
                    && self.ed.notebook == notebook
                    && !self.ed.page.is_empty();
                self.ed.skipped_read |= stale;
                if stale && !self.ed.busy() {
                    self.ed_settled(cx);
                }
                if !stale && self.state.apply_pages(notebook, &resp) {
                    self.pending.merge(&mut self.state.pages, &resp, gen);
                    self.seen.pages_applied(notebook, revision);
                    self.after_pages_applied();
                    self.emit_selection(cx);
                }
            }
            Err(e) => self.error = Some(format!("Could not load pages: {e}")),
        }
        if let Some(undo) = self.queued_replay.take() {
            self.replay(undo, cx);
        }
        cx.notify();
    }

    /// Follows up a read: selects a page just created, and lets go of what is no longer there.
    fn after_pages_applied(&mut self) {
        // A scroll on its way to a page that is gone goes to the open page instead.
        if self
            .scroll_anim
            .as_ref()
            .is_some_and(|a| !self.state.pages.iter().any(|p| p.id == a.page))
        {
            self.scroll_anim = None;
            self.pending_scroll = self.state.selection.page.clone().map(|p| (p, true));
        }
        if std::mem::take(&mut self.select_last_page) {
            if let Some(id) = self.state.pages.last().map(|p| p.id.clone()) {
                self.state.select_page(&id);
                self.pending_scroll = Some((id, true));
            }
        }
        if self.documents
            && (!self.ed.busy()
                || self
                    .state
                    .pages
                    .first()
                    .is_some_and(|p| p.id != self.ed.page))
        {
            self.ed_rebase();
        }
        self.show_imported_page();
        self.reveal_page();
        self.eraser.prune(&self.state.pages);
        if let Some(sel) = self.selection.as_mut() {
            let pages = &self.state.pages;
            sel.ids.retain(|id| {
                pages
                    .iter()
                    .filter(|p| p.id == sel.page)
                    .any(|p| p.strokes.iter().any(|s| &s.id == id))
            });
        }
        if self.selection.as_ref().is_some_and(|s| s.ids.is_empty()) {
            self.selection = None;
        }
        if let Some(id) = &self.editing {
            if id != DRAFT_ID && self.state.block(id).is_none() {
                self.editing = None;
            }
        }
    }

    fn emit_selection(&mut self, cx: &mut Context<Self>) {
        if self.emitted != self.state.selection {
            self.emitted = self.state.selection.clone();
            cx.emit(NotebookSelectionChanged(self.emitted.clone()));
        }
    }

    // ---- Writing ----------------------------------------------------------------------------

    /// A write that is not an undo step (notebook and page management).
    fn write(&mut self, ops: Value, after: After, cx: &mut Context<Self>) {
        self.write_with(ops, after, false, cx);
    }

    /// A write of page content: ink, erasing, text, template. Undo and redo replay it.
    fn write_recorded(&mut self, ops: Value, after: After, cx: &mut Context<Self>) {
        self.write_with(ops, after, true, cx);
    }

    /// Captures the inverse of ops against the last read, before they are applied.
    fn capture(&mut self, groups: &[Value]) -> Option<(String, Vec<Pending>)> {
        let nb = self.state.selection.notebook.clone()?;
        let scene = self.local.as_ref().or(self.state.scene.as_ref())?;
        let history = self.histories.entry(nb.clone()).or_default();
        let steps = crate::notebooks_model::capture_steps(history, scene, groups);
        (!steps.is_empty()).then_some((nb, steps))
    }

    fn record(
        &mut self,
        pending: Option<(String, Vec<Pending>)>,
        created: &[cboard_core::undo::CreatedNode],
    ) {
        if let Some((nb, steps)) = pending {
            if let Some(history) = self.histories.get_mut(&nb) {
                crate::notebooks_model::record_steps(history, steps, created);
            }
        }
    }

    fn write_with(&mut self, ops: Value, after: After, record: bool, cx: &mut Context<Self>) {
        self.write_groups(vec![ops], after, record, cx);
    }

    fn write_groups(
        &mut self,
        groups: Vec<Value>,
        after: After,
        record: bool,
        cx: &mut Context<Self>,
    ) {
        if !self.editable {
            self.fail_stroke(&after);
            self.error = Some("This project is read only.".to_owned());
            cx.notify();
            return;
        }
        let pending = if record { self.capture(&groups) } else { None };
        let ops = match groups.len() {
            1 => groups.into_iter().next().unwrap_or_default(),
            _ => Value::Array(
                groups
                    .into_iter()
                    .flat_map(|g| match g {
                        Value::Array(ops) => ops,
                        one => vec![one],
                    })
                    .collect(),
            ),
        };
        #[cfg(any(test, feature = "test-seams"))]
        if let Some(held) = self.held_writes.as_mut() {
            held.push_back(HeldWrite {
                ops,
                after,
                pending,
            });
            self.writes_in_flight += 1;
            cx.notify();
            return;
        }
        if let Some(local) = self.local.as_mut() {
            match apply_local_ordered(local, &ops, &mut self.local_seq) {
                Ok(created) => {
                    self.record(pending, &created);
                    let named: HashMap<String, String> = created
                        .into_iter()
                        .filter_map(|c| Some((c.client_id?, c.node_id)))
                        .collect();
                    self.reapply_local_after(after, |c| named.get(c).cloned());
                    self.emit_selection(cx);
                }
                Err(e) => {
                    if let After::Erase(ids) = &after {
                        self.eraser.forget(ids);
                    }
                    self.fail_stroke(&after);
                    self.error = Some(e);
                }
            }
            cx.notify();
            return;
        }
        let Some(api) = self.api.clone() else {
            self.fail_stroke(&after);
            return;
        };
        let project = self.project.clone();
        let api_call = Arc::clone(&api);
        let sent = ops.clone();
        let Some(job) =
            api.spawn_write(async move { api_call.write_scene_ops(&project, ops).await })
        else {
            self.fail_stroke(&after);
            return;
        };
        self.writes_in_flight += 1;
        // The write itself is not aborted when the view goes away: it only stops waiting for it.
        // Detached: a task dropped by the next write would lose this write's follow-up (the undo
        // record, the read-back), and the counter below would never come down.
        cx.spawn(async move |this, cx| {
            let result = job.await.unwrap_or_else(|e| Err(e.to_string()));
            let _ = this.update(cx, |view, cx| {
                let revisions = result
                    .as_ref()
                    .ok()
                    .and_then(|r| r.previous_revision.zip(r.revision));
                let created = result.map(|r| crate::scene::created_nodes_from_reply(&r));
                view.write_answered(&after, pending, &sent, revisions, created, cx);
            });
        })
        .detach();
    }

    /// Takes the server's answer to one write: the nodes it created, or why it failed.
    fn write_answered(
        &mut self,
        after: &After,
        pending: Option<(String, Vec<Pending>)>,
        sent: &Value,
        revisions: Option<(u64, u64)>,
        result: Result<Vec<cboard_core::undo::CreatedNode>, String>,
        cx: &mut Context<Self>,
    ) {
        self.writes_in_flight = self.writes_in_flight.saturating_sub(1);
        match result {
            Ok(created) => {
                match after {
                    After::OpenNotebook => {
                        let nb = created
                            .iter()
                            .find(|c| c.client_id.as_deref() == Some("nb"));
                        if let Some(c) = nb {
                            self.state.open_created(c.node_id.clone());
                        }
                    }
                    After::ShowNewPage => self.select_last_page = true,
                    After::Stroke(key) => self.pending.confirm(key, self.pages_gen),
                    After::Nothing | After::Erase(_) => {}
                }
                self.record(pending, &created);
                self.emit_selection(cx);
                let ink = matches!(after, After::Stroke(_) | After::Erase(_) | After::Nothing);
                if ink && self.apply_own(sent, &created, revisions, cx) {
                    cx.notify();
                    return;
                }
            }
            Err(e) => {
                if let After::Erase(ids) = after {
                    self.eraser.forget(ids);
                }
                self.fail_stroke(after);
                self.error = Some(format!("Could not save: {e}"));
            }
        }
        // Read back either way: after a failure this replaces the optimistic edit.
        self.refresh(cx);
        cx.notify();
    }

    /// Takes the shown stroke of a write that will not be saved off the page.
    fn fail_stroke(&mut self, after: &After) {
        if let After::Stroke(key) = after {
            self.pending.fail(&mut self.state.pages, key);
        }
    }

    fn reapply_local_after(&mut self, after: After, created: impl Fn(&str) -> Option<String>) {
        match after {
            After::OpenNotebook => {
                if let Some(id) = created("nb") {
                    self.state.open_created(id);
                }
            }
            After::ShowNewPage => self.select_last_page = true,
            // Local reads have no newer number to tell them by: the reload that follows is the truth.
            After::Stroke(key) => self.pending.forget(&key),
            After::Nothing | After::Erase(_) => {}
        }
        self.reapply_local();
    }

    // ---- Undo and redo ----------------------------------------------------------------------

    pub fn undo(&mut self, cx: &mut Context<Self>) {
        self.replay(true, cx);
    }

    pub fn redo(&mut self, cx: &mut Context<Self>) {
        self.replay(false, cx);
    }

    /// Sends the inverse (or the repeat) of the last recorded edit. One replay runs at a time, and
    /// it waits for the writes and reads in flight so it checks the scene its edit produced.
    fn replay(&mut self, undo: bool, cx: &mut Context<Self>) {
        if !self.editable || self.replaying {
            return;
        }
        self.commit_edit(cx);
        self.selection = None;
        let Some(nb) = self.state.selection.notebook.clone() else {
            return;
        };
        if self.writes_in_flight > 0
            || self.list_task.is_some()
            || self.pages_task.is_some()
            || self.refresh_again
        {
            self.queued_replay = Some(undo);
            return;
        }
        let Some(scene) = self.local.as_ref().or(self.state.scene.as_ref()) else {
            return;
        };
        let history = self.histories.entry(nb.clone()).or_default();
        let snapshot = SceneView(scene);
        let replay = match if undo {
            history.undo(&snapshot)
        } else {
            history.redo(&snapshot)
        } {
            Ok(Some(replay)) => replay,
            Ok(None) => return,
            Err(e) => {
                self.error = Some(format!(
                    "Could not {}: {e}",
                    if undo { "undo" } else { "redo" }
                ));
                cx.notify();
                return;
            }
        };
        let Ok(ops) = serde_json::to_value(&replay.ops) else {
            return;
        };
        if let Some(local) = self.local.as_mut() {
            match apply_local_ordered(local, &ops, &mut self.local_seq) {
                Ok(created) => {
                    if let Some(h) = self.histories.get_mut(&nb) {
                        h.resolve(&replay, &created);
                    }
                    self.reapply_local();
                }
                Err(e) => {
                    if let Some(h) = self.histories.get_mut(&nb) {
                        if undo {
                            h.cancel_undo();
                        } else {
                            h.cancel_redo();
                        }
                    }
                    self.error = Some(e);
                }
            }
            cx.notify();
            return;
        }
        let Some(api) = self.api.clone() else {
            return;
        };
        let project = self.project.clone();
        let api_call = Arc::clone(&api);
        let Some(job) =
            api.spawn_write(async move { api_call.write_scene_ops(&project, ops).await })
        else {
            return;
        };
        self.replaying = true;
        self.writes_in_flight += 1;
        cx.spawn(async move |this, cx| {
            let result = job.await.unwrap_or_else(|e| Err(e.to_string()));
            let _ = this.update(cx, |view, cx| {
                view.replaying = false;
                view.writes_in_flight = view.writes_in_flight.saturating_sub(1);
                if let Some(h) = view.histories.get_mut(&nb) {
                    match &result {
                        Ok(reply) => {
                            h.resolve(&replay, &crate::scene::created_nodes_from_reply(reply))
                        }
                        Err(_) if undo => h.cancel_undo(),
                        Err(_) => h.cancel_redo(),
                    }
                }
                if let Err(e) = result {
                    view.error = Some(format!("Could not save: {e}"));
                }
                view.refresh(cx);
                cx.notify();
            });
        })
        .detach();
    }

    // ---- Actions ----------------------------------------------------------------------------

    pub fn create_notebook(&mut self, cx: &mut Context<Self>) {
        if self.state.load != LoadState::Ready {
            self.create_when_listed = true;
            if self.list_task.is_none() {
                self.state.load = LoadState::Loading;
                self.refresh(cx);
            }
            cx.notify();
            return;
        }
        if self.documents {
            // The open document's edits go first: opening the new one drops what is unsaved.
            self.commit_edit(cx);
            if self.ed.in_flight {
                self.ed.create_after = true;
                return;
            }
        }
        let title = self.state.next_notebook_title();
        let ops = if self.documents {
            crate::notebooks_model::create_document_ops(&title)
        } else {
            create_notebook_ops(&title)
        };
        self.write(ops, After::OpenNotebook, cx);
    }

    /// Work the server has not got yet: a write without an answer, or edits of a document.
    pub fn unsaved(&self) -> bool {
        self.writes_in_flight > 0 || (self.documents && self.ed.busy())
    }

    /// The text box being edited holds something to save.
    fn box_typed_in(&self, cx: &gpui_kit::App) -> bool {
        if self.pending_edit_text.is_some() {
            return false;
        }
        match self.editing.as_deref() {
            None => false,
            Some(DRAFT_ID) => !self.edit_value(cx).trim().is_empty(),
            Some(id) => self
                .state
                .block(id)
                .is_some_and(|b| edit_block_ops(b, &self.edit_value(cx)).is_some()),
        }
    }

    /// The write that renames the notebook in the list, if its field holds a new name.
    fn pending_rename(&self, cx: &gpui_kit::App) -> Option<(String, String, Value)> {
        let id = self.renaming.as_deref()?;
        let title = self.rename_input.read(cx).value().to_string();
        let current = self
            .state
            .list
            .iter()
            .find(|n| n.id == id)
            .map_or("", |n| &n.title);
        let ops = rename_ops(id, current, &title)?;
        Some((id.to_owned(), title, ops))
    }

    fn rename_typed_in(&self, cx: &gpui_kit::App) -> bool {
        self.pending_rename_text.is_none() && self.pending_rename(cx).is_some()
    }

    /// The write that renames the document in the header, if its field holds a new name.
    fn pending_title(&self, cx: &gpui_kit::App) -> Option<(String, String, Value)> {
        let id = self.title_edit.as_deref()?;
        let doc = self.state.list.iter().find(|n| n.id == id)?;
        let title = self.title_input.read(cx).value().to_string();
        let ops = rename_ops(&doc.id, &doc.title, &title)?;
        Some((doc.id.clone(), title, ops))
    }

    fn title_typed_in(&self, cx: &gpui_kit::App) -> bool {
        self.pending_title_text.is_none() && self.pending_title(cx).is_some()
    }

    /// Edits that belong to the open notebook and would be lost by opening another one.
    fn open_edits_refused(&self, cx: &gpui_kit::App) -> bool {
        !self.editable
            && (self.box_typed_in(cx)
                || self.title_typed_in(cx)
                || (self.documents && (self.ed.dirty || self.description_typed_in(cx))))
    }

    /// Typed here, in a project that does not take edits now: waiting will not save it.
    pub fn edits_refused(&self, cx: &gpui_kit::App) -> bool {
        self.open_edits_refused(cx) || (!self.editable && self.rename_typed_in(cx))
    }

    /// Saves what is being typed anywhere in the view, as leaving each field would.
    pub fn commit_all(&mut self, cx: &mut Context<Self>) {
        self.commit_edit(cx);
        self.commit_rename(cx);
        self.commit_title(cx);
        self.save_description(cx);
    }

    /// Opens a notebook or document at one of its pages or text blocks, once they are loaded.
    pub fn open_at(
        &mut self,
        id: &str,
        page: Option<String>,
        block: Option<String>,
        cx: &mut Context<Self>,
    ) {
        self.reveal = Some(Reveal {
            notebook: id.to_owned(),
            page,
            block,
            frames: 0,
        });
        self.select_notebook(id, cx);
        // Deleted, or made since the list was read: only a new read can tell.
        if !self.state.list.iter().any(|n| n.id == id) {
            self.refresh(cx);
        }
        // Saving only delays the switch; text that cannot be saved prevents it.
        if self.state.selection.notebook.as_deref() != Some(id) && self.ed.switch_to.is_none() {
            self.reveal = None;
        }
        self.reveal_page();
        self.emit_selection(cx);
        cx.notify();
    }

    fn drop_missing_reveal(&mut self) {
        let open = self.state.selection.notebook.as_deref();
        let missing = |r: &Reveal| {
            open != Some(r.notebook.as_str()) && !self.state.list.iter().any(|n| n.id == r.notebook)
        };
        if self.reveal.as_ref().is_some_and(missing) {
            self.reveal = None;
            let what = if self.documents {
                "document"
            } else {
                "notebook"
            };
            self.error = Some(format!("That {what} is no longer here."));
        }
    }

    /// Selects the page asked for; its text block follows when it has been painted.
    fn reveal_page(&mut self) {
        let Some(reveal) = &self.reveal else { return };
        if self.state.selection.notebook.as_ref() != Some(&reveal.notebook)
            || self.state.pages.is_empty()
        {
            return;
        }
        let has = |p: &&Page| {
            p.blocks
                .iter()
                .any(|b| Some(&b.id) == reveal.block.as_ref())
        };
        let of_block = self.state.pages.iter().find(has).map(|p| p.id.clone());
        let page = of_block.clone().or_else(|| reveal.page.clone());
        if of_block.is_none() {
            self.reveal = None;
        }
        if let Some(page) = page.filter(|id| self.page(id).is_some()) {
            self.state.select_page(&page);
            self.pending_scroll = Some((page, false));
        }
    }

    fn block_to_reveal(&self) -> Option<String> {
        let reveal = self.reveal.as_ref()?;
        let open = self.state.selection.notebook.as_ref() == Some(&reveal.notebook);
        if !open || self.state.pages.is_empty() {
            return None;
        }
        reveal.block.clone()
    }

    /// Scrolls to the text block asked for, one frame after its page.
    fn reveal_block(&mut self, window: &mut Window) {
        let Some(block) = self.block_to_reveal() else {
            return;
        };
        let paged = !self.documents && self.pending_scroll.is_some();
        match self.block_top(&block).filter(|_| !paged) {
            Some(top) => {
                self.reveal = None;
                self.scroll_into_view(top);
            }
            None => {
                // One that never shows must not keep the window drawing.
                self.reveal = self.reveal.take().filter(|r| r.frames < 120);
                if let Some(reveal) = &mut self.reveal {
                    reveal.frames += 1;
                    window.request_animation_frame();
                }
            }
        }
    }

    /// Where a painted text block starts, in window space.
    fn block_top(&self, id: &str) -> Option<Pixels> {
        if self.documents {
            return self.block_rects.borrow().get(id).map(|r| r.top());
        }
        let page = self
            .state
            .pages
            .iter()
            .find(|p| p.blocks.iter().any(|b| b.id == id))?;
        let y = page.blocks.iter().find(|b| b.id == id)?.y.unwrap_or(0.0);
        let bounds = *self.page_bounds.borrow().get(&page.id)?;
        Some(bounds.top() + px(y as f32 * self.zoom))
    }

    pub fn select_notebook(&mut self, id: &str, cx: &mut Context<Self>) {
        self.reveal = self.reveal.take().filter(|r| r.notebook == id);
        self.commit_edit(cx);
        self.save_description(cx);
        self.commit_title(cx);
        if self.state.selection.notebook.as_deref() != Some(id) && self.open_edits_refused(cx) {
            self.error = Some(
                "Your last changes here are not saved, and this project takes no edits now."
                    .to_owned(),
            );
            cx.notify();
            return;
        }
        if self.documents && self.ed.in_flight {
            // Edits are still on their way to the server: this document stays up until they land.
            self.ed.switch_to = Some(id.to_owned());
            return;
        }
        self.delete_armed = None;
        if self.state.select_notebook(id) {
            if self.local.is_some() {
                self.reapply_local();
            } else {
                self.fetch_pages(cx);
            }
            self.pending_scroll = self.state.selection.page.clone().map(|p| (p, false));
            self.emit_selection(cx);
        }
        cx.notify();
    }

    /// Opens a page from the rail: scrolls the column to it.
    pub fn select_page(&mut self, id: &str, cx: &mut Context<Self>) {
        self.commit_edit(cx);
        self.reveal = None;
        if self.state.select_page(id) {
            self.emit_selection(cx);
        }
        self.pending_scroll = Some((id.to_owned(), true));
        cx.notify();
    }

    fn step_page(&mut self, delta: isize, cx: &mut Context<Self>) {
        let Some(i) = self.state.selected_page_index() else {
            return;
        };
        let next = i as isize + delta;
        if let Some(id) = usize::try_from(next)
            .ok()
            .and_then(|n| self.state.pages.get(n))
            .map(|p| p.id.clone())
        {
            self.select_page(&id, cx);
        }
    }

    pub fn add_page(&mut self, cx: &mut Context<Self>) {
        if let Some(nb) = self.state.selection.notebook.clone() {
            self.write(add_page_ops(&nb), After::ShowNewPage, cx);
        }
    }

    /// Sets the active page's template.
    pub fn set_template(&mut self, template: PageTemplate, cx: &mut Context<Self>) {
        let ops = self
            .state
            .selected_page()
            .filter(|p| p.pdf.is_none())
            .and_then(|p| set_template_ops(p, template));
        if let Some(ops) = ops {
            self.write_recorded(ops, After::Nothing, cx);
        }
    }

    /// Zooms by `factor` about the pointer (Ctrl + wheel, or a trackpad pinch): the spot of
    /// the pages under it stays under it.
    fn zoom_at_pointer(&mut self, factor: f64, pos: Point<Pixels>, cx: &mut Context<Self>) {
        if !factor.is_finite() {
            return;
        }
        let old = self.zoom;
        let new = ((f64::from(old) * factor) as f32).clamp(ZOOM_MIN, ZOOM_MAX);
        if (new - old).abs() < 1e-4 {
            return;
        }
        let b = self.scroll.bounds();
        let o = self.scroll.offset();
        let (vw, vh): (f32, f32) = (b.size.width.into(), b.size.height.into());
        let (pointer_x, pointer_y): (f32, f32) =
            ((pos.x - b.origin.x).into(), (pos.y - b.origin.y).into());
        let (ox, oy): (f32, f32) = (o.x.into(), o.y.into());
        let max_y = (content_height(&page_layout(&self.state.pages, new)) - vh).max(0.0);
        let ny = zoom_anchored_offset(oy, pointer_y, old, new).clamp(-max_y, 0.0);
        let widest = self
            .state
            .pages
            .iter()
            .map(|pg| pg.w)
            .fold(0.0_f64, f64::max) as f32;
        let content_w = widest * new + 2.0 * crate::notebooks_model::PAGE_PAD;
        let nx = if content_w > vw {
            zoom_anchored_offset(ox, pointer_x, old, new).clamp(-(content_w - vw), 0.0)
        } else {
            0.0
        };
        self.zoom = new;
        self.paint_cache.clear();
        self.scroll_anim = None;
        self.pending_scroll = None;
        self.scroll.set_offset(point(px(nx), px(ny)));
        cx.notify();
    }

    /// Fit-width: the widest page across the pages area.
    fn fit_width(&mut self, cx: &mut Context<Self>) {
        let avail: f32 = self.scroll.bounds().size.width.into();
        let widest = self
            .state
            .pages
            .iter()
            .map(|pg| pg.w)
            .fold(0.0_f64, f64::max);
        let avail = f64::from(avail - 2.0 * crate::notebooks_model::PAGE_PAD);
        if widest > 0.0 && avail > 0.0 {
            self.set_zoom(crisp_fit(fit_zoom(avail, widest), self.scale) as f32, cx);
        }
    }

    /// The - and + buttons: the next zoom at which the page ruling lands on whole pixels.
    fn step_zoom_button(&mut self, dir: i32, cx: &mut Context<Self>) {
        let z = step_zoom_crisp(f64::from(self.zoom), dir, self.scale);
        self.set_zoom(z as f32, cx);
    }

    fn set_zoom(&mut self, zoom: f32, cx: &mut Context<Self>) {
        // Keep the active page in view: its position in the column changes with the zoom.
        let keep = self.state.selection.page.clone().map(|p| (p, false));
        self.zoom = zoom.clamp(ZOOM_MIN, ZOOM_MAX);
        self.paint_cache.clear();
        self.pending_scroll = keep;
        cx.notify();
    }

    /// Takes what the last view of this tab left. For creating the view only.
    pub fn set_ink_session(&mut self, session: InkSession, cx: &mut Context<Self>) {
        self.ink_custom = session.custom;
        self.text_pt = session.text_pt;
        cx.notify();
    }

    pub fn ink_session(&self) -> InkSession {
        InkSession {
            custom: self.ink_custom.clone(),
            text_pt: self.text_pt,
        }
    }

    fn emit_ink_session(&self, cx: &mut Context<Self>) {
        cx.emit(InkSessionChanged(self.ink_session()));
    }

    pub fn pick_color(&mut self, ix: usize, cx: &mut Context<Self>) {
        self.color_ix = ix.min(INK_COLORS.len() - 1);
        self.ink_custom = None;
        self.emit_ink_session(cx);
        // With a saved text box open, a swatch recolors it.
        if let Some(id) = self.editing.clone().filter(|id| id != DRAFT_ID) {
            if let Some(ops) = recolor_ops(&id, INK_COLORS[self.color_ix]) {
                self.show_block_color(&id, INK_COLORS[self.color_ix]);
                self.write_recorded(ops, After::Nothing, cx);
            }
        }
        cx.notify();
    }

    /// Shows a text box's new colour before the server's read confirms it.
    fn show_block_color(&mut self, id: &str, color: &str) {
        self.state
            .block_colors
            .insert(id.to_owned(), color.to_owned());
    }

    /// The colour new ink takes.
    fn ink_color(&self) -> String {
        self.ink_custom
            .clone()
            .unwrap_or_else(|| INK_COLORS[self.color_ix].to_owned())
    }

    fn open_ink_picker(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.editable {
            return;
        }
        self.close_width_popover(cx);
        let mode = if Theme::global(cx).is_dark() {
            AppThemeMode::AshDark
        } else {
            AppThemeMode::Light
        };
        let ink = self.ink_color();
        let view = cx.new(|cx| {
            let mut picker = ColorPickerView::new(mode, window, cx);
            picker.set_title("Ink colour", cx);
            picker.set_color(Some(&ink), false, false, Some(window), cx);
            picker.hide_eyedropper();
            picker
        });
        let events = cx.subscribe_in(&view, window, |this, _, ev, window, cx| match ev {
            ColorPickerEvent::Close => this.close_ink_picker(window, cx),
            ev => this.ink_picker_event(ev, cx),
        });
        self.ink_picker = Some(InkPicker {
            view,
            _events: events,
        });
        cx.notify();
    }

    fn close_ink_picker(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.ink_picker = None;
        self.ink_preview = None;
        if self.editing.is_some() {
            self.input.focus_handle(cx).focus(window, cx);
        }
        cx.notify();
    }

    fn ink_picker_event(&mut self, ev: &ColorPickerEvent, cx: &mut Context<Self>) {
        if !self.editable {
            return;
        }
        match ev {
            ColorPickerEvent::Preview(c) if valid_color(c) => {
                self.ink_preview = Some(c.clone());
            }
            ColorPickerEvent::Commit(c) if valid_color(c) => {
                self.ink_preview = None;
                self.ink_custom = Some(c.clone());
                self.emit_ink_session(cx);
                let open = self.editing.clone().filter(|id| id != DRAFT_ID);
                if let Some(id) = open.filter(|id| self.state.block_colors.get(id) != Some(c)) {
                    if let Some(ops) = recolor_ops(&id, c) {
                        self.show_block_color(&id, c);
                        self.write_recorded(ops, After::Nothing, cx);
                    }
                }
            }
            _ => {}
        }
        cx.notify();
    }

    /// The saved text box that is being typed in.
    fn open_box(&self) -> Option<&Block> {
        self.editing.as_deref().and_then(|id| self.state.block(id))
    }

    /// The size the text size control shows, in points.
    fn text_size_now(&self) -> i32 {
        match self.open_box() {
            Some(b) => b.look.size.map_or_else(
                || (box_text_px(b.kind, b.level) * 0.75).round() as i32,
                i32::from,
            ),
            None => self.text_pt.map_or(BOX_PT, i32::from),
        }
    }

    /// One point smaller or larger, for the open text box and the ones made after it.
    fn step_text_size(&mut self, delta: i32, cx: &mut Context<Self>) {
        if !self.editable {
            return;
        }
        let to = (self.text_size_now() + delta)
            .clamp(i32::from(*SIZE_RANGE.start()), i32::from(*SIZE_RANGE.end()));
        if let Some(b) = self.open_box().cloned() {
            let own = box_text_px(b.kind, b.level) * 0.75;
            if let Some(ops) = size_ops(&b, (to as f32 != own).then_some(to as u8)) {
                let look = look_after(b.look, &b.id, ops.as_array().map_or(&[], Vec::as_slice));
                self.state.set_block_look(&b.id, look);
                self.write_recorded(ops, After::Nothing, cx);
            }
        }
        self.text_pt = (to != BOX_PT).then_some(to as u8);
        self.emit_ink_session(cx);
        cx.notify();
    }

    pub fn pick_width(&mut self, ix: usize, cx: &mut Context<Self>) {
        self.width_ix[width_tool_ix(self.active_tool())] = ix.min(2);
        cx.notify();
    }

    fn chosen_width(&self, tool: Tool) -> usize {
        self.width_ix[width_tool_ix(tool)]
    }

    fn open_width_popover(&mut self, slot: usize, cx: &mut Context<Self>) {
        let tool = self.active_tool();
        let Some((min, max)) = InkPresets::range(tool) else {
            return;
        };
        self.close_width_popover(cx);
        self.pick_width(slot, cx);
        let value = self.presets.get(tool, slot) as f32;
        let slider = cx.new(|_| {
            SliderState::new()
                .min(min as f32)
                .max(max as f32)
                .step(1.0)
                .default_value(value)
        });
        let events = cx.subscribe(&slider, move |view, _, event: &SliderEvent, cx| {
            let (value, released) = match event {
                SliderEvent::Change(v) => (v, false),
                SliderEvent::Release(v) => (v, true),
            };
            view.presets.set(tool, slot, f64::from(value.start()));
            if released {
                view.emit_presets(cx);
            }
            cx.notify();
        });
        self.width_popover = Some(WidthPopover {
            tool,
            slot,
            slider,
            _events: events,
        });
        cx.notify();
    }

    fn emit_presets(&mut self, cx: &mut Context<Self>) {
        self.emitted_presets = self.presets;
        cx.emit(InkPresetsChanged(self.presets));
    }

    /// The popover's - and + buttons.
    fn step_width(&mut self, by: f64, window: &mut Window, cx: &mut Context<Self>) {
        let Some(open) = &self.width_popover else {
            return;
        };
        let (tool, slot, slider) = (open.tool, open.slot, open.slider.clone());
        self.presets
            .set(tool, slot, self.presets.get(tool, slot) + by);
        let value = self.presets.get(tool, slot) as f32;
        slider.update(cx, |s, cx| s.set_value(value, window, cx));
        self.emit_presets(cx);
        cx.notify();
    }

    /// False when it was not open. A size not yet saved (a drag with no release) is saved now.
    fn close_width_popover(&mut self, cx: &mut Context<Self>) -> bool {
        if self.width_popover.take().is_none() {
            return false;
        }
        if self.presets != self.emitted_presets {
            self.emit_presets(cx);
        }
        self.popover_closed = true;
        cx.notify();
        true
    }

    // ---- Text boxes -------------------------------------------------------------------------

    fn begin_edit(&mut self, id: &str, cx: &mut Context<Self>) {
        if !self.editable || self.editing.as_deref() == Some(id) {
            return;
        }
        self.commit_edit(cx);
        self.selection = None;
        if let Some(text) = self
            .state
            .block(id)
            .filter(|b| !b.look.divider)
            .map(|b| text_of(&b.spans))
        {
            self.editing = Some(id.to_owned());
            self.pending_edit_text = Some(text);
            cx.notify();
        }
    }

    /// The text of the field being edited.
    fn edit_value(&self, cx: &gpui_kit::App) -> String {
        self.input.read(cx).value().to_string()
    }

    /// Starts a text box at page-local at: it is saved only when it ends up holding text.
    fn begin_draft(&mut self, page: &str, at: (f64, f64), cx: &mut Context<Self>) {
        if !self.editable {
            return;
        }
        self.commit_edit(cx);
        self.selection = None;
        self.draft = Some(Draft {
            page: page.to_owned(),
            at,
        });
        self.editing = Some(DRAFT_ID.to_owned());
        self.pending_edit_text = Some(String::new());
        cx.notify();
    }

    fn commit_edit(&mut self, cx: &mut Context<Self>) {
        if self.documents {
            self.ed_flush(cx);
        }
        if self.pending_edit_text.is_some() {
            return; // the input is still being filled; a blur now is not a commit
        }
        if !self.editable && self.box_typed_in(cx) {
            return; // a write would be refused: the text stays in the box
        }
        let Some(id) = self.editing.take() else {
            return;
        };
        let text = self.edit_value(cx);
        if id == DRAFT_ID {
            if let Some(draft) = self.draft.take() {
                self.save_draft(draft, &text, cx);
            }
            cx.notify();
            return;
        }
        let ops = self
            .state
            .block(&id)
            .and_then(|block| edit_block_ops(block, &text));
        if let Some(ops) = ops {
            self.state.set_block_text(&id, &text);
            self.write_recorded(ops, After::Nothing, cx);
        }
        cx.notify();
    }

    /// A draft with text becomes one create op (one undo step); an empty one is dropped.
    fn save_draft(&mut self, draft: Draft, text: &str, cx: &mut Context<Self>) {
        if text.trim().is_empty() {
            return;
        }
        let Some(page) = self
            .state
            .pages
            .iter()
            .find(|p| p.id == draft.page)
            .cloned()
        else {
            return;
        };
        // The first swatch is the theme's own ink: no colour is stored.
        let color = (self.ink_custom.is_some() || self.color_ix != 0).then(|| self.ink_color());
        let mut ops = new_text_box_ops(&page, draft.at, color.as_deref());
        if let Some(op) = ops.as_array_mut().and_then(|l| l.first_mut()) {
            op["text"] = Value::String(text.to_owned());
            if let Some(size) = self.text_pt {
                op["meta"]["size"] = size.into();
            }
        }
        self.write_recorded(ops, After::Nothing, cx);
    }

    fn cancel_edit(&mut self, cx: &mut Context<Self>) {
        self.pending_edit_text = None;
        self.draft = None;
        if self.editing.take().is_some() {
            cx.notify();
        }
    }

    fn begin_rename(&mut self, id: &str, cx: &mut Context<Self>) {
        if !self.editable {
            return;
        }
        if let Some(title) = self
            .state
            .list
            .iter()
            .find(|n| n.id == id)
            .map(|n| n.title.clone())
        {
            self.renaming = Some(id.to_owned());
            self.pending_rename_text = Some(title);
            cx.notify();
        }
    }

    fn commit_rename(&mut self, cx: &mut Context<Self>) {
        if self.pending_rename_text.is_some() || self.renaming.is_none() {
            return;
        }
        let rename = self.pending_rename(cx);
        if !self.editable && rename.is_some() {
            return;
        }
        self.renaming = None;
        if let Some((id, title, ops)) = rename {
            self.state.set_title(&id, &title);
            self.write(ops, After::Nothing, cx);
        }
        cx.notify();
    }

    fn cancel_rename(&mut self, cx: &mut Context<Self>) {
        self.pending_rename_text = None;
        if self.renaming.take().is_some() {
            cx.notify();
        }
    }

    /// The first press arms the button, the second deletes: a notebook or page is not recoverable.
    fn press_delete(&mut self, id: &str, cx: &mut Context<Self>) {
        if self.delete_armed.as_deref() == Some(id) {
            self.delete_armed = None;
            // A page of an imported PDF goes with the whole PDF.
            let document = self
                .local
                .as_ref()
                .or(self.state.scene.as_ref())
                .and_then(|scene| crate::pdf_model::document_of(scene, id));
            self.write(
                delete_ops(document.as_deref().unwrap_or(id)),
                After::Nothing,
                cx,
            );
        } else {
            self.delete_armed = Some(id.to_owned());
        }
        cx.notify();
    }

    /// Opens the menu of a row or thumbnail at `position`.
    fn open_menu(&mut self, target: NbTarget, position: Point<Pixels>, cx: &mut Context<Self>) {
        if !self.editable {
            return;
        }
        self.press = None;
        self.delete_armed = None;
        self.context_menu = Some(NbMenu { target, position });
        cx.notify();
    }

    fn close_menu(&mut self, cx: &mut Context<Self>) {
        self.close_context_menu(cx);
    }

    /// Closes the row menu and the width popover; false when neither was open (so Escape can go on
    /// to other work).
    pub fn close_context_menu(&mut self, cx: &mut Context<Self>) -> bool {
        let was_open = self.context_menu.take().is_some();
        if was_open {
            cx.notify();
        }
        self.close_width_popover(cx) || was_open
    }

    /// A press on a row or thumbnail: held for half a second it opens the menu.
    fn start_press(&mut self, target: NbTarget, at: Point<Pixels>, cx: &mut Context<Self>) {
        if self.editable && self.context_menu.is_none() {
            self.press = Some(PendingPress::start(target, at, cx, |view, cx| {
                if let Some(press) = view.press.take() {
                    let at = press.origin();
                    view.open_menu(press.target.clone(), at, cx);
                    view.suppress_click = true;
                }
            }));
        }
    }

    /// The Rename and Delete menu, when one is open.
    fn render_menu(&self, p: Palette, cx: &mut Context<Self>) -> Option<AnyElement> {
        let menu = self.context_menu.clone()?;
        let (rename_target, delete_target) = (menu.target.clone(), menu.target.clone());
        Some(context_menu::render_menu(
            p,
            "nb",
            menu.position,
            matches!(menu.target, NbTarget::Notebook(_)),
            cx,
            Self::close_menu,
            move |view, cx| {
                if let NbTarget::Notebook(id) = &rename_target {
                    view.begin_rename(id, cx);
                }
            },
            move |view, cx| {
                let (NbTarget::Notebook(id) | NbTarget::Page(id)) = &delete_target;
                view.press_delete(id, cx);
            },
        ))
    }

    // ---- Pointer gestures -------------------------------------------------------------------

    /// A window position in page px on the page last painted as page, or None when it is not on
    /// screen.
    fn page_local(&self, page: &str, pos: Point<Pixels>) -> Option<(f64, f64)> {
        let b = *self.page_bounds.borrow().get(page)?;
        let (dx, dy): (f32, f32) = ((pos.x - b.origin.x).into(), (pos.y - b.origin.y).into());
        // A document is one sheet at 100%.
        let z = if self.documents {
            1.0
        } else {
            f64::from(self.zoom)
        };
        Some((f64::from(dx) / z, f64::from(dy) / z))
    }

    fn page(&self, id: &str) -> Option<&Page> {
        self.state.pages.iter().find(|p| p.id == id)
    }

    /// Where the pointer is on the page, kept on the page so a stroke cannot run off it.
    fn page_point_clamped(&self, page: &str, pos: Point<Pixels>) -> Option<(f64, f64)> {
        let (x, y) = self.page_local(page, pos)?;
        let p = self.page(page)?;
        if self.documents {
            // The sheet grows with the text: ink may go anywhere on it.
            let b = *self.page_bounds.borrow().get(page)?;
            let (w, h): (f32, f32) = (b.size.width.into(), b.size.height.into());
            return Some((x.clamp(0.0, f64::from(w)), y.clamp(0.0, f64::from(h))));
        }
        Some((x.clamp(0.0, p.w), y.clamp(0.0, p.h)))
    }

    fn ink_down(&mut self, page: &str, pos: Point<Pixels>, cx: &mut Context<Self>) {
        let tool = self.active_tool();
        if !self.editable || !tool.inks() || self.touch.ignores_press(cx) {
            return;
        }
        if self.space_down {
            self.pan_down(pos, MouseButton::Left, cx);
            return;
        }
        self.commit_edit(cx);
        let Some((x, y)) = self.page_point_clamped(page, pos) else {
            return;
        };
        if tool == Tool::Eraser {
            self.gesture = Some(Gesture::Erase {
                page: page.to_owned(),
                last: (x, y),
            });
            self.erase_points(page, &[(x, y)]);
        } else {
            let (color, width) = nib(tool, self.color_ix, self.chosen_width(tool), &self.presets);
            self.gesture = Some(Gesture::Draw {
                page: page.to_owned(),
                samples: vec![Sample::new(x, y, POINTER_PRESSURE)],
                highlighter: tool == Tool::Highlighter,
                color: self.ink_custom.clone().unwrap_or_else(|| color.to_owned()),
                width,
            });
        }
        cx.notify();
    }

    /// Hides the strokes at pts at once; they are deleted on the server when the pointer lifts.
    fn erase_points(&mut self, page: &str, pts: &[(f64, f64)]) {
        let radius = self.eraser_radius();
        let ids = self
            .page(page)
            .map(|p| {
                if self.documents {
                    erase_at(&self.anchored_page(p), &self.eraser.erased, pts, radius)
                } else {
                    erase_at(p, &self.eraser.erased, pts, radius)
                }
            })
            .unwrap_or_default();
        for id in ids {
            // A stroke still waiting for its saved id cannot be deleted yet.
            if !id.starts_with("pending-") {
                self.eraser.hit(&id);
            }
        }
    }

    fn eraser_radius(&self) -> f64 {
        self.presets
            .get(Tool::Eraser, self.chosen_width(Tool::Eraser))
    }

    /// A click on paper in Text mode: next to a text box it puts the caret in that box,
    /// anywhere else it starts a new one under the pointer.
    fn text_layer_down(&mut self, page: &str, pos: Point<Pixels>, cx: &mut Context<Self>) {
        if !self.editable || self.active_tool() != Tool::Text {
            return;
        }
        if self.space_down {
            self.pan_down(pos, MouseButton::Left, cx);
            return;
        }
        let Some((x, y)) = self.page_local(page, pos) else {
            return;
        };
        let near = self.page(page).and_then(|p| {
            let rects: Vec<(f64, f64, f64, f64)> = p
                .blocks
                .iter()
                .enumerate()
                .map(|(i, b)| {
                    (
                        b.x.unwrap_or(48.0),
                        b.y.unwrap_or(48.0 + 40.0 * i as f64),
                        b.w.unwrap_or(BOX_W),
                        f64::from(text_line_px(block_text_px(b))),
                    )
                })
                .collect();
            nearest_block(&rects, (x, y), NEAR_BLOCK_PX).map(|i| p.blocks[i].id.clone())
        });
        match near {
            Some(id) => self.begin_edit(&id, cx),
            // The caret lands on the pointer (a ruled page: on the row the click is in).
            None => {
                let template = self.page(page).map_or(PageTemplate::Blank, |p| p.template);
                self.begin_draft(page, (x - 5.0, text_box_top(template, y)), cx);
            }
        }
    }

    /// A press that drags the pages: Space + left button, or the middle button.
    fn pan_down(&mut self, pos: Point<Pixels>, button: MouseButton, cx: &mut Context<Self>) {
        self.commit_edit(cx);
        let o = self.scroll.offset();
        self.gesture = Some(Gesture::Pan {
            button,
            down: pos,
            start: (o.x.into(), o.y.into()),
        });
        cx.notify();
    }

    /// Select mode: a press inside the selection frame drags the selected strokes; anywhere else
    /// it starts a lasso (a plain click picks the stroke under it).
    fn select_down(&mut self, page: &str, pos: Point<Pixels>, cx: &mut Context<Self>) {
        if self.space_down {
            self.pan_down(pos, MouseButton::Left, cx);
            return;
        }
        self.commit_edit(cx);
        let Some((x, y)) = self.page_point_clamped(page, pos) else {
            return;
        };
        let inside = self.editable
            && self
                .selection
                .as_ref()
                .filter(|s| s.page == page)
                .and_then(|s| self.page(page).and_then(|p| selection_box(p, &s.ids)))
                .is_some_and(|(bx, by, bw, bh)| x >= bx && x <= bx + bw && y >= by && y <= by + bh);
        if inside {
            self.gesture = Some(Gesture::MoveSel {
                page: page.to_owned(),
                from: (x, y),
                delta: (0.0, 0.0),
            });
        } else {
            self.selection = None;
            self.gesture = Some(Gesture::Lasso {
                page: page.to_owned(),
                path: vec![(x, y)],
            });
        }
        cx.notify();
    }

    /// Delete or Backspace: the selected strokes go, in one batch (one undo step).
    fn delete_selection(&mut self, cx: &mut Context<Self>) {
        if !self.editable {
            return;
        }
        let Some(sel) = self.selection.take() else {
            return;
        };
        let ids: Vec<String> = self
            .page(&sel.page)
            .map(|p| {
                sel.ids
                    .iter()
                    .filter(|id| p.strokes.iter().any(|s| &s.id == *id))
                    .cloned()
                    .collect()
            })
            .unwrap_or_default();
        if !ids.is_empty() {
            for id in &ids {
                self.eraser.hit(id);
            }
            let _ = self.eraser.take_unsent();
            for batch in erase_ops(&ids) {
                self.write_recorded(batch, After::Erase(ids.clone()), cx);
            }
        }
        cx.notify();
    }

    /// Escape drops the selection (and a gesture in progress).
    fn clear_selection(&mut self, cx: &mut Context<Self>) {
        let had = self.selection.take().is_some()
            || matches!(
                self.gesture,
                Some(Gesture::Lasso { .. } | Gesture::MoveSel { .. })
            );
        if matches!(
            self.gesture,
            Some(Gesture::Lasso { .. } | Gesture::MoveSel { .. })
        ) {
            self.gesture = None;
        }
        if had {
            cx.notify();
        }
    }

    pub fn has_selection(&self) -> bool {
        self.selection.is_some()
    }

    /// How many strokes the selection holds.
    pub fn selected_count(&self) -> usize {
        self.selection.as_ref().map_or(0, |s| s.ids.len())
    }

    /// Keys of the pages area: Space pans, Delete or Backspace delete the selection, Escape drops it.
    fn key_down(&mut self, ev: &KeyDownEvent, cx: &mut Context<Self>) {
        let m = &ev.keystroke.modifiers;
        if self.editing.is_some() || self.renaming.is_some() || self.documents {
            return;
        }
        if m.control || m.platform {
            // Ctrl + = / - / 0: zoom in, out and back to 100%, as in the Canvas.
            match ev.keystroke.key.as_str() {
                "=" | "+" => self.step_zoom_button(1, cx),
                "-" => self.step_zoom_button(-1, cx),
                "0" => self.set_zoom(1.0, cx),
                _ => return,
            }
            cx.stop_propagation();
            return;
        }
        if m.alt {
            return;
        }
        // P, H, E, L and T pick the tool, as in the Canvas dock.
        let tool = match ev.keystroke.key.as_str() {
            "p" => Some(Tool::Pen),
            "h" => Some(Tool::Highlighter),
            "e" => Some(Tool::Eraser),
            "l" => Some(Tool::Select),
            "t" => Some(Tool::Text),
            _ => None,
        };
        if let Some(t) = tool {
            if self.editable || !t.mutates() {
                self.set_tool(t, cx);
            }
            cx.stop_propagation();
            return;
        }
        match ev.keystroke.key.as_str() {
            "space" => {
                if !self.space_down {
                    self.space_down = true;
                    cx.notify();
                }
                cx.stop_propagation();
            }
            "escape" => self.clear_selection(cx),
            "delete" | "backspace" if self.selection.is_some() => {
                self.delete_selection(cx);
                cx.stop_propagation();
            }
            _ => {}
        }
    }

    fn key_up(&mut self, ev: &KeyUpEvent, cx: &mut Context<Self>) {
        if ev.keystroke.key == "space" && self.space_down {
            self.space_down = false;
            cx.notify();
        }
    }

    fn block_down(&mut self, page: &str, block: &str, pos: Point<Pixels>, cx: &mut Context<Self>) {
        cx.stop_propagation();
        if !self.editable || !matches!(self.active_tool(), Tool::Text | Tool::Select) {
            return;
        }
        if self.space_down {
            self.pan_down(pos, MouseButton::Left, cx);
            return;
        }
        // Text mode: the press puts the caret in the box, like clicking a line of text. Moving a
        // box is Select mode's drag.
        if self.active_tool() == Tool::Text {
            self.begin_edit(block, cx);
            return;
        }
        let Some((px_, py_)) = self.page_local(page, pos) else {
            return;
        };
        let at = self.page(page).and_then(|p| {
            let i = p.blocks.iter().position(|b| b.id == block)?;
            let b = &p.blocks[i];
            Some((b.x.unwrap_or(48.0), b.y.unwrap_or(48.0 + 40.0 * i as f64)))
        });
        if let Some(at) = at {
            self.gesture = Some(Gesture::DragBox {
                page: page.to_owned(),
                block: block.to_owned(),
                grab: (px_ - at.0, py_ - at.1),
                down: pos,
                moved: false,
                to: at,
            });
        }
    }

    fn pointer_moved(&mut self, ev: &MouseMoveEvent, cx: &mut Context<Self>) {
        if self.press.as_ref().is_some_and(|p| p.drifted(ev.position)) {
            self.press = None;
        }
        let Some(mut gesture) = self.gesture.take() else {
            return;
        };
        let wanted = match &gesture {
            Gesture::Pan { button, .. } => *button,
            _ => MouseButton::Left,
        };
        if ev.pressed_button != Some(wanted) {
            // The button came up where nothing heard it (outside the window): end the gesture.
            self.gesture = Some(gesture);
            self.pointer_up(ev.position, cx);
            return;
        }
        match &mut gesture {
            Gesture::Draw { page, samples, .. } => {
                if let Some((x, y)) = self.page_point_clamped(page, ev.position) {
                    let far = samples
                        .last()
                        .is_none_or(|l| (l.x - x).abs() + (l.y - y).abs() >= 0.5);
                    if far {
                        samples.push(Sample::new(x, y, POINTER_PRESSURE));
                    }
                }
            }
            Gesture::Erase { page, last } => {
                if let Some(to) = self.page_point_clamped(page, ev.position) {
                    let pts = sweep(*last, to, sweep_step(self.eraser_radius()));
                    let page = page.clone();
                    *last = to;
                    self.erase_points(&page, &pts);
                }
            }
            Gesture::Lasso { page, path } => {
                if let Some((x, y)) = self.page_point_clamped(page, ev.position) {
                    let far = path.last().is_none_or(|l| (l.0 - x).hypot(l.1 - y) >= 2.0);
                    if far && path.len() < 2000 {
                        path.push((x, y));
                    }
                }
            }
            Gesture::MoveSel { page, from, delta } => {
                if let Some((x, y)) = self.page_point_clamped(page, ev.position) {
                    *delta = (x - from.0, y - from.1);
                }
            }
            Gesture::Pan { down, start, .. } => {
                let (dx, dy): (f32, f32) = (
                    (ev.position.x - down.x).into(),
                    (ev.position.y - down.y).into(),
                );
                let max = self.scroll.max_offset();
                let (mx, my): (f32, f32) = (max.x.into(), max.y.into());
                let (mx, my) = (mx.abs(), my.abs());
                let to = point(
                    px((start.0 + dx).clamp(-mx, 0.0)),
                    px((start.1 + dy).clamp(-my, 0.0)),
                );
                self.scroll.set_offset(to);
            }
            Gesture::DragBox {
                page,
                grab,
                down,
                moved,
                to,
                ..
            } => {
                let (dx, dy): (f32, f32) = (
                    (ev.position.x - down.x).into(),
                    (ev.position.y - down.y).into(),
                );
                if *moved || dx.abs() + dy.abs() >= DRAG_SLOP {
                    *moved = true;
                    if let (Some((x, y)), Some(p)) =
                        (self.page_local(page, ev.position), self.page(page))
                    {
                        *to = crate::notebooks_model::clamp_box(p, x - grab.0, y - grab.1);
                    }
                }
            }
        }
        self.gesture = Some(gesture);
        cx.notify();
    }

    fn pointer_up(&mut self, _pos: Point<Pixels>, cx: &mut Context<Self>) {
        self.press = None;
        self.suppress_click = false;
        let Some(gesture) = self.gesture.take() else {
            return;
        };
        match gesture {
            Gesture::Draw {
                page,
                samples,
                highlighter,
                color,
                width,
            } => {
                // Margin ink on a document hangs on the block it starts at.
                let anchor = if self.documents {
                    samples
                        .first()
                        .and_then(|s| self.doc_anchor(&page, (s.x, s.y)))
                } else {
                    None
                };
                let ops = self.page(&page).and_then(|p| {
                    finish_anchored_stroke_ops(
                        p,
                        &samples,
                        highlighter,
                        &color,
                        width,
                        anchor.as_ref().map(|(id, tl)| (id.as_str(), *tl)),
                    )
                });
                if let Some(mut ops) = ops {
                    let key = uuid::Uuid::now_v7().to_string();
                    self.show_stroke_now(&page, &key, &mut ops);
                    self.write_recorded(ops, After::Stroke(key), cx);
                }
            }
            Gesture::Pan { .. } => {}
            Gesture::Lasso { page, path } => {
                let (x0, x1) = path
                    .iter()
                    .fold((f64::MAX, f64::MIN), |(a, b), p| (a.min(p.0), b.max(p.0)));
                let (y0, y1) = path
                    .iter()
                    .fold((f64::MAX, f64::MIN), |(a, b), p| (a.min(p.1), b.max(p.1)));
                // A press that hardly moved is a click: pick the stroke under it.
                let click = (x1 - x0).max(y1 - y0) < 5.0;
                let ids = self.page(&page).map_or_else(Vec::new, |p| {
                    if click {
                        path.first()
                            .and_then(|pt| stroke_at(p, &self.eraser.erased, *pt))
                            .into_iter()
                            .collect()
                    } else {
                        lasso_select(p, &self.eraser.erased, &path)
                    }
                });
                self.selection = (!ids.is_empty()).then_some(Selection { page, ids });
            }
            Gesture::MoveSel { page, delta, .. } => {
                let ids = self.selection.as_ref().map(|s| s.ids.clone());
                let ops = ids.as_ref().and_then(|ids| {
                    self.page(&page)
                        .and_then(|p| move_strokes_ops(p, ids, delta.0, delta.1))
                });
                if let (Some(ops), Some(ids)) = (ops, ids) {
                    if let Some(p) = self.state.pages.iter_mut().find(|p| p.id == page) {
                        shift_strokes(p, &ids, delta.0, delta.1);
                    }
                    self.write_recorded(ops, After::Nothing, cx);
                }
            }
            Gesture::Erase { .. } => {
                let ids = self.eraser.take_unsent();
                if !ids.is_empty() {
                    for batch in erase_ops(&ids) {
                        self.write_recorded(batch, After::Erase(ids.clone()), cx);
                    }
                }
            }
            Gesture::DragBox {
                page,
                block,
                moved,
                to,
                ..
            } => {
                if moved {
                    let ops = self
                        .page(&page)
                        .zip(self.state.block(&block))
                        .and_then(|(p, b)| move_block_ops(p, b, to.0, to.1));
                    if let Some(ops) = ops {
                        self.state.set_block_pos(&block, to);
                        self.write_recorded(ops, After::Nothing, cx);
                    }
                } else {
                    self.begin_edit(&block, cx);
                }
            }
        }
        cx.notify();
    }

    /// Writes the client key into the stroke's create op and shows the stroke until a read holds it.
    fn show_stroke_now(&mut self, page: &str, key: &str, ops: &mut Value) {
        let Some(op) = ops.as_array_mut().and_then(|l| l.last_mut()) else {
            return;
        };
        op["meta"]["client_key"] = Value::String(key.to_owned());
        if let Some(stroke) = local_stroke(key, &op["meta"]) {
            self.pending.push(&mut self.state.pages, key, page, stroke);
        }
    }

    // ---- Scrolling --------------------------------------------------------------------------

    fn viewport_h(&self) -> f32 {
        self.scroll.bounds().size.height.into()
    }

    fn scroll_y(&self) -> f32 {
        let y: f32 = self.scroll.offset().y.into();
        -y
    }

    fn set_scroll_y(&self, y: f32) {
        let o = self.scroll.offset();
        self.scroll.set_offset(point(o.x, px(-y)));
    }

    /// Runs the page-to-page scroll animation, jumps to a page asked for, and follows the user's
    /// own scrolling by marking the page that fills most of the view as the open one.
    fn drive_scroll(&mut self, layout: &[(f32, f32)], window: &mut Window, cx: &mut Context<Self>) {
        let view = self.viewport_h();
        let max = (content_height(layout) - view).max(0.0);
        let now = cx.background_executor().now();
        if let Some(a) = &self.scroll_anim {
            let t = (now.duration_since(a.start).as_secs_f32() * 1000.0 / SCROLL_MS).min(1.0);
            let eased = 1.0 - (1.0 - t).powi(3);
            let y = a.from + (a.to - a.from) * eased;
            self.set_scroll_y(y);
            self.last_scroll_y = y;
            if t >= 1.0 {
                self.scroll_anim = None;
            } else {
                window.request_animation_frame();
            }
            return;
        }
        if let Some((id, animate)) = self.pending_scroll.clone() {
            if self.state.pages.is_empty() {
                return; // the pages have not arrived: keep the request
            }
            if view <= 0.0 {
                window.request_animation_frame(); // not laid out yet
                return;
            }
            self.pending_scroll = None;
            let target = self
                .state
                .pages
                .iter()
                .position(|p| p.id == id)
                .and_then(|i| scroll_target(layout, i, max));
            if let Some(to) = target {
                let from = self.scroll_y();
                if animate && (to - from).abs() > 1.0 {
                    self.scroll_anim = Some(ScrollAnim {
                        page: id,
                        from,
                        to,
                        start: now,
                    });
                    window.request_animation_frame();
                } else {
                    self.set_scroll_y(to);
                    self.last_scroll_y = to;
                }
            }
            return;
        }
        let y = self.scroll_y();
        if (y - self.last_scroll_y).abs() > 0.5 {
            self.last_scroll_y = y;
            if let Some(i) = active_page(layout, y, view) {
                let id = self.state.pages[i].id.clone();
                if self.state.select_page(&id) {
                    self.emit_selection(cx);
                }
            }
        }
    }
}

impl NotebooksView {
    /// Lets go of the ink of pages that are gone, and of thumbnails while the strip is closed.
    /// Runs on every render: the paint lists hold built paths, which are large.
    fn drop_unused_paint(&mut self) {
        let pages = &self.state.pages;
        for cache in [&mut self.paint_cache, &mut self.thumb_cache] {
            cache.retain(|id, _| pages.iter().any(|page| &page.id == id));
        }
        if !self.strip_open {
            self.thumb_cache.clear();
        }
    }
}

/// The paint list of page, rebuilt only when its strokes, template or erased set changed.
fn paint_of(
    cache: &mut HashMap<String, (u64, Rc<PagePaint>)>,
    hidden: &HashSet<String>,
    page: &Page,
) -> Rc<PagePaint> {
    let sig = paint_signature(page, hidden);
    if let Some((s, paint)) = cache.get(&page.id) {
        if *s == sig {
            return Rc::clone(paint);
        }
    }
    let paint = Rc::new(build_paint(page, hidden));
    cache.insert(page.id.clone(), (sig, Rc::clone(&paint)));
    paint
}

/// A fully transparent colour (hex ignores alpha, so 0x00000000 would be opaque black).
fn clear() -> Hsla {
    Hsla {
        h: 0.0,
        s: 0.0,
        l: 0.0,
        a: 0.0,
    }
}

fn color(code: &str) -> Hsla {
    code.strip_prefix('#')
        .and_then(|h| u32::from_str_radix(h, 16).ok())
        .filter(|_| code.len() == 7)
        .map_or_else(|| hex(0x1f2328), hex)
}

fn template_label(t: PageTemplate) -> &'static str {
    match t {
        PageTemplate::Blank => "Blank",
        PageTemplate::Ruled => "Ruled",
        PageTemplate::Grid => "Grid",
        PageTemplate::Dotted => "Dotted",
        PageTemplate::Doc => "Document",
    }
}

/// Colours of the paper and its ruling.
#[derive(Clone, Copy)]
struct Paper {
    sheet: Hsla,
    rule: Hsla,
    dot: Hsla,
}

fn paper(mode: AppThemeMode) -> Paper {
    // White paper in both themes so saved dark ink reads; each theme keeps its own ruling.
    let (rule, dot) = if mode.is_dark() {
        (0xb9c3d3, 0x9aa3b2)
    } else {
        (0xd3dbe8, 0xb4bccb)
    };
    Paper {
        sheet: hex(0xffffff),
        rule: hex(rule),
        dot: hex(dot),
    }
}

/// The outline of a page thumbnail.
fn thumb_border(p: &Palette, active: bool) -> Hsla {
    if active {
        p.accent
    } else {
        p.border_strong
    }
}

/// One stroke as [`paint_strokes`] handed it to the window: the line width and the points of its
/// centre line, in window px.
#[cfg(any(test, feature = "test-seams"))]
#[doc(hidden)]
#[derive(Debug, Clone)]
pub struct PaintedInk {
    pub width: f32,
    pub points: Vec<Point<Pixels>>,
}

#[cfg(any(test, feature = "test-seams"))]
thread_local! {
    // Clippy 1.100 false-positives on `const { RefCell::new(Vec::new()) }` inside `thread_local!`.
    #[allow(clippy::missing_const_for_thread_local)]
    static PAINTED_INK: RefCell<Vec<PaintedInk>> = const { RefCell::new(Vec::new()) };
}

/// The strokes painted on this thread since the last call.
#[cfg(any(test, feature = "test-seams"))]
#[doc(hidden)]
pub fn take_painted_ink_for_test() -> Vec<PaintedInk> {
    PAINTED_INK.take()
}

#[cfg(any(test, feature = "test-seams"))]
thread_local! {
    #[allow(clippy::missing_const_for_thread_local)]
    static BUILT_PATHS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// How many stroke paths this thread has built since the last call.
#[cfg(any(test, feature = "test-seams"))]
#[doc(hidden)]
pub fn take_built_paths_for_test() -> usize {
    BUILT_PATHS.take()
}

/// Where the ink part of a frame goes, for the timing report. Unit tests only.
#[cfg(test)]
mod probe {
    use std::{cell::Cell, time::Instant};

    #[derive(Clone, Copy, Default)]
    pub struct Tally {
        pub painted: u64,
        pub built: u64,
        /// Points given to the path builder.
        pub points: u64,
        /// Nanoseconds in `paint_ink`, the three below included.
        pub ink: u64,
        pub build: u64,
        pub copy: u64,
        pub bin: u64,
    }

    #[derive(Clone, Copy, Default)]
    pub struct Probe {
        /// Do not copy the painted points.
        pub quiet: bool,
        /// Read the clock around the ink work.
        pub timing: bool,
        /// The zoom of the thumbnails, as bits: what is painted at it is a thumbnail.
        pub thumb_zoom: u32,
        pub main: Tally,
        pub thumb: Tally,
    }

    thread_local! {
        pub static PROBE: Cell<Probe> = Cell::default();
    }

    pub fn add(zoom: f32, f: impl FnOnce(&mut Tally)) {
        let mut p = PROBE.get();
        f(if zoom.to_bits() == p.thumb_zoom {
            &mut p.thumb
        } else {
            &mut p.main
        });
        PROBE.set(p);
    }

    /// Adds the time until it is dropped to one field.
    pub struct Span(Option<Instant>, f32, fn(&mut Tally) -> &mut u64);

    pub fn span(zoom: f32, field: fn(&mut Tally) -> &mut u64) -> Span {
        Span(PROBE.get().timing.then(Instant::now), zoom, field)
    }

    impl Drop for Span {
        fn drop(&mut self) {
            if let Some(t) = self.0 {
                let ns = t.elapsed().as_nanos() as u64;
                let field = self.2;
                add(self.1, |tally| *field(tally) += ns);
            }
        }
    }
}

/// Strokes that change from frame to frame (being drawn or dragged): nothing is kept.
fn paint_strokes(bounds: Bounds<Pixels>, window: &mut Window, strokes: &[PaintStroke], zoom: f32) {
    for s in strokes {
        paint_ink(bounds, window, s, ink_box(&s.pts), zoom, 0.0, &mut None);
    }
}

/// How far, in device px, the path of a thumbnail stroke may run from its points. The page itself
/// is painted exactly: at its size there is next to nothing to drop.
const THUMB_EPS: f32 = 0.25;

/// What a built path depends on besides its stroke.
fn reuse_key(origin: Point<Pixels>, zoom: f32, scale: f32) -> [u32; 4] {
    [
        f32::from(origin.x).to_bits(),
        f32::from(origin.y).to_bits(),
        zoom.to_bits(),
        scale.to_bits(),
    ]
}

/// The strokes of a page, reusing the paths built at the same origin and zoom.
/// `eps` is in device px: see [simplify].
fn paint_layer(
    bounds: Bounds<Pixels>,
    window: &mut Window,
    layer: &InkLayer,
    from: usize,
    zoom: f32,
    eps: f32,
) {
    // In page units, as the points are.
    let off = eps / (zoom * window.scale_factor());
    let at = reuse_key(bounds.origin, zoom, window.scale_factor());
    let mut built = layer.built.borrow_mut();
    if built.at != at || built.paths.len() != layer.strokes.len() {
        built.at = at;
        built.paths.clear();
        built.paths.resize_with(layer.strokes.len(), || None);
    }
    let strokes = layer.strokes.iter().zip(&layer.boxes).zip(&mut built.paths);
    for ((s, &area), slot) in strokes.skip(from) {
        paint_ink(bounds, window, s, area, zoom, off, slot);
    }
}

/// INV: what reaches the screen is the same whether a path is reused, built or skipped. A stroke is
/// skipped only when its painted box (half the width included) is outside the content mask.
fn paint_ink(
    bounds: Bounds<Pixels>,
    window: &mut Window,
    s: &PaintStroke,
    area: Option<InkBox>,
    zoom: f32,
    off: f32,
    slot: &mut Option<Option<Path>>,
) {
    #[cfg(test)]
    let _ink = probe::span(zoom, |t| &mut t.ink);
    let at = |x: f32, y: f32| bounds.origin + point(px(x * zoom), px(y * zoom));
    let Some(&(fx, fy)) = s.pts.first() else {
        return;
    };
    let w = (s.width * zoom).max(1.0);
    let Some((l, t, r, b)) = area else {
        return;
    };
    // A sharp corner sticks out up to the miter limit (4, GPUI's default) times half the width.
    // A dot has no corner. The extra pixel covers anti-aliasing.
    let half = w / 2.0;
    let reach = px(1.0 + if s.pts.len() == 1 { half } else { 4.0 * half });
    let (tl, br) = (at(l, t), at(r, b));
    let painted = Bounds::from_corners(
        point(tl.x - reach, tl.y - reach),
        point(br.x + reach, br.y + reach),
    );
    if !painted.intersects(&window.content_mask().bounds) {
        return;
    }
    let c = if s.highlighter {
        s.color.opacity(HIGHLIGHT_ALPHA)
    } else {
        s.color
    };
    #[cfg(test)]
    probe::add(zoom, |t| t.painted += 1);
    #[cfg(any(test, feature = "test-seams"))]
    let record = true;
    #[cfg(test)]
    let record = record && !probe::PROBE.get().quiet;
    #[cfg(any(test, feature = "test-seams"))]
    if record {
        PAINTED_INK.with_borrow_mut(|painted| {
            painted.push(PaintedInk {
                width: w,
                points: s.pts.iter().map(|&(x, y)| at(x, y)).collect(),
            })
        });
    }
    if s.pts.len() == 1 {
        // A tap is a dot.
        let origin = at(fx, fy) - point(px(w / 2.0), px(w / 2.0));
        window.paint_quad(
            fill(Bounds::new(origin, size(px(w), px(w))), c)
                .corner_radii(gpui_kit::Corners::all(px(w / 2.0))),
        );
        return;
    }
    let path = slot.get_or_insert_with(|| {
        #[cfg(test)]
        probe::add(zoom, |t| t.built += 1);
        #[cfg(test)]
        let _build = probe::span(zoom, |t| &mut t.build);
        let pts = simplify::simplify(&s.pts, off);
        #[cfg(test)]
        probe::add(zoom, |t| t.points += pts.len() as u64);
        let mut b = PathBuilder::stroke(px(w));
        b.move_to(at(fx, fy));
        for &(x, y) in &pts[1..] {
            b.line_to(at(x, y));
        }
        #[cfg(any(test, feature = "test-seams"))]
        BUILT_PATHS.set(BUILT_PATHS.get() + 1);
        b.build().ok()
    });
    if let Some(path) = path {
        let copy = {
            #[cfg(test)]
            let _copy = probe::span(zoom, |t| &mut t.copy);
            path.clone()
        };
        #[cfg(test)]
        let _bin = probe::span(zoom, |t| &mut t.bin);
        window.paint_path(copy, c);
    }
}

/// The ruling of the page, then the highlighter strokes (the text boxes are painted over both).
///
/// Every line is one device pixel thick. Its place comes from its own page coordinate through
/// the camera the ink uses (see [template_lines_dev]), so the ruling stays locked to ink and
/// text at any zoom or display scale instead of drifting with a rounded step.
fn paint_paper(
    bounds: Bounds<Pixels>,
    window: &mut Window,
    paint: &PagePaint,
    zoom: f32,
    look: Paper,
    eps: f32,
) {
    let scale = window.scale_factor();
    let (ox, oy): (f32, f32) = (bounds.origin.x.into(), bounds.origin.y.into());
    let (odx, ody) = ((ox * scale).round(), (oy * scale).round());
    let (wd, hd) = (
        (paint.w as f32 * zoom * scale).round(),
        (paint.h as f32 * zoom * scale).round(),
    );
    // A rectangle at device-px offsets from the card's corner.
    let mut quad = |dx: f32, dy: f32, w: f32, h: f32, c: Hsla, round: bool| {
        let q = fill(
            Bounds::new(
                point(px((odx + dx) / scale), px((ody + dy) / scale)),
                size(px(w / scale), px(h / scale)),
            ),
            c,
        );
        window.paint_quad(if round {
            q.corner_radii(gpui_kit::Corners::all(px(w / scale / 2.0)))
        } else {
            q
        });
    };
    let lines = template_lines_dev(paint.template, paint.w, paint.h, zoom, scale);
    match paint.template {
        PageTemplate::Ruled => {
            for y in &lines.rows {
                quad(0.0, *y, wd, 1.0, look.rule, false);
            }
        }
        PageTemplate::Grid => {
            for y in &lines.rows {
                quad(0.0, *y, wd, 1.0, look.rule, false);
            }
            for x in &lines.cols {
                quad(*x, 0.0, 1.0, hd, look.rule, false);
            }
        }
        PageTemplate::Dotted => {
            let d = dot_diameter_dev(zoom, scale);
            if d >= MIN_DOT_DEV {
                for y in &lines.rows {
                    for x in &lines.cols {
                        quad(x - d / 2.0, y - d / 2.0, d, d, look.dot, true);
                    }
                }
            }
        }
        PageTemplate::Blank | PageTemplate::Doc => {}
    }
    paint_layer(bounds, window, &paint.highlights, 0, zoom, eps);
}

/// The selection frame (page px) and the lasso being drawn, over the ink.
fn paint_selection(
    bounds: Bounds<Pixels>,
    window: &mut Window,
    frame: Option<(f64, f64, f64, f64)>,
    lasso: &[(f32, f32)],
    zoom: f32,
    accent: Hsla,
) {
    let at = |x: f32, y: f32| bounds.origin + point(px(x * zoom), px(y * zoom));
    if let Some((x, y, w, h)) = frame {
        let (x, y, w, h) = (x as f32, y as f32, w as f32, h as f32);
        let r = |x: f32, y: f32, w: f32, h: f32, c: Hsla| {
            fill(Bounds::new(at(x, y), size(px(w * zoom), px(h * zoom))), c)
        };
        window.paint_quad(r(x, y, w, h, accent.opacity(0.08)));
        let t = 1.5 / zoom;
        for (rx, ry, rw, rh) in [
            (x, y, w, t),
            (x, y + h - t, w, t),
            (x, y, t, h),
            (x + w - t, y, t, h),
        ] {
            window.paint_quad(r(rx, ry, rw, rh, accent));
        }
    }
    if let Some(&(fx, fy)) = lasso.first().filter(|_| lasso.len() > 1) {
        let mut b = PathBuilder::stroke(px(1.5));
        b.move_to(at(fx, fy));
        for &(x, y) in &lasso[1..] {
            b.line_to(at(x, y));
        }
        if let Ok(path) = b.build() {
            window.paint_path(path, accent);
        }
    }
}

impl Render for NotebooksView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let mode = if Theme::global(cx).is_dark() {
            AppThemeMode::AshDark
        } else {
            AppThemeMode::Light
        };
        let p = palette(mode);
        self.scale = window.scale_factor();
        self.reveal_block(window);
        self.ed.focused = self.documents && self.ed.focus.is_focused(window);
        // A pressed slider holds the focus, which would go with it. The last frame still has the
        // popover, so this tells that apart from a press that focused something else.
        if std::mem::take(&mut self.popover_closed)
            && self.popover_focus.contains_focused(window, cx)
        {
            self.view_focus.focus(window, cx);
        }
        if std::mem::take(&mut self.save_left_fields) && self.editable {
            let left = |input: &Entity<InputState>| !input.focus_handle(cx).is_focused(window);
            let (edit, rename, title) = (
                left(&self.input),
                left(&self.rename_input),
                left(&self.title_input),
            );
            if edit {
                self.commit_edit(cx);
            }
            if rename {
                self.commit_rename(cx);
            }
            if title {
                self.commit_title(cx);
            }
        }
        if let Some(text) = self.pending_edit_text.take() {
            self.input.update(cx, |input, cx| {
                input.set_value(text, window, cx);
                input.focus(window, cx);
            });
        }
        if std::mem::take(&mut self.pending_link_focus) {
            self.link_input.update(cx, |input, cx| {
                input.set_value("https://", window, cx);
                input.focus(window, cx);
            });
        }
        if std::mem::take(&mut self.pending_picker_focus) {
            self.picker_input.update(cx, |input, cx| {
                input.set_value("", window, cx);
                input.focus(window, cx);
            });
        }
        if self.documents {
            self.request_cite_titles(cx);
        }
        if let Some(text) = self.pending_rename_text.take() {
            self.rename_input.update(cx, |input, cx| {
                input.set_value(text, window, cx);
                input.focus(window, cx);
            });
        }
        if let Some(text) = self.pending_title_text.take() {
            self.title_input.update(cx, |input, cx| {
                input.set_value(text, window, cx);
                input.focus(window, cx);
            });
        }
        if let Some((seed, replace)) = self.pending_find.take() {
            if let Some(seed) = seed {
                self.find_input
                    .update(cx, |input, cx| input.set_value(seed, window, cx));
            }
            let target = if replace {
                &self.replace_input
            } else {
                &self.find_input
            };
            target.update(cx, |input, cx| input.focus(window, cx));
        }
        self.run_pending_export(cx);
        for old in self.pdf.cache.begin() {
            cx.drop_image(old, Some(window));
        }
        let old = self
            .ink_pictures
            .borrow_mut()
            .begin(&self.state.pages, self.strip_open);
        for old in old {
            cx.drop_image(old, Some(window));
        }
        self.want_pictures();
        self.follow_narrow(window);
        self.touch.big = crate::touch_input::last_input_was_touch(cx);
        self.drop_unused_paint();
        let sidebar = self.render_sidebar(p, cx);
        let strip = if self.documents {
            None
        } else {
            self.render_strip(p, mode, cx)
        };
        let main = self.render_main(p, mode, window, cx);
        let menu = self.render_menu(p, cx);
        let bar_menu = self.render_bar_menu(p, cx);
        let width_popover = self.render_width_popover(p, cx);
        if let Some(open) = &self.ink_picker {
            open.view.update(cx, |v, cx| v.set_theme_mode(mode, cx));
        }
        let ink_picker = self.render_ink_picker(cx);
        self.load_images(cx);
        let (sidebar, strip, over_page) = self.narrow_layers(p, sidebar, strip, window, cx);
        div()
            .id("notebooks-surface")
            .test_support()
            .track_focus(&self.view_focus)
            .when(self.documents, |this| {
                this.key_context(DOCS_VIEW_CONTEXT)
                    .on_mouse_move(
                        cx.listener(|view, ev: &MouseMoveEvent, _, cx| view.ed_mouse_move(ev, cx)),
                    )
                    .on_mouse_up(
                        MouseButton::Left,
                        cx.listener(|view, _, _, _| view.ed_mouse_up()),
                    )
                    .on_mouse_up_out(
                        MouseButton::Left,
                        cx.listener(|view, _, _, _| view.ed_mouse_up()),
                    )
                    // Escape closes Find (or a popover), else puts the caret away.
                    .on_key_down(cx.listener(|view, ev: &KeyDownEvent, window, cx| {
                        if ev.keystroke.key != "escape" {
                            return;
                        }
                        if view.find_open {
                            view.close_find(window, cx);
                        } else if view.doc_menu.take().is_some() {
                            cx.notify();
                        } else if view.ed.active
                            && view.link_entry.is_none()
                            && view.picker.is_none()
                        {
                            view.ed.active = false;
                            view.view_focus.focus(window, cx);
                            cx.notify();
                        }
                    }))
                    .on_action(
                        cx.listener(|view, _: &DocUndo, window, cx| view.doc_undo(window, cx)),
                    )
                    .on_action(
                        cx.listener(|view, _: &DocRedo, window, cx| view.doc_redo(window, cx)),
                    )
                    .on_action(cx.listener(|view, _: &DocSelectAll, window, cx| {
                        view.ed_select_all(window, cx)
                    }))
                    .on_action(cx.listener(|view, _: &FindInDoc, _, cx| view.open_find(false, cx)))
                    .on_action(
                        cx.listener(|view, _: &ReplaceInDoc, _, cx| view.open_find(true, cx)),
                    )
                    .on_action(cx.listener(|view, _: &ToggleStats, _, cx| view.toggle_stats(cx)))
                    .on_action(cx.listener(|view, _: &ClearFormatting, window, cx| {
                        view.clear_formatting(window, cx)
                    }))
                    .on_action(cx.listener(|view, _: &AlignLeft, window, cx| {
                        view.set_align(Align::Left, window, cx)
                    }))
                    .on_action(cx.listener(|view, _: &AlignCenter, window, cx| {
                        view.set_align(Align::Center, window, cx)
                    }))
                    .on_action(cx.listener(|view, _: &AlignRight, window, cx| {
                        view.set_align(Align::Right, window, cx)
                    }))
                    .on_action(cx.listener(|view, _: &AlignJustify, window, cx| {
                        view.set_align(Align::Justify, window, cx)
                    }))
            })
            .on_drop(cx.listener(|view, files: &ExternalPaths, window, cx| {
                if view.documents {
                    view.drop_pictures(files.paths(), Some(window.mouse_position()), cx)
                } else {
                    view.drop_files(files.paths(), cx)
                }
            }))
            .size_full()
            .flex()
            .overflow_hidden()
            .text_sm()
            .text_color(p.text)
            .bg(p.bg_app)
            .on_mouse_move(cx.listener(|view, ev: &MouseMoveEvent, _, cx| {
                view.pointer_moved(ev, cx);
            }))
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|view, ev: &MouseUpEvent, _, cx| view.pointer_up(ev.position, cx)),
            )
            .on_mouse_up_out(
                MouseButton::Left,
                cx.listener(|view, ev: &MouseUpEvent, _, cx| view.pointer_up(ev.position, cx)),
            )
            .on_mouse_up(
                MouseButton::Middle,
                cx.listener(|view, ev: &MouseUpEvent, _, cx| view.pointer_up(ev.position, cx)),
            )
            .on_mouse_up_out(
                MouseButton::Middle,
                cx.listener(|view, ev: &MouseUpEvent, _, cx| view.pointer_up(ev.position, cx)),
            )
            .relative()
            .when_some(sidebar, |this, sidebar| {
                this.child(sidebar).child(
                    div()
                        .id("resize-notebooks-rail")
                        .test_support()
                        .w(px(5.0))
                        .h_full()
                        .flex_none()
                        .cursor_col_resize()
                        .bg(p.border)
                        .hover(|st| st.bg(p.accent))
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(|_, ev: &MouseDownEvent, _, cx| {
                                cx.emit(StartNotebooksSidebarResize(ev.position.x.into()));
                            }),
                        ),
                )
            })
            .when_some(strip, |this, strip| this.child(strip))
            .child(main)
            .children(over_page)
            .when_some(menu, |this, menu| this.child(menu))
            .when_some(bar_menu, |this, menu| this.child(menu))
            .when_some(width_popover, |this, popover| this.child(popover))
            .when_some(ink_picker, |this, picker| this.child(picker))
    }
}

/// A document's sheet and the column of text on it, in logical pixels.
const DOC_SHEET_W: f32 = 816.0;
const DOC_COLUMN_W: f32 = 680.0;

/// Width of the page thumbnail strip, and of its collapsed handle.
const STRIP_W: f32 = 128.0;
const STRIP_COLLAPSED_W: f32 = 28.0;
/// Width of a page thumbnail in the strip.
const THUMB_W: f32 = 96.0;

impl NotebooksView {
    /// The page strip between the notebook list and the pages: one thumbnail per page with its
    /// number, the open page outlined, a delete button on it and `+ Page` at the end.
    fn render_strip(
        &mut self,
        p: Palette,
        mode: AppThemeMode,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        self.state.selected_notebook()?;
        let toggle = |this: &Self, open: bool, cx: &mut Context<Self>| {
            this.icon_button(
                "nb-strip-toggle",
                if open {
                    AssetIcon::ChevronsLeft
                } else {
                    AssetIcon::ChevronsRight
                },
                p,
                false,
            )
            .on_click(cx.listener(|view, _, _, cx| {
                view.strip_open = !view.strip_open;
                cx.notify();
            }))
        };
        if !self.strip_open {
            return Some(
                div()
                    .id("nb-strip")
                    .test_support()
                    .w(px(self.strip_rail_width()))
                    .h_full()
                    .flex_none()
                    .flex()
                    .flex_col()
                    .items_center()
                    .pt(px(8.0))
                    .bg(p.surface_2)
                    .border_r_1()
                    .border_color(p.border)
                    .child(toggle(self, false, cx))
                    .into_any_element(),
            );
        }
        let look = paper(mode);
        let hidden = HashSet::new();
        let mut list = div()
            .id("nb-strip-list")
            .test_support()
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .track_scroll(&self.pdf.strip_scroll)
            .px(px(8.0))
            .pb(px(8.0))
            .flex()
            .flex_col()
            .items_center()
            .gap(px(10.0));
        for i in 0..self.state.pages.len() {
            self.want_thumbnail(i);
        }
        for (i, page) in self.state.pages.iter().enumerate() {
            let paint = paint_of(&mut self.thumb_cache, &hidden, page);
            let page_active = self.state.selection.page.as_deref() == Some(page.id.as_str());
            let page_armed = self.delete_armed.as_deref() == Some(page.id.as_str());
            let (open_page, menu_page, press_page, confirm_page) = (
                page.id.clone(),
                page.id.clone(),
                page.id.clone(),
                page.id.clone(),
            );
            let tz = THUMB_W / (page.w as f32).max(1.0);
            let th = (page.h as f32 * tz).max(8.0);
            list = list.child(
                div()
                    .id(format!("nb-page-row-{}", page.id))
                    .test_support()
                    .on_mouse_down(
                        MouseButton::Right,
                        cx.listener(move |view, ev: &MouseDownEvent, _, cx| {
                            view.open_menu(NbTarget::Page(menu_page.clone()), ev.position, cx);
                        }),
                    )
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |view, ev: &MouseDownEvent, _, cx| {
                            view.start_press(NbTarget::Page(press_page.clone()), ev.position, cx);
                        }),
                    )
                    .flex()
                    .flex_col()
                    .items_center()
                    .gap(px(3.0))
                    .child(
                        div()
                            .id(format!("nb-page-open-{}", page.id))
                            .test_support()
                            .w(px(THUMB_W))
                            .h(px(th))
                            .flex_none()
                            .bg(look.sheet)
                            .rounded(px(3.0))
                            .border_1()
                            .border_color(thumb_border(&p, page_active))
                            .overflow_hidden()
                            .cursor_pointer()
                            .on_click(cx.listener(move |view, _, _, cx| {
                                if !view.suppress_click {
                                    view.select_page(&open_page, cx);
                                }
                            }))
                            .relative()
                            .children(self.render_thumbnail_image(page))
                            .child({
                                let (pictures, view) =
                                    (Rc::clone(&self.ink_pictures), cx.entity().downgrade());
                                let (id, size) = (page.id.clone(), (page.w, page.h));
                                canvas(
                                    |_, _, _| {},
                                    move |bounds, _, window, cx| {
                                        paint_paper(bounds, window, &paint, tz, look, THUMB_EPS);
                                        ink_pictures::paint(
                                            &pictures,
                                            &view,
                                            (id, true),
                                            size,
                                            bounds,
                                            window,
                                            cx,
                                            &paint.pens,
                                            tz,
                                            THUMB_EPS,
                                        );
                                    },
                                )
                                .size_full()
                            }),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(2.0))
                            .text_size(px(11.0))
                            .text_color(if page_active { p.accent_text } else { p.text_3 })
                            .child(format!("{}", i + 1)),
                    )
                    .when(page_armed, |this| {
                        this.child(self.render_confirm(
                            p,
                            format!("nb-page-delete-hint-{}", page.id),
                            format!("nb-page-delete-confirm-{}", page.id),
                            format!("nb-page-delete-cancel-{}", page.id),
                            if page.pdf.is_some() {
                                "Delete this whole PDF?"
                            } else {
                                "Delete this page?"
                            },
                            confirm_page,
                            cx,
                        ))
                    }),
            );
        }
        if self.editable {
            list = list.child(
                div()
                    .id("nb-add-page")
                    .test_support()
                    .h(px(26.0))
                    .px(px(8.0))
                    .rounded(px(6.0))
                    .cursor_pointer()
                    .flex()
                    .items_center()
                    .gap(px(4.0))
                    .text_size(px(12.0))
                    .text_color(p.text_3)
                    .hover(|st| st.bg(p.surface_3).text_color(p.text_2))
                    .on_click(cx.listener(|view, _, _, cx| view.add_page(cx)))
                    .child(Icon::new(AssetIcon::Plus).xsmall())
                    .child("Page"),
            );
        }
        Some(
            div()
                .id("nb-strip")
                .test_support()
                .w(px(STRIP_W))
                .h_full()
                .flex_none()
                .flex()
                .flex_col()
                .bg(p.surface_2)
                .border_r_1()
                .border_color(p.border)
                .child(
                    div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .px(px(10.0))
                        .h(px(34.0))
                        .flex_none()
                        .child(
                            div()
                                .text_size(px(11.0))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(p.text_3)
                                .child("PAGES"),
                        )
                        .child(toggle(self, true, cx)),
                )
                .child(list)
                .into_any_element(),
        )
    }

    /// The line under a row or thumbnail that asks to confirm a delete: nothing is removed until
    /// Delete is pressed here.
    #[allow(clippy::too_many_arguments)]
    fn render_confirm(
        &self,
        p: Palette,
        id: String,
        confirm_id: String,
        cancel_id: String,
        question: &'static str,
        target: String,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let chip = |id: String, label: &'static str, color: Hsla| {
            div()
                .id(id)
                .test_support()
                .px(px(6.0))
                .py(px(2.0))
                .rounded(px(4.0))
                .cursor_pointer()
                .text_size(px(11.0))
                .text_color(color)
                .hover(|st| st.bg(p.surface_3))
                .child(label)
        };
        div()
            .id(id)
            .test_support()
            .px(px(8.0))
            .py(px(2.0))
            .flex()
            .flex_wrap()
            .items_center()
            .gap(px(4.0))
            .text_size(px(11.0))
            .text_color(p.danger)
            .child(question)
            .child(
                chip(confirm_id, "Delete", p.danger)
                    .on_click(cx.listener(move |view, _, _, cx| view.press_delete(&target, cx))),
            )
            .child(
                chip(cancel_id, "Cancel", p.text_2).on_click(cx.listener(|view, _, _, cx| {
                    view.delete_armed = None;
                    cx.notify();
                })),
            )
            .into_any_element()
    }

    fn icon_button(
        &self,
        id: impl Into<gpui_kit::ElementId>,
        icon: AssetIcon,
        p: Palette,
        active: bool,
    ) -> impl gpui_kit::StatefulInteractiveElement + IntoElement {
        div()
            .id(id)
            .test_support()
            .map(|d| crate::touch_input::sized(d, self.touch.big))
            .size(px(22.0))
            .flex_none()
            .rounded(px(5.0))
            .cursor_pointer()
            .flex()
            .items_center()
            .justify_center()
            .when(active, |this| this.bg(p.accent_soft))
            .hover(|st| st.bg(p.surface_3))
            .child(Icon::new(icon).xsmall().text_color(if active {
                p.accent_text
            } else {
                p.text_2
            }))
    }

    /// A ribbon control: a 28 px tall pill that shows its state and drops its handlers when it
    /// cannot be used (the caller adds on_click only when enabled).
    fn ribbon_button(
        &self,
        id: String,
        p: Palette,
        active: bool,
        enabled: bool,
    ) -> impl gpui_kit::StatefulInteractiveElement
           + gpui_kit::ParentElement
           + gpui_kit::Styled
           + IntoElement {
        div()
            .id(id)
            .test_support()
            .map(|d| crate::touch_input::sized(d, self.touch.big))
            .h(px(28.0))
            .min_w(px(28.0))
            .px(px(7.0))
            .flex_none()
            .flex()
            .items_center()
            .justify_center()
            .gap(px(5.0))
            .rounded(px(7.0))
            .text_size(px(12.0))
            .bg(if active { p.accent_soft } else { p.surface })
            .text_color(if active { p.accent_text } else { p.text_2 })
            .when(enabled, |this| {
                this.cursor_pointer()
                    .hover(|st| st.bg(if active { p.accent_soft } else { p.surface_3 }))
            })
            .when(!enabled, |this| this.opacity(0.4))
    }

    fn ribbon_separator(&self, p: Palette) -> gpui_kit::Div {
        div()
            .w(px(1.0))
            .h(px(18.0))
            .mx(px(4.0))
            .flex_none()
            .bg(p.border)
    }

    fn tool_icon(tool: Tool) -> AssetIcon {
        match tool {
            Tool::Pen => AssetIcon::Pencil,
            Tool::Highlighter => AssetIcon::Highlighter,
            Tool::Eraser => AssetIcon::Eraser,
            Tool::Text => AssetIcon::Type,
            Tool::Select => AssetIcon::MousePointer2,
        }
    }

    /// The tool ribbon above the pages: tools, swatches and widths, undo and redo, the page
    /// template, add page and zoom. It wraps on a narrow window instead of clipping.
    fn render_ribbon(&self, p: Palette, cx: &mut Context<Self>) -> AnyElement {
        let editable = self.editable;
        let tool = self.active_tool();
        let page_template = self.state.selected_page().map(|pg| pg.template);
        let mut bar = div()
            .id("nb-ribbon")
            .test_support()
            .flex_none()
            .flex()
            .flex_wrap()
            .items_center()
            .justify_center()
            .gap_x(px(4.0))
            .gap_y(px(4.0))
            .px(px(10.0))
            .py(px(6.0))
            .bg(p.surface)
            .border_b_1()
            .border_color(p.border);
        for t in Tool::ALL {
            let enabled = editable || !t.mutates();
            let mut b = self
                .ribbon_button(format!("nb-tool-{}", t.key()), p, tool == t, enabled)
                .child(
                    Icon::new(Self::tool_icon(t))
                        .xsmall()
                        .text_color(if tool == t { p.accent_text } else { p.text_2 }),
                )
                .child(t.label());
            if enabled {
                b = b.on_click(cx.listener(move |view, _, _, cx| view.set_tool(t, cx)));
            }
            bar = bar.child(b);
        }
        bar = bar.child(self.ribbon_separator(p));
        // Swatches: pen and highlighter ink, and the colour of new (or open) text.
        let colors_on = editable && tool.has_color();
        for (i, c) in INK_COLORS.iter().enumerate() {
            let chosen = self.color_ix == i && self.ink_custom.is_none();
            let mut s = div()
                .id(format!("nb-color-{i}"))
                .test_support()
                .size(px(22.0))
                .flex_none()
                .flex()
                .items_center()
                .justify_center()
                .rounded_full()
                .border_2()
                .border_color(if chosen && colors_on {
                    p.accent
                } else {
                    clear()
                })
                .child(div().size(px(14.0)).rounded_full().bg(color(c)))
                .when(!colors_on, |this| this.opacity(0.35));
            if colors_on {
                s = s
                    .cursor_pointer()
                    .on_click(cx.listener(move |view, _, _, cx| view.pick_color(i, cx)));
            }
            bar = bar.child(s);
        }
        bar = bar.child(self.custom_ink_button("nb-color-custom", p, colors_on, false, cx));
        bar = bar.child(self.ribbon_separator(p));
        let widths_on = editable && tool.has_width();
        // Text and Select have no sizes: the disabled dots show the pen's.
        let sized = if tool.has_width() { tool } else { Tool::Pen };
        for i in 0..3 {
            let b = self
                .ribbon_button(
                    format!("nb-width-{i}"),
                    p,
                    self.chosen_width(sized) == i && widths_on,
                    widths_on,
                )
                .w(px(28.0))
                .px(px(0.0));
            bar = bar.child(self.width_dot(b, "nb-width", i, sized, widths_on, p, cx));
        }
        bar = bar.child(self.ribbon_separator(p));
        let size_on = editable && (tool == Tool::Text || self.open_box().is_some());
        let size_step = |id: &str, label: &'static str, delta: i32, cx: &mut Context<Self>| {
            let mut b = self
                .ribbon_button(id.into(), p, false, size_on)
                .child(label);
            if size_on {
                // The bar must not take the text box's focus.
                b = b
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_click(cx.listener(move |view, _, _, cx| view.step_text_size(delta, cx)));
            }
            b
        };
        bar = bar
            .child(size_step("nb-size-down", "A-", -1, cx))
            .child(
                div()
                    .id("nb-size")
                    .test_support()
                    .min_w(px(22.0))
                    .flex()
                    .justify_center()
                    .text_size(px(12.0))
                    .text_color(p.text_2)
                    .when(!size_on, |this| this.opacity(0.4))
                    .child(format!("{}", self.text_size_now())),
            )
            .child(size_step("nb-size-up", "A+", 1, cx));
        bar = bar.child(self.ribbon_separator(p));
        let (can_undo, can_redo) = (editable && self.can_undo(), editable && self.can_redo());
        let mut undo = self
            .ribbon_button("nb-undo".into(), p, false, can_undo)
            .child(Icon::new(AssetIcon::Undo2).xsmall());
        if can_undo {
            undo = undo.on_click(cx.listener(|view, _, _, cx| view.undo(cx)));
        }
        let mut redo = self
            .ribbon_button("nb-redo".into(), p, false, can_redo)
            .child(Icon::new(AssetIcon::Redo2).xsmall());
        if can_redo {
            redo = redo.on_click(cx.listener(|view, _, _, cx| view.redo(cx)));
        }
        let can_delete = editable && self.selection.is_some();
        let mut delete = self
            .ribbon_button("nb-delete-selection".into(), p, false, can_delete)
            .child(Icon::new(AssetIcon::Trash).xsmall());
        if can_delete {
            delete = delete.on_click(cx.listener(|view, _, _, cx| view.delete_selection(cx)));
        }
        bar = bar
            .child(undo)
            .child(redo)
            .child(delete)
            .child(self.ribbon_separator(p));
        let templates_on = editable && page_template.is_some_and(|t| t != PageTemplate::Doc);
        for t in TEMPLATES {
            let mut b = self
                .ribbon_button(
                    format!("nb-template-{}", t.as_str()),
                    p,
                    page_template == Some(t),
                    templates_on,
                )
                .child(template_label(t));
            if templates_on {
                b = b.on_click(cx.listener(move |view, _, _, cx| view.set_template(t, cx)));
            }
            bar = bar.child(b);
        }
        bar = bar.child(self.ribbon_separator(p));
        let mut add = self
            .ribbon_button("nb-ribbon-add-page".into(), p, false, editable)
            .child(Icon::new(AssetIcon::Plus).xsmall())
            .child("Page");
        if editable {
            add = add.on_click(cx.listener(|view, _, _, cx| view.add_page(cx)));
        }
        bar = bar.child(add);
        let can_import = editable && self.pdf.importing.is_none();
        let mut import = self
            .ribbon_button("nb-import-pdf".into(), p, false, can_import)
            .child(Icon::new(AssetIcon::FileText).xsmall())
            .child("Import PDF");
        if can_import {
            import = import.on_click(cx.listener(|view, _, _, cx| view.choose_pdf(cx)));
        }
        bar.child(import).into_any_element()
    }

    /// Puts size slot `i` of `tool` into `button`: a dot that grows with the size. When `on`, a
    /// click chooses the slot; on the chosen one, or with the right button, it opens the slider.
    #[allow(clippy::too_many_arguments)]
    fn width_dot<B>(
        &self,
        button: B,
        id: &str,
        i: usize,
        tool: Tool,
        on: bool,
        p: Palette,
        cx: &mut Context<Self>,
    ) -> B
    where
        B: gpui_kit::StatefulInteractiveElement + gpui_kit::ParentElement + gpui_kit::Styled,
    {
        let (min, max) = InkPresets::range(tool).unwrap_or((0.0, 1.0));
        let share = ((self.presets.get(tool, i) - min) / (max - min)).clamp(0.0, 1.0);
        let diameter = (4.0 + 14.0 * share.sqrt()) as f32;
        let chosen = self.chosen_width(tool) == i;
        let rects = Rc::clone(&self.dot_rects);
        let button = button
            .relative()
            .child(
                canvas(
                    move |bounds, _, _| rects.borrow_mut()[i] = bounds,
                    |_, _, _, _| {},
                )
                .absolute()
                .size_full(),
            )
            .child(
                div()
                    .id(format!("{id}-dot-{i}"))
                    .test_support()
                    .size(px(diameter))
                    .flex_none()
                    .rounded_full()
                    .bg(if chosen && on {
                        p.accent_text
                    } else {
                        p.text_2
                    }),
            );
        if !on {
            return button;
        }
        button
            .on_click(cx.listener(move |view, _, _, cx| {
                if view.chosen_width(view.active_tool()) == i {
                    view.open_width_popover(i, cx);
                } else {
                    view.pick_width(i, cx);
                }
            }))
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |view, _, _, cx| view.open_width_popover(i, cx)),
            )
    }

    /// The button after the swatches: any colour, from the picker.
    fn custom_ink_button(
        &self,
        id: &'static str,
        p: Palette,
        enabled: bool,
        then_pen: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let chosen = self.ink_custom.is_some() && enabled;
        let mut b = div()
            .id(id)
            .test_support()
            .size(px(22.0))
            .flex_none()
            .flex()
            .items_center()
            .justify_center()
            .rounded_full()
            .border_2()
            .border_color(if chosen { p.accent } else { clear() })
            .child(match &self.ink_custom {
                Some(c) => div()
                    .size(px(14.0))
                    .rounded_full()
                    .border_1()
                    .border_color(p.border_strong)
                    .bg(color(c))
                    .into_any_element(),
                None => Icon::new(AssetIcon::Plus)
                    .xsmall()
                    .text_color(p.text_2)
                    .into_any_element(),
            })
            .when(!enabled, |this| this.opacity(0.35));
        if enabled {
            b = b
                .cursor_pointer()
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_click(cx.listener(move |view, _, window, cx| {
                    if then_pen {
                        view.set_tool(Tool::Pen, cx);
                    }
                    view.open_ink_picker(window, cx);
                }));
        }
        b.into_any_element()
    }

    /// The picker over a backdrop that closes it; drags are followed there, as they leave it.
    fn render_ink_picker(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let picker = self.ink_picker.as_ref()?.view.clone();
        Some(
            deferred(
                div()
                    .id("nb-ink-picker-backdrop")
                    .absolute()
                    .inset_0()
                    .occlude()
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|view, _, window, cx| {
                            view.close_ink_picker(window, cx);
                            cx.stop_propagation();
                        }),
                    )
                    .on_mouse_move(cx.listener(|view, ev: &MouseMoveEvent, _, cx| {
                        let Some(open) = &view.ink_picker else {
                            return;
                        };
                        let out = open.view.update(cx, |p, cx| p.finish_mouse_move(ev, cx));
                        if let Some(out) = out {
                            view.ink_picker_event(&out, cx);
                        }
                    }))
                    .on_mouse_up(
                        MouseButton::Left,
                        cx.listener(|view, ev: &MouseUpEvent, _, cx| {
                            let Some(open) = &view.ink_picker else {
                                return;
                            };
                            let out = open
                                .view
                                .update(cx, |p, cx| p.finish_mouse_up(ev.button, cx));
                            if let Some(out) = out {
                                view.ink_picker_event(&out, cx);
                            }
                        }),
                    )
                    .child(div().absolute().top(px(54.0)).right(px(14.0)).child(picker)),
            )
            .into_any_element(),
        )
    }

    /// The slider of a width dot, over a backdrop that takes every press outside it, so that such a
    /// press only closes the popover.
    fn render_width_popover(&self, p: Palette, cx: &mut Context<Self>) -> Option<AnyElement> {
        let open = self.width_popover.as_ref()?;
        let at = self.dot_rects.borrow()[open.slot].bottom_left();
        let value = self.presets.get(open.tool, open.slot);
        let close =
            |view: &mut Self, _: &MouseDownEvent, _: &mut Window, cx: &mut Context<Self>| {
                view.close_width_popover(cx);
                cx.stop_propagation();
            };
        let step = |id: &str, label: &'static str, by: f64, cx: &mut Context<Self>| {
            self.ribbon_button(id.into(), p, false, true)
                .child(label)
                .on_click(cx.listener(move |view, _, window, cx| view.step_width(by, window, cx)))
        };
        let panel = div()
            .id("nb-width-popover")
            .test_support()
            .track_focus(&self.popover_focus)
            .occlude()
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_mouse_down(MouseButton::Right, |_, _, cx| cx.stop_propagation())
            // Outside the view (the shell's top bar) the backdrop does not reach.
            .on_mouse_down_out(cx.listener(|view, _, _, cx| {
                view.close_width_popover(cx);
            }))
            .w(px(260.0))
            .flex()
            .items_center()
            .gap(px(6.0))
            .p(px(8.0))
            .rounded(px(8.0))
            .bg(p.surface)
            .border_1()
            .border_color(p.border_strong)
            .shadow_md()
            .child(step("nb-width-minus", "-", -1.0, cx))
            .child(
                div().flex_1().child(
                    Slider::new(&open.slider)
                        .horizontal()
                        .bg(p.accent)
                        .accessibility_label("Size"),
                ),
            )
            .child(step("nb-width-plus", "+", 1.0, cx))
            .child(
                div()
                    .w(px(22.0))
                    .text_size(px(11.5))
                    .text_color(p.text_2)
                    .child(format!("{value}")),
            );
        Some(
            deferred(
                div()
                    .id("nb-width-backdrop")
                    .absolute()
                    .inset_0()
                    .occlude()
                    .on_mouse_down(MouseButton::Left, cx.listener(close))
                    .on_mouse_down(MouseButton::Right, cx.listener(close))
                    .child(
                        anchored()
                            .position(at + point(px(0.0), px(4.0)))
                            .snap_to_window()
                            .child(panel),
                    ),
            )
            .into_any_element(),
        )
    }

    fn render_sidebar(&self, p: Palette, cx: &mut Context<Self>) -> AnyElement {
        let mut list = div()
            .id("nb-list")
            .test_support()
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .p_2()
            .flex()
            .flex_col()
            .gap(px(2.0));
        for nb in &self.state.list {
            let active = self.state.selection.notebook.as_deref() == Some(nb.id.as_str());
            let renaming = self.renaming.as_deref() == Some(nb.id.as_str());
            let armed = self.delete_armed.as_deref() == Some(nb.id.as_str());
            let (open_id, menu_id, press_id, confirm_id) =
                (nb.id.clone(), nb.id.clone(), nb.id.clone(), nb.id.clone());
            let row = div()
                .id(format!("nb-row-{}", nb.id))
                .test_support()
                .on_mouse_down(
                    MouseButton::Right,
                    cx.listener(move |view, ev: &MouseDownEvent, _, cx| {
                        view.open_menu(NbTarget::Notebook(menu_id.clone()), ev.position, cx);
                    }),
                )
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |view, ev: &MouseDownEvent, _, cx| {
                        view.start_press(NbTarget::Notebook(press_id.clone()), ev.position, cx);
                    }),
                )
                .flex()
                .items_center()
                .gap(px(4.0))
                .px(px(6.0))
                .h(px(28.0))
                .rounded(px(6.0))
                .bg(if active {
                    p.accent_soft
                } else {
                    p.surface_sidebar
                })
                .hover(|st| st.bg(if active { p.accent_soft } else { p.surface_2 }))
                .child(
                    Icon::new(if self.documents {
                        AssetIcon::FileText
                    } else {
                        AssetIcon::NotebookPen
                    })
                    .xsmall()
                    .text_color(if active {
                        p.accent_text
                    } else if self.documents {
                        p.documents
                    } else {
                        p.notebooks
                    }),
                )
                .child(if renaming {
                    div()
                        .flex_1()
                        .min_w_0()
                        .on_key_down(cx.listener(|view, ev: &gpui_kit::KeyDownEvent, _, cx| {
                            if ev.keystroke.key == "escape" {
                                view.renaming = None;
                                view.pending_rename_text = None;
                                cx.notify();
                            }
                        }))
                        .child(Input::new(&self.rename_input).id("nb-rename-input"))
                        .into_any_element()
                } else {
                    div()
                        .id(format!("nb-open-{}", nb.id))
                        .test_support()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .cursor_pointer()
                        .text_color(if active { p.accent_text } else { p.text })
                        .font_weight(if active {
                            FontWeight::MEDIUM
                        } else {
                            FontWeight::NORMAL
                        })
                        .on_click(cx.listener(move |view, _, _, cx| {
                            if !view.suppress_click {
                                view.select_notebook(&open_id, cx);
                            }
                        }))
                        .child(nb.title.clone())
                        .into_any_element()
                });
            list = list.child(row);
            if armed {
                list = list.child(self.render_confirm(
                    p,
                    format!("nb-delete-hint-{}", nb.id),
                    format!("nb-delete-confirm-{}", nb.id),
                    format!("nb-delete-cancel-{}", nb.id),
                    if self.documents {
                        "Delete this document?"
                    } else {
                        "Delete this notebook and its pages?"
                    },
                    confirm_id,
                    cx,
                ));
            }
        }
        div()
            .flex()
            .flex_col()
            .flex_none()
            .w(px(self.sidebar_width))
            .max_w_full()
            .h_full()
            .bg(p.surface_sidebar)
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .p_3()
                    .child(
                        div()
                            .text_size(px(13.0))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(p.text)
                            .child(if self.documents {
                                "Documents"
                            } else {
                                "Notebooks"
                            }),
                    )
                    .when(self.editable, |this| {
                        this.child(
                            div()
                                .id("nb-new")
                                .test_support()
                                .size(px(26.0))
                                .rounded(px(6.0))
                                .bg(p.surface_2)
                                .border_1()
                                .border_color(p.border)
                                .cursor_pointer()
                                .hover(|st| st.bg(p.surface_3).border_color(p.border_strong))
                                .flex()
                                .items_center()
                                .justify_center()
                                .on_click(cx.listener(|view, _, _, cx| view.create_notebook(cx)))
                                .child(Icon::new(AssetIcon::Plus).xsmall().text_color(p.text_2)),
                        )
                    }),
            )
            .child(list)
            .when(self.documents, |this| {
                this.child(self.render_outline(p, cx))
            })
            .into_any_element()
    }

    /// The headings of the open document; a click puts the cursor in one.
    fn render_outline(&self, p: Palette, cx: &mut Context<Self>) -> AnyElement {
        let outline = cboard_notes::notes::doc_outline(&self.state.pages);
        div()
            .id("doc-outline")
            .test_support()
            .flex_none()
            .max_h(px(220.0))
            .overflow_y_scroll()
            .border_t_1()
            .border_color(p.border)
            .p_2()
            .flex()
            .flex_col()
            .gap(px(2.0))
            .child(
                div()
                    .px(px(6.0))
                    .py(px(2.0))
                    .text_size(px(11.0))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(p.text_3)
                    .child("OUTLINE"),
            )
            .when(outline.intro_marks > 0, |this| {
                this.child(
                    div()
                        .id("doc-outline-intro")
                        .test_support()
                        .px(px(6.0))
                        .py(px(2.0))
                        .flex()
                        .gap(px(6.0))
                        .text_size(px(12.0))
                        .text_color(p.text_3)
                        .child(div().flex_1().child("Before the first heading"))
                        .child(marks_label(outline.intro_marks)),
                )
            })
            .children(if outline.headings.is_empty() {
                vec![div()
                    .px(px(6.0))
                    .text_size(px(12.0))
                    .text_color(p.text_3)
                    .child("Headings appear here.")
                    .into_any_element()]
            } else {
                outline
                    .headings
                    .iter()
                    .map(|h| {
                        let id = h.block.clone();
                        div()
                            .id(format!("doc-outline-{}", h.block))
                            .test_support()
                            .pl(px(6.0 + 12.0 * f32::from(h.level.saturating_sub(1))))
                            .py(px(2.0))
                            .rounded(px(4.0))
                            .cursor_pointer()
                            .truncate()
                            .text_size(px(12.5))
                            .text_color(p.text_2)
                            .hover(|st| st.bg(p.surface_2))
                            .on_click(cx.listener(move |view, _, _, cx| view.begin_edit(&id, cx)))
                            .flex()
                            .items_center()
                            .gap(px(6.0))
                            .child(div().flex_1().min_w_0().truncate().child(h.title.clone()))
                            .when(h.marks > 0, |this| {
                                this.child(
                                    div()
                                        .id(format!("doc-outline-marks-{}", h.block))
                                        .test_support()
                                        .flex_none()
                                        .text_size(px(11.0))
                                        .text_color(p.text_3)
                                        .child(marks_label(h.marks)),
                                )
                            })
                            .into_any_element()
                    })
                    .collect()
            })
            .into_any_element()
    }

    /// The format bar of a document: the block type of the block last edited, the inline marks of
    /// the selection, and the Annotate toggle.
    /// A 28 px icon button of the format bar: it shows its state, takes no focus from the open
    /// block, and drops its look of being usable when it is disabled. The caller adds on_click.
    fn bar_icon(
        &self,
        p: Palette,
        id: &'static str,
        icon: AssetIcon,
        tip: &'static str,
        active: bool,
        enabled: bool,
    ) -> impl gpui_kit::StatefulInteractiveElement
           + gpui_kit::ParentElement
           + gpui_kit::Styled
           + IntoElement {
        div()
            .id(id)
            .test_support()
            .h(px(28.0))
            .min_w(px(26.0))
            .flex_none()
            .px(px(4.0))
            .rounded(px(6.0))
            .flex()
            .items_center()
            .justify_center()
            .bg(if active { p.accent_soft } else { p.surface })
            .when(enabled, |this| {
                this.cursor_pointer()
                    .hover(|st| st.bg(if active { p.accent_soft } else { p.surface_2 }))
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            })
            .when(!enabled, |this| {
                this.opacity(0.4)
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            })
            .tooltip(move |window, cx| {
                gpui_kit::component::tooltip::Tooltip::new(tip).build(window, cx)
            })
            .child(Icon::new(icon).xsmall().text_color(if active {
                p.accent_text
            } else {
                p.text_2
            }))
    }

    /// Records where an element was painted, so a popover can open under it.
    fn bar_anchor(&self, key: &'static str) -> impl IntoElement {
        let rects = Rc::clone(&self.bar_rects);
        canvas(
            move |bounds, _, _| {
                rects.borrow_mut().insert(key, bounds);
            },
            |_, _, _, _| {},
        )
        .absolute()
        .size_full()
    }

    fn render_doc_bar(&self, p: Palette, cx: &mut Context<Self>) -> AnyElement {
        use crate::notebooks_model::DocBlock;
        let target = self
            .doc_target()
            .and_then(|id| self.state.block(&id))
            .cloned();
        let current = target.as_ref().map(DocBlock::of);
        let look = target.as_ref().map(|b| b.look).unwrap_or_default();
        let active_marks = if self.annotate {
            Vec::new()
        } else {
            self.active_doc_marks(cx)
        };
        let marks_total = cboard_notes::notes::doc_outline(&self.state.pages).total_marks();
        let editable = self.editable;
        let button = |id: String, active: bool| {
            div()
                .id(id)
                .test_support()
                .h(px(28.0))
                .min_w(px(28.0))
                .flex_none()
                .px(px(6.0))
                .rounded(px(6.0))
                .flex()
                .items_center()
                .justify_center()
                .border_1()
                .border_color(if active { p.accent } else { p.surface })
                .text_size(px(12.5))
                .font_weight(if active {
                    FontWeight::SEMIBOLD
                } else {
                    FontWeight::MEDIUM
                })
                .text_color(if active { p.accent_text } else { p.text_2 })
                .bg(if active { p.accent_soft } else { p.surface })
        };
        let rule = || {
            div()
                .w(px(1.0))
                .h(px(18.0))
                .mx(px(4.0))
                .flex_none()
                .bg(p.border)
        };
        let row = |id: &'static str| {
            div()
                .id(id)
                .test_support()
                .h(px(38.0))
                .flex_none()
                .flex()
                .items_center()
                .gap(px(2.0))
                .px(px(8.0))
                // Wider than a narrow window: it scrolls instead of clipping.
                .overflow_x_scroll()
        };
        let annotate_button = button("doc-annotate".to_owned(), self.annotate)
            .px(px(10.0))
            .gap(px(6.0))
            .when(editable || self.annotate, |this| {
                this.cursor_pointer()
                    .hover(|st| {
                        st.bg(if self.annotate {
                            p.accent_soft
                        } else {
                            p.surface_2
                        })
                    })
                    .on_click(cx.listener(|view, _, _, cx| {
                        let on = !view.annotate;
                        view.set_annotate(on, cx);
                    }))
            })
            .child("Annotate")
            .when(marks_total > 0, |this| {
                this.child(
                    div()
                        .id("doc-annotate-count")
                        .test_support()
                        .text_size(px(11.0))
                        .text_color(p.text_3)
                        .child(format!("{marks_total}")),
                )
            });
        let outer = div()
            .id("doc-bar")
            .test_support()
            .flex_none()
            .flex()
            .flex_col()
            .bg(p.surface)
            .border_b_1()
            .border_color(p.border)
            // Nothing on the bar takes the focus or ends a selection: the open block keeps its
            // text selected and a selected document stays selected.
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation());
        if self.annotate {
            let mut bar = row("doc-bar-row-1");
            for (tool, label) in [(Tool::Pen, "Pen"), (Tool::Eraser, "Eraser")] {
                let active = self.tool == tool;
                bar = bar.child(
                    button(format!("doc-ink-{}", label.to_lowercase()), active)
                        .when(editable, |this| {
                            this.cursor_pointer()
                                .hover(|st| st.bg(if active { p.accent_soft } else { p.surface_2 }))
                                .on_click(
                                    cx.listener(move |view, _, _, cx| view.set_tool(tool, cx)),
                                )
                        })
                        .child(label),
                );
            }
            bar = bar.child(rule());
            for (ix, code) in INK_COLORS.iter().enumerate() {
                let active =
                    self.color_ix == ix && self.ink_custom.is_none() && self.tool != Tool::Eraser;
                bar = bar.child(
                    div()
                        .id(format!("doc-ink-color-{ix}"))
                        .test_support()
                        .size(px(22.0))
                        .flex()
                        .items_center()
                        .justify_center()
                        .cursor_pointer()
                        .on_click(cx.listener(move |view, _, _, cx| {
                            view.pick_color(ix, cx);
                            view.set_tool(Tool::Pen, cx);
                        }))
                        .child(
                            div()
                                .size(px(if active { 16.0 } else { 13.0 }))
                                .rounded(px(8.0))
                                .bg(color(code))
                                .border_1()
                                .border_color(if active { p.accent } else { p.border_strong }),
                        ),
                );
            }
            bar = bar.child(self.custom_ink_button("doc-ink-color-custom", p, editable, true, cx));
            bar = bar.child(rule());
            let sized = if self.tool.has_width() {
                self.tool
            } else {
                Tool::Pen
            };
            for i in 0..3 {
                let on = editable && self.tool.has_width();
                let b = button(
                    format!("doc-width-{i}"),
                    on && self.chosen_width(sized) == i,
                )
                .when(on, |this| this.cursor_pointer());
                bar = bar.child(self.width_dot(b, "doc-width", i, sized, on, p, cx));
            }
            return outer
                .child(bar.child(rule()).child(annotate_button))
                .into_any_element();
        }

        // One row, so the bar never takes a second line: when the window is narrower than the row it
        // scrolls sideways. History, style, font, size, marks, colours, align, lists, indent, find.
        let (can_undo, can_redo) = (self.can_doc_undo(cx), self.can_doc_redo());
        // The tools scroll sideways when the window is narrow; Find and Annotate stay in reach.
        let mut top = div()
            .id("doc-bar-scroll")
            .test_support()
            .flex_1()
            .min_w_0()
            .h_full()
            .flex()
            .items_center()
            .gap(px(2.0))
            .pl(px(8.0))
            .overflow_x_scroll();
        let mut undo = self.bar_icon(
            p,
            "doc-undo",
            AssetIcon::Undo2,
            "Undo (Ctrl+Z)",
            false,
            can_undo,
        );
        if can_undo {
            undo = undo.on_click(cx.listener(|view, _, window, cx| view.doc_undo(window, cx)));
        }
        let mut redo = self.bar_icon(
            p,
            "doc-redo",
            AssetIcon::Redo2,
            "Redo (Ctrl+Y)",
            false,
            can_redo,
        );
        if can_redo {
            redo = redo.on_click(cx.listener(|view, _, window, cx| view.doc_redo(window, cx)));
        }
        let mut clear = self.bar_icon(
            p,
            "doc-clear-format",
            AssetIcon::RemoveFormatting,
            "Clear formatting (Ctrl+\\)",
            false,
            editable,
        );
        if editable {
            clear = clear
                .on_click(cx.listener(|view, _, window, cx| view.clear_formatting(window, cx)));
        }
        let size_now = target
            .as_ref()
            .map_or(11, |b| Self::block_size(b).round() as i32);
        let step = |id: &'static str, icon: AssetIcon, tip: &'static str, delta: i32| {
            let mut b = self.bar_icon(p, id, icon, tip, false, editable);
            if editable {
                b = b.on_click(
                    cx.listener(move |view, _, window, cx| view.step_size(delta, window, cx)),
                );
            }
            b
        };
        let style_open = self.doc_menu == Some(DocMenu::Style);
        let style_button = button("doc-style".to_owned(), style_open)
            .relative()
            .w(px(94.0))
            .justify_between()
            .gap(px(4.0))
            .when(editable, |this| {
                this.cursor_pointer()
                    .hover(|st| st.bg(p.surface_2))
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_click(cx.listener(|view, _, _, cx| view.toggle_menu(DocMenu::Style, cx)))
            })
            .child(self.bar_anchor("doc-style"))
            .child(current.map_or("Normal", style_label))
            .child(
                Icon::new(AssetIcon::ChevronDown)
                    .xsmall()
                    .text_color(p.text_3),
            );
        let align_open = self.doc_menu == Some(DocMenu::Align);
        let align_button = button("doc-align".to_owned(), align_open)
            .relative()
            .w(px(46.0))
            .justify_between()
            .gap(px(1.0))
            .when(editable, |this| {
                this.cursor_pointer()
                    .hover(|st| st.bg(p.surface_2))
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_click(cx.listener(|view, _, _, cx| view.toggle_menu(DocMenu::Align, cx)))
            })
            .child(self.bar_anchor("doc-align"))
            .child(
                Icon::new(align_icon(look.align))
                    .xsmall()
                    .text_color(p.text_2),
            )
            .child(
                Icon::new(AssetIcon::ChevronDown)
                    .xsmall()
                    .text_color(p.text_3),
            );
        let font_open = self.doc_menu == Some(DocMenu::Font);
        let font_button = button("doc-font".to_owned(), font_open)
            .relative()
            .w(px(66.0))
            .justify_between()
            .gap(px(4.0))
            .when(editable, |this| {
                this.cursor_pointer()
                    .hover(|st| st.bg(p.surface_2))
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_click(cx.listener(|view, _, _, cx| view.toggle_menu(DocMenu::Font, cx)))
            })
            .child(self.bar_anchor("doc-font"))
            .child(look.font.label())
            .child(
                Icon::new(AssetIcon::ChevronDown)
                    .xsmall()
                    .text_color(p.text_3),
            );
        top = top
            .child(undo)
            .child(redo)
            .child(rule())
            .child(style_button)
            .child(font_button)
            .child(step("doc-size-down", AssetIcon::Minus, "Smaller text", -1))
            .child(
                div()
                    .id("doc-size")
                    .test_support()
                    .min_w(px(26.0))
                    .flex_none()
                    .flex()
                    .justify_center()
                    .text_size(px(12.5))
                    .text_color(p.text)
                    .child(format!("{size_now}")),
            )
            .child(step("doc-size-up", AssetIcon::Plus, "Larger text", 1))
            .child(rule());
        for mark in Mark::ALL {
            let active = active_marks.contains(&mark);
            top = top.child(
                button(format!("doc-mark-{}", mark.key()), active)
                    .when(mark == Mark::Bold, |this| {
                        this.font_weight(FontWeight::BOLD)
                    })
                    .when(mark == Mark::Italic, |this| this.italic())
                    .when(mark == Mark::Underline, |this| this.underline())
                    .when(mark == Mark::Strike, |this| this.line_through())
                    .when(editable, |this| {
                        this.cursor_pointer()
                            .hover(|st| st.bg(if active { p.accent_soft } else { p.surface_2 }))
                            // The bar must not take the field's focus (and so its selection).
                            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                            .on_click(cx.listener(move |view, _, window, cx| {
                                view.toggle_mark(mark, window, cx)
                            }))
                    })
                    .child(mark.label()),
            );
        }
        top = top.child(rule());
        for (kind, id, icon, tip, menu) in [
            (
                ColorMark::Text,
                "doc-text-color",
                AssetIcon::Baseline,
                "Text color",
                DocMenu::TextColor,
            ),
            (
                ColorMark::Highlight,
                "doc-highlight",
                AssetIcon::Highlighter,
                "Highlight color",
                DocMenu::Highlight,
            ),
        ] {
            let now = self.active_color(kind, cx);
            let open = self.doc_menu == Some(menu);
            let swatch = now.as_deref().map_or(
                if kind == ColorMark::Text {
                    p.text_3
                } else {
                    p.border_strong
                },
                color,
            );
            top = top.child(
                self.bar_icon(p, id, icon, tip, open, editable)
                    .relative()
                    .flex_col()
                    .gap(px(1.0))
                    .child(self.bar_anchor(id))
                    .child(div().w(px(14.0)).h(px(3.0)).rounded(px(1.5)).bg(swatch))
                    .when(editable, |this| {
                        this.on_click(cx.listener(move |view, _, _, cx| view.toggle_menu(menu, cx)))
                    }),
            );
        }

        // Lists stay on the bar as icons; the other block types are in the Style menu.
        top = top.child(rule()).child(align_button);
        // The rest are plain buttons: when the row is too narrow for them they move to the
        // "more" menu, last group first, so the bar never wraps.
        let mut lists: Vec<AnyElement> = Vec::new();
        let mut indents: Vec<AnyElement> = Vec::new();
        for kind in [DocBlock::List, DocBlock::Numbered, DocBlock::Task] {
            let active = current == Some(kind);
            lists.push(
                button(format!("doc-fmt-{}", kind.id()), active)
                    .when(editable, |this| {
                        this.cursor_pointer()
                            .hover(|st| st.bg(if active { p.accent_soft } else { p.surface_2 }))
                            .on_click(cx.listener(move |view, _, window, cx| {
                                view.set_doc_block(kind, window, cx)
                            }))
                    })
                    .when_some(doc_block_icon(kind), |this, (icon, tip)| {
                        this.tooltip(move |window, cx| {
                            gpui_kit::component::tooltip::Tooltip::new(tip).build(window, cx)
                        })
                        .child(
                            Icon::new(icon).xsmall().text_color(if active {
                                p.accent_text
                            } else {
                                p.text_2
                            }),
                        )
                    })
                    .into_any_element(),
            );
        }
        for (delta, id, icon, tip) in [
            (
                -1i8,
                "doc-outdent",
                AssetIcon::ListIndentDecrease,
                "Decrease indent (Shift+Tab)",
            ),
            (
                1,
                "doc-indent",
                AssetIcon::ListIndentIncrease,
                "Increase indent (Tab)",
            ),
        ] {
            let mut b = self.bar_icon(p, id, icon, tip, false, editable);
            if editable {
                b = b.on_click(
                    cx.listener(move |view, _, window, cx| view.indent_block(delta, window, cx)),
                );
            }
            indents.push(b.into_any_element());
        }
        let mut divider = self.bar_icon(
            p,
            "doc-divider",
            AssetIcon::Minus,
            "Insert divider (type --- and Enter)",
            false,
            editable,
        );
        let mut find = self.bar_icon(
            p,
            "doc-find-open",
            AssetIcon::Search,
            "Find and replace (Ctrl+F)",
            self.find_open,
            true,
        );
        if editable {
            divider = divider
                .on_click(cx.listener(|view, _, window, cx| view.insert_divider(window, cx)));
        }
        find = find.on_click(cx.listener(|view, _, _, cx| {
            if view.find_open() {
                view.find_open = false;
                cx.notify();
            } else {
                view.open_find(false, cx);
            }
        }));
        // What fits: the full bar is WIDE px; each group that does not fit goes to "more".
        let room = self
            .bar_rects
            .borrow()
            .get("doc-bar-row")
            .map_or(f32::MAX, |r| f32::from(r.size.width));
        let mut need = BAR_WIDE;
        let mut hidden = [false; 4]; // divider, clear, indent, lists
        for (ix, width) in [BAR_DIVIDER, BAR_CLEAR, BAR_INDENT, BAR_LISTS]
            .into_iter()
            .enumerate()
        {
            if need > room {
                need -= width - if ix == 0 { BAR_MORE } else { 0.0 };
                hidden[ix] = true;
            }
        }
        let mut more: Vec<AnyElement> = Vec::new();
        let groups = [
            (3, vec![divider.into_any_element()]),
            (2, vec![clear.into_any_element()]),
            (1, indents),
            (0, lists),
        ];
        // Bar order: lists, indent, clear, divider.
        for (ix, items) in groups.into_iter().rev() {
            if hidden[3 - ix] {
                more.extend(items);
            } else {
                top = top.child(rule()).children(items);
            }
        }
        if !more.is_empty() {
            let open = self.doc_menu == Some(DocMenu::More);
            top = top.child(rule()).child(
                self.bar_icon(p, "doc-more", AssetIcon::Ellipsis, "More", open, true)
                    .relative()
                    .child(self.bar_anchor("doc-more"))
                    .on_click(cx.listener(|view, _, _, cx| view.toggle_menu(DocMenu::More, cx))),
            );
        }
        *self.bar_overflow.borrow_mut() = more;
        let end = div()
            .id("doc-bar-end")
            .test_support()
            .flex_none()
            .h_full()
            .flex()
            .items_center()
            .gap(px(2.0))
            .px(px(8.0))
            .child(rule())
            .child(find)
            .child(annotate_button);
        outer
            .child(
                div()
                    .id("doc-bar-row-1")
                    .test_support()
                    .relative()
                    .h(px(38.0))
                    .w_full()
                    .flex_none()
                    .flex()
                    .items_center()
                    .child(self.bar_anchor("doc-bar-row"))
                    .child(top)
                    .child(end),
            )
            .into_any_element()
    }

    /// The popover of the format bar that is open: a colour palette or the font list, under the
    /// button that opened it.
    fn render_bar_menu(&self, p: Palette, cx: &mut Context<Self>) -> Option<AnyElement> {
        let menu = self.doc_menu?;
        let at = self
            .bar_rects
            .borrow()
            .get(menu.id())
            .copied()?
            .bottom_left();
        let mut panel = div()
            .id(format!("{}-menu", menu.id()))
            .test_support()
            .p(px(8.0))
            .rounded(px(8.0))
            .bg(p.surface)
            .border_1()
            .border_color(p.border_strong)
            .shadow_lg()
            .flex()
            .flex_col()
            .gap(px(6.0))
            // The popover must not take the field's focus (and so its selection).
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation());
        match menu {
            DocMenu::TextColor | DocMenu::Highlight => {
                let kind = if menu == DocMenu::TextColor {
                    ColorMark::Text
                } else {
                    ColorMark::Highlight
                };
                let now = self.active_color(kind, cx);
                let mut grid = div().w(px(5.0 * 28.0)).flex().flex_wrap().gap(px(4.0));
                for (ix, code) in kind.swatches().iter().enumerate() {
                    let active = now.as_deref() == Some(*code);
                    grid = grid.child(
                        div()
                            .id(format!("{}-{ix}", menu.id()))
                            .test_support()
                            .size(px(24.0))
                            .rounded(px(6.0))
                            .flex()
                            .items_center()
                            .justify_center()
                            .cursor_pointer()
                            .border_1()
                            .border_color(if active { p.accent } else { p.border })
                            .hover(|st| st.border_color(p.border_strong))
                            .on_click(cx.listener(move |view, _, window, cx| {
                                view.apply_color(kind, Some(code), window, cx)
                            }))
                            .child(div().size(px(16.0)).rounded(px(4.0)).bg(color(code))),
                    );
                }
                panel = panel.child(grid).child(
                    div()
                        .id(format!("{}-none", menu.id()))
                        .test_support()
                        .h(px(26.0))
                        .px(px(8.0))
                        .rounded(px(6.0))
                        .flex()
                        .items_center()
                        .cursor_pointer()
                        .text_size(px(12.5))
                        .text_color(p.text_2)
                        .hover(|st| st.bg(p.surface_2))
                        .on_click(cx.listener(move |view, _, window, cx| {
                            view.apply_color(kind, None, window, cx)
                        }))
                        .child(if kind == ColorMark::Text {
                            "Default color"
                        } else {
                            "No highlight"
                        }),
                );
            }
            DocMenu::Style => {
                let now = self
                    .doc_target()
                    .and_then(|id| self.state.block(&id))
                    .map(crate::notebooks_model::DocBlock::of);
                for kind in [
                    DocBlock::Paragraph,
                    DocBlock::Heading(1),
                    DocBlock::Heading(2),
                    DocBlock::Heading(3),
                    DocBlock::Quote,
                    DocBlock::Code,
                ] {
                    let on = now == Some(kind);
                    panel = panel.child(
                        div()
                            .id(format!("doc-fmt-{}", kind.id()))
                            .test_support()
                            .w(px(150.0))
                            .h(px(28.0))
                            .px(px(8.0))
                            .rounded(px(6.0))
                            .flex()
                            .items_center()
                            .justify_between()
                            .cursor_pointer()
                            .text_size(px(match kind {
                                DocBlock::Heading(1) => 16.0,
                                DocBlock::Heading(2) => 14.5,
                                _ => 13.0,
                            }))
                            .font_weight(if matches!(kind, DocBlock::Heading(_)) {
                                FontWeight::BOLD
                            } else {
                                FontWeight::NORMAL
                            })
                            .text_color(p.text)
                            .when(on, |this| this.bg(p.accent_soft))
                            .hover(|st| st.bg(p.surface_2))
                            .on_click(cx.listener(move |view, _, window, cx| {
                                view.doc_menu = None;
                                view.set_doc_block(kind, window, cx);
                            }))
                            .child(style_label(kind))
                            .when(on, |this| {
                                this.child(
                                    Icon::new(AssetIcon::Check)
                                        .xsmall()
                                        .text_color(p.accent_text),
                                )
                            }),
                    );
                }
            }
            DocMenu::Export => panel = panel.children(self.export_choices(p, cx)),
            DocMenu::More => {
                let items: Vec<AnyElement> = self.bar_overflow.take();
                panel = panel.child(div().flex().items_center().gap(px(2.0)).children(items));
            }
            DocMenu::Align => {
                let now = self
                    .doc_target()
                    .and_then(|id| self.state.block(&id))
                    .map(|b| b.look.align);
                for (align, id, tip) in [
                    (Align::Left, "doc-align-left", "Align left  Ctrl+Shift+L"),
                    (Align::Center, "doc-align-center", "Center  Ctrl+Shift+E"),
                    (Align::Right, "doc-align-right", "Align right  Ctrl+Shift+R"),
                    (Align::Justify, "doc-align-justify", "Justify  Ctrl+Shift+J"),
                ] {
                    let on = now == Some(align);
                    panel = panel.child(
                        div()
                            .id(id)
                            .test_support()
                            .w(px(220.0))
                            .h(px(28.0))
                            .px(px(8.0))
                            .rounded(px(6.0))
                            .flex()
                            .items_center()
                            .gap(px(8.0))
                            .cursor_pointer()
                            .text_size(px(12.5))
                            .text_color(p.text)
                            .when(on, |this| this.bg(p.accent_soft))
                            .hover(|st| st.bg(p.surface_2))
                            .on_click(cx.listener(move |view, _, window, cx| {
                                view.doc_menu = None;
                                view.set_align(align, window, cx);
                            }))
                            .child(Icon::new(align_icon(align)).xsmall().text_color(if on {
                                p.accent_text
                            } else {
                                p.text_2
                            }))
                            .child(div().flex_1().child(tip)),
                    );
                }
            }
            DocMenu::Font => {
                let now = self
                    .doc_target()
                    .and_then(|id| self.state.block(&id))
                    .map(|b| b.look.font);
                for font in DocFont::ALL {
                    let family = match font {
                        DocFont::Sans => None,
                        DocFont::Serif => Some(gpui_kit::SharedString::from(SERIF_FAMILY)),
                        DocFont::Mono => Some(Theme::global(cx).mono_font_family.clone()),
                    };
                    panel = panel.child(
                        div()
                            .id(format!("doc-font-{}", font.as_str()))
                            .test_support()
                            .w(px(120.0))
                            .h(px(28.0))
                            .px(px(8.0))
                            .rounded(px(6.0))
                            .flex()
                            .items_center()
                            .justify_between()
                            .cursor_pointer()
                            .text_size(px(13.5))
                            .text_color(p.text)
                            .when(now == Some(font), |this| this.bg(p.accent_soft))
                            .hover(|st| st.bg(p.surface_2))
                            .when_some(family, |this, f| this.font_family(f))
                            .on_click(cx.listener(move |view, _, window, cx| {
                                view.set_font(font, window, cx)
                            }))
                            .child(font.label())
                            .when(now == Some(font), |this| {
                                this.child(
                                    Icon::new(AssetIcon::Check)
                                        .xsmall()
                                        .text_color(p.accent_text),
                                )
                            }),
                    );
                }
            }
        }
        Some(
            deferred(
                div()
                    .id("doc-menu-overlay")
                    .absolute()
                    .inset_0()
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|view, _, _, cx| {
                            view.doc_menu = None;
                            cx.notify();
                        }),
                    )
                    .child(
                        anchored()
                            .position(at + point(px(0.0), px(4.0)))
                            .child(panel),
                    ),
            )
            .into_any_element(),
        )
    }

    /// The open document as one continuous page: a sheet 816 px wide with the text in a 680 px
    /// column (the title is in the bar above, renamed from the list). The blank space under the last block is part of the page, so a click
    /// there just continues writing.
    fn render_doc_sheet(&self, p: Palette, cx: &mut Context<Self>) -> AnyElement {
        use crate::notebooks_model::{
            doc_block_spacing, doc_block_style, list_markers, DocBlock, ListMarker,
        };
        let mut column = div()
            .id("doc-column")
            .test_support()
            .w_full()
            .flex_1()
            .flex()
            .flex_col();
        let mono_family = Theme::global(cx).mono_font_family.clone();
        let mut last_page = None;
        // Blocks that are gone leave no place for ink to hang on, nor a layout to hit.
        {
            let live: HashSet<&str> = self
                .state
                .pages
                .iter()
                .flat_map(|p| p.blocks.iter().map(|b| b.id.as_str()))
                .collect();
            self.block_rects
                .borrow_mut()
                .retain(|id, _| live.contains(id.as_str()));
            self.ed
                .layouts
                .borrow_mut()
                .retain(|id, _| live.contains(id.as_str()));
        }
        // Find: the hits of every block, and the one in view.
        let hits = self.hits(cx);
        let cur_hit = self.find_cur.min(hits.len().saturating_sub(1));
        let active = self.ed.active && self.editable && !self.annotate;
        let sel = self.ed.sel;
        let (lo, hi) = (sel.start(), sel.end());
        // What the sheet draws, for the word count.
        let mut drawn: Vec<String> = Vec::new();
        let mut caret_at: Option<(String, usize, bool)> = None;
        let serif = gpui_kit::SharedString::from(SERIF_FAMILY);
        for page in &self.state.pages {
            last_page = Some(page.id.clone());
            // Only the first page is edited (the blocks the selection indexes): the others are read.
            let page_active = active && page.id == self.ed.page;
            let markers: HashMap<String, ListMarker> = page
                .blocks
                .iter()
                .zip(list_markers(&page.blocks))
                .map(|(b, m)| (b.id.clone(), m))
                .collect();
            for (ix, b) in page.blocks.iter().enumerate() {
                if b.look.divider {
                    column = column.child(self.render_divider(b, p, cx));
                    continue;
                }
                if b.picture.is_some() {
                    let selected = page_active
                        && if sel.is_empty() {
                            sel.head.block == ix
                        } else {
                            (lo.block..=hi.block).contains(&ix)
                        };
                    column = column.child(self.render_picture(b, selected, p, cx));
                    continue;
                }
                let kind = DocBlock::of(b);
                let (own_size, bold, code) = doc_block_style(kind);
                // The size is in points, as in Google Docs; the screen takes pixels.
                let size =
                    crate::notebooks_model::pt_to_px(b.look.size.map_or(own_size, f32::from));
                // Code is always mono; any other block takes the font the writer chose.
                let family = match (code, b.look.font) {
                    (true, _) | (_, DocFont::Mono) => Some(mono_family.clone()),
                    (_, DocFont::Serif) => Some(serif.clone()),
                    (_, DocFont::Sans) => None,
                };
                let mono = code;
                let align = text_align_of(b.look.align);
                let (top, bottom) = doc_block_spacing(kind);
                let color = if kind == DocBlock::Quote {
                    p.text_2
                } else {
                    p.text
                };
                let rendered = Rc::new(render_spans(&b.spans, &|t| self.cite_label(t)));
                drawn.push(rendered.text.clone());
                // Find's hits in this block, as ranges of the drawn text.
                let finds: Vec<(std::ops::Range<usize>, bool)> = hits
                    .iter()
                    .enumerate()
                    .filter(|(_, h)| h.block == b.id)
                    .map(|(i, h)| (h.shown.clone(), i == cur_hit))
                    .collect();
                let text = text_of(&b.spans);
                let shown = |byte: usize| {
                    rendered
                        .shown_at_source_char(doc_text::byte_to_char(&text, byte.min(text.len())))
                };
                let selected = (page_active
                    && !sel.is_empty()
                    && (lo.block..=hi.block).contains(&ix))
                .then(|| {
                    let from = if ix == lo.block { lo.byte } else { 0 };
                    let to = if ix == hi.block { hi.byte } else { text.len() };
                    (shown(from)..shown(to), ix < hi.block)
                });
                let caret = (page_active && sel.is_empty() && sel.head.block == ix).then(|| {
                    let at = (shown(sel.head.byte), self.ed.upstream);
                    caret_at = Some((b.id.clone(), at.0, at.1));
                    at
                });
                let line = px(doc_line_height(size));
                let body = div()
                    .id(format!("doc-text-{}", b.id))
                    .test_support()
                    .w_full()
                    .min_h(line)
                    .child(DocText {
                        id: b.id.clone(),
                        rendered: Rc::clone(&rendered),
                        highlights: run_highlights(&rendered, p, &finds),
                        line_height: line,
                        align,
                        sel: selected,
                        caret: caret.filter(|_| self.ed.focused),
                        sel_color: p.accent.opacity(0.32),
                        caret_color: color,
                        layouts: Rc::clone(&self.ed.layouts),
                    })
                    .into_any_element();
                let marker = match markers.get(&b.id) {
                    // A nested bullet changes shape with its depth, as a nested number its kind.
                    Some(ListMarker::Bullet) => Some(
                        ["\u{2022}", "\u{25e6}", "\u{25aa}"][usize::from(b.look.indent) % 3]
                            .to_owned(),
                    ),
                    Some(ListMarker::Number(n)) => Some(number_label(*n, b.look.indent)),
                    _ => None,
                };
                let task = matches!(markers.get(&b.id), Some(ListMarker::Task { .. }));
                let ticked = matches!(markers.get(&b.id), Some(ListMarker::Task { checked: true }));
                let rects = Rc::clone(&self.block_rects);
                let rect_id = b.id.clone();
                let toggle_id = b.id.clone();
                column = column.child(
                    div()
                        .id(format!("doc-block-{}", b.id))
                        .test_support()
                        .relative()
                        .w_full()
                        .mt(px(top))
                        .mb(px(bottom))
                        .flex()
                        .items_start()
                        // A list marker sits close to its text, as in Google Docs.
                        .gap(px(MARKER_GAP))
                        .pl(px(INDENT_PX * f32::from(b.look.indent)))
                        .text_size(px(size))
                        .line_height(px(doc_line_height(size)))
                        .text_color(color)
                        .when(bold, |this| this.font_weight(FontWeight::BOLD))
                        .when(kind == DocBlock::Quote, |this| this.italic())
                        .when_some(family.clone(), |this, f| this.font_family(f))
                        .when(self.editable && !self.annotate, |this| this.cursor_text())
                        .child(
                            // Where this block sits on the sheet, for margin ink to hang on and
                            // the pointer to find.
                            gpui_kit::canvas(
                                move |bounds, _, _| {
                                    rects.borrow_mut().insert(rect_id.clone(), bounds);
                                },
                                |_, _, _, _| {},
                            )
                            .absolute()
                            .size_full(),
                        )
                        .when_some(marker, |this, m| {
                            let dot = matches!(markers.get(&b.id), Some(ListMarker::Bullet));
                            this.child(
                                div()
                                    .id(format!("doc-marker-{}", b.id))
                                    .test_support()
                                    .min_w(px(MARKER_BOX))
                                    .flex_none()
                                    // The glyph ends at the box's edge, so the gap to the text is
                                    // the same for a dot, "1." and "10.".
                                    .flex()
                                    .justify_end()
                                    // The dot is a bigger glyph so it has the weight of a Docs bullet.
                                    .when(dot, |this| {
                                        this.text_size(px(size * 1.35))
                                            .font_weight(FontWeight::BOLD)
                                    })
                                    .child(m),
                            )
                        })
                        .when(task, |this| {
                            this.child(
                                div()
                                    .id(format!("doc-task-{}", b.id))
                                    .test_support()
                                    .flex_none()
                                    .mt(px(size * 0.2))
                                    .size(px(size * 0.95))
                                    .rounded(px(4.0))
                                    .border_1()
                                    .border_color(if ticked { p.accent } else { p.border_strong })
                                    .bg(if ticked { p.accent } else { p.surface })
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .text_size(px(size * 0.7))
                                    .text_color(p.on_accent)
                                    .when(self.editable && !self.annotate, |this| {
                                        // The box takes the press so the caret stays where it was.
                                        this.cursor_pointer()
                                            .on_mouse_down(MouseButton::Left, |_, _, cx| {
                                                cx.stop_propagation()
                                            })
                                            .on_click(cx.listener(move |view, _, _, cx| {
                                                view.toggle_task(&toggle_id, cx);
                                                cx.stop_propagation();
                                            }))
                                    })
                                    .child(if ticked { "\u{2713}" } else { "" }),
                            )
                        })
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .when(kind == DocBlock::Quote, |this| {
                                    this.border_l_2().border_color(p.accent).pl(px(14.0))
                                })
                                .when(mono, |this| {
                                    this.bg(p.surface_2)
                                        .rounded(px(6.0))
                                        .px(px(12.0))
                                        .py(px(8.0))
                                })
                                .when(kind == DocBlock::Task && ticked, |this| {
                                    this.text_color(p.text_3).line_through()
                                })
                                .child(body),
                        ),
                );
            }
        }
        if let (true, Some(_)) = (self.editable, last_page) {
            column = column.child(
                div()
                    .id("doc-append")
                    .test_support()
                    .w_full()
                    .flex_1()
                    .min_h(px(160.0))
                    .cursor_text(),
            );
        }
        // The word count: the whole sheet, or the selection beside it.
        let (words, chars) = doc_tools::doc_stats(drawn.iter().map(String::as_str));
        let selected = (self.ed.active && !self.ed.sel.is_empty())
            .then(|| doc_tools::doc_stats([self.doc_selected_text().as_str()]));
        let stats = doc_tools::stats_label(words, chars, selected);
        let find = self
            .find_open
            .then(|| self.render_find_bar(p, hits.len(), cur_hit, cx));
        let input_layer = doc_edit::input_layer(
            self.ed.focus.clone(),
            cx.entity(),
            Rc::clone(&self.ed.layouts),
            Rc::clone(&self.ed.reveal),
            self.scroll.clone(),
            caret_at,
        );
        let scroller = div()
            .id("doc-scroll")
            .test_support()
            .flex_1()
            .min_h_0()
            .overflow_scroll()
            .track_scroll(&self.scroll)
            .bg(p.bg_app)
            .child(
                div().w_full().flex().justify_center().py(px(24.0)).child(
                    self.doc_keys(div().id("doc-sheet"), cx)
                        .test_support()
                        .w(px(DOC_SHEET_W))
                        .min_h(px(1056.0))
                        .px(px((DOC_SHEET_W - DOC_COLUMN_W) / 2.0))
                        .py(px(68.0))
                        .rounded(px(4.0))
                        .bg(p.surface)
                        .border_1()
                        .border_color(p.border)
                        .shadow_sm()
                        .flex()
                        .flex_col()
                        .relative()
                        .child(input_layer.absolute().size_full())
                        .child(column)
                        // Margin ink: over the text, and only catches the pointer in Annotate mode.
                        .when_some(self.render_doc_ink(p, cx), |this, ink| this.child(ink))
                        .when_some(self.render_picker(p, cx), |this, el| this.child(el))
                        .when_some(self.render_link_entry(p, cx), |this, el| this.child(el)),
                ),
            );
        // Find floats top right and the count bottom right of the viewport, not of the sheet.
        div()
            .id("doc-viewport")
            .test_support()
            .relative()
            .flex_1()
            .min_h_0()
            .flex()
            .flex_col()
            .child(scroller)
            .when_some(find, |this, bar| this.child(bar))
            .when(self.stats_open, |this| {
                this.child(
                    div()
                        .id("doc-stats")
                        .test_support()
                        .absolute()
                        .bottom(px(10.0))
                        .right(px(22.0))
                        .px(px(10.0))
                        .py(px(4.0))
                        .rounded(px(12.0))
                        .bg(p.surface)
                        .border_1()
                        .border_color(p.border)
                        .text_size(px(11.5))
                        .text_color(p.text_3)
                        .child(stats),
                )
            })
            .into_any_element()
    }

    /// A horizontal rule between blocks; its ✕ (on hover) removes it.
    fn render_divider(&self, b: &Block, p: Palette, cx: &mut Context<Self>) -> AnyElement {
        let id = b.id.clone();
        let group = format!("doc-divider-group-{}", b.id);
        div()
            .id(format!("doc-block-{}", b.id))
            .test_support()
            .group(group.clone())
            .w_full()
            .py(px(12.0))
            .flex()
            .items_center()
            .gap(px(8.0))
            .child(
                div()
                    .id(format!("doc-divider-{}", b.id))
                    .test_support()
                    .flex_1()
                    .h(px(1.0))
                    .bg(p.border_strong),
            )
            .when(self.editable && !self.annotate, |this| {
                this.child(
                    div()
                        .id(format!("doc-divider-del-{}", b.id))
                        .test_support()
                        .size(px(18.0))
                        .flex_none()
                        .rounded(px(4.0))
                        .flex()
                        .items_center()
                        .justify_center()
                        .cursor_pointer()
                        .opacity(0.0)
                        .group_hover(group, |st| st.opacity(1.0))
                        .hover(|st| st.bg(p.surface_3))
                        .on_click(cx.listener(move |view, _, _, cx| view.delete_divider(&id, cx)))
                        .child(Icon::new(AssetIcon::X).xsmall().text_color(p.text_3)),
                )
            })
            .into_any_element()
    }

    /// The Find and Replace card at the top right of the viewport.
    fn render_find_bar(
        &self,
        p: Palette,
        len: usize,
        cur: usize,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let note = self
            .find_note
            .clone()
            .unwrap_or_else(|| doc_tools::hit_counter(&self.find_query(cx), cur, len));
        let nav = |id: &'static str, icon: AssetIcon, forward: bool| {
            self.icon_button(id, icon, p, false).on_click(
                cx.listener(move |view, _, window, cx| view.find_step(forward, window, cx)),
            )
        };
        div()
            .id("doc-find")
            .test_support()
            .occlude()
            .absolute()
            .top(px(10.0))
            .right(px(26.0))
            .w(px(360.0))
            .p(px(8.0))
            .rounded(px(8.0))
            .bg(p.surface)
            .border_1()
            .border_color(p.border_strong)
            .shadow_lg()
            .flex()
            .flex_col()
            .gap(px(6.0))
            .on_key_down(cx.listener(|view, ev: &KeyDownEvent, window, cx| {
                if ev.keystroke.key == "escape" {
                    view.close_find(window, cx);
                    cx.stop_propagation();
                }
            }))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(4.0))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .child(Input::new(&self.find_input).id("doc-find-input")),
                    )
                    .child(
                        div()
                            .id("doc-find-count")
                            .test_support()
                            .min_w(px(62.0))
                            .flex_none()
                            .text_size(px(11.5))
                            .text_color(p.text_3)
                            .child(note),
                    )
                    .child(nav("doc-find-prev", AssetIcon::ChevronUp, false))
                    .child(nav("doc-find-next", AssetIcon::ChevronDown, true))
                    .child(
                        self.icon_button("doc-find-close", AssetIcon::X, p, false)
                            .on_click(
                                cx.listener(|view, _, window, cx| view.close_find(window, cx)),
                            ),
                    ),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(4.0))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .child(Input::new(&self.replace_input).id("doc-replace-input")),
                    )
                    .child(self.pill_button("doc-replace", "Replace", p).on_click(
                        cx.listener(|view, _, window, cx| view.replace_current(window, cx)),
                    ))
                    .child(
                        self.pill_button("doc-replace-all", "All", p).on_click(
                            cx.listener(|view, _, window, cx| view.replace_all(window, cx)),
                        ),
                    ),
            )
            .into_any_element()
    }

    fn pill_button(
        &self,
        id: impl Into<gpui_kit::ElementId>,
        label: &'static str,
        p: Palette,
    ) -> impl gpui_kit::StatefulInteractiveElement + IntoElement {
        div()
            .id(id)
            .test_support()
            .h(px(26.0))
            .px(px(10.0))
            .rounded(px(6.0))
            .bg(p.surface_2)
            .border_1()
            .border_color(p.border)
            .cursor_pointer()
            .hover(|st| st.bg(p.surface_3).border_color(p.border_strong))
            .flex()
            .items_center()
            .text_size(px(12.0))
            .text_color(p.text)
            .child(label)
    }

    fn centered(&self, id: &'static str, p: Palette, body: impl IntoElement) -> AnyElement {
        div()
            .id(id)
            .test_support()
            .flex_1()
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .gap(px(10.0))
            .text_color(p.text_2)
            .child(body)
            .into_any_element()
    }

    fn render_main(
        &mut self,
        p: Palette,
        mode: AppThemeMode,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let load = self.state.load.clone();
        let body: AnyElement = match &load {
            LoadState::Loading => self.centered(
                "nb-loading",
                p,
                if self.documents {
                    "Loading documents…"
                } else {
                    "Loading notebooks…"
                },
            ),
            LoadState::Failed(e) => self.centered(
                "nb-error",
                p,
                div()
                    .flex()
                    .flex_col()
                    .items_center()
                    .gap(px(10.0))
                    .child(div().text_color(p.danger).child(format!(
                        "Could not load {}: {e}",
                        if self.documents {
                            "documents"
                        } else {
                            "notebooks"
                        }
                    )))
                    .child(
                        self.pill_button("nb-retry", "Retry", p)
                            .on_click(cx.listener(|view, _, _, cx| {
                                view.state.load = LoadState::Loading;
                                view.refresh(cx);
                                cx.notify();
                            })),
                    ),
            ),
            LoadState::Ready if self.state.list.is_empty() => self.centered(
                "nb-empty",
                p,
                div()
                    .flex()
                    .flex_col()
                    .items_center()
                    .gap(px(10.0))
                    .child(
                        Icon::new(if self.documents {
                            AssetIcon::FileText
                        } else {
                            AssetIcon::NotebookPen
                        })
                        .large()
                        .text_color(if self.documents {
                            p.documents
                        } else {
                            p.notebooks
                        }),
                    )
                    .child(div().text_color(p.text).child(if self.documents {
                        "No documents yet"
                    } else {
                        "No notebooks yet"
                    }))
                    .when(self.editable, |this| {
                        this.child(
                            self.pill_button(
                                "nb-empty-create",
                                if self.documents {
                                    "New document"
                                } else {
                                    "Create notebook"
                                },
                                p,
                            )
                            .on_click(cx.listener(|view, _, _, cx| view.create_notebook(cx))),
                        )
                    })
                    .when(self.editable && !self.documents, |this| {
                        this.child(
                            self.pill_button("nb-empty-import", "Import PDF", p)
                                .on_click(cx.listener(|view, _, _, cx| view.choose_pdf(cx))),
                        )
                    }),
            ),
            LoadState::Ready if self.state.pages.is_empty() => self.centered(
                "nb-no-pages",
                p,
                div()
                    .flex()
                    .flex_col()
                    .items_center()
                    .gap(px(10.0))
                    .child("This notebook has no pages")
                    .when(self.editable, |this| {
                        this.child(
                            self.pill_button("nb-empty-add-page", "Add page", p)
                                .on_click(cx.listener(|view, _, _, cx| view.add_page(cx))),
                        )
                    })
                    .when(self.editable && !self.documents, |this| {
                        this.child(
                            self.pill_button("nb-empty-import", "Import PDF", p)
                                .on_click(cx.listener(|view, _, _, cx| view.choose_pdf(cx))),
                        )
                    }),
            ),
            LoadState::Ready if self.documents => self.render_doc_sheet(p, cx),
            LoadState::Ready => self.render_pages(p, mode, window, cx),
        };
        let title = self.state.selected_notebook().map_or(
            if self.documents {
                "Documents"
            } else {
                "Notebooks"
            }
            .to_owned(),
            |n| n.title.clone(),
        );
        let page_count = self.state.pages.len();
        let page_no = self.state.selected_page_index().map_or(0, |i| i + 1);
        let show_ribbon = matches!(load, LoadState::Ready) && page_count > 0;
        div()
            .flex_1()
            .min_w_0()
            .h_full()
            .flex()
            .flex_col()
            .bg(p.surface)
            .child(
                div()
                    .id("nb-header")
                    .test_support()
                    .h(px(40.0))
                    .flex_none()
                    .flex()
                    .items_center()
                    .gap(px(8.0))
                    .px(px(12.0))
                    .border_b_1()
                    .border_color(p.border)
                    .child(if self.title_edit.is_some() {
                        // Click-to-rename in place, as the title of a Google Doc: Enter or a click
                        // elsewhere saves, Escape leaves it.
                        div()
                            .id("nb-header-rename-box")
                            .flex_1()
                            .min_w_0()
                            .on_key_down(cx.listener(|view, ev: &KeyDownEvent, _, cx| {
                                if ev.keystroke.key == "escape" {
                                    view.cancel_title(cx);
                                    cx.stop_propagation();
                                }
                            }))
                            .child(Input::new(&self.title_input).id("nb-header-rename"))
                            .into_any_element()
                    } else {
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .child(
                                div()
                                    .id("nb-header-title")
                                    .test_support()
                                    .max_w_full()
                                    .px(px(6.0))
                                    .py(px(3.0))
                                    .rounded(px(5.0))
                                    .truncate()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .when(self.documents && self.editable, |this| {
                                        this.cursor_text().hover(|st| st.bg(p.surface_2)).on_click(
                                            cx.listener(|view, _, _, cx| view.begin_title_edit(cx)),
                                        )
                                    })
                                    .child(title),
                            )
                            .into_any_element()
                    })
                    .when(!self.editable, |this| {
                        this.child(div().text_color(p.warn).child("Read only"))
                    })
                    .when(self.docs_live() && page_count > 0, |this| {
                        this.child(self.picture_button(p, cx))
                    })
                    .when(page_count > 0, |this| this.child(self.export_button(p, cx))),
            )
            .when(show_ribbon && !self.documents, |this| {
                this.child(self.render_ribbon(p, cx))
            })
            .when(show_ribbon && self.documents, |this| {
                this.child(self.render_doc_bar(p, cx))
            })
            .when_some(self.pdf.importing.clone(), |this, name| {
                this.child(
                    div()
                        .id("nb-importing")
                        .test_support()
                        .px(px(12.0))
                        .py(px(6.0))
                        .bg(p.surface_2)
                        .text_color(p.text_2)
                        .child(format!("Importing \u{201c}{name}\u{201d}\u{2026}")),
                )
            })
            .when_some(self.error.clone(), |this, msg| {
                this.child(
                    div()
                        .id("nb-notice")
                        .test_support()
                        .px(px(12.0))
                        .py(px(6.0))
                        .bg(p.surface_2)
                        .text_color(p.warn)
                        .cursor_pointer()
                        .on_click(cx.listener(|view, _, _, cx| {
                            view.error = None;
                            cx.notify();
                        }))
                        .child(format!("{msg} (click to dismiss)")),
                )
            })
            .child(body)
            .when(show_ribbon && !self.documents, |this| {
                this.child(self.render_bottom_bar(p, page_no, page_count, cx))
            })
            .into_any_element()
    }

    /// The bar under the pages: the page being read in the middle, the zoom on the right.
    fn render_bottom_bar(
        &self,
        p: Palette,
        page_no: usize,
        page_count: usize,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        div()
            .id("nb-bottom-bar")
            .test_support()
            .h(px(36.0))
            .flex_none()
            .flex()
            .items_center()
            .px(px(12.0))
            .bg(p.surface)
            .border_t_1()
            .border_color(p.border)
            .child(div().flex_1())
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(4.0))
                    .child(
                        self.icon_button("nb-prev-page", AssetIcon::ChevronLeft, p, false)
                            .on_click(cx.listener(|view, _, _, cx| view.step_page(-1, cx))),
                    )
                    .child(
                        div()
                            .id("nb-page-counter")
                            .test_support()
                            .text_color(p.text_2)
                            .child(format!("Page {page_no} of {page_count}")),
                    )
                    .child(
                        self.icon_button("nb-next-page", AssetIcon::ChevronRight, p, false)
                            .on_click(cx.listener(|view, _, _, cx| view.step_page(1, cx))),
                    ),
            )
            .child(
                div()
                    .flex_1()
                    .flex()
                    .items_center()
                    .justify_end()
                    .gap(px(4.0))
                    .child(
                        self.ribbon_button("nb-zoom-out".into(), p, false, true)
                            .child(Icon::new(AssetIcon::Minus).xsmall())
                            .on_click(cx.listener(|view, _, _, cx| view.step_zoom_button(-1, cx))),
                    )
                    .child(
                        div()
                            .id("nb-zoom-label")
                            .w(px(40.0))
                            .text_center()
                            .text_color(p.text_2)
                            .child(format!("{}%", (self.zoom * 100.0).round() as u32)),
                    )
                    .child(
                        self.ribbon_button("nb-zoom-in".into(), p, false, true)
                            .child(Icon::new(AssetIcon::Plus).xsmall())
                            .on_click(cx.listener(|view, _, _, cx| view.step_zoom_button(1, cx))),
                    )
                    .child(
                        self.ribbon_button("nb-zoom-fit".into(), p, false, true)
                            .child("Fit width")
                            .on_click(cx.listener(|view, _, _, cx| view.fit_width(cx))),
                    ),
            )
            .into_any_element()
    }

    /// Every page of the notebook, one under the other, in one scrolling column.
    fn render_pages(
        &mut self,
        p: Palette,
        mode: AppThemeMode,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let layout = page_layout(&self.state.pages, self.zoom);
        self.drive_scroll(&layout, window, cx);
        let (view, y) = (self.viewport_h(), self.scroll_y());
        let look = paper(mode);
        let widest = self
            .state
            .pages
            .iter()
            .map(|pg| pg.w)
            .fold(0.0_f64, f64::max) as f32;
        let mut column = div()
            .id("nb-pages")
            .test_support()
            .w_full()
            .min_w(px(
                widest * self.zoom + 2.0 * crate::notebooks_model::PAGE_PAD
            ))
            .min_h_full()
            .py(px(crate::notebooks_model::PAGE_PAD))
            .flex()
            .flex_col()
            .items_center()
            .gap(px(crate::notebooks_model::PAGE_PAD))
            // Ctrl + wheel (a precision touchpad's pinch on Windows and Linux) zooms about the
            // pointer. This sits on the column, under the scroll area, so it hears the wheel
            // first and can keep the scroll area from also scrolling; a plain wheel or
            // two-finger drag is left alone and scrolls.
            .on_scroll(cx.listener(|view, ev: &ScrollEvent, _, cx| {
                if ev.modifiers.control || ev.modifiers.platform {
                    if let Some(f) = crate::canvas_view::wheel_zoom_factor(ev.delta) {
                        view.zoom_at_pointer(f, ev.position, cx);
                    }
                    cx.stop_propagation();
                }
            }));
        for i in 0..self.state.pages.len() {
            // Before the first layout nothing is known: paint the pages near the top.
            let near = if view > 0.0 {
                near_view(layout[i], y, view, PAINT_MARGIN)
            } else {
                i < 3
            };
            // The strokes being dragged are drawn by the overlay, not under it.
            let dragged: Option<HashSet<String>> = match (&self.gesture, &self.selection) {
                (Some(Gesture::MoveSel { page, .. }), Some(sel))
                    if page == &self.state.pages[i].id =>
                {
                    let mut hidden = self.eraser.erased.clone();
                    hidden.extend(sel.ids.iter().cloned());
                    Some(hidden)
                }
                _ => None,
            };
            if near {
                self.want_page_image(i);
            } else {
                // Its built paths go with it.
                self.paint_cache.remove(&self.state.pages[i].id);
            }
            let paint = near.then(|| {
                paint_of(
                    &mut self.paint_cache,
                    dragged.as_ref().unwrap_or(&self.eraser.erased),
                    &self.state.pages[i],
                )
            });
            let card = self.render_page_card(&self.state.pages[i], paint, look, p, cx);
            column = column.child(card);
        }
        div()
            .id("nb-page-scroll")
            .test_support()
            .track_focus(&self.focus)
            .flex_1()
            .min_h_0()
            .overflow_scroll()
            .track_scroll(&self.scroll)
            .bg(p.bg_app)
            .on_key_down(cx.listener(|view, ev: &KeyDownEvent, _, cx| view.key_down(ev, cx)))
            .on_key_up(cx.listener(|view, ev: &KeyUpEvent, _, cx| view.key_up(ev, cx)))
            // Keys (Space, Delete, Escape) reach the pages once they are clicked, or while the
            // pointer is over them and nothing else holds focus. Hover never takes focus from a
            // text field elsewhere, or Backspace there would delete the selected strokes.
            .capture_any_mouse_down(cx.listener(|view, _: &MouseDownEvent, window, cx| {
                if view.editing.is_none() && view.renaming.is_none() {
                    view.focus.focus(window, cx);
                }
            }))
            .on_mouse_move(cx.listener(|view, _: &MouseMoveEvent, window, cx| {
                let free =
                    window.focused(cx).is_none() || view.view_focus.contains_focused(window, cx);
                if view.editing.is_none() && view.renaming.is_none() && free {
                    view.focus.focus(window, cx);
                }
            }))
            // A trackpad pinch (macOS) zooms the same way.
            .on_pinch(cx.listener(|view, ev: &PinchEvent, _, cx| {
                if let Some(f) = crate::canvas_view::pinch_zoom_factor(ev.delta) {
                    view.zoom_at_pointer(f, ev.position, cx);
                }
            }))
            .on_mouse_down(
                MouseButton::Middle,
                cx.listener(|view, ev: &MouseDownEvent, _, cx| {
                    view.pan_down(ev.position, MouseButton::Middle, cx)
                }),
            )
            .child(column)
            .into_any_element()
    }

    /// The editing input, or the saved text of a box: borderless, with a focus outline only while
    /// it is being edited.
    fn render_page_card(
        &self,
        page: &Page,
        paint: Option<Rc<PagePaint>>,
        look: Paper,
        p: Palette,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let zoom = self.zoom;
        let tool = self.active_tool();
        let editable = self.editable;
        let (w, h) = (page.w, page.h);
        let card = div()
            .id(format!("nb-page-{}", page.id))
            .test_support()
            .relative()
            .flex_none()
            .w(px(w as f32 * zoom))
            .h(px(h as f32 * zoom))
            .bg(look.sheet)
            .rounded(px(4.0))
            .shadow_lg()
            .overflow_hidden();
        // Far from the view: an empty sheet of the right size keeps the scroll length.
        let Some(paint) = paint else {
            return card.into_any_element();
        };
        let ink = hex(0x1f2328);
        let bounds_cell = Rc::clone(&self.page_bounds);
        let page_id = page.id.clone();
        let under = Rc::clone(&paint);
        // The image goes first: highlights and ink paint over it.
        let mut card = card.children(self.render_page_image(page)).child(
            canvas(
                move |bounds, _, _| {
                    bounds_cell.borrow_mut().insert(page_id, bounds);
                },
                move |bounds, _, window, _| paint_paper(bounds, window, &under, zoom, look, 0.0),
            )
            .absolute()
            .size_full(),
        );
        if editable && tool == Tool::Text {
            let pid = page.id.clone();
            card = card.child(
                div()
                    .id(format!("nb-text-layer-{}", page.id))
                    .test_support()
                    .absolute()
                    .size_full()
                    .cursor_text()
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |view, ev: &MouseDownEvent, _, cx| {
                            view.text_layer_down(&pid, ev.position, cx);
                        }),
                    ),
            );
        }
        if tool == Tool::Select {
            let pid = page.id.clone();
            card = card.child(
                div()
                    .id(format!("nb-select-layer-{}", page.id))
                    .test_support()
                    .absolute()
                    .size_full()
                    .cursor_crosshair()
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |view, ev: &MouseDownEvent, _, cx| {
                            view.select_down(&pid, ev.position, cx);
                        }),
                    ),
            );
        }
        for (i, block) in page.blocks.iter().enumerate() {
            let text = text_of(&block.spans);
            let editing = self.editing.as_deref() == Some(block.id.as_str());
            let (x, y) = match &self.gesture {
                Some(Gesture::DragBox {
                    block: b,
                    moved: true,
                    to,
                    ..
                }) if b == &block.id => *to,
                _ => (
                    block.x.unwrap_or(48.0),
                    block.y.unwrap_or(48.0 + 40.0 * i as f64),
                ),
            };
            let size_px = block_text_px(block);
            let text_color = match self.ink_preview.as_deref().filter(|_| editing) {
                Some(preview) => color(preview),
                None => self
                    .state
                    .block_colors
                    .get(&block.id)
                    .map_or(ink, |c| color(c)),
            };
            let heading = block.kind == cboard_core::scene::RichBlockKind::Heading;
            let (pid, bid) = (page.id.clone(), block.id.clone());
            let grabbable = editable && !editing && matches!(tool, Tool::Text | Tool::Select);
            card = card.child(
                self.text_box(
                    format!("nb-block-{}", block.id),
                    (x, y),
                    block.w.unwrap_or(BOX_W),
                    size_px,
                    heading,
                    text_color,
                    editing,
                    p,
                    cx,
                )
                .when(grabbable, |this| {
                    this.when(tool == Tool::Text, |this| this.cursor_text())
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(move |view, ev: &MouseDownEvent, _, cx| {
                                view.block_down(&pid, &bid, ev.position, cx);
                            }),
                        )
                })
                .child(if editing {
                    let sized = block.look.size.map(|_| size_px);
                    self.edit_field(text_color, sized, cx)
                } else {
                    div().child(text).into_any_element()
                }),
            );
        }
        if let Some(d) = self.draft.as_ref().filter(|d| d.page == page.id) {
            let at = crate::notebooks_model::clamp_box(page, d.at.0, d.at.1);
            let text_color = color(&self.ink_preview.clone().unwrap_or_else(|| self.ink_color()));
            let sized = self.text_pt.map(|pt| pt_to_px(f32::from(pt)));
            card = card.child(
                self.text_box(
                    "nb-block-draft".to_owned(),
                    at,
                    BOX_W,
                    sized.unwrap_or(16.0),
                    false,
                    text_color,
                    true,
                    p,
                    cx,
                )
                .child(self.edit_field(text_color, sized, cx)),
            );
        }
        // Pen ink goes over the text; the stroke being drawn too.
        let live = match &self.gesture {
            Some(Gesture::Draw {
                page: gp,
                samples,
                highlighter,
                color: c,
                width,
            }) if gp == &page.id => Some(live_stroke(samples, *highlighter, c, *width)),
            _ => None,
        };
        let (pictures, view) = (Rc::clone(&self.ink_pictures), cx.entity().downgrade());
        let id = page.id.clone();
        card = card.child(
            canvas(
                |_, _, _| (),
                move |bounds, _, window, cx| {
                    ink_pictures::paint(
                        &pictures,
                        &view,
                        (id, false),
                        (w, h),
                        bounds,
                        window,
                        cx,
                        &paint.pens,
                        zoom,
                        0.0,
                    );
                    if let Some(l) = &live {
                        paint_strokes(bounds, window, std::slice::from_ref(l), zoom);
                    }
                },
            )
            .absolute()
            .size_full(),
        );
        // The selection frame, the strokes being dragged and the lasso being drawn.
        let picked = self.selection.as_ref().filter(|s| s.page == page.id);
        let shift = match &self.gesture {
            Some(Gesture::MoveSel {
                page: gp, delta, ..
            }) if gp == &page.id => *delta,
            _ => (0.0, 0.0),
        };
        let lasso: Vec<(f32, f32)> = match &self.gesture {
            Some(Gesture::Lasso { page: gp, path }) if gp == &page.id => {
                path.iter().map(|&(x, y)| (x as f32, y as f32)).collect()
            }
            _ => Vec::new(),
        };
        let frame = picked
            .and_then(|s| selection_box(page, &s.ids))
            .map(|(x, y, w, h)| (x + shift.0, y + shift.1, w, h));
        let dragged: Vec<PaintStroke> = match picked {
            Some(s) if shift != (0.0, 0.0) => page
                .strokes
                .iter()
                .filter(|st| s.ids.contains(&st.id))
                .map(|st| paint_stroke(st, shift))
                .collect(),
            _ => Vec::new(),
        };
        if frame.is_some() || !lasso.is_empty() {
            let accent = p.accent;
            card = card.child(
                canvas(
                    |_, _, _| (),
                    move |bounds, _, window, _| {
                        paint_strokes(bounds, window, &dragged, zoom);
                        paint_selection(bounds, window, frame, &lasso, zoom, accent);
                    },
                )
                .absolute()
                .size_full(),
            );
        }
        if editable && tool.inks() {
            let pid = page.id.clone();
            card = card.child(
                div()
                    .id(format!("nb-ink-{}", page.id))
                    .test_support()
                    .absolute()
                    .size_full()
                    .cursor_crosshair()
                    .child(self.finger_layer(page.id.clone(), cx))
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |view, ev: &MouseDownEvent, _, cx| {
                            view.ink_down(&pid, ev.position, cx);
                            cx.stop_propagation();
                        }),
                    ),
            );
        }
        card.children(self.render_page_retry(page, p, cx))
            .into_any_element()
    }

    /// The frame of a text box: no border at rest, a thin accent outline while it is edited.
    #[allow(clippy::too_many_arguments)]
    fn text_box(
        &self,
        id: String,
        (x, y): (f64, f64),
        width: f64,
        size_px: f32,
        heading: bool,
        text_color: Hsla,
        editing: bool,
        p: Palette,
        _cx: &mut Context<Self>,
    ) -> impl gpui_kit::StatefulInteractiveElement
           + gpui_kit::ParentElement
           + gpui_kit::Styled
           + IntoElement {
        let zoom = self.zoom;
        let line = text_line_px(size_px) * zoom;
        div()
            .id(id)
            .test_support()
            .absolute()
            .left(px(x as f32 * zoom))
            .top(px(y as f32 * zoom))
            .w(px(width as f32 * zoom))
            .min_h(px(TEXT_LINE as f32 * zoom))
            .px(px(4.0))
            .border_1()
            // No frame at rest, a dashed outline only while the box is edited.
            .border_dashed()
            .border_color(if editing {
                p.accent.opacity(0.7)
            } else {
                clear()
            })
            .line_height(px(line))
            .text_size(px(size_px * zoom))
            .text_color(text_color)
            .when(heading, |this| this.font_weight(FontWeight::BOLD))
    }

    fn edit_field(
        &self,
        text_color: Hsla,
        sized: Option<f32>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let zoom = self.zoom;
        div()
            .on_key_down(cx.listener(|view, ev: &gpui_kit::KeyDownEvent, _, cx| {
                if ev.keystroke.key == "escape" {
                    view.cancel_edit(cx);
                }
            }))
            .child(
                Input::new(&self.input)
                    .id("nb-block-input")
                    .appearance(false)
                    .text_color(text_color)
                    .when_some(sized, |this, size| {
                        this.text_size(px(size * zoom))
                            .h(px(text_line_px(size) * zoom))
                    }),
            )
            .into_any_element()
    }
}

/// A list marker's box and the gap from it to the text: about 10 px from glyph to text.
const MARKER_BOX: f32 = 18.0;
const MARKER_GAP: f32 = 10.0;

// The widths of the bar (logical px): all of it, and the groups that move to "more" when the row
// is narrower, in the order they leave.
const BAR_WIDE: f32 = 1000.0;
const BAR_DIVIDER: f32 = 36.0;
const BAR_CLEAR: f32 = 36.0;
const BAR_INDENT: f32 = 64.0;
const BAR_LISTS: f32 = 100.0;
const BAR_MORE: f32 = 36.0;

/// What the Style menu calls a block type.
fn style_label(kind: crate::notebooks_model::DocBlock) -> &'static str {
    use crate::notebooks_model::DocBlock;
    match kind {
        DocBlock::Paragraph => "Normal",
        DocBlock::Heading(1) => "Heading 1",
        DocBlock::Heading(2) => "Heading 2",
        DocBlock::Heading(_) => "Heading 3",
        DocBlock::Quote => "Quote",
        DocBlock::Code => "Code",
        DocBlock::List => "Bulleted",
        DocBlock::Numbered => "Numbered",
        DocBlock::Task => "Tasks",
    }
}

/// The icon of an alignment.
fn align_icon(align: Align) -> AssetIcon {
    match align {
        Align::Left => AssetIcon::TextAlignStart,
        Align::Center => AssetIcon::TextAlignCenter,
        Align::Right => AssetIcon::TextAlignEnd,
        Align::Justify => AssetIcon::TextAlignJustify,
    }
}

/// The block types the format bar draws as an icon (with a tooltip) instead of a text label.
fn doc_block_icon(kind: crate::notebooks_model::DocBlock) -> Option<(AssetIcon, &'static str)> {
    use crate::notebooks_model::DocBlock;
    match kind {
        DocBlock::List => Some((AssetIcon::List, "Bulleted list")),
        DocBlock::Numbered => Some((AssetIcon::ListOrdered, "Numbered list")),
        DocBlock::Task => Some((AssetIcon::ListChecks, "Task list")),
        _ => None,
    }
}

/// The serif face of the font menu; a machine without it falls back to its default.
const SERIF_FAMILY: &str = "Georgia";

/// GPUI aligns left, centre and right; Justify is stored but drawn left.
fn text_align_of(align: Align) -> gpui_kit::TextAlign {
    match align {
        Align::Center => gpui_kit::TextAlign::Center,
        Align::Right => gpui_kit::TextAlign::Right,
        Align::Left | Align::Justify => gpui_kit::TextAlign::Left,
    }
}

/// How far a nesting level pushes a block in, in logical pixels.
const INDENT_PX: f32 = 28.0;

/// The line height of a block of text `size` px: whole pixels, so the field (which rounds) and
/// the drawn text break and stack lines alike.
fn doc_line_height(size: f32) -> f32 {
    (size * 1.5).round()
}

/// "1 mark" or "N marks": what a section of the outline says about the ink in its margin.
fn marks_label(n: usize) -> String {
    if n == 1 {
        "1 mark".to_owned()
    } else {
        format!("{n} marks")
    }
}

/// The highlights that draw a block's marks over its text: weight, slant, rules, a code
/// background, link colour, and the chip look of a cite.
fn run_highlights(
    r: &Rendered,
    p: Palette,
    finds: &[(std::ops::Range<usize>, bool)],
) -> Vec<(std::ops::Range<usize>, HighlightStyle)> {
    let mut cuts: Vec<usize> = vec![0, r.text.len()];
    for (range, _) in &r.runs {
        cuts.extend([range.start, range.end]);
    }
    for (range, _) in finds {
        cuts.extend([range.start, range.end]);
    }
    for c in &r.chips {
        cuts.extend([c.range.start, c.range.end]);
    }
    cuts.retain(|c| *c <= r.text.len() && r.text.is_char_boundary(*c));
    cuts.sort_unstable();
    cuts.dedup();
    let mut out = Vec::new();
    for w in cuts.windows(2) {
        let (a, b) = (w[0], w[1]);
        let mut style = HighlightStyle::default();
        if let Some((_, run)) = r
            .runs
            .iter()
            .find(|(range, _)| range.start <= a && b <= range.end)
        {
            if run.bold {
                style.font_weight = Some(FontWeight::BOLD);
            }
            if run.italic {
                style.font_style = Some(FontStyle::Italic);
            }
            if run.underline {
                style.underline = Some(UnderlineStyle {
                    thickness: px(1.0),
                    color: None,
                    wavy: false,
                });
            }
            if run.strike {
                style.strikethrough = Some(StrikethroughStyle {
                    thickness: px(1.0),
                    color: None,
                });
            }
            if run.code {
                style.background_color = Some(p.surface_3);
            }
            if run.href.is_some() {
                style.color = Some(p.accent_text);
                style.underline = Some(UnderlineStyle {
                    thickness: px(1.0),
                    color: Some(p.accent_text),
                    wavy: false,
                });
            }
            // A colour the writer chose beats the link's and the code background.
            if let Some(c) = &run.color {
                style.color = Some(color(c));
            }
            if let Some(h) = &run.highlight {
                style.background_color = Some(color(h));
            }
        }
        if let Some((_, current)) = finds
            .iter()
            .find(|(range, _)| range.start <= a && b <= range.end)
        {
            style.background_color = Some(if *current {
                p.warn.opacity(0.65)
            } else {
                p.warn_soft
            });
        }
        if r.chips
            .iter()
            .any(|c| c.range.start <= a && b <= c.range.end)
        {
            style.color = Some(p.accent_text);
            style.background_color = Some(p.accent_soft);
            style.font_weight = Some(FontWeight::MEDIUM);
        }
        if style != HighlightStyle::default() {
            out.push((a..b, style));
        }
    }
    out
}

// ---- Documents: inline marks, links, the [[ picker, lists and margin ink ----------------------

/// How many rows the `[[` picker shows.
const PICKER_ROWS: usize = 8;

impl NotebooksView {
    // ---- Cite chips -------------------------------------------------------------------------

    /// The text a `[[cite:…]]` chip shows for `target`.
    fn cite_label(&self, target: &str) -> String {
        let known = match parse_target(target) {
            CiteTarget::Document(id) => self
                .state
                .list
                .iter()
                .find(|n| n.id == id)
                .map(|n| n.title.clone()),
            _ => self.cite_titles.get(target).cloned(),
        };
        known
            .filter(|t| !t.trim().is_empty())
            .unwrap_or_else(|| fallback_label(target))
            .chars()
            .filter(|c| !c.is_control())
            .collect()
    }

    /// A click on a chip: a document opens here, anything else is for the app.
    fn open_target(&mut self, target: &str, cx: &mut Context<Self>) {
        match parse_target(target) {
            CiteTarget::Document(id) => {
                if self.state.list.iter().any(|n| n.id == id) {
                    self.select_notebook(&id, cx);
                } else {
                    self.error = Some("That document is no longer here.".into());
                    cx.notify();
                }
            }
            _ => {
                self.commit_edit(cx);
                cx.emit(OpenCiteTarget(target.to_owned()));
            }
        }
    }

    /// Looks up the titles of the graph nodes the open document cites, once each.
    fn request_cite_titles(&mut self, cx: &mut Context<Self>) {
        let Some(api) = self.api.clone() else {
            return;
        };
        let missing: Vec<String> = self
            .state
            .pages
            .iter()
            .flat_map(|p| p.blocks.iter())
            .flat_map(|b| cboard_core::scene::parse_links(&text_of(&b.spans)))
            .map(|l| l.target)
            .filter(|t| matches!(parse_target(t), CiteTarget::Graph(_)))
            .filter(|t| {
                !self.cite_titles.contains_key(t) && self.requested_titles.insert(t.clone())
            })
            .take(24)
            .collect();
        if missing.is_empty() {
            return;
        }
        let project = self.project.clone();
        let again = missing.clone();
        let Some(job) = api.clone().spawn_future(async move {
            let mut found = Vec::new();
            for id in missing {
                if let Ok(d) = api.graph_detail(&project, &id).await {
                    found.push((id, d.title));
                }
            }
            found
        }) else {
            // No runtime to ask: let a later frame try again.
            for t in &again {
                self.requested_titles.remove(t);
            }
            return;
        };
        // Each batch keeps running; a later one does not cancel it.
        self.title_tasks.push(cx.spawn(async move |this, cx| {
            let found = job.await.unwrap_or_default();
            let _ = this.update(cx, |view, cx| {
                view.cite_titles.extend(found);
                cx.notify();
            });
        }));
    }

    // ---- The [[ picker ----------------------------------------------------------------------

    fn load_workspace_docs(&mut self, cx: &mut Context<Self>) {
        let Some(api) = self.api.clone() else {
            return;
        };
        let project = self.project.clone();
        let call = Arc::clone(&api);
        let Some(job) = api.spawn_future(async move { call.fetch_workspace_docs(&project).await })
        else {
            return;
        };
        cx.spawn(async move |this, cx| {
            let listing = job.await.ok().and_then(Result::ok);
            let _ = this.update(cx, |view, cx| {
                if let Some(listing) = listing {
                    view.workspace_docs = listing.docs();
                    cx.notify();
                }
            });
        })
        .detach();
    }

    /// The picker's search text changed: filter the docs and ask the graph.
    fn picker_query_changed(&mut self, cx: &mut Context<Self>) {
        let query = self.picker_input.read(cx).value().to_string();
        let Some(p) = self.picker.as_mut() else {
            return;
        };
        if p.query == query {
            return;
        }
        p.query = query.clone();
        p.selected = 0;
        self.graph_hits.clear();
        self.picker_task = None;
        if let (Some(api), false) = (self.api.clone(), query.trim().is_empty()) {
            let project = self.project.clone();
            let call = Arc::clone(&api);
            if let Some(job) = api
                .spawn_future(async move { call.search_graph_nodes(&project, query.trim()).await })
            {
                let abort = AbortOnDrop(job.abort_handle());
                self.picker_task = Some(cx.spawn(async move |this, cx| {
                    let _abort = abort;
                    let hits = job.await.ok().and_then(Result::ok).unwrap_or_default();
                    let _ = this.update(cx, |view, cx| {
                        view.graph_hits = hits;
                        cx.notify();
                    });
                }));
            }
        }
        cx.notify();
    }

    /// The rows the picker shows now.
    pub fn picker_rows(&self) -> Vec<PickerItem> {
        let Some(p) = self.picker.as_ref() else {
            return Vec::new();
        };
        let docs: Vec<(String, String)> = self
            .state
            .list
            .iter()
            .map(|n| (n.id.clone(), n.title.clone()))
            .collect();
        picker_items(
            &p.query,
            &self.workspace_docs,
            &docs,
            &self.graph_hits,
            PICKER_ROWS,
        )
    }

    pub fn link_open(&self) -> bool {
        self.link_entry.is_some()
    }

    pub fn picker_open(&self) -> bool {
        self.picker.is_some()
    }

    fn pick_selected(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let rows = self.picker_rows();
        let ix = self.picker.as_ref().map_or(0, |p| p.selected);
        if let Some(item) = rows.get(ix.min(rows.len().saturating_sub(1))) {
            self.pick(item, window, cx);
        }
    }

    /// Replaces the two brackets with the chosen target's cite chip.
    pub fn pick(&mut self, item: &PickerItem, window: &mut Window, cx: &mut Context<Self>) {
        let Some(p) = self.picker.take() else {
            return;
        };
        self.picker_task = None;
        let target = item.target.clone();
        let token_text = format!("[[cite:{target}]]");
        let found = self
            .ed_blocks()
            .iter()
            .position(|b| b.id == p.block)
            .map(|ix| (ix, text_of(&self.ed_blocks()[ix].spans)));
        let spot = found.and_then(|(ix, text)| {
            let caret = doc_text::char_to_byte(&text, p.caret);
            let open = doc_text::char_to_byte(&text, p.caret.saturating_sub(2));
            (text.get(open..caret) == Some("[[")
                && !cboard_core::scene::parse_links(&token_text).is_empty())
            .then_some((ix, open, caret))
        });
        let Some((ix, open, caret)) = spot else {
            self.error = Some("Could not link there.".into());
            self.ed.focus.focus(window, cx);
            cx.notify();
            return;
        };
        self.cite_titles.insert(target, item.title.clone());
        self.ed_edit(
            crate::doc_editor::EditKind::Other,
            true,
            cx,
            |blocks, _, ids| {
                let at = crate::doc_editor::delete_range(
                    blocks,
                    crate::doc_editor::Pos::new(ix, open),
                    crate::doc_editor::Pos::new(ix, caret),
                );
                let end = crate::doc_editor::insert_text(
                    blocks,
                    at,
                    &token_text,
                    Some(&Default::default()),
                    ids,
                );
                Some(crate::doc_editor::Sel::caret(end))
            },
        );
        self.ed.focus.focus(window, cx);
        cx.notify();
    }

    fn close_picker(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.picker.take().is_some() {
            self.picker_task = None;
            self.ed.focus.focus(window, cx);
            cx.notify();
        }
    }

    fn move_picker(&mut self, dir: isize, cx: &mut Context<Self>) {
        let n = self.picker_rows().len();
        if let Some(p) = self.picker.as_mut() {
            if n > 0 {
                p.selected = (p.selected as isize + dir).rem_euclid(n as isize) as usize;
                cx.notify();
            }
        }
    }

    fn render_picker(&self, p: Palette, cx: &mut Context<Self>) -> Option<AnyElement> {
        let picker = self.picker.as_ref()?;
        let rows = self.picker_rows();
        let selected = picker.selected.min(rows.len().saturating_sub(1));
        let mut list = div()
            .id("doc-picker-rows")
            .test_support()
            .flex()
            .flex_col()
            .max_h(px(260.0))
            .overflow_y_scroll();
        if rows.is_empty() {
            list = list.child(
                div()
                    .px(px(10.0))
                    .py(px(8.0))
                    .text_size(px(12.5))
                    .text_color(p.text_3)
                    .child(if picker.query.trim().is_empty() {
                        "Type to search the graph."
                    } else {
                        "No matches."
                    }),
            );
        }
        for (i, item) in rows.into_iter().enumerate() {
            let tint = match item.kind {
                PickerKind::Workspace => p.documents,
                PickerKind::Document => p.accent_text,
                PickerKind::Graph => p.text_2,
            };
            let for_click = item.clone();
            list = list.child(
                div()
                    .id(format!("doc-picker-row-{i}"))
                    .test_support()
                    .px(px(10.0))
                    .py(px(5.0))
                    .flex()
                    .items_center()
                    .gap(px(8.0))
                    .cursor_pointer()
                    .bg(if i == selected {
                        p.accent_soft
                    } else {
                        p.surface
                    })
                    .hover(|st| st.bg(p.surface_2))
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_click(cx.listener(move |view, _, window, cx| {
                        view.pick(&for_click, window, cx);
                    }))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_size(px(13.0))
                            .text_color(p.text)
                            .child(item.title.clone()),
                    )
                    .child(
                        div()
                            .flex_none()
                            .text_size(px(11.0))
                            .text_color(tint)
                            .child(
                                if item.detail.is_empty() || item.kind == PickerKind::Workspace {
                                    item.kind.label().to_owned()
                                } else {
                                    format!("{} · {}", item.kind.label(), item.detail)
                                },
                            ),
                    ),
            );
        }
        Some(
            deferred(
                div()
                    .id("doc-picker-overlay")
                    .absolute()
                    .inset_0()
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|view, _, window, cx| view.close_picker(window, cx)),
                    )
                    .child(
                        anchored().position(self.picker_at()).child(
                            div()
                                .id("doc-picker")
                                .test_support()
                                .w(px(340.0))
                                .rounded(px(8.0))
                                .bg(p.surface)
                                .border_1()
                                .border_color(p.border_strong)
                                .shadow_lg()
                                .flex()
                                .flex_col()
                                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                                .capture_action(cx.listener(|view, _: &MoveUp, _, cx| {
                                    view.move_picker(-1, cx);
                                    cx.stop_propagation();
                                }))
                                .capture_action(cx.listener(|view, _: &MoveDown, _, cx| {
                                    view.move_picker(1, cx);
                                    cx.stop_propagation();
                                }))
                                .on_key_down(cx.listener(|view, ev: &KeyDownEvent, window, cx| {
                                    if ev.keystroke.key == "escape" {
                                        view.close_picker(window, cx);
                                        cx.stop_propagation();
                                    }
                                }))
                                .child(
                                    div().p(px(6.0)).child(
                                        Input::new(&self.picker_input).id("doc-picker-input"),
                                    ),
                                )
                                .child(list),
                        ),
                    ),
            )
            .into_any_element(),
        )
    }

    fn render_link_entry(&self, p: Palette, cx: &mut Context<Self>) -> Option<AnyElement> {
        self.link_entry.as_ref()?;
        Some(
            deferred(
                div()
                    .id("doc-link-overlay")
                    .absolute()
                    .inset_0()
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|view, _, window, cx| view.cancel_link(window, cx)),
                    )
                    .child(
                        anchored().position(point(px(0.0), px(0.0))).child(
                            div()
                                .id("doc-link-entry")
                                .test_support()
                                .absolute()
                                .top(px(96.0))
                                .right(px(24.0))
                                .w(px(320.0))
                                .p(px(8.0))
                                .rounded(px(8.0))
                                .bg(p.surface)
                                .border_1()
                                .border_color(p.border_strong)
                                .shadow_lg()
                                .flex()
                                .items_center()
                                .gap(px(6.0))
                                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                                .on_key_down(cx.listener(|view, ev: &KeyDownEvent, window, cx| {
                                    if ev.keystroke.key == "escape" {
                                        view.cancel_link(window, cx);
                                        cx.stop_propagation();
                                    }
                                }))
                                .child(
                                    div()
                                        .flex_1()
                                        .child(Input::new(&self.link_input).id("doc-link-input")),
                                )
                                .child(self.pill_button("doc-link-apply", "Link", p).on_click(
                                    cx.listener(|view, _, window, cx| view.commit_link(window, cx)),
                                )),
                        ),
                    ),
            )
            .into_any_element(),
        )
    }

    // ---- Margin ink -------------------------------------------------------------------------

    /// The Annotate toggle: on, a drag on the sheet inks into the margin and the text is not
    /// edited; off, selection and editing are back at once.
    pub fn set_annotate(&mut self, on: bool, cx: &mut Context<Self>) {
        if !self.documents || self.annotate == on || (on && !self.editable) {
            return;
        }
        self.close_width_popover(cx);
        self.commit_edit(cx);
        self.editing = None;
        self.gesture = None;
        self.link_entry = None;
        self.picker = None;
        self.annotate = on;
        if on {
            self.ed.active = false;
            self.ed.drag = None;
        }
        if on && !self.tool.inks() {
            self.tool = Tool::Pen;
        }
        cx.notify();
    }

    pub fn annotating(&self) -> bool {
        self.annotate
    }

    /// The page margin ink belongs to: the document's first page.
    fn doc_ink_page(&self) -> Option<&Page> {
        self.state.pages.first()
    }

    /// The top-left of each block, in the sheet's own coordinates.
    fn sheet_geometry(&self, page: &str) -> Option<HashMap<String, (f64, f64)>> {
        let sheet = *self.page_bounds.borrow().get(page)?;
        let tops = self
            .block_rects
            .borrow()
            .iter()
            .map(|(id, r)| {
                let (x, y): (f32, f32) = (
                    (r.origin.x - sheet.origin.x).into(),
                    (r.origin.y - sheet.origin.y).into(),
                );
                (id.clone(), (f64::from(x), f64::from(y)))
            })
            .collect();
        Some(tops)
    }

    /// The block a stroke that starts at page point `at` belongs to: the one it starts on, else the
    /// last one above it.
    fn doc_anchor(&self, page: &str, at: (f64, f64)) -> Option<(String, (f64, f64))> {
        let p = self.page(page)?;
        let tops = self.sheet_geometry(page)?;
        let placed: Vec<(&String, (f64, f64))> = p
            .blocks
            .iter()
            .filter(|b| !crate::doc_editor::is_temp(&b.id))
            .filter_map(|b| Some((&b.id, *tops.get(&b.id)?)))
            .collect();
        // The last block at or above the start (a block the server has not named yet cannot anchor); ink above the first block hangs on the first.
        placed
            .iter()
            .filter(|(_, (_, y))| *y <= at.1)
            .max_by(|a, b| a.1 .1.total_cmp(&b.1 .1))
            .or_else(|| placed.iter().min_by(|a, b| a.1 .1.total_cmp(&b.1 .1)))
            .map(|(id, tl)| ((*id).clone(), *tl))
    }

    /// The page with each anchored stroke moved to where its block is now, so the eraser and the
    /// painter see the strokes where the reader does.
    fn anchored_page(&self, page: &Page) -> Page {
        let Some(tops) = self.sheet_geometry(&page.id) else {
            return page.clone();
        };
        let mut out = page.clone();
        for s in &mut out.strokes {
            let tl = s
                .anchor
                .as_ref()
                .and_then(|(b, _, _)| tops.get(b))
                .map(|&(x, y)| cboard_canvas::Point::new(x, y));
            let o = s.origin(tl);
            (s.x, s.y) = (o.x, o.y);
        }
        out
    }

    fn render_doc_ink(&self, p: Palette, cx: &mut Context<Self>) -> Option<AnyElement> {
        let page = self.doc_ink_page()?;
        let page_id = page.id.clone();
        let strokes: Vec<Stroke> = page
            .strokes
            .iter()
            .filter(|s| !self.eraser.erased.contains(&s.id))
            .cloned()
            .collect();
        let rects = Rc::clone(&self.block_rects);
        let bounds_cell = Rc::clone(&self.page_bounds);
        let paint_id = page_id.clone();
        let layer = gpui_kit::canvas(
            move |bounds, _, _| {
                bounds_cell.borrow_mut().insert(paint_id.clone(), bounds);
                bounds
            },
            move |_, bounds, window, _| {
                let rects = rects.borrow();
                let (mut highlights, mut pens) = (Vec::new(), Vec::new());
                for s in &strokes {
                    let tl = s
                        .anchor
                        .as_ref()
                        .and_then(|(b, _, _)| rects.get(b))
                        .map(|r| {
                            let (x, y): (f32, f32) = (
                                (r.origin.x - bounds.origin.x).into(),
                                (r.origin.y - bounds.origin.y).into(),
                            );
                            cboard_canvas::Point::new(f64::from(x), f64::from(y))
                        });
                    let placed = s.placed(s.origin(tl));
                    let mean = placed.iter().map(|q| q.p).sum::<f32>() / placed.len().max(1) as f32;
                    let paint = PaintStroke {
                        pts: placed.iter().map(|q| (q.x as f32, q.y as f32)).collect(),
                        width: if s.highlighter {
                            s.stroke_width as f32
                        } else {
                            width_at(s.stroke_width, mean) as f32
                        },
                        color: color(&s.color),
                        highlighter: s.highlighter,
                    };
                    if s.highlighter {
                        highlights.push(paint);
                    } else {
                        pens.push(paint);
                    }
                }
                paint_strokes(bounds, window, &highlights, 1.0);
                paint_strokes(bounds, window, &pens, 1.0);
            },
        )
        .absolute()
        .size_full();
        let draft = self.gesture.as_ref().and_then(|g| match g {
            Gesture::Draw {
                samples,
                highlighter,
                color: c,
                width,
                page: pg,
            } if *pg == page_id => Some(live_stroke(samples, *highlighter, c, *width)),
            _ => None,
        });
        let live = draft.map(|stroke| {
            gpui_kit::canvas(
                |bounds, _, _| bounds,
                move |_, bounds, window, _| paint_strokes(bounds, window, &[stroke], 1.0),
            )
            .absolute()
            .size_full()
        });
        let _ = p;
        Some(
            div()
                .id("doc-ink")
                .test_support()
                .absolute()
                .inset_0()
                .child(layer)
                .when_some(live, |this, live| this.child(live))
                .when(self.annotate, |this| {
                    let page = page_id.clone();
                    this.occlude()
                        .cursor_crosshair()
                        .child(self.finger_layer(page_id.clone(), cx))
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(move |view, ev: &MouseDownEvent, _, cx| {
                                view.ink_down(&page, ev.position, cx);
                            }),
                        )
                        .on_mouse_move(cx.listener(|view, ev: &MouseMoveEvent, _, cx| {
                            view.pointer_moved(ev, cx);
                        }))
                        .on_mouse_up(
                            MouseButton::Left,
                            cx.listener(|view, ev: &MouseUpEvent, _, cx| {
                                view.pointer_up(ev.position, cx)
                            }),
                        )
                        .on_mouse_up_out(
                            MouseButton::Left,
                            cx.listener(|view, ev: &MouseUpEvent, _, cx| {
                                view.pointer_up(ev.position, cx)
                            }),
                        )
                })
                .into_any_element(),
        )
    }
}

// ---- Documents: history, look, colour, Find and Replace, divider, title and count ------------

/// Edits of a document block made in one gesture are one undo step.
impl NotebooksView {
    fn docs_live(&self) -> bool {
        self.documents && self.editable && !self.annotate
    }

    pub fn set_align(&mut self, to: Align, window: &mut Window, cx: &mut Context<Self>) {
        self.change_look(window, cx, |b| align_ops(b, to));
    }

    /// Tab and Shift+Tab (and the bar): one level deeper or shallower, so a list item nests.
    pub fn indent_block(&mut self, delta: i8, window: &mut Window, cx: &mut Context<Self>) {
        self.change_look(window, cx, |b| indent_ops(b, delta));
    }

    pub fn set_font(&mut self, to: DocFont, window: &mut Window, cx: &mut Context<Self>) {
        self.doc_menu = None;
        self.change_look(window, cx, |b| font_ops(b, to));
        cx.notify();
    }

    /// The size of a block in points: its own, else its type's.
    fn block_size(block: &Block) -> f32 {
        block.look.size.map_or_else(
            || crate::notebooks_model::doc_block_style(DocBlock::of(block)).0,
            f32::from,
        )
    }

    /// The A- and A+ buttons: one point smaller or larger, within 8 to 72 pt.
    pub fn step_size(&mut self, delta: i32, window: &mut Window, cx: &mut Context<Self>) {
        self.change_look(window, cx, |b| {
            let own = crate::notebooks_model::doc_block_style(DocBlock::of(b))
                .0
                .round() as i32;
            let to = (Self::block_size(b).round() as i32 + delta)
                .clamp(i32::from(*SIZE_RANGE.start()), i32::from(*SIZE_RANGE.end()));
            size_ops(b, (to != own).then_some(to as u8))
        });
    }

    // ---- Menus over the selection ---------------------------------------------------------

    fn toggle_menu(&mut self, menu: DocMenu, cx: &mut Context<Self>) {
        self.doc_menu = if self.doc_menu == Some(menu) {
            None
        } else {
            Some(menu)
        };
        cx.notify();
    }

    // ---- Find and Replace ---------------------------------------------------------------------

    fn find_query(&self, cx: &gpui_kit::App) -> String {
        self.find_input.read(cx).value().to_string()
    }

    fn hits(&self, cx: &gpui_kit::App) -> Vec<Hit> {
        if !self.find_open {
            return Vec::new();
        }
        doc_tools::find_hits(&self.doc_rendered(cx), &self.find_query(cx))
    }

    /// Ctrl+F (find) and Ctrl+H (replace): the bar opens top right and takes the focus, with the
    /// selected text as the query.
    pub fn open_find(&mut self, replace: bool, cx: &mut Context<Self>) {
        if !self.documents {
            return;
        }
        let seed = Some(self.doc_selected_text()).filter(|s| !s.is_empty() && !s.contains('\n'));
        self.find_open = true;
        self.pending_find = Some((seed, replace));
        cx.notify();
    }

    pub fn find_open(&self) -> bool {
        self.find_open
    }

    /// How many hits the query has and which one is in view (tests and the status line).
    pub fn find_counts(&self, cx: &gpui_kit::App) -> (usize, usize) {
        let len = self.hits(cx).len();
        (len, self.find_cur.min(len.saturating_sub(1)))
    }

    /// The last write error shown to the user, if any.
    pub fn last_error(&self) -> Option<String> {
        self.error.clone()
    }

    /// The words and characters of the sheet as drawn.
    pub fn doc_counts(&self, cx: &gpui_kit::App) -> (usize, usize) {
        let drawn = self.doc_rendered(cx);
        doc_tools::doc_stats(drawn.iter().map(|(_, r)| r.text.as_str()))
    }

    /// The title as typed so far while it is renamed in the header.
    pub fn title_text(&self, cx: &gpui_kit::App) -> String {
        self.title_input.read(cx).value().to_string()
    }

    pub fn close_find(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.find_open {
            self.find_open = false;
            self.find_note = None;
            self.find_cur = 0;
            self.view_focus.focus(window, cx);
            cx.notify();
        }
    }

    fn find_changed(&mut self, _window: &mut Window, cx: &mut Context<Self>) {
        if !self.find_open {
            return;
        }
        self.find_cur = 0;
        self.find_note = None;
        self.reveal_hit(cx);
        cx.notify();
    }

    /// Enter and Shift+Enter in the find field, and the arrows: the next or previous hit.
    pub fn find_step(&mut self, forward: bool, _window: &mut Window, cx: &mut Context<Self>) {
        let len = self.hits(cx).len();
        self.find_cur = doc_tools::step_hit(self.find_cur.min(len.saturating_sub(1)), len, forward);
        self.reveal_hit(cx);
        cx.notify();
    }

    /// Scrolls the hit in view into the viewport.
    fn reveal_hit(&self, cx: &gpui_kit::App) {
        let hits = self.hits(cx);
        let Some(hit) = hits.get(self.find_cur.min(hits.len().saturating_sub(1))) else {
            return;
        };
        let Some(rect) = self.block_rects.borrow().get(&hit.block).copied() else {
            return;
        };
        self.scroll_into_view(rect.top());
    }

    /// Scrolls so that `top`, in window space, is in view.
    fn scroll_into_view(&self, top: Pixels) {
        let view = self.scroll.bounds();
        let top: f32 = (top - view.top()).into();
        let height: f32 = view.size.height.into();
        if top < 48.0 || top > height - 96.0 {
            let o = self.scroll.offset();
            let max: f32 = self.scroll.max_offset().y.into();
            let y: f32 = o.y.into();
            self.scroll.set_offset(point(
                o.x,
                px((y - (top - height * 0.3)).clamp(-max.max(0.0), 0.0)),
            ));
        }
    }

    /// Replaces the hit in view and moves on to the next.
    pub fn replace_current(&mut self, _window: &mut Window, cx: &mut Context<Self>) {
        if !self.docs_live() {
            return;
        }
        let hits = self.hits(cx);
        if hits.is_empty() {
            return;
        }
        let cur = self.find_cur.min(hits.len() - 1);
        let with = self.replace_input.read(cx).value().to_string();
        self.ed_replace(&[&hits[cur]], &with, cx);
        // A replacement that still matches is stepped over; otherwise the hit is gone.
        // The replacement may carry the query any number of times; those new hits come first.
        let query = self.find_query(cx).to_lowercase();
        let added = if query.is_empty() {
            0
        } else {
            with.to_lowercase().matches(&query).count()
        };
        self.find_cur = cur + added;
        // Past the last hit the counter wraps to the first.
        if self.find_cur >= hits.len() - 1 + added {
            self.find_cur = 0;
        }
        self.find_note = None;
        self.reveal_hit(cx);
        cx.notify();
    }

    /// Replaces every hit: one undo step, written by the next flush.
    pub fn replace_all(&mut self, _window: &mut Window, cx: &mut Context<Self>) {
        if !self.docs_live() {
            return;
        }
        let hits = self.hits(cx);
        if hits.is_empty() {
            return;
        }
        let with = self.replace_input.read(cx).value().to_string();
        let refs: Vec<&Hit> = hits.iter().collect();
        self.ed_replace(&refs, &with, cx);
        self.find_cur = 0;
        self.find_note = Some(format!("Replaced {}", hits.len()));
        cx.notify();
    }

    // ---- Header title, word count ---------------------------------------------------------------

    /// A click on the document's title in the header: it becomes a field.
    pub fn begin_title_edit(&mut self, cx: &mut Context<Self>) {
        if !self.documents || !self.editable || self.title_edit.is_some() {
            return;
        }
        let Some((id, title)) = self
            .state
            .selected_notebook()
            .map(|n| (n.id.clone(), n.title.clone()))
        else {
            return;
        };
        self.commit_edit(cx);
        self.title_edit = Some(id);
        self.pending_title_text = Some(title);
        cx.notify();
    }

    pub fn title_editing(&self) -> bool {
        self.title_edit.is_some()
    }

    fn commit_title(&mut self, cx: &mut Context<Self>) {
        if self.pending_title_text.is_some() || self.title_edit.is_none() {
            return;
        }
        let rename = self.pending_title(cx);
        if !self.editable && rename.is_some() {
            return;
        }
        self.title_edit = None;
        if let Some((id, title, ops)) = rename {
            self.state.set_title(&id, &title);
            self.write(ops, After::Nothing, cx);
        }
        cx.notify();
    }

    fn cancel_title(&mut self, cx: &mut Context<Self>) {
        self.pending_title_text = None;
        if self.title_edit.take().is_some() {
            cx.notify();
        }
    }

    /// Ctrl+Shift+C: shows or hides the word count.
    pub fn toggle_stats(&mut self, cx: &mut Context<Self>) {
        self.stats_open = !self.stats_open;
        cx.notify();
    }

    pub fn stats_open(&self) -> bool {
        self.stats_open
    }
}

/// Steps of the connected path that a test drives one at a time on a view with no server. They run
/// the handlers the connected path runs ([`NotebooksView::write_answered`],
/// [`NotebooksView::pages_arrived`]); the local scene stands in for the server's.
#[cfg(any(test, feature = "test-seams"))]
#[doc(hidden)]
impl NotebooksView {
    /// From now on a write waits for [`Self::answer_write_for_test`] instead of being applied.
    pub fn hold_writes_for_test(&mut self) {
        self.held_writes.get_or_insert_default();
    }

    pub fn held_writes_for_test(&self) -> usize {
        self.held_writes.as_ref().map_or(0, |h| h.len())
    }

    /// The scene as the server would answer a read right now: without the writes still held.
    pub fn server_scene_for_test(&self) -> SceneResponse {
        self.local.clone().expect("a view with no server")
    }

    /// Answers the oldest held write. `Ok` applies it to the server's scene first; no page read
    /// follows by itself.
    pub fn answer_write_for_test(&mut self, answer: Result<(), String>, cx: &mut Context<Self>) {
        let Some(held) = self.held_writes.as_mut().and_then(|h| h.pop_front()) else {
            panic!("no write is held");
        };
        let local = self.local.as_mut().expect("a view with no server");
        let created =
            answer.and_then(|()| apply_local_ordered(local, &held.ops, &mut self.local_seq));
        self.write_answered(&held.after, held.pending, &held.ops, None, created, cx);
    }

    /// The colour of a page's sheet in `mode`.
    pub fn sheet_color_for_test(mode: AppThemeMode) -> Hsla {
        paper(mode).sheet
    }

    /// The slider of the open width popover.
    pub fn width_slider_for_test(
        &self,
    ) -> Option<Entity<gpui_kit::component::slider::SliderState>> {
        self.width_popover.as_ref().map(|p| p.slider.clone())
    }

    /// Begins a page read, as fetch_pages numbers it. Take [`Self::server_scene_for_test`] at the
    /// moment the server is to answer it.
    pub fn begin_read_for_test(&mut self) -> u64 {
        self.pages_gen += 1;
        self.pages_gen
    }

    /// Delivers the answer of page read `gen` for the open notebook.
    pub fn deliver_read_for_test(&mut self, gen: u64, resp: SceneResponse, cx: &mut Context<Self>) {
        let nb = self.state.selection.notebook.clone().unwrap_or_default();
        self.pages_arrived(gen, self.ed.epoch, &nb, Ok(resp), None, cx);
    }
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;
    use crate::{
        api::faults::{Fault, Faults},
        notebooks_model::{LoadState, PendingStrokes},
        runtime::EmbeddedServer,
    };

    use gpui_kit::{base::Root, size, test::TestWindowExt, TestAppContext};

    fn mount(
        cx: &mut TestAppContext,
        api: Option<Arc<ApiClient>>,
    ) -> (gpui_kit::WindowHandle<Root>, Entity<NotebooksView>) {
        mount_sized(cx, api, (960.0, 640.0))
    }

    fn mount_sized(
        cx: &mut TestAppContext,
        api: Option<Arc<ApiClient>>,
        (w, h): (f32, f32),
    ) -> (gpui_kit::WindowHandle<Root>, Entity<NotebooksView>) {
        cx.update(gpui_kit::init);
        let mut view = None;
        let window = cx.open_window(size(px(w), px(h)), |window, cx| {
            let v = cx.new(|cx| {
                NotebooksView::new(
                    api,
                    "p".into(),
                    NotebookSelection::default(),
                    None,
                    window,
                    cx,
                )
            });
            view = Some(v.clone());
            Root::new(v, window, cx)
        });
        (window, view.expect("view built"))
    }

    #[gpui_kit::test]
    fn empty_loading_and_error_states_render_and_recover(cx: &mut TestAppContext) {
        // Offline copy: an empty scene is the empty state, and its button creates a notebook.
        let (window, view) = mount(cx, None);
        cx.update_window(window.into(), |_, window, cx| {
            window.render_frame(cx);
            assert!(window.try_find("nb-empty").is_some());
            assert!(window.try_find("nb-loading").is_none());
            window.click("nb-empty-create", cx);
            window.render_frame(cx);
            assert!(window.try_find("nb-empty").is_none());
            let titles: Vec<_> = view
                .read(cx)
                .state()
                .list
                .iter()
                .map(|n| n.title.clone())
                .collect();
            assert_eq!(titles, ["Notebook 1"]);
            // One ruled page, selected, with its page row in the rail.
            let state = view.read(cx).state();
            assert_eq!(state.pages.len(), 1);
            let page = state.selection.page.clone().expect("first page selected");
            assert!(window.try_find(format!("nb-page-row-{page}")).is_some());
        })
        .unwrap();

        // Connected, before the first read ends: Loading, then a failed read shows Retry.
        let api = Arc::new(ApiClient::unanswered());
        let (window, view) = mount(cx, Some(api));
        cx.update_window(window.into(), |_, window, cx| {
            window.render_frame(cx);
            assert_eq!(view.read(cx).state().load, LoadState::Loading);
            assert!(window.try_find("nb-loading").is_some());
            view.update(cx, |v, cx| {
                v.state.fail("connection refused".into());
                cx.notify();
            });
            window.render_frame(cx);
            assert!(window.try_find("nb-error").is_some());
            assert!(window.try_find("nb-loading").is_none());
            window.click("nb-retry", cx);
            window.render_frame(cx);
            assert!(window.try_find("nb-loading").is_some());
        })
        .unwrap();
    }

    /// An open notebook whose page has `n` strokes of 80 points spread down the sheet.
    pub(in crate::notebooks_view) fn inked(
        cx: &mut TestAppContext,
        n: usize,
    ) -> (gpui_kit::WindowHandle<Root>, Entity<NotebooksView>) {
        inked_sized(cx, n, (960.0, 640.0))
    }

    fn inked_sized(
        cx: &mut TestAppContext,
        n: usize,
        window_size: (f32, f32),
    ) -> (gpui_kit::WindowHandle<Root>, Entity<NotebooksView>) {
        let (window, view) = mount_sized(cx, None, window_size);
        cx.update_window(window.into(), |_, window, cx| {
            window.render_frame(cx);
            window.click("nb-empty-create", cx);
            window.render_frame(cx);
            view.update(cx, |v, cx| {
                let page = &mut v.state.pages[0];
                let (w, h) = (page.w, page.h);
                page.strokes = (0..n)
                    .map(|i| Stroke {
                        id: format!("s{i}"),
                        anchor: None,
                        x: (i as f64 * 37.0) % (w - 120.0),
                        y: (h - 70.0) * i as f64 / n as f64,
                        w: 110.0,
                        h: 57.0,
                        stroke_width: 2.0,
                        color: "#111111".into(),
                        highlighter: false,
                        samples: (0..80)
                            .map(|p| Sample::new(f64::from(p) * 1.37, f64::from(p) * 0.71, 0.5))
                            .collect(),
                    })
                    .collect();
                cx.notify();
            });
            window.render_frame(cx);
        })
        .unwrap();
        (window, view)
    }

    #[gpui_kit::test]
    fn a_frame_that_changes_nothing_builds_no_ink_paths(cx: &mut TestAppContext) {
        let (window, _view) = inked(cx, 60);
        cx.update_window(window.into(), |_, window, cx| {
            window.render_frame(cx);
            take_built_paths_for_test();
            window.render_frame(cx);
            assert_eq!(take_built_paths_for_test(), 0);
        })
        .unwrap();
    }

    #[gpui_kit::test]
    fn strokes_outside_the_window_are_not_built_while_scrolling(cx: &mut TestAppContext) {
        let (window, view) = inked(cx, 60);
        cx.update_window(window.into(), |_, window, cx| {
            window.render_frame(cx);
            take_built_paths_for_test();
            view.update(cx, |v, cx| {
                v.scroll.set_offset(point(px(0.0), px(-40.0)));
                cx.notify();
            });
            window.render_frame(cx);
            let built = take_built_paths_for_test();
            assert!(built > 0 && built < 60, "built {built} of 60");
        })
        .unwrap();
    }

    #[gpui_kit::test]
    fn ink_of_pages_that_are_gone_is_let_go_with_the_strip_closed(cx: &mut TestAppContext) {
        let (window, view) = inked(cx, 5);
        cx.update_window(window.into(), |_, window, cx| {
            let kept = |cx: &gpui_kit::App| {
                let v = view.read(cx);
                (v.paint_cache.len(), v.thumb_cache.len())
            };
            assert_eq!(kept(cx), (1, 1));
            view.update(cx, |v, cx| {
                v.strip_open = false;
                cx.notify();
            });
            window.render_frame(cx);
            assert_eq!(kept(cx), (1, 0), "a closed strip keeps no thumbnails");
            view.update(cx, |v, cx| {
                v.state.pages.clear();
                cx.notify();
            });
            window.render_frame(cx);
            assert_eq!(kept(cx), (0, 0), "a deleted page keeps no paths");
        })
        .unwrap();
    }

    pub(in crate::notebooks_view) fn line(
        id: &str,
        pts: &[(f64, f64)],
        width: f64,
        highlighter: bool,
    ) -> Stroke {
        Stroke {
            id: id.into(),
            anchor: None,
            x: 0.0,
            y: 0.0,
            w: 100.0,
            h: 100.0,
            stroke_width: width,
            color: "#111111".into(),
            highlighter,
            samples: pts.iter().map(|&(x, y)| Sample::new(x, y, 0.5)).collect(),
        }
    }

    /// The ink of one frame on the page itself (the thumbnail's lines are far thinner).
    fn frame(window: &mut Window, cx: &mut gpui_kit::App) -> Vec<PaintedInk> {
        take_painted_ink_for_test();
        window.render_frame(cx);
        let mut ink = take_painted_ink_for_test();
        let page = window.find("nb-page-scroll").bounds();
        ink.retain(|i| i.points[0].x >= page.origin.x);
        ink
    }

    #[gpui_kit::test]
    fn reused_paths_follow_zoom_moves_erasing_and_scrolling(cx: &mut TestAppContext) {
        let (window, view) = inked(cx, 3);
        cx.update_window(window.into(), |_, window, cx| {
            let first = frame(window, cx);
            assert_eq!(first.len(), 2, "the third stroke is below the window");
            take_built_paths_for_test();
            let again = frame(window, cx);
            assert_eq!(again.len(), 2, "reused paths are still painted");
            assert_eq!(again[0].points, first[0].points);
            assert_eq!(take_built_paths_for_test(), 0);

            view.update(cx, |v, cx| v.set_zoom(v.zoom * 0.5, cx));
            window.render_frame(cx);
            assert!(take_built_paths_for_test() > 0, "a new zoom rebuilds");
            view.update(cx, |v, cx| v.set_zoom(v.zoom * 2.0, cx));
            window.render_frame(cx);
            window.render_frame(cx);

            let before = frame(window, cx);
            view.update(cx, |v, cx| {
                v.state.pages[0].strokes[0].x += 10.0;
                cx.notify();
            });
            take_built_paths_for_test();
            let moved = frame(window, cx);
            assert!(take_built_paths_for_test() > 0);
            assert!(moved[0].points[0].x > before[0].points[0].x);
            view.update(cx, |v, cx| {
                v.state.pages[0].strokes.remove(0);
                cx.notify();
            });
            let erased = frame(window, cx);
            assert_eq!(erased.len(), before.len() - 1);

            let scroll = |y: f32, cx: &mut gpui_kit::App| {
                view.update(cx, |v, cx| {
                    let x = v.scroll.offset().x;
                    v.scroll.set_offset(point(x, px(y)));
                    cx.notify();
                });
            };
            let y: f32 = view.read(cx).scroll.offset().y.into();
            scroll(y - 100.0, cx);
            window.render_frame(cx);
            scroll(y, cx);
            let back = frame(window, cx);
            assert_eq!(back.len(), erased.len());
            assert_eq!(back[0].points, erased[0].points);
        })
        .unwrap();
    }

    #[gpui_kit::test]
    fn ink_that_reaches_into_the_window_is_painted(cx: &mut TestAppContext) {
        let (window, view) = inked(cx, 0);
        cx.update_window(window.into(), |_, window, cx| {
            window.render_frame(cx);
            let zoom = view.read(cx).zoom;
            let card = view.read(cx).state().pages[0].id.clone();
            let top = view.read(cx).page_bounds.borrow()[&card].origin.y;
            let area = window.find("nb-page-scroll").bounds();
            // The window's lower edge, in page units.
            let edge = f64::from(f32::from(area.origin.y + area.size.height - top) / zoom);
            let below = |d: f32| edge + f64::from(d / zoom);
            let flat = |id: &str, y: f64, width: f64, hl: bool| {
                line(id, &[(20.0, y), (90.0, y)], width, hl)
            };
            let paint = |strokes: Vec<Stroke>, window: &mut Window, cx: &mut gpui_kit::App| {
                view.update(cx, |v, cx| {
                    v.state.pages[0].strokes = strokes;
                    cx.notify();
                });
                frame(window, cx).len()
            };
            let half_out = line(
                "a",
                &[(20.0, below(-40.0)), (90.0, below(40.0))],
                2.0,
                false,
            );
            assert_eq!(paint(vec![half_out], window, cx), 1);
            let wide = 40.0 / f64::from(zoom);
            assert_eq!(
                paint(vec![flat("b", below(10.0), wide, true)], window, cx),
                1
            );
            assert_eq!(
                paint(vec![flat("c", below(200.0), wide, true)], window, cx),
                0
            );
            // A new id each time: the page's paint list is kept while ids and places are the same.
            let dot = |id: &str, y: f64| line(id, &[(20.0, y)], 2.0, true);
            let at_edge = dot("d", below(0.5));
            assert_eq!(paint(vec![at_edge], window, cx), 1);
            assert_eq!(paint(vec![dot("f", below(20.0))], window, cx), 0);
            // A point that is not a number must not panic, in either frame.
            paint(vec![flat("e", f64::NAN, 2.0, false)], window, cx);
            window.render_frame(cx);
        })
        .unwrap();
    }

    /// `cargo test --release -p cboard-desktop-gpui --lib ink_frame_timing -- --ignored --nocapture`.
    #[gpui_kit::test]
    #[ignore = "timing report, run with --release --ignored --nocapture"]
    fn ink_frame_timing(cx: &mut TestAppContext) {
        let (window, view) = inked(cx, 1500);
        cx.update_window(window.into(), |_, window, cx| {
            let mut frames = |step: f32| {
                let mut ms: Vec<f64> = (0..31)
                    .map(|i| {
                        view.update(cx, |v, cx| {
                            v.scroll.set_offset(point(px(0.0), px(-step * i as f32)));
                            cx.notify();
                        });
                        let t = Instant::now();
                        window.render_frame(cx);
                        take_painted_ink_for_test();
                        t.elapsed().as_secs_f64() * 1e3
                    })
                    .skip(1)
                    .collect();
                ms.sort_by(f64::total_cmp);
                (ms[15], ms[28])
            };
            let (scroll, still) = (frames(12.0), frames(0.0));
            println!(
                "RESULT ink strokes=1500 scroll_ms={:.1} scroll_p95={:.1} still_ms={:.1} still_p95={:.1}",
                scroll.0, scroll.1, still.0, still.1
            );
        })
        .unwrap();
    }

    const PAGE_STROKES: [usize; 5] = [1500, 1500, 1500, 600, 600];

    /// An open notebook of five pages with `strokes[i]` strokes of 60 points on page `i`.
    fn inked_notebook(
        cx: &mut TestAppContext,
        strokes: [usize; 5],
        window_size: (f32, f32),
    ) -> (gpui_kit::WindowHandle<Root>, Entity<NotebooksView>) {
        let (window, view) = inked_sized(cx, 0, window_size);
        cx.update_window(window.into(), |_, window, cx| {
            view.update(cx, |v, cx| {
                let first = v.state.pages[0].clone();
                let (w, h) = (first.w, first.h);
                v.state.pages = strokes
                    .iter()
                    .enumerate()
                    .map(|(n, &count)| {
                        let mut page = first.clone();
                        if n > 0 {
                            page.id = format!("{}-{n}", first.id);
                        }
                        page.strokes = (0..count)
                            .map(|i| Stroke {
                                id: format!("p{n}s{i}"),
                                anchor: None,
                                x: (i as f64 * 37.0) % (w - 90.0),
                                y: (h - 50.0) * i as f64 / count as f64,
                                w: 81.0,
                                h: 42.0,
                                stroke_width: 2.0,
                                color: "#111111".into(),
                                highlighter: false,
                                samples: wave(i)
                                    .iter()
                                    .map(|&(x, y)| Sample::new(x, y, 0.5))
                                    .collect(),
                            })
                            .collect();
                        page
                    })
                    .collect();
                cx.notify();
            });
            window.render_frame(cx);
        })
        .unwrap();
        (window, view)
    }

    /// The median and the 95th percentile of 30 values.
    fn spread(mut v: Vec<f64>) -> (f64, f64) {
        assert_eq!(v.len(), 30);
        v.sort_by(f64::total_cmp);
        ((v[14] + v[15]) / 2.0, v[28])
    }

    /// One warmup frame and 30 frames, scrolling `step` px each: the time of each in ms and what
    /// the probe saw in it.
    fn timed_frames(
        cx: &mut TestAppContext,
        window: gpui_kit::WindowHandle<Root>,
        view: &Entity<NotebooksView>,
        step: f32,
        timing: bool,
    ) -> Vec<(f64, probe::Probe)> {
        let thumb_zoom =
            cx.update(|cx| (THUMB_W / (view.read(cx).state.pages[0].w as f32).max(1.0)).to_bits());
        (0..31)
            .map(|i| {
                let frame = cx
                    .update_window(window.into(), |_, window, cx| {
                        view.update(cx, |v, cx| {
                            v.scroll.set_offset(point(px(0.0), px(-step * i as f32)));
                            cx.notify();
                        });
                        probe::PROBE.set(probe::Probe {
                            quiet: true,
                            timing,
                            thumb_zoom,
                            ..Default::default()
                        });
                        let t = Instant::now();
                        window.render_frame(cx);
                        let ms = t.elapsed().as_secs_f64() * 1e3;
                        (ms, probe::PROBE.get())
                    })
                    .unwrap();
                // Work off the UI thread happens between frames and is not part of one.
                cx.run_until_parked();
                frame
            })
            .skip(1)
            .collect()
    }

    /// `cargo test --release -p cboard-desktop-gpui --lib ink_notebook_frame_timing -- --ignored
    /// --nocapture`. CPU only: the test window draws nothing on a GPU.
    #[gpui_kit::test]
    #[ignore = "timing report, run with --release --ignored --nocapture"]
    fn ink_notebook_frame_timing(cx: &mut TestAppContext) {
        let cases = [
            ("strip_open_scroll", PAGE_STROKES, true, 12.0),
            ("strip_open_still", PAGE_STROKES, true, 0.0),
            ("strip_closed_scroll", PAGE_STROKES, false, 12.0),
            ("strip_closed_still", PAGE_STROKES, false, 0.0),
            ("empty_strip_open_still", [0; 5], true, 0.0),
        ];
        for window_size in [(960.0, 640.0), (1600.0, 1000.0)] {
            for (name, strokes, open, step) in cases {
                let (window, view) = inked_notebook(cx, strokes, window_size);
                cx.update_window(window.into(), |_, window, cx| {
                    view.update(cx, |v, cx| {
                        v.strip_open = open;
                        cx.notify();
                    });
                    window.render_frame(cx);
                })
                .unwrap();
                cx.run_until_parked();
                // Stand still long enough for every picture to be made.
                for _ in 0..12 {
                    cx.executor()
                        .advance_clock(std::time::Duration::from_millis(450));
                    cx.run_until_parked();
                    cx.update_window(window.into(), |_, window, cx| window.render_frame(cx))
                        .unwrap();
                }
                let held = cx.update(|cx| view.read(cx).ink_pictures.borrow().bytes());
                println!(
                    "HELD {name}@{} mb={:.1}",
                    window_size.0,
                    held as f64 / (1 << 20) as f64
                );
                // Frame times come from a run that reads no clock inside the frame.
                let plain = timed_frames(cx, window, &view, step, false);
                let split = timed_frames(cx, window, &view, step, true);
                let (ms, p95) = spread(plain.iter().map(|f| f.0).collect());
                let per = |f: fn(&probe::Probe) -> u64| {
                    plain.iter().map(|x| f(&x.1)).sum::<u64>() as f64 / 30.0
                };
                cx.update_window(window.into(), |_, window, cx| {
                    let size = window.viewport_size();
                    println!(
                        "RESULT {name}@{} ms={ms:.2} p95={p95:.2} main_painted={:.1} \
                         main_built={:.1} thumb_painted={:.1} thumb_built={:.1} scale={} \
                         zoom={:.3}",
                        f32::from(size.width),
                        per(|p| p.main.painted),
                        per(|p| p.main.built),
                        per(|p| p.thumb.painted),
                        per(|p| p.thumb.built),
                        window.scale_factor(),
                        view.read(cx).zoom,
                    );
                })
                .unwrap();
                let med = |f: &dyn Fn(f64, &probe::Probe) -> f64| {
                    spread(split.iter().map(|x| f(x.0, &x.1)).collect()).0
                };
                let ns = |f: fn(&probe::Probe) -> u64| med(&|_, p| f(p) as f64 / 1e6);
                println!(
                    "SPLIT {name}@{} frame={:.2} main_ink={:.2} thumb_ink={:.2} rest={:.2}",
                    window_size.0,
                    med(&|ms, _| ms),
                    ns(|p| p.main.ink),
                    ns(|p| p.thumb.ink),
                    med(&|ms, p| ms - (p.main.ink + p.thumb.ink) as f64 / 1e6),
                );
                probe::PROBE.set(probe::Probe::default());
            }
        }
    }

    /// A stroke of 60 points along a gentle wave, as handwriting is: nowhere straight.
    pub(in crate::notebooks_view) fn wave(n: usize) -> Vec<(f64, f64)> {
        (0..60)
            .map(|p| {
                let p = f64::from(p);
                let y = 20.0 + 15.0 * (p * 0.2 + n as f64).sin() + 0.3 * (p * 2.1).sin();
                (p * 1.37, y)
            })
            .collect()
    }

    #[gpui_kit::test]
    fn a_thumbnail_builds_a_stroke_from_far_fewer_points(cx: &mut TestAppContext) {
        let (window, view) = inked(cx, 1);
        cx.update_window(window.into(), |_, window, cx| {
            let zoom = THUMB_W / view.read(cx).state.pages[0].w as f32;
            view.update(cx, |v, cx| {
                v.state.pages[0].strokes = vec![line("wave", &wave(0), 2.0, false)];
                cx.notify();
            });
            probe::PROBE.set(probe::Probe {
                thumb_zoom: zoom.to_bits(),
                ..Default::default()
            });
            take_painted_ink_for_test();
            window.render_frame(cx);
            let thumb = probe::PROBE.get().thumb;
            assert_eq!(thumb.built, 1);
            assert!(thumb.points < 30, "{} of 60 points", thumb.points);
            let ink = take_painted_ink_for_test();
            assert!(
                ink.iter().all(|i| i.points.len() == 60),
                "the record describes the stroke, not the path"
            );
            take_built_paths_for_test();
            window.render_frame(cx);
            assert_eq!(take_built_paths_for_test(), 0);
            probe::PROBE.set(probe::Probe::default());
        })
        .unwrap();
    }

    #[test]
    fn a_new_zoom_scale_or_place_builds_again() {
        let at = point(px(10.0), px(20.0));
        let key = reuse_key(at, 1.0, 2.0);
        assert_eq!(key, reuse_key(at, 1.0, 2.0));
        assert_ne!(key, reuse_key(at, 1.0, 1.0), "scale");
        assert_ne!(key, reuse_key(at, 0.5, 2.0), "zoom");
        assert_ne!(key, reuse_key(point(px(10.0), px(8.0)), 1.0, 2.0), "place");
    }

    /// The WCAG contrast ratio of two opaque colours.
    fn contrast(a: Hsla, b: Hsla) -> f32 {
        let luminance = |c: Hsla| {
            let c = c.to_rgb();
            let lin = |v: f32| {
                if v <= 0.04045 {
                    v / 12.92
                } else {
                    ((v + 0.055) / 1.055).powf(2.4)
                }
            };
            0.2126 * lin(c.r) + 0.7152 * lin(c.g) + 0.0722 * lin(c.b)
        };
        let (a, b) = (luminance(a), luminance(b));
        (a.max(b) + 0.05) / (a.min(b) + 0.05)
    }

    #[test]
    fn the_sheet_is_white_in_both_themes_and_the_ruling_keeps_its_colours() {
        for (mode, rule, dot) in [
            (AppThemeMode::AshDark, 0xb9c3d3, 0x9aa3b2),
            (AppThemeMode::Light, 0xd3dbe8, 0xb4bccb),
        ] {
            let look = paper(mode);
            assert_eq!(look.sheet, hex(0xffffff), "{mode:?}");
            assert_eq!((look.rule, look.dot), (hex(rule), hex(dot)), "{mode:?}");
        }
    }

    #[test]
    fn ruling_and_thumbnail_borders_stand_out_from_the_sheet_in_both_themes() {
        for mode in [AppThemeMode::AshDark, AppThemeMode::Light] {
            let (look, p) = (paper(mode), palette(mode));
            for (what, c, least) in [
                ("rule", look.rule, 1.3),
                ("dot", look.dot, 1.3),
                ("inactive thumbnail", thumb_border(&p, false), 1.4),
            ] {
                let got = contrast(c, look.sheet);
                assert!(got >= least, "{mode:?} {what}: {got}");
            }
            assert_eq!(
                thumb_border(&p, true),
                p.accent,
                "the open page is outlined"
            );
        }
    }

    /// Sets the client key of the stroke an ink batch creates, as pen-up does.
    fn with_key(mut ops: Value, key: &str) -> Value {
        let stroke = ops.as_array_mut().and_then(|l| l.last_mut()).unwrap();
        assert_eq!(stroke["kind"], "InkStroke");
        stroke["meta"]["client_key"] = serde_json::json!(key);
        ops
    }

    const STROKE_KEYS: [&str; 3] = [
        "0193e4a0-0000-7000-8000-000000000001",
        "0193e4a0-0000-7000-8000-000000000002",
        "0193e4a0-0000-7000-8000-000000000003",
    ];

    /// A notebook on a real server, and the batches of a pen stroke that creates the ink layer, a
    /// highlighter stroke and a stroke anchored to a text box. `each` gets one batch at a time,
    /// built from the pages the server has by then.
    fn write_three_strokes(
        mut each: impl FnMut(
            &tokio::runtime::Runtime,
            &ApiClient,
            &str,
            &mut NotebookState,
            &str,
            Value,
        ),
    ) {
        let data = tempfile::tempdir().unwrap();
        let mut server = EmbeddedServer::start(data.path(), Some(0)).unwrap();
        let api = ApiClient::new(server.base_url.clone()).unwrap();
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let mut st = NotebookState::default();
        let (project, block) = rt.block_on(async {
            let project = api.create_project("Ink", "private").await.unwrap().id;
            api.write_scene_ops(&project, create_notebook_ops("Ink"))
                .await
                .unwrap();
            st.apply_list(&api.fetch_notes_scene(&project, None).await.unwrap());
            let nb = st.selection.notebook.clone().unwrap();
            load_pages(&api, &project, &nb, &mut st).await;
            let ops = new_text_box_ops(&st.pages[0], (48.0, 48.0), None);
            api.write_scene_ops(&project, ops).await.unwrap();
            load_pages(&api, &project, &nb, &mut st).await;
            let block = st.pages[0].blocks[0].id.clone();
            (project, block)
        });
        assert!(
            st.pages[0].layers.is_empty(),
            "the first stroke makes the layer"
        );
        let anchor = Some((block.as_str(), (48.0, 48.0)));
        for (i, key) in STROKE_KEYS.into_iter().enumerate() {
            let y = 100.0 + 50.0 * i as f64;
            let samples = [Sample::new(100.0, y, 0.5), Sample::new(160.0, y, 0.5)];
            let (width, anchor) = [(2.0, None), (24.0, None), (2.0, anchor)][i];
            let ops = finish_anchored_stroke_ops(
                &st.pages[0],
                &samples,
                i == 1,
                INK_COLORS[i],
                width,
                anchor,
            );
            each(
                &rt,
                &api,
                &project,
                &mut st,
                key,
                with_key(ops.unwrap(), key),
            );
        }
        assert_eq!(st.pages[0].layers.len(), 1);
        drop(api);
        server.shutdown();
    }

    #[test]
    fn a_strokes_client_key_comes_back_from_the_server_unchanged() {
        let mut written = 0;
        write_three_strokes(|rt, api, project, st, _, ops| {
            let nb = st.selection.notebook.clone().unwrap();
            rt.block_on(async {
                api.write_scene_ops(project, ops).await.unwrap();
                load_pages(api, project, &nb, st).await;
            });
            written += 1;
            let nodes = &st.scene.as_ref().unwrap().nodes;
            let mut keys: Vec<&str> = nodes
                .iter()
                .filter(|n| n.kind == "InkStroke")
                .map(|n| n.meta["client_key"].as_str().expect("a client key"))
                .collect();
            keys.sort_unstable();
            assert_eq!(keys, STROKE_KEYS[..written]);
            let last = st.pages[0].strokes.last().unwrap();
            assert_eq!(
                (last.highlighter, last.anchor.is_some()),
                (written == 2, written == 3)
            );
        });
        assert_eq!(written, 3);
    }

    #[test]
    fn merging_the_servers_reads_leaves_one_copy_of_each_new_stroke() {
        let mut pending = PendingStrokes::default();
        let mut drawn = 0;
        write_three_strokes(|rt, api, project, st, key, ops| {
            let nb = st.selection.notebook.clone().unwrap();
            let page = st.pages[0].id.clone();
            let meta = &ops.as_array().unwrap().last().unwrap()["meta"];
            let stroke = local_stroke("new", meta).unwrap();
            pending.push(&mut st.pages, key, &page, stroke.clone());
            drawn += 1;
            assert_eq!(st.pages[0].strokes.len(), drawn, "shown before the write");
            // A read from before the write, then the write, then a read before its reply is handled.
            for wrote in [false, true] {
                let read = rt.block_on(async {
                    if wrote {
                        api.write_scene_ops(project, ops.clone()).await.unwrap();
                    }
                    api.fetch_notes_scene(project, Some(&nb)).await.unwrap()
                });
                assert!(st.apply_pages(&nb, &read));
                pending.merge(&mut st.pages, &read, 1);
                let strokes = &st.pages[0].strokes;
                assert_eq!(
                    strokes.len(),
                    drawn,
                    "one copy each, server has it: {wrote}"
                );
                let last = strokes.last().unwrap();
                assert_eq!(last.id.starts_with("pending-"), !wrote);
                assert_eq!(
                    (&last.color, &last.samples),
                    (&stroke.color, &stroke.samples)
                );
                assert_eq!(pending.is_empty(), wrote);
            }
            pending.confirm(key, 1);
        });
        assert_eq!(drawn, 3);
    }

    /// The page a stroke goes on, and the batch that saves it: a line `y` px down the first page.
    fn line_at(v: &NotebooksView, y: f64) -> (String, Value) {
        let page = &v.state.pages[0];
        let samples = [Sample::new(100.0, y, 0.5), Sample::new(160.0, y, 0.5)];
        let ops = finish_anchored_stroke_ops(page, &samples, false, INK_COLORS[1], 2.0, None);
        (page.id.clone(), ops.unwrap())
    }

    /// Ids of the strokes the first page shows.
    fn shown(v: &NotebooksView) -> Vec<String> {
        let strokes = &v.state.pages[0].strokes;
        strokes.iter().map(|s| s.id.clone()).collect()
    }

    /// How many strokes with client key `key` the local scene holds.
    fn saved(v: &NotebooksView, key: &str) -> usize {
        let nodes = &v.local.as_ref().expect("a view with no server").nodes;
        nodes.iter().filter(|n| n.meta["client_key"] == key).count()
    }

    #[gpui_kit::test]
    fn a_stroke_whose_local_write_fails_goes_alone_and_leaves_no_undo_step(
        cx: &mut TestAppContext,
    ) {
        let (window, view) = mount(cx, None);
        cx.update_window(window.into(), |_, _, cx| {
            view.update(cx, |v, cx| {
                v.create_notebook(cx);
                let [first, waiting, failing] = STROKE_KEYS;
                let (page, mut ops) = line_at(v, 100.0);
                v.show_stroke_now(&page, first, &mut ops);
                v.write_recorded(ops, After::Stroke(first.into()), cx);
                let kept = shown(v);
                assert_eq!((kept.len(), saved(v, first)), (1, 1));

                // One stroke has no answer yet when the write of the next one fails.
                let (_, mut later) = line_at(v, 140.0);
                v.show_stroke_now(&page, waiting, &mut later);
                let still = [kept[0].clone(), format!("pending-{waiting}")];
                let (_, mut bad) = line_at(v, 180.0);
                v.show_stroke_now(&page, failing, &mut bad);
                assert_eq!(shown(v).len(), 3);
                bad.as_array_mut().and_then(|l| l.last_mut()).unwrap()["op"] = "unknown".into();
                v.write_recorded(bad, After::Stroke(failing.into()), cx);
                assert!(v.error.is_some());
                assert_eq!(shown(v), still, "only the failed stroke goes, at once");
                assert_eq!(saved(v, failing), 0);
                v.reapply_local();
                assert_eq!(shown(v), still, "a reload does not bring it back");

                v.write_recorded(later, After::Stroke(waiting.into()), cx);
                assert_eq!((shown(v).len(), saved(v, waiting)), (2, 1));
                // Two strokes were saved, so two undos clear the page.
                v.undo(cx);
                v.undo(cx);
                assert_eq!(shown(v), [""; 0], "the failed write left an undo step");
            });
        })
        .unwrap();
    }

    /// With text unsaved the reload after a local write is skipped, so no read shows the stroke's key
    /// before undo deletes it. An entry still on the list would then put the stroke back for good.
    #[gpui_kit::test]
    fn undo_of_a_local_stroke_drawn_over_unsaved_text_leaves_no_ghost(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        let mut view = None;
        let window = cx.open_window(size(px(960.), px(640.)), |window, cx| {
            let nothing = NotebookSelection::default();
            let v = cx.new(|cx| {
                NotebooksView::new_documents(None, "p".into(), nothing, None, window, cx)
            });
            view = Some(v.clone());
            Root::new(v, window, cx)
        });
        let view = view.expect("view built");
        cx.update_window(window.into(), |_, window, cx| {
            view.update(cx, |v, cx| v.create_notebook(cx));
            window.render_frame(cx);
            view.update(cx, |v, cx| {
                let key = STROKE_KEYS[0];
                let open = v.state.selection.notebook.clone();
                assert_eq!(open.as_deref(), Some(v.ed.notebook.as_str()));
                v.ed.dirty = true;
                let (page, mut ops) = line_at(v, 100.0);
                v.show_stroke_now(&page, key, &mut ops);
                v.write_recorded(ops, After::Stroke(key.into()), cx);
                assert!(v.ed.dirty, "the reload was skipped");
                assert_eq!((shown(v).len(), saved(v, key)), (1, 1), "drawn");
                v.undo(cx);
                assert_eq!((shown(v).len(), saved(v, key)), (0, 0), "undone");
                v.redo(cx);
                assert_eq!((shown(v).len(), saved(v, key)), (1, 1), "redone");
            });
        })
        .unwrap();
    }

    /// An empty document open in a view of its own, whose writes go through a proxy.
    struct Served {
        view: Entity<NotebooksView>,
        api: Arc<ApiClient>,
        faults: Faults,
        reader: ApiClient,
        rt: tokio::runtime::Runtime,
        project: String,
        nb: String,
        st: NotebookState,
        server: EmbeddedServer,
        _data: tempfile::TempDir,
    }

    impl Served {
        fn open(cx: &mut TestAppContext) -> Self {
            cx.executor().allow_parking();
            cx.update(gpui_kit::init);
            let data = tempfile::tempdir().unwrap();
            let server = EmbeddedServer::start(data.path(), Some(0)).unwrap();
            let reader = ApiClient::new(server.base_url.clone()).unwrap();
            let rt = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .unwrap();
            let mut st = NotebookState::for_documents(Default::default());
            let (project, nb) = rt.block_on(async {
                let project = reader.create_project("Docs", "private").await.unwrap().id;
                let ops = crate::notebooks_model::create_document_ops("Doc");
                reader.write_scene_ops(&project, ops).await.unwrap();
                st.apply_list(&reader.fetch_notes_scene(&project, None).await.unwrap());
                let nb = st.selection.notebook.clone().unwrap();
                load_pages(&reader, &project, &nb, &mut st).await;
                (project, nb)
            });
            let faults = Faults::before(&server.base_url);
            let api = Arc::new(ApiClient::new(faults.base_url.clone()).unwrap());
            let mut view = None;
            let window = cx.open_window(size(px(960.), px(640.)), |window, cx| {
                let v = cx.new(|cx| {
                    let open = st.selection.clone();
                    let api = Some(Arc::clone(&api));
                    NotebooksView::new_documents(api, project.clone(), open, None, window, cx)
                });
                view = Some(v.clone());
                Root::new(v, window, cx)
            });
            let view = view.expect("view built");
            until(cx, "no document", |cx| {
                cx.update_window(window.into(), |_, window, cx| window.render_frame(cx))
                    .unwrap();
                view.read_with(cx, |v, _| !v.state.pages.is_empty())
            });
            Self {
                view,
                api,
                faults,
                reader,
                rt,
                project,
                nb,
                st,
                server,
                _data: data,
            }
        }

        fn edit(
            &self,
            cx: &mut TestAppContext,
            f: impl FnOnce(&mut NotebooksView, &mut Context<NotebooksView>),
        ) {
            self.view.update(cx, f);
        }

        /// Types `text` and starts its save.
        fn save(&self, cx: &mut TestAppContext, text: &str) {
            self.edit(cx, |v, cx| {
                v.ed_type(text, false, cx);
                v.ed_flush(cx);
            });
        }

        /// Waits until the view knows of `n` failures in a row. No retry starts meanwhile.
        fn wait_for_failure(&self, cx: &mut TestAppContext, n: u32) {
            until(cx, "no failure", |cx| {
                self.view
                    .read_with(cx, |v, _| v.ed.failures == n && !v.ed.in_flight)
            });
        }

        /// Lets the retries run until everything is saved.
        fn wait_for_save(&self, cx: &mut TestAppContext) {
            until(cx, "not saved", |cx| {
                cx.executor()
                    .advance_clock(std::time::Duration::from_secs(1));
                self.view.read_with(cx, |v, _| !v.unsaved())
            });
        }

        fn wait_for_answers(&self, cx: &mut TestAppContext) {
            until(cx, "no answer", |_| self.api.writes_in_flight() == 0);
        }

        fn stored(&mut self) -> Vec<String> {
            let load = load_pages(&self.reader, &self.project, &self.nb, &mut self.st);
            self.rt.block_on(load);
            let blocks = self.st.pages[0].blocks.iter();
            blocks.map(|b| text_of(&b.spans)).collect()
        }

        /// The server and the screen hold these lines, under the same ids.
        fn check(&mut self, cx: &mut TestAppContext, lines: &[String]) {
            assert_eq!(self.stored(), lines);
            let ids = |p: &cboard_notes::notes::Page| {
                p.blocks.iter().map(|b| b.id.clone()).collect::<Vec<_>>()
            };
            let shown = self.view.read_with(cx, |v, _| ids(&v.state.pages[0]));
            assert_eq!(shown, ids(&self.st.pages[0]));
            assert!(self.faults.done());
            self.server.shutdown();
        }
    }

    fn until(
        cx: &mut TestAppContext,
        what: &str,
        mut done: impl FnMut(&mut TestAppContext) -> bool,
    ) {
        let started = std::time::Instant::now();
        loop {
            cx.run_until_parked();
            if done(cx) {
                return;
            }
            assert!(started.elapsed().as_secs() < 40, "{what}");
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
    }

    /// More lines than one write carries.
    fn many_lines() -> Vec<String> {
        (0..450).map(|i| format!("Line {i}")).collect()
    }

    #[gpui_kit::test]
    fn exit_sends_a_document_again_when_the_save_before_it_failed(cx: &mut TestAppContext) {
        let mut t = Served::open(cx);
        t.edit(cx, |v, cx| {
            v.ed_type("One", false, cx);
            // The server refuses a colour that is not a hex code.
            let span = &mut v.state.pages[0].blocks[0].spans[0];
            span.marks.insert("color".into(), serde_json::json!("red"));
            v.ed_flush(cx);
            v.state.pages[0].blocks[0].spans[0].marks.clear();
            v.ed_type(" more", false, cx);
            v.save_before_exit(cx);
        });
        t.wait_for_answers(cx);
        assert_eq!(t.stored(), ["One more"]);
        assert_eq!(t.api.failed_writes(), 1);
        t.server.shutdown();
    }

    #[gpui_kit::test]
    fn a_large_paste_whose_second_write_fails_is_stored_once(cx: &mut TestAppContext) {
        for fault in [Fault::Break, Fault::Refuse, Fault::LoseAnswer] {
            let mut t = Served::open(cx);
            t.faults.plan(&[Fault::Pass, fault]);
            t.save(cx, &many_lines().join("\n"));
            t.wait_for_failure(cx, 1);
            t.wait_for_save(cx);
            t.check(cx, &many_lines());
        }
    }

    #[gpui_kit::test]
    fn exit_stores_a_large_paste_once_when_its_second_write_fails(cx: &mut TestAppContext) {
        for fault in [Fault::Break, Fault::LoseAnswer] {
            let mut t = Served::open(cx);
            t.faults.plan(&[Fault::Pass, fault]);
            t.save(cx, &many_lines().join("\n"));
            t.edit(cx, |v, cx| {
                v.ed_type("!", false, cx);
                v.save_before_exit(cx);
            });
            t.wait_for_answers(cx);
            let mut lines = many_lines();
            lines.last_mut().unwrap().push('!');
            assert_eq!(t.stored(), lines);
            t.server.shutdown();
        }
    }

    #[gpui_kit::test]
    fn a_save_whose_answer_is_lost_is_stored_once(cx: &mut TestAppContext) {
        let mut t = Served::open(cx);
        t.faults.plan(&[Fault::LoseAnswer]);
        t.save(cx, "One\nTwo");
        t.wait_for_failure(cx, 1);
        assert_eq!(t.stored(), ["One", "Two"], "stored, though it looks failed");
        t.wait_for_save(cx);
        t.check(cx, &["One", "Two"].map(String::from));
    }

    #[gpui_kit::test]
    fn edits_between_a_failed_save_and_its_retry_are_stored_once(cx: &mut TestAppContext) {
        for fault in [Fault::LoseAnswer, Fault::Break] {
            let mut t = Served::open(cx);
            t.faults.plan(&[fault]);
            t.save(cx, "One\nTwo\nThree\nFour");
            t.wait_for_failure(cx, 1);
            t.edit(cx, |v, cx| {
                v.ed_type(" more\nFive", false, cx);
                // "One" goes, and "Two" moves to the end, as a cut and a paste do it.
                let blocks = &mut v.state.pages[0].blocks;
                blocks.remove(0);
                let mut moved = blocks.remove(0);
                moved.id = v.ed.ids.next();
                blocks.push(moved);
                v.ed_changed(cx);
            });
            t.wait_for_save(cx);
            t.check(cx, &["Three", "Four more", "Five", "Two"].map(String::from));
        }
    }

    #[gpui_kit::test]
    fn an_edit_undone_before_the_retry_is_taken_back_on_the_server(cx: &mut TestAppContext) {
        let mut t = Served::open(cx);
        t.save(cx, "One");
        t.wait_for_save(cx);
        t.faults.plan(&[Fault::LoseAnswer]);
        t.save(cx, "\nTwo");
        t.wait_for_failure(cx, 1);
        t.edit(cx, |v, cx| {
            v.state.pages[0].blocks.pop();
            v.ed_changed(cx);
        });
        t.wait_for_save(cx);
        t.check(cx, &["One".to_owned()]);
    }

    #[gpui_kit::test]
    fn an_edit_after_the_last_retry_does_not_store_the_text_twice(cx: &mut TestAppContext) {
        let mut t = Served::open(cx);
        t.faults
            .plan(&[Fault::LoseAnswer, Fault::Break, Fault::Break, Fault::Break]);
        t.save(cx, "One\nTwo");
        for n in 1..=4 {
            t.wait_for_failure(cx, n);
            if n < 4 {
                cx.executor()
                    .advance_clock(std::time::Duration::from_secs(2 << (n - 1)));
            }
        }
        cx.executor()
            .advance_clock(std::time::Duration::from_secs(60));
        t.wait_for_failure(cx, 4);
        assert_eq!(t.api.failed_writes(), 4, "no more retries");
        t.edit(cx, |v, cx| {
            assert!(v.error.as_deref().unwrap().contains("kept here"));
            v.ed_type("\nThree", false, cx);
        });
        t.wait_for_save(cx);
        t.check(cx, &["One", "Two", "Three"].map(String::from));
    }

    async fn load_pages(api: &ApiClient, project: &str, nb: &str, st: &mut NotebookState) {
        let root = api.fetch_notes_scene(project, Some(nb)).await.unwrap();
        st.apply_pages(nb, &root);
    }

    #[test]
    fn notebook_round_trip_on_the_embedded_server() {
        let data = tempfile::tempdir().unwrap();
        let mut server = EmbeddedServer::start(data.path(), Some(0)).unwrap();
        let api = ApiClient::new(server.base_url.clone()).unwrap();
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        rt.block_on(async {
            let project = api.create_project("Notes", "private").await.unwrap().id;
            let created = |r: &crate::scene::SceneOpsReply, client: &str| {
                r.created
                    .iter()
                    .find(|c| c.client_id.as_deref() == Some(client))
                    .map(|c| c.node_id.clone())
                    .expect("created id")
            };
            let reply = api
                .write_scene_ops(&project, create_notebook_ops("Round trip"))
                .await
                .unwrap();
            let nb = created(&reply, "nb");

            let mut st = NotebookState::default();
            st.apply_list(&api.fetch_notes_scene(&project, None).await.unwrap());
            assert_eq!(st.selection.notebook.as_deref(), Some(nb.as_str()));
            assert_eq!(st.list[0].title, "Round trip");
            load_pages(&api, &project, &nb, &mut st).await;
            assert_eq!(st.pages.len(), 1);

            let reply = api
                .write_scene_ops(
                    &project,
                    new_text_box_ops(&st.pages[0].clone(), (48.0, 48.0), None),
                )
                .await
                .unwrap();
            let block = created(&reply, "b");
            load_pages(&api, &project, &nb, &mut st).await;
            assert_eq!(text_of(&st.block(&block).unwrap().spans), "");

            // Typing, then deleting a multibyte character mid-text: positions are scalars.
            for (from, to) in [("", "héllo wörld"), ("héllo wörld", "hllo wörld!")] {
                let b = st.block(&block).unwrap().clone();
                assert_eq!(text_of(&b.spans), from);
                let ops = edit_block_ops(&b, to).unwrap();
                api.write_scene_ops(&project, ops).await.unwrap();
                load_pages(&api, &project, &nb, &mut st).await;
                assert_eq!(text_of(&st.block(&block).unwrap().spans), to);
            }

            api.write_scene_ops(&project, add_page_ops(&nb))
                .await
                .unwrap();
            load_pages(&api, &project, &nb, &mut st).await;
            assert_eq!(st.pages.len(), 2);

            let ops = rename_ops(&nb, "Round trip", "Renamed").unwrap();
            api.write_scene_ops(&project, ops).await.unwrap();
            st.apply_list(&api.fetch_notes_scene(&project, None).await.unwrap());
            assert_eq!(st.list[0].title, "Renamed");

            api.write_scene_ops(&project, delete_ops(&nb))
                .await
                .unwrap();
            st.apply_list(&api.fetch_notes_scene(&project, None).await.unwrap());
            assert!(st.list.is_empty());
        });
        drop(api);
        server.shutdown();
    }

    /// Writes `groups` as one request, each an undo step, and reads the document back.
    async fn write_steps_to(
        api: &ApiClient,
        project: &str,
        nb: &str,
        st: &mut NotebookState,
        history: &mut cboard_core::undo::UndoHistory,
        groups: Vec<Value>,
    ) {
        let scene = st.scene.clone().unwrap();
        let steps = crate::notebooks_model::capture_steps(history, &scene, &groups);
        assert_eq!(steps.len(), groups.len(), "every group is captured");
        let flat: Vec<Value> = groups
            .into_iter()
            .flat_map(|g| g.as_array().cloned().unwrap_or_default())
            .collect();
        let reply = api
            .write_scene_ops(project, Value::Array(flat))
            .await
            .unwrap();
        crate::notebooks_model::record_steps(
            history,
            steps,
            &crate::scene::created_nodes_from_reply(&reply),
        );
        load_pages(api, project, nb, st).await;
    }

    /// One undo or redo, as the view does it: replay the inverse, then read back.
    async fn replay_to(
        api: &ApiClient,
        project: &str,
        nb: &str,
        st: &mut NotebookState,
        history: &mut cboard_core::undo::UndoHistory,
        undo: bool,
    ) {
        let scene = st.scene.clone().unwrap();
        let snapshot = SceneView(&scene);
        let replay = if undo {
            history.undo(&snapshot)
        } else {
            history.redo(&snapshot)
        }
        .unwrap()
        .expect("a step to replay");
        let reply = api
            .write_scene_ops(project, serde_json::to_value(&replay.ops).unwrap())
            .await
            .unwrap();
        history.resolve(&replay, &crate::scene::created_nodes_from_reply(&reply));
        load_pages(api, project, nb, st).await;
    }

    fn doc_texts_of(st: &NotebookState) -> Vec<String> {
        st.pages[0]
            .blocks
            .iter()
            .map(|b| text_of(&b.spans))
            .collect()
    }

    #[test]
    fn typed_words_and_enter_undo_one_step_at_a_time_on_the_embedded_server() {
        use crate::notebooks_model::{create_document_ops, typing_steps};
        use cboard_core::undo::UndoHistory;
        let data = tempfile::tempdir().unwrap();
        let mut server = EmbeddedServer::start(data.path(), Some(0)).unwrap();
        let api = ApiClient::new(server.base_url.clone()).unwrap();
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        rt.block_on(async {
            let project = api.create_project("Undo", "private").await.unwrap().id;
            let reply = api
                .write_scene_ops(&project, create_document_ops("Doc"))
                .await
                .unwrap();
            let nb = reply
                .created
                .iter()
                .find(|c| c.client_id.as_deref() == Some("nb"))
                .map(|c| c.node_id.clone())
                .unwrap();
            let mut st = NotebookState::for_documents(Default::default());
            st.apply_list(&api.fetch_notes_scene(&project, None).await.unwrap());
            load_pages(&api, &project, &nb, &mut st).await;
            let page = st.pages[0].id.clone();
            api.write_scene_ops(
                &project,
                cboard_notes::notes::add_block_ops(&page, Some(0), None),
            )
            .await
            .unwrap();
            load_pages(&api, &project, &nb, &mut st).await;
            let first = st.pages[0].blocks[0].clone();
            let mut history = UndoHistory::new();

            // A line typed and Enter: one write, a step per word and one for the split.
            let line = "Brand new line";
            let mut groups: Vec<Value> = typing_steps(&first, line)
                .into_iter()
                .map(Value::Array)
                .collect();
            assert_eq!(groups.len(), 3, "a step per word");
            let mut typed = first.clone();
            typed.spans = crate::doc_text::spans_after_text(&first.spans, line);
            groups.push(Value::Array(
                cboard_notes::notes::split_ops(&page, &typed, line.chars().count())
                    .iter()
                    .filter_map(|op| serde_json::to_value(op).ok())
                    .collect(),
            ));
            write_steps_to(&api, &project, &nb, &mut st, &mut history, groups).await;
            assert_eq!(doc_texts_of(&st), [line, ""]);

            // Each Ctrl+Z takes back one step: the new line, then a word at a time.
            for expect in [
                vec!["Brand new line"],
                vec!["Brand new "],
                vec!["Brand "],
                vec![""],
            ] {
                replay_to(&api, &project, &nb, &mut st, &mut history, true).await;
                assert_eq!(doc_texts_of(&st), expect);
            }
            replay_to(&api, &project, &nb, &mut st, &mut history, false).await;
            assert_eq!(doc_texts_of(&st), ["Brand "]);

            // The whole document deleted but its first block, then one undo: every block is back.
            let more = ["Second", "Third"];
            for i in 0..more.len() {
                api.write_scene_ops(
                    &project,
                    cboard_notes::notes::add_block_ops(&page, Some(i + 1), None),
                )
                .await
                .unwrap();
            }
            load_pages(&api, &project, &nb, &mut st).await;
            for (i, t) in more.iter().enumerate() {
                let ops = crate::notebooks_model::doc_edit_ops(&st.pages[0].blocks[i + 1], t);
                api.write_scene_ops(&project, Value::Array(ops))
                    .await
                    .unwrap();
            }
            load_pages(&api, &project, &nb, &mut st).await;
            assert_eq!(doc_texts_of(&st), ["Brand ", "Second", "Third"]);
            let mut ops: Vec<Value> = Vec::new();
            for b in &st.pages[0].blocks[1..] {
                ops.extend(delete_ops(&b.id).as_array().cloned().unwrap_or_default());
            }
            ops.extend(crate::notebooks_model::doc_edit_ops(
                &st.pages[0].blocks[0],
                "",
            ));
            write_steps_to(
                &api,
                &project,
                &nb,
                &mut st,
                &mut history,
                vec![Value::Array(ops)],
            )
            .await;
            assert_eq!(doc_texts_of(&st), [""]);
            replay_to(&api, &project, &nb, &mut st, &mut history, true).await;
            assert_eq!(doc_texts_of(&st), ["Brand ", "Second", "Third"]);
            replay_to(&api, &project, &nb, &mut st, &mut history, false).await;
            assert_eq!(doc_texts_of(&st), [""]);
        });
        drop(api);
        server.shutdown();
    }

    #[test]
    fn document_lists_marks_cites_and_margin_ink_persist_through_the_embedded_server() {
        use crate::{
            doc_text::{mark_ops, Mark},
            notebooks_model::{
                create_document_ops, finish_anchored_stroke_ops, set_block_type_ops,
                toggle_task_ops, DocBlock,
            },
        };
        use cboard_notes::notes::has_mark;
        let data = tempfile::tempdir().unwrap();
        let mut server = EmbeddedServer::start(data.path(), Some(0)).unwrap();
        let api = ApiClient::new(server.base_url.clone()).unwrap();
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        rt.block_on(async {
            let project = api.create_project("Docs", "private").await.unwrap().id;
            let reply = api
                .write_scene_ops(&project, create_document_ops("Doc"))
                .await
                .unwrap();
            let nb = reply
                .created
                .iter()
                .find(|c| c.client_id.as_deref() == Some("nb"))
                .map(|c| c.node_id.clone())
                .unwrap();
            let mut st = NotebookState::for_documents(Default::default());
            st.apply_list(&api.fetch_notes_scene(&project, None).await.unwrap());
            load_pages(&api, &project, &nb, &mut st).await;
            let page = st.pages[0].id.clone();
            let reply = api
                .write_scene_ops(
                    &project,
                    cboard_notes::notes::add_block_ops(&page, Some(0), None),
                )
                .await
                .unwrap();
            let block = reply
                .created
                .iter()
                .find(|c| c.client_id.as_deref() == Some("b"))
                .map(|c| c.node_id.clone())
                .unwrap();
            load_pages(&api, &project, &nb, &mut st).await;
            let cite = "Plan [[cite:notebook:3@1]] done";
            let ops = edit_block_ops(st.block(&block).unwrap(), cite).unwrap();
            api.write_scene_ops(&project, ops).await.unwrap();
            load_pages(&api, &project, &nb, &mut st).await;
            assert_eq!(text_of(&st.block(&block).unwrap().spans), cite);

            // List styles and the tick: stored beside meta.block "list", cleared when leaving.
            for (to, expect_checked) in [(DocBlock::Numbered, false), (DocBlock::Task, false)] {
                let ops = set_block_type_ops(st.block(&block).unwrap(), to).unwrap();
                api.write_scene_ops(&project, ops).await.unwrap();
                load_pages(&api, &project, &nb, &mut st).await;
                let b = st.block(&block).unwrap();
                assert_eq!(DocBlock::of(b), to);
                assert_eq!(b.checked, expect_checked);
            }
            api.write_scene_ops(&project, toggle_task_ops(st.block(&block).unwrap()))
                .await
                .unwrap();
            load_pages(&api, &project, &nb, &mut st).await;
            assert!(st.block(&block).unwrap().checked, "ticked");
            let ops = set_block_type_ops(st.block(&block).unwrap(), DocBlock::List).unwrap();
            api.write_scene_ops(&project, ops).await.unwrap();
            load_pages(&api, &project, &nb, &mut st).await;
            let b = st.block(&block).unwrap();
            assert_eq!(DocBlock::of(b), DocBlock::List);
            assert!(!b.checked, "leaving Task clears the tick");

            // Marks over the first word and a link over the last, with the text unchanged.
            let ops = mark_ops(st.block(&block).unwrap(), cite, 0..4, Mark::Bold, None).unwrap();
            api.write_scene_ops(&project, Value::Array(ops))
                .await
                .unwrap();
            let end = cite.len();
            let ops = mark_ops(
                st.block(&block).unwrap(),
                cite,
                end - 4..end,
                Mark::Link,
                Some("https://example.org/x"),
            )
            .unwrap();
            api.write_scene_ops(&project, Value::Array(ops))
                .await
                .unwrap();
            load_pages(&api, &project, &nb, &mut st).await;
            let b = st.block(&block).unwrap();
            assert_eq!(text_of(&b.spans), cite);
            let n = cite.chars().count();
            assert!(has_mark(&b.spans, 0, 4, "bold"), "{:?}", b.spans);
            assert!(has_mark(&b.spans, n - 4, n, "link"), "{:?}", b.spans);
            assert!(!has_mark(&b.spans, 5, 10, "bold"));

            // Typing inside the bold word keeps it bold, as the editor writes it.
            let typed = "Plaxn [[cite:notebook:3@1]] done";
            let ops = edit_block_ops(st.block(&block).unwrap(), typed).unwrap();
            api.write_scene_ops(&project, ops).await.unwrap();
            load_pages(&api, &project, &nb, &mut st).await;
            let b = st.block(&block).unwrap();
            assert_eq!(text_of(&b.spans), typed);
            assert!(has_mark(&b.spans, 0, 5, "bold"), "{:?}", b.spans);

            // Margin ink hangs on its block: the offset from the block's top-left is stored.
            let samples: Vec<cboard_canvas::ink::Sample> = (0..6)
                .map(|i| cboard_canvas::ink::Sample::new(40.0 + f64::from(i) * 10.0, 120.0, 0.5))
                .collect();
            let ops = finish_anchored_stroke_ops(
                &st.pages[0],
                &samples,
                false,
                "#2563eb",
                4.0,
                Some((block.as_str(), (68.0, 100.0))),
            )
            .unwrap();
            api.write_scene_ops(&project, ops).await.unwrap();
            load_pages(&api, &project, &nb, &mut st).await;
            let stroke = &st.pages[0].strokes[0];
            let (anchor, ax, ay) = stroke.anchor.clone().expect("anchored");
            assert_eq!(anchor, block);
            assert!(
                (ax - (stroke.x - 68.0)).abs() < 0.01 && (ay - (stroke.y - 100.0)).abs() < 0.01
            );
            // It follows the block when the block moves down the sheet.
            let moved = stroke.origin(Some(cboard_canvas::Point::new(68.0, 300.0)));
            assert!((moved.y - (stroke.y + 200.0)).abs() < 0.01);
        });
        drop(api);
        server.shutdown();
    }

    #[test]
    fn colour_look_and_divider_persist_through_the_embedded_server() {
        use crate::{
            doc_text::{clear_marks_ops, set_mark_value_ops},
            notebooks_model::{
                align_ops, create_document_ops, divider_ops, font_ops, indent_ops,
                make_divider_ops, size_ops,
            },
        };
        use cboard_notes::notes::{has_mark, Align, DocFont};
        let data = tempfile::tempdir().unwrap();
        let mut server = EmbeddedServer::start(data.path(), Some(0)).unwrap();
        let api = ApiClient::new(server.base_url.clone()).unwrap();
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        rt.block_on(async {
            let project = api.create_project("Docs", "private").await.unwrap().id;
            let reply = api
                .write_scene_ops(&project, create_document_ops("Doc"))
                .await
                .unwrap();
            let nb = reply
                .created
                .iter()
                .find(|c| c.client_id.as_deref() == Some("nb"))
                .map(|c| c.node_id.clone())
                .unwrap();
            let mut st = NotebookState::for_documents(Default::default());
            st.apply_list(&api.fetch_notes_scene(&project, None).await.unwrap());
            load_pages(&api, &project, &nb, &mut st).await;
            let page = st.pages[0].id.clone();
            let reply = api
                .write_scene_ops(
                    &project,
                    cboard_notes::notes::add_block_ops(&page, Some(0), None),
                )
                .await
                .unwrap();
            let block = reply
                .created
                .iter()
                .find(|c| c.client_id.as_deref() == Some("b"))
                .map(|c| c.node_id.clone())
                .unwrap();
            load_pages(&api, &project, &nb, &mut st).await;
            let text = "Hello brave world";
            let ops = edit_block_ops(st.block(&block).unwrap(), text).unwrap();
            api.write_scene_ops(&project, ops).await.unwrap();
            load_pages(&api, &project, &nb, &mut st).await;

            // Colour and highlight marks, then Clear formatting, against the real validator.
            for (key, value) in [("color", "#dc2626"), ("highlight", "#fef08a")] {
                let ops =
                    set_mark_value_ops(st.block(&block).unwrap(), text, 6..11, key, Some(value))
                        .unwrap();
                api.write_scene_ops(&project, Value::Array(ops))
                    .await
                    .unwrap();
            }
            load_pages(&api, &project, &nb, &mut st).await;
            let b = st.block(&block).unwrap();
            assert!(has_mark(&b.spans, 6, 11, "color") && has_mark(&b.spans, 6, 11, "highlight"));
            assert!(!has_mark(&b.spans, 0, 5, "color"));
            let ops = clear_marks_ops(st.block(&block).unwrap(), text, 0..text.len());
            api.write_scene_ops(&project, Value::Array(ops))
                .await
                .unwrap();
            load_pages(&api, &project, &nb, &mut st).await;
            assert!(!has_mark(&st.block(&block).unwrap().spans, 6, 11, "color"));
            // The server refuses a colour that is not a hex code.
            let bad = serde_json::json!([{"op": "mark", "node": block, "start": 0, "end": 3,
                "key": "color", "value": "red"}]);
            assert!(api.write_scene_ops(&project, bad).await.is_err());

            // Alignment, indent, font and size are block meta, read back as the block's look.
            for ops in [
                align_ops(st.block(&block).unwrap(), Align::Justify),
                indent_ops(st.block(&block).unwrap(), 2),
                font_ops(st.block(&block).unwrap(), DocFont::Serif),
                size_ops(st.block(&block).unwrap(), Some(24)),
            ] {
                api.write_scene_ops(&project, ops.unwrap()).await.unwrap();
            }
            load_pages(&api, &project, &nb, &mut st).await;
            let look = st.block(&block).unwrap().look;
            assert_eq!(
                (look.align, look.indent, look.font, look.size),
                (Align::Justify, 2, DocFont::Serif, Some(24))
            );
            // Back to the defaults removes the keys, so an old reader sees a plain block.
            api.write_scene_ops(
                &project,
                align_ops(st.block(&block).unwrap(), Align::Left).unwrap(),
            )
            .await
            .unwrap();
            load_pages(&api, &project, &nb, &mut st).await;
            assert_eq!(st.block(&block).unwrap().look.align, Align::Left);

            // A divider is a paragraph with meta.divider, with a paragraph after it.
            let at = st.pages[0].blocks.len();
            let reply = api
                .write_scene_ops(&project, divider_ops(&page, at))
                .await
                .unwrap();
            assert!(reply
                .created
                .iter()
                .any(|c| c.client_id.as_deref() == Some("b")));
            load_pages(&api, &project, &nb, &mut st).await;
            let blocks = st.pages[0].blocks.clone();
            assert!(blocks[at].look.divider && !blocks[at + 1].look.divider);
            // A typed "---" turns the open block itself into one.
            let ops = make_divider_ops(&blocks[at + 1]);
            api.write_scene_ops(&project, Value::Array(ops))
                .await
                .unwrap();
            load_pages(&api, &project, &nb, &mut st).await;
            assert!(st.pages[0].blocks[at + 1].look.divider);
        });
        drop(api);
        server.shutdown();
    }

    #[test]
    fn ink_templates_and_box_moves_persist_through_the_embedded_server() {
        use crate::notebooks_model::{
            erase_ops, finish_stroke_ops, move_block_ops, new_text_box_ops, set_template_ops,
        };
        let data = tempfile::tempdir().unwrap();
        let mut server = EmbeddedServer::start(data.path(), Some(0)).unwrap();
        let api = ApiClient::new(server.base_url.clone()).unwrap();
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        rt.block_on(async {
            let project = api.create_project("Ink", "private").await.unwrap().id;
            let reply = api
                .write_scene_ops(&project, create_notebook_ops("Ink"))
                .await
                .unwrap();
            let nb = reply
                .created
                .iter()
                .find(|c| c.client_id.as_deref() == Some("nb"))
                .map(|c| c.node_id.clone())
                .unwrap();
            let mut st = NotebookState::default();
            st.apply_list(&api.fetch_notes_scene(&project, None).await.unwrap());
            load_pages(&api, &project, &nb, &mut st).await;

            // Two strokes: the first makes the ink layer, the second reuses it.
            let line = |y: f64| -> Vec<cboard_canvas::ink::Sample> {
                (0..8)
                    .map(|i| cboard_canvas::ink::Sample::new(20.0 + f64::from(i) * 20.0, y, 0.5))
                    .collect()
            };
            for (y, hl) in [(100.0, false), (200.0, true)] {
                let page = st.pages[0].clone();
                let ops =
                    finish_stroke_ops(&page, &line(y), hl, "#2563eb", if hl { 24.0 } else { 4.0 })
                        .unwrap();
                api.write_scene_ops(&project, ops).await.unwrap();
                load_pages(&api, &project, &nb, &mut st).await;
            }
            let page = &st.pages[0];
            assert_eq!(page.layers.len(), 1);
            assert_eq!(page.strokes.len(), 2);
            assert!(!page.strokes[0].highlighter && page.strokes[1].highlighter);

            // Eraser: the stroke under a point is deleted on the server.
            let hit = crate::notebooks_model::erase_at(
                page,
                &Default::default(),
                &[(60.0, 100.0)],
                ERASER_TOL,
            );
            assert_eq!(hit, [page.strokes[0].id.clone()]);
            for batch in erase_ops(&hit) {
                api.write_scene_ops(&project, batch).await.unwrap();
            }
            load_pages(&api, &project, &nb, &mut st).await;
            assert_eq!(st.pages[0].strokes.len(), 1);
            assert!(st.pages[0].strokes[0].highlighter);

            // Template: every choice is accepted by the server, dotted included.
            for t in crate::notebooks_model::TEMPLATES {
                if let Some(ops) = set_template_ops(&st.pages[0], t) {
                    api.write_scene_ops(&project, ops).await.unwrap();
                }
                load_pages(&api, &project, &nb, &mut st).await;
                assert_eq!(st.pages[0].template, t);
            }

            // A text box with its text and colour in one create, then moved.
            let mut ops = new_text_box_ops(&st.pages[0], (100.0, 120.0), Some("#dc2626"));
            ops[0]["text"] = serde_json::json!("Boxed");
            let reply = api.write_scene_ops(&project, ops).await.unwrap();
            let b = reply
                .created
                .iter()
                .find(|c| c.client_id.as_deref() == Some("b"))
                .map(|c| c.node_id.clone())
                .unwrap();
            load_pages(&api, &project, &nb, &mut st).await;
            assert_eq!(text_of(&st.block(&b).unwrap().spans), "Boxed");
            assert_eq!(st.block_colors.get(&b).map(String::as_str), Some("#dc2626"));
            let ops = move_block_ops(&st.pages[0], st.block(&b).unwrap(), 300.0, 400.5).unwrap();
            api.write_scene_ops(&project, ops).await.unwrap();
            load_pages(&api, &project, &nb, &mut st).await;
            let moved = st.block(&b).unwrap();
            assert_eq!((moved.x, moved.y), (Some(300.0), Some(400.5)));
        });
        drop(api);
        server.shutdown();
    }

    #[gpui_kit::test]
    fn a_read_only_project_disables_every_mutating_control(cx: &mut TestAppContext) {
        let (window, view) = mount(cx, None);
        cx.update_window(window.into(), |_, window, cx| {
            window.render_frame(cx);
            window.click("nb-empty-create", cx);
            window.render_frame(cx);
            view.update(cx, |v, cx| v.set_editable(false, cx));
            window.render_frame(cx);
            // Looking is allowed, drawing and editing are not: the pen request is ignored.
            assert_eq!(view.read(cx).tool(), crate::notebooks_model::Tool::Select);
            view.update(cx, |v, cx| {
                v.set_tool(crate::notebooks_model::Tool::Pen, cx)
            });
            assert_eq!(view.read(cx).tool(), crate::notebooks_model::Tool::Select);
            let page = view.read(cx).state().selection.page.clone().unwrap();
            assert!(window.try_find(format!("nb-ink-{page}")).is_none());
            assert!(window.try_find(format!("nb-text-layer-{page}")).is_none());
            // Disabled buttons do nothing when clicked.
            window.click("nb-tool-eraser", cx);
            window.click("nb-template-grid", cx);
            window.click("nb-ribbon-add-page", cx);
            window.click("nb-undo", cx);
            window.render_frame(cx);
            let v = view.read(cx);
            assert_eq!(v.tool(), crate::notebooks_model::Tool::Select);
            assert_eq!(v.state().pages.len(), 1);
            assert_eq!(
                v.state().selected_page().unwrap().template,
                cboard_core::scene::PageTemplate::Ruled
            );
            assert!(!v.can_undo());
            // Select stays usable.
            window.click("nb-tool-select", cx);
            window.click("nb-zoom-in", cx);
            assert!((view.read(cx).zoom() - 1.0).abs() < 1e-4);
        })
        .unwrap();
    }

    fn text_box_block(v: &NotebooksView) -> Block {
        v.state().pages[0]
            .blocks
            .last()
            .cloned()
            .expect("a text box")
    }

    fn commit(v: &mut NotebooksView, value: &str, cx: &mut Context<NotebooksView>) {
        v.ink_picker_event(&ColorPickerEvent::Commit(value.to_owned()), cx);
    }

    #[gpui_kit::test]
    fn custom_ink_and_text_size_are_saved_one_undo_step_each(cx: &mut TestAppContext) {
        let (window, view) = mount(cx, None);
        cx.update_window(window.into(), |_, window, cx| {
            window.render_frame(cx);
            window.click("nb-empty-create", cx);
            window.render_frame(cx);
            view.update(cx, |v, cx| v.set_tool(Tool::Text, cx));
            view.update(cx, |v, cx| {
                // Chosen before the box exists: the create carries both.
                v.open_ink_picker(window, cx);
                commit(v, "#123456", cx);
                v.close_ink_picker(window, cx);
                v.step_text_size(1, cx);
                v.step_text_size(1, cx);
                let page = v.state().pages[0].clone();
                v.save_draft(
                    Draft {
                        page: page.id,
                        at: (40.0, 40.0),
                    },
                    "hi",
                    cx,
                );
                let b = text_box_block(v);
                assert_eq!(b.look.size, Some(14));
                assert_eq!(v.state().block_colors[&b.id], "#123456");

                // An open box: a preview writes nothing, a commit and a step are one undo each.
                v.editing = Some(b.id.clone());
                v.open_ink_picker(window, cx);
                v.ink_picker_event(&ColorPickerEvent::Preview("#ff00ff".into()), cx);
                assert_eq!(v.state().block_colors[&b.id], "#123456");
                commit(v, "none", cx);
                assert_eq!(v.state().block_colors[&b.id], "#123456");
                commit(v, "#abcdef", cx);
                assert_eq!(v.state().block_colors[&b.id], "#abcdef");
                v.close_ink_picker(window, cx);
                v.step_text_size(-1, cx);
                v.step_text_size(-1, cx);
                assert_eq!(
                    text_box_block(v).look.size,
                    None,
                    "back to the box's own size"
                );
                v.editing = None;
                v.undo(cx);
                assert_eq!(text_box_block(v).look.size, Some(13));
                v.undo(cx);
                v.undo(cx);
                assert_eq!(text_box_block(v).look.size, Some(14));
                assert_eq!(v.state().block_colors[&b.id], "#123456");

                // A swatch leaves the custom colour.
                v.pick_color(2, cx);
                assert_eq!(v.ink_color(), INK_COLORS[2]);
            });
        })
        .unwrap();
    }

    #[gpui_kit::test]
    fn ink_picker_and_text_size_change_nothing_when_read_only(cx: &mut TestAppContext) {
        let (window, view) = mount(cx, None);
        cx.update_window(window.into(), |_, window, cx| {
            window.render_frame(cx);
            window.click("nb-empty-create", cx);
            window.render_frame(cx);
            view.update(cx, |v, cx| {
                v.set_tool(Tool::Text, cx);
                let page = v.state().pages[0].clone();
                v.save_draft(
                    Draft {
                        page: page.id,
                        at: (40.0, 40.0),
                    },
                    "hi",
                    cx,
                );
                v.editing = Some(text_box_block(v).id);
                v.open_ink_picker(window, cx);
                v.set_editable(false, cx);
                assert!(v.ink_picker.is_none());
                commit(v, "#abcdef", cx);
                v.open_ink_picker(window, cx);
                assert!(v.ink_picker.is_none());
                v.step_text_size(1, cx);
                assert_eq!(text_box_block(v).look.size, None);
                assert!(v.state().block_colors.is_empty());
                assert_eq!(v.ink_color(), INK_COLORS[0]);
            });
            window.render_frame(cx);
            window.click("nb-color-custom", cx);
            window.click("nb-size-up", cx);
            assert!(view.read(cx).ink_picker.is_none());
            assert_eq!(view.read(cx).text_pt, None);
        })
        .unwrap();
    }

    #[gpui_kit::test]
    fn the_ribbon_opens_the_picker_and_steps_the_text_size(cx: &mut TestAppContext) {
        let (window, view) = mount(cx, None);
        cx.update_window(window.into(), |_, window, cx| {
            window.render_frame(cx);
            window.click("nb-empty-create", cx);
            window.render_frame(cx);
            view.update(cx, |v, cx| v.set_tool(Tool::Text, cx));
            window.render_frame(cx);
            window.click("nb-size-up", cx);
            assert_eq!(view.read(cx).text_pt, Some(13));
            window.click("nb-color-custom", cx);
            window.render_frame(cx);
            assert!(view.read(cx).ink_picker.is_some());
            assert!(window.try_find("color-picker-eyedropper").is_none());
        })
        .unwrap();
    }

    #[gpui_kit::test]
    fn dragging_in_the_ink_picker_recolors_the_open_box_once(cx: &mut TestAppContext) {
        let (window, view) = mount(cx, None);
        cx.update_window(window.into(), |_, window, cx| {
            window.render_frame(cx);
            window.click("nb-empty-create", cx);
            window.render_frame(cx);
            view.update(cx, |v, cx| {
                v.set_tool(Tool::Text, cx);
                let page = v.state().pages[0].id.clone();
                v.save_draft(
                    Draft {
                        page,
                        at: (40.0, 40.0),
                    },
                    "hi",
                    cx,
                );
            });
            window.render_frame(cx);
            let id = text_box_block(view.read(cx)).id;
            window.click(format!("nb-block-{id}"), cx);
            window.render_frame(cx);
            assert_eq!(view.read(cx).editing.as_ref(), Some(&id));

            // The picker takes the focus; the box stays open.
            window.click("nb-color-custom", cx);
            window.render_frame(cx);
            let square = window.find("color-picker-sv").bounds();
            let from = square.center();
            // Let go outside the picker, over the page.
            window.drag(from, from - point(px(300.0), px(0.0)), cx);
            window.render_frame(cx);
            let v = view.read(cx);
            assert!(v.ink_picker.is_some(), "a drag does not close the picker");
            assert_eq!(v.editing.as_ref(), Some(&id));
            let picked = v.ink_custom.clone().expect("a colour");
            assert_eq!(v.state().block_colors.get(&id), Some(&picked));

            // A press outside only closes the picker, and the drag was one undo step.
            let outside = square.origin - point(px(200.0), px(0.0));
            window.drag(outside, outside, cx);
            window.render_frame(cx);
            assert!(view.read(cx).ink_picker.is_none());
            assert_eq!(view.read(cx).editing.as_ref(), Some(&id));
            view.update(cx, |v, cx| {
                v.editing = None;
                v.undo(cx);
                assert!(v.state().block_colors.is_empty());
                assert_eq!(text_box_block(v).id, id);
            });
        })
        .unwrap();
    }

    /// A saved text box at (40, 40) of a new notebook's page, and that page.
    fn saved_box(
        cx: &mut TestAppContext,
        window: gpui_kit::WindowHandle<Root>,
        view: &Entity<NotebooksView>,
    ) -> (String, String) {
        cx.update_window(window.into(), |_, window, cx| {
            window.render_frame(cx);
            window.click("nb-empty-create", cx);
            window.render_frame(cx);
            let ids = view.update(cx, |v, cx| {
                v.set_tool(Tool::Text, cx);
                let page = v.state().pages[0].id.clone();
                let at = (40.0, 40.0);
                let draft = Draft {
                    page: page.clone(),
                    at,
                };
                v.save_draft(draft, "hi", cx);
                (page, text_box_block(v).id)
            });
            window.render_frame(cx);
            ids
        })
        .unwrap()
    }

    #[gpui_kit::test]
    fn a_click_just_under_large_text_opens_its_box(cx: &mut TestAppContext) {
        let (window, view) = mount(cx, None);
        let (_, id) = saved_box(cx, window, &view);
        cx.update_window(window.into(), |_, window, cx| {
            view.update(cx, |v, cx| {
                v.editing = Some(id.clone());
                v.step_text_size(60, cx);
                assert_eq!(text_box_block(v).look.size, Some(72));
                v.editing = None;
                cx.notify();
            });
            window.render_frame(cx);
            let bounds = window.find(format!("nb-block-{id}")).bounds();
            let under = bounds.bottom_left() + point(px(20.0), px(8.0));
            window.drag(under, under, cx);
            window.render_frame(cx);
            let v = view.read(cx);
            assert!(v.draft.is_none(), "no second box on top of the first");
            assert_eq!(v.editing.as_ref(), Some(&id));
        })
        .unwrap();
    }

    #[gpui_kit::test]
    fn changing_a_colour_back_before_the_server_answers_is_still_sent(cx: &mut TestAppContext) {
        let (window, view) = mount(cx, None);
        let (_, id) = saved_box(cx, window, &view);
        view.update(cx, |v, cx| {
            v.editing = Some(id.clone());
            commit(v, "#111111", cx);
            v.held_writes = Some(Default::default());
            commit(v, "#222222", cx);
            assert_eq!(v.state().block_colors[&id], "#222222", "shown at once");
            commit(v, "#111111", cx);
            assert_eq!(v.state().block_colors[&id], "#111111");
            assert_eq!(v.held_writes.as_ref().map(|w| w.len()), Some(2));
            v.pick_color(2, cx);
            assert_eq!(v.state().block_colors[&id], INK_COLORS[2]);
        });
    }

    /// #423: a refresh lists the notebooks without reading the whole project.
    #[gpui_kit::test]
    fn a_refresh_reads_the_list_and_only_the_open_notebook(cx: &mut TestAppContext) {
        cx.executor().allow_parking();
        cx.update(gpui_kit::init);
        let data = tempfile::tempdir().unwrap();
        let mut server = EmbeddedServer::start_without_background(data.path(), Some(0)).unwrap();
        let setup = ApiClient::new(server.base_url.clone()).unwrap();
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let project = rt.block_on(async {
            let project = setup.create_project("List", "private").await.unwrap().id;
            for title in ["One", "Two"] {
                let ops = create_notebook_ops(title);
                setup.write_scene_ops(&project, ops).await.unwrap();
            }
            project
        });
        let faults = Faults::before(&server.base_url);
        let api = Arc::new(ApiClient::new(faults.base_url.clone()).unwrap());
        let mut view = None;
        let window = cx.open_window(size(px(960.), px(640.)), |window, cx| {
            let v = cx.new(|cx| {
                let open = NotebookSelection::default();
                NotebooksView::new(Some(api), project.clone(), open, None, window, cx)
            });
            view = Some(v.clone());
            Root::new(v, window, cx)
        });
        let view = view.expect("view built");
        let settled = |cx: &mut TestAppContext| {
            cx.update_window(window.into(), |_, window, cx| window.render_frame(cx))
                .unwrap();
            view.read_with(cx, |v, _| {
                v.list_task.is_none() && v.pages_task.is_none() && !v.state.pages.is_empty()
            })
        };
        until(cx, "no notebook", settled);
        view.update(cx, |v, cx| v.refresh(cx));
        until(cx, "no second read", settled);

        let (titles, open) = view.read_with(cx, |v, _| {
            let titles: Vec<String> = v.state.list.iter().map(|n| n.title.clone()).collect();
            (titles, v.state.selection.notebook.clone().unwrap())
        });
        assert_eq!(titles, ["One", "Two"]);
        let reads: Vec<String> = faults
            .requests()
            .into_iter()
            .filter(|r| r.starts_with("GET ") && r.contains("/scene"))
            .collect();
        let list = format!("GET /v1/projects/{project}/scene/notebooks HTTP/1.1");
        let pages = format!(
            "GET /v1/projects/{project}/scene?root={} HTTP/1.1",
            crate::api::percent_encode_component(&open)
        );
        // Before each list, the number it is not older than.
        let number = format!("GET /v1/projects/{project}/scene/pages HTTP/1.1");
        assert_eq!(
            reads,
            [&number, &list, &pages, &number, &list, &pages].map(String::clone)
        );
        server.shutdown();
    }
    /// A link to a notebook that was deleted, or made after the list was read.
    #[gpui_kit::test]
    fn opening_a_notebook_that_is_not_listed_reads_the_list_again(cx: &mut TestAppContext) {
        cx.executor().allow_parking();
        cx.update(gpui_kit::init);
        let data = tempfile::tempdir().unwrap();
        let mut server = EmbeddedServer::start(data.path(), Some(0)).unwrap();
        let api = Arc::new(ApiClient::new(server.base_url.clone()).unwrap());
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let make = |project: &str, title: &str| {
            let ops = create_notebook_ops(title);
            rt.block_on(api.write_scene_ops(project, ops)).unwrap();
        };
        let project = rt
            .block_on(api.create_project("List", "private"))
            .unwrap()
            .id;
        make(&project, "One");
        // Its own client: a connection belongs to the runtime that opened it.
        let shown = Arc::new(ApiClient::new(server.base_url.clone()).unwrap());
        let mut view = None;
        let window = cx.open_window(size(px(960.), px(640.)), |window, cx| {
            let v = cx.new(|cx| {
                let open = NotebookSelection::default();
                NotebooksView::new(Some(shown), project.clone(), open, None, window, cx)
            });
            view = Some(v.clone());
            Root::new(v, window, cx)
        });
        let view = view.expect("view built");
        let settled = |cx: &mut TestAppContext| {
            cx.update_window(window.into(), |_, window, cx| window.render_frame(cx))
                .unwrap();
            view.read_with(cx, |v, _| {
                v.list_task.is_none() && v.pages_task.is_none() && !v.state.pages.is_empty()
            })
        };
        let title = |cx: &TestAppContext| {
            view.read_with(cx, |v, _| {
                v.state.selected_notebook().map(|n| n.title.clone())
            })
        };
        until(cx, "no notebook", settled);
        make(&project, "Two");
        let list = rt.block_on(api.fetch_notebook_list(&project)).unwrap();
        let two = list.nodes.iter().find(|n| n.title == "Two").unwrap();
        view.update(cx, |v, cx| v.open_at(&two.id, None, None, cx));
        until(cx, "the new one did not open", settled);
        assert_eq!(title(cx).as_deref(), Some("Two"));

        view.update(cx, |v, cx| v.open_at("999@9", None, None, cx));
        until(cx, "no notebook after a missing one", settled);
        assert_eq!(title(cx).as_deref(), Some("One"));
        let error = view.read_with(cx, |v, _| v.last_error());
        assert_eq!(error.as_deref(), Some("That notebook is no longer here."));
        server.shutdown();
    }
    #[gpui_kit::test]
    fn a_place_waits_for_the_save_before_it_and_is_dropped_when_that_fails(
        cx: &mut TestAppContext,
    ) {
        let mut t = Served::open(cx);
        let ops = crate::notebooks_model::create_document_ops("Other");
        t.rt.block_on(t.reader.write_scene_ops(&t.project, ops))
            .unwrap();
        t.edit(cx, |v, cx| v.refresh(cx));
        until(cx, "the other one is not listed", |cx| {
            t.view.read_with(cx, |v, _| v.state.list.len() == 2)
        });
        let other = t.view.read_with(cx, |v, _| {
            let list = &v.state.list;
            list.iter().find(|n| n.id != t.nb).unwrap().id.clone()
        });
        t.faults.plan(&[Fault::Refuse]);
        t.save(cx, "One");
        t.edit(cx, |v, cx| {
            v.open_at(&other, None, Some("7@7".into()), cx);
            assert!(v.ed.switch_to.is_some() && v.reveal.is_some());
            assert_eq!(v.block_to_reveal(), None, "its document is not open yet");
        });
        t.wait_for_failure(cx, 1);
        t.view.read_with(cx, |v, _| assert!(v.reveal.is_none()));
        t.wait_for_save(cx);
        assert_eq!(t.stored(), ["One"]);
        t.server.shutdown();
    }
}
