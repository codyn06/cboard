//! The Notebooks surface (M3b): a left rail of notebooks and their pages, a tool ribbon, and the
//! open notebook's pages drawn at their saved size in one continuous scroll, each with its ruling,
//! ink and text boxes. Strokes, erasures, templates, text and box positions are all written as
//! scene ops through [ApiClient]; the list, page and block rules are cboard_web::notes (see
//! [crate::notebooks_model]), so both clients read one scene the same way.

use crate::{
    api::{AbortOnDrop, ApiClient},
    notebooks_model::{
        active_page, add_page_ops, apply_local_ordered, content_height, create_notebook_ops,
        delete_ops, edit_block_ops, empty_scene, erase_at, erase_ops, finish_stroke_ops,
        local_stroke, move_block_ops, near_view, new_text_box_ops, nib, page_layout, parse_ops,
        recolor_ops, rename_ops, scroll_target, set_template_ops, sweep, LoadState,
        NotebookSelection, NotebookState, SceneView, Tool, HIGHLIGHT_ALPHA, INK_COLORS, INK_WIDTHS,
        POINTER_PRESSURE, TEMPLATES,
    },
    theme::{hex, palette, AppThemeMode, Palette},
};
use cboard_canvas::{
    ink::{smooth, width_at, Sample, SMOOTH_STEPS},
    GRID_SPACING, RULE_SPACING, RULE_TOP,
};
use cboard_core::{
    scene::PageTemplate,
    undo::{Pending, UndoHistory},
};
use cboard_web::{
    model::SceneResponse,
    notes::{text_of, Eraser, Page, BOX_W},
};
use gpui_kit::{
    assets::IconName as AssetIcon,
    canvas,
    component::{
        input::{Input, InputEvent, InputState},
        theme::Theme,
        Icon, Sizable as _,
    },
    div, fill, point,
    prelude::FluentBuilder as _,
    px, size, AnyElement, AppContext as _, Bounds, Context, Entity, EventEmitter, FontWeight, Hsla,
    InteractiveElement as _, IntoElement, MouseButton, MouseDownEvent, MouseMoveEvent,
    MouseUpEvent, ParentElement as _, PathBuilder, Pixels, Point, Render, ScrollHandle,
    StatefulInteractiveElement as _, Styled as _, Task, TestSupportExt as _, Window,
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

const ZOOM_MIN: f32 = 0.5;
const ZOOM_MAX: f32 = 1.5;
const ZOOM_STEP: f32 = 0.1;
/// Ruled pages keep a vertical margin line this far from the left edge (page px).
const MARGIN_X: f64 = 72.0;
/// How far from the viewport a page still paints its ink and text (screen px).
const PAINT_MARGIN: f32 = 600.0;
const SCROLL_MS: f32 = 220.0;
/// A press that moves less than this (screen px) is a click, not a drag.
const DRAG_SLOP: f32 = 4.0;
/// Standing in for a text box that has not been saved yet (it exists only while it is edited).
const DRAFT_ID: &str = "draft";

/// What to do once a write has been accepted and its created ids are known.
#[derive(Clone, PartialEq, Eq)]
enum After {
    Nothing,
    OpenNotebook,
    ShowNewPage,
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
    /// Select mode: dragging empty paper scrolls the pages.
    Pan {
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

fn build_paint(page: &Page, hidden: &HashSet<String>) -> PagePaint {
    let mut paint = PagePaint {
        template: page.template,
        w: page.w,
        h: page.h,
        highlights: Vec::new(),
        pens: Vec::new(),
    };
    for s in page.strokes.iter().filter(|s| !hidden.contains(&s.id)) {
        let placed = s.placed(s.origin(None));
        let mean = placed.iter().map(|p| p.p).sum::<f32>() / placed.len().max(1) as f32;
        let stroke = PaintStroke {
            pts: placed.iter().map(|p| (p.x as f32, p.y as f32)).collect(),
            width: if s.highlighter {
                s.stroke_width as f32
            } else {
                width_at(s.stroke_width, mean) as f32
            },
            color: color(&s.color),
            highlighter: s.highlighter,
        };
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
    error: Option<String>,
    tool: Tool,
    color_ix: usize,
    width_ix: usize,
    gesture: Option<Gesture>,
    /// Each painted page card's bounds in window space, for turning pointer positions into page
    /// coordinates.
    page_bounds: Rc<RefCell<HashMap<String, Bounds<Pixels>>>>,
    scroll: ScrollHandle,
    scroll_anim: Option<ScrollAnim>,
    pending_scroll: Option<(String, bool)>,
    last_scroll_y: f32,
    paint_cache: HashMap<String, (u64, Arc<PagePaint>)>,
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
    /// A notebook or page whose delete button was pressed once.
    delete_armed: Option<String>,
    emitted: NotebookSelection,
    select_last_page: bool,
    list_gen: u64,
    pages_gen: u64,
    list_task: Option<Task<()>>,
    pages_task: Option<Task<()>>,
    refresh_again: bool,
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
        let input = cx.new(|cx| InputState::new(window, cx).placeholder("Text"));
        cx.subscribe(&input, |view, _, ev: &InputEvent, cx| match ev {
            InputEvent::PressEnter { shift: false, .. } => view.commit_edit(cx),
            InputEvent::Blur => view.commit_edit(cx),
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
            state: NotebookState::with_selection(selection),
            api,
            project,
            local,
            local_seq: 0,
            sidebar_open: true,
            sidebar_width: 240.0,
            editable: true,
            zoom: 0.9,
            error: None,
            tool: Tool::Pen,
            color_ix: 0,
            width_ix: 0,
            gesture: None,
            page_bounds: Rc::default(),
            scroll: ScrollHandle::new(),
            scroll_anim: None,
            pending_scroll: None,
            last_scroll_y: 0.0,
            paint_cache: HashMap::new(),
            eraser: Eraser::default(),
            stroke_seq: 0,
            histories: HashMap::new(),
            writes_in_flight: 0,
            replaying: false,
            queued_replay: None,
            editing: None,
            draft: None,
            input,
            pending_edit_text: None,
            renaming: None,
            rename_input,
            pending_rename_text: None,
            delete_armed: None,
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
        self.eraser.prune(&self.state.pages);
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
        self.write(create_notebook_ops(&title), After::OpenNotebook, cx);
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
        if let Some(text) = self.state.block(id).map(|b| text_of(&b.spans)) {
            self.editing = Some(id.to_owned());
            self.pending_edit_text = Some(text);
            cx.notify();
        }
    }

    /// Starts a text box at page-local at: it is saved only when it ends up holding text.
    fn begin_draft(&mut self, page: &str, at: (f64, f64), cx: &mut Context<Self>) {
        if !self.editable {
            return;
        }
        self.commit_edit(cx);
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
        let text = self.input.read(cx).value().to_string();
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

    /// A click on empty paper in Text mode opens a text box there.
    fn text_layer_down(&mut self, page: &str, pos: Point<Pixels>, cx: &mut Context<Self>) {
        if !self.editable || self.active_tool() != Tool::Text {
            return;
        }
        if let Some((x, y)) = self.page_local(page, pos) {
            // The caret lands where the pointer was: the box starts a little above and left of it.
            self.begin_draft(page, (x - 6.0, y - 14.0), cx);
        }
    }

    /// Select mode: a press on empty paper starts a pan (and closes any text box being edited).
    fn pan_down(&mut self, pos: Point<Pixels>, cx: &mut Context<Self>) {
        if self.active_tool() != Tool::Select {
            return;
        }
        self.commit_edit(cx);
        let o = self.scroll.offset();
        self.gesture = Some(Gesture::Pan {
            down: pos,
            start: (o.x.into(), o.y.into()),
        });
    }

    fn block_down(&mut self, page: &str, block: &str, pos: Point<Pixels>, cx: &mut Context<Self>) {
        cx.stop_propagation();
        if !self.editable || !matches!(self.active_tool(), Tool::Text | Tool::Select) {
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
        let Some(mut gesture) = self.gesture.take() else {
            return;
        };
        if ev.pressed_button != Some(MouseButton::Left) {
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
            Gesture::Pan { down, start } => {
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
    margin: Hsla,
    dot: Hsla,
}

fn paper(mode: AppThemeMode) -> Paper {
    // Paper stays light in both themes so saved dark ink reads; dark mode only takes the glare off.
    if mode.is_dark() {
        Paper {
            sheet: hex(0xe9e6de),
            rule: hex(0xb9c3d3),
            margin: hex(0xd9a0a0),
            dot: hex(0x9aa3b2),
        }
    } else {
        Paper {
            sheet: hex(0xfffdf6),
            rule: hex(0xd3dbe8),
            margin: hex(0xefb1b1),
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
fn paint_paper(
    bounds: Bounds<Pixels>,
    window: &mut Window,
    paint: &PagePaint,
    zoom: f32,
    look: Paper,
) {
    let (ox, oy): (f32, f32) = (bounds.origin.x.into(), bounds.origin.y.into());
    // Pixel-aligned lines and dots so the ruling stays crisp at any zoom.
    let mut rect = |x: f64, y: f64, w: f32, h: f32, c: Hsla| {
        let (sx, sy) = (
            (ox + x as f32 * zoom).round(),
            (oy + y as f32 * zoom).round(),
        );
        window.paint_quad(fill(
            Bounds::new(point(px(sx), px(sy)), size(px(w), px(h))),
            c,
        ));
    };
    let (w, h) = (paint.w, paint.h);
    let (sw, sh) = ((w as f32 * zoom).round(), (h as f32 * zoom).round());
    match paint.template {
        PageTemplate::Ruled => {
            let mut y = RULE_TOP;
            while y <= h - RULE_SPACING / 2.0 {
                rect(0.0, y, sw, 1.0, look.rule);
                y += RULE_SPACING;
            }
            rect(MARGIN_X, 0.0, 1.0, sh, look.margin);
        }
        PageTemplate::Grid => {
            let mut y = GRID_SPACING;
            while y < h - 0.5 {
                rect(0.0, y, sw, 1.0, look.rule);
                y += GRID_SPACING;
            }
            let mut x = GRID_SPACING;
            while x < w - 0.5 {
                rect(x, 0.0, 1.0, sh, look.rule);
                x += GRID_SPACING;
            }
        }
        PageTemplate::Dotted => {
            let d = (1.6 * zoom).max(1.5);
            let mut y = GRID_SPACING;
            while y < h - 0.5 {
                let mut x = GRID_SPACING;
                while x < w - 0.5 {
                    let (sx, sy) = (
                        (ox + x as f32 * zoom).round(),
                        (oy + y as f32 * zoom).round(),
                    );
                    window.paint_quad(
                        fill(
                            Bounds::new(
                                point(px(sx - d / 2.0), px(sy - d / 2.0)),
                                size(px(d), px(d)),
                            ),
                            look.dot,
                        )
                        .corner_radii(gpui_kit::Corners::all(px(d / 2.0))),
                    );
                    x += GRID_SPACING;
                }
                y += GRID_SPACING;
            }
        }
        PageTemplate::Blank | PageTemplate::Doc => {}
    }
    paint_strokes(bounds, window, &paint.highlights, zoom);
}

impl Render for NotebooksView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let mode = if Theme::global(cx).is_dark() {
            AppThemeMode::AshDark
        } else {
            AppThemeMode::Light
        };
        let p = palette(mode);
        if let Some(text) = self.pending_edit_text.take() {
            self.input.update(cx, |input, cx| {
                input.set_value(text, window, cx);
                input.focus(window, cx);
            });
        }
        if let Some(text) = self.pending_rename_text.take() {
            self.rename_input.update(cx, |input, cx| {
                input.set_value(text, window, cx);
                input.focus(window, cx);
            });
        }
        let sidebar = self.render_sidebar(p, cx);
        let main = self.render_main(p, mode, window, cx);
        div()
            .id("notebooks-surface")
            .test_support()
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
            .child(main)
    }
}

impl NotebooksView {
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
        bar = bar.child(undo).child(redo).child(self.ribbon_separator(p));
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
        bar = bar.child(add).child(self.ribbon_separator(p));
        bar = bar
            .child(
                self.ribbon_button("nb-zoom-out".into(), p, false, true)
                    .child(Icon::new(AssetIcon::Minus).xsmall())
                    .on_click(
                        cx.listener(|view, _, _, cx| view.set_zoom(view.zoom - ZOOM_STEP, cx)),
                    ),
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
                    .on_click(
                        cx.listener(|view, _, _, cx| view.set_zoom(view.zoom + ZOOM_STEP, cx)),
                    ),
            );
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
            let (open_id, rename_id, delete_id) = (nb.id.clone(), nb.id.clone(), nb.id.clone());
            let row = div()
                .id(format!("nb-row-{}", nb.id))
                .test_support()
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
                    Icon::new(AssetIcon::NotebookPen)
                        .xsmall()
                        .text_color(if active { p.accent_text } else { p.notebooks }),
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
                            view.select_notebook(&open_id, cx);
                        }))
                        .child(nb.title.clone())
                        .into_any_element()
                })
                .when(active && !renaming && self.editable, |this| {
                    this.child(
                        self.icon_button(
                            format!("nb-rename-{}", nb.id),
                            AssetIcon::Pencil,
                            p,
                            false,
                        )
                        .on_click(cx.listener(move |view, _, _, cx| {
                            view.begin_rename(&rename_id, cx);
                        })),
                    )
                    .child(
                        self.icon_button(
                            format!("nb-delete-{}", nb.id),
                            AssetIcon::Trash,
                            p,
                            armed,
                        )
                        .on_click(cx.listener(move |view, _, _, cx| {
                            view.press_delete(&delete_id, cx);
                        })),
                    )
                });
            list = list.child(row);
            if armed {
                list = list.child(
                    div()
                        .id(format!("nb-delete-hint-{}", nb.id))
                        .test_support()
                        .px(px(8.0))
                        .text_size(px(11.0))
                        .text_color(p.danger)
                        .child("Press delete again to remove this notebook and its pages."),
                );
            }
            if active {
                for (i, page) in self.state.pages.iter().enumerate() {
                    let page_active =
                        self.state.selection.page.as_deref() == Some(page.id.as_str());
                    let page_armed = self.delete_armed.as_deref() == Some(page.id.as_str());
                    let (open_page, delete_page) = (page.id.clone(), page.id.clone());
                    list = list.child(
                        div()
                            .id(format!("nb-page-row-{}", page.id))
                            .test_support()
                            .flex()
                            .items_center()
                            .gap(px(4.0))
                            .ml(px(14.0))
                            .px(px(6.0))
                            .h(px(26.0))
                            .rounded(px(6.0))
                            .bg(if page_active {
                                p.surface_3
                            } else {
                                p.surface_sidebar
                            })
                            .hover(|st| st.bg(p.surface_2))
                            .child(
                                div()
                                    .id(format!("nb-page-open-{}", page.id))
                                    .test_support()
                                    .flex_1()
                                    .min_w_0()
                                    .truncate()
                                    .cursor_pointer()
                                    .text_color(if page_active { p.text } else { p.text_2 })
                                    .on_click(cx.listener(move |view, _, _, cx| {
                                        view.select_page(&open_page, cx);
                                    }))
                                    .child(format!(
                                        "Page {} · {}",
                                        i + 1,
                                        template_label(page.template)
                                    )),
                            )
                            .when(page_active && self.editable, |this| {
                                this.child(
                                    self.icon_button(
                                        format!("nb-page-delete-{}", page.id),
                                        AssetIcon::Trash,
                                        p,
                                        page_armed,
                                    )
                                    .on_click(cx.listener(
                                        move |view, _, _, cx| {
                                            view.press_delete(&delete_page, cx);
                                        },
                                    )),
                                )
                            }),
                    );
                    if page_armed {
                        list = list.child(
                            div()
                                .id(format!("nb-page-delete-hint-{}", page.id))
                                .test_support()
                                .ml(px(14.0))
                                .px(px(8.0))
                                .text_size(px(11.0))
                                .text_color(p.danger)
                                .child("Press delete again to remove this page."),
                        );
                    }
                }
                if self.editable {
                    list = list.child(
                        div()
                            .id("nb-add-page")
                            .test_support()
                            .ml(px(14.0))
                            .px(px(6.0))
                            .h(px(26.0))
                            .rounded(px(6.0))
                            .cursor_pointer()
                            .flex()
                            .items_center()
                            .gap(px(6.0))
                            .text_color(p.text_3)
                            .hover(|st| st.bg(p.surface_2).text_color(p.text_2))
                            .on_click(cx.listener(|view, _, _, cx| view.add_page(cx)))
                            .child(Icon::new(AssetIcon::Plus).xsmall())
                            .child("Add page"),
                    );
                }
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
                            .child("Notebooks"),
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
            LoadState::Loading => self.centered("nb-loading", p, "Loading notebooks…"),
            LoadState::Failed(e) => self.centered(
                "nb-error",
                p,
                div()
                    .flex()
                    .flex_col()
                    .items_center()
                    .gap(px(10.0))
                    .child(
                        div()
                            .text_color(p.danger)
                            .child(format!("Could not load notebooks: {e}")),
                    )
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
                        Icon::new(AssetIcon::NotebookPen)
                            .large()
                            .text_color(p.notebooks),
                    )
                    .child(div().text_color(p.text).child("No notebooks yet"))
                    .when(self.editable, |this| {
                        this.child(
                            self.pill_button("nb-empty-create", "Create notebook", p)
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
            LoadState::Ready => self.render_pages(p, mode, window, cx),
        };
        let title = self
            .state
            .selected_notebook()
            .map_or("Notebooks".to_owned(), |n| n.title.clone());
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
                    })
                    .when(page_count > 0, |this| {
                        this.child(
                            self.icon_button("nb-prev-page", AssetIcon::ChevronLeft, p, false)
                                .on_click(cx.listener(|view, _, _, cx| view.step_page(-1, cx))),
                        )
                        .child(
                            div()
                                .id("nb-page-counter")
                                .text_color(p.text_2)
                                .child(format!("Page {page_no} of {page_count}")),
                        )
                        .child(
                            self.icon_button("nb-next-page", AssetIcon::ChevronRight, p, false)
                                .on_click(cx.listener(|view, _, _, cx| view.step_page(1, cx))),
                        )
                    }),
            )
            .when(show_ribbon, |this| this.child(self.render_ribbon(p, cx)))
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
            .py(px(crate::notebooks_model::PAGE_PAD))
            .flex()
            .flex_col()
            .items_center()
            .gap(px(crate::notebooks_model::PAGE_PAD));
        for i in 0..self.state.pages.len() {
            // Before the first layout nothing is known: paint the pages near the top.
            let near = if view > 0.0 {
                near_view(layout[i], y, view, PAINT_MARGIN)
            } else {
                i < 3
            };
            let paint = near.then(|| {
                paint_of(
                    &mut self.paint_cache,
                    &self.eraser.erased,
                    &self.state.pages[i],
                )
            });
            let card = self.render_page_card(&self.state.pages[i], paint, look, p, cx);
            column = column.child(card);
        }
        div()
            .id("nb-page-scroll")
            .test_support()
            .flex_1()
            .min_h_0()
            .overflow_scroll()
            .track_scroll(&self.scroll)
            .bg(p.bg_app)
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
            card = card.child(
                div()
                    .id(format!("nb-pan-layer-{}", page.id))
                    .test_support()
                    .absolute()
                    .size_full()
                    .cursor_grab()
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|view, ev: &MouseDownEvent, _, cx| {
                            view.pan_down(ev.position, cx)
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
                (cboard_core::scene::RichBlockKind::Heading, 1) => 22.0,
                (cboard_core::scene::RichBlockKind::Heading, 2) => 19.0,
                (cboard_core::scene::RichBlockKind::Heading, _) => 17.0,
                _ => 15.0,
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
                    this.cursor_text()
                        .hover(|st| st.bg(p.accent_soft.opacity(0.4)))
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(move |view, ev: &MouseDownEvent, _, cx| {
                                view.block_down(&pid, &bid, ev.position, cx);
                            }),
                        )
                })
                .child(if editing {
                    self.edit_field(text_color, cx)
                } else if text.is_empty() {
                    div()
                        .text_color(hex(0x8a8f98))
                        .child("Empty text box")
                        .into_any_element()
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
                    15.0,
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
            .min_h(px(22.0 * zoom))
            .px(px(4.0))
            .rounded(px(4.0))
            .border_1()
            .border_color(if editing {
                p.accent.opacity(0.55)
            } else {
                clear()
            })
            .text_size(px(size_px * zoom))
            .text_color(text_color)
            .when(heading, |this| this.font_weight(FontWeight::BOLD))
    }

    /// The borderless input of the text box being edited. Enter or leaving it saves; Escape drops
    /// the change.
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
