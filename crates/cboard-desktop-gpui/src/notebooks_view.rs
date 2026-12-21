//! The Notebooks surface (M3b): a left rail of notebooks and their pages, a tool ribbon, and the
//! open notebook's pages drawn at their saved size in one continuous scroll, each with its ruling,
//! ink and text boxes. Strokes, erasures, templates, text and box positions are all written as
//! scene ops through [ApiClient]; the list, page and block rules are cboard_web::notes (see
//! [crate::notebooks_model]), so both clients read one scene the same way.

use crate::context_menu::{self, PendingPress};
use crate::{
    api::{AbortOnDrop, ApiClient},
    doc_text::{
        self, active_marks, clear_marks_ops, fallback_label, line_col_utf16, mark_ops,
        normalize_link, parse_target, picker_items, render_spans, set_mark_value_ops,
        uniform_mark_value, CiteTarget, ColorMark, Mark, PickerItem, PickerKind, Rendered,
    },
    doc_tools::{self, Hit},
    notebooks_model::{
        active_page, add_page_ops, align_ops, apply_local_ordered, clear_look_ops, content_height,
        create_notebook_ops, delete_ops, divider_ops, edit_block_ops, empty_scene, erase_at,
        erase_ops, finish_anchored_stroke_ops, font_ops, indent_ops, local_stroke, look_after,
        make_divider_ops, move_block_ops, near_view, new_text_box_ops, nib, number_label,
        page_layout, parse_ops, recolor_ops, rename_ops, scroll_target, set_template_ops, size_ops,
        sweep, DocBlock, LoadState, NotebookSelection, NotebookState, SceneView, Tool,
        HIGHLIGHT_ALPHA, INK_COLORS, INK_WIDTHS, POINTER_PRESSURE, TEMPLATES,
        {
            crisp_fit, dot_diameter_dev, fit_zoom, lasso_select, move_strokes_ops, selection_box,
            shift_strokes, step_zoom_crisp, stroke_at, template_lines_dev, text_box_top,
            zoom_anchored_offset, MIN_DOT_DEV,
        },
    },
    theme::{hex, palette, AppThemeMode, Palette},
};
use cboard_canvas::ink::{smooth, width_at, Sample, SMOOTH_STEPS};
use cboard_core::{
    scene::PageTemplate,
    undo::{Pending, UndoHistory},
};
use cboard_web::{
    model::SceneResponse,
    notes::{
        nearest_block, text_of, Align, Block, DocFont, Eraser, Page, Stroke, BOX_W, NEAR_BLOCK_PX,
        SIZE_RANGE,
    },
};
use gpui_kit::{
    actions, anchored,
    assets::IconName as AssetIcon,
    canvas,
    component::{
        input::{
            Backspace, IndentInline, InlineToken, Input, InputContent, InputEvent, InputState,
            MoveDown, MoveUp, OutdentInline, Position, Redo as InputRedo, Replace as InputReplace,
            Search as InputSearch, SelectAll as InputSelectAll, Textarea, TextareaState,
            Undo as InputUndo,
        },
        theme::Theme,
        Icon, Sizable as _,
    },
    deferred, div, fill, point,
    prelude::FluentBuilder as _,
    px, size, Action as _, AnyElement, AppContext as _, Bounds, ClickEvent, Context, Entity,
    EventEmitter, FocusHandle, FontStyle, FontWeight, HighlightStyle, Hsla,
    InteractiveElement as _, IntoElement, KeyDownEvent, KeyUpEvent, MouseButton, MouseDownEvent,
    MouseMoveEvent, MouseUpEvent, ParentElement as _, PathBuilder, PinchEvent, Pixels, Point,
    Render, ScrollEvent, ScrollHandle, StatefulInteractiveElement as _, StrikethroughStyle,
    Styled as _, StyledText, Task, TestSupportExt as _, UnderlineStyle, Window,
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
        DocSelectAll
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

/// Line height of a page-local text box, as /next's: one ruled line.
const TEXT_LINE: f64 = 32.0;

/// What to do once a write has been accepted and its created ids are known.
#[derive(Clone, PartialEq, Eq)]
enum After {
    Nothing,
    OpenNotebook,
    ShowNewPage,
    /// A document block was added: edit it once the read shows it.
    EditNewBlock,
    /// Strokes the eraser sent for deletion; they show again if the write fails.
    Erase(Vec<String>),
}

/// The pointer gesture in progress, from press to release.
enum Gesture {
    Draw {
        page: String,
        samples: Vec<Sample>,
        highlighter: bool,
        color: &'static str,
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

/// A text box that is being typed but is not in the scene yet.
struct Draft {
    page: String,
    at: (f64, f64),
}

struct ScrollAnim {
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
    highlights: Vec<PaintStroke>,
    /// Over the text boxes.
    pens: Vec<PaintStroke>,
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

fn build_paint(page: &Page, hidden: &HashSet<String>) -> PagePaint {
    let mut paint = PagePaint {
        template: page.template,
        w: page.w,
        h: page.h,
        highlights: Vec::new(),
        pens: Vec::new(),
    };
    for s in page.strokes.iter().filter(|s| !hidden.contains(&s.id)) {
        let stroke = paint_stroke(s, (0.0, 0.0));
        if s.highlighter {
            paint.highlights.push(stroke);
        } else {
            paint.pens.push(stroke);
        }
    }
    paint
}

fn paint_signature(page: &Page, hidden: &HashSet<String>) -> u64 {
    let mut h = DefaultHasher::new();
    page.template.as_str().hash(&mut h);
    for s in page.strokes.iter().filter(|s| !hidden.contains(&s.id)) {
        s.id.hash(&mut h);
        // A moved stroke keeps its id: its place is part of what was painted.
        s.x.to_bits().hash(&mut h);
        s.y.to_bits().hash(&mut h);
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
    sidebar_open: bool,
    sidebar_width: f32,
    editable: bool,
    zoom: f32,
    /// Device pixels per logical pixel, noted at each render for the zoom buttons.
    scale: f32,
    error: Option<String>,
    tool: Tool,
    color_ix: usize,
    width_ix: usize,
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
    last_scroll_y: f32,
    paint_cache: HashMap<String, (u64, Arc<PagePaint>)>,
    /// The same, for the page strip's thumbnails (its own cache: no erased or dragged strokes).
    thumb_cache: HashMap<String, (u64, Arc<PagePaint>)>,
    /// Whether the page thumbnail strip is open (the « toggle collapses it).
    strip_open: bool,
    eraser: Eraser,
    stroke_seq: u64,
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
    /// A block just created in a document, to edit once the read shows it.
    pending_new_block: Option<String>,
    /// The document block the format bar acts on: the one last edited.
    doc_focus: Option<String>,
    /// The multi-line input a document block is edited in (it wraps like the page does).
    doc_input: Entity<TextareaState>,
    /// Where the caret goes when the next block opens for editing.
    pending_cursor: Option<Caret>,
    /// The address field of the Link mark, and the selection it will link.
    link_input: Entity<InputState>,
    link_entry: Option<std::ops::Range<usize>>,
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
    /// The layout of the styled copy drawn under the field of the block being edited (tests).
    doc_overlay: Rc<RefCell<Option<gpui_kit::TextLayout>>>,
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
    /// The header title is being renamed in place, in its own field.
    title_edit: bool,
    title_input: Entity<InputState>,
    pending_title_text: Option<String>,
    /// The field's text length before its last change, so a Markdown prefix converts only on the
    /// space just typed.
    field_prev_len: usize,
    /// Undos the field's own text engine took since the block opened: its Redo is the next one.
    /// Ctrl+A twice: the whole document is selected, not one block. It takes the keys until a
    /// click, Escape or an arrow ends it.
    doc_all: bool,
    /// With `doc_all`: the blocks a drag selected (where it began, where the pointer is), or
    /// every block when None.
    doc_range: Option<(String, String)>,
    /// The block a left press began in, while the button is down: a drag out of it selects blocks.
    doc_drag: Option<String>,
    field_undos: usize,
    /// When the field's own Undo or Redo last ran: the Change events right after it are the
    /// action's, not new typing.
    field_undo_at: Option<std::time::Instant>,
    emitted: NotebookSelection,
    select_last_page: bool,
    list_gen: u64,
    pages_gen: u64,
    list_task: Option<Task<()>>,
    pages_task: Option<Task<()>>,
    refresh_again: bool,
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
        }
    }
}

/// The `[[` picker over the block being edited: where it opened, the characters before the caret
/// (the picker replaces the two brackets), what is typed, and the highlighted row.
struct Picker {
    block: String,
    /// The caret, in scalars, right after the two brackets.
    caret: usize,
    at: Point<Pixels>,
    query: String,
    selected: usize,
}

/// The keys a document block takes over from the text engine.
#[derive(Clone, Copy, Debug)]
enum DocKey {
    Backspace,
    Up,
    Down,
}

/// Where the caret lands in a block that opens for editing.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Caret {
    Start,
    End,
    /// After this many characters.
    Chars(usize),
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
            InputEvent::PressEnter { shift: false, .. } | InputEvent::Blur => {
                view.commit_edit(cx);
            }
            _ => {}
        })
        .detach();
        // A document block edits in a wrapping field where Enter splits the block.
        let doc_input = cx.new(|cx| {
            TextareaState::new(window, cx)
                .auto_grow(1, 400)
                .submit_on_enter(true)
                // Typing is one undo step only until a pause: Ctrl+Z takes back the last few
                // words, not the whole line (a space also ends a step, see after_doc_change).
                .undo_group_interval(DOC_UNDO_PAUSE)
        });
        cx.subscribe(&doc_input, |view, _, ev: &InputEvent, cx| match ev {
            InputEvent::PressEnter { shift: false, .. } => view.split_block(cx),
            // Focus moving to the link address or the picker is not the end of the edit.
            InputEvent::Blur if !view.field_suspended() => view.commit_edit(cx),
            _ => {}
        })
        .detach();
        cx.subscribe(&doc_input, |view, _, ev: &InputEvent, cx| {
            if let InputEvent::Change = ev {
                view.after_doc_change(cx);
            }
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
            pending_new_block: None,
            doc_focus: None,
            api,
            project,
            local,
            local_seq: 0,
            sidebar_open: true,
            sidebar_width: 240.0,
            editable: true,
            // A document is one sheet at 100%: its ink coordinates are page pixels.
            zoom: if documents { 1.0 } else { 0.9 },
            scale: 1.0,
            error: None,
            tool: Tool::Pen,
            color_ix: 0,
            width_ix: 0,
            gesture: None,
            selection: None,
            focus: cx.focus_handle(),
            view_focus: cx.focus_handle(),
            space_down: false,
            page_bounds: Rc::default(),
            scroll: ScrollHandle::new(),
            scroll_anim: None,
            pending_scroll: None,
            last_scroll_y: 0.0,
            paint_cache: HashMap::new(),
            thumb_cache: HashMap::new(),
            strip_open: true,
            eraser: Eraser::default(),
            stroke_seq: 0,
            histories: HashMap::new(),
            writes_in_flight: 0,
            replaying: false,
            queued_replay: None,
            editing: None,
            draft: None,
            input,
            doc_input,
            pending_cursor: None,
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
            doc_overlay: Rc::default(),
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
            title_edit: false,
            title_input,
            pending_title_text: None,
            field_prev_len: 0,
            doc_all: false,
            doc_range: None,
            doc_drag: None,
            field_undos: 0,
            field_undo_at: None,
            pending_edit_text: None,
            renaming: None,
            rename_input,
            pending_rename_text: None,
            delete_armed: None,
            context_menu: None,
            press: None,
            suppress_click: false,
            select_last_page: false,
            list_gen: 0,
            pages_gen: 0,
            list_task: None,
            pages_task: None,
            refresh_again: false,
        };
        if view.local.is_some() {
            view.reapply_local();
            view.emitted = view.state.selection.clone();
        } else {
            view.refresh(cx);
        }
        view.pending_scroll = view.state.selection.page.clone().map(|p| (p, false));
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
        (self.color_ix, self.width_ix)
    }

    /// How far the page column is scrolled, in screen px.
    pub fn scroll_top(&self) -> f32 {
        self.scroll_y()
    }

    pub fn can_undo(&self) -> bool {
        self.history().is_some_and(UndoHistory::can_undo)
    }

    pub fn can_redo(&self) -> bool {
        self.history().is_some_and(UndoHistory::can_redo)
    }

    pub fn is_editing_block(&self) -> bool {
        self.editing.is_some()
    }

    /// The block being edited, if one is.
    pub fn editing_block(&self) -> Option<&str> {
        self.editing.as_deref().filter(|id| *id != DRAFT_ID)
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
                self.editing = None;
                self.draft = None;
                self.gesture = None;
                self.renaming = None;
                self.delete_armed = None;
            }
            cx.notify();
        }
    }

    pub fn set_tool(&mut self, tool: Tool, cx: &mut Context<Self>) {
        if tool.mutates() && !self.editable {
            return;
        }
        if self.tool != tool {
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
            self.state.apply_pages(&nb, local);
        }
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
        self.list_gen += 1;
        let gen = self.list_gen;
        let project = self.project.clone();
        let api_call = Arc::clone(&api);
        let Some(job) =
            api.spawn_future(async move { api_call.fetch_notes_scene(&project, None).await })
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
                        Ok(resp) => {
                            view.state.apply_list(&resp);
                            view.error = None;
                            view.emit_selection(cx);
                            view.fetch_pages(cx);
                        }
                        Err(e) => view.state.fail(e),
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
        let project = self.project.clone();
        let api_call = Arc::clone(&api);
        let nb = notebook.clone();
        let Some(job) =
            api.spawn_future(async move { api_call.fetch_notes_scene(&project, Some(&nb)).await })
        else {
            return;
        };
        let abort = AbortOnDrop(job.abort_handle());
        self.pages_task = Some(cx.spawn(async move |this, cx| {
            let _abort = abort;
            let result = job.await.unwrap_or_else(|e| Err(e.to_string()));
            let _ = this.update(cx, |view, cx| {
                if gen == view.pages_gen {
                    view.pages_task = None;
                    match result {
                        Ok(resp) => {
                            if view.state.apply_pages(&notebook, &resp) {
                                view.after_pages_applied();
                                view.emit_selection(cx);
                            }
                        }
                        Err(e) => view.error = Some(format!("Could not load pages: {e}")),
                    }
                    if let Some(undo) = view.queued_replay.take() {
                        view.replay(undo, cx);
                    }
                    cx.notify();
                }
            });
        }));
    }

    /// Follows up a write that created a page, once the read shows it.
    fn after_pages_applied(&mut self) {
        if std::mem::take(&mut self.select_last_page) {
            if let Some(id) = self.state.pages.last().map(|p| p.id.clone()) {
                self.state.select_page(&id);
                self.pending_scroll = Some((id, true));
            }
        }
        if let Some(id) = self.pending_new_block.clone() {
            if let Some(text) = self.state.block(&id).map(|b| text_of(&b.spans)) {
                self.pending_new_block = None;
                self.editing = Some(id.clone());
                self.pending_edit_text = Some(text);
                self.pending_cursor = Some(Caret::Start);
                self.doc_focus = Some(id);
            }
        }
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

    /// Several groups of ops in one request, each its own undo step: Ctrl+Z takes them back one
    /// at a time. A text edit and the split after it are two steps, so is each word typed.
    fn write_steps(&mut self, groups: Vec<Vec<Value>>, after: After, cx: &mut Context<Self>) {
        let groups: Vec<Value> = groups
            .into_iter()
            .filter(|g| !g.is_empty())
            .map(Value::Array)
            .collect();
        if groups.is_empty() {
            return;
        }
        self.write_groups(groups, after, true, cx);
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
            api.spawn_future(async move { api_call.write_scene_ops(&project, ops).await })
        else {
            return;
        };
        self.writes_in_flight += 1;
        // The write itself is not aborted when the view goes away: it only stops waiting for it.
        // Detached: a task dropped by the next write would lose this write's follow-up (the undo
        // record, the read-back), and the counter below would never come down.
        cx.spawn(async move |this, cx| {
            let result = job.await.unwrap_or_else(|e| Err(e.to_string()));
            let _ = this.update(cx, |view, cx| {
                view.writes_in_flight = view.writes_in_flight.saturating_sub(1);
                match result {
                    Ok(reply) => {
                        let created = |client: &str| {
                            reply
                                .created
                                .iter()
                                .find(|c| c.client_id.as_deref() == Some(client))
                                .map(|c| c.node_id.clone())
                        };
                        match &after {
                            After::OpenNotebook => {
                                if let Some(id) = created("nb") {
                                    view.state.open_created(id);
                                }
                            }
                            After::ShowNewPage => view.select_last_page = true,
                            After::EditNewBlock => {
                                view.pending_new_block = created("b").or_else(|| created("split"))
                            }
                            After::Nothing | After::Erase(_) => {}
                        }
                        view.record(pending, &crate::scene::created_nodes_from_reply(&reply));
                        view.emit_selection(cx);
                    }
                    Err(e) => {
                        if let After::Erase(ids) = &after {
                            view.eraser.forget(ids);
                        }
                        view.error = Some(format!("Could not save: {e}"));
                    }
                }
                // Read back either way: after a failure this replaces the optimistic edit.
                view.refresh(cx);
                cx.notify();
            });
        })
        .detach();
    }

    fn reapply_local_after(&mut self, after: After, created: impl Fn(&str) -> Option<String>) {
        match after {
            After::OpenNotebook => {
                if let Some(id) = created("nb") {
                    self.state.open_created(id);
                }
            }
            After::ShowNewPage => self.select_last_page = true,
            After::EditNewBlock => {
                self.pending_new_block = created("b").or_else(|| created("split"))
            }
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
            api.spawn_future(async move { api_call.write_scene_ops(&project, ops).await })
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
        let title = self.state.next_notebook_title();
        let ops = if self.documents {
            crate::notebooks_model::create_document_ops(&title)
        } else {
            create_notebook_ops(&title)
        };
        self.write(ops, After::OpenNotebook, cx);
    }

    pub fn select_notebook(&mut self, id: &str, cx: &mut Context<Self>) {
        self.doc_all = false;
        self.commit_edit(cx);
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
        self.doc_all = false;
        self.commit_edit(cx);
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

    pub fn pick_color(&mut self, ix: usize, cx: &mut Context<Self>) {
        self.color_ix = ix.min(INK_COLORS.len() - 1);
        // With a saved text box open, a swatch recolors it.
        if let Some(id) = self.editing.clone().filter(|id| id != DRAFT_ID) {
            if let Some(ops) = recolor_ops(&id, INK_COLORS[self.color_ix]) {
                self.write_recorded(ops, After::Nothing, cx);
            }
        }
        cx.notify();
    }

    pub fn pick_width(&mut self, ix: usize, cx: &mut Context<Self>) {
        self.width_ix = ix.min(INK_WIDTHS.len() - 1);
        cx.notify();
    }

    // ---- Text boxes -------------------------------------------------------------------------

    /// Opens a block with the caret after `caret` scalars (a click into the text).
    fn begin_edit_at(&mut self, id: &str, caret: Caret, cx: &mut Context<Self>) {
        if self.editing.as_deref() == Some(id) {
            return;
        }
        self.begin_edit(id, cx);
        if self.editing.as_deref() == Some(id) {
            self.pending_cursor = Some(caret);
        }
    }

    fn begin_edit(&mut self, id: &str, cx: &mut Context<Self>) {
        self.doc_all = false;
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
            self.doc_focus = Some(id.to_owned());
            self.pending_edit_text = Some(text);
            self.field_undos = 0;
            cx.notify();
        }
    }

    /// The text of the field being edited: the wrapping one in a document.
    fn edit_value(&self, cx: &gpui_kit::App) -> String {
        if self.documents {
            self.doc_input.read(cx).value().to_string()
        } else {
            self.input.read(cx).value().to_string()
        }
    }

    /// Enter in a document: the block is cut at the caret and the tail becomes a new paragraph
    /// (a heading continues as a paragraph), which opens for editing. Typed text is saved in the
    /// same write, so one undo step takes the whole split back.
    fn split_block(&mut self, cx: &mut Context<Self>) {
        let Some(id) = self.editing.clone().filter(|id| id != DRAFT_ID) else {
            return;
        };
        let text = self.edit_value(cx);
        // Enter on an empty list item ends the list: it becomes a paragraph instead of another item.
        if text.is_empty()
            && self
                .state
                .block(&id)
                .is_some_and(|b| crate::notebooks_model::DocBlock::of(b).is_list())
            && self.backspace_at_start(cx)
        {
            return;
        }
        // `---` and Enter is a horizontal rule.
        if doc_tools::is_divider_text(&text) {
            if let Some(block) = self
                .state
                .block(&id)
                .filter(|b| DocBlock::of(b) == DocBlock::Paragraph && !b.look.divider)
            {
                // The saved text is what the edit removes, whatever was typed since.
                let block = block.clone();
                self.make_divider(block, cx);
                return;
            }
        }
        let caret = self.doc_input.read(cx).cursor().min(text.len());
        let caret = (0..=caret)
            .rev()
            .find(|&i| text.is_char_boundary(i))
            .unwrap_or(0);
        let at = text[..caret].chars().count();
        let page = self
            .state
            .pages
            .iter()
            .find(|pg| pg.blocks.iter().any(|b| b.id == id))
            .map(|pg| pg.id.clone());
        let (Some(page), Some(mut block)) = (page, self.state.block(&id).cloned()) else {
            self.commit_edit(cx);
            return;
        };
        // The typing is steps of its own, a word each: Ctrl+Z in the new line takes the line back
        // and leaves what was typed, and the next ones take it back word by word.
        let mut steps = crate::notebooks_model::typing_steps(&block, &text);
        // The marks of the typed-over text stay, so a bold tail is still bold in the new block.
        block.spans = doc_text::spans_after_text(&block.spans, &text);
        steps.push(
            cboard_web::notes::split_ops(&page, &block, at)
                .iter()
                .filter_map(|op| serde_json::to_value(op).ok())
                .collect(),
        );
        self.state.set_doc_block_text(&id, &text[..caret]);
        self.editing = None;
        self.write_steps(steps, After::EditNewBlock, cx);
    }

    /// Backspace with the caret at the start of a document block. A heading, list item, quote or
    /// code block becomes a paragraph; a paragraph joins the block before it, with the caret at
    /// the join. False when there is nothing to do (the first block of a page).
    fn backspace_at_start(&mut self, cx: &mut Context<Self>) -> bool {
        use crate::notebooks_model::{doc_edit_ops, set_block_type_ops, DocBlock};
        let Some(id) = self.editing.clone().filter(|id| id != DRAFT_ID) else {
            return false;
        };
        let text = self.edit_value(cx);
        let Some(cur) = self.state.block(&id).cloned() else {
            return false;
        };
        let has_prev = self.state.doc_neighbours(&id).0.is_some();
        // An empty heading, list item, quote or code block goes back to a paragraph; so does a
        // non-empty one with nothing above it. Otherwise the block joins the one above.
        if DocBlock::of(&cur) != DocBlock::Paragraph && (text.is_empty() || !has_prev) {
            let mut ops = doc_edit_ops(&cur, &text);
            // An indented list item steps out one level first, as in Google Docs.
            if let Some(Value::Array(out)) = DocBlock::of(&cur)
                .is_list()
                .then(|| indent_ops(&cur, -1))
                .flatten()
            {
                let look = look_after(cur.look, &id, &out);
                self.state.set_block_look(&id, look);
                ops.extend(out);
            } else if let Some(Value::Array(more)) = set_block_type_ops(&cur, DocBlock::Paragraph) {
                ops.extend(more);
            }
            self.state.set_doc_block_text(&id, &text);
            self.pending_edit_text = Some(text);
            self.pending_cursor = Some(Caret::Start);
            self.write_recorded(Value::Array(ops), After::Nothing, cx);
            cx.notify();
            return true;
        }
        let Some(prev) = self.state.doc_neighbours(&id).0.cloned() else {
            return false;
        };
        // A rule above has no text to join: Backspace removes it.
        if prev.look.divider {
            self.delete_divider(&prev.id, cx);
            return true;
        }
        let prev_text = text_of(&prev.spans);
        let joined = format!("{prev_text}{text}");
        let mut cur = cur;
        cur.spans = doc_text::spans_after_text(&cur.spans, &text);
        let ops: Vec<Value> = cboard_web::notes::merge_ops(&prev, &cur)
            .iter()
            .filter_map(|op| serde_json::to_value(op).ok())
            .collect();
        self.state.set_doc_block_text(&prev.id, &joined);
        self.state.set_block_text(&id, "");
        self.editing = Some(prev.id.clone());
        self.doc_focus = Some(prev.id.clone());
        self.pending_edit_text = Some(joined);
        self.pending_cursor = Some(Caret::Chars(prev_text.chars().count()));
        self.write_recorded(Value::Array(ops), After::Nothing, cx);
        cx.notify();
        true
    }

    /// Up and Down at the first or last line of a block move the caret into the neighbouring one.
    fn move_block(&mut self, dir: i32, cx: &mut Context<Self>) -> bool {
        let Some(id) = self.editing.clone().filter(|id| id != DRAFT_ID) else {
            return false;
        };
        // The next block with text: a rule is stepped over.
        let target = self.state.pages.iter().find_map(|pg| {
            let i = pg.blocks.iter().position(|b| b.id == id)?;
            let mut rest: Box<dyn Iterator<Item = &cboard_web::notes::Block>> = if dir < 0 {
                Box::new(pg.blocks[..i].iter().rev())
            } else {
                Box::new(pg.blocks[i + 1..].iter())
            };
            rest.find(|b| !b.look.divider).map(|b| b.id.clone())
        });
        let Some(target) = target else {
            return false;
        };
        self.begin_edit(&target, cx);
        self.pending_cursor = Some(if dir < 0 { Caret::End } else { Caret::Start });
        true
    }

    /// Whether the caret is on the first and on the last visual line of the block being edited.
    fn caret_edges(&self, cx: &gpui_kit::App) -> (bool, bool) {
        let st = self.doc_input.read(cx);
        if let (Some((caret, line)), Some(text)) = (st.cursor_layout(), st.text_bounds()) {
            return (
                caret.top() - text.top() < line * 0.5,
                text.bottom() - caret.bottom() < line * 0.5,
            );
        }
        let value = st.value();
        let at = st.cursor().min(value.len());
        let (head, tail) = (value.get(..at).unwrap_or(""), value.get(at..).unwrap_or(""));
        (!head.contains('\n'), !tail.contains('\n'))
    }

    /// Actions the document field must not hand to the text engine: Backspace at the start joins or
    /// resets the block, Up and Down on the edge lines cross into the next block.
    fn doc_action(&mut self, key: DocKey, cx: &mut Context<Self>) {
        if !self.documents {
            return;
        }
        let (first, last) = self.caret_edges(cx);
        let handled = match key {
            DocKey::Backspace => {
                let st = self.doc_input.read(cx);
                st.cursor() == 0 && st.selected_range().is_empty() && self.backspace_at_start(cx)
            }
            DocKey::Up => first && self.move_block(-1, cx),
            DocKey::Down => last && self.move_block(1, cx),
        };
        if handled {
            cx.stop_propagation();
        }
    }

    /// A click in the blank space under a document: the last paragraph if it is empty, else a
    /// new one.
    fn append_block(&mut self, page: &str, cx: &mut Context<Self>) {
        if !self.editable {
            return;
        }
        let last = self
            .state
            .pages
            .iter()
            .find(|p| p.id == page)
            .and_then(|p| p.blocks.last().cloned());
        if let Some(last) = last.filter(|b| {
            crate::notebooks_model::DocBlock::of(b) == crate::notebooks_model::DocBlock::Paragraph
                && !b.look.divider
                && b.spans.iter().all(|s| s.text.is_empty())
        }) {
            if self.editing.as_deref() == Some(last.id.as_str()) {
                // Already the open block: the click took the focus away, so give it back.
                self.pending_edit_text = Some(self.edit_value(cx));
                self.pending_cursor = Some(Caret::End);
                cx.notify();
            } else {
                self.begin_edit(&last.id, cx);
            }
            return;
        }
        self.commit_edit(cx);
        let end = self
            .state
            .pages
            .iter()
            .find(|p| p.id == page)
            .map_or(0, |p| p.blocks.len());
        let ops = cboard_web::notes::add_block_ops(page, Some(end), None);
        self.write_recorded(ops, After::EditNewBlock, cx);
    }

    /// The format bar: turns the block last edited into `to`.
    fn set_doc_block(
        &mut self,
        to: crate::notebooks_model::DocBlock,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // The open block stays open over the same selection, and a selected range stays selected:
        // the type is one more change of look, written with the text typed so far.
        self.change_look(window, cx, move |b| {
            crate::notebooks_model::set_block_type_ops(b, to)
        });
        if self.editing_block().is_none() {
            // No field holds the focus: keys (Ctrl+Z, Ctrl+Y) go to the view.
            self.view_focus.focus(window, cx);
        }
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
        if self.pending_edit_text.is_some() {
            return; // the input is still being filled; a blur now is not a commit
        }
        let Some(id) = self.editing.take() else {
            return;
        };
        self.field_undos = 0;
        let text = self.edit_value(cx);
        if id == DRAFT_ID {
            if let Some(draft) = self.draft.take() {
                self.save_draft(draft, &text, cx);
            }
            cx.notify();
            return;
        }
        if self.documents {
            // A document keeps its emptied paragraphs: they are blank lines.
            let steps = self
                .state
                .block(&id)
                .map(|block| crate::notebooks_model::typing_steps(block, &text))
                .filter(|steps| !steps.is_empty());
            if let Some(steps) = steps {
                self.state.set_doc_block_text(&id, &text);
                self.write_steps(steps, After::Nothing, cx);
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
        let color = (self.color_ix != 0).then(|| INK_COLORS[self.color_ix]);
        let mut ops = new_text_box_ops(&page, draft.at, color);
        if let Some(op) = ops.as_array_mut().and_then(|l| l.first_mut()) {
            op["text"] = Value::String(text.to_owned());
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
        if self.pending_rename_text.is_some() {
            return;
        }
        let Some(id) = self.renaming.take() else {
            return;
        };
        let title = self.rename_input.read(cx).value().to_string();
        let current = self
            .state
            .list
            .iter()
            .find(|n| n.id == id)
            .map(|n| n.title.clone())
            .unwrap_or_default();
        if let Some(ops) = rename_ops(&id, &current, &title) {
            self.state.set_title(&id, &title);
            self.write(ops, After::Nothing, cx);
        }
        cx.notify();
    }

    /// The first press arms the button, the second deletes: a notebook or page is not recoverable.
    fn press_delete(&mut self, id: &str, cx: &mut Context<Self>) {
        if self.delete_armed.as_deref() == Some(id) {
            self.delete_armed = None;
            self.write(delete_ops(id), After::Nothing, cx);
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

    /// Closes the row menu; false when none was open (so Escape can go on to other work).
    pub fn close_context_menu(&mut self, cx: &mut Context<Self>) -> bool {
        let was_open = self.context_menu.take().is_some();
        if was_open {
            cx.notify();
        }
        was_open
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
        if !self.editable || !tool.inks() {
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
            let (color, width) = nib(tool, self.color_ix, self.width_ix);
            self.gesture = Some(Gesture::Draw {
                page: page.to_owned(),
                samples: vec![Sample::new(x, y, POINTER_PRESSURE)],
                highlighter: tool == Tool::Highlighter,
                color,
                width,
            });
        }
        cx.notify();
    }

    /// Hides the strokes at pts at once; they are deleted on the server when the pointer lifts.
    fn erase_points(&mut self, page: &str, pts: &[(f64, f64)]) {
        let ids = self
            .page(page)
            .map(|p| {
                if self.documents {
                    erase_at(&self.anchored_page(p), &self.eraser.erased, pts)
                } else {
                    erase_at(p, &self.eraser.erased, pts)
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

    /// A click on paper in Text mode: next to a text box it puts the caret in that box (as on
    /// /next), anywhere else it starts a new one under the pointer.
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
                        TEXT_LINE,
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
                    let pts = sweep(*last, to, 4.0);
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
                        color,
                        width,
                        anchor.as_ref().map(|(id, tl)| (id.as_str(), *tl)),
                    )
                });
                if let Some(ops) = ops {
                    self.show_stroke_now(&page, &ops);
                    self.write_recorded(ops, After::Nothing, cx);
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

    /// Shows a stroke from its create ops until the read that holds the saved one arrives.
    fn show_stroke_now(&mut self, page: &str, ops: &Value) {
        let Some(meta) = ops.as_array().and_then(|l| l.last()).map(|op| &op["meta"]) else {
            return;
        };
        self.stroke_seq += 1;
        let id = format!("pending-{}", self.stroke_seq);
        if let Some(stroke) = local_stroke(&id, meta) {
            if let Some(p) = self.state.pages.iter_mut().find(|p| p.id == page) {
                p.strokes.push(stroke);
            }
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
        if let Some(a) = &self.scroll_anim {
            let t = (a.start.elapsed().as_secs_f32() * 1000.0 / SCROLL_MS).min(1.0);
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
                        from,
                        to,
                        start: Instant::now(),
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

/// The paint list of page, rebuilt only when its strokes, template or erased set changed.
fn paint_of(
    cache: &mut HashMap<String, (u64, Arc<PagePaint>)>,
    hidden: &HashSet<String>,
    page: &Page,
) -> Arc<PagePaint> {
    let sig = paint_signature(page, hidden);
    if let Some((s, paint)) = cache.get(&page.id) {
        if *s == sig {
            return Arc::clone(paint);
        }
    }
    let paint = Arc::new(build_paint(page, hidden));
    cache.insert(page.id.clone(), (sig, Arc::clone(&paint)));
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
    // Paper stays light in both themes so saved dark ink reads; dark mode only takes the glare off.
    if mode.is_dark() {
        Paper {
            sheet: hex(0xe9e6de),
            rule: hex(0xb9c3d3),
            dot: hex(0x9aa3b2),
        }
    } else {
        Paper {
            sheet: hex(0xfffdf6),
            rule: hex(0xd3dbe8),
            dot: hex(0xb4bccb),
        }
    }
}

fn paint_strokes(bounds: Bounds<Pixels>, window: &mut Window, strokes: &[PaintStroke], zoom: f32) {
    let at = |x: f32, y: f32| bounds.origin + point(px(x * zoom), px(y * zoom));
    for s in strokes {
        let Some(&(fx, fy)) = s.pts.first() else {
            continue;
        };
        let c = if s.highlighter {
            s.color.opacity(HIGHLIGHT_ALPHA)
        } else {
            s.color
        };
        let w = (s.width * zoom).max(1.0);
        if s.pts.len() == 1 {
            // A tap is a dot.
            let origin = at(fx, fy) - point(px(w / 2.0), px(w / 2.0));
            window.paint_quad(
                fill(Bounds::new(origin, size(px(w), px(w))), c)
                    .corner_radii(gpui_kit::Corners::all(px(w / 2.0))),
            );
            continue;
        }
        let mut b = PathBuilder::stroke(px(w));
        b.move_to(at(fx, fy));
        for &(x, y) in &s.pts[1..] {
            b.line_to(at(x, y));
        }
        if let Ok(path) = b.build() {
            window.paint_path(path, c);
        }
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
    paint_strokes(bounds, window, &paint.highlights, zoom);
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
        if let Some(text) = self.pending_edit_text.take() {
            let caret = self.pending_cursor.take().unwrap_or(Caret::End);
            if self.documents {
                // The block's `[[cite:…]]` tokens are atomic chips in the field.
                let content = self.doc_content(&text);
                self.field_prev_len = text.chars().count();
                self.field_undos = 0;
                self.doc_input.update(cx, |input, cx| {
                    input.set_value(content, window, cx);
                    let at = match caret {
                        Caret::Start => Some(0),
                        Caret::Chars(n) => Some(n),
                        Caret::End => Some(usize::MAX),
                    };
                    if let Some(n) = at {
                        let (line, col) = line_col_utf16(&text, n);
                        input.set_cursor_position(Position::new(line, col), window, cx);
                    }
                    input.focus(window, cx);
                });
            } else {
                self.input.update(cx, |input, cx| {
                    input.set_value(text, window, cx);
                    input.focus(window, cx);
                });
            }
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
        let sidebar = self.render_sidebar(p, cx);
        let strip = if self.documents {
            None
        } else {
            self.render_strip(p, mode, cx)
        };
        let main = self.render_main(p, mode, window, cx);
        let menu = self.render_menu(p, cx);
        let bar_menu = self.render_bar_menu(p, cx);
        div()
            .id("notebooks-surface")
            .test_support()
            .track_focus(&self.view_focus)
            .when(self.documents, |this| {
                this.key_context(DOCS_VIEW_CONTEXT)
                    // A click anywhere ends a selected document (the bar and its menus keep it), and
                    // a press on a block may become a drag across blocks.
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|view, ev: &MouseDownEvent, _, cx| {
                            view.clear_doc_all(cx);
                            view.doc_drag = view.block_under(ev.position);
                        }),
                    )
                    .on_mouse_move(cx.listener(|view, ev: &MouseMoveEvent, window, cx| {
                        view.drag_across_blocks(ev, window, cx)
                    }))
                    .on_mouse_up(
                        MouseButton::Left,
                        cx.listener(|view, _, _, _| view.doc_drag = None),
                    )
                    .on_mouse_up_out(
                        MouseButton::Left,
                        cx.listener(|view, _, _, _| view.doc_drag = None),
                    )
                    // Escape closes Find (or a popover) wherever the focus is in the view.
                    .on_key_down(cx.listener(|view, ev: &KeyDownEvent, window, cx| {
                        if view.doc_all && view.doc_all_key(ev, window, cx) {
                            cx.stop_propagation();
                            return;
                        }
                        if ev.keystroke.key != "escape" {
                            return;
                        }
                        if view.find_open {
                            view.close_find(window, cx);
                        } else if view.doc_menu.take().is_some() {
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
                        view.select_document(window, cx)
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
            .when(self.sidebar_open, |this| {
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
            .when_some(menu, |this, menu| this.child(menu))
            .when_some(bar_menu, |this, menu| this.child(menu))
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
                    .w(px(STRIP_COLLAPSED_W))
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
            .px(px(8.0))
            .pb(px(8.0))
            .flex()
            .flex_col()
            .items_center()
            .gap(px(10.0));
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
                            .border_color(if page_active { p.accent } else { p.border })
                            .overflow_hidden()
                            .cursor_pointer()
                            .on_click(cx.listener(move |view, _, _, cx| {
                                if !view.suppress_click {
                                    view.select_page(&open_page, cx);
                                }
                            }))
                            .child(
                                canvas(
                                    |_, _, _| {},
                                    move |bounds, _, window, _| {
                                        paint_paper(bounds, window, &paint, tz, look);
                                        paint_strokes(bounds, window, &paint.pens, tz);
                                    },
                                )
                                .size_full(),
                            ),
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
                            "Delete this page?",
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
            let chosen = self.color_ix == i;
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
        bar = bar.child(self.ribbon_separator(p));
        let widths_on = editable && tool.has_width();
        for (i, w) in INK_WIDTHS.iter().enumerate() {
            let chosen = self.width_ix == i;
            let mut b = self
                .ribbon_button(format!("nb-width-{i}"), p, chosen && widths_on, widths_on)
                .w(px(28.0))
                .px(px(0.0))
                .child(
                    div()
                        .size(px((*w as f32 * 1.1).max(3.0)))
                        .rounded_full()
                        .bg(if chosen && widths_on {
                            p.accent_text
                        } else {
                            p.text_2
                        }),
                );
            if widths_on {
                b = b.on_click(cx.listener(move |view, _, _, cx| view.pick_width(i, cx)));
            }
            bar = bar.child(b);
        }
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
        bar.into_any_element()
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
        let outline = cboard_web::notes::doc_outline(&self.state.pages);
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
        let marks_total = cboard_web::notes::doc_outline(&self.state.pages).total_marks();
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
                let active = self.color_ix == ix && self.tool != Tool::Eraser;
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
        // Blocks that are gone leave no place for ink to hang on.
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
        }
        *self.doc_overlay.borrow_mut() = None;
        // The blocks of a selected document, or of the range a drag selected.
        let selected: HashSet<String> = if self.doc_all {
            self.doc_all_blocks().into_iter().map(|b| b.id).collect()
        } else {
            HashSet::new()
        };
        // Find: the hits of every block, and the one in view.
        let hits = self.hits(cx);
        let cur_hit = self.find_cur.min(hits.len().saturating_sub(1));
        // What the sheet draws, for the word count.
        let mut drawn: Vec<String> = Vec::new();
        let serif = gpui_kit::SharedString::from(SERIF_FAMILY);
        for page in &self.state.pages {
            last_page = Some(page.id.clone());
            let markers: HashMap<String, ListMarker> = page
                .blocks
                .iter()
                .zip(list_markers(&page.blocks))
                .map(|(b, m)| (b.id.clone(), m))
                .collect();
            for b in &page.blocks {
                if b.look.divider {
                    column = column.child(self.render_divider(b, p, cx));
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
                let editing = self.editing.as_deref() == Some(b.id.as_str());
                // The block being edited shows what is in the field (marks kept), the rest what was saved.
                let live = editing.then(|| self.doc_input.read(cx).value().to_string());
                let id = b.id.clone();
                let color = if kind == DocBlock::Quote {
                    p.text_2
                } else {
                    p.text
                };
                let rendered = match &live {
                    Some(typed) => {
                        render_spans(&doc_text::spans_after_text(&b.spans, typed), &|t| {
                            self.cite_label(t)
                        })
                    }
                    None => render_spans(&b.spans, &|t| self.cite_label(t)),
                };
                let look = FieldLook {
                    size,
                    bold,
                    family: family.clone(),
                    align,
                    italic: kind == DocBlock::Quote,
                };
                drawn.push(rendered.text.clone());
                // Find's hits in this block, as ranges of the drawn text.
                let finds: Vec<(std::ops::Range<usize>, bool)> = hits
                    .iter()
                    .enumerate()
                    .filter(|(_, h)| h.block == b.id)
                    .map(|(i, h)| (h.shown.clone(), i == cur_hit))
                    .collect();
                let has_marks =
                    rendered.runs.iter().any(|(_, s)| !s.is_plain()) || !finds.is_empty();
                let has_chips = !rendered.chips.is_empty();
                // Marks show in place: the field's own text is clear and a styled copy of the
                // block is drawn under it. A chip is drawn by the field at its own width, so a
                // block with both keeps the styled copy beside the field instead.
                let in_place = editing && has_marks && !has_chips && !self.annotate;
                let rich = editing && has_marks && has_chips && !self.annotate;
                let body = if in_place {
                    // The field lays its text out in one weight, so bold is drawn by striking the
                    // bold runs twice a hair apart: every glyph keeps the width the field gave it.
                    let (base, strike) =
                        in_place_layers(&run_highlights(&rendered, p, &finds), color);
                    let bolded = !strike.is_empty();
                    let styled = StyledText::new(rendered.text.clone()).with_highlights(base);
                    *self.doc_overlay.borrow_mut() = Some(styled.layout().clone());
                    // The field's text sits at its inset; the field is pulled out by that much, so the
                    // copies start at the block's own edge, where the drawn text is.
                    let copy = |dx: f32, text: StyledText| {
                        div()
                            .absolute()
                            .text_align(align)
                            .top(px(0.0))
                            .left(px(dx))
                            // Both copies are as wide as the field's text, so they wrap alike.
                            .right(px(-dx))
                            // The strike copy draws only its bold runs: its gaps stay clear.
                            .text_color(if dx == 0.0 {
                                color
                            } else {
                                gpui_kit::hsla(0.0, 0.0, 0.0, 0.0)
                            })
                            .child(text)
                    };
                    div()
                        .id(format!("doc-inplace-{}", b.id))
                        .test_support()
                        .relative()
                        .w_full()
                        .child(copy(0.0, styled))
                        .when(bolded, |this| {
                            this.child(copy(
                                0.6,
                                StyledText::new(rendered.text.clone()).with_highlights(strike),
                            ))
                        })
                        .child(self.doc_field(gpui_kit::hsla(0.0, 0.0, 0.0, 0.0), look.clone(), cx))
                        .into_any_element()
                } else if editing {
                    let field = self.doc_field(color, look.clone(), cx);
                    if rich {
                        // The field cannot style a run, so a styled copy of the block is
                        // shown under it while it carries marks or chips.
                        div()
                            .w_full()
                            .flex()
                            .flex_col()
                            .child(field)
                            .child(
                                div()
                                    .id(format!("doc-preview-{}", b.id))
                                    .test_support()
                                    .w_full()
                                    .mt(px(4.0))
                                    .pt(px(4.0))
                                    .border_t_1()
                                    .border_color(p.border)
                                    .text_size(px(size * 0.85))
                                    .line_height(px(size * 1.3))
                                    .text_color(p.text_2)
                                    .child(
                                        StyledText::new(rendered.text.clone())
                                            .with_highlights(run_highlights(&rendered, p, &finds)),
                                    ),
                            )
                            .into_any_element()
                    } else {
                        field
                    }
                } else {
                    let styled = StyledText::new(rendered.text.clone())
                        .with_highlights(run_highlights(&rendered, p, &finds));
                    let layout = styled.layout().clone();
                    let (rendered, id) = (rendered.clone(), id.clone());
                    div()
                        .id(format!("doc-text-{}", b.id))
                        .test_support()
                        .w_full()
                        .min_h(px(size * 1.5))
                        .child(styled)
                        .when(!self.annotate, |this| {
                            this.when(self.editable, |this| this.cursor_text())
                                .on_click(cx.listener(move |view, ev: &ClickEvent, _, cx| {
                                    let at = match layout.index_for_position(ev.position()) {
                                        Ok(i) | Err(i) => i,
                                    };
                                    let m = ev.modifiers();
                                    if let Some(chip) = rendered.chip_at(at) {
                                        let target = chip.target.clone();
                                        view.open_target(&target, cx);
                                    } else if let (Some(href), true) =
                                        (rendered.href_at(at), m.control || m.platform)
                                    {
                                        cx.open_url(href);
                                    } else {
                                        let n = rendered.source_char_at(at);
                                        view.begin_edit_at(&id, Caret::Chars(n), cx);
                                    }
                                    cx.stop_propagation();
                                }))
                        })
                        .into_any_element()
                };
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
                        .text_align(align)
                        .when(bold, |this| this.font_weight(FontWeight::BOLD))
                        .when_some(family.clone(), |this, f| this.font_family(f))
                        .when(self.editable && !editing && !self.annotate, |this| {
                            this.cursor_text().on_click(
                                cx.listener(move |view, _, _, cx| view.begin_edit(&id, cx)),
                            )
                        })
                        .child(
                            // Where this block sits on the sheet, for margin ink to hang on.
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
                                        this.cursor_pointer().on_click(cx.listener(
                                            move |view, _, _, cx| {
                                                view.toggle_task(&toggle_id, cx);
                                                cx.stop_propagation();
                                            },
                                        ))
                                    })
                                    .child(if ticked { "\u{2713}" } else { "" }),
                            )
                        })
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .when(kind == DocBlock::Quote, |this| {
                                    this.border_l_2()
                                        .border_color(p.accent)
                                        .pl(px(14.0))
                                        .italic()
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
                                // Ctrl+A twice: the whole document is selected.
                                .when(selected.contains(&b.id), |this| {
                                    this.bg(p.accent_soft).rounded(px(3.0))
                                })
                                .child(body),
                        ),
                );
            }
        }
        if let (true, Some(page)) = (self.editable, last_page) {
            column = column.child(
                div()
                    .id("doc-append")
                    .test_support()
                    .w_full()
                    .flex_1()
                    .min_h(px(160.0))
                    .cursor_text()
                    .on_click(cx.listener(move |view, _, _, cx| view.append_block(&page, cx))),
            );
        }
        // The word count: the whole sheet, or the selection of the open block beside it.
        let (words, chars) = doc_tools::doc_stats(drawn.iter().map(String::as_str));
        let selected = self
            .editing_block()
            .filter(|_| self.pending_edit_text.is_none())
            .map(|_| {
                let (text, sel) = self.doc_selection(cx);
                doc_tools::doc_stats([text.get(sel).unwrap_or("")])
            });
        let stats = doc_tools::stats_label(words, chars, selected);
        let find = self
            .find_open
            .then(|| self.render_find_bar(p, hits.len(), cur_hit, cx));
        let scroller = div()
            .id("doc-scroll")
            .test_support()
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .track_scroll(&self.scroll)
            .bg(p.bg_app)
            .child(
                div().w_full().flex().justify_center().py(px(24.0)).child(
                    div()
                        .id("doc-sheet")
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
        id: &'static str,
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
                    .child(if self.title_edit {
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
                    }),
            )
            .when(show_ribbon && !self.documents, |this| {
                this.child(self.render_ribbon(p, cx))
            })
            .when(show_ribbon && self.documents, |this| {
                this.child(self.render_doc_bar(p, cx))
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
        paint: Option<Arc<PagePaint>>,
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
        let under = Arc::clone(&paint);
        let mut card = card.child(
            canvas(
                move |bounds, _, _| {
                    bounds_cell.borrow_mut().insert(page_id, bounds);
                },
                move |bounds, _, window, _| paint_paper(bounds, window, &under, zoom, look),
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
            let size_px = match (block.kind, block.level) {
                (cboard_core::scene::RichBlockKind::Heading, 1) => 24.0,
                (cboard_core::scene::RichBlockKind::Heading, 2) => 20.0,
                (cboard_core::scene::RichBlockKind::Heading, _) => 18.0,
                _ => 16.0,
            };
            let text_color = self
                .state
                .block_colors
                .get(&block.id)
                .map_or(ink, |c| color(c));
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
                    self.edit_field(text_color, cx)
                } else {
                    div().child(text).into_any_element()
                }),
            );
        }
        if let Some(d) = self.draft.as_ref().filter(|d| d.page == page.id) {
            let at = crate::notebooks_model::clamp_box(page, d.at.0, d.at.1);
            let text_color = color(INK_COLORS[self.color_ix]);
            card = card.child(
                self.text_box(
                    "nb-block-draft".to_owned(),
                    at,
                    BOX_W,
                    16.0,
                    false,
                    text_color,
                    true,
                    p,
                    cx,
                )
                .child(self.edit_field(text_color, cx)),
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
            }) if gp == &page.id => Some(PaintStroke {
                pts: smooth(samples, SMOOTH_STEPS)
                    .iter()
                    .map(|s| (s.x as f32, s.y as f32))
                    .collect(),
                width: if *highlighter {
                    *width as f32
                } else {
                    width_at(*width, POINTER_PRESSURE) as f32
                },
                color: color(c),
                highlighter: *highlighter,
            }),
            _ => None,
        };
        card = card.child(
            canvas(
                |_, _, _| (),
                move |bounds, _, window, _| {
                    paint_strokes(bounds, window, &paint.pens, zoom);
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
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |view, ev: &MouseDownEvent, _, cx| {
                            view.ink_down(&pid, ev.position, cx);
                            cx.stop_propagation();
                        }),
                    ),
            );
        }
        card.into_any_element()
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
            // /next: no frame at rest, a dashed outline only while the box is edited.
            .border_dashed()
            .border_color(if editing {
                p.accent.opacity(0.7)
            } else {
                clear()
            })
            .line_height(px(TEXT_LINE as f32 * zoom))
            .text_size(px(size_px * zoom))
            .text_color(text_color)
            .when(heading, |this| this.font_weight(FontWeight::BOLD))
    }

    /// The borderless input of the text box being edited. Enter or leaving it saves; Escape drops
    /// the change.
    /// The wrapping field a document block is edited in. Escape drops the change; Backspace at the
    /// start and Up/Down at the edge lines are taken before the text engine sees them.
    fn doc_field(&self, text_color: Hsla, look: FieldLook, cx: &mut Context<Self>) -> AnyElement {
        let me = cx.entity();
        // The text component pads its text by its size's inset, which would push the text of an
        // open block right and down of where it is drawn when it is shut. The field is pulled out
        // by that inset (the column it stands in stretches it back), so the text does not move.
        let field =
            div()
                .ml(px(-DOC_FIELD_INSET.0))
                // The field wraps its text 10 px short of its right edge; the extra width gives the
                // wrap back, so a line breaks where it does when the block is shut.
                .mr(px(-DOC_FIELD_INSET.0 - DOC_FIELD_WRAP_MARGIN))
                .my(px(-DOC_FIELD_INSET.1))
                .key_context(DOC_FIELD_CONTEXT)
                .on_action(cx.listener(|view, _: &ToggleBold, window, cx| {
                    view.toggle_mark(Mark::Bold, window, cx)
                }))
                .on_action(cx.listener(|view, _: &ToggleItalic, window, cx| {
                    view.toggle_mark(Mark::Italic, window, cx)
                }))
                .on_action(cx.listener(|view, _: &ToggleUnderline, window, cx| {
                    view.toggle_mark(Mark::Underline, window, cx)
                }))
                .on_action(cx.listener(|view, _: &ToggleStrike, window, cx| {
                    view.toggle_mark(Mark::Strike, window, cx)
                }))
                .on_action(cx.listener(|view, _: &ToggleCode, window, cx| {
                    view.toggle_mark(Mark::Code, window, cx)
                }))
                .on_action(cx.listener(|view, _: &ToggleLink, window, cx| {
                    view.toggle_mark(Mark::Link, window, cx)
                }))
                .on_key_down(cx.listener(|view, ev: &gpui_kit::KeyDownEvent, _, cx| {
                    if ev.keystroke.key == "escape" {
                        view.cancel_edit(cx);
                    }
                }))
                .capture_action(cx.listener(|view, _: &Backspace, _, cx| {
                    view.doc_action(DocKey::Backspace, cx);
                }))
                // The field's own bindings (undo, redo, find, replace, Tab) belong to the document.
                .capture_action(cx.listener(|view, _: &InputUndo, window, cx| {
                    view.field_undo_key(true, window, cx)
                }))
                .capture_action(cx.listener(|view, _: &InputRedo, window, cx| {
                    view.field_undo_key(false, window, cx)
                }))
                // Ctrl+A in a block that is all selected (or empty) selects the whole document.
                .capture_action(cx.listener(|view, _: &InputSelectAll, window, cx| {
                    let (text, sel) = view.doc_selection(cx);
                    if view.documents
                        && view.pending_edit_text.is_none()
                        && (text.is_empty() || (sel.start == 0 && sel.end == text.len()))
                    {
                        view.select_document(window, cx);
                        cx.stop_propagation();
                    }
                }))
                .capture_action(cx.listener(|view, _: &InputSearch, _, cx| {
                    view.open_find(false, cx);
                    cx.stop_propagation();
                }))
                .capture_action(cx.listener(|view, _: &InputReplace, _, cx| {
                    view.open_find(true, cx);
                    cx.stop_propagation();
                }))
                .capture_action(cx.listener(|view, _: &IndentInline, window, cx| {
                    view.indent_block(1, window, cx);
                    cx.stop_propagation();
                }))
                .capture_action(cx.listener(|view, _: &OutdentInline, window, cx| {
                    view.indent_block(-1, window, cx);
                    cx.stop_propagation();
                }))
                .capture_action(cx.listener(|view, _: &MoveUp, _, cx| {
                    view.doc_action(DocKey::Up, cx);
                }))
                .capture_action(cx.listener(|view, _: &MoveDown, _, cx| {
                    view.doc_action(DocKey::Down, cx);
                }))
                .child(
                    Textarea::new(&self.doc_input)
                        .appearance(false)
                        .bordered(false)
                        .text_color(text_color)
                        // The block's own type, so the field's text sits where the drawn text does.
                        .text_size(px(look.size))
                        .line_height(px(doc_line_height(look.size)))
                        .p_0()
                        .text_align(look.align)
                        .when(look.bold, |this| this.font_weight(FontWeight::BOLD))
                        .when(look.italic, |this| this.italic())
                        .when_some(look.family, |this, family| this.font_family(family))
                        .on_token_click(move |ev, _, app| {
                            let target = ev.token().id().to_string();
                            me.update(app, |view, cx| view.open_target(&target, cx));
                        }),
                );
        div()
            .w_full()
            .flex()
            .flex_col()
            .child(field)
            .into_any_element()
    }

    fn edit_field(&self, text_color: Hsla, cx: &mut Context<Self>) -> AnyElement {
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
                    .text_color(text_color),
            )
            .into_any_element()
    }
}

/// A list marker's box and the gap from it to the text: about 10 px from glyph to text.
const MARKER_BOX: f32 = 18.0;
const MARKER_GAP: f32 = 10.0;

/// The text component's right margin, taken off the width its text wraps at (gpui-base).
const DOC_FIELD_WRAP_MARGIN: f32 = 10.0;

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

type StyledRange = (std::ops::Range<usize>, HighlightStyle);

/// The two copies a block with marks is drawn from while it is edited: the base copy, in one
/// weight so each glyph is as wide as the field's, and the strike copy that draws only the bold
/// runs again a hair to the right (empty when nothing is bold). Gaps between styled ranges
/// inherit the copy's own colour, which is clear in the strike copy.
fn in_place_layers(all: &[StyledRange], ink: Hsla) -> (Vec<StyledRange>, Vec<StyledRange>) {
    let base = all
        .iter()
        .cloned()
        .map(|(r, mut s)| {
            s.font_weight = None;
            (r, s)
        })
        .collect();
    let strike = all
        .iter()
        .filter(|(_, s)| s.font_weight.is_some())
        .map(|(r, s)| {
            (
                r.clone(),
                HighlightStyle {
                    color: Some(s.color.unwrap_or(ink)),
                    ..Default::default()
                },
            )
        })
        .collect();
    (base, strike)
}

/// The type a block is drawn in, which its field is given too.
#[derive(Clone)]
struct FieldLook {
    size: f32,
    bold: bool,
    /// The font family the block is drawn in (mono for code and the Mono font), else the app's.
    family: Option<gpui_kit::SharedString>,
    align: gpui_kit::TextAlign,
    italic: bool,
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

/// The byte `at` clamped into `text` and onto a character boundary.
fn st_cursor_clamped(text: &str, at: usize) -> usize {
    let mut at = at.min(text.len());
    while !text.is_char_boundary(at) {
        at -= 1;
    }
    at
}

/// A pause this long in typing starts a new undo step in the open field.
const DOC_UNDO_PAUSE: std::time::Duration = std::time::Duration::from_millis(900);

/// How far a nesting level pushes a block in, in logical pixels.
const INDENT_PX: f32 = 28.0;

/// Where the field's text starts inside the field: the styled copy under it is drawn here.
const DOC_FIELD_INSET: (f32, f32) = (10.0, 8.0);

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
    fn doc_selection(&self, cx: &gpui_kit::App) -> (String, std::ops::Range<usize>) {
        let st = self.doc_input.read(cx);
        (st.value().to_string(), st.selected_range())
    }

    /// Whether the field's focus is meant to leave for the link address or the picker: its blur
    /// then does not end the edit.
    fn field_suspended(&self) -> bool {
        self.link_entry.is_some() || self.picker.is_some()
    }

    /// The marks the selection of the block being edited carries (for the format bar).
    pub fn active_doc_marks(&self, cx: &gpui_kit::App) -> Vec<Mark> {
        let Some(block) = self.editing_block().and_then(|id| self.state.block(id)) else {
            return Vec::new();
        };
        let (text, sel) = self.doc_selection(cx);
        let spans = doc_text::spans_after_text(&block.spans, &text);
        active_marks(&spans, &text, sel)
    }

    /// Ctrl+B, Ctrl+I, Ctrl+U, Ctrl+E, Ctrl+K and the format bar: toggles `mark` over the selection.
    pub fn toggle_mark(&mut self, mark: Mark, window: &mut Window, cx: &mut Context<Self>) {
        if !self.documents || !self.editable || self.annotate {
            return;
        }
        if self.doc_all {
            self.mark_all(mark, cx);
            return;
        }
        // Only the open block: the field holds nothing else, so its text and selection would be
        // another session's.
        let Some(id) = self.editing_block().map(str::to_owned) else {
            return;
        };
        // The block was opened this frame: the field still holds the previous one's text.
        if self.pending_edit_text.is_some() {
            return;
        }
        if mark == Mark::Link {
            self.begin_link(&id, window, cx);
        } else {
            self.apply_mark(&id, mark, None, None, window, cx);
        }
    }

    /// Writes `mark` over `sel` (the field's selection by default), together with any text typed
    /// since the last write so the positions refer to the new text, and shows it at once.
    fn apply_mark(
        &mut self,
        id: &str,
        mark: Mark,
        href: Option<&str>,
        sel: Option<std::ops::Range<usize>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (text, current) = self.doc_selection(cx);
        let sel = sel.unwrap_or(current);
        let Some(block) = self.state.block(id).cloned() else {
            return;
        };
        let Some(ops) = mark_ops(&block, &text, sel.clone(), mark, href) else {
            return;
        };
        let value = Value::Array(ops);
        if let Ok(parsed) = parse_ops(&value) {
            let spans = cboard_web::notes::apply_local(&block.spans, id, &parsed);
            self.state.set_block_spans(id, spans);
        }
        self.editing = Some(id.to_owned());
        self.doc_focus = Some(id.to_owned());
        self.write_recorded(value, After::Nothing, cx);
        self.refocus_field(Some(sel), window, cx);
        cx.notify();
    }

    /// Puts the caret back in the block's field, over `sel` when given.
    fn refocus_field(
        &mut self,
        sel: Option<std::ops::Range<usize>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.doc_input.update(cx, |st, cx| {
            st.focus(window, cx);
            if let Some(sel) = sel {
                st.set_selected_range(sel, cx);
            }
        });
    }

    /// Ctrl+K: a selection that is all linked loses the link; otherwise the address field opens.
    fn begin_link(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        let (text, sel) = self.doc_selection(cx);
        if sel.is_empty() {
            return;
        }
        let Some(block) = self.state.block(id) else {
            return;
        };
        let spans = doc_text::spans_after_text(&block.spans, &text);
        let (s, e) = (
            doc_text::byte_to_char(&text, sel.start),
            doc_text::byte_to_char(&text, sel.end),
        );
        if cboard_web::notes::has_mark(&spans, s, e, "link") {
            self.apply_mark(id, Mark::Link, None, None, window, cx);
            return;
        }
        self.link_entry = Some(sel);
        self.pending_link_focus = true;
        cx.notify();
    }

    fn commit_link(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(sel) = self.link_entry.clone() else {
            return;
        };
        let typed = self.link_input.read(cx).value().to_string();
        let Some(href) = normalize_link(&typed) else {
            self.error = Some("Enter a web or mail address, like https://example.com.".into());
            cx.notify();
            return;
        };
        self.link_entry = None;
        if let Some(id) = self.editing_block().map(str::to_owned) {
            self.apply_mark(&id, Mark::Link, Some(&href), Some(sel), window, cx);
        }
        cx.notify();
    }

    fn cancel_link(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(sel) = self.link_entry.take() {
            self.refocus_field(Some(sel), window, cx);
            cx.notify();
        }
    }

    /// Ticks or unticks a task item.
    fn toggle_task(&mut self, id: &str, cx: &mut Context<Self>) {
        if !self.editable {
            return;
        }
        let Some(block) = self.state.block(id).cloned() else {
            return;
        };
        self.write_recorded(
            crate::notebooks_model::toggle_task_ops(&block),
            After::Nothing,
            cx,
        );
        self.state.set_block_checked(id, !block.checked);
        cx.notify();
    }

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

    /// The block's text with its `[[cite:…]]` tokens as atomic chips, for the field.
    fn doc_content(&self, text: &str) -> InputContent {
        let mut content = InputContent::new(text.to_owned());
        for link in cboard_core::scene::parse_links(text) {
            let token =
                InlineToken::new(link.target.clone(), text[link.start..link.end].to_owned())
                    .with_label(self.cite_label(&link.target));
            if let Ok(next) = content.clone().with_token(link.start..link.end, token) {
                content = next;
            }
        }
        content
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

    /// Each change of the field: typing the second `[` opens the picker over the caret.
    fn after_doc_change(&mut self, cx: &mut Context<Self>) {
        if !self.documents || !self.editable {
            return;
        }
        let Some(block) = self.editing_block().map(str::to_owned) else {
            return;
        };
        let st = self.doc_input.read(cx);
        let text = st.value().to_string();
        let caret = doc_text::byte_to_char(&text, st.cursor());
        let before = std::mem::replace(&mut self.field_prev_len, text.chars().count());
        // New typing drops the field's redo stack, so its count of undone steps goes too.
        // shortcut: a time window, because the field does not say what raised a Change event.
        let moved = self
            .field_undo_at
            .is_some_and(|t| t.elapsed() < std::time::Duration::from_millis(150));
        if !moved && self.pending_edit_text.is_none() {
            self.field_undos = 0;
        }
        // A word typed and followed by a space is one undo step: the space ends it.
        let word_end = !moved
            && self.pending_edit_text.is_none()
            && text.chars().count() > before
            && text[..st_cursor_clamped(&text, self.doc_input.read(cx).cursor())]
                .ends_with(char::is_whitespace);
        if word_end {
            self.doc_input.update(cx, |st, cx| {
                // Setting the selection to itself ends the run of typing the field merges.
                let range = st.selected_range();
                st.set_selected_range(range, cx);
            });
        }
        // Text the field's own undo or redo restored is not a prefix just typed.
        if !moved
            && self.pending_edit_text.is_none()
            && self.try_markdown_shortcut(&block, &text, caret, before, cx)
        {
            return;
        }
        if self.picker.is_some() || !cboard_web::notes::picker_trigger(&text, caret) {
            return;
        }
        let st = self.doc_input.read(cx);
        let at = st
            .cursor_layout()
            .map(|(c, _)| c.bottom_left())
            .or_else(|| {
                self.block_rects
                    .borrow()
                    .get(&block)
                    .map(|b| b.bottom_left())
            })
            .unwrap_or_default();
        self.picker = Some(Picker {
            block,
            caret,
            at,
            query: String::new(),
            selected: 0,
        });
        self.pending_picker_focus = true;
        self.graph_hits.clear();
        self.load_workspace_docs(cx);
        cx.notify();
    }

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

    /// The caret of the block being edited, in bytes.
    /// Where the styled copy under the field and the field itself put the text at each byte of
    /// the block being edited: (copy, field) per offset, for checking they sit on each other.
    pub fn doc_inplace_positions(
        &self,
        offsets: &[usize],
        cx: &gpui_kit::App,
    ) -> Option<Vec<(Point<Pixels>, Point<Pixels>)>> {
        let layout = self.doc_overlay.borrow().clone()?;
        let field = self.doc_input.read(cx);
        offsets
            .iter()
            .map(|&i| {
                let copy = layout.position_for_index(i)?;
                let theirs = field.range_to_bounds(&(i..i))?.origin;
                Some((copy, theirs))
            })
            .collect()
    }

    pub fn doc_cursor(&self, cx: &gpui_kit::App) -> usize {
        self.doc_input.read(cx).cursor()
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
        let target = item.target.clone();
        let (text, _) = self.doc_selection(cx);
        let caret = doc_text::char_to_byte(&text, p.caret);
        let open = doc_text::char_to_byte(&text, p.caret.saturating_sub(2));
        let token_text = format!("[[cite:{target}]]");
        let valid = text.get(open..caret) == Some("[[")
            && !cboard_core::scene::parse_links(&token_text).is_empty();
        if !valid || self.editing_block() != Some(p.block.as_str()) {
            self.error = Some("Could not link there.".into());
            self.refocus_field(None, window, cx);
            cx.notify();
            return;
        }
        self.cite_titles.insert(target.clone(), item.title.clone());
        let token = InlineToken::new(target, token_text).with_label(self.cite_label(&item.target));
        self.doc_input.update(cx, |st, cx| {
            let _ = st.replace_range_with_token(open..caret, token, window, cx);
            st.focus(window, cx);
        });
        cx.notify();
    }

    fn close_picker(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.picker.take().is_some() {
            self.picker_task = None;
            self.refocus_field(None, window, cx);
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
                        anchored()
                            .position(picker.at + point(px(0.0), px(6.0)))
                            .child(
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
                                    .on_mouse_down(MouseButton::Left, |_, _, cx| {
                                        cx.stop_propagation()
                                    })
                                    .capture_action(cx.listener(|view, _: &MoveUp, _, cx| {
                                        view.move_picker(-1, cx);
                                        cx.stop_propagation();
                                    }))
                                    .capture_action(cx.listener(|view, _: &MoveDown, _, cx| {
                                        view.move_picker(1, cx);
                                        cx.stop_propagation();
                                    }))
                                    .on_key_down(cx.listener(
                                        |view, ev: &KeyDownEvent, window, cx| {
                                            if ev.keystroke.key == "escape" {
                                                view.close_picker(window, cx);
                                                cx.stop_propagation();
                                            }
                                        },
                                    ))
                                    .child(div().p(px(6.0)).child(
                                        Input::new(&self.picker_input).id("doc-picker-input"),
                                    ))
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
        self.doc_all = false;
        if !self.documents || self.annotate == on || (on && !self.editable) {
            return;
        }
        self.commit_edit(cx);
        self.editing = None;
        self.gesture = None;
        self.link_entry = None;
        self.picker = None;
        self.annotate = on;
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
            .filter_map(|b| Some((&b.id, *tops.get(&b.id)?)))
            .collect();
        // The last block at or above the start; ink above the first block hangs on the first.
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
            } if *pg == page_id => Some(PaintStroke {
                pts: smooth(samples, SMOOTH_STEPS)
                    .iter()
                    .map(|q| (q.x as f32, q.y as f32))
                    .collect(),
                width: *width as f32,
                color: color(c),
                highlighter: *highlighter,
            }),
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

    /// The block the format bar acts on: the one open for editing, else the one last edited.
    fn doc_target(&self) -> Option<String> {
        self.editing_block()
            .map(str::to_owned)
            .or_else(|| self.doc_focus.clone())
            .filter(|id| self.state.block(id).is_some_and(|b| !b.look.divider))
    }

    /// Whether the open field holds text the scene does not have yet.
    fn field_dirty(&self, cx: &gpui_kit::App) -> bool {
        let Some(id) = self.editing_block() else {
            return false;
        };
        if self.pending_edit_text.is_some() {
            return false;
        }
        let saved = self.state.block(id).map(|b| text_of(&b.spans));
        saved.is_some_and(|s| self.doc_input.read(cx).value() != s.as_str())
    }

    pub fn can_doc_undo(&self, cx: &gpui_kit::App) -> bool {
        self.editable && (self.can_undo() || self.field_dirty(cx))
    }

    pub fn can_doc_redo(&self) -> bool {
        self.editable && (self.can_redo() || self.field_undos > 0)
    }

    /// Ctrl+Z and the Undo button: text typed into the open block is taken back by the field
    /// first, character run by character run; once it matches the scene, each press takes back
    /// one saved step (text, block split or join, format, alignment, indent).
    pub fn doc_undo(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.doc_all = false;
        if self.field_dirty(cx) {
            self.refocus_field(None, window, cx);
            window.dispatch_action(InputUndo.boxed_clone(), cx);
        } else {
            self.field_undos = 0;
            self.undo(cx);
            self.keys_to_view(window, cx);
        }
    }

    pub fn doc_redo(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.doc_all = false;
        if self.field_undos > 0 && self.editing_block().is_some() {
            self.refocus_field(None, window, cx);
            window.dispatch_action(InputRedo.boxed_clone(), cx);
        } else {
            self.redo(cx);
            self.keys_to_view(window, cx);
        }
    }

    /// The field's own Undo reached the document field: it takes the key while it has typing to
    /// take back, else the saved history does.
    fn field_undo_key(&mut self, undo: bool, window: &mut Window, cx: &mut Context<Self>) {
        if !self.documents {
            return;
        }
        let own = if undo {
            self.field_dirty(cx)
        } else {
            self.field_undos > 0
        };
        if own {
            self.field_undos = if undo {
                self.field_undos + 1
            } else {
                self.field_undos - 1
            };
            self.field_undo_at = Some(std::time::Instant::now());
            return; // the field's text engine handles it
        }
        cx.stop_propagation();
        if undo {
            self.field_undos = 0;
            self.undo(cx);
        } else {
            self.redo(cx);
        }
        self.keys_to_view(window, cx);
    }

    /// When no block is open the field is not drawn: the keys (the next Ctrl+Z) go to the view.
    fn keys_to_view(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.editing_block().is_none() {
            self.view_focus.focus(window, cx);
        }
    }

    /// The text edit of the block being edited that is not written yet (nothing for any other).
    fn pending_text_ops(&self, id: &str, block: &Block, cx: &gpui_kit::App) -> Vec<Value> {
        if self.editing_block() == Some(id) && self.pending_edit_text.is_none() {
            let typed = self.doc_input.read(cx).value().to_string();
            crate::notebooks_model::doc_edit_ops(block, &typed)
        } else {
            Vec::new()
        }
    }

    /// Writes the ops of one block (its pending text first, then marks and meta) as one undo step,
    /// shows them at once, and keeps the field open over the same selection.
    fn write_block_ops(
        &mut self,
        id: &str,
        ops: Vec<Value>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if ops.is_empty() {
            return;
        }
        // A new action ends what the field's own Undo could still have given back.
        self.field_undos = 0;
        let Some(block) = self.state.block(id).cloned() else {
            return;
        };
        let value = Value::Array(ops.clone());
        let editing = self.editing_block() == Some(id) && self.pending_edit_text.is_none();
        let sel = editing.then(|| self.doc_selection(cx).1);
        if let Ok(parsed) = parse_ops(&value) {
            let spans = cboard_web::notes::apply_local(&block.spans, id, &parsed);
            self.state.set_block_spans(id, spans);
        }
        self.state
            .set_block_look(id, look_after(block.look, id, &ops));
        self.doc_focus = Some(id.to_owned());
        // Text typed since the block was last saved goes in as the steps typing is (a word each),
        // so one Ctrl+Z after a mark or a list button takes back the button, not the whole line.
        let lead = ops.iter().take_while(|o| o["op"] == "edit_text").count();
        let typed = if editing && lead > 0 {
            crate::notebooks_model::typing_steps(&block, &self.doc_input.read(cx).value())
        } else {
            Vec::new()
        };
        if typed.is_empty() {
            self.write_recorded(value, After::Nothing, cx);
        } else {
            let mut groups = typed;
            groups.push(ops[lead..].to_vec());
            self.write_steps(groups, After::Nothing, cx);
        }
        if editing {
            self.editing = Some(id.to_owned());
            self.refocus_field(sel, window, cx);
        }
        cx.notify();
    }

    /// Changes the look of the block the bar acts on: `build` makes the meta ops, or none.
    fn change_look(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
        build: impl Fn(&Block) -> Option<Value>,
    ) {
        if self.doc_all && self.docs_live() {
            self.look_all(build, cx);
            return;
        }
        if !self.docs_live() || self.pending_edit_text.is_some() {
            return;
        }
        let Some(id) = self.doc_target() else {
            return;
        };
        let Some(block) = self.state.block(&id).cloned() else {
            return;
        };
        let Some(ops) = build(&block) else {
            return;
        };
        let mut all = self.pending_text_ops(&id, &block, cx);
        match ops {
            Value::Array(more) => all.extend(more),
            one => all.push(one),
        }
        self.write_block_ops(&id, all, window, cx);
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

    // ---- The whole document selected (Ctrl+A twice) ----------------------------------------

    /// Whether the whole document is selected.
    pub fn doc_all(&self) -> bool {
        self.doc_all
    }

    /// Ends the whole-document selection (a click, Find, another page or document, Annotate).
    fn clear_doc_all(&mut self, cx: &mut Context<Self>) {
        if self.doc_all {
            self.doc_all = false;
            cx.notify();
        }
    }

    /// Ctrl+A in a block that is already all selected or empty, or with no block open: selects
    /// every block, so Copy, Delete and the format bar act on the whole document.
    pub fn select_document(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.documents || self.annotate {
            return;
        }
        self.commit_edit(cx);
        if self.editing.is_some() {
            return; // the block is still opening
        }
        self.doc_menu = None;
        self.doc_range = None;
        self.doc_all = self.state.pages.iter().any(|p| !p.blocks.is_empty());
        self.view_focus.focus(window, cx);
        cx.notify();
    }

    /// The blocks that are selected, dividers too: the whole document, or the dragged range.
    fn doc_range_blocks(&self) -> Vec<Block> {
        let all: Vec<&Block> = self
            .state
            .pages
            .iter()
            .flat_map(|p| p.blocks.iter())
            .collect();
        let Some((from, to)) = &self.doc_range else {
            return all.into_iter().cloned().collect();
        };
        let at = |id: &String| all.iter().position(|b| &b.id == id);
        match (at(from), at(to)) {
            (Some(a), Some(b)) => all[a.min(b)..=a.max(b)]
                .iter()
                .map(|b| (*b).clone())
                .collect(),
            _ => Vec::new(),
        }
    }

    /// The text blocks that are selected, in order (a divider has no text).
    fn doc_all_blocks(&self) -> Vec<Block> {
        let mut blocks = self.doc_range_blocks();
        blocks.retain(|b| !b.look.divider);
        blocks
    }

    /// The block the pointer is on.
    fn block_under(&self, at: Point<Pixels>) -> Option<String> {
        self.block_rects
            .borrow()
            .iter()
            .find(|(_, r)| r.contains(&at))
            .map(|(id, _)| id.clone())
    }

    /// The block at the pointer's height: the one above it when the pointer is between blocks,
    /// the first or last when it is beyond them.
    fn block_at_height(&self, y: Pixels) -> Option<String> {
        let rects = self.block_rects.borrow();
        let mut shown: Vec<(&String, &Bounds<Pixels>)> = rects.iter().collect();
        shown.sort_by(|a, b| a.1.origin.y.partial_cmp(&b.1.origin.y).unwrap());
        shown
            .iter()
            .rev()
            .find(|(_, r)| r.origin.y <= y)
            .or_else(|| shown.first())
            .map(|(id, _)| (*id).clone())
    }

    /// A press that began in a block and moves into another: every block between them is
    /// selected, so Copy, Delete, the format bar and the list buttons act on all of them.
    fn drag_across_blocks(
        &mut self,
        ev: &MouseMoveEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if ev.pressed_button != Some(MouseButton::Left) {
            self.doc_drag = None;
            return;
        }
        let Some(anchor) = self.doc_drag.clone() else {
            return;
        };
        let Some(head) = self.block_at_height(ev.position.y) else {
            return;
        };
        if !self.doc_all {
            if head == anchor {
                return; // still inside the block: its own text selection
            }
            self.commit_edit(cx);
            if self.editing.is_some() {
                return; // the block is still opening
            }
            self.selection = None;
            self.doc_menu = None;
        }
        let range = Some((anchor, head));
        if self.doc_all && self.doc_range == range {
            return;
        }
        self.doc_range = range;
        self.doc_all = true;
        self.view_focus.focus(window, cx);
        cx.notify();
    }

    /// The keys of a selected document: delete, copy, cut, typing over it, bold and the like.
    /// True when the key was taken.
    fn doc_all_key(&mut self, ev: &KeyDownEvent, window: &Window, cx: &mut Context<Self>) -> bool {
        // Only while the view itself holds the keys: not in Find, the title or a popover's input.
        if !self.view_focus.is_focused(window) {
            return false;
        }
        let m = ev.keystroke.modifiers;
        let cmd = m.control || m.platform;
        let key = ev.keystroke.key.as_str();
        match key {
            "escape" | "left" | "right" | "up" | "down" | "home" | "end" | "pageup"
            | "pagedown" => {
                self.doc_all = false;
                cx.notify();
                // Escape also closes Find or a popover: let it through.
                return key != "escape" || (!self.find_open && self.doc_menu.is_none());
            }
            "backspace" | "delete" if !cmd => self.replace_document(String::new(), cx),
            "enter" if !cmd => self.replace_document(String::new(), cx),
            "c" if cmd && !m.shift => self.copy_document(cx),
            "x" if cmd && !m.shift => {
                self.copy_document(cx);
                self.replace_document(String::new(), cx);
            }
            "b" if cmd && !m.shift => self.mark_all(Mark::Bold, cx),
            "i" if cmd && !m.shift => self.mark_all(Mark::Italic, cx),
            "u" if cmd && !m.shift => self.mark_all(Mark::Underline, cx),
            "e" if cmd && !m.shift => self.mark_all(Mark::Code, cx),
            "x" if cmd && m.shift => self.mark_all(Mark::Strike, cx),
            _ => {
                // Typing replaces the document, as in any editor.
                let typed = ev
                    .keystroke
                    .key_char
                    .as_deref()
                    .filter(|c| !cmd && !m.alt && c.chars().all(|ch| !ch.is_control()));
                match typed {
                    Some(c) => self.replace_document(c.to_owned(), cx),
                    None => return false,
                }
            }
        }
        true
    }

    fn copy_document(&self, cx: &mut Context<Self>) {
        let text: Vec<String> = self
            .doc_all_blocks()
            .iter()
            .map(|b| text_of(&b.spans))
            .collect();
        cx.write_to_clipboard(gpui_kit::ClipboardItem::new_string(text.join("\n")));
    }

    /// Delete (or typing) over the selected document: the first block keeps `with` as its text and
    /// is a plain paragraph again, every other block goes, as one undo step. The caret is in it.
    fn replace_document(&mut self, with: String, cx: &mut Context<Self>) {
        if !self.docs_live() {
            return;
        }
        let blocks = self.doc_all_blocks();
        let Some(first) = blocks.first().cloned() else {
            return;
        };
        let mut ops: Vec<Value> = Vec::new();
        for b in self.doc_range_blocks().iter().filter(|b| b.id != first.id) {
            match delete_ops(&b.id) {
                Value::Array(more) => ops.extend(more),
                one => ops.push(one),
            }
        }
        ops.extend(crate::notebooks_model::doc_edit_ops(&first, &with));
        if let Some(Value::Array(more)) =
            crate::notebooks_model::set_block_type_ops(&first, DocBlock::Paragraph)
        {
            ops.extend(more);
        }
        ops.extend(clear_look_ops(&first));
        self.doc_all = false;
        self.field_undos = 0;
        self.state.set_doc_block_text(&first.id, &with);
        self.write_recorded(Value::Array(ops), After::Nothing, cx);
        self.begin_edit_at(&first.id, Caret::End, cx);
        cx.notify();
    }

    /// Writes the ops of several blocks as one undo step, showing the marks and looks at once.
    fn write_each(&mut self, per_block: Vec<(String, Vec<Value>)>, cx: &mut Context<Self>) {
        let mut all = Vec::new();
        for (id, ops) in per_block {
            let Some(block) = self.state.block(&id).cloned() else {
                continue;
            };
            if let Ok(parsed) = parse_ops(&Value::Array(ops.clone())) {
                let spans = cboard_web::notes::apply_local(&block.spans, &id, &parsed);
                self.state.set_block_spans(&id, spans);
            }
            self.state
                .set_block_look(&id, look_after(block.look, &id, &ops));
            all.extend(ops);
        }
        if all.is_empty() {
            return;
        }
        self.field_undos = 0;
        self.write_recorded(Value::Array(all), After::Nothing, cx);
        cx.notify();
    }

    /// Toggles `mark` over the whole document: off when every block has it, else on everywhere.
    fn mark_all(&mut self, mark: Mark, cx: &mut Context<Self>) {
        if mark == Mark::Link || !self.docs_live() {
            return; // a link needs its address, from one block
        }
        let blocks: Vec<Block> = self
            .doc_all_blocks()
            .into_iter()
            .filter(|b| !text_of(&b.spans).is_empty())
            .collect();
        let has = |b: &Block| {
            let n = text_of(&b.spans).chars().count();
            cboard_web::notes::has_mark(&b.spans, 0, n, mark.key())
        };
        let remove = blocks.iter().all(has);
        let per = blocks
            .iter()
            .filter(|b| remove || !has(b))
            .filter_map(|b| {
                let text = text_of(&b.spans);
                mark_ops(b, &text, 0..text.len(), mark, None).map(|ops| (b.id.clone(), ops))
            })
            .collect();
        self.write_each(per, cx);
    }

    fn color_all(&mut self, kind: ColorMark, value: Option<&str>, cx: &mut Context<Self>) {
        let per = self
            .doc_all_blocks()
            .iter()
            .filter_map(|b| {
                let text = text_of(&b.spans);
                set_mark_value_ops(b, &text, 0..text.len(), kind.key(), value)
                    .map(|ops| (b.id.clone(), ops))
            })
            .collect();
        self.write_each(per, cx);
    }

    fn clear_all(&mut self, cx: &mut Context<Self>) {
        let per = self
            .doc_all_blocks()
            .iter()
            .map(|b| {
                let text = text_of(&b.spans);
                let mut ops = clear_marks_ops(b, &text, 0..text.len());
                if let Some(Value::Array(more)) =
                    crate::notebooks_model::set_block_type_ops(b, DocBlock::Paragraph)
                {
                    ops.extend(more);
                }
                ops.extend(clear_look_ops(b));
                (b.id.clone(), ops)
            })
            .collect();
        self.write_each(per, cx);
    }

    /// A look change (alignment, indent, font, size, block type) on every block.
    fn look_all(&mut self, build: impl Fn(&Block) -> Option<Value>, cx: &mut Context<Self>) {
        let per = self
            .doc_all_blocks()
            .iter()
            .filter_map(|b| {
                let ops = match build(b)? {
                    Value::Array(ops) => ops,
                    one => vec![one],
                };
                Some((b.id.clone(), ops))
            })
            .collect();
        self.write_each(per, cx);
    }

    /// Strips the inline marks of the selection (the whole block when none is open) and puts the
    /// block back to a plain paragraph.
    pub fn clear_formatting(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.doc_all && self.docs_live() {
            self.clear_all(cx);
            return;
        }
        if !self.docs_live() || self.pending_edit_text.is_some() {
            return;
        }
        let Some(id) = self.doc_target() else {
            return;
        };
        let Some(block) = self.state.block(&id).cloned() else {
            return;
        };
        let mut ops = if self.editing_block() == Some(id.as_str()) {
            let (text, sel) = self.doc_selection(cx);
            clear_marks_ops(&block, &text, sel)
        } else {
            let text = text_of(&block.spans);
            let all = 0..text.len();
            clear_marks_ops(&block, &text, all)
        };
        if let Some(Value::Array(more)) =
            crate::notebooks_model::set_block_type_ops(&block, DocBlock::Paragraph)
        {
            ops.extend(more);
        }
        ops.extend(clear_look_ops(&block));
        self.write_block_ops(&id, ops, window, cx);
    }

    /// The text or highlight colour of the selection, when it is one colour.
    fn active_color(&self, kind: ColorMark, cx: &gpui_kit::App) -> Option<String> {
        let block = self.editing_block().and_then(|id| self.state.block(id))?;
        let (text, sel) = self.doc_selection(cx);
        let spans = doc_text::spans_after_text(&block.spans, &text);
        uniform_mark_value(&spans, &text, sel, kind.key())
    }

    /// A swatch of a colour palette (None clears): colours the selection of the open block.
    pub fn apply_color(
        &mut self,
        kind: ColorMark,
        value: Option<&str>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.doc_menu = None;
        cx.notify();
        if self.doc_all && self.docs_live() {
            self.color_all(kind, value, cx);
            return;
        }
        if !self.docs_live() || self.pending_edit_text.is_some() {
            return;
        }
        let Some(id) = self.editing_block().map(str::to_owned) else {
            return;
        };
        let Some(block) = self.state.block(&id).cloned() else {
            return;
        };
        let (text, sel) = self.doc_selection(cx);
        if let Some(ops) = set_mark_value_ops(&block, &text, sel, kind.key(), value) {
            self.write_block_ops(&id, ops, window, cx);
        }
    }

    fn toggle_menu(&mut self, menu: DocMenu, cx: &mut Context<Self>) {
        self.doc_menu = if self.doc_menu == Some(menu) {
            None
        } else {
            Some(menu)
        };
        cx.notify();
    }

    // ---- Markdown shortcuts and the divider ---------------------------------------------------

    /// A typed `# `, `- `, `1. `, `[] ` or `> ` at the start of a paragraph becomes that block, with
    /// the prefix removed, in one write.
    fn try_markdown_shortcut(
        &mut self,
        id: &str,
        text: &str,
        caret: usize,
        before: usize,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some((kind, len)) = doc_tools::shortcut_fired(text, caret, before) else {
            return false;
        };
        let Some(block) = self.state.block(id).cloned() else {
            return false;
        };
        if DocBlock::of(&block) != DocBlock::Paragraph || block.look.divider {
            return false;
        }
        let rest: String = text.chars().skip(len).collect();
        let mut ops = crate::notebooks_model::doc_edit_ops(&block, &rest);
        if let Some(Value::Array(more)) = crate::notebooks_model::set_block_type_ops(&block, kind) {
            ops.extend(more);
        }
        self.state.set_doc_block_text(id, &rest);
        self.state.show_block_type(id, kind);
        self.pending_edit_text = Some(rest);
        self.pending_cursor = Some(Caret::Start);
        self.field_prev_len = 0;
        self.write_recorded(Value::Array(ops), After::Nothing, cx);
        cx.notify();
        true
    }

    /// The page and the position of `id` among its page's children.
    fn page_of(&self, id: &str) -> Option<(String, usize)> {
        self.state.pages.iter().find_map(|pg| {
            pg.blocks
                .iter()
                .find(|b| b.id == id)
                .map(|b| (pg.id.clone(), b.pos))
        })
    }

    /// A paragraph typed as `---` (Enter) becomes a divider, and a new paragraph opens after it.
    fn make_divider(&mut self, block: Block, cx: &mut Context<Self>) {
        let Some((page, pos)) = self.page_of(&block.id) else {
            return;
        };
        let mut ops = make_divider_ops(&block);
        if let Value::Array(more) = cboard_web::notes::add_block_ops(&page, Some(pos + 1), None) {
            ops.extend(more);
        }
        self.state.set_doc_block_text(&block.id, "");
        let look = look_after(block.look, &block.id, &ops);
        self.state.set_block_look(&block.id, look);
        self.editing = None;
        self.write_recorded(Value::Array(ops), After::EditNewBlock, cx);
        cx.notify();
    }

    /// The bar's divider: a rule after the block being edited (it replaces an empty paragraph),
    /// then a paragraph to carry on in.
    pub fn insert_divider(&mut self, _window: &mut Window, cx: &mut Context<Self>) {
        if !self.docs_live() || self.pending_edit_text.is_some() {
            return;
        }
        let last = self
            .state
            .pages
            .last()
            .and_then(|pg| pg.blocks.last())
            .map(|b| b.id.clone());
        let Some(id) = self
            .editing_block()
            .map(str::to_owned)
            .or(self.doc_focus.clone())
            .or(last)
        else {
            return;
        };
        let Some(block) = self.state.block(&id).cloned() else {
            return;
        };
        let Some((page, pos)) = self.page_of(&id) else {
            return;
        };
        let typed = if self.editing_block() == Some(id.as_str()) {
            Some(self.doc_input.read(cx).value().to_string())
        } else {
            None
        };
        let text = typed.clone().unwrap_or_else(|| text_of(&block.spans));
        if text.is_empty() && DocBlock::of(&block) == DocBlock::Paragraph && !block.look.divider {
            self.make_divider(block, cx);
            return;
        }
        let mut ops = typed
            .as_deref()
            .map(|t| crate::notebooks_model::doc_edit_ops(&block, t))
            .unwrap_or_default();
        if let Some(t) = &typed {
            self.state.set_doc_block_text(&id, t);
        }
        if let Value::Array(more) = divider_ops(&page, pos + 1) {
            ops.extend(more);
        }
        self.editing = None;
        self.write_recorded(Value::Array(ops), After::EditNewBlock, cx);
        cx.notify();
    }

    /// The divider's ✕: the rule goes.
    fn delete_divider(&mut self, id: &str, cx: &mut Context<Self>) {
        if self.editable {
            self.write_recorded(
                serde_json::json!([{"op": "delete", "node": id}]),
                After::Nothing,
                cx,
            );
        }
    }

    // ---- Find and Replace ---------------------------------------------------------------------

    /// What each block draws, with the text of the block being edited as typed: what Find reads.
    fn doc_rendered(&self, cx: &gpui_kit::App) -> Vec<(String, Rendered)> {
        let live = self
            .editing_block()
            .filter(|_| self.pending_edit_text.is_none())
            .map(|id| (id.to_owned(), self.doc_input.read(cx).value().to_string()));
        self.state
            .pages
            .iter()
            .flat_map(|p| p.blocks.iter())
            .filter(|b| !b.look.divider)
            .map(|b| {
                let spans = match &live {
                    Some((id, typed)) if *id == b.id => doc_text::spans_after_text(&b.spans, typed),
                    _ => b.spans.clone(),
                };
                (b.id.clone(), render_spans(&spans, &|t| self.cite_label(t)))
            })
            .collect()
    }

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
        self.doc_all = false;
        if !self.documents {
            return;
        }
        let seed = (self.editing_block().is_some() && self.pending_edit_text.is_none())
            .then(|| {
                let (text, sel) = self.doc_selection(cx);
                text.get(sel).map(str::to_owned)
            })
            .flatten()
            .filter(|s| !s.is_empty() && !s.contains('\n'));
        // Every block draws as text while the bar is open, so its hits show.
        self.commit_edit(cx);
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

    /// The text in the open field (what is typed, before it is saved).
    /// The selected range of the open field, in bytes of its text.
    pub fn field_selection(&self, cx: &gpui_kit::App) -> std::ops::Range<usize> {
        self.doc_selection(cx).1
    }

    /// The blocks a selected document or a drag across blocks has selected, in order.
    pub fn selected_blocks(&self) -> Vec<String> {
        if !self.doc_all {
            return Vec::new();
        }
        self.doc_all_blocks().into_iter().map(|b| b.id).collect()
    }

    pub fn field_text(&self, cx: &gpui_kit::App) -> String {
        self.doc_input.read(cx).value().to_string()
    }

    /// Where the text of the open field starts on screen, so a test can compare it with where the
    /// same text is drawn when the block is not open.
    pub fn field_text_origin(&self, cx: &gpui_kit::App) -> Option<Point<Pixels>> {
        self.doc_input.read(cx).text_bounds().map(|b| b.origin)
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
        let view = self.scroll.bounds();
        let top: f32 = (rect.top() - view.top()).into();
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
    pub fn replace_current(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.docs_live() {
            return;
        }
        self.commit_edit(cx);
        let hits = self.hits(cx);
        if hits.is_empty() {
            return;
        }
        let cur = self.find_cur.min(hits.len() - 1);
        let with = self.replace_input.read(cx).value().to_string();
        let ops = doc_tools::replace_ops(&[&hits[cur]], &with);
        let block = hits[cur].block.clone();
        self.write_block_ops(&block, ops, window, cx);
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

    /// Replaces every hit in one write (one undo step; a very long list goes in several).
    pub fn replace_all(&mut self, _window: &mut Window, cx: &mut Context<Self>) {
        if !self.docs_live() {
            return;
        }
        self.commit_edit(cx);
        let hits = self.hits(cx);
        if hits.is_empty() {
            return;
        }
        let with = self.replace_input.read(cx).value().to_string();
        let refs: Vec<&Hit> = hits.iter().collect();
        let ops = doc_tools::replace_ops(&refs, &with);
        let value = Value::Array(ops.clone());
        if let Ok(parsed) = parse_ops(&value) {
            let ids: HashSet<&str> = hits.iter().map(|h| h.block.as_str()).collect();
            for id in ids {
                if let Some(block) = self.state.block(id).cloned() {
                    let spans = cboard_web::notes::apply_local(&block.spans, id, &parsed);
                    self.state.set_block_spans(id, spans);
                }
            }
        }
        // The server takes 500 ops in a call.
        for chunk in ops.chunks(400) {
            self.write_recorded(Value::Array(chunk.to_vec()), After::Nothing, cx);
        }
        self.find_cur = 0;
        self.find_note = Some(format!("Replaced {}", hits.len()));
        cx.notify();
    }

    // ---- Header title, word count ---------------------------------------------------------------

    /// A click on the document's title in the header: it becomes a field.
    pub fn begin_title_edit(&mut self, cx: &mut Context<Self>) {
        self.doc_all = false;
        if !self.documents || !self.editable || self.title_edit {
            return;
        }
        let Some(title) = self.state.selected_notebook().map(|n| n.title.clone()) else {
            return;
        };
        self.commit_edit(cx);
        self.title_edit = true;
        self.pending_title_text = Some(title);
        cx.notify();
    }

    pub fn title_editing(&self) -> bool {
        self.title_edit
    }

    fn commit_title(&mut self, cx: &mut Context<Self>) {
        if self.pending_title_text.is_some() || !self.title_edit {
            return;
        }
        self.title_edit = false;
        let Some((id, current)) = self
            .state
            .selected_notebook()
            .map(|n| (n.id.clone(), n.title.clone()))
        else {
            return;
        };
        let title = self.title_input.read(cx).value().to_string();
        if let Some(ops) = rename_ops(&id, &current, &title) {
            self.state.set_title(&id, &title);
            self.write(ops, After::Nothing, cx);
        }
        cx.notify();
    }

    fn cancel_title(&mut self, cx: &mut Context<Self>) {
        self.pending_title_text = None;
        if std::mem::take(&mut self.title_edit) {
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{notebooks_model::LoadState, runtime::EmbeddedServer};

    #[test]
    fn the_strike_copy_draws_only_the_bold_runs_and_the_base_copy_has_no_weight() {
        let ink = gpui_kit::hsla(0.5, 0.5, 0.5, 1.0);
        let link = gpui_kit::hsla(0.6, 1.0, 0.5, 1.0);
        let bold = HighlightStyle {
            font_weight: Some(FontWeight::BOLD),
            underline: Some(UnderlineStyle {
                thickness: px(1.0),
                color: None,
                wavy: false,
            }),
            background_color: Some(ink),
            ..Default::default()
        };
        let all = vec![
            (0..3, HighlightStyle::default()),
            (3..6, bold),
            (
                8..10,
                HighlightStyle {
                    font_weight: Some(FontWeight::BOLD),
                    color: Some(link),
                    ..Default::default()
                },
            ),
            (
                10..12,
                HighlightStyle {
                    font_style: Some(FontStyle::Italic),
                    ..Default::default()
                },
            ),
        ];
        let (base, strike) = in_place_layers(&all, ink);
        assert_eq!(base.len(), 4);
        assert!(base.iter().all(|(_, s)| s.font_weight.is_none()));
        assert_eq!(
            base[3].1.font_style,
            Some(FontStyle::Italic),
            "other marks stay"
        );
        assert_eq!(strike.len(), 2, "only the bold runs are struck again");
        assert_eq!(strike[0].0, 3..6);
        assert_eq!(strike[0].1.color, Some(ink), "in the ink the copy draws in");
        assert_eq!(strike[1].1.color, Some(link), "a link keeps its colour");
        for (_, s) in &strike {
            assert!(
                s.underline.is_none() && s.background_color.is_none() && s.font_weight.is_none(),
                "no second underline or background over the first"
            );
        }
        assert!(
            in_place_layers(&all[..1], ink).1.is_empty(),
            "no bold, no second copy"
        );
    }

    use gpui_kit::{base::Root, size, test::TestWindowExt, TestAppContext};

    fn mount(
        cx: &mut TestAppContext,
        api: Option<Arc<ApiClient>>,
    ) -> (gpui_kit::WindowHandle<Root>, Entity<NotebooksView>) {
        cx.update(gpui_kit::init);
        let mut view = None;
        let window = cx.open_window(size(px(960.), px(640.)), |window, cx| {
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
        let api = Arc::new(ApiClient::new("http://127.0.0.1:1").unwrap());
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
                cboard_web::notes::add_block_ops(&page, Some(0), None),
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
                cboard_web::notes::split_ops(&page, &typed, line.chars().count())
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
                    cboard_web::notes::add_block_ops(&page, Some(i + 1), None),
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
        use cboard_web::notes::has_mark;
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
                    cboard_web::notes::add_block_ops(&page, Some(0), None),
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
        use cboard_web::notes::{has_mark, Align, DocFont};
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
                    cboard_web::notes::add_block_ops(&page, Some(0), None),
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
            let hit = crate::notebooks_model::erase_at(page, &Default::default(), &[(60.0, 100.0)]);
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
}
