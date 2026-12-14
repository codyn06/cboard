//! Browser side of Unified Notes (#283): pages stacked by `layout_pages`, template backgrounds on a
//! canvas per page, one `contenteditable` per `RichBlock`, `beforeinput` mapped to scene ops and
//! batched to `POST scene/ops`, the `[[` picker on the graph query route, and live carets over
//! `/ws/scene/:id`. The logic lives in [`crate::notes`]; this file only touches the DOM.

use crate::model::SceneResponse;
use crate::notes::{
    add_block_ops, add_page_ops, apply_local, blocks_to_rerender, classify_after_load,
    create_notebook_ops, diff_edit, give_up_replay, input_action, insert_link_ops, keeps_open,
    merge_ops, nearest_block, notebooks, on_changed_hint, op_block, pages_near_view, pages_of,
    pdf_import_url, pdf_page_url, picker_rows, picker_trigger, picker_url, render_html,
    replay_fetch_applies, replay_plan, split_ops, structural_after_flush, text_of, toggle_mark_ops,
    Batch, HintStep, InputAction, Notebook, NotesFilter, Page, SplitGate, BATCH_MS, NEAR_BLOCK_PX,
};
use crate::web::{fetch_body, fetch_json, window};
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
/// Page padding of a `doc` page (its fixed content width is the page width minus twice this).
const DOC_PAD: f64 = 72.0;
/// Left margin of the page column in the scroll area.
const LEFT: f64 = 24.0;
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
/// Refetch attempts after a refused batch before the typing is given up (1 s, 2 s, 4 s apart).
const REPLAY_RETRIES: u32 = 3;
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
    project: String,
    csrf: String,
    editable: bool,
    pages: Vec<Page>,
    boxes: Vec<Aabb>,
    focused: Option<String>,
    batch: Batch,
    in_flight: HashSet<String>,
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
    replay_refused: Vec<SceneOp>,
    replay_queued: Vec<SceneOp>,
    /// Read only after a replay was given up, until the notebook is reopened. Kept apart from
    /// `editable`, which the socket's ready/perm frames reset.
    stalled: bool,
    /// The last notebook read hit the server's row cap: pen and eraser are off.
    truncated: bool,
    ink: InkState,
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
}

#[derive(Clone)]
pub(crate) struct Notes(Rc<RefCell<State>>);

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
    s.replay_refused.clear();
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
        csrf: String,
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
            project,
            csrf,
            editable: false,
            pages: Vec::new(),
            boxes: Vec::new(),
            focused: None,
            batch: Batch::default(),
            in_flight: HashSet::new(),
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
            replay_refused: Vec::new(),
            replay_queued: Vec::new(),
            stalled: false,
            truncated: false,
            ink: InkState::default(),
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
        })));
        me.listen();
        me.connect();
        me.load_list();
        let tick = me.clone();
        let fade = Closure::<dyn FnMut()>::new(move || tick.fade_carets());
        let _ = window().set_interval_with_callback_and_timeout_and_arguments_0(
            fade.as_ref().unchecked_ref(),
            500,
        );
        fade.forget();
        me
    }

    /// Editing is allowed: the socket grants edit and no replay was given up.
    fn can_edit(&self) -> bool {
        let s = self.0.borrow();
        s.editable && !s.stalled
    }

    fn status(&self, s: impl Into<String>) {
        self.0.borrow().status.set(s.into());
    }

    fn ops_url(&self) -> (String, String) {
        let s = self.0.borrow();
        (
            format!("/v1/projects/{}/scene/ops", s.project),
            s.csrf.clone(),
        )
    }

    /// The notebook list (all rows: notebooks are roots, so they come first in depth order).
    pub(crate) fn load_list(&self) {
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
                }
                Err(e) => me.status(format!("Could not list notebooks: {e}")),
            }
        });
    }

    /// The notebook buttons (plain DOM: a Leptos `<For>` costs more wasm than this list is worth).
    fn render_list(&self, nbs: &[Notebook]) {
        let (lel, current, filter) = {
            let s = self.0.borrow();
            (
                s.list_el.clone(),
                s.current.clone(),
                s.filter.get_untracked(),
            )
        };
        lel.set_inner_html("");
        // The open notebook stays listed even when it no longer matches (a remote edit changed its
        // first page), so it never loses its entry.
        for nb in nbs
            .iter()
            .filter(|nb| filter.shows(nb) || current.as_deref() == Some(nb.id.as_str()))
        {
            let b = el(
                "button",
                if current.as_deref() == Some(nb.id.as_str()) {
                    "nb active"
                } else {
                    "nb"
                },
            );
            b.set_text_content(Some(&nb.title));
            let (me, id) = (self.clone(), nb.id.clone());
            let click = Closure::<dyn FnMut()>::new(move || me.open(id.clone()));
            b.set_onclick(Some(click.as_ref().unchecked_ref()));
            click.forget();
            let _ = lel.append_child(&b);
        }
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
            let (url, csrf) = me.ops_url();
            match fetch_json("POST", &url, Some(&ops), Some(&csrf)).await {
                Ok(r) => {
                    let id = r["created"][0]["node_id"].as_str().map(str::to_owned);
                    me.load_list();
                    // The tab changed while the create was in flight: list it, do not open it there.
                    if filter.get_untracked() != tab {
                        return;
                    }
                    if let Some(id) = id {
                        me.open(id);
                    }
                }
                Err(e) => me.status(format!("Could not create a notebook: {e}")),
            }
        });
    }

    pub(crate) fn add_page(&self, template: PageTemplate) {
        let Some(nb) = self.0.borrow().current.clone() else {
            return;
        };
        self.post(add_page_ops(&nb, template), |_, _| {});
    }

    pub(crate) fn open(&self, id: String) {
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
        let nbs = self.0.borrow().list.clone();
        self.render_list(&nbs);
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
            // A pending replay belongs to the notebook being left.
            s.after_fetch.clear();
            s.stalled = false;
            s.truncated = false;
            s.force.clear();
            s.ink.reset();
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
            // Dropped keystrokes of the notebook being left; other messages stay visible.
            if s.status.get_untracked() == "Saving…" {
                s.status.set(String::new());
            }
        }
        self.sync_tool_ui();
    }

    /// Sends ops now (structural edits); `then` gets the reply and this shell.
    fn post(&self, ops: Value, then: impl FnOnce(&Notes, Value) + 'static) {
        self.post_result(ops, move |me, r| match r {
            Ok(v) => then(me, v),
            Err(e) => me.status(format!("Edit refused: {e}")),
        });
    }

    /// Like [`Self::post`], but `then` also gets failures (ink saves and deletes need them).
    fn post_result(&self, ops: Value, then: impl FnOnce(&Notes, Result<Value, String>) + 'static) {
        let me = self.clone();
        spawn_local(async move {
            let (url, csrf) = me.ops_url();
            then(&me, fetch_json("POST", &url, Some(&ops), Some(&csrf)).await);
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
    /// One POST is in flight at a time: ops typed meanwhile wait in the batch and go next.
    fn flush(&self, then: Option<Then>) {
        let (ops, waiters) = {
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
            let ops = s.batch.take();
            for op in &ops {
                if let SceneOp::EditText { node, .. } | SceneOp::Mark { node, .. } = op {
                    s.in_flight.insert(node.clone());
                }
            }
            s.posting = !ops.is_empty();
            (ops, std::mem::take(&mut s.after_flush))
        };
        if ops.is_empty() {
            for f in waiters {
                f(self, true);
            }
            return;
        }
        let me = self.clone();
        spawn_local(async move {
            let (url, csrf) = me.ops_url();
            let body = serde_json::to_value(&ops).unwrap_or(Value::Null);
            let res = fetch_json("POST", &url, Some(&body), Some(&csrf)).await;
            {
                let mut s = me.0.borrow_mut();
                s.posting = false;
                s.in_flight.clear();
            }
            let ok = res.is_ok();
            match res {
                // Reconcile after the flush: blocks without pending ops take the server's text.
                Ok(_) => me.refetch(),
                // Positions went stale (a remote edit landed first): the whole batch was refused.
                // The ops queued on those blocks are held with it, the server's text is taken,
                // and the typing is re-applied once a fetch that started after the refusal is in.
                Err(e) if e.contains("INVALID_RANGE") => {
                    let blocks: HashSet<String> =
                        ops.iter().filter_map(op_block).map(str::to_owned).collect();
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
                        s.replay_refused = ops;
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
                Err(e) => {
                    me.status(format!("Edit refused: {e}"));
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
                !s.batch.is_empty() || !s.after_flush.is_empty()
            };
            if more {
                me.flush(None);
            }
        });
    }

    /// Continues the replay of refusal `after` once a fetch ended. On success the held typing is
    /// re-inserted at the start of the refused run (clamped to the server text) and the batch is
    /// flushed. A failed fetch is retried (1 s, 2 s, 4 s); after the last one the typing is
    /// dropped and the notebook turns read only until it is reopened.
    fn replay_step(&self, id: u64, ok: bool, attempt: u32) {
        let live = move |me: &Notes| {
            let s = me.0.borrow();
            s.replaying && s.replay_id == id
        };
        if !live(self) {
            return; // Cleared by open() or a notebook switch.
        }
        if !ok && attempt < REPLAY_RETRIES {
            let me = self.clone();
            let cb = Closure::once_into_js(move || {
                if live(&me) {
                    me.refetch_then_ok(move |me, ok| me.replay_step(id, ok, attempt + 1));
                }
            });
            let _ = window().set_timeout_with_callback_and_timeout_and_arguments_0(
                cb.unchecked_ref(),
                1000 << attempt,
            );
            return;
        }
        if !ok {
            {
                let mut s = self.0.borrow_mut();
                let mut held = std::mem::take(&mut s.replay_refused);
                held.append(&mut s.replay_queued);
                let forced = give_up_replay(held, &mut s.batch);
                s.force.extend(forced);
                s.stalled = true;
                clear_replay(&mut s);
            }
            self.sync_tool_ui();
            self.status("Typing not saved — reload the notebook");
            // Ops on other blocks still go out; the refetch shows the server text read only.
            self.flush(None);
            self.refetch();
            return;
        }
        let plan = {
            let s = self.0.borrow();
            replay_plan(&s.replay_refused, &s.replay_queued)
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
            let mut out = None;
            for p in &mut s.pages {
                if let Some(b) = p.blocks.iter_mut().find(|b| b.id == block) {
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
                // Nothing to fetch: a replay waiting on this fetch can never finish.
                clear_replay(&mut s);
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
                if !same_nb {
                    clear_replay(&mut s);
                }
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
                            let blocks: HashSet<String> = s
                                .replay_refused
                                .iter()
                                .filter_map(op_block)
                                .map(str::to_owned)
                                .collect();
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
                    Err(e) => me.status(format!("Could not load the notebook: {e}")),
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
            pending.extend(s.in_flight.iter().cloned());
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
        for p in &mut pages {
            for b in &mut p.blocks {
                if let Some(local) = keep.get(&b.id) {
                    b.spans = local.spans.clone();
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
                px(&flow, "padding", DOC_PAD);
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
                        _ => "paragraph",
                    },
                );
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
        let mut sizes = Vec::new();
        for p in &pages {
            let mut h = p.h;
            if p.template == PageTemplate::Doc {
                if let Some(flow) = root
                    .query_selector(&format!("[data-page=\"{}\"] .flow", p.id))
                    .ok()
                    .flatten()
                {
                    let flow: HtmlElement = flow.unchecked_into();
                    h = h.max(f64::from(flow.scroll_height()));
                }
            }
            sizes.push((p.w, h));
        }
        let boxes = layout_pages(&sizes);
        for (p, b) in pages.iter().zip(&boxes) {
            let Some(pel) = root
                .query_selector(&format!("[data-page=\"{}\"]", p.id))
                .ok()
                .flatten()
            else {
                continue;
            };
            let pel: HtmlElement = pel.unchecked_into();
            px(&pel, "top", b.min.y + LEFT);
            px(&pel, "left", LEFT);
            px(&pel, "height", b.height());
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
        let bottom = boxes.last().map_or(0.0, |b| b.max.y) + 2.0 * LEFT;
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
    }

    /// Starts loading the images of PDF pages near the scrolled view (#285: lazy, per page).
    fn load_pdf_images(&self) {
        let (root, pages, boxes) = {
            let s = self.0.borrow();
            (s.root.clone(), s.pages.clone(), s.boxes.clone())
        };
        let top = f64::from(root.scroll_top()) - LEFT;
        let height = f64::from(root.client_height()).max(1.0);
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
        let (url, csrf, current) = {
            let s = self.0.borrow();
            let current = s.current.clone();
            (
                pdf_import_url(&s.project, current.as_deref(), &file.name()),
                s.csrf.clone(),
                current,
            )
        };
        self.status(format!("Importing {}…", file.name()));
        let me = self.clone();
        let filter = self.0.borrow().filter;
        let tab = filter.get_untracked();
        spawn_local(async move {
            let body: &wasm_bindgen::JsValue = file.as_ref();
            match fetch_body("POST", &url, Some(("application/pdf", body)), Some(&csrf)).await {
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
                Err(e) => me.status(format!("Could not import the PDF: {e}")),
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
        let value = if key == "link" {
            match window().prompt_with_message("Link URL (https://…)") {
                Ok(Some(u)) if !u.trim().is_empty() => json!(u.trim()),
                _ => return,
            }
        } else {
            json!(true)
        };
        self.local_ops(&id, toggle_mark_ops(&id, &b.spans, s, e, key, value), e);
    }

    fn on_keydown(&self, ev: &KeyboardEvent) {
        if ev.key() == "Escape" {
            self.close_picker();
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
        let at = (
            f64::from(ev.client_x()) - pr.left(),
            f64::from(ev.client_y()) - pr.top(),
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
                                r.left() - pr.left(),
                                r.top() - pr.top(),
                                r.width(),
                                r.height(),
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
        let (x, y) = (
            r.left() - base.left() + f64::from(root.scroll_left()) - LEFT,
            r.top() - base.top() + f64::from(root.scroll_top()) - LEFT,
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
        let mut s = self.0.borrow_mut();
        let r = s.remotes.entry(c.peer).or_insert_with(|| {
            let e = el("div", "caret");
            let _ = e.style().set_property("background", &colour(c.peer));
            let _ = root.append_child(&e);
            Remote { el: e, seen: 0.0 }
        });
        r.seen = now();
        r.el.set_class_name("caret");
        px(&r.el, "left", f64::from(c.x) + LEFT);
        px(&r.el, "top", f64::from(c.y) + LEFT);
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
        let on_close = Closure::<dyn FnMut(web_sys::CloseEvent)>::new(move |_| {
            me.0.borrow_mut().editable = false;
            me.0.borrow_mut().ws = None;
            me.sync_tool_ui();
            me.status("Disconnected. Reconnecting…");
            let again = me.clone();
            let retry = Closure::once_into_js(move || again.connect());
            let _ = window()
                .set_timeout_with_callback_and_timeout_and_arguments_0(retry.unchecked_ref(), 2000);
        });
        ws.set_onclose(Some(on_close.as_ref().unchecked_ref()));
        on_close.forget();
        self.0.borrow_mut().ws = Some(ws);
    }

    fn listen(&self) {
        let root = self.0.borrow().root.clone();
        let target: &web_sys::EventTarget = root.as_ref();
        let me = self.clone();
        let scroll = Closure::<dyn FnMut()>::new(move || me.load_pdf_images());
        let _ = target.add_event_listener_with_callback("scroll", scroll.as_ref().unchecked_ref());
        scroll.forget();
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

/// Builds the sidebar and toolbar (plain DOM: Leptos view generics cost far more wasm than these
/// few static buttons) and returns the scroll area and the notebook list element.
fn chrome(host: &HtmlElement, shell: Rc<RefCell<Option<Notes>>>) -> (HtmlElement, HtmlElement) {
    let shell2 = Rc::clone(&shell);
    host.set_inner_html(
        "<aside class=\"nblist\"><button data-act=\"new-doc\">New document</button>\
         <button data-act=\"new-notebook\">New notebook</button>\
         <button data-act=\"import-pdf\">Import PDF</button>\
         <input type=\"file\" accept=\"application/pdf\" class=\"pdf-file\" hidden>\
         <div class=\"nbs\"></div></aside>\
         <div class=\"notes-main\"><div class=\"bar\">\
         <button data-mark=\"bold\"><b>B</b></button><button data-mark=\"italic\"><i>I</i></button>\
         <button data-mark=\"code\">Code</button><button data-mark=\"link\">Link</button>\
         <span class=\"sep\"></span><button data-tool=\"text\" class=\"active\">Text</button>\
         <button data-tool=\"pen\">Pen</button><button data-tool=\"eraser\">Eraser</button>\
         <span class=\"sep\"></span><span>Add page:</span>\
         <button data-page=\"doc\">doc</button><button data-page=\"ruled\">ruled</button>\
         <button data-page=\"grid\">grid</button><button data-page=\"blank\">blank</button>\
         </div><div class=\"pages\"></div></div>",
    );
    let q = |s: &str| -> HtmlElement {
        host.query_selector(s)
            .ok()
            .flatten()
            .expect("chrome")
            .unchecked_into()
    };
    // Mark buttons must not take focus from the block whose selection they format.
    let down = Closure::<dyn FnMut(MouseEvent)>::new(move |ev: MouseEvent| {
        let on_button = ev
            .target()
            .and_then(|t| t.dyn_into::<Element>().ok())
            .and_then(|e| e.closest("[data-mark]").ok().flatten())
            .is_some();
        if on_button {
            ev.prevent_default();
        }
    });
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
        if let Some(m) = b.get_attribute("data-mark") {
            s.toggle(&m);
        } else if let Some(t) = b.get_attribute("data-tool").and_then(|t| Tool::parse(&t)) {
            s.set_tool(t);
        } else if let Some(p) = b
            .get_attribute("data-page")
            .and_then(|p| PageTemplate::parse(&p))
        {
            s.add_page(p);
        } else if b.get_attribute("data-act").as_deref() == Some("import-pdf") {
            if let Some(input) = b
                .parent_element()
                .and_then(|a| a.query_selector("input.pdf-file").ok().flatten())
            {
                let input: HtmlElement = input.unchecked_into();
                input.click();
            }
        } else if let Some(t) = match b.get_attribute("data-act").as_deref() {
            Some("new-doc") => Some(PageTemplate::Doc),
            Some("new-notebook") => Some(PageTemplate::Ruled),
            _ => None,
        } {
            s.create_notebook(t);
        }
    });
    let bar = q(".bar");
    let aside = q(".nblist");
    for target in [&bar, &aside] {
        let _ = target.add_event_listener_with_callback("mousedown", down.as_ref().unchecked_ref());
        let _ = target.add_event_listener_with_callback("click", click.as_ref().unchecked_ref());
    }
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
            let session = match fetch_json("GET", "/v1/session", None, None).await {
                Ok(s) => s,
                Err(e) => return status.set(format!("Could not load: {e}")),
            };
            let csrf = session["csrf_token"]
                .as_str()
                .unwrap_or_default()
                .to_owned();
            match crate::web::resolve_project().await {
                Ok(Some(p)) => {
                    *shell.borrow_mut() = Some(Notes::start(area, list_el, status, filter, p, csrf))
                }
                Ok(None) => status.set(
                    "No project is open. Open one in the main app or add ?project=<id>.".into(),
                ),
                Err(e) => status.set(format!("Could not load: {e}")),
            }
        });
    });
    view! {
        <div class="notes" class:documents=move || filter.get() == NotesFilter::Documents node_ref=host></div>
    }
}
