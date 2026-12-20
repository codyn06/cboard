//! The Notebooks surface (M3b): a left rail of notebooks and their pages, a tool ribbon, and the
//! open notebook's pages drawn at their saved size in one continuous scroll, each with its ruling,
//! ink and text boxes. Strokes, erasures, templates, text and box positions are all written as
//! scene ops through [ApiClient]; the list, page and block rules are cboard_web::notes (see
//! [crate::notebooks_model]), so both clients read one scene the same way.

use crate::context_menu::{self, PendingPress};
use crate::{
    api::{AbortOnDrop, ApiClient},
    notebooks_model::{
        active_page, add_page_ops, apply_local_ordered, content_height, create_notebook_ops,
        delete_ops, edit_block_ops, empty_scene, erase_at, erase_ops, finish_stroke_ops,
        local_stroke, move_block_ops, near_view, new_text_box_ops, nib, page_layout, parse_ops,
        recolor_ops, rename_ops, scroll_target, set_template_ops, sweep, LoadState,
        NotebookSelection, NotebookState, SceneView, Tool, HIGHLIGHT_ALPHA, INK_COLORS, INK_WIDTHS,
        POINTER_PRESSURE, TEMPLATES,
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
    notes::{nearest_block, text_of, Eraser, Page, Stroke, BOX_W, NEAR_BLOCK_PX},
};
use gpui_kit::Focusable as _;
use gpui_kit::{
    assets::IconName as AssetIcon,
    canvas,
    component::{
        input::{
            Backspace, Input, InputEvent, InputState, MoveDown, MoveUp, Position, Textarea,
            TextareaState,
        },
        theme::Theme,
        Icon, Sizable as _,
    },
    div, fill, point,
    prelude::FluentBuilder as _,
    px, size, AnyElement, AppContext as _, Bounds, Context, Entity, EventEmitter, FocusHandle,
    FontWeight, Hsla, InteractiveElement as _, IntoElement, KeyDownEvent, KeyUpEvent, MouseButton,
    MouseDownEvent, MouseMoveEvent, MouseUpEvent, ParentElement as _, PathBuilder, PinchEvent,
    Pixels, Point, Render, ScrollEvent, ScrollHandle, StatefulInteractiveElement as _, Styled as _,
    Task, TestSupportExt as _, Window,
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
    /// The document's title above the first block, and the notebook and title it last showed.
    title_input: Entity<InputState>,
    title_synced: Option<(String, String)>,
    emitted: NotebookSelection,
    select_last_page: bool,
    list_gen: u64,
    pages_gen: u64,
    list_task: Option<Task<()>>,
    pages_task: Option<Task<()>>,
    refresh_again: bool,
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
        });
        cx.subscribe(&doc_input, |view, _, ev: &InputEvent, cx| match ev {
            InputEvent::PressEnter { shift: false, .. } => view.split_block(cx),
            InputEvent::Blur => view.commit_edit(cx),
            _ => {}
        })
        .detach();
        let title_input = cx.new(|cx| InputState::new(window, cx).placeholder("Untitled document"));
        cx.subscribe(&title_input, |view, _, ev: &InputEvent, cx| match ev {
            InputEvent::PressEnter { .. } => {
                view.commit_title(cx);
                view.edit_first_block(cx);
            }
            InputEvent::Blur => view.commit_title(cx),
            _ => {}
        })
        .detach();
        let rename_input = cx.new(|cx| InputState::new(window, cx).placeholder("Notebook name"));
        cx.subscribe(&rename_input, |view, _, ev: &InputEvent, cx| match ev {
            InputEvent::PressEnter { .. } | InputEvent::Blur => view.commit_rename(cx),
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
            zoom: 0.9,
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
            title_input,
            title_synced: None,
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
    fn capture(&mut self, ops: &Value) -> Option<(String, Pending)> {
        let nb = self.state.selection.notebook.clone()?;
        let parsed = parse_ops(ops).ok()?;
        let scene = self.local.as_ref().or(self.state.scene.as_ref())?;
        let history = self.histories.entry(nb.clone()).or_default();
        history
            .capture(&SceneView(scene), &parsed)
            .ok()
            .map(|pending| (nb, pending))
    }

    fn record(
        &mut self,
        pending: Option<(String, Pending)>,
        created: &[cboard_core::undo::CreatedNode],
    ) {
        if let Some((nb, pending)) = pending {
            if let Some(history) = self.histories.get_mut(&nb) {
                let _ = history.record(pending, created);
            }
        }
    }

    fn write_with(&mut self, ops: Value, after: After, record: bool, cx: &mut Context<Self>) {
        if !self.editable {
            self.error = Some("This project is read only.".to_owned());
            cx.notify();
            return;
        }
        let pending = if record { self.capture(&ops) } else { None };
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

    fn begin_edit(&mut self, id: &str, cx: &mut Context<Self>) {
        if !self.editable || self.editing.as_deref() == Some(id) {
            return;
        }
        self.commit_edit(cx);
        self.selection = None;
        if let Some(text) = self.state.block(id).map(|b| text_of(&b.spans)) {
            self.editing = Some(id.to_owned());
            self.doc_focus = Some(id.to_owned());
            self.pending_edit_text = Some(text);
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
        let mut ops = crate::notebooks_model::doc_edit_ops(&block, &text);
        block.spans = if text.is_empty() {
            Vec::new()
        } else {
            vec![cboard_core::notes::Span::plain(&text)]
        };
        ops.extend(
            cboard_web::notes::split_ops(&page, &block, at)
                .iter()
                .filter_map(|op| serde_json::to_value(op).ok()),
        );
        self.state.set_doc_block_text(&id, &text[..caret]);
        self.editing = None;
        self.write_recorded(Value::Array(ops), After::EditNewBlock, cx);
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
            if let Some(Value::Array(more)) = set_block_type_ops(&cur, DocBlock::Paragraph) {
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
        let prev_text = text_of(&prev.spans);
        let joined = format!("{prev_text}{text}");
        let mut cur = cur;
        cur.spans = if text.is_empty() {
            Vec::new()
        } else {
            vec![cboard_core::notes::Span::plain(&text)]
        };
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
        let (before, after) = self.state.doc_neighbours(&id);
        let Some(target) = (if dir < 0 { before } else { after }).map(|b| b.id.clone()) else {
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

    /// Enter in the title moves on to the first block of the document.
    fn edit_first_block(&mut self, cx: &mut Context<Self>) {
        let first = self
            .state
            .pages
            .first()
            .and_then(|p| p.blocks.first())
            .map(|b| b.id.clone());
        if let Some(id) = first {
            self.begin_edit(&id, cx);
            self.pending_cursor = Some(Caret::Start);
        }
    }

    /// Saves the document's title as typed above the sheet.
    fn commit_title(&mut self, cx: &mut Context<Self>) {
        let Some((id, current)) = self.title_synced.clone() else {
            return;
        };
        let title = self.title_input.read(cx).value().to_string();
        match rename_ops(&id, &current, &title) {
            Some(ops) => {
                self.state.set_title(&id, &title);
                self.title_synced = Some((id, title.trim().to_owned()));
                self.write(ops, After::Nothing, cx);
            }
            // Emptied or unchanged: show the saved title again.
            None => self.title_synced = None,
        }
        cx.notify();
    }

    /// The format bar: turns the block last edited into `to`.
    fn set_doc_block(&mut self, to: crate::notebooks_model::DocBlock, cx: &mut Context<Self>) {
        let Some(id) = self.editing.clone().or_else(|| self.doc_focus.clone()) else {
            return;
        };
        let ops = self
            .state
            .block(&id)
            .and_then(|b| crate::notebooks_model::set_block_type_ops(b, to));
        if let Some(ops) = ops {
            self.commit_edit(cx);
            self.write_recorded(ops, After::Nothing, cx);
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
            let ops = self
                .state
                .block(&id)
                .map(|block| crate::notebooks_model::doc_edit_ops(block, &text))
                .filter(|ops| !ops.is_empty());
            if let Some(ops) = ops {
                self.state.set_doc_block_text(&id, &text);
                self.write_recorded(Value::Array(ops), After::Nothing, cx);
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
        let z = f64::from(self.zoom);
        Some((f64::from(dx) / z, f64::from(dy) / z))
    }

    fn page(&self, id: &str) -> Option<&Page> {
        self.state.pages.iter().find(|p| p.id == id)
    }

    /// Where the pointer is on the page, kept on the page so a stroke cannot run off it.
    fn page_point_clamped(&self, page: &str, pos: Point<Pixels>) -> Option<(f64, f64)> {
        let (x, y) = self.page_local(page, pos)?;
        let p = self.page(page)?;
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
            .map(|p| erase_at(p, &self.eraser.erased, pts))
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
                let ops = self
                    .page(&page)
                    .and_then(|p| finish_stroke_ops(p, &samples, highlighter, color, width));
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
                self.doc_input.update(cx, |input, cx| {
                    let before = |n: usize| -> usize {
                        text.chars().take(n).map(char::len_utf16).sum::<usize>()
                    };
                    input.set_value(text.clone(), window, cx);
                    match caret {
                        Caret::Start => input.set_cursor_position(Position::new(0, 0), window, cx),
                        Caret::Chars(n) if !text.contains('\n') => {
                            input.set_cursor_position(
                                Position::new(0, before(n) as u32),
                                window,
                                cx,
                            );
                        }
                        _ => {}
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
        if self.documents {
            // The title input shows the open document's title unless it is being typed in.
            let want = self
                .state
                .selected_notebook()
                .map(|n| (n.id.clone(), n.title.clone()));
            let switched = want.as_ref().map(|w| &w.0) != self.title_synced.as_ref().map(|s| &s.0);
            if want != self.title_synced
                && (switched || !self.title_input.focus_handle(cx).is_focused(window))
            {
                if let Some((_, title)) = &want {
                    let title = title.clone();
                    self.title_input
                        .update(cx, |input, cx| input.set_value(title, window, cx));
                }
                self.title_synced = want;
            }
        }
        if let Some(text) = self.pending_rename_text.take() {
            self.rename_input.update(cx, |input, cx| {
                input.set_value(text, window, cx);
                input.focus(window, cx);
            });
        }
        let sidebar = self.render_sidebar(p, cx);
        let strip = if self.documents {
            None
        } else {
            self.render_strip(p, mode, cx)
        };
        let main = self.render_main(p, mode, window, cx);
        let menu = self.render_menu(p, cx);
        div()
            .id("notebooks-surface")
            .test_support()
            .track_focus(&self.view_focus)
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
    }
}

/// A document's sheet and the column of text on it, in logical pixels.
const DOC_SHEET_W: f32 = 816.0;
const DOC_COLUMN_W: f32 = 680.0;
/// The title's type size; its box is 1.5 times that so large text and descenders are not clipped.
const DOC_TITLE_SIZE: f32 = 34.0;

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
                            .child(h.title.clone())
                            .into_any_element()
                    })
                    .collect()
            })
            .into_any_element()
    }

    /// The format bar of a document: the block type of the block last edited.
    fn render_doc_bar(&self, p: Palette, cx: &mut Context<Self>) -> AnyElement {
        use crate::notebooks_model::DocBlock;
        let current = self
            .editing
            .as_ref()
            .or(self.doc_focus.as_ref())
            .and_then(|id| self.state.block(id))
            .map(DocBlock::of);
        let mut bar = div()
            .id("doc-bar")
            .test_support()
            .h(px(44.0))
            .flex_none()
            .flex()
            .items_center()
            .justify_center()
            .gap(px(4.0))
            .bg(p.surface)
            .border_b_1()
            .border_color(p.border);
        for kind in DocBlock::ALL {
            // A thin rule between paragraph, headings and the block styles.
            if matches!(kind, DocBlock::Heading(1) | DocBlock::List) {
                bar = bar.child(div().w(px(1.0)).h(px(18.0)).mx(px(4.0)).bg(p.border));
            }
            let active = current == Some(kind);
            bar = bar.child(
                div()
                    .id(format!("doc-fmt-{}", kind.id()))
                    .test_support()
                    .h(px(28.0))
                    .min_w(px(32.0))
                    .px(px(10.0))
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
                    .when(self.editable, |this| {
                        this.cursor_pointer()
                            .hover(|st| st.bg(if active { p.accent_soft } else { p.surface_2 }))
                            .on_click(
                                cx.listener(move |view, _, _, cx| view.set_doc_block(kind, cx)),
                            )
                    })
                    .child(kind.label()),
            );
        }
        bar.into_any_element()
    }

    /// The open document as one continuous page: a sheet 816 px wide with the title and the text
    /// in a 680 px column. The blank space under the last block is part of the page, so a click
    /// there just continues writing.
    fn render_doc_sheet(&self, p: Palette, cx: &mut Context<Self>) -> AnyElement {
        use crate::notebooks_model::{doc_block_spacing, doc_block_style, DocBlock};
        let mut column = div()
            .id("doc-column")
            .test_support()
            .w_full()
            .flex_1()
            .flex()
            .flex_col();
        let mono_family = Theme::global(cx).mono_font_family.clone();
        let mut last_page = None;
        for page in &self.state.pages {
            last_page = Some(page.id.clone());
            for b in &page.blocks {
                let kind = DocBlock::of(b);
                let (size, bold, mono) = doc_block_style(kind);
                let (top, bottom) = doc_block_spacing(kind);
                let editing = self.editing.as_deref() == Some(b.id.as_str());
                let text = text_of(&b.spans);
                let id = b.id.clone();
                let color = if kind == DocBlock::Quote {
                    p.text_2
                } else {
                    p.text
                };
                let body = if editing {
                    self.doc_field(color, cx)
                } else {
                    div()
                        .w_full()
                        .min_h(px(size * 1.5))
                        .child(text)
                        .into_any_element()
                };
                column = column.child(
                    div()
                        .id(format!("doc-block-{}", b.id))
                        .test_support()
                        .w_full()
                        .mt(px(top))
                        .mb(px(bottom))
                        .flex()
                        .items_start()
                        .gap(px(8.0))
                        .text_size(px(size))
                        .line_height(px(size * 1.5))
                        .text_color(color)
                        .when(bold, |this| this.font_weight(FontWeight::BOLD))
                        .when(mono, |this| this.font_family(mono_family.clone()))
                        .when(self.editable && !editing, |this| {
                            this.cursor_text().on_click(
                                cx.listener(move |view, _, _, cx| view.begin_edit(&id, cx)),
                            )
                        })
                        .when(kind == DocBlock::List, |this| {
                            this.child(div().w(px(18.0)).flex_none().pl(px(4.0)).child("\u{2022}"))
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
        let title = if self.editable {
            // Taller than the text (line height 1.3, a little extra below) so descenders are not cut.
            // (`Input::h` only sizes multi-line fields, so the height goes through `Styled`.)
            let field = Input::new(&self.title_input)
                .id("doc-title")
                .appearance(false)
                .bordered(false);
            // The field adds its own vertical padding (8 px at the default size), which would leave
            // less than one line of room in the box, so it is zeroed.
            gpui_kit::Styled::h(field, px(DOC_TITLE_SIZE * 1.5))
                .py_0()
                .text_size(px(DOC_TITLE_SIZE))
                .line_height(px(DOC_TITLE_SIZE * 1.3))
                .font_weight(FontWeight::BOLD)
                .text_color(p.text)
                .into_any_element()
        } else {
            div()
                .id("doc-title")
                .test_support()
                .text_size(px(DOC_TITLE_SIZE))
                .line_height(px(DOC_TITLE_SIZE * 1.3))
                .font_weight(FontWeight::BOLD)
                .child(
                    self.state
                        .selected_notebook()
                        .map(|n| n.title.clone())
                        .unwrap_or_default(),
                )
                .into_any_element()
        };
        div()
            .id("doc-scroll")
            .test_support()
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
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
                        .child(
                            div()
                                .id("doc-title-row")
                                .test_support()
                                .w_full()
                                .mb(px(16.0))
                                .child(title),
                        )
                        .child(column),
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
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(title),
                    )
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
    fn doc_field(&self, text_color: Hsla, cx: &mut Context<Self>) -> AnyElement {
        div()
            .w_full()
            .on_key_down(cx.listener(|view, ev: &gpui_kit::KeyDownEvent, _, cx| {
                if ev.keystroke.key == "escape" {
                    view.cancel_edit(cx);
                }
            }))
            .capture_action(cx.listener(|view, _: &Backspace, _, cx| {
                view.doc_action(DocKey::Backspace, cx);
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
                    .text_color(text_color),
            )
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{notebooks_model::LoadState, runtime::EmbeddedServer};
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
