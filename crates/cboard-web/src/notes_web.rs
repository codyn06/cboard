//! Browser side of Unified Notes (#283): pages stacked by `layout_pages`, template backgrounds on a
//! canvas per page, one `contenteditable` per `RichBlock`, `beforeinput` mapped to scene ops and
//! batched to `POST scene/ops`, the `[[` picker on the graph query route, and live carets over
//! `/ws/scene/:id`. The logic lives in [`crate::notes`]; this file only touches the DOM.

use crate::icons::Icon;
use crate::model::SceneResponse;
use crate::notes::{
    add_block_ops, add_page_ops, apply_local, block_style_ops, block_texts, blocks_to_rerender,
    classify_after_load, create_notebook_ops, current_page, diff_edit, doc_outline, doc_page_width,
    fit_zoom, input_action, insert_link_ops, keeps_open, landed, merge_ops, nearest_block,
    notebooks, on_changed_hint, op_block, page_templates, pages_near_view, pages_of,
    pdf_import_url, pdf_page_url, picker_rows, picker_trigger, picker_url, rebase, render_html,
    replay_fetch_applies, replay_plan, split_ops, step_zoom, structural_after_flush, text_of,
    toggle_mark_ops, with_unsent, Batch, BlockStyle, HintStep, InputAction, Landed, ListGate,
    Notebook, NotesFilter, Outgoing, Page, SplitGate, BATCH_MS, LIST_DEBOUNCE_MS, NEAR_BLOCK_PX,
};
use crate::shell::{api_message, esc, retry_ms, write_failure, Fault, WriteFailure};
use crate::web::{fetch_json, sleep, window, write_body, write_json};
use crate::workspace_docs::{
    classify_workspace_error, display_rel_path, filter_entries, parse_workspace_docs,
    render_markdown, MdHeading, WorkspaceDocEntry, WorkspaceDocsState,
};
#[path = "ink_web.rs"]
mod ink_web;
use cboard_canvas::{layout_pages, template_lines, Aabb};
use cboard_core::presence::{CursorState, Ephemeral, SelectionState};
use cboard_core::scene::{PageTemplate, SceneOp};
use cboard_core::text::{scalar_to_utf16, utf16_to_scalar};
use ink_web::{InkState, Tool};
use leptos::prelude::*;
use serde_json::{json, Value};
use std::{
    cell::RefCell,
    collections::{HashMap, HashSet},
    rc::Rc,
};
use wasm_bindgen::{closure::Closure, JsCast};
use wasm_bindgen_futures::spawn_local;
use web_sys::{
    BinaryType, CanvasRenderingContext2d, Element, HtmlCanvasElement, HtmlElement,
    HtmlInputElement, InputEvent, KeyboardEvent, MessageEvent, MouseEvent, WebSocket,
};

/// Ephemeral frame tag (`cboard_sync::client::TAG_EPHEMERAL`).
const TAG_EPHEMERAL: u8 = 0x03;
/// Left margin of the page column in the scroll area on desktop.
const LEFT: f64 = 24.0;
/// Narrower outer page gutter on tablet and phone viewports.
const GUTTER_TABLET: f64 = 16.0;
const GUTTER_PHONE: f64 = 12.0;
/// Remote carets fade after this many ms without a frame (#283 S6).
const CARET_TTL_MS: f64 = 5000.0;
/// At most one caret frame per this many ms (the socket rate-limits ephemeral frames).
const CARET_EVERY_MS: f64 = 100.0;

struct Picker {
    el: HtmlElement,
    block: String,
    caret: usize,
}

struct Remote {
    el: HtmlElement,
    seen: f64,
}

/// A continuation after a fetch or a flush; the flag says whether it succeeded.
type Then = Box<dyn FnOnce(&Notes, bool)>;

/// How a text POST ended, with the ops it carried where they still matter.
enum Sent {
    Written,
    /// The positions no longer match the server's text.
    Stale(Outgoing),
    Refused(Vec<SceneOp>, String),
}

/// What [`Notes::send_text`] does next.
enum SendStep {
    Post,
    /// The last POST got no usable answer: read the server's text to see whether it was written.
    Check,
    /// The text changed under a notebook that is no longer open: place the typing on it again.
    Rebase,
}

/// A line break or join that has not settled after this long frees the editor again (#298 P1).
const SPLIT_WATCHDOG_MS: i32 = 8000;

pub(crate) struct State {
    root: HtmlElement,
    list_el: HtmlElement,
    status: RwSignal<String>,
    list: Vec<Notebook>,
    current: Option<String>,
    /// The notes tab showing (#311): the list shows its notebooks plus the open one.
    filter: RwSignal<NotesFilter>,
    /// `current` was opened before it was in `list` (a create or import reply): the first list
    /// that holds it decides whether it matches the tab.
    pending_classify: bool,
    /// Coalesces list reloads (#332).
    list_gate: ListGate,
    project: String,
    editable: bool,
    pages: Vec<Page>,
    boxes: Vec<Aabb>,
    focused: Option<String>,
    batch: Batch,
    /// The text ops being sent, kept until the server has them or refuses them.
    sending: Option<Outgoing>,
    /// `sending` failed and is being retried: typing goes on, structural edits are refused.
    retrying: bool,
    timer: Option<i32>,
    fetching: bool,
    refetch_again: bool,
    /// Continuations waiting for the next completed refetch (never dropped while one runs).
    after_fetch: Vec<Then>,
    /// One ops POST at a time, so positional ops reach the server in order.
    posting: bool,
    /// Continuations waiting for the batch they follow to be sent.
    after_flush: Vec<Then>,
    /// Blocks whose server text must replace the local one on the next reconcile, even when
    /// focused (their ops were rejected).
    force: HashSet<String>,
    /// #298 replay: set from a refused batch until its typing is re-applied; `flush()` holds.
    replaying: bool,
    /// Incremented when a fetch starts; each fetch captures its own value.
    fetch_gen: u64,
    /// `fetch_gen` at the refusal: only later fetches may finish the replay.
    replay_after: u64,
    /// Identifies the running replay, so a stale retry timer does nothing.
    replay_id: u64,
    /// The refused ops, and the ops queued on their blocks (taken out of the batch).
    replay_refused: Outgoing,
    replay_queued: Vec<SceneOp>,
    /// Typing whose replay was cut short by leaving its notebook: sent next, rebased.
    orphans: Vec<Outgoing>,
    /// The last notebook read hit the server's row cap: pen and eraser are off.
    truncated: bool,
    ink: InkState,
    /// Notebook zoom (1.0 = actual size); Documents always show at 1.0.
    zoom: f64,
    /// Left edge of the page column in layout px (pages are centred in the scroll area).
    origin_x: f64,
    /// What the page strip / outline were last built from (empty: rebuild).
    chrome_key: String,
    /// The margin ink of a Document is hidden (the view only: strokes stay saved).
    margin_hidden: bool,
    /// One line break in flight; editor input waits for it (#298 P1).
    split: SplitGate,
    split_timer: Option<i32>,
    /// A page click's new block is being created: further page clicks wait for it.
    creating_block: bool,
    /// The open notebook's starting tool was chosen (by its first page or by the user).
    tool_defaulted: bool,
    /// Incremented by every `open()`, so replies of an earlier view are told apart.
    open_gen: u64,
    peer: u64,
    last_caret: f64,
    remotes: HashMap<u64, Remote>,
    picker: Option<Picker>,
    ws: Option<WebSocket>,
    ws_state: WorkspaceDocsState,
    ws_query: String,
    ws_open_path: Option<String>,
    ws_open_headings: Vec<MdHeading>,
    ws_load_gen: u64,
    ws_file_gen: u64,
}

#[derive(Clone)]
pub(crate) struct Notes(Rc<RefCell<State>>);

thread_local! {
    static ACTIVE_NOTES: RefCell<Option<Notes>> = const { RefCell::new(None) };
    static PENDING_WS_DOC: RefCell<Option<String>> = const { RefCell::new(None) };
}

/// Re-centres open Notebook/Document pages after a sidebar collapse or expand.
pub(crate) fn relayout_open() {
    if let Some(n) = ACTIVE_NOTES.with(|c| c.borrow().clone()) {
        n.relayout();
        n.redraw_ink();
    }
}

/// Reloads Workspace Docs and Active Runs after Settings binds a repo root.
pub(crate) fn refresh_workspace_docs() {
    if let Some(n) = ACTIVE_NOTES.with(|c| c.borrow().clone()) {
        n.load_workspace_docs();
    }
}

/// Opens a repo-backed workspace `.md` file in the Documents read-only viewer.
pub(crate) fn open_workspace_doc(path: String) {
    if let Some(n) = ACTIVE_NOTES.with(|c| c.borrow().clone()) {
        n.open_workspace_doc_by_path(path);
    } else {
        PENDING_WS_DOC.with(|c| *c.borrow_mut() = Some(path));
    }
}

fn doc() -> web_sys::Document {
    window().document().expect("a document")
}

fn el(tag: &str, class: &str) -> HtmlElement {
    let e: HtmlElement = doc().create_element(tag).expect("element").unchecked_into();
    e.set_class_name(class);
    e
}

fn px(e: &HtmlElement, prop: &str, v: f64) {
    let _ = e.style().set_property(prop, &format!("{v}px"));
}

fn now() -> f64 {
    js_sys::Date::now()
}

/// Caret colour per peer.
fn colour(peer: u64) -> String {
    format!("hsl({} 70% 45%)", peer % 360)
}

/// The block element (`[data-block]`) containing `node`.
fn block_el_of(node: &web_sys::Node) -> Option<HtmlElement> {
    let e: Element = if node.node_type() == web_sys::Node::ELEMENT_NODE {
        node.clone().unchecked_into()
    } else {
        node.parent_element()?
    };
    e.closest("[data-block]")
        .ok()
        .flatten()
        .map(|e| e.unchecked_into())
}

/// UTF-16 offset of (`node`, `offset`) from the start of `block`.
fn offset_in(block: &HtmlElement, node: &web_sys::Node, offset: u32) -> Option<usize> {
    let r = doc().create_range().ok()?;
    r.select_node_contents(block).ok()?;
    r.set_end(node, offset).ok()?;
    Some(r.to_string().length() as usize)
}

/// The selection inside `block` as UTF-16 offsets (anchor, focus).
fn selection_in(block: &HtmlElement) -> Option<(usize, usize)> {
    let sel = window().get_selection().ok()??;
    let (a, f) = (sel.anchor_node()?, sel.focus_node()?);
    if !block.contains(Some(&a)) || !block.contains(Some(&f)) {
        return None;
    }
    Some((
        offset_in(block, &a, sel.anchor_offset())?,
        offset_in(block, &f, sel.focus_offset())?,
    ))
}

/// Puts the caret at UTF-16 offset `at` in `block`.
fn set_caret(block: &HtmlElement, at: usize) {
    let Ok(walker) = doc().create_tree_walker_with_what_to_show(block, 4 /* SHOW_TEXT */) else {
        return;
    };
    let mut left = at as u32;
    let Ok(range) = doc().create_range() else {
        return;
    };
    let mut placed = false;
    while let Ok(Some(n)) = walker.next_node() {
        let len = n
            .text_content()
            .map(|t| t.encode_utf16().count() as u32)
            .unwrap_or(0);
        if left <= len {
            let _ = range.set_start(&n, left);
            placed = true;
            break;
        }
        left -= len;
    }
    if !placed {
        let _ = range.select_node_contents(block);
        range.collapse_with_to_start(false);
    } else {
        range.collapse_with_to_start(true);
    }
    if let Ok(Some(sel)) = window().get_selection() {
        let _ = sel.remove_all_ranges();
        let _ = sel.add_range(&range);
    }
}

/// Ends a replay (done, given up, or its notebook closed).
fn clear_replay(s: &mut State) {
    s.replaying = false;
    s.replay_refused = Outgoing::default();
    s.replay_queued.clear();
}

/// Pen and eraser need the whole notebook; a capped (truncated) scene read turns them off.
fn too_large_for_ink() -> String {
    format!(
        "Notebook too large for ink (over {} scene rows)",
        cboard_core::scene::MAX_READ_ROWS
    )
}

impl Notes {
    pub(crate) fn start(
        root: HtmlElement,
        list_el: HtmlElement,
        status: RwSignal<String>,
        filter: RwSignal<NotesFilter>,
        project: String,
    ) -> Self {
        let peer = (js_sys::Math::random() * 9.0e15) as u64 + 1;
        let me = Notes(Rc::new(RefCell::new(State {
            root,
            list_el,
            status,
            list: Vec::new(),
            current: None,
            filter,
            pending_classify: false,
            list_gate: ListGate::default(),
            project,
            editable: false,
            pages: Vec::new(),
            boxes: Vec::new(),
            focused: None,
            batch: Batch::default(),
            sending: None,
            retrying: false,
            timer: None,
            fetching: false,
            refetch_again: false,
            after_fetch: Vec::new(),
            posting: false,
            after_flush: Vec::new(),
            force: HashSet::new(),
            replaying: false,
            fetch_gen: 0,
            replay_after: 0,
            replay_id: 0,
            replay_refused: Outgoing::default(),
            replay_queued: Vec::new(),
            orphans: Vec::new(),
            truncated: false,
            ink: InkState::default(),
            zoom: 1.0,
            chrome_key: String::new(),
            origin_x: LEFT,
            margin_hidden: false,
            split: SplitGate::default(),
            split_timer: None,
            creating_block: false,
            tool_defaulted: false,
            open_gen: 0,
            peer,
            last_caret: 0.0,
            remotes: HashMap::new(),
            picker: None,
            ws: None,
            ws_state: WorkspaceDocsState::Loading,
            ws_query: String::new(),
            ws_open_path: None,
            ws_open_headings: Vec::new(),
            ws_load_gen: 0,
            ws_file_gen: 0,
        })));
        ACTIVE_NOTES.with(|c| *c.borrow_mut() = Some(me.clone()));
        me.listen();
        me.connect();
        me.load_list();
        me.load_workspace_docs();
        if me.0.borrow().filter.get_untracked() == NotesFilter::Documents {
            if let Some(path) = PENDING_WS_DOC.with(|c| c.borrow_mut().take()) {
                me.open_workspace_doc_by_path(path);
            }
        }
        let tick = me.clone();
        let fade = Closure::<dyn FnMut()>::new(move || tick.fade_carets());
        let _ = window().set_interval_with_callback_and_timeout_and_arguments_0(
            fade.as_ref().unchecked_ref(),
            500,
        );
        fade.forget();
        me.refresh_chrome();
        me
    }

    /// Editing is allowed: the socket grants edit.
    fn can_edit(&self) -> bool {
        self.0.borrow().editable
    }

    fn status(&self, s: impl Into<String>) {
        self.0.borrow().status.set(s.into());
    }

    fn ops_url(&self) -> String {
        format!("/v1/projects/{}/scene/ops", self.0.borrow().project)
    }

    /// The notebook list (all rows: notebooks are roots, so they come first in depth order).
    /// Debounced: every caller within [`LIST_DEBOUNCE_MS`] shares one read (#332).
    pub(crate) fn load_list(&self) {
        if self.0.borrow_mut().list_gate.request() {
            self.arm_list_read();
        }
    }

    fn arm_list_read(&self) {
        let me = self.clone();
        let cb = Closure::once_into_js(move || {
            me.0.borrow_mut().list_gate.fire();
            me.read_list();
        });
        let _ = window().set_timeout_with_callback_and_timeout_and_arguments_0(
            cb.unchecked_ref(),
            LIST_DEBOUNCE_MS,
        );
    }

    fn read_list(&self) {
        let url = format!("/v1/projects/{}/scene", self.0.borrow().project);
        let me = self.clone();
        spawn_local(async move {
            match fetch_json("GET", &url, None, None)
                .await
                .and_then(|v| serde_json::from_value::<SceneResponse>(v).map_err(|e| e.to_string()))
            {
                Ok(resp) => {
                    let nbs = notebooks(&resp);
                    me.render_list(&nbs);
                    let close = {
                        let mut s = me.0.borrow_mut();
                        s.list = nbs;
                        let (close, pending) = classify_after_load(
                            &s.list,
                            s.current.as_deref(),
                            s.filter.get_untracked(),
                            s.pending_classify,
                        );
                        s.pending_classify = pending;
                        close
                    };
                    if close {
                        me.close();
                    }
                    me.refresh_chrome();
                }
                Err(e) => me.status(format!("Could not list notebooks: {}", api_message(&e))),
            }
            if me.0.borrow_mut().list_gate.done() {
                me.arm_list_read();
            }
        });
    }

    /// The notebook buttons (plain DOM: a Leptos `<For>` costs more wasm than this list is worth).
    fn render_list(&self, nbs: &[Notebook]) {
        let (lel, current, filter, query) = {
            let s = self.0.borrow();
            (
                s.list_el.clone(),
                s.current.clone(),
                s.filter.get_untracked(),
                s.ws_query.trim().to_ascii_lowercase(),
            )
        };
        lel.set_inner_html("");
        let icon = if filter == NotesFilter::Documents {
            Icon::Documents.svg(16)
        } else {
            Icon::Notebooks.svg(16)
        };
        // The open notebook stays listed even when it no longer matches (a remote edit changed its
        // first page), so it never loses its entry.
        let mut shown = 0usize;
        for nb in nbs.iter().filter(|nb| {
            let matches_tab = filter.shows(nb) || current.as_deref() == Some(nb.id.as_str());
            let matches_q = filter != NotesFilter::Documents
                || query.is_empty()
                || nb.title.to_ascii_lowercase().contains(&query);
            matches_tab && matches_q
        }) {
            shown += 1;
            let b = el(
                "button",
                if current.as_deref() == Some(nb.id.as_str()) {
                    "nb active"
                } else {
                    "nb"
                },
            );
            let _ = b.set_attribute("type", "button");
            b.set_inner_html(&format!(
                "<span class=\"icon\" aria-hidden=\"true\">{icon}</span><span class=\"name\">{}</span>",
                esc(&nb.title)
            ));
            let (me, id) = (self.clone(), nb.id.clone());
            let click = Closure::<dyn FnMut()>::new(move || {
                crate::shell_web::close_sheets();
                me.open(id.clone());
            });
            b.set_onclick(Some(click.as_ref().unchecked_ref()));
            click.forget();
            let _ = lel.append_child(&b);
        }
        if shown == 0 {
            let empty = el("div", "nb-empty");
            empty.set_text_content(Some(if filter == NotesFilter::Documents {
                if query.is_empty() {
                    "No documents yet"
                } else {
                    "No matching documents"
                }
            } else {
                "No notebooks yet"
            }));
            let _ = lel.append_child(&empty);
        }
    }

    pub(crate) fn load_workspace_docs(&self) {
        let (project, gen) = {
            let mut s = self.0.borrow_mut();
            s.ws_load_gen += 1;
            s.ws_state = WorkspaceDocsState::Loading;
            (s.project.clone(), s.ws_load_gen)
        };
        self.render_ws_sections();
        let me = self.clone();
        spawn_local(async move {
            let root_url = format!("/v1/projects/{project}/workspace");
            let state = match fetch_json("GET", &root_url, None, None).await {
                Ok(v) if v["root"].is_null() => WorkspaceDocsState::Unbound,
                Ok(_) => {
                    let url = format!("/v1/projects/{project}/workspace/docs");
                    match fetch_json("GET", &url, None, None).await {
                        Ok(v) => {
                            let (entries, truncated) = parse_workspace_docs(&v);
                            WorkspaceDocsState::Loaded { entries, truncated }
                        }
                        Err(e) => classify_workspace_error(&e),
                    }
                }
                Err(e) => classify_workspace_error(&e),
            };
            {
                let mut s = me.0.borrow_mut();
                if s.ws_load_gen != gen {
                    return;
                }
                s.ws_state = state;
            }
            me.render_ws_sections();
        });
    }

    fn render_ws_sections(&self) {
        let (root, state, query, open_path) = {
            let s = self.0.borrow();
            (
                s.root.clone(),
                s.ws_state.clone(),
                s.ws_query.clone(),
                s.ws_open_path.clone(),
            )
        };
        let Some(host) = root.closest(".notes").ok().flatten() else {
            return;
        };
        let Some(box_el) = host.query_selector(".ws-sections").ok().flatten() else {
            return;
        };
        let doc_icon = Icon::Documents.svg(16);
        let refresh_icon = Icon::Refresh.svg(14);
        let html = match &state {
            WorkspaceDocsState::Loading => format!(
                "<div class=\"ws-sep\"></div>\
                 <div class=\"ws-head\"><span>WORKSPACE DOCS</span><span class=\"ws-pill\">docs/</span>\
                 <button type=\"button\" class=\"icon-btn\" data-act=\"ws-refresh\" title=\"Refresh workspace docs\" aria-label=\"Refresh workspace docs\">{refresh_icon}</button></div>\
                 <div class=\"ws-empty\">Reading workspace…</div>"
            ),
            WorkspaceDocsState::Unbound => format!(
                "<div class=\"ws-sep\"></div>\
                 <div class=\"ws-head\"><span>WORKSPACE DOCS</span><span class=\"ws-pill\">docs/</span></div>\
                 <div class=\"ws-empty-card\">\
                 <div class=\"ws-empty-ic\" aria-hidden=\"true\">{}</div>\
                 <div class=\"ws-empty-title\">No workspace bound</div>\
                 <p>Bind a local git checkout to browse <code>docs/</code> and <code>.cboard/runs/</code>.</p>\
                 <button type=\"button\" class=\"ws-bind-btn\" data-act=\"open-ws-settings\">Bind workspace in Settings</button></div>",
                Icon::Folder.svg(18)
            ),
            WorkspaceDocsState::MissingRoot => format!(
                "<div class=\"ws-sep\"></div>\
                 <div class=\"ws-head\"><span>WORKSPACE DOCS</span><span class=\"ws-pill\">docs/</span></div>\
                 <div class=\"ws-empty-card\">\
                 <div class=\"ws-empty-ic\" aria-hidden=\"true\">{}</div>\
                 <div class=\"ws-empty-title\">Workspace folder missing</div>\
                 <p>The bound repository path no longer exists on disk.</p>\
                 <button type=\"button\" class=\"ws-bind-btn\" data-act=\"open-ws-settings\">Update path in Settings</button></div>",
                Icon::AlertTriangle.svg(18)
            ),
            WorkspaceDocsState::Error(msg) => format!(
                "<div class=\"ws-sep\"></div>\
                 <div class=\"ws-head\"><span>WORKSPACE DOCS</span><span class=\"ws-pill\">docs/</span></div>\
                 <div class=\"ws-empty-card\">\
                 <div class=\"ws-empty-title\">Could not load workspace docs</div>\
                 <p>{}</p>\
                 <button type=\"button\" class=\"ws-bind-btn\" data-act=\"ws-refresh\">Try again</button></div>",
                esc(msg)
            ),
            WorkspaceDocsState::Loaded { entries, truncated } => {
                let (docs, runs) = filter_entries(entries, &query);
                let row = |e: &WorkspaceDocEntry, run: bool| {
                    let active = open_path.as_deref() == Some(e.path.as_str());
                    let lead = if run {
                        "<span class=\"run-dot\" aria-hidden=\"true\"></span>".to_owned()
                    } else {
                        format!("<span class=\"icon\" aria-hidden=\"true\">{doc_icon}</span>")
                    };
                    format!(
                        "<button type=\"button\" class=\"nb{}\" data-ws-doc=\"{}\" title=\"{}\">{lead}<span class=\"name\">{}</span></button>",
                        if active { " active" } else { "" },
                        esc(&e.path),
                        esc(&e.title),
                        esc(display_rel_path(e)),
                    )
                };
                let docs_rows: String = if docs.is_empty() {
                    "<div class=\"ws-empty\">No markdown files under docs/</div>".to_owned()
                } else {
                    docs.iter().map(|e| row(e, false)).collect()
                };
                let runs_rows: String = if runs.is_empty() {
                    "<div class=\"ws-empty\">No active runs</div>".to_owned()
                } else {
                    runs.iter().map(|e| row(e, true)).collect()
                };
                let cap = if *truncated {
                    "<div class=\"ws-note\">Listing capped at 5,000 files</div>"
                } else {
                    ""
                };
                format!(
                    "<div class=\"ws-sep\"></div>\
                     <div class=\"ws-head\"><span>WORKSPACE DOCS</span><span class=\"ws-pill\">docs/</span>\
                     <button type=\"button\" class=\"icon-btn\" data-act=\"ws-refresh\" title=\"Refresh workspace docs\" aria-label=\"Refresh workspace docs\">{refresh_icon}</button></div>\
                     <div class=\"ws-list\">{docs_rows}</div>\
                     <div class=\"ws-sep\"></div>\
                     <div class=\"ws-head\"><span>ACTIVE RUNS</span><span class=\"ws-pill\">.cboard/runs</span></div>\
                     <div class=\"ws-list\">{runs_rows}</div>\
                     <div class=\"ws-note\">Live · not in git status</div>{cap}"
                )
            }
        };
        box_el.set_inner_html(&html);
    }

    pub(crate) fn open_workspace_doc_by_path(&self, path: String) {
        if self.0.borrow().filter.get_untracked() != NotesFilter::Documents {
            return;
        }
        self.close();
        let (project, gen, root) = {
            let mut s = self.0.borrow_mut();
            s.ws_open_path = Some(path.clone());
            s.ws_open_headings.clear();
            s.ws_file_gen += 1;
            (s.project.clone(), s.ws_file_gen, s.root.clone())
        };
        if let Some(host) = root.closest(".notes").ok().flatten() {
            let _ = host.class_list().add_1("ws-mode");
            if let Some(viewer) = host.query_selector(".ws-viewer").ok().flatten() {
                let _ = viewer.class_list().remove_1("hidden");
                viewer.set_inner_html("<div class=\"ws-loading\">Loading document…</div>");
            }
        }
        self.render_ws_sections();
        self.refresh_chrome();

        let encoded: String = js_sys::encode_uri_component(&path)
            .as_string()
            .unwrap_or_else(|| path.clone());
        let url = format!("/v1/projects/{project}/workspace/file?path={encoded}");
        let me = self.clone();
        spawn_local(async move {
            let res = fetch_json("GET", &url, None, None).await;
            let still_open = {
                let s = me.0.borrow();
                s.ws_file_gen == gen && s.ws_open_path.as_deref() == Some(path.as_str())
            };
            if !still_open {
                return;
            }
            let root = me.0.borrow().root.clone();
            let Some(host) = root.closest(".notes").ok().flatten() else {
                return;
            };
            let Some(viewer) = host.query_selector(".ws-viewer").ok().flatten() else {
                return;
            };
            match res {
                Ok(v) => {
                    let text = v["text"].as_str().unwrap_or_default();
                    let sha = v["sha256"].as_str().unwrap_or_default();
                    let short_sha: String = sha.chars().take(7).collect();
                    let (body_html, headings) = render_markdown(text);
                    me.0.borrow_mut().ws_open_headings = headings;
                    viewer.set_inner_html(&format!(
                        "<div class=\"ws-bar\">\
                         <span class=\"ws-path-label\">{}</span>\
                         <span class=\"ws-ro-chip\">{}<span>repo-backed · Read-only</span></span>\
                         <code class=\"ws-sha-chip\" title=\"SHA-256 {}\">{}</code>\
                         <div class=\"ws-bar-acts\">\
                         <button type=\"button\" class=\"ws-bar-btn\" data-act=\"ws-copy-path\" data-path=\"{}\">{}<span>Copy path</span></button>\
                         <button type=\"button\" class=\"ws-bar-btn\" data-act=\"ws-reload-file\">{}<span>Refresh</span></button>\
                         </div></div>\
                         <article class=\"ws-sheet\">{body_html}</article>",
                        esc(&path),
                        Icon::Lock.svg(13),
                        esc(sha),
                        esc(&short_sha),
                        esc(&path),
                        Icon::Copy.svg(14),
                        Icon::Refresh.svg(14),
                    ));
                    viewer.set_scroll_top(0);
                    me.refresh_chrome();
                }
                Err(e) => {
                    me.0.borrow_mut().ws_open_headings.clear();
                    viewer.set_inner_html(&format!(
                        "<div class=\"ws-loading\">\
                         <div class=\"ws-empty-title\">Could not read workspace file</div>\
                         <p>{}</p>\
                         <button type=\"button\" class=\"ws-bind-btn\" data-act=\"ws-reload-file\">Try again</button></div>",
                        esc(&api_message(&e))
                    ));
                    me.refresh_chrome();
                }
            }
        });
    }

    fn close_workspace_doc(&self) {
        let (had, root) = {
            let mut s = self.0.borrow_mut();
            let had = s.ws_open_path.take().is_some();
            s.ws_open_headings.clear();
            (had, s.root.clone())
        };
        if !had {
            return;
        }
        if let Some(host) = root.closest(".notes").ok().flatten() {
            let _ = host.class_list().remove_1("ws-mode");
            if let Some(viewer) = host.query_selector(".ws-viewer").ok().flatten() {
                let _ = viewer.class_list().add_1("hidden");
                viewer.set_inner_html("");
            }
        }
        self.render_ws_sections();
        self.refresh_chrome();
    }

    /// "New document" (`doc`) or "New notebook" (`ruled`). One counter numbers both, so titles
    /// can skip numbers.
    pub(crate) fn create_notebook(&self, template: PageTemplate) {
        let n = self.0.borrow().list.len() + 1;
        let name = if template == PageTemplate::Doc {
            "Document"
        } else {
            "Notebook"
        };
        let ops = create_notebook_ops(&format!("{name} {n}"), template);
        let me = self.clone();
        let filter = self.0.borrow().filter;
        let tab = filter.get_untracked();
        spawn_local(async move {
            match write_json("POST", &me.ops_url(), Some(&ops)).await {
                Ok(r) => {
                    let id = r["created"][0]["node_id"].as_str().map(str::to_owned);
                    // The socket's `changed` also reloads the list; the debounce (#332) joins the two
                    // into one read, and this call still lists the notebook while the socket is down.
                    me.load_list();
                    // The tab changed while the create was in flight: list it, do not open it there.
                    if filter.get_untracked() != tab {
                        return;
                    }
                    if let Some(id) = id {
                        me.open(id);
                    }
                }
                Err(e) => me.status(format!("Could not create a notebook: {}", api_message(&e))),
            }
        });
    }

    /// "+ Page": a page of the template picked in the toolbar (Notebooks) or a typed page (Documents).
    pub(crate) fn add_page(&self, template: PageTemplate) {
        let Some(nb) = self.0.borrow().current.clone() else {
            return;
        };
        let tab = self.0.borrow().filter.get_untracked();
        // Each tab adds only its own kind of page (UI rule, #316).
        if !page_templates(tab).contains(&template) {
            return;
        }
        self.post(add_page_ops(&nb, template), |_, _| {});
    }

    fn template_choice(&self) -> PageTemplate {
        let tab = self.0.borrow().filter.get_untracked();
        let fallback = page_templates(tab)[0];
        let host = self.0.borrow().root.closest(".notes").ok().flatten();
        host.and_then(|h| h.query_selector("select.tpl").ok().flatten())
            .map(|s| s.unchecked_into::<web_sys::HtmlSelectElement>().value())
            .and_then(|v| PageTemplate::parse(&v))
            .filter(|t| page_templates(tab).contains(t))
            .unwrap_or(fallback)
    }

    /// The H1 to H3, list and quote buttons: restyle the focused block (a repeat toggles back).
    pub(crate) fn set_style(&self, style: BlockStyle) {
        let Some(id) = self.0.borrow().focused.clone() else {
            self.status("Click in the text first");
            return;
        };
        let Some(b) = self.block(&id) else { return };
        let ops: Vec<SceneOp> =
            serde_json::from_value(block_style_ops(&b, style)).unwrap_or_default();
        let caret = scalar_to_utf16(&text_of(&b.spans), usize::MAX);
        self.structural(ops, "Could not change the block", move |_| {
            Some((id, caret))
        });
    }

    pub(crate) fn set_zoom(&self, z: f64) {
        self.0.borrow_mut().zoom = z;
        self.relayout();
        self.redraw_ink();
    }

    pub(crate) fn zoom_by(&self, dir: i32) {
        let z = step_zoom(self.zoom(), dir);
        self.set_zoom(z);
    }

    /// Fit width: the widest page across the scroll area.
    pub(crate) fn fit_width(&self) {
        let (root, widest) = {
            let s = self.0.borrow();
            (
                s.root.clone(),
                s.pages.iter().fold(0.0_f64, |m, p| m.max(p.w)),
            )
        };
        let avail = f64::from(root.client_width()) - 2.0 * LEFT;
        self.set_zoom(fit_zoom(avail, widest));
    }

    pub(crate) fn toggle_margin_ink(&self) {
        let (hidden, tool) = {
            let mut s = self.0.borrow_mut();
            s.margin_hidden = !s.margin_hidden;
            (s.margin_hidden, s.ink.tool)
        };
        // Hidden ink cannot be drawn on: a drawing tool gives way to text.
        if hidden && tool != Tool::Text {
            self.set_tool(Tool::Text);
        }
        self.sync_tool_ui();
        self.refresh_chrome();
    }

    /// Scrolls to layout y (a thumbnail click) or to a block (an outline click).
    pub(crate) fn scroll_to_page(&self, i: usize) {
        let (root, y, z) = {
            let s = self.0.borrow();
            let Some(b) = s.boxes.get(i) else { return };
            (s.root.clone(), b.min.y + LEFT, self.zoom())
        };
        root.set_scroll_top((y * z) as i32 - 8);
        self.refresh_chrome();
    }

    pub(crate) fn scroll_to_block(&self, id: &str) {
        let root = self.0.borrow().root.clone();
        if let Some(e) = root
            .query_selector(&format!("[data-block=\"{id}\"]"))
            .ok()
            .flatten()
        {
            e.scroll_into_view();
        }
    }

    /// Everything outside the pages that follows the open notebook: the Notebooks' page strip,
    /// zoom bar and indicator, the Documents' outline and margin-ink panel, and the write gates.
    pub(crate) fn refresh_chrome(&self) {
        // What the lists are built from: read under the borrow without cloning the pages, and
        // compared with the last build so a keystroke that changes none of it rebuilds nothing.
        let (root, filter, hidden, outline, dims, has_any, ws_open, ws_headings) = {
            let s = self.0.borrow();
            let filter = s.filter.get_untracked();
            let docs = filter == NotesFilter::Documents;
            let has_any = s.list.iter().any(|nb| filter.shows(nb));
            (
                s.root.clone(),
                filter,
                s.margin_hidden,
                docs.then(|| doc_outline(&s.pages)),
                (!docs).then(|| {
                    s.pages
                        .iter()
                        .map(|p| (p.w as i64, p.h as i64))
                        .collect::<Vec<_>>()
                }),
                has_any,
                s.ws_open_path.clone(),
                s.ws_open_headings.clone(),
            )
        };
        let open = self.0.borrow().current.is_some();
        let ws_is_open = ws_open.is_some();
        let key = format!(
            "{filter:?}{hidden}{open}{has_any}{outline:?}{dims:?}{ws_open:?}{ws_headings:?}"
        );
        let unchanged = std::mem::replace(&mut self.0.borrow_mut().chrome_key, key.clone()) == key;
        let Some(host) = root.closest(".notes").ok().flatten() else {
            return;
        };
        let find = |sel: &str| -> Option<HtmlElement> {
            host.query_selector(sel)
                .ok()
                .flatten()
                .map(|e| e.unchecked_into())
        };
        if let Some(title) = find(".nbtitle") {
            title.set_text_content(Some(if filter == NotesFilter::Documents {
                "DOCUMENTS"
            } else {
                "NOTEBOOKS"
            }));
        }
        if let Some(empty) = find(".notes-empty") {
            let _ = empty
                .class_list()
                .toggle_with_force("hidden", open || ws_is_open);
            if !open && !ws_is_open && !unchanged {
                let html = if filter == NotesFilter::Documents {
                    let (t, sub) = if has_any {
                        (
                            "Select a document",
                            "Pick a document from the sidebar, or create a new one.",
                        )
                    } else {
                        (
                            "Start a document",
                            "Write structured notes with headings, graph links, and margin ink.",
                        )
                    };
                    format!(
                        "<div class=\"empty-card\"><div class=\"empty-icon\" aria-hidden=\"true\">{}</div>\
                         <div class=\"empty-title\">{t}</div><p>{sub}</p>\
                         <div class=\"empty-actions\"><button type=\"button\" class=\"primary\" data-act=\"new-doc\" data-write>New document</button></div></div>",
                        Icon::Documents.svg(22)
                    )
                } else {
                    let (t, sub) = if has_any {
                        (
                            "Select a notebook",
                            "Pick a notebook from the sidebar, or start a new one.",
                        )
                    } else {
                        (
                            "Start a notebook",
                            "Sketch, write, or import a PDF onto ruled, grid, or blank pages.",
                        )
                    };
                    format!(
                        "<div class=\"empty-card\"><div class=\"empty-icon\" aria-hidden=\"true\">{}</div>\
                         <div class=\"empty-title\">{t}</div><p>{sub}</p>\
                         <div class=\"empty-actions\"><button type=\"button\" class=\"primary\" data-act=\"new-notebook\" data-write>New notebook</button>\
                         <button type=\"button\" data-act=\"import-pdf\" data-write>Import PDF…</button></div></div>",
                        Icon::Notebooks.svg(22)
                    )
                };
                empty.set_inner_html(&html);
            }
        }
        if filter == NotesFilter::Documents {
            let o = outline.unwrap_or_default();
            if let (false, Some(list)) = (unchanged, find(".olist")) {
                list.set_inner_html("");
                if ws_is_open {
                    for h in &ws_headings {
                        let b = el("button", &format!("o l{}", h.level));
                        b.set_text_content(Some(&h.text));
                        let _ = b.set_attribute("data-md-goto", &h.id);
                        let _ = list.append_child(&b);
                    }
                    if ws_headings.is_empty() {
                        let e = el("div", "empty");
                        e.set_text_content(Some("No headings yet"));
                        let _ = list.append_child(&e);
                    }
                } else {
                    for h in &o.headings {
                        let b = el("button", &format!("o l{}", h.level));
                        b.set_text_content(Some(&h.title));
                        let _ = b.set_attribute("data-goto", &h.block);
                        let _ = list.append_child(&b);
                    }
                    if o.headings.is_empty() {
                        let e = el("div", "empty");
                        e.set_text_content(Some(if open {
                            "No headings yet"
                        } else {
                            "Open a document to see its outline."
                        }));
                        let _ = list.append_child(&e);
                    }
                }
            }
            if let (false, Some(list)) = (unchanged, find(".mlist")) {
                list.set_inner_html("");
                if ws_is_open {
                    let e = el("div", "empty");
                    e.set_text_content(Some("Read-only workspace file"));
                    let _ = list.append_child(&e);
                } else {
                    let marks = |n: usize| format!("{n} mark{}", if n == 1 { "" } else { "s" });
                    let row = |title: &str, n: usize| {
                        let r = el("div", if n == 0 { "m none" } else { "m" });
                        let t = el("span", "t");
                        t.set_text_content(Some(title));
                        let c = el("span", "c");
                        c.set_text_content(Some(&marks(n)));
                        let _ = r.append_child(&t);
                        let _ = r.append_child(&c);
                        let _ = list.append_child(&r);
                    };
                    if o.intro_marks > 0 {
                        row("Before the first heading", o.intro_marks);
                    }
                    for h in &o.headings {
                        row(&h.title, h.marks);
                    }
                    if o.intro_marks == 0 && o.headings.is_empty() && open {
                        let e = el("div", "empty");
                        e.set_text_content(Some("No margin marks yet."));
                        let _ = list.append_child(&e);
                    }
                }
            }
            if let Some(t) = find("[data-act=\"margin-toggle\"]") {
                let icon = if hidden {
                    Icon::EyeOff.svg(15)
                } else {
                    Icon::Eye.svg(15)
                };
                let label = format!(
                    "Margin ink: {} · {}",
                    if hidden { "Hidden" } else { "Shown" },
                    if o.total_marks() == 1 {
                        "1 mark".to_owned()
                    } else {
                        format!("{} marks", o.total_marks())
                    }
                );
                t.set_inner_html(&format!("{icon}<span>{label}</span>"));
            }
        } else if let (false, Some(list)) = (unchanged, find(".tlist")) {
            list.set_inner_html("");
            for (i, (w, h)) in dims.unwrap_or_default().into_iter().enumerate() {
                let b = el("button", "thumb");
                let _ = b.set_attribute("data-thumb", &i.to_string());
                let h = (64.0 * h as f64 / (w as f64).max(1.0)).clamp(40.0, 110.0);
                px(&b, "height", h);
                b.set_text_content(Some(&(i + 1).to_string()));
                let _ = list.append_child(&b);
            }
        }
        self.refresh_page_indicator();
        self.sync_tool_ui();
    }

    /// "Page N of M", the zoom label and the active thumbnail; cheap enough for every scroll.
    pub(crate) fn refresh_page_indicator(&self) {
        let (root, boxes, n) = {
            let s = self.0.borrow();
            (s.root.clone(), s.boxes.clone(), s.pages.len())
        };
        let Some(host) = root.closest(".notes").ok().flatten() else {
            return;
        };
        let z = self.zoom();
        let cur = current_page(
            &boxes,
            f64::from(root.scroll_top()) / z - LEFT,
            f64::from(root.client_height()) / z,
        );
        if let Some(e) = host.query_selector(".pageof").ok().flatten() {
            e.set_text_content(Some(&match cur {
                Some(i) => format!("Page {} of {n}", i + 1),
                None => format!("{n} page{}", if n == 1 { "" } else { "s" }),
            }));
        }
        if let Some(e) = host.query_selector(".zlabel").ok().flatten() {
            e.set_text_content(Some(&format!("{}%", (z * 100.0).round())));
        }
        if let Ok(list) = host.query_selector_all(".thumb") {
            for i in 0..list.length() {
                if let Some(e) = list.item(i).and_then(|e| e.dyn_into::<Element>().ok()) {
                    let on = Some(i as usize) == cur;
                    let _ = e.class_list().toggle_with_force("active", on);
                }
            }
        }
    }

    pub(crate) fn open(&self, id: String) {
        self.close_workspace_doc();
        self.blur_editor();
        {
            let mut s = self.0.borrow_mut();
            s.pending_classify = !s.list.iter().any(|nb| nb.id == id);
            s.current = Some(id);
        }
        self.leave();
        self.refetch();
    }

    /// Clears the page area (no notebook open): a tab switch away from a notebook it does not list.
    fn close(&self) {
        if self.0.borrow().current.is_none() {
            return;
        }
        self.blur_editor();
        {
            let mut s = self.0.borrow_mut();
            s.current = None;
            s.pending_classify = false;
        }
        self.leave();
    }

    /// Re-renders the list for the tab now showing and clears the page area when the open notebook
    /// is not one of its notebooks. Only tab changes call this; list reloads never close a notebook.
    pub(crate) fn apply_filter(&self) {
        if self.0.borrow().filter.get_untracked() != NotesFilter::Documents {
            self.close_workspace_doc();
        }
        let nbs = self.0.borrow().list.clone();
        self.render_list(&nbs);
        self.render_ws_sections();
        // The sidebar heading and surface parts follow the tab even with nothing open.
        self.refresh_chrome();
        let close = {
            let s = self.0.borrow();
            !keeps_open(&s.list, s.current.as_deref(), s.filter.get_untracked())
        };
        if close {
            self.close();
        }
    }

    /// Blurs a focused block first, as a click elsewhere would, so its `focusout` handler sees the
    /// notebook being left (a tab switch from the keyboard or script does not move focus).
    fn blur_editor(&self) {
        let root = self.0.borrow().root.clone();
        let focused = doc()
            .active_element()
            .filter(|a| root.contains(Some(a)))
            .and_then(|a| a.dyn_into::<HtmlElement>().ok());
        if let Some(a) = focused {
            let _ = a.blur();
        }
    }

    /// Drops the page area and every piece of state of the notebook being left (shared by `open`
    /// and `close`). Pending typing in `batch` stays for the flush timer, as before.
    fn leave(&self) {
        let root = self.0.borrow().root.clone();
        // Outside any borrow: removing a focused block fires `focusout` at once, and its handler
        // borrows this state.
        root.set_inner_html("");
        {
            let mut s = self.0.borrow_mut();
            // The carets lived in the cleared container; new frames recreate them.
            s.remotes.clear();
        }
        let nbs = self.0.borrow().list.clone();
        self.render_list(&nbs);
        {
            let mut s = self.0.borrow_mut();
            s.pages.clear();
            s.focused = None;
            s.after_fetch.clear();
            s.truncated = false;
            s.force.clear();
            s.ink.reset();
            // A pending replay belongs to the notebook being left: its typing goes out without the
            // view.
            if s.replaying {
                let mut held = std::mem::take(&mut s.replay_refused);
                held.ops.append(&mut s.replay_queued);
                s.orphans.push(held);
            }
            clear_replay(&mut s);
            // A split or block create still in flight belongs to the notebook being left.
            s.split.reset();
            if let Some(t) = s.split_timer.take() {
                window().clear_timeout_with_handle(t);
            }
            s.creating_block = false;
            // Not through `set_tool`, which records a user choice: a pen carried over from the
            // last notebook must not ink this one before its first page decides the tool.
            s.ink.tool = Tool::Text;
            s.tool_defaulted = false;
            s.open_gen += 1;
            s.zoom = 1.0;
            s.chrome_key.clear();
            // Dropped keystrokes of the notebook being left; other messages stay visible.
            if s.status.get_untracked() == "Saving…" {
                s.status.set(String::new());
            }
        }
        self.sync_tool_ui();
        self.refresh_chrome();
        if !self.0.borrow().orphans.is_empty() {
            self.flush(None);
        }
    }

    /// Sends ops now (structural edits); `then` gets the reply and this shell.
    fn post(&self, ops: Value, then: impl FnOnce(&Notes, Value) + 'static) {
        self.post_result(ops, move |me, r| match r {
            Ok(v) => then(me, v),
            Err(e) => me.status(format!("Edit refused: {}", api_message(&e))),
        });
    }

    /// Like [`Self::post`], but `then` also gets failures (ink saves and deletes need them).
    fn post_result(&self, ops: Value, then: impl FnOnce(&Notes, Result<Value, String>) + 'static) {
        let me = self.clone();
        spawn_local(async move {
            let r = write_json("POST", &me.ops_url(), Some(&ops)).await;
            then(&me, r);
            me.refetch();
        });
    }

    fn schedule_flush(&self) {
        if self.0.borrow().timer.is_some() {
            return;
        }
        let me = self.clone();
        let cb = Closure::once_into_js(move || {
            me.0.borrow_mut().timer = None;
            me.flush(None);
        });
        let id = window()
            .set_timeout_with_callback_and_timeout_and_arguments_0(cb.unchecked_ref(), BATCH_MS)
            .ok();
        self.0.borrow_mut().timer = id;
    }

    /// Sends the batch; `then` runs after the server answered (or at once when nothing is pending).
    /// One POST is in flight at a time: ops typed meanwhile wait in the batch and go next. During
    /// an outage or a replay `then` fails at once: its positions would be stale by the time it ran.
    fn flush(&self, then: Option<Then>) {
        let held = {
            let s = self.0.borrow();
            s.retrying || s.replaying
        };
        let then = match then {
            Some(f) if held => return f(self, false),
            t => t,
        };
        let (out, step, waiters) = {
            let mut s = self.0.borrow_mut();
            if let Some(f) = then {
                s.after_flush.push(f);
            }
            if let Some(t) = s.timer.take() {
                window().clear_timeout_with_handle(t);
            }
            if s.posting || s.replaying {
                // The running POST flushes again when it ends; a replay flushes when it is done.
                return;
            }
            let (out, step) = match s.orphans.pop() {
                Some(o) => (o, SendStep::Rebase),
                None => (s.batch.take(), SendStep::Post),
            };
            s.posting = !out.ops.is_empty();
            s.sending = s.posting.then(|| out.clone());
            // What is not in this POST goes next, and the waiters follow all of it.
            let waiters = if s.batch.is_empty() && s.orphans.is_empty() {
                std::mem::take(&mut s.after_flush)
            } else {
                Vec::new()
            };
            (out, step, waiters)
        };
        if out.ops.is_empty() {
            for f in waiters {
                f(self, true);
            }
            return;
        }
        let me = self.clone();
        spawn_local(async move {
            let mut waiters = waiters;
            let sent = me.send_text(out, step, &mut waiters).await;
            {
                let mut s = me.0.borrow_mut();
                s.posting = false;
                s.sending = None;
                s.retrying = false;
            }
            let ok = matches!(sent, Sent::Written);
            match sent {
                // Reconcile after the flush: blocks without pending ops take the server's text.
                Sent::Written => me.refetch(),
                // Positions went stale (a remote edit landed first): the whole batch was refused.
                // The ops queued on those blocks are held with it, the server's text is taken,
                // and the typing is re-applied once a fetch that started after the refusal is in.
                Sent::Stale(out) => {
                    let blocks = out.blocks();
                    me.status("Someone edited the same text; re-applying your typing…");
                    let (id, early) = {
                        let mut s = me.0.borrow_mut();
                        let queued = s.batch.take_blocks(&blocks);
                        s.force.extend(blocks);
                        s.replaying = true;
                        // A line break in flight must not focus over the replayed text.
                        s.split.bump();
                        s.replay_id += 1;
                        s.replay_after = s.fetch_gen;
                        s.replay_refused = out;
                        s.replay_queued = queued;
                        // Structural ops queued before the refusal were built from text the
                        // replay replaces: they fail like the refused flush's own waiters.
                        (s.replay_id, std::mem::take(&mut s.after_flush))
                    };
                    for f in early {
                        f(&me, false);
                    }
                    me.refetch_then_ok(move |me, ok| me.replay_step(id, ok, 0));
                }
                Sent::Refused(ops, e) => {
                    me.status(format!("Edit refused: {}", api_message(&e)));
                    let blocks = ops.iter().filter_map(op_block).map(str::to_owned);
                    me.0.borrow_mut().force.extend(blocks);
                    me.refetch();
                }
            }
            for f in waiters {
                f(&me, ok);
            }
            let more = {
                let s = me.0.borrow();
                !s.batch.is_empty() || !s.orphans.is_empty() || !s.after_flush.is_empty()
            };
            if more {
                me.flush(None);
            }
        });
    }

    /// POSTs `out` until the server has it or refuses the edit itself. Any other failure (no
    /// answer, 5xx, signed out) keeps the typing and retries with backoff; after a POST that may
    /// have been written, the server's text is read first so nothing is inserted twice.
    /// `waiters` fail at the first retry.
    async fn send_text(
        &self,
        mut out: Outgoing,
        mut step: SendStep,
        waiters: &mut Vec<Then>,
    ) -> Sent {
        let url = self.ops_url();
        let mut attempt = 0;
        loop {
            let err = match step {
                SendStep::Post => {
                    let body = serde_json::to_value(&out.ops).unwrap_or(Value::Null);
                    let Err(e) = write_json("POST", &url, Some(&body)).await else {
                        break;
                    };
                    match write_failure(&e) {
                        WriteFailure::Refused if !e.contains("INVALID_RANGE") => {
                            return Sent::Refused(out.ops, e)
                        }
                        WriteFailure::Refused if self.left(&out) => {
                            step = SendStep::Rebase;
                            continue;
                        }
                        WriteFailure::Refused => return Sent::Stale(out),
                        WriteFailure::Unknown => step = SendStep::Check,
                        WriteFailure::NotWritten => {}
                    }
                    e
                }
                SendStep::Check => match self.server_texts(&out).await {
                    Ok(texts) => match landed(&out, &texts) {
                        Landed::Yes => break,
                        Landed::No => {
                            step = SendStep::Post;
                            continue;
                        }
                        Landed::Unclear if self.left(&out) => {
                            step = SendStep::Rebase;
                            continue;
                        }
                        Landed::Unclear => return Sent::Stale(out),
                    },
                    Err(e) => e,
                },
                SendStep::Rebase => match self.server_texts(&out).await {
                    Ok(texts) => {
                        let mut s = self.0.borrow_mut();
                        let blocks = out.blocks();
                        let queued = s.batch.take_blocks(&blocks);
                        s.force.extend(blocks);
                        out = rebase(&out, &queued, &texts);
                        if out.ops.is_empty() {
                            break;
                        }
                        s.sending = Some(out.clone());
                        step = SendStep::Post;
                        continue;
                    }
                    Err(e) => e,
                },
            };
            // A read refused for good (the project is gone) ends the retries too.
            if !matches!(step, SendStep::Post) && write_failure(&err) == WriteFailure::Refused {
                return Sent::Refused(out.ops, err);
            }
            if attempt == 0 {
                let early = {
                    let mut s = self.0.borrow_mut();
                    s.retrying = true;
                    std::mem::take(&mut s.after_flush)
                };
                for f in waiters.drain(..).chain(early) {
                    f(self, false);
                }
            }
            self.status(format!(
                "Not saved yet, your typing is kept and retried: {}",
                api_message(&err)
            ));
            sleep(retry_ms(attempt)).await;
            attempt += 1;
        }
        if attempt > 0 {
            self.status("Saved");
        }
        Sent::Written
    }

    /// Whether some of `out` belongs to a notebook that is not the open one.
    fn left(&self, out: &Outgoing) -> bool {
        let s = self.0.borrow();
        out.bases
            .values()
            .any(|b| s.current.as_ref() != Some(&b.notebook))
    }

    /// The server's text of every block in the notebooks `out` edits.
    async fn server_texts(&self, out: &Outgoing) -> Result<HashMap<String, String>, String> {
        let notebooks: HashSet<&str> = out.bases.values().map(|b| b.notebook.as_str()).collect();
        let mut texts = HashMap::new();
        for nb in notebooks {
            texts.extend(block_texts(&self.read_pages(nb).await?));
        }
        Ok(texts)
    }

    /// The server's pages of notebook `nb`, without touching the view.
    async fn read_pages(&self, nb: &str) -> Result<Vec<Page>, String> {
        let url = format!("/v1/projects/{}/scene?root={nb}", self.0.borrow().project);
        let v = fetch_json("GET", &url, None, None).await?;
        let resp: SceneResponse = serde_json::from_value(v).map_err(|e| e.to_string())?;
        Ok(pages_of(&resp, nb))
    }

    /// Continues the replay of refusal `after` once a fetch ended. On success the held typing is
    /// re-inserted at the start of the refused run (clamped to the server text) and the batch is
    /// flushed. A failed fetch is retried with backoff for as long as the notebook is open; leaving
    /// it hands the typing to `orphans`.
    fn replay_step(&self, id: u64, ok: bool, attempt: u32) {
        let live = move |me: &Notes| {
            let s = me.0.borrow();
            s.replaying && s.replay_id == id
        };
        if !live(self) {
            return; // Handed over by `leave`.
        }
        if !ok {
            self.status("Not saved yet, your typing is kept and retried");
            let me = self.clone();
            let cb = Closure::once_into_js(move || {
                if live(&me) {
                    me.refetch_then_ok(move |me, ok| me.replay_step(id, ok, attempt + 1));
                }
            });
            let _ = window().set_timeout_with_callback_and_timeout_and_arguments_0(
                cb.unchecked_ref(),
                retry_ms(attempt),
            );
            return;
        }
        let plan = {
            let s = self.0.borrow();
            replay_plan(&s.replay_refused.ops, &s.replay_queued)
        };
        for (block, at, text) in plan {
            let Some((len, _)) = self.block_len_el(&block) else {
                continue;
            };
            let at = at.min(len);
            self.local_ops(
                &block,
                vec![SceneOp::EditText {
                    node: block.clone(),
                    pos: at,
                    delete: 0,
                    insert: text.clone(),
                }],
                at + text.chars().count(),
            );
        }
        clear_replay(&mut self.0.borrow_mut());
        self.status("Someone edited the same text; your typing was re-applied.");
        self.flush(None);
    }

    fn block(&self, id: &str) -> Option<crate::notes::Block> {
        self.0
            .borrow()
            .pages
            .iter()
            .flat_map(|p| p.blocks.iter())
            .find(|b| b.id == id)
            .cloned()
    }

    fn block_len_el(&self, id: &str) -> Option<(usize, Option<HtmlElement>)> {
        let b = self.block(id)?;
        let el = self
            .0
            .borrow()
            .root
            .query_selector(&format!("[data-block=\"{id}\"]"))
            .ok()
            .flatten()
            .map(|e| e.unchecked_into());
        Some((text_of(&b.spans).chars().count(), el))
    }

    /// Applies ops to the local model and DOM, batches them, and puts the caret at `caret`.
    fn local_ops(&self, block: &str, ops: Vec<SceneOp>, caret: usize) {
        if ops.is_empty() {
            return;
        }
        let html_and_text = {
            let mut s = self.0.borrow_mut();
            let s = &mut *s;
            let nb = s.current.as_deref().unwrap_or_default();
            let mut out = None;
            for p in &mut s.pages {
                if let Some(b) = p.blocks.iter_mut().find(|b| b.id == block) {
                    s.batch.base(block, nb, || text_of(&b.spans));
                    b.spans = apply_local(&b.spans, block, &ops);
                    out = Some((render_html(&b.spans), text_of(&b.spans)));
                }
            }
            s.batch.push(ops);
            out
        };
        if let Some((html, text)) = html_and_text {
            if let Some((_, Some(el))) = self.block_len_el(block) {
                el.set_inner_html(&html);
                set_caret(&el, scalar_to_utf16(&text, caret));
            }
        }
        self.schedule_flush();
        self.relayout();
    }

    fn refetch(&self) {
        self.refetch_then(|_| {});
    }

    /// Reloads the open notebook and reconciles the DOM; `then` runs after a fetch that started
    /// after this call (a running fetch is followed by one more, never dropped).
    fn refetch_then(&self, then: impl FnOnce(&Notes) + 'static) {
        self.refetch_then_ok(move |me, _| then(me));
    }

    /// Like [`Self::refetch_then`]; `then` also learns whether the fetch succeeded. With no
    /// notebook open `then` is dropped.
    fn refetch_then_ok(&self, then: impl FnOnce(&Notes, bool) + 'static) {
        let (nb, gen, waiters) = {
            let mut s = self.0.borrow_mut();
            let Some(nb) = s.current.clone() else {
                return;
            };
            s.after_fetch.push(Box::new(then));
            if s.fetching {
                s.refetch_again = true;
                return;
            }
            s.fetching = true;
            s.fetch_gen += 1;
            (nb, s.fetch_gen, std::mem::take(&mut s.after_fetch))
        };
        let url = format!("/v1/projects/{}/scene?root={nb}", self.0.borrow().project);
        let me = self.clone();
        spawn_local(async move {
            let got = fetch_json("GET", &url, None, None).await.and_then(|v| {
                serde_json::from_value::<SceneResponse>(v).map_err(|e| e.to_string())
            });
            let (again, same_nb) = {
                let mut s = me.0.borrow_mut();
                s.fetching = false;
                let same_nb = s.current.as_deref() == Some(nb.as_str());
                (std::mem::take(&mut s.refetch_again), same_nb)
            };
            // Another notebook was opened meanwhile: this reply and its waiters are stale.
            if same_nb {
                let ok = got.is_ok();
                match got {
                    Ok(resp) => {
                        // Order matters (#298): a fetch that started after the refusal first moves
                        // the typing queued on the replaying blocks into `replay_queued`, so those
                        // blocks have no pending ops and take the server text below. An earlier
                        // fetch leaves the replaying blocks (and their `force`) alone.
                        let hold = {
                            let mut s = me.0.borrow_mut();
                            let blocks = s.replay_refused.blocks();
                            if !s.replaying {
                                HashSet::new()
                            } else if replay_fetch_applies(
                                gen,
                                s.replay_after,
                                s.current.as_deref(),
                                &nb,
                            ) {
                                let mut queued = s.batch.take_blocks(&blocks);
                                s.replay_queued.append(&mut queued);
                                HashSet::new()
                            } else {
                                blocks
                            }
                        };
                        me.0.borrow_mut().truncated = resp.truncated;
                        if resp.truncated {
                            me.status(too_large_for_ink());
                        }
                        let pages = pages_of(&resp, &nb);
                        let new_stroke = {
                            let s = me.0.borrow();
                            let old: HashSet<&str> = s
                                .pages
                                .iter()
                                .flat_map(|p| p.strokes.iter().map(|x| x.id.as_str()))
                                .collect();
                            pages
                                .iter()
                                .flat_map(|p| &p.strokes)
                                .any(|x| !old.contains(x.id.as_str()))
                        };
                        me.drop_previews(Some(gen), new_stroke);
                        me.reconcile(pages, &hold);
                    }
                    Err(e) => {
                        me.status(format!("Could not load the notebook: {}", api_message(&e)))
                    }
                }
                for f in waiters {
                    f(&me, ok);
                }
            }
            if again {
                me.refetch();
            }
        });
    }

    /// Replaces the model with `pages` and updates the DOM. A focused block, or one with unsent or
    /// in-flight ops, keeps its local text and DOM (reconciled after the flush).
    /// `hold` blocks are never re-rendered here and keep their `force` entries (a replay is
    /// waiting for a later fetch).
    fn reconcile(&self, mut pages: Vec<Page>, hold: &HashSet<String>) {
        let (keep, rerender) = {
            let s = self.0.borrow();
            let mut pending: HashSet<String> = s.batch.pending().clone();
            pending.extend(s.sending.iter().flat_map(Outgoing::blocks));
            let ids: Vec<String> = pages
                .iter()
                .flat_map(|p| p.blocks.iter().map(|b| b.id.clone()))
                .collect();
            let mut rerender: HashSet<String> = blocks_to_rerender(
                s.focused.as_deref(),
                &pending,
                ids.iter().map(String::as_str),
            )
            .into_iter()
            .collect();
            // Refused ops: the server's text wins even for the focused block.
            rerender.extend(s.force.iter().filter(|b| !pending.contains(*b)).cloned());
            rerender.retain(|b| !hold.contains(b));
            let keep: HashMap<String, crate::notes::Block> = s
                .pages
                .iter()
                .flat_map(|p| p.blocks.iter())
                .filter(|b| !rerender.contains(&b.id))
                .map(|b| (b.id.clone(), b.clone()))
                .collect();
            (keep, rerender)
        };
        self.0.borrow_mut().force.retain(|b| !rerender.contains(b));
        {
            let s = self.0.borrow();
            for b in pages.iter_mut().flat_map(|p| &mut p.blocks) {
                if let Some(local) = keep.get(&b.id) {
                    b.spans = local.spans.clone();
                } else if let Some(spans) =
                    with_unsent(&b.spans, &b.id, s.sending.as_ref(), &s.batch)
                {
                    b.spans = spans;
                }
            }
        }
        let root = self.0.borrow().root.clone();
        let editable = self.can_edit();
        let mut seen = HashSet::new();
        for (pi, page) in pages.iter().enumerate() {
            let pel: HtmlElement = match root
                .query_selector(&format!("[data-page=\"{}\"]", page.id))
                .ok()
                .flatten()
            {
                Some(e) => e.unchecked_into(),
                None => {
                    let e = el("div", "page");
                    let _ = e.set_attribute("data-page", &page.id);
                    let bg: HtmlCanvasElement = doc()
                        .create_element("canvas")
                        .expect("canvas")
                        .unchecked_into();
                    bg.set_class_name("bg");
                    let _ = e.append_child(&bg);
                    if let Some(pdf) = &page.pdf {
                        // Its src is set once the page nears the view (`load_pdf_images`).
                        let img = el("img", "pdf");
                        let url = pdf_page_url(
                            &self.0.borrow().project,
                            pdf,
                            window().device_pixel_ratio(),
                        );
                        let _ = img.set_attribute("data-src", &url);
                        let _ = img.set_attribute("alt", &format!("PDF page {}", pdf.index + 1));
                        let _ = img.set_attribute("draggable", "false");
                        let _ = e.append_child(&img);
                    }
                    let flow = el("div", "flow");
                    let _ = e.append_child(&flow);
                    // After the text, so it is drawn above it.
                    let _ = e.append_child(&ink_web::overlay());
                    e
                }
            };
            if root.children().item(pi as u32).as_ref() != Some(pel.as_ref()) {
                let _ = root.insert_before(
                    &pel,
                    root.children().item(pi as u32).as_ref().map(|e| e.as_ref()),
                );
            }
            let _ = pel.set_attribute("data-template", page.template.as_str());
            px(&pel, "width", page.w);
            let flow: HtmlElement = pel
                .query_selector(".flow")
                .ok()
                .flatten()
                .expect("flow")
                .unchecked_into();
            let doc_page = page.template == PageTemplate::Doc;
            if doc_page {
                // Document padding is responsive in CSS (68px desktop, 32px tablet, 20px phone).
                let _ = flow.style().remove_property("padding");
            } else {
                let _ = flow.style().set_property("padding", "0");
            }
            for (bi, b) in page.blocks.iter().enumerate() {
                seen.insert(b.id.clone());
                let bel: HtmlElement = match pel
                    .query_selector(&format!("[data-block=\"{}\"]", b.id))
                    .ok()
                    .flatten()
                {
                    Some(e) => e.unchecked_into(),
                    None => {
                        let e = el("div", "block");
                        let _ = e.set_attribute("data-block", &b.id);
                        e.set_inner_html(&render_html(&b.spans));
                        e
                    }
                };
                let _ =
                    bel.set_attribute("contenteditable", if editable { "true" } else { "false" });
                let _ = bel.set_attribute(
                    "data-kind",
                    match b.kind {
                        cboard_core::scene::RichBlockKind::Heading => "heading",
                        cboard_core::scene::RichBlockKind::List => "list",
                        cboard_core::scene::RichBlockKind::Callout => "quote",
                        _ => "paragraph",
                    },
                );
                let _ = bel.set_attribute("data-level", &b.level.to_string());
                if rerender.contains(&b.id) {
                    let html = render_html(&b.spans);
                    if bel.inner_html() != html {
                        // A forced focused block keeps its caret (clamped to the new text).
                        let caret = selection_in(&bel).map(|(_, f)| f);
                        bel.set_inner_html(&html);
                        if let Some(c) = caret {
                            let len = text_of(&b.spans).encode_utf16().count();
                            set_caret(&bel, c.min(len));
                        }
                    }
                }
                if doc_page {
                    let _ = bel.style().set_property("position", "static");
                    if flow.children().item(bi as u32).as_ref() != Some(bel.as_ref()) {
                        let _ = flow.insert_before(
                            &bel,
                            flow.children().item(bi as u32).as_ref().map(|e| e.as_ref()),
                        );
                    }
                } else {
                    let _ = bel.style().set_property("position", "absolute");
                    px(&bel, "left", b.x.unwrap_or(0.0));
                    px(&bel, "top", b.y.unwrap_or(0.0));
                    px(&bel, "width", b.w.unwrap_or(crate::notes::BOX_W));
                    if bel.parent_element().as_ref() != Some(flow.as_ref()) {
                        let _ = flow.append_child(&bel);
                    }
                }
            }
        }
        // Drop pages and blocks the server no longer has.
        let page_ids: HashSet<&str> = pages.iter().map(|p| p.id.as_str()).collect();
        if let Ok(list) = root.query_selector_all("[data-page]") {
            for i in 0..list.length() {
                let e: Element = list.item(i).expect("item").unchecked_into();
                if !page_ids.contains(e.get_attribute("data-page").unwrap_or_default().as_str()) {
                    e.remove();
                }
            }
        }
        if let Ok(list) = root.query_selector_all("[data-block]") {
            for i in 0..list.length() {
                let e: Element = list.item(i).expect("item").unchecked_into();
                if !seen.contains(&e.get_attribute("data-block").unwrap_or_default()) {
                    e.remove();
                }
            }
        }
        {
            let mut s = self.0.borrow_mut();
            s.ink.eraser.prune(&pages);
            s.ink.dirty = true;
            s.pages = pages;
        }
        self.sync_tool_ui();
        self.relayout();
    }

    /// Measures `doc` pages (their height grows to fit), stacks pages with `layout_pages` and
    /// redraws the template backgrounds.
    fn relayout(&self) {
        let (root, pages) = {
            let s = self.0.borrow();
            (s.root.clone(), s.pages.clone())
        };
        let z = self.zoom();
        let vp_w = window()
            .inner_width()
            .ok()
            .and_then(|v| v.as_f64())
            .unwrap_or(1440.0);
        let gutter = if vp_w < 768.0 {
            GUTTER_PHONE
        } else if vp_w < 1200.0 {
            GUTTER_TABLET
        } else {
            LEFT
        };
        let avail_w = f64::from(root.client_width()) / z;
        let mut sizes = Vec::new();
        for p in &pages {
            let w = if p.template == PageTemplate::Doc {
                doc_page_width(p.w, avail_w, gutter)
            } else {
                p.w
            };
            let mut h = p.h;
            if p.template == PageTemplate::Doc {
                if let Some(pel) = root
                    .query_selector(&format!("[data-page=\"{}\"]", p.id))
                    .ok()
                    .flatten()
                {
                    let pel: HtmlElement = pel.unchecked_into();
                    px(&pel, "width", w);
                    if let Some(flow) = pel.query_selector(".flow").ok().flatten() {
                        let flow: HtmlElement = flow.unchecked_into();
                        // Layout px: a zoomed page reports screen px.
                        let natural = if z == 1.0 {
                            f64::from(flow.scroll_height())
                        } else {
                            (flow.get_bounding_client_rect().height() / z).ceil()
                        };
                        h = h.max(natural);
                    }
                }
            }
            sizes.push((w, h));
        }
        let boxes = layout_pages(&sizes);
        // Pages are centred as a column as wide as the widest (Frames 3 and 4).
        let widest = sizes.iter().fold(0.0_f64, |m, s| m.max(s.0));
        let x0 = ((avail_w - widest) / 2.0).max(gutter);
        self.0.borrow_mut().origin_x = x0;
        for (p, b) in pages.iter().zip(&boxes) {
            let Some(pel) = root
                .query_selector(&format!("[data-page=\"{}\"]", p.id))
                .ok()
                .flatten()
            else {
                continue;
            };
            let pel: HtmlElement = pel.unchecked_into();
            px(&pel, "top", b.min.y + gutter);
            px(&pel, "left", x0);
            px(&pel, "width", b.width());
            px(&pel, "height", b.height());
            // CSS zoom scales the page's own lengths too, so layout px stay unscaled here.
            let _ = pel.style().set_property("zoom", &z.to_string());
            self.size_ink(&pel, b);
            if let Some(c) = pel.query_selector("canvas.bg").ok().flatten() {
                let c: HtmlCanvasElement = c.unchecked_into();
                let (w, h) = (b.width() as u32, b.height() as u32);
                if c.width() != w
                    || c.height() != h
                    || c.get_attribute("data-t").as_deref() != Some(p.template.as_str())
                {
                    c.set_width(w);
                    c.set_height(h);
                    let _ = c.set_attribute("data-t", p.template.as_str());
                    if let Some(ctx) = c
                        .get_context("2d")
                        .ok()
                        .flatten()
                        .and_then(|x| x.dyn_into::<CanvasRenderingContext2d>().ok())
                    {
                        let page = Aabb::from_xywh(0.0, 0.0, b.width(), b.height());
                        ctx.clear_rect(0.0, 0.0, b.width(), b.height());
                        ctx.set_stroke_style_str(if p.template == PageTemplate::Grid {
                            "#e2e8f0"
                        } else {
                            "#cbd5e1"
                        });
                        ctx.set_line_width(1.0);
                        ctx.begin_path();
                        for (a, z) in template_lines(p.template.as_str(), &page, &page) {
                            ctx.move_to(a.x, a.y.round() + 0.5);
                            ctx.line_to(z.x, z.y.round() + 0.5);
                        }
                        ctx.stroke();
                    }
                }
            }
        }
        // The spacer is not zoomed.
        let bottom = (boxes.last().map_or(0.0, |b| b.max.y) + 2.0 * LEFT) * z;
        if let Some(spacer) = root.query_selector(".spacer").ok().flatten() {
            px(&spacer.unchecked_into(), "top", bottom);
        } else {
            let s = el("div", "spacer");
            px(&s, "top", bottom);
            let _ = root.append_child(&s);
        }
        self.0.borrow_mut().boxes = boxes;
        self.draw_ink();
        self.load_pdf_images();
        self.refresh_chrome();
    }

    /// The zoom now showing: Notebooks' own, 1.0 on Documents.
    fn zoom(&self) -> f64 {
        let s = self.0.borrow();
        if s.filter.get_untracked() == NotesFilter::Documents {
            1.0
        } else {
            s.zoom
        }
    }

    /// Starts loading the images of PDF pages near the scrolled view (#285: lazy, per page).
    fn load_pdf_images(&self) {
        let (root, pages, boxes) = {
            let s = self.0.borrow();
            (s.root.clone(), s.pages.clone(), s.boxes.clone())
        };
        let z = self.zoom();
        let top = f64::from(root.scroll_top()) / z - LEFT;
        let height = (f64::from(root.client_height()) / z).max(1.0);
        for i in pages_near_view(&boxes, top, height) {
            let Some(p) = pages.get(i).filter(|p| p.pdf.is_some()) else {
                continue;
            };
            let Some(img) = root
                .query_selector(&format!("[data-page=\"{}\"] img.pdf", p.id))
                .ok()
                .flatten()
            else {
                continue;
            };
            if let Some(src) = img.get_attribute("data-src") {
                let _ = img.set_attribute("src", &src);
                let _ = img.remove_attribute("data-src");
            }
        }
    }

    /// "Import PDF": uploads `file` into the open notebook (or a new one) and opens it.
    pub(crate) fn import_pdf(&self, file: web_sys::File) {
        let (url, current) = {
            let s = self.0.borrow();
            let current = s.current.clone();
            (
                pdf_import_url(&s.project, current.as_deref(), &file.name()),
                current,
            )
        };
        self.status(format!("Importing {}…", file.name()));
        let me = self.clone();
        let filter = self.0.borrow().filter;
        let tab = filter.get_untracked();
        spawn_local(async move {
            let body: &wasm_bindgen::JsValue = file.as_ref();
            match write_body("POST", &url, Some(("application/pdf", body))).await {
                Ok(r) => {
                    me.status(format!("Imported {} PDF pages", r["page_count"]));
                    // The tab changed during the upload: list it, neither open nor reload it there.
                    if filter.get_untracked() != tab {
                        me.load_list();
                        return;
                    }
                    match r["notebook"].as_str() {
                        Some(nb) if current.as_deref() != Some(nb) => {
                            me.load_list();
                            me.open(nb.to_owned());
                        }
                        _ => me.refetch(),
                    }
                }
                Err(e) => me.status(format!("Could not import the PDF: {}", api_message(&e))),
            }
        });
    }

    /// The page (index, page) holding `block`, and the block's index on it.
    fn locate(&self, block: &str) -> Option<(usize, Page, usize)> {
        let s = self.0.borrow();
        s.pages.iter().enumerate().find_map(|(pi, p)| {
            p.blocks
                .iter()
                .position(|b| b.id == block)
                .map(|bi| (pi, p.clone(), bi))
        })
    }

    fn on_beforeinput(&self, ev: &InputEvent) {
        let Some(target) = ev.target().and_then(|t| t.dyn_into::<web_sys::Node>().ok()) else {
            return;
        };
        let Some(bel) = block_el_of(&target) else {
            return;
        };
        let id = bel.get_attribute("data-block").unwrap_or_default();
        if ev.is_composing() || ev.input_type() == "insertCompositionText" {
            return; // IME: the browser edits; compositionend diffs it into an op.
        }
        ev.prevent_default();
        if !self.can_edit() {
            return;
        }
        // A line break is saving: input built now would use the pre-split text (#298 P1).
        if self.0.borrow().split.busy() {
            self.status("Saving…");
            return;
        }
        let Some((_, page, bi)) = self.locate(&id) else {
            return;
        };
        let b = page.blocks[bi].clone();
        let text = text_of(&b.spans);
        // A selection that leaves this block (across blocks) is not one edit: ignore the input.
        let Some(sel) = selection_in(&bel) else {
            return;
        };
        let sel = (utf16_to_scalar(&text, sel.0), utf16_to_scalar(&text, sel.1));
        let data = ev.data().or_else(|| {
            ev.data_transfer()
                .and_then(|d| d.get_data("text/plain").ok())
        });
        let flowing = page.template == PageTemplate::Doc;
        match input_action(
            &ev.input_type(),
            data.as_deref(),
            &id,
            &b.spans,
            sel,
            flowing,
        ) {
            InputAction::Ops(ops, caret) => {
                let typed = ev.input_type() == "insertText";
                self.local_ops(&id, ops, caret);
                if typed {
                    let now_text = self
                        .block(&id)
                        .map(|b| text_of(&b.spans))
                        .unwrap_or_default();
                    if picker_trigger(&now_text, caret) {
                        self.open_picker(&id, caret, &bel);
                    }
                }
            }
            // While a replay runs, no structural op is built from pre-replay text.
            InputAction::Split(_) | InputAction::MergeBack if self.0.borrow().replaying => {}
            InputAction::Split(at) => self.structural(
                split_ops(&page.id, &b, at),
                "Line break not applied — press Enter again",
                |r| {
                    r["created"][0]["node_id"]
                        .as_str()
                        .map(|id| (id.to_owned(), 0))
                },
            ),
            InputAction::MergeBack if bi > 0 => {
                let prev = page.blocks[bi - 1].clone();
                let prev_text = text_of(&prev.spans);
                let at = scalar_to_utf16(&prev_text, prev_text.chars().count());
                let ops = merge_ops(&prev, &b);
                self.structural(
                    ops,
                    "Lines not joined — press Backspace again",
                    move |_| Some((prev.id, at)),
                );
            }
            InputAction::MergeBack | InputAction::Ignore => {}
        }
    }

    /// Sends a line break or a join through the gate: one in flight, editor input dropped until
    /// its POST and the refetch after it settle (#298 P1: held Enter or Backspace built each op
    /// from the pre-split block, so a second join deleted an already deleted block). `focus`
    /// names the block and UTF-16 caret to focus from the reply.
    fn structural(
        &self,
        ops: Vec<SceneOp>,
        failed: &'static str,
        focus: impl FnOnce(&Value) -> Option<(String, usize)> + 'static,
    ) {
        let Some((ticket, epoch)) = self.0.borrow_mut().split.begin() else {
            return;
        };
        self.arm_split_watchdog(ticket);
        let nb = self.0.borrow().current.clone();
        self.flush(Some(Box::new(move |me: &Notes, ok| {
            let Some(ops) = structural_after_flush(ok, ops) else {
                // Nothing was sent: the op is over.
                if me.split_settled(ticket) && me.0.borrow().split.live(epoch) {
                    me.status(failed);
                }
                return;
            };
            me.post_result(
                serde_json::to_value(&ops).unwrap_or(Value::Null),
                move |me, r| {
                    let target = r.as_ref().ok().and_then(focus);
                    if let Some((id, _)) = &target {
                        // Set before the refetch whatever the epoch: a focused block keeps its
                        // DOM on reconcile, so the old block must stop being the focused one to
                        // show its server text. Skipped only when another notebook is open now.
                        let mut s = me.0.borrow_mut();
                        if s.current == nb {
                            s.focused = Some(id.clone());
                        }
                    }
                    me.refetch_then_ok(move |me, fetched| {
                        me.split_settled(ticket);
                        if !me.0.borrow().split.live(epoch) {
                            return;
                        }
                        match (r, target) {
                            (Err(e), _) => me.status(format!("Edit refused: {e}")),
                            (Ok(_), None) => me.status(failed),
                            (Ok(_), Some((id, at))) if fetched => me.focus_block(&id, at),
                            (Ok(_), Some(_)) => {}
                        }
                    });
                },
            );
        })));
    }

    /// Ends split `ticket` if it is the current one (its watchdog is cleared with it).
    fn split_settled(&self, ticket: u64) -> bool {
        let mut s = self.0.borrow_mut();
        let current = s.split.settle(ticket);
        if current {
            if let Some(t) = s.split_timer.take() {
                window().clear_timeout_with_handle(t);
            }
            if s.status.get_untracked() == "Saving…" {
                s.status.set(String::new());
            }
        }
        current
    }

    /// Frees the editor if split `ticket` has not settled within [`SPLIT_WATCHDOG_MS`] (a hung
    /// request); a late reply is then ignored, though its server write stands.
    fn arm_split_watchdog(&self, ticket: u64) {
        let me = self.clone();
        let cb = Closure::once_into_js(move || {
            let expired = {
                let mut s = me.0.borrow_mut();
                s.split_timer = None;
                s.split.expire(ticket)
            };
            if expired {
                me.status("Last edit may not have saved — reload if lines look wrong");
            }
        });
        let id = window()
            .set_timeout_with_callback_and_timeout_and_arguments_0(
                cb.unchecked_ref(),
                SPLIT_WATCHDOG_MS,
            )
            .ok();
        let mut s = self.0.borrow_mut();
        if let Some(old) = std::mem::replace(&mut s.split_timer, id) {
            window().clear_timeout_with_handle(old);
        }
    }

    fn focus_block(&self, id: &str, at_utf16: usize) {
        if let Some((_, Some(el))) = self.block_len_el(id) {
            let _ = el.focus();
            set_caret(&el, at_utf16);
        }
    }

    /// After IME composition the browser has changed the DOM itself: diff it into one edit.
    fn on_compositionend(&self, target: &web_sys::Node) {
        let Some(bel) = block_el_of(target) else {
            return;
        };
        let id = bel.get_attribute("data-block").unwrap_or_default();
        let Some(b) = self.block(&id) else { return };
        let old = text_of(&b.spans);
        let new = bel.text_content().unwrap_or_default();
        if let Some((pos, delete, insert)) = diff_edit(&old, &new) {
            let caret = pos + insert.chars().count();
            self.local_ops(
                &id,
                vec![SceneOp::EditText {
                    node: id.clone(),
                    pos,
                    delete,
                    insert,
                }],
                caret,
            );
        }
    }

    /// Toolbar and shortcut marks over the focused block's selection.
    pub(crate) fn toggle(&self, key: &str) {
        if self.0.borrow().split.busy() {
            return;
        }
        let Some(id) = self.0.borrow().focused.clone() else {
            return;
        };
        let Some((_, Some(bel))) = self.block_len_el(&id) else {
            return;
        };
        let Some(b) = self.block(&id) else { return };
        let text = text_of(&b.spans);
        let Some((a, f)) = selection_in(&bel) else {
            return;
        };
        let (s, e) = (
            utf16_to_scalar(&text, a.min(f)),
            utf16_to_scalar(&text, a.max(f)),
        );
        if key == "link" {
            let me = self.clone();
            let id_cl = id.clone();
            crate::shell_web::open_link_dialog(Box::new(move |url| {
                if let Some(b) = me.block(&id_cl) {
                    me.local_ops(
                        &id_cl,
                        toggle_mark_ops(&id_cl, &b.spans, s, e, "link", json!(url)),
                        e,
                    );
                }
            }));
            return;
        }
        self.local_ops(
            &id,
            toggle_mark_ops(&id, &b.spans, s, e, key, json!(true)),
            e,
        );
    }

    fn on_keydown(&self, ev: &KeyboardEvent) {
        if ev.key() == "Escape" {
            self.close_picker();
            self.clear_selection();
            return;
        }
        if matches!(ev.key().as_str(), "Delete" | "Backspace")
            && self.has_selection()
            && self.0.borrow().ink.tool == Tool::Lasso
        {
            ev.prevent_default();
            self.delete_selection();
            return;
        }
        if !(ev.ctrl_key() || ev.meta_key()) || !self.can_edit() {
            return;
        }
        let key = match ev.key().as_str() {
            "e" | "E" => "code",
            "k" | "K" => "link",
            _ => return,
        };
        ev.prevent_default();
        self.toggle(key);
    }

    fn open_picker(&self, block: &str, caret: usize, bel: &HtmlElement) {
        self.close_picker();
        let p = el("div", "picker");
        p.set_inner_html("<input placeholder=\"Link to a graph node…\" aria-label=\"Search graph nodes\"><label><input type=\"checkbox\" class=\"cite\"> Cite</label><div class=\"rows\"></div>");
        let r = bel.get_bounding_client_rect();
        px(&p, "left", r.left());
        px(&p, "top", r.bottom() + 4.0);
        let _ = doc().body().expect("body").append_child(&p);
        let input: HtmlInputElement = p
            .query_selector("input")
            .ok()
            .flatten()
            .expect("input")
            .unchecked_into();
        let me = self.clone();
        let on_input = Closure::<dyn FnMut()>::new(move || me.search_picker());
        input.set_oninput(Some(on_input.as_ref().unchecked_ref()));
        on_input.forget();
        let _ = input.focus();
        self.0.borrow_mut().picker = Some(Picker {
            el: p,
            block: block.into(),
            caret,
        });
    }

    fn close_picker(&self) {
        if let Some(p) = self.0.borrow_mut().picker.take() {
            p.el.remove();
        }
    }

    fn search_picker(&self) {
        let (url, rows_el) = {
            let s = self.0.borrow();
            let Some(p) = &s.picker else { return };
            let input: HtmlInputElement =
                p.el.query_selector("input")
                    .ok()
                    .flatten()
                    .expect("input")
                    .unchecked_into();
            let q = input.value();
            if q.trim().is_empty() {
                return;
            }
            (
                picker_url(&s.project, q.trim()),
                p.el.query_selector(".rows").ok().flatten().expect("rows"),
            )
        };
        let me = self.clone();
        spawn_local(async move {
            let rows = match fetch_json("GET", &url, None, None).await {
                Ok(v) => picker_rows(&v),
                Err(e) => {
                    me.status(format!("Search failed: {e}"));
                    return;
                }
            };
            rows_el.set_inner_html("");
            for (id, title, kind) in rows {
                let b = el("button", "row");
                b.set_text_content(Some(&format!("{title} · {kind}")));
                let me2 = me.clone();
                let click = Closure::<dyn FnMut(MouseEvent)>::new(move |ev: MouseEvent| {
                    ev.prevent_default();
                    me2.pick(&id);
                });
                b.set_onmousedown(Some(click.as_ref().unchecked_ref()));
                click.forget();
                let _ = rows_el.append_child(&b);
            }
        });
    }

    fn pick(&self, target: &str) {
        let Some(p) = self.0.borrow_mut().picker.take() else {
            return;
        };
        let cite =
            p.el.query_selector("input.cite")
                .ok()
                .flatten()
                .map(|c| c.unchecked_into::<HtmlInputElement>().checked())
                .unwrap_or(false);
        p.el.remove();
        let (ops, caret) = insert_link_ops(&p.block, p.caret, cite, target);
        self.focus_block(&p.block, 0);
        self.local_ops(&p.block, ops, caret);
    }

    /// Click on the empty part of a page: a free box on `blank`/`ruled`/`grid`, or a new last
    /// paragraph on a `doc` page.
    fn on_page_click(&self, ev: &MouseEvent) {
        // A pen or eraser tap never creates or focuses a text block (#284 review B1).
        if !self.can_edit()
            || self.0.borrow().ink.tool != Tool::Text
            || self.0.borrow().creating_block
        {
            return;
        }
        let Some(t) = ev.target().and_then(|t| t.dyn_into::<Element>().ok()) else {
            return;
        };
        if t.closest("[data-block]").ok().flatten().is_some() {
            return;
        }
        // A drag-select that ends on the page keeps its selection.
        if window()
            .get_selection()
            .ok()
            .flatten()
            .is_some_and(|s| !s.is_collapsed())
        {
            return;
        }
        let Some(pel) = t.closest(".page[data-page]").ok().flatten() else {
            return;
        };
        let pid = pel.get_attribute("data-page").unwrap_or_default();
        let Some(page) = self.0.borrow().pages.iter().find(|p| p.id == pid).cloned() else {
            return;
        };
        // shortcut: no typed notes on PDF pages in v1 (core allows no RichBlock under a PdfPage).
        if page.pdf.is_some() {
            return;
        }
        let pr = pel.get_bounding_client_rect();
        // Page px, whatever the zoom.
        let sc = self.page_scale(&pid, &pr);
        let at = (
            (f64::from(ev.client_x()) - pr.left()) / sc,
            (f64::from(ev.client_y()) - pr.top()) / sc,
        );
        // Like a document editor: clicking a doc page's blank space continues its last line;
        // a free-form page focuses the box the click is next to. Only an empty spot makes one.
        let near = if page.template == PageTemplate::Doc {
            page.blocks.len().checked_sub(1)
        } else {
            let rects: Vec<_> = page
                .blocks
                .iter()
                .map(|b| {
                    self.block_len_el(&b.id)
                        .and_then(|(_, el)| el)
                        .map(|el| {
                            let r = el.get_bounding_client_rect();
                            (
                                (r.left() - pr.left()) / sc,
                                (r.top() - pr.top()) / sc,
                                r.width() / sc,
                                r.height() / sc,
                            )
                        })
                        .unwrap_or((f64::INFINITY, f64::INFINITY, 0.0, 0.0))
                })
                .collect();
            nearest_block(&rects, at, NEAR_BLOCK_PX)
        };
        if let Some(i) = near {
            let id = page.blocks[i].id.clone();
            let end = scalar_to_utf16(&text_of(&page.blocks[i].spans), usize::MAX);
            self.0.borrow_mut().focused = Some(id.clone());
            self.focus_block(&id, end);
            return;
        }
        let ops = if page.template == PageTemplate::Doc {
            add_block_ops(&page.id, None, None)
        } else {
            add_block_ops(&page.id, None, Some(at))
        };
        let gen = {
            let mut s = self.0.borrow_mut();
            s.creating_block = true;
            s.open_gen
        };
        self.post_result(ops, move |me, r| {
            // Another notebook was opened since (even the same one again, A→B→A): `open()`
            // already cleared `creating_block`, and this reply must not touch the new view.
            if me.0.borrow().open_gen != gen {
                return;
            }
            let id = match r {
                Ok(v) => v["created"][0]["node_id"].as_str().map(str::to_owned),
                Err(e) => {
                    me.status(format!("Edit refused: {e}"));
                    None
                }
            };
            if let Some(id) = &id {
                me.0.borrow_mut().focused = Some(id.clone());
            }
            // Cleared once the new block is in `pages`, so a second click sees it.
            me.refetch_then_ok(move |me, _| {
                me.0.borrow_mut().creating_block = false;
                if let Some(id) = id {
                    me.focus_block(&id, 0);
                }
            });
        });
    }

    /// Our caret as presence frames (S6): Selection names the block, Cursor the world caret.
    fn send_caret(&self) {
        let (ws, peer, block, root) = {
            let s = self.0.borrow();
            if now() - s.last_caret < CARET_EVERY_MS || !s.editable {
                return;
            }
            let (Some(ws), Some(b)) = (s.ws.clone(), s.focused.clone()) else {
                return;
            };
            (ws, s.peer, b, s.root.clone())
        };
        let Some(sel) = window().get_selection().ok().flatten() else {
            return;
        };
        let Ok(range) = sel.get_range_at(0) else {
            return;
        };
        let r = range.get_bounding_client_rect();
        let base = root.get_bounding_client_rect();
        let (z, origin_x) = (self.zoom(), self.0.borrow().origin_x);
        let (x, y) = (
            (r.left() - base.left() + f64::from(root.scroll_left())) / z - origin_x,
            (r.top() - base.top() + f64::from(root.scroll_top())) / z - LEFT,
        );
        self.0.borrow_mut().last_caret = now();
        for e in [
            Ephemeral::Selection(SelectionState {
                peer,
                node_ids: vec![block.clone()],
            }),
            Ephemeral::Cursor(CursorState {
                peer,
                x: x as f32,
                y: y as f32,
                node_id: Some(block.clone()),
            }),
        ] {
            if let Ok(payload) = e.encode() {
                let mut frame = vec![TAG_EPHEMERAL];
                frame.extend(payload);
                let _ = ws.send_with_u8_array(&frame);
            }
        }
    }

    fn on_frame(&self, bytes: &[u8]) {
        let Some((&TAG_EPHEMERAL, payload)) = bytes.split_first() else {
            return;
        };
        let c = match Ephemeral::decode(payload) {
            Ok(Ephemeral::Cursor(c)) => c,
            Ok(Ephemeral::LiveStroke(l)) => return self.on_live(l),
            _ => return,
        };
        if c.peer == self.0.borrow().peer {
            return;
        }
        let root = self.0.borrow().root.clone();
        let (z, origin_x) = (self.zoom(), self.0.borrow().origin_x);
        let mut s = self.0.borrow_mut();
        let r = s.remotes.entry(c.peer).or_insert_with(|| {
            let e = el("div", "caret");
            let _ = e.style().set_property("background", &colour(c.peer));
            let _ = root.append_child(&e);
            Remote { el: e, seen: 0.0 }
        });
        r.seen = now();
        r.el.set_class_name("caret");
        px(&r.el, "left", (f64::from(c.x) + origin_x) * z);
        px(&r.el, "top", (f64::from(c.y) + LEFT) * z);
    }

    /// Stale remote carets fade, then go (5 s after their last frame).
    fn fade_carets(&self) {
        if self.drop_previews(None, false) {
            self.draw_ink();
        }
        let t = now();
        let mut s = self.0.borrow_mut();
        s.remotes.retain(|_, r| {
            let age = t - r.seen;
            if age > CARET_TTL_MS {
                r.el.remove();
                false
            } else {
                if age > CARET_TTL_MS - 1500.0 {
                    r.el.set_class_name("caret fading");
                }
                true
            }
        });
    }

    fn connect(&self) {
        let project = self.0.borrow().project.clone();
        let loc = window().location();
        let scheme = if loc.protocol().as_deref() == Ok("https:") {
            "wss"
        } else {
            "ws"
        };
        let host = loc.host().unwrap_or_default();
        let Ok(ws) = WebSocket::new(&format!("{scheme}://{host}/ws/scene/{project}")) else {
            self.status("Live updates are unavailable.");
            return;
        };
        ws.set_binary_type(BinaryType::Arraybuffer);
        let me = self.clone();
        let on_message = Closure::<dyn FnMut(MessageEvent)>::new(move |ev: MessageEvent| {
            if let Ok(buf) = ev.data().dyn_into::<js_sys::ArrayBuffer>() {
                me.on_frame(&js_sys::Uint8Array::new(&buf).to_vec());
                return;
            }
            let Some(text) = ev.data().as_string() else {
                return;
            };
            let Ok(msg) = serde_json::from_str::<Value>(&text) else {
                return;
            };
            match msg["type"].as_str() {
                Some("ready" | "perm") => {
                    let edit = msg["mode"] == "edit";
                    me.0.borrow_mut().editable = edit;
                    me.status(if edit { "Ready" } else { "Read only" });
                    me.sync_tool_ui();
                    me.refetch();
                }
                Some("changed") => {
                    // Pending edits go first so their positions match the server's text.
                    // Bound first: the borrow must end before flush/refetch borrow mutably.
                    let steps = on_changed_hint(&me.0.borrow().batch);
                    for step in steps {
                        match step {
                            HintStep::Flush => me.flush(None),
                            HintStep::Refetch => me.refetch(),
                        }
                    }
                    me.load_list();
                }
                _ => {}
            }
        });
        ws.set_onmessage(Some(on_message.as_ref().unchecked_ref()));
        on_message.forget();
        let me = self.clone();
        let on_close =
            Closure::<dyn FnMut(web_sys::CloseEvent)>::new(move |ev: web_sys::CloseEvent| {
                me.0.borrow_mut().editable = false;
                me.0.borrow_mut().ws = None;
                me.sync_tool_ui();
                // 4403 (refused) and 4404 (no such project) are answers, not drops.
                if Fault::from_close(ev.code()).is_some_and(Fault::stops_retry) {
                    me.status(format!("The server closed the connection ({}).", ev.code()));
                    return;
                }
                me.status("Disconnected. Reconnecting…");
                let again = me.clone();
                let retry = Closure::once_into_js(move || again.connect());
                let _ = window().set_timeout_with_callback_and_timeout_and_arguments_0(
                    retry.unchecked_ref(),
                    2000,
                );
            });
        ws.set_onclose(Some(on_close.as_ref().unchecked_ref()));
        on_close.forget();
        self.0.borrow_mut().ws = Some(ws);
    }

    fn listen(&self) {
        let root = self.0.borrow().root.clone();
        let target: &web_sys::EventTarget = root.as_ref();
        let me = self.clone();
        let scroll = Closure::<dyn FnMut()>::new(move || {
            me.load_pdf_images();
            me.refresh_page_indicator();
        });
        let _ = target.add_event_listener_with_callback("scroll", scroll.as_ref().unchecked_ref());
        scroll.forget();
        // Pages are centred: a resize moves them.
        let me = self.clone();
        let resize = Closure::<dyn FnMut()>::new(move || me.relayout());
        let _ =
            window().add_event_listener_with_callback("resize", resize.as_ref().unchecked_ref());
        resize.forget();
        let me = self.clone();
        let before =
            Closure::<dyn FnMut(InputEvent)>::new(move |ev: InputEvent| me.on_beforeinput(&ev));
        let _ =
            target.add_event_listener_with_callback("beforeinput", before.as_ref().unchecked_ref());
        before.forget();
        let me = self.clone();
        let comp = Closure::<dyn FnMut(web_sys::Event)>::new(move |ev: web_sys::Event| {
            if let Some(n) = ev.target().and_then(|t| t.dyn_into::<web_sys::Node>().ok()) {
                me.on_compositionend(&n);
            }
        });
        let _ = target
            .add_event_listener_with_callback("compositionend", comp.as_ref().unchecked_ref());
        comp.forget();
        // IME text cannot be cancelled: a line break in flight stops acting on its reply.
        let me = self.clone();
        let comp_start = Closure::<dyn FnMut(web_sys::Event)>::new(move |_: web_sys::Event| {
            let mut s = me.0.borrow_mut();
            if s.split.busy() {
                s.split.bump();
            }
        });
        let _ = target.add_event_listener_with_callback(
            "compositionstart",
            comp_start.as_ref().unchecked_ref(),
        );
        comp_start.forget();
        let me = self.clone();
        let key =
            Closure::<dyn FnMut(KeyboardEvent)>::new(move |ev: KeyboardEvent| me.on_keydown(&ev));
        let _ = target.add_event_listener_with_callback("keydown", key.as_ref().unchecked_ref());
        key.forget();
        let me = self.clone();
        let focus = Closure::<dyn FnMut(web_sys::Event)>::new(move |ev: web_sys::Event| {
            let id = ev
                .target()
                .and_then(|t| t.dyn_into::<web_sys::Node>().ok())
                .and_then(|n| block_el_of(&n))
                .and_then(|b| b.get_attribute("data-block"));
            me.0.borrow_mut().focused = id;
        });
        let _ = target.add_event_listener_with_callback("focusin", focus.as_ref().unchecked_ref());
        focus.forget();
        let me = self.clone();
        let blur = Closure::<dyn FnMut(web_sys::Event)>::new(move |_| {
            me.0.borrow_mut().focused = None;
            // Leaving a block sends its edits at once.
            me.flush(None);
        });
        let _ = target.add_event_listener_with_callback("focusout", blur.as_ref().unchecked_ref());
        blur.forget();
        let me = self.clone();
        let click =
            Closure::<dyn FnMut(MouseEvent)>::new(move |ev: MouseEvent| me.on_page_click(&ev));
        let _ = target.add_event_listener_with_callback("click", click.as_ref().unchecked_ref());
        click.forget();
        let me = self.clone();
        let pointer =
            Closure::<dyn FnMut(web_sys::PointerEvent)>::new(move |ev: web_sys::PointerEvent| {
                me.on_pointer(&ev)
            });
        for kind in [
            "pointerdown",
            "pointermove",
            "pointerup",
            "pointercancel",
            "lostpointercapture",
        ] {
            let _ = target.add_event_listener_with_callback(kind, pointer.as_ref().unchecked_ref());
        }
        pointer.forget();
        let me = self.clone();
        let selchange = Closure::<dyn FnMut()>::new(move || me.send_caret());
        let _ = doc().add_event_listener_with_callback(
            "selectionchange",
            selchange.as_ref().unchecked_ref(),
        );
        selchange.forget();
    }
}

/// Builds the sidebar, toolbars, page strip, outline and zoom bar (plain DOM: Leptos view generics
/// cost far more wasm than these few static buttons) and returns the scroll area and the notebook
/// list element. Each surface shows its own parts (`.only-doc`/`.only-nb`, see `index.html`).
fn chrome(host: &HtmlElement, shell: Rc<RefCell<Option<Notes>>>) -> (HtmlElement, HtmlElement) {
    let shell2 = Rc::clone(&shell);
    let search_shell = Rc::clone(&shell);
    let swatches: String = ink_web::INK_COLORS
        .iter()
        .map(|c| format!("<button data-color=\"{c}\" class=\"sw\" style=\"background:{c}\" title=\"{c}\"></button>"))
        .collect();
    let widths: String = ink_web::INK_WIDTHS
        .iter()
        .map(|w| format!("<button data-width=\"{w}\" class=\"wd\" title=\"{w} px\"><i style=\"width:{}px;height:{}px\"></i></button>", w + 2.0, w + 2.0))
        .collect();
    host.set_inner_html(&format!(
        "<aside class=\"nblist\">\
         <div class=\"doc-search-wrap only-doc\"><span class=\"ic\" aria-hidden=\"true\">{}</span>\
         <input type=\"search\" class=\"doc-search\" placeholder=\"Search documents\" aria-label=\"Search documents\"></div>\
         <div class=\"nbhead\"><span class=\"nbtitle\"></span>\
         <span class=\"nbactions\">\
         <button type=\"button\" class=\"icon-btn\" data-act=\"import-pdf\" data-write title=\"Import PDF\" aria-label=\"Import PDF\">{}</button>\
         <button type=\"button\" class=\"icon-btn\" data-act=\"new-notebook\" data-write title=\"New notebook\" aria-label=\"New notebook\">{}</button>\
         <button type=\"button\" class=\"icon-btn\" data-act=\"new-doc\" data-write title=\"New document\" aria-label=\"New document\">{}</button>\
         </span></div>\
         <input type=\"file\" accept=\"application/pdf\" class=\"pdf-file\" hidden>\
         <div class=\"nbs\"></div>\
         <div class=\"ws-sections only-doc\"></div></aside>\
         <div class=\"notes-main\"><div class=\"bar\">\
         <span class=\"grp only-doc\">\
         <button type=\"button\" data-style=\"h1\" data-write title=\"Heading 1\">H1</button>\
         <button type=\"button\" data-style=\"h2\" data-write title=\"Heading 2\">H2</button>\
         <button type=\"button\" data-style=\"h3\" data-write title=\"Heading 3\">H3</button><span class=\"sep\" aria-hidden=\"true\"></span>\
         <button type=\"button\" class=\"icon-btn\" data-mark=\"bold\" data-write title=\"Bold (Ctrl+B)\" aria-label=\"Bold\">{}</button>\
         <button type=\"button\" class=\"icon-btn\" data-mark=\"italic\" data-write title=\"Italic (Ctrl+I)\" aria-label=\"Italic\">{}</button>\
         <button type=\"button\" class=\"icon-btn\" data-mark=\"underline\" data-write title=\"Underline (Ctrl+U)\" aria-label=\"Underline\">{}</button>\
         <button type=\"button\" class=\"icon-btn\" data-mark=\"strike\" data-write title=\"Strikethrough\" aria-label=\"Strikethrough\">{}</button>\
         <button type=\"button\" class=\"icon-btn\" data-mark=\"code\" data-write title=\"Inline code\" aria-label=\"Inline code\">{}</button>\
         <button type=\"button\" class=\"icon-btn\" data-mark=\"link\" data-write title=\"Insert link (Ctrl+K)\" aria-label=\"Insert link\">{}</button>\
         <span class=\"sep\" aria-hidden=\"true\"></span>\
         <button type=\"button\" class=\"icon-btn\" data-style=\"list\" data-write title=\"Bullet list\" aria-label=\"Bullet list\">{}</button>\
         <button type=\"button\" class=\"icon-btn\" data-style=\"quote\" data-write title=\"Quote\" aria-label=\"Quote\">{}</button>\
         <span class=\"sep\" aria-hidden=\"true\"></span>\
         <button type=\"button\" data-tool=\"text\" class=\"active\" title=\"Text mode\" aria-label=\"Text mode\">{}<span class=\"tlbl\">Text</span></button>\
         <button type=\"button\" data-tool=\"pen\" title=\"Margin pen\" aria-label=\"Margin pen\">{}<span class=\"tlbl\">Margin pen</span></button>\
         <button type=\"button\" data-tool=\"eraser\" title=\"Eraser\" aria-label=\"Eraser\">{}<span class=\"tlbl\">Eraser</span></button>\
         <button type=\"button\" data-act=\"margin-toggle\" class=\"margin-toggle\" title=\"Show or hide margin ink\">{}<span>Margin ink: Shown · 0 marks</span></button></span>\
         <span class=\"grp only-nb\">\
         <button type=\"button\" data-tool=\"pen\" title=\"Pen\" aria-label=\"Pen\">{}<span class=\"tlbl\">Pen</span></button>\
         <button type=\"button\" data-tool=\"highlighter\" title=\"Highlighter\" aria-label=\"Highlighter\">{}<span class=\"tlbl\">Highlight</span></button>\
         <button type=\"button\" data-tool=\"eraser\" title=\"Eraser\" aria-label=\"Eraser\">{}<span class=\"tlbl\">Eraser</span></button>\
         <button type=\"button\" data-tool=\"lasso\" title=\"Lasso select\" aria-label=\"Lasso select\">{}<span class=\"tlbl\">Lasso</span></button>\
         <button type=\"button\" data-act=\"lasso-delete\" data-write hidden title=\"Delete selection\" aria-label=\"Delete selection\">{}<span class=\"tlbl\">Delete</span></button><span class=\"sep\" aria-hidden=\"true\"></span>\
         {swatches}<span class=\"sep\" aria-hidden=\"true\"></span>{widths}<span class=\"sep\" aria-hidden=\"true\"></span>\
         <button type=\"button\" data-tool=\"text\" class=\"active\" title=\"Text mode\" aria-label=\"Text mode\">{}<span class=\"tlbl\">Text</span></button>\
         <span class=\"sep\" aria-hidden=\"true\"></span>\
         <button type=\"button\" data-act=\"import-pdf\" data-write title=\"Import PDF\" aria-label=\"Import PDF\">{}<span class=\"tlbl\">Import PDF</span></button>\
         <select class=\"tpl\" data-write title=\"Template of the next page\" aria-label=\"Page template\">\
         <option value=\"ruled\">Ruled</option><option value=\"grid\">Grid</option>\
         <option value=\"blank\">Blank</option></select></span>\
         </div><div class=\"workarea\">\
         <aside class=\"thumbs only-nb\"><div class=\"thead\"><span>PAGES</span>\
         <button type=\"button\" class=\"icon-btn\" data-act=\"toggle-thumbs\" title=\"Collapse page strip\" aria-label=\"Toggle page strip\">{}</button></div>\
         <div class=\"tlist\"></div><button type=\"button\" class=\"add-page-btn\" data-act=\"add-page\" data-write>{}<span>Page</span></button></aside>\
         <div class=\"notes-stage\"><div class=\"pages\"></div><div class=\"ws-viewer hidden\" tabindex=\"-1\"></div><div class=\"notes-empty hidden\"></div></div>\
         <aside class=\"outline only-doc\"><h4>OUTLINE</h4><div class=\"olist\"></div>\
         <h4>MARGIN INK</h4><div class=\"mlist\"></div></aside></div>\
         <div class=\"zoombar only-nb\"><button type=\"button\" class=\"icon-btn\" data-act=\"zoom-out\" title=\"Zoom out\" aria-label=\"Zoom out\">{}</button>\
         <button type=\"button\" data-act=\"fit\">Fit width</button><button type=\"button\" class=\"icon-btn\" data-act=\"zoom-in\" title=\"Zoom in\" aria-label=\"Zoom in\">{}</button>\
         <span class=\"zlabel\"></span><span class=\"pageof\"></span></div></div>",
        Icon::Search.svg(15),
        Icon::Upload.svg(16),
        Icon::Plus.svg(16),
        Icon::Plus.svg(16),
        Icon::Bold.svg(16),
        Icon::Italic.svg(16),
        Icon::Underline.svg(16),
        Icon::Strikethrough.svg(16),
        Icon::Code.svg(16),
        Icon::Link.svg(16),
        Icon::List.svg(16),
        Icon::Quote.svg(16),
        Icon::Type.svg(16),
        Icon::Pen.svg(16),
        Icon::Eraser.svg(16),
        Icon::Eye.svg(15),
        Icon::Pen.svg(16),
        Icon::Highlighter.svg(16),
        Icon::Eraser.svg(16),
        Icon::Lasso.svg(16),
        Icon::Trash.svg(16),
        Icon::Type.svg(16),
        Icon::Upload.svg(16),
        Icon::ChevronsLeft.svg(16),
        Icon::Plus.svg(15),
        Icon::Minus.svg(16),
        Icon::Plus.svg(16),
    ));
    let q = |s: &str| -> HtmlElement {
        host.query_selector(s)
            .ok()
            .flatten()
            .expect("chrome")
            .unchecked_into()
    };
    // Format buttons must not take focus from the block whose selection they change.
    let down = Closure::<dyn FnMut(MouseEvent)>::new(move |ev: MouseEvent| {
        let on_button = ev
            .target()
            .and_then(|t| t.dyn_into::<Element>().ok())
            .and_then(|e| e.closest("[data-mark],[data-style]").ok().flatten())
            .is_some();
        if on_button {
            ev.prevent_default();
        }
    });
    let host2 = host.clone();
    let click = Closure::<dyn FnMut(MouseEvent)>::new(move |ev: MouseEvent| {
        let Some(t) = ev.target().and_then(|t| t.dyn_into::<Element>().ok()) else {
            return;
        };
        let Some(b) = t.closest("button").ok().flatten() else {
            return;
        };
        let Some(s) = shell.borrow().clone() else {
            return;
        };
        let attr = |k: &str| b.get_attribute(k);
        if let Some(m) = attr("data-mark") {
            s.toggle(&m);
        } else if let Some(t) = attr("data-tool").and_then(|t| Tool::parse(&t)) {
            s.set_tool(t);
        } else if let Some(st) = attr("data-style") {
            s.set_style(match st.as_str() {
                "h1" => BlockStyle::Heading(1),
                "h2" => BlockStyle::Heading(2),
                "h3" => BlockStyle::Heading(3),
                "list" => BlockStyle::List,
                _ => BlockStyle::Quote,
            });
        } else if let Some(c) = attr("data-color") {
            s.set_ink_color(&c);
        } else if let Some(w) = attr("data-width").and_then(|w| w.parse::<f64>().ok()) {
            s.set_ink_width(w);
        } else if let Some(i) = attr("data-thumb").and_then(|i| i.parse::<usize>().ok()) {
            s.scroll_to_page(i);
        } else if let Some(id) = attr("data-goto") {
            s.scroll_to_block(&id);
        } else if let Some(path) = attr("data-ws-doc") {
            crate::shell_web::close_sheets();
            s.open_workspace_doc_by_path(path);
        } else if let Some(hid) = attr("data-md-goto") {
            crate::shell_web::close_sheets();
            if let Some(el) = host2
                .query_selector(&format!(".ws-viewer #{hid}"))
                .ok()
                .flatten()
            {
                el.scroll_into_view();
            }
        } else {
            match attr("data-act").as_deref() {
                Some("ws-refresh") => s.load_workspace_docs(),
                Some("ws-reload-file") => {
                    if let Some(p) = s.0.borrow().ws_open_path.clone() {
                        s.open_workspace_doc_by_path(p);
                    }
                }
                Some("ws-copy-path") => {
                    if let Some(p) = attr("data-path") {
                        crate::shell_web::copy_text(&p);
                    }
                }
                Some("open-ws-settings") => {
                    crate::shell_web::close_sheets();
                    crate::shell_web::open_workspace_settings();
                }
                Some("import-pdf") => {
                    if let Some(input) = host2.query_selector("input.pdf-file").ok().flatten() {
                        input.unchecked_into::<HtmlElement>().click();
                    }
                }
                Some("new-doc") => s.create_notebook(PageTemplate::Doc),
                Some("new-notebook") => s.create_notebook(PageTemplate::Ruled),
                Some("add-page") => s.add_page(s.template_choice()),
                Some("toggle-thumbs") => {
                    if let Ok(Some(strip)) = host2.query_selector(".thumbs") {
                        let collapsed = strip.class_list().toggle("collapsed").unwrap_or(false);
                        b.set_inner_html(&if collapsed {
                            Icon::ChevronsRight.svg(16)
                        } else {
                            Icon::ChevronsLeft.svg(16)
                        });
                        let _ = b.set_attribute(
                            "title",
                            if collapsed {
                                "Expand page strip"
                            } else {
                                "Collapse page strip"
                            },
                        );
                        // The scroll area changed width: pages stay centred.
                        s.relayout();
                    }
                }
                Some("zoom-in") => s.zoom_by(1),
                Some("zoom-out") => s.zoom_by(-1),
                Some("fit") => s.fit_width(),
                Some("margin-toggle") => s.toggle_margin_ink(),
                Some("lasso-delete") => s.delete_selection(),
                _ => {}
            }
        }
    });
    for sel in [
        ".bar",
        ".nblist",
        ".thumbs",
        ".outline",
        ".zoombar",
        ".notes-empty",
        ".ws-viewer",
    ] {
        let target = q(sel);
        let _ = target.add_event_listener_with_callback("mousedown", down.as_ref().unchecked_ref());
        let _ = target.add_event_listener_with_callback("click", click.as_ref().unchecked_ref());
    }
    let search_input: HtmlInputElement = q("input.doc-search").unchecked_into();
    let search_ref = search_input.clone();
    let on_search = Closure::<dyn FnMut()>::new(move || {
        if let Some(s) = search_shell.borrow().clone() {
            let nbs = {
                let mut st = s.0.borrow_mut();
                st.ws_query = search_ref.value();
                st.list.clone()
            };
            s.render_list(&nbs);
            s.render_ws_sections();
        }
    });
    search_input.set_oninput(Some(on_search.as_ref().unchecked_ref()));
    on_search.forget();
    let stage = q(".notes-stage");
    let dismiss = Closure::<dyn FnMut(MouseEvent)>::new(|_: MouseEvent| {
        crate::shell_web::close_sheets();
    });
    let _ = stage.add_event_listener_with_callback("pointerdown", dismiss.as_ref().unchecked_ref());
    dismiss.forget();
    down.forget();
    click.forget();
    let file_input: HtmlInputElement = q("input.pdf-file").unchecked_into();
    let input = file_input.clone();
    let change = Closure::<dyn FnMut()>::new(move || {
        let file = input.files().and_then(|f| f.get(0));
        // Cleared so picking the same file again fires `change` again.
        input.set_value("");
        if let (Some(file), Some(s)) = (file, shell2.borrow().clone()) {
            s.import_pdf(file);
        }
    });
    file_input.set_onchange(Some(change.as_ref().unchecked_ref()));
    change.forget();
    // Focusable by script so Delete and Escape reach a lasso selection once ink mode has blurred
    // everything else.
    let _ = q(".pages").set_attribute("tabindex", "-1");
    (q(".pages"), q(".nbs"))
}

/// The notes view: one host element; the editor builds its own DOM inside it on first use.
#[component]
pub(crate) fn NotesView(
    status: RwSignal<String>,
    active: RwSignal<bool>,
    filter: RwSignal<NotesFilter>,
) -> impl IntoView {
    let host = NodeRef::<leptos::html::Div>::new();
    let started = std::cell::Cell::new(false);
    let shell: Rc<RefCell<Option<Notes>>> = Rc::new(RefCell::new(None));
    let on_tab = Rc::clone(&shell);
    Effect::new(move |_| {
        filter.track();
        let s = on_tab.borrow().clone();
        if let Some(s) = s {
            s.apply_filter();
        }
    });
    // Started on first use, so the canvas view alone opens no second socket.
    Effect::new(move |_| {
        let (true, Some(div)) = (active.get(), host.get()) else {
            return;
        };
        if started.replace(true) {
            return;
        }
        let host: HtmlElement = div.unchecked_into();
        let shell = Rc::clone(&shell);
        let (area, list_el) = chrome(&host, Rc::clone(&shell));
        spawn_local(async move {
            if let Err(e) = crate::web::start_session().await {
                return status.set(format!("Could not load: {}", api_message(&e)));
            }
            match crate::web::resolve_project().await {
                Ok(Some(p)) => {
                    *shell.borrow_mut() = Some(Notes::start(area, list_el, status, filter, p))
                }
                Ok(None) => status.set(
                    "No project is open. Open one in the main app or add ?project=<id>.".into(),
                ),
                Err(e) => status.set(format!("Could not load: {}", api_message(&e))),
            }
        });
    });
    view! {
        <div class="notes" class:documents=move || filter.get() == NotesFilter::Documents node_ref=host></div>
    }
}
