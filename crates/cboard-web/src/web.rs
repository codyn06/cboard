//! Browser side of the shell: the Leptos page, pointer and wheel input, drawing, HTTP and the
//! scene socket. The Design tab (#286) draws the project's `surface: "design"` canvas; all
//! geometry, tree and op logic lives in [`crate::design`] and `cboard-canvas`.

use crate::design::{
    boot, create_design_canvas_ops, create_ops, create_page_ops, created_page, fit_camera,
    is_resize, next_page_title, pages_of, press_action, Boot, DesignScene, HiddenGate,
    PageCreateGate, Press, Shape, Tool, DEFAULT_SIZE, MIN_SIZE,
};
use crate::icons::{brand_svg, Icon};
use crate::model::{
    settle_after_write, Conn, ConnEvent, DesignPage, SceneResponse, Settling, WriteQueue,
    CLICK_SLOP,
};
use crate::notes::NotesFilter;
use crate::shell::{
    api_message, fault_of, is_uuid, session_expired, show_breadcrumb, show_share, status_of,
    status_pill_text, Fault, View,
};
use crate::shell_web::{self, Nav};
use cboard_canvas::design::{handle_at, handle_point, resize, to_local, Handle, HANDLES};
use cboard_canvas::{Aabb, Camera, Point};
use leptos::prelude::*;
use serde_json::Value;
use std::{cell::RefCell, collections::HashMap, rc::Rc, sync::Arc};
use wasm_bindgen::{closure::Closure, JsCast, JsValue};
use wasm_bindgen_futures::{spawn_local, JsFuture};
use web_sys::{
    AddEventListenerOptions, BinaryType, CanvasRenderingContext2d, Headers, HtmlCanvasElement,
    KeyboardEvent, MessageEvent, PointerEvent, Request, RequestCredentials, RequestInit, Response,
    WebSocket, WheelEvent,
};

/// Half the side of a resize handle, in screen px.
const HANDLE_PX: f64 = 5.0;
/// Each zoom button press multiplies or divides the zoom by this.
const ZOOM_STEP: f64 = 1.25;
/// Screen px kept around the content by Fit.
const FIT_PAD: f64 = 48.0;
/// Size of the frame the empty state's "Add frame" creates, in world px.
const NEW_FRAME: (f64, f64) = (400.0, 300.0);

/// Signals shared by the canvas shell and the side panel.
#[derive(Clone, Copy)]
pub(crate) struct Ui {
    pub status: RwSignal<String>,
    pub tool: RwSignal<Tool>,
    pub scene: RwSignal<Option<Arc<DesignScene>>>,
    pub selected: RwSignal<Option<String>>,
    pub editable: RwSignal<bool>,
    /// The Canvas scene socket, for the top bar's pill.
    pub conn: RwSignal<Conn>,
    pub title: RwSignal<String>,
    /// The open project's id, empty until `init` resolves it.
    pub project: RwSignal<String>,
    /// The camera zoom, for the zoom readout.
    pub zoom: RwSignal<f64>,
    /// The project's design canvases (the Pages list) and the one shown.
    pub pages: RwSignal<Vec<DesignPage>>,
    pub page: RwSignal<Option<String>>,
    /// The Layers list shows frames only.
    pub frames_only: RwSignal<bool>,
    /// The Canvas tab is showing; its scene reads wait while it is not (#332).
    pub shown: RwSignal<bool>,
    /// Why the project cannot be shown, for the error and pairing screens (#317).
    pub fault: RwSignal<Option<Fault>>,
}

impl Ui {
    /// Whether this session may add nodes now: edit rights and a whole (not truncated) read.
    pub fn can_add(self) -> bool {
        self.editable.get() && self.scene.get().is_none_or(|s| s.can_restructure())
    }
}

#[wasm_bindgen::prelude::wasm_bindgen(start)]
pub fn start() {
    leptos::mount::mount_to_body(App);
}

#[component]
fn App() -> impl IntoView {
    // `?view=` (or the older `?notes`) in the URL picks the first view.
    let start = View::from_search(&window().location().search().unwrap_or_default());
    let ui = Ui {
        status: RwSignal::new(String::from("Loading…")),
        tool: RwSignal::new(Tool::Select),
        scene: RwSignal::new(None),
        selected: RwSignal::new(None),
        editable: RwSignal::new(false),
        conn: RwSignal::new(Conn::Connecting),
        title: RwSignal::new(String::new()),
        project: RwSignal::new(String::new()),
        zoom: RwSignal::new(1.0),
        pages: RwSignal::new(Vec::new()),
        page: RwSignal::new(None),
        frames_only: RwSignal::new(false),
        shown: RwSignal::new(start == View::Canvas),
        fault: RwSignal::new(None),
    };
    let notes_status = RwSignal::new(String::new());
    let view = RwSignal::new(start);
    // Set only by the two notes tabs, so visiting Canvas never re-filters the open notebook.
    let notes_filter = RwSignal::new(if start == View::Documents {
        NotesFilter::Documents
    } else {
        NotesFilter::Notebooks
    });
    let notes_started = RwSignal::new(start.is_notes());
    let graph_started = RwSignal::new(start == View::Graph);
    let nav = Nav {
        view,
        ui,
        notes_started,
        notes_filter,
        graph_started,
    };
    // The shell keeps its socket while hidden but reads the scene only when shown (#332).
    Effect::new(move |_| {
        let shown = view.get() == View::Canvas;
        ui.shown.set(shown);
        with_shell(|s| s.set_shown(shown));
    });
    let canvas = NodeRef::<leptos::html::Canvas>::new();
    let started = std::cell::Cell::new(false);
    Effect::new(move |_| {
        if let Some(el) = canvas.get() {
            if !started.replace(true) {
                Shell::start(el, ui);
            }
        }
    });
    let tool_button = move |(t, key, icon, name): (Tool, &'static str, Icon, &'static str)| {
        view! {
            <button type="button" class:active=move || ui.tool.get() == t
                title=format!("{name} ({key})")
                aria-label=name
                aria-pressed=move || (ui.tool.get() == t).to_string()
                prop:disabled=move || t.creates() && !ui.can_add()
                on:click=move |_| ui.tool.set(t)>
                <span class="icon" aria-hidden="true" inner_html=icon.svg(18)></span>
                <kbd aria-hidden="true">{key}</kbd>
            </button>
        }
    };
    // Edit rights lost (or a truncated read): a create tool falls back to Select.
    Effect::new(move |_| {
        if !ui.can_add() && ui.tool.get_untracked().creates() {
            ui.tool.set(Tool::Select);
        }
    });
    let empty = move || ui.scene.get().is_some_and(|s| s.is_empty());
    let top = NodeRef::<leptos::html::Header>::new();
    let bar = TopBar { top, nav };
    // One Effect per signal on plain DOM (as `chrome()` in notes_web): Leptos views cost more wasm.
    Effect::new(move |_| {
        let title = ui.title.get();
        let fault_active =
            ui.fault.get().is_some_and(|f| f != Fault::NoProject) && !view.get().is_hub();
        let show = show_breadcrumb(&title, fault_active);
        if let Some(t) = bar.part(".title") {
            t.set_text_content(Some(&title));
            let _ = t.class_list().toggle_with_force("hidden", !show);
        }
        if let Some(c) = bar.part(".crumb") {
            let _ = c.class_list().toggle_with_force("hidden", !show);
        }
    });
    Effect::new(move |_| {
        let now = view.get();
        for (sel, v) in [
            ("[data-s=canvas]", View::Canvas),
            ("[data-s=notebooks]", View::Notebooks),
            ("[data-s=documents]", View::Documents),
            ("[data-s=graph]", View::Graph),
            ("[data-s=settings]", View::Settings),
        ] {
            if let Some(b) = bar.part(sel) {
                let _ = b.class_list().toggle_with_force("active", now == v);
                if now == v {
                    let _ = b.set_attribute("aria-current", "page");
                } else {
                    let _ = b.remove_attribute("aria-current");
                }
            }
        }
    });
    Effect::new(move |_| {
        let p = ui.project.get();
        let fault = ui.fault.get();
        let can = show_share(&p, fault.is_some());
        if let Some(b) = bar.part("[data-s=graph]") {
            let off = p.is_empty() || fault.is_some();
            let _ = b.class_list().toggle_with_force("disabled", off);
            let _ = if off {
                b.set_attribute("disabled", "")
            } else {
                b.remove_attribute("disabled")
            };
        }
        if let Some(sh) = bar.part(".tb-btn.share") {
            let _ = sh.class_list().toggle_with_force("hidden", !can);
            let _ = if can {
                sh.remove_attribute("disabled")
            } else {
                sh.set_attribute("disabled", "")
            };
        }
    });
    Effect::new(move |_| {
        let c = ui.conn.get();
        let fault = ui.fault.get();
        let fault_active = fault.is_some_and(|f| f != Fault::NoProject) && !view.get().is_hub();
        let raw = if bar.on_notes() {
            notes_status.get()
        } else {
            ui.status.get()
        };
        let label = status_pill_text(c.label(), &raw, fault.is_some());
        let hide_pill = fault_active && matches!(fault, Some(Fault::NotFound | Fault::Forbidden));
        if let Some(p) = bar.part(".pill") {
            let mut cls = format!("pill {}", c.class());
            if hide_pill {
                cls.push_str(" hidden");
            }
            p.set_class_name(&cls);
            p.set_text_content(Some(label));
            let _ = p.set_attribute("title", label);
            let _ = p.set_attribute("aria-label", label);
        }
    });
    // Home, Settings, the palette and the error screens live in shell_web (#317).
    let hub_ref = NodeRef::<leptos::html::Main>::new();
    let fault_ref = NodeRef::<leptos::html::Div>::new();
    let mounted = std::cell::Cell::new(false);
    Effect::new(move |_| {
        if let (Some(h), Some(f)) = (hub_ref.get(), fault_ref.get()) {
            if !mounted.replace(true) {
                shell_web::mount(h.unchecked_into(), f.unchecked_into(), nav);
            }
        }
    });
    Effect::new(move |_| shell_web::on_view(view.get()));
    Effect::new(move |_| shell_web::on_project(ui.project.get()));
    Effect::new(move |_| shell_web::on_fault(ui.fault.get(), view.get()));
    let on_notes = move || bar.on_notes();
    view! {
        <header class="topbar" node_ref=top></header>
        <div class="banner" class:hidden=move || ui.conn.get() != Conn::ReadOnly>
            "View only: you can look around but not edit this project."
        </div>
        // Both views stay mounted once started (their shells hold DOM references); CSS hides one.
        <div class="design-wrap" class:hidden=move || view.get() != View::Canvas>
            <crate::design_web::PagesPanel ui=ui />
            <div class="stage" class:hand=move || ui.tool.get() == Tool::Hand>
                <canvas node_ref=canvas></canvas>
                <div class="empty-state" class:hidden=move || !empty()>
                    <div class="empty-icon" aria-hidden="true" inner_html=Icon::Frame.svg(22)></div>
                    <div class="empty-title">
                        {move || if ui.editable.get() { "Start with a frame" } else { "This page is empty" }}
                    </div>
                    <p>
                        {move || if ui.editable.get() {
                            "Press F, or pick a tool from the dock."
                        } else {
                            "Nothing has been added to this page yet."
                        }}
                    </p>
                    <button type="button" class="primary" class:hidden=move || !ui.can_add()
                        on:click=|_| add_frame()>
                        "Add frame"
                    </button>
                </div>
                <div class="dock" role="toolbar" aria-label="Tools">
                    {Tool::DOCK.into_iter().map(tool_button).collect::<Vec<_>>()}
                </div>
                <div class="zoom-ctl" role="group" aria-label="Zoom">
                    <button type="button" title="Zoom out" aria-label="Zoom out"
                        inner_html=Icon::Minus.svg(16)
                        on:click=|_| zoom_by(1.0 / ZOOM_STEP)></button>
                    <button type="button" class="pct" title="Reset to 100%" aria-label="Reset zoom to 100%"
                        on:click=|_| zoom_reset()>
                        {move || format!("{}%", (ui.zoom.get() * 100.0).round())}
                    </button>
                    <button type="button" title="Zoom in" aria-label="Zoom in"
                        inner_html=Icon::Plus.svg(16)
                        on:click=|_| zoom_by(ZOOM_STEP)></button>
                    <button type="button" class="fit" title="Zoom to fit (Shift+1)" on:click=|_| fit_view()>
                        "Fit"
                    </button>
                </div>
            </div>
            <crate::design_web::Inspector ui=ui />
        </div>
        <div class="notes-wrap" class:hidden=move || !on_notes()>
            <crate::notes_web::NotesView status=notes_status active=notes_started filter=notes_filter />
        </div>
        <div class="graph-wrap" class:hidden=move || view.get() != View::Graph>
            <crate::graph_web::GraphView
                started=graph_started
                active=Signal::derive(move || view.get() == View::Graph)
                project=ui.project
            />
        </div>
        <main class="hub-wrap" class:hidden=move || !view.get().is_hub() node_ref=hub_ref></main>
        <div class="fault-wrap hidden" node_ref=fault_ref></div>
    }
}

/// The top bar (#311): logo, project title, mode switcher with the Graph link, status and the
/// connection pill, then Share, the palette and Settings (#317). Built once on first use; `App`'s
/// Effects keep each part current.
#[derive(Clone, Copy)]
struct TopBar {
    top: NodeRef<leptos::html::Header>,
    nav: Nav,
}

impl TopBar {
    fn on_notes(self) -> bool {
        self.nav.view.get().is_notes()
    }

    /// The part matching `sel`, building the bar first if needed (tracks the header's NodeRef).
    fn part(self, sel: &str) -> Option<web_sys::HtmlElement> {
        let h: web_sys::HtmlElement = self.top.get()?.unchecked_into();
        if h.child_element_count() == 0 {
            self.build(&h);
        }
        h.query_selector(sel)
            .ok()
            .flatten()
            .map(JsCast::unchecked_into)
    }

    fn build(self, h: &web_sys::HtmlElement) {
        h.set_inner_html(&format!(
            "<button type=\"button\" class=\"logo\" data-s=\"home\" title=\"Home\" aria-label=\"cboard Home\">{}<span class=\"logo-text\">cboard</span></button>\
             <span class=\"crumb hidden\" aria-hidden=\"true\">{}</span>\
             <button type=\"button\" class=\"title hidden\" data-s=\"home\" title=\"All projects\"></button>\
             <button type=\"button\" class=\"tb-btn icon-only only-left-panel\" data-act=\"panel\" aria-label=\"Toggle left sidebar\" aria-expanded=\"true\" title=\"Toggle left sidebar (Ctrl+\\)\">{}</button>\
             <nav class=\"switcher\" aria-label=\"Mode\">\
             <button type=\"button\" data-s=\"canvas\" aria-label=\"Canvas\" title=\"Canvas\"><span class=\"ic\" aria-hidden=\"true\">{}</span><span class=\"lbl\">Canvas</span></button>\
             <button type=\"button\" data-s=\"notebooks\" aria-label=\"Notebooks\" title=\"Notebooks\"><span class=\"ic\" aria-hidden=\"true\">{}</span><span class=\"lbl\">Notebooks</span></button>\
             <button type=\"button\" data-s=\"documents\" aria-label=\"Documents\" title=\"Documents\"><span class=\"ic\" aria-hidden=\"true\">{}</span><span class=\"lbl\">Documents</span></button>\
             <button type=\"button\" data-s=\"graph\" class=\"graph\" aria-label=\"Graph (read-only)\" title=\"Graph (read-only)\"><span class=\"ic\" aria-hidden=\"true\">{}</span><span class=\"lbl\">Graph</span> <span class=\"ro\">Read-only</span></button></nav>\
             <span class=\"pill connecting\" title=\"Connecting\" aria-label=\"Connecting\">Connecting</span>\
             <button type=\"button\" class=\"tb-btn icon-only only-right-panel\" data-act=\"inspector\" aria-label=\"Toggle right sidebar\" aria-expanded=\"true\" title=\"Toggle right sidebar (Ctrl+\\)\">{}</button>\
             <button type=\"button\" class=\"tb-btn share\" data-act=\"share\" aria-label=\"Share this project\" title=\"Share this project\">{}<span class=\"lbl\">Share</span></button>\
             <button type=\"button\" class=\"tb-btn icon-only\" data-act=\"palette\" aria-label=\"Command palette\" title=\"Command palette (Ctrl+K)\">{}</button>\
             <button type=\"button\" class=\"tb-btn icon-only\" data-s=\"settings\" aria-label=\"Settings\" title=\"Settings\">{}</button>",
            brand_svg(20),
            Icon::ChevronRight.svg(14),
            Icon::PanelLeft.svg(16),
            Icon::Canvas.svg(16),
            Icon::Notebooks.svg(16),
            Icon::Documents.svg(16),
            Icon::Graph.svg(16),
            Icon::PanelRight.svg(16),
            Icon::Share.svg(15),
            Icon::Search.svg(16),
            Icon::Settings.svg(16),
        ));
        // Until Phase 5 the graph lives in the main app (the link); people never write it.
        let nav = self.nav;
        let click =
            Closure::<dyn FnMut(web_sys::MouseEvent)>::new(move |ev: web_sys::MouseEvent| {
                let from = |sel: &str| {
                    ev.target()
                        .and_then(|t| t.dyn_into::<web_sys::Element>().ok())
                        .and_then(|e| e.closest(sel).ok().flatten())
                };
                if let Some(b) = from("[data-s]") {
                    if let Some(v) = b.get_attribute("data-s").as_deref().and_then(View::parse) {
                        nav.go(v);
                    }
                } else if from("[data-act]").is_some() {
                    shell_web::on_click(&ev);
                }
            });
        let _ = h.add_event_listener_with_callback("click", click.as_ref().unchecked_ref());
        click.forget();
    }
}

enum Drag {
    None,
    Pan {
        last: Point,
    },
    /// Move (`Handle::Body`) or resize of a node, previewed in world coordinates.
    Edit {
        id: String,
        handle: Handle,
        from: Point,
        orig: Aabb,
        cur: Aabb,
    },
    Create {
        from: Point,
        to: Point,
    },
    Pinch {
        dist: f64,
        mid: Point,
    },
}

struct State {
    el: HtmlCanvasElement,
    ctx: CanvasRenderingContext2d,
    ui: Ui,
    project: String,
    /// `None` until the scene socket says (`ready`/`perm`).
    editable: Option<bool>,
    /// The design canvas drawn here, once known or created.
    design: Option<String>,
    creating: bool,
    /// The last design-canvas create was refused; cleared when the socket reports rights again.
    create_refused: bool,
    writes: WriteQueue,
    camera: Camera,
    scene: Arc<DesignScene>,
    fetching: bool,
    refetch_again: bool,
    /// Holds reads while the Canvas tab is hidden (#332).
    gate: HiddenGate,
    /// Defers Home quick-create until the project's page list is loaded (no duplicate "Page 1").
    page_gate: PageCreateGate,
    /// Numbers fetches as they start.
    fetch_seq: u64,
    settling: Option<Settling>,
    drag: Drag,
    pointers: HashMap<i32, Point>,
    frame_pending: bool,
    /// Each page's last camera, so switching back returns to the same view.
    cameras: HashMap<String, Camera>,
}

#[derive(Clone)]
struct Shell(Rc<RefCell<State>>);

thread_local! {
    /// The one design shell, so the side panel can send ops through it.
    static SHELL: RefCell<Option<Shell>> = const { RefCell::new(None) };
}

fn with_shell(f: impl FnOnce(&Shell)) {
    if let Some(s) = SHELL.with(|c| c.borrow().clone()) {
        f(&s);
    }
}

/// Sends a batch from the side panel through the shell's single write path.
pub(crate) fn send_design_ops(ops: Value) {
    with_shell(|s| s.send_ops(ops));
}

/// Shows another page (design canvas).
pub(crate) fn switch_page(id: String) {
    with_shell(|s| s.switch_page(id));
}

/// Creates a page and shows it once the server names it.
pub(crate) fn create_page() {
    with_shell(Shell::create_page);
}

fn zoom_by(factor: f64) {
    with_shell(|s| s.zoom_center(factor));
}

fn zoom_reset() {
    with_shell(|s| {
        let z = s.0.borrow().camera.zoom();
        s.zoom_center(1.0 / z);
    });
}

fn fit_view() {
    with_shell(Shell::fit);
}

fn add_frame() {
    with_shell(Shell::add_frame);
}

/// Whether a key press goes to a text field rather than to the canvas shortcuts.
fn typing(ev: &KeyboardEvent) -> bool {
    let Some(el) = ev
        .target()
        .and_then(|t| t.dyn_into::<web_sys::HtmlElement>().ok())
    else {
        return false;
    };
    el.is_content_editable()
        || matches!(
            el.tag_name().to_ascii_lowercase().as_str(),
            "input" | "textarea" | "select"
        )
}

/// After a refused text edit, text fields diff against the server's text again, not the text
/// they tried to send (#286 G1).
fn reset_text_bases() {
    let Some(list) = window()
        .document()
        .and_then(|d| d.query_selector_all("input[data-key=\"text\"]").ok())
    else {
        return;
    };
    for i in 0..list.length() {
        if let Some(e) = list
            .item(i)
            .and_then(|n| n.dyn_into::<web_sys::Element>().ok())
        {
            if let Some(server) = e.get_attribute("data-server") {
                let _ = e.set_attribute("data-base", &server);
            }
        }
    }
}

fn empty_scene(root: &str) -> Arc<DesignScene> {
    Arc::new(DesignScene::new(
        &SceneResponse {
            nodes: Vec::new(),
            truncated: false,
            canvases: Vec::new(),
            designs: Vec::new(),
            design_pages: Vec::new(),
        },
        root,
    ))
}

pub(crate) fn window() -> web_sys::Window {
    web_sys::window().expect("a browser window")
}

/// Whether the page shows the dark theme (the canvas draws its pasteboard and labels to match).
/// Read once per theme change: the draw loop asks per frame and per text node.
fn dark_theme() -> bool {
    DARK.with(|d| {
        d.get().unwrap_or_else(|| {
            let dark = window()
                .document()
                .and_then(|d| d.document_element())
                .and_then(|e| e.get_attribute("data-theme"))
                .is_some_and(|t| t == "dark");
            d.set(Some(dark));
            dark
        })
    })
}

thread_local! {
    static DARK: std::cell::Cell<Option<bool>> = const { std::cell::Cell::new(None) };
}

/// The theme changed: forget the cached answer and draw the canvas again.
pub(crate) fn redraw() {
    DARK.with(|d| d.set(None));
    with_shell(Shell::request_frame);
    crate::graph_web::redraw();
}

pub(crate) fn js_err(e: JsValue) -> String {
    e.as_string()
        .or_else(|| js_sys::JSON::stringify(&e).ok().and_then(|s| s.as_string()))
        .unwrap_or_else(|| "browser error".into())
}

/// A JSON request with the session cookie (same origin) and, for writes, the CSRF header.
pub(crate) async fn fetch_json(
    method: &str,
    url: &str,
    body: Option<&Value>,
    csrf: Option<&str>,
) -> Result<Value, String> {
    let body = body.map(|b| ("application/json", JsValue::from_str(&b.to_string())));
    fetch_body(method, url, body.as_ref().map(|(t, b)| (*t, b)), csrf).await
}

/// Like [`fetch_json`] with any body (a `File` for a PDF upload) of the given content type; the
/// reply is still JSON.
pub(crate) async fn fetch_body(
    method: &str,
    url: &str,
    body: Option<(&str, &JsValue)>,
    csrf: Option<&str>,
) -> Result<Value, String> {
    let init = RequestInit::new();
    init.set_method(method);
    init.set_credentials(RequestCredentials::SameOrigin);
    let headers = Headers::new().map_err(js_err)?;
    if let Some((content_type, b)) = body {
        headers.set("content-type", content_type).map_err(js_err)?;
        init.set_body(b);
    }
    if let Some(c) = csrf {
        headers.set("x-cboard-csrf", c).map_err(js_err)?;
    }
    init.set_headers(&headers);
    let req = Request::new_with_str_and_init(url, &init).map_err(js_err)?;
    let resp: Response = JsFuture::from(window().fetch_with_request(&req))
        .await
        .map_err(js_err)?
        .dyn_into()
        .map_err(js_err)?;
    let text = JsFuture::from(resp.text().map_err(js_err)?)
        .await
        .map_err(js_err)?
        .as_string()
        .unwrap_or_default();
    if !resp.ok() {
        return Err(format!("{} {}", resp.status(), text));
    }
    serde_json::from_str(&text).map_err(|e| e.to_string())
}

thread_local! {
    /// The session's CSRF token, shared by every write on the page.
    static CSRF: RefCell<Option<String>> = const { RefCell::new(None) };
}

async fn csrf_token(fresh: bool) -> Result<String, String> {
    if let Some(t) = CSRF.with(|c| c.borrow().clone()).filter(|_| !fresh) {
        return Ok(t);
    }
    let v = fetch_json("GET", "/v1/session", None, None).await?;
    let t = v["csrf_token"].as_str().unwrap_or_default().to_owned();
    CSRF.with(|c| *c.borrow_mut() = Some(t.clone()));
    Ok(t)
}

/// Makes sure this visit has a session before the reads and sockets that need its cookie.
pub(crate) async fn start_session() -> Result<(), String> {
    csrf_token(false).await.map(|_| ())
}

/// The one path for writes: sends the CSRF token, and when the session was replaced since it was
/// read (it expires after 8 hours) takes the new one and sends once more.
pub(crate) async fn write_body(
    method: &str,
    url: &str,
    body: Option<(&str, &JsValue)>,
) -> Result<Value, String> {
    let csrf = csrf_token(false).await?;
    match fetch_body(method, url, body, Some(&csrf)).await {
        Err(e) if session_expired(&e) => {
            let csrf = csrf_token(true).await?;
            fetch_body(method, url, body, Some(&csrf)).await
        }
        r => r,
    }
}

/// [`write_body`] with a JSON body.
pub(crate) async fn write_json(
    method: &str,
    url: &str,
    body: Option<&Value>,
) -> Result<Value, String> {
    let body = body.map(|b| ("application/json", JsValue::from_str(&b.to_string())));
    write_body(method, url, body.as_ref().map(|(t, b)| (*t, b))).await
}

pub(crate) async fn sleep(ms: i32) {
    let timer = js_sys::Promise::new(&mut |done, _| {
        let _ = window().set_timeout_with_callback_and_timeout_and_arguments_0(&done, ms);
    });
    let _ = JsFuture::from(timer).await;
}

/// The project's title for the top bar, from the graph's project list. Decoration only: a failed
/// read leaves it empty.
pub(crate) fn load_title(ui: Ui, project: String) {
    spawn_local(async move {
        let Ok(v) = fetch_json("GET", "/v1/graph/projects", None, None).await else {
            return;
        };
        let title = v["projects"].as_array().and_then(|list| {
            list.iter()
                .find(|p| {
                    p["id"]
                        .as_str()
                        .is_some_and(|id| id.eq_ignore_ascii_case(&project))
                })
                .and_then(|p| p["title"].as_str())
        });
        if let Some(t) = title {
            ui.title.set(t.to_owned());
        }
    });
}

/// `?project=<id>` in the URL, else the project open in the main app.
pub(crate) async fn resolve_project() -> Result<Option<String>, String> {
    let search = window().location().search().map_err(js_err)?;
    if let Some(p) = web_sys::UrlSearchParams::new_with_str(&search)
        .ok()
        .and_then(|q| q.get("project"))
        .filter(|p| !p.is_empty())
    {
        // Ids are lowercase; an uppercase link must match the project the rest of the page compares.
        return Ok(Some(p.to_ascii_lowercase()));
    }
    let v = fetch_json("GET", "/v1/session/active-project", None, None).await?;
    Ok(v["project_id"].as_str().map(str::to_owned))
}

fn offset(ev: &web_sys::MouseEvent) -> Point {
    Point::new(f64::from(ev.offset_x()), f64::from(ev.offset_y()))
}

impl Shell {
    fn start(el: HtmlCanvasElement, ui: Ui) {
        let Some(ctx) = el
            .get_context("2d")
            .ok()
            .flatten()
            .and_then(|c| c.dyn_into::<CanvasRenderingContext2d>().ok())
        else {
            ui.status.set("This browser has no 2D canvas.".into());
            return;
        };
        let shell = Shell(Rc::new(RefCell::new(State {
            el,
            ctx,
            ui,
            project: String::new(),
            editable: None,
            design: None,
            creating: false,
            create_refused: false,
            writes: WriteQueue::default(),
            camera: Camera::default(),
            scene: empty_scene(""),
            fetching: false,
            refetch_again: false,
            gate: HiddenGate::new(ui.shown.get_untracked()),
            page_gate: PageCreateGate::default(),
            fetch_seq: 0,
            settling: None,
            drag: Drag::None,
            pointers: HashMap::new(),
            frame_pending: false,
            cameras: HashMap::new(),
        })));
        SHELL.with(|c| *c.borrow_mut() = Some(shell.clone()));
        shell.listen();
        spawn_local(async move {
            if let Err(e) = shell.init().await {
                let f = fault_of(&e);
                shell.conn(ConnEvent::InitFailed);
                shell.fault(f);
                shell.status(api_message(&e));
            }
        });
    }

    /// The Canvas tab was shown or hidden: showing it runs the read owed from while hidden.
    fn set_shown(&self, shown: bool) {
        let run = self.0.borrow_mut().gate.set_shown(shown);
        if run {
            self.refetch();
        }
    }

    fn status(&self, s: impl Into<String>) {
        self.0.borrow().ui.status.set(s.into());
    }

    fn conn(&self, ev: ConnEvent) {
        let ui = self.0.borrow().ui;
        ui.conn.update(|c| *c = c.next(ev));
    }

    /// Names why the project cannot be shown; the error or pairing screen follows (#317).
    fn fault(&self, f: Fault) {
        self.0.borrow().ui.fault.set(Some(f));
    }

    fn set_editable(&self, e: Option<bool>) {
        let mut s = self.0.borrow_mut();
        s.editable = e;
        s.create_refused = false;
        s.ui.editable.set(e == Some(true));
    }

    async fn init(&self) -> Result<(), String> {
        start_session().await?;
        let Some(project) = resolve_project().await? else {
            self.status("");
            self.conn(ConnEvent::NoProject);
            self.fault(Fault::NoProject);
            return Ok(());
        };
        // A link with a malformed id can never name a project: say so instead of retrying the socket.
        if !is_uuid(&project) {
            self.status("");
            self.conn(ConnEvent::Refused);
            self.fault(Fault::NotFound);
            return Ok(());
        }
        let ui = self.0.borrow().ui;
        ui.project.set(project.clone());
        load_title(ui, project.clone());
        self.0.borrow_mut().project = project;
        self.connect();
        self.refetch();
        Ok(())
    }

    /// The scene socket: `ready`/`perm` set whether edits are allowed, `changed` refetches.
    /// Ephemeral binary frames arrive too; the shell does not draw presence yet.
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
            self.conn(ConnEvent::SocketFailed);
            return;
        };
        ws.set_binary_type(BinaryType::Arraybuffer);
        let me = self.clone();
        let on_message = Closure::<dyn FnMut(MessageEvent)>::new(move |ev: MessageEvent| {
            let Some(text) = ev.data().as_string() else {
                return;
            };
            let Ok(msg) = serde_json::from_str::<Value>(&text) else {
                return;
            };
            match msg["type"].as_str() {
                Some("ready" | "perm") => {
                    let edit = msg["mode"] == "edit";
                    // A refusal that went away (a session minted again) clears its screen.
                    let ui = me.0.borrow().ui;
                    if ui.fault.get_untracked() == Some(Fault::Unauthenticated) {
                        ui.fault.set(None);
                    }
                    me.set_editable(Some(edit));
                    me.conn(ConnEvent::Ready { edit });
                    me.status(if edit { "Ready" } else { "Read only" });
                    // After a (re)connect: catch up on changes missed while the socket was
                    // down, or create the design canvas now that edit rights are known.
                    me.refetch();
                }
                Some("changed") => me.refetch(),
                _ => {}
            }
        });
        ws.set_onmessage(Some(on_message.as_ref().unchecked_ref()));
        on_message.forget();
        let me = self.clone();
        let on_close =
            Closure::<dyn FnMut(web_sys::CloseEvent)>::new(move |ev: web_sys::CloseEvent| {
                me.set_editable(Some(false));
                // 4404 (no such project), 4403 (refused) and 4401 (signed out) are answers, not drops.
                if let Some(f) = Fault::from_close(ev.code()) {
                    me.fault(f);
                    if f.stops_retry() {
                        me.conn(ConnEvent::Refused);
                        me.status(format!("The server closed the connection ({}).", ev.code()));
                        return;
                    }
                }
                me.conn(ConnEvent::Closed);
                me.status(format!("Disconnected ({}). Reconnecting…", ev.code()));
                let again = me.clone();
                let retry = Closure::once_into_js(move || again.connect());
                let _ = window().set_timeout_with_callback_and_timeout_and_arguments_0(
                    retry.unchecked_ref(),
                    2000,
                );
            });
        ws.set_onclose(Some(on_close.as_ref().unchecked_ref()));
        on_close.forget();
    }

    /// Reads the design canvas (`?root=`); before one is known, reads the project once to find it
    /// (or creates it when this session may edit). A request while one is in flight runs after it.
    fn refetch(&self) {
        let (url, seq, root) = {
            let mut s = self.0.borrow_mut();
            if s.project.is_empty() {
                return;
            }
            // Hidden Canvas tab: owe one read for when it shows (#332), so it never shows stale data.
            if !s.gate.request() {
                return;
            }
            if s.fetching {
                s.refetch_again = true;
                return;
            }
            s.fetching = true;
            s.fetch_seq += 1;
            let url = match &s.design {
                Some(d) => format!("/v1/projects/{}/scene?root={d}", s.project),
                // shortcut: one capped read per load to learn `designs`; later reads carry it.
                None => format!("/v1/projects/{}/scene", s.project),
            };
            (url, s.fetch_seq, s.design.clone())
        };
        let me = self.clone();
        spawn_local(async move {
            let got = fetch_json("GET", &url, None, None).await.and_then(|v| {
                serde_json::from_value::<SceneResponse>(v).map_err(|e| e.to_string())
            });
            let (again, stale) = {
                let mut s = me.0.borrow_mut();
                s.fetching = false;
                // A failed fetch keeps the hold: the shape stays where it was dropped.
                if got.is_ok() && s.settling.as_ref().is_some_and(|h| h.done(seq)) {
                    s.settling = None;
                }
                // The page changed while this read was in flight: drop it and read the new one.
                let stale = s.design != root;
                (std::mem::take(&mut s.refetch_again) || stale, stale)
            };
            let mut deferred_create: Option<String> = None;
            if let Ok(resp) = &got {
                let pages = pages_of(resp);
                let (ui, run_create) = {
                    let mut s = me.0.borrow_mut();
                    let run = s.page_gate.on_pages_loaded() && s.editable == Some(true);
                    (s.ui, run)
                };
                if ui.pages.with_untracked(|p| *p != pages) {
                    ui.pages.set(pages.clone());
                }
                if run_create {
                    deferred_create = Some(next_page_title(&pages));
                }
            }
            match (got, root) {
                _ if stale => {}
                (Err(e), _) => {
                    // A refusal is an answer: show its screen. Other failures keep retrying on `changed`.
                    if status_of(&e).is_some() && fault_of(&e) != Fault::Failed {
                        me.fault(fault_of(&e));
                        me.status("");
                    } else {
                        me.status(format!("Could not load the scene: {}", api_message(&e)));
                    }
                }
                (Ok(resp), None) => {
                    // If a deferred Home quick-create is already creating the first page on an
                    // empty project, skip boot's default "Design" create to avoid creating two pages.
                    if !(deferred_create.is_some() && resp.designs.is_empty()) {
                        me.boot(&resp.designs);
                    }
                }
                (Ok(resp), Some(root)) => me.apply(&resp, &root),
            }
            if let Some(title) = deferred_create {
                me.send_ops(create_page_ops(&title));
            }
            me.request_frame();
            if again {
                me.refetch();
            }
        });
    }

    /// Picks, creates or waits for the design canvas (#286 R2-1: never writes before edit rights).
    fn boot(&self, designs: &[String]) {
        let (editable, refused) = {
            let s = self.0.borrow();
            (s.editable, s.create_refused)
        };
        match boot(designs, editable, refused) {
            Boot::Use(d) => {
                let mut s = self.0.borrow_mut();
                s.ui.page.set(Some(d.clone()));
                s.design = Some(d);
                drop(s);
                self.refetch();
            }
            Boot::Create => {
                if std::mem::replace(&mut self.0.borrow_mut().creating, true) {
                    return;
                }
                // Another tab may create one at the same time: the next read uses designs[0].
                self.send_ops(create_design_canvas_ops());
            }
            Boot::Wait => self.status("Connecting…"),
            Boot::ReadOnly => self.status("No design canvas yet (read-only)."),
            // The refusal message stays up; no retry until edit rights are reported again.
            Boot::Blocked => {}
        }
    }

    fn apply(&self, resp: &SceneResponse, root: &str) {
        // The canvas was deleted elsewhere (e.g. over MCP): find or create one again.
        if !resp.designs.iter().any(|d| d == root) {
            {
                let mut s = self.0.borrow_mut();
                s.design = None;
                s.creating = false;
                s.ui.page.set(None);
                s.ui.selected.set(None);
                s.scene = empty_scene("");
                s.ui.scene.set(None);
            }
            self.refetch();
            return;
        }
        let scene = Arc::new(DesignScene::new(resp, root));
        let mut s = self.0.borrow_mut();
        let was_truncated = s.scene.truncated;
        // Another tab may have deleted the selected or dragged node.
        let sel = scene.keep(s.ui.selected.get_untracked());
        if sel != s.ui.selected.get_untracked() {
            s.ui.selected.set(sel);
        }
        if let Drag::Edit { id, .. } = &s.drag {
            if scene.get(id).is_none() {
                s.drag = Drag::None;
            }
        }
        if s.settling
            .as_ref()
            .is_some_and(|h| scene.get(&h.id).is_none())
        {
            s.settling = None;
        }
        s.scene = scene.clone();
        s.ui.scene.set(Some(scene.clone()));
        drop(s);
        // Only on a change, so it does not hide a later "Edit refused" message.
        if scene.truncated && !was_truncated {
            self.status("This design is too large to load at once: adding and reordering are off.");
        }
    }

    /// The single write path for the canvas and the side panel: a refusal drops the held preview,
    /// says so, and refetches; any reply refetches (the socket's `changed` hint may be lost).
    fn send_ops(&self, ops: Value) {
        let now = self.0.borrow_mut().writes.push(ops);
        if let Some(ops) = now {
            self.post(ops);
        }
    }

    /// Sends one queued batch, then the next one after its reply (see [`WriteQueue`]).
    fn post(&self, ops: Value) {
        let url = format!("/v1/projects/{}/scene/ops", self.0.borrow().project);
        let me = self.clone();
        spawn_local(async move {
            let res = write_json("POST", &url, Some(&ops)).await;
            let create = ops == create_design_canvas_ops();
            {
                let mut s = me.0.borrow_mut();
                // After a successful create the latch stays set: a read started before the
                // commit can still come back empty and must not create a second canvas.
                if create && res.is_err() {
                    s.creating = false;
                    s.create_refused = true;
                }
                let next = s.fetch_seq + 1;
                settle_after_write(&mut s.settling, &ops, res.is_ok(), next);
            }
            if res.is_err() && ops.to_string().contains("\"edit_text\"") {
                reset_text_bases();
            }
            let new_page = match &res {
                Err(e) if create => {
                    me.status(format!(
                        "Could not create the design canvas: {}",
                        api_message(e)
                    ));
                    None
                }
                Err(e) => {
                    me.status(format!("Edit refused: {}", api_message(e)));
                    None
                }
                Ok(reply) => created_page(&ops, reply),
            };
            let next = me.0.borrow_mut().writes.done();
            if let Some(n) = next {
                me.post(n);
            }
            if let Some(id) = new_page {
                me.switch_page(id);
            }
            me.refetch();
        });
    }

    /// Shows page `id`: keeps the old page's camera, drops selection and any gesture.
    fn switch_page(&self, id: String) {
        {
            let mut s = self.0.borrow_mut();
            if s.design.as_deref() == Some(id.as_str()) {
                return;
            }
            if let Some(old) = s.design.take() {
                let cam = s.camera;
                s.cameras.insert(old, cam);
            }
            s.camera = s.cameras.get(&id).copied().unwrap_or_default();
            s.drag = Drag::None;
            s.settling = None;
            s.scene = empty_scene(&id);
            s.ui.selected.set(None);
            s.ui.scene.set(None);
            s.ui.page.set(Some(id.clone()));
            s.design = Some(id);
        }
        self.refetch();
        self.request_frame();
    }

    fn create_page(&self) {
        let ops = {
            let mut s = self.0.borrow_mut();
            if s.editable != Some(true) {
                return;
            }
            if !s.page_gate.request() {
                s.gate.set_shown(true);
                drop(s);
                self.refetch();
                return;
            }
            create_page_ops(&s.ui.pages.with_untracked(|p| next_page_title(p)))
        };
        self.send_ops(ops);
    }

    fn view_size(&self) -> (f64, f64) {
        let s = self.0.borrow();
        (
            f64::from(s.el.client_width()),
            f64::from(s.el.client_height()),
        )
    }

    /// Zooms by `factor` about the middle of the view (the zoom buttons).
    fn zoom_center(&self, factor: f64) {
        let (w, h) = self.view_size();
        self.0
            .borrow_mut()
            .camera
            .zoom_at(Point::new(w / 2.0, h / 2.0), factor);
        self.request_frame();
    }

    /// Shows the whole page; an empty page goes back to the origin at 100%.
    fn fit(&self) {
        let (w, h) = self.view_size();
        let mut s = self.0.borrow_mut();
        s.camera = match s.scene.bounds() {
            Some(b) if w > 0.0 && h > 0.0 => fit_camera(&b, w, h, FIT_PAD),
            _ => Camera::default(),
        };
        drop(s);
        self.request_frame();
    }

    /// The empty state's button: a frame in the middle of the view.
    fn add_frame(&self) {
        let (w, h) = self.view_size();
        let ops = {
            let s = self.0.borrow();
            let Some(root) = s.design.as_deref() else {
                return;
            };
            if s.editable != Some(true) || !s.scene.can_restructure() {
                return;
            }
            let c = s.camera.screen_to_world(Point::new(w / 2.0, h / 2.0));
            let (fw, fh) = NEW_FRAME;
            create_ops(
                Tool::Frame,
                root,
                &Aabb::from_xywh(c.x - fw / 2.0, c.y - fh / 2.0, fw, fh),
            )
        };
        if let Some(ops) = ops {
            self.send_ops(ops);
        }
    }

    /// Dock shortcuts (V H F R O T, Escape) and Shift+1 to fit, while the canvas is shown and
    /// no text field has focus.
    fn key(&self, ev: &KeyboardEvent) {
        if ev.ctrl_key() || ev.meta_key() || ev.alt_key() || typing(ev) {
            return;
        }
        let (shown, ui, can_add) = {
            let s = self.0.borrow();
            (
                s.el.client_width() > 0,
                s.ui,
                s.editable == Some(true) && s.scene.can_restructure(),
            )
        };
        if !shown {
            return;
        }
        if ev.shift_key() && ev.code() == "Digit1" {
            ev.prevent_default();
            self.fit();
            return;
        }
        let key = ev.key();
        let tool = if key == "Escape" {
            // Cancels a gesture in progress without writing, like pointercancel.
            self.0.borrow_mut().drag = Drag::None;
            ui.selected.set(None);
            self.request_frame();
            Some(Tool::Select)
        } else {
            Tool::for_key(&key)
        };
        match tool {
            Some(t) if !t.creates() || can_add => {
                ev.prevent_default();
                ui.tool.set(t);
            }
            _ => {}
        }
    }

    fn request_frame(&self) {
        if std::mem::replace(&mut self.0.borrow_mut().frame_pending, true) {
            return;
        }
        let me = self.clone();
        let cb = Closure::once_into_js(move || {
            me.0.borrow_mut().frame_pending = false;
            me.draw();
        });
        let _ = window().request_animation_frame(cb.unchecked_ref());
    }

    fn draw(&self) {
        let s = self.0.borrow();
        let (w, h) = (s.el.client_width(), s.el.client_height());
        let dpr = window().device_pixel_ratio();
        let (pw, ph) = ((f64::from(w) * dpr) as u32, (f64::from(h) * dpr) as u32);
        if s.el.width() != pw || s.el.height() != ph {
            s.el.set_width(pw);
            s.el.set_height(ph);
        }
        let ctx = &s.ctx;
        let _ = ctx.set_transform(dpr, 0.0, 0.0, dpr, 0.0, 0.0);
        ctx.clear_rect(0.0, 0.0, f64::from(w), f64::from(h));
        ctx.set_fill_style_str(if dark_theme() { "#0b1220" } else { "#f1f5f9" });
        ctx.fill_rect(0.0, 0.0, f64::from(w), f64::from(h));
        let cam = s.camera;
        if s.ui.zoom.get_untracked() != cam.zoom() {
            s.ui.zoom.set(cam.zoom());
        }
        let view = cam.viewport(f64::from(w), f64::from(h));
        // The node being dragged or held after a drop, drawn at its preview box.
        let preview = match (&s.drag, &s.settling) {
            (Drag::Edit { id, cur, .. }, _) => Some((id.as_str(), *cur)),
            (_, Some(h)) => Some((h.id.as_str(), h.bounds)),
            _ => None,
        };
        // A moved (not resized) node carries its descendants along in the preview.
        let carry = preview.and_then(|(id, b)| {
            let o = s.scene.get(id)?.world?;
            (!is_resize(&o, &b)).then_some((id, b.min.x - o.min.x, b.min.y - o.min.y))
        });
        for item in s.scene.index.visible(&view) {
            let Some(layer) = s.scene.get(&item.id) else {
                continue;
            };
            let b = match (preview, carry) {
                (Some((id, b)), _) if id == item.id => b,
                (_, Some((id, dx, dy))) if s.scene.is_within(&item.id, id) => {
                    let o = item.bounds;
                    Aabb::from_xywh(o.min.x + dx, o.min.y + dy, o.width(), o.height())
                }
                _ => item.bounds,
            };
            draw_node(
                ctx,
                &cam,
                layer.shape,
                layer.parent() != s.scene.root,
                &layer.node.meta,
                &layer.node.text,
                &b,
            );
        }
        let selected = s.ui.selected.get_untracked();
        let sel_box = match (&selected, preview) {
            (Some(id), Some((p, b))) if p == id => Some(b),
            (Some(id), _) => s.scene.get(id).and_then(|l| l.world),
            _ => None,
        };
        if let Some(b) = sel_box {
            let p = cam.world_to_screen(b.min);
            ctx.set_stroke_style_str("#2563eb");
            ctx.set_line_width(1.5);
            ctx.stroke_rect(p.x, p.y, b.width() * cam.zoom(), b.height() * cam.zoom());
            if s.editable == Some(true) {
                for hd in HANDLES {
                    let c = cam.world_to_screen(handle_point(&b, hd));
                    ctx.set_fill_style_str("#ffffff");
                    ctx.fill_rect(
                        c.x - HANDLE_PX,
                        c.y - HANDLE_PX,
                        HANDLE_PX * 2.0,
                        HANDLE_PX * 2.0,
                    );
                    ctx.stroke_rect(
                        c.x - HANDLE_PX,
                        c.y - HANDLE_PX,
                        HANDLE_PX * 2.0,
                        HANDLE_PX * 2.0,
                    );
                }
            }
        }
        if let Drag::Create { from, to } = &s.drag {
            let b = Aabb::from_corners(*from, *to);
            let p = cam.world_to_screen(b.min);
            ctx.set_fill_style_str("rgba(37,99,235,0.15)");
            ctx.fill_rect(p.x, p.y, b.width() * cam.zoom(), b.height() * cam.zoom());
            ctx.set_stroke_style_str("#2563eb");
            ctx.stroke_rect(p.x, p.y, b.width() * cam.zoom(), b.height() * cam.zoom());
        }
    }

    fn listen(&self) {
        let el = self.0.borrow().el.clone();
        let target: &web_sys::EventTarget = el.as_ref();
        let me = self.clone();
        let down =
            Closure::<dyn FnMut(PointerEvent)>::new(move |ev: PointerEvent| me.pointer_down(&ev));
        let me = self.clone();
        let mv =
            Closure::<dyn FnMut(PointerEvent)>::new(move |ev: PointerEvent| me.pointer_move(&ev));
        let me = self.clone();
        let up =
            Closure::<dyn FnMut(PointerEvent)>::new(move |ev: PointerEvent| me.pointer_up(&ev));
        let me = self.clone();
        let cancel =
            Closure::<dyn FnMut(PointerEvent)>::new(move |ev: PointerEvent| me.pointer_cancel(&ev));
        let me = self.clone();
        let wheel = Closure::<dyn FnMut(WheelEvent)>::new(move |ev: WheelEvent| me.wheel(&ev));
        let me = self.clone();
        let resize = Closure::<dyn FnMut()>::new(move || me.request_frame());
        let me = self.clone();
        let key = Closure::<dyn FnMut(KeyboardEvent)>::new(move |ev: KeyboardEvent| me.key(&ev));
        let _ = window().add_event_listener_with_callback("keydown", key.as_ref().unchecked_ref());
        key.forget();
        let _ =
            target.add_event_listener_with_callback("pointerdown", down.as_ref().unchecked_ref());
        let _ = target.add_event_listener_with_callback("pointermove", mv.as_ref().unchecked_ref());
        let _ = target.add_event_listener_with_callback("pointerup", up.as_ref().unchecked_ref());
        let _ = target
            .add_event_listener_with_callback("pointercancel", cancel.as_ref().unchecked_ref());
        // Not passive: the wheel zooms the canvas instead of scrolling the page.
        let opts = AddEventListenerOptions::new();
        opts.set_passive(false);
        let _ = target.add_event_listener_with_callback_and_add_event_listener_options(
            "wheel",
            wheel.as_ref().unchecked_ref(),
            &opts,
        );
        let _ =
            window().add_event_listener_with_callback("resize", resize.as_ref().unchecked_ref());
        for c in [down, mv, up, cancel] {
            c.forget();
        }
        wheel.forget();
        resize.forget();
        self.request_frame();
    }

    fn pointer_down(&self, ev: &PointerEvent) {
        shell_web::close_sheets();
        let p = offset(ev);
        let mut s = self.0.borrow_mut();
        let tool = s.ui.tool.get_untracked();
        // #327: routed by button before any hit-test, so a middle-button pan never selects,
        // moves or creates whatever is under the pointer.
        let press = press_action(ev.button(), tool);
        if press == Press::Ignore {
            return;
        }
        if ev.button() == 1 {
            // No autoscroll or paste on the middle button.
            ev.prevent_default();
        }
        let _ = s.el.set_pointer_capture(ev.pointer_id());
        s.pointers.insert(ev.pointer_id(), p);
        if s.pointers.len() == 2 {
            let ps: Vec<Point> = s.pointers.values().copied().collect();
            s.drag = Drag::Pinch {
                dist: dist(ps[0], ps[1]),
                mid: mid(ps[0], ps[1]),
            };
            return;
        }
        if s.pointers.len() > 2 {
            return;
        }
        if press == Press::Pan {
            s.drag = Drag::Pan { last: p };
            return;
        }
        let world = s.camera.screen_to_world(p);
        let zoom = s.camera.zoom();
        let editable = s.editable == Some(true);
        if editable && tool.creates() && s.design.is_some() {
            if s.scene.can_restructure() {
                s.drag = Drag::Create {
                    from: world,
                    to: world,
                };
            } else {
                s.ui.status
                    .set("This design is too large to load at once: adding is off.".into());
            }
            return;
        }
        // A handle (or the body) of the selected node first, then the topmost node under the pointer.
        let selected = s.ui.selected.get_untracked();
        // Its body only when nothing else is on top there, so a child inside a selected frame
        // can be picked on the canvas.
        let hit = s
            .scene
            .index
            .hit_test(world, CLICK_SLOP / zoom)
            .map(|h| (h.id.clone(), h.bounds));
        let on_selected = selected.as_ref().and_then(|id| {
            let b = s.scene.get(id)?.world?;
            let h = handle_at(&b, world, HANDLE_PX / zoom)?;
            let topmost = hit.as_ref().is_none_or(|(top, _)| top == id);
            (h != Handle::Body || topmost).then(|| (id.clone(), h, b))
        });
        let target = on_selected.or_else(|| hit.map(|(id, b)| (id, Handle::Body, b)));
        s.drag = match target {
            Some((id, handle, orig)) => {
                if selected.as_deref() != Some(id.as_str()) {
                    s.ui.selected.set(Some(id.clone()));
                }
                if editable {
                    Drag::Edit {
                        id,
                        handle,
                        from: world,
                        orig,
                        cur: orig,
                    }
                } else {
                    Drag::None
                }
            }
            None => {
                if selected.is_some() {
                    s.ui.selected.set(None);
                }
                Drag::Pan { last: p }
            }
        };
        drop(s);
        self.request_frame();
    }

    fn pointer_move(&self, ev: &PointerEvent) {
        let p = offset(ev);
        let mut guard = self.0.borrow_mut();
        // Field-level borrows: the drag state is updated while reading pointers and camera.
        let s = &mut *guard;
        if !s.pointers.contains_key(&ev.pointer_id()) {
            return;
        }
        s.pointers.insert(ev.pointer_id(), p);
        let cam = s.camera;
        match &mut s.drag {
            Drag::None => return,
            Drag::Pan { last } => {
                let (dx, dy) = (p.x - last.x, p.y - last.y);
                *last = p;
                s.camera.pan_by(dx, dy);
            }
            Drag::Edit {
                handle,
                from,
                orig,
                cur,
                ..
            } => {
                let w = cam.screen_to_world(p);
                *cur = resize(
                    *orig,
                    *handle,
                    w.x - from.x,
                    w.y - from.y,
                    MIN_SIZE,
                    ev.shift_key(),
                );
            }
            Drag::Create { to, .. } => *to = cam.screen_to_world(p),
            Drag::Pinch { dist: d0, mid: m0 } => {
                let ps: Vec<Point> = s.pointers.values().copied().collect();
                if ps.len() != 2 {
                    return;
                }
                let (d, m) = (dist(ps[0], ps[1]), mid(ps[0], ps[1]));
                let (factor, (dx, dy)) = (
                    if *d0 > 0.0 { d / *d0 } else { 1.0 },
                    (m.x - m0.x, m.y - m0.y),
                );
                (*d0, *m0) = (d, m);
                s.camera.pan_by(dx, dy);
                s.camera.zoom_at(m, factor);
            }
        }
        drop(guard);
        self.request_frame();
    }

    /// An interrupted gesture (system gesture, lost capture) is dropped without writing.
    fn pointer_cancel(&self, ev: &PointerEvent) {
        let mut s = self.0.borrow_mut();
        s.pointers.remove(&ev.pointer_id());
        s.drag = Drag::None;
        drop(s);
        self.request_frame();
    }

    fn pointer_up(&self, ev: &PointerEvent) {
        let mut s = self.0.borrow_mut();
        if s.pointers.remove(&ev.pointer_id()).is_none() {
            return;
        }
        let drag = std::mem::replace(&mut s.drag, Drag::None);
        let slop = CLICK_SLOP / s.camera.zoom();
        let scene = s.scene.clone();
        drop(s);
        match drag {
            Drag::Edit { id, orig, cur, .. } => {
                let changed = [
                    cur.min.x - orig.min.x,
                    cur.min.y - orig.min.y,
                    cur.max.x - orig.max.x,
                    cur.max.y - orig.max.y,
                ]
                .iter()
                .any(|d| d.abs() > slop);
                let ops = scene
                    .parent_origin(&id)
                    .and_then(|o| scene.geometry_ops_keeping_children(&id, &to_local(cur, o)));
                if let (true, Some(ops)) = (changed, ops) {
                    self.0.borrow_mut().settling = Some(Settling {
                        id,
                        bounds: cur,
                        ops: ops.clone(),
                        after: None,
                    });
                    self.send_ops(ops);
                }
            }
            Drag::Create { from, to } => {
                let b = if (to.x - from.x).abs() < slop && (to.y - from.y).abs() < slop {
                    Aabb::from_xywh(from.x, from.y, DEFAULT_SIZE.0, DEFAULT_SIZE.1)
                } else {
                    Aabb::from_corners(from, to)
                };
                let (parent, origin) = scene.parent_at(from);
                let tool = self.0.borrow().ui.tool.get_untracked();
                if let Some(ops) = create_ops(tool, &parent, &to_local(b, origin)) {
                    self.send_ops(ops);
                }
                self.0.borrow().ui.tool.set(Tool::Select);
            }
            _ => {}
        }
        self.request_frame();
    }

    fn wheel(&self, ev: &WheelEvent) {
        ev.prevent_default();
        // Lines (delta_mode 1) are about 16 px.
        let dy = if ev.delta_mode() == 1 {
            ev.delta_y() * 16.0
        } else {
            ev.delta_y()
        };
        let p = offset(ev);
        self.0.borrow_mut().camera.zoom_at(p, (-dy * 0.0015).exp());
        self.request_frame();
    }
}

fn dist(a: Point, b: Point) -> f64 {
    (a.x - b.x).hypot(a.y - b.y)
}

fn mid(a: Point, b: Point) -> Point {
    Point::new((a.x + b.x) / 2.0, (a.y + b.y) / 2.0)
}

/// Draws one node at world box `b`. Style values come from untrusted meta: the canvas ignores an
/// invalid colour, and numbers are checked before use.
fn draw_node(
    ctx: &CanvasRenderingContext2d,
    cam: &Camera,
    shape: Shape,
    in_frame: bool,
    meta: &Value,
    text: &str,
    b: &Aabb,
) {
    let z = cam.zoom();
    let p = cam.world_to_screen(b.min);
    let (w, h) = (b.width() * z, b.height() * z);
    let num = |k: &str| meta[k].as_f64().filter(|v| v.is_finite());
    let fill = meta["fill"].as_str();
    let stroke = meta["stroke"].as_str();
    ctx.save();
    ctx.set_global_alpha(num("opacity").unwrap_or(1.0).clamp(0.0, 1.0));
    ctx.begin_path();
    match shape {
        Shape::Ellipse => {
            let _ = ctx.ellipse(
                p.x + w / 2.0,
                p.y + h / 2.0,
                w / 2.0,
                h / 2.0,
                0.0,
                0.0,
                std::f64::consts::TAU,
            );
        }
        Shape::Text => ctx.rect(p.x, p.y, w, h),
        _ => {
            let r = num("radius").unwrap_or(0.0).max(0.0) * z;
            let _ = ctx.round_rect_with_f64(p.x, p.y, w, h, r.min(w / 2.0).min(h / 2.0));
        }
    }
    let (default_fill, default_stroke) = match shape {
        Shape::Frame => ("#ffffff", Some("#94a3b8")),
        Shape::Rect => ("#bfdbfe", None),
        Shape::Ellipse => ("#bbf7d0", None),
        Shape::Text | Shape::Other => ("transparent", None),
    };
    if shape != Shape::Text {
        ctx.set_fill_style_str(fill.unwrap_or(default_fill));
        ctx.fill();
    }
    if let Some(st) = stroke.or(default_stroke) {
        ctx.set_stroke_style_str(st);
        ctx.set_line_width(1.0);
        ctx.stroke();
    }
    if shape == Shape::Frame {
        if let Some(title) = meta["title"].as_str().filter(|t| !t.is_empty()) {
            ctx.set_global_alpha(1.0);
            ctx.set_fill_style_str(if dark_theme() { "#a8b3c7" } else { "#475569" });
            ctx.set_font("12px system-ui, sans-serif");
            let _ = ctx.fill_text(title, p.x, p.y - 4.0);
        }
    }
    if shape == Shape::Text {
        let default_ink = if dark_theme() && !in_frame {
            "#e5e7eb"
        } else {
            "#0f172a"
        };
        ctx.set_fill_style_str(fill.unwrap_or(default_ink));
        ctx.set_font(&format!("{}px system-ui, sans-serif", (16.0 * z).max(1.0)));
        let _ = ctx.fill_text_with_max_width(text, p.x, p.y + 16.0 * z, w.max(1.0));
    }
    ctx.restore();
}
