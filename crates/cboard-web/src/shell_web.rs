//! Browser side of #317: the Home hub, Settings, the Ctrl+K palette, the Share popover, dialogs,
//! toasts and the error and pairing screens. Plain DOM with one delegated listener per layer (as
//! `notes_web`; Leptos views cost more wasm). Every decision (which view the URL names, how a
//! project list filters, how a failure maps to a screen) is in [`crate::shell`] and tested natively.
//!
//! Local-first: a loopback visit is signed in automatically as the owner and never sees the
//! pairing screen. LAN pairing and the relay connection are drawn as `Planned` and call nothing.

use crate::design::rename_page_ops;
use crate::icons::{brand_svg, Icon};
use crate::model::DesignPage;
use crate::notes::NotesFilter;
use crate::shell::{
    api_message, can_set_visibility, cap, card_actions, delete_enabled, esc, fault_of,
    filter_commands, is_loopback_host, names_view, open_url, parse_projects, parse_recent,
    push_recent, step, visible_projects, with_view, workspace_buttons, Command, Fault, Group,
    PanelPrefs, ProjectEntry, Scope, Theme, View, PANELS_KEY, RECENT_KEY, THEME_KEY,
};
use crate::web::{create_page, fetch_json, send_design_ops, switch_page, window, write_json, Ui};
use leptos::prelude::*;
use serde_json::{json, Value};
use std::cell::RefCell;
use wasm_bindgen::{closure::Closure, convert::FromWasmAbi, JsCast, JsValue};
use wasm_bindgen_futures::{spawn_local, JsFuture};
use web_sys::{Element, EventTarget, HtmlElement, HtmlInputElement, KeyboardEvent, MouseEvent};

/// The signals every view change goes through (all `Copy`; made in `App`).
#[derive(Clone, Copy)]
pub(crate) struct Nav {
    pub view: RwSignal<View>,
    pub ui: Ui,
    pub notes_started: RwSignal<bool>,
    pub notes_filter: RwSignal<NotesFilter>,
    pub graph_started: RwSignal<bool>,
}

impl Nav {
    /// Shows `v`. Only the two notes views set the notes filter, so visiting Canvas never
    /// re-filters the open notebook.
    pub fn go(self, v: View) {
        if v == View::Graph {
            self.graph_started.set(true);
        }
        if v.is_notes() {
            self.notes_started.set(true);
            self.notes_filter.set(if v == View::Documents {
                NotesFilter::Documents
            } else {
                NotesFilter::Notebooks
            });
        }
        // A signal notifies even for the same value: a chip click on Home must not reload Home.
        if self.view.get_untracked() != v {
            self.view.set(v);
        }
    }
}

#[derive(Clone)]
struct Session {
    principal: String,
    name: String,
}

enum Modal {
    NewProject,
    Rename(String),
    Delete(String),
    RenamePage(DesignPage),
    LinkUrl(Option<Box<dyn FnOnce(String)>>),
}

struct Pal {
    sel: usize,
    all: Vec<Command>,
    shown: Vec<usize>,
}

/// The Share popover's data: loaded after it opens, so it opens at once.
#[derive(Default)]
struct Share {
    members: Option<Vec<(String, String, String)>>,
    role: String,
    relay: Option<String>,
}

struct Hub {
    nav: Option<Nav>,
    host: Option<HtmlElement>,
    fault_host: Option<HtmlElement>,
    session: Option<Session>,
    projects: Vec<ProjectEntry>,
    loaded: bool,
    load_error: Option<String>,
    scope: Scope,
    query: String,
    grid: bool,
    recent: Vec<String>,
    menu: Option<String>,
    /// The open project's workspace root: outer `None` until read.
    root: Option<Option<String>>,
    ws_edit: bool,
    ws_err: Option<String>,
    role: Option<String>,
    healthy: Option<bool>,
    pal: Option<Pal>,
    modal: Option<Modal>,
    share: Option<Share>,
    url_synced: bool,
    /// A dialog request is in flight.
    modal_busy: bool,
    /// What had focus when a layer opened, so closing it gives focus back.
    opener: Option<HtmlElement>,
    /// Why the workspace path could not be read (a failed read is not "Not bound").
    root_err: Option<String>,
    /// Per-surface collapsed state of left/right sidebars (persisted in localStorage).
    panels: PanelPrefs,
}

thread_local! {
    static HUB: RefCell<Hub> = const { RefCell::new(Hub::new()) };
}

impl Hub {
    const fn new() -> Hub {
        Hub {
            nav: None,
            host: None,
            fault_host: None,
            session: None,
            projects: Vec::new(),
            loaded: false,
            load_error: None,
            scope: Scope::All,
            query: String::new(),
            grid: true,
            recent: Vec::new(),
            menu: None,
            root: None,
            ws_edit: false,
            ws_err: None,
            role: None,
            healthy: None,
            pal: None,
            modal: None,
            share: None,
            url_synced: false,
            opener: None,
            modal_busy: false,
            root_err: None,
            panels: PanelPrefs {
                canvas_left: false,
                canvas_right: false,
                notebooks_left: false,
                documents_left: false,
                documents_right: false,
                graph_right: false,
            },
        }
    }
}

fn hub<R>(f: impl FnOnce(&mut Hub) -> R) -> R {
    HUB.with(|h| f(&mut h.borrow_mut()))
}

fn nav() -> Nav {
    hub(|h| h.nav).expect("shell_web::mount ran")
}

fn project() -> String {
    nav().ui.project.get_untracked()
}

fn doc() -> web_sys::Document {
    window().document().expect("a document")
}

fn host_name() -> String {
    window().location().host().unwrap_or_default()
}

fn loopback() -> bool {
    is_loopback_host(&host_name())
}

fn listen<E: FromWasmAbi + 'static>(
    t: &EventTarget,
    name: &str,
    capture: bool,
    f: impl FnMut(E) + 'static,
) {
    let cb = Closure::<dyn FnMut(E)>::new(f);
    let _ = t.add_event_listener_with_callback_and_bool(name, cb.as_ref().unchecked_ref(), capture);
    cb.forget();
}

fn target_el(ev: &web_sys::Event) -> Option<Element> {
    ev.target().and_then(|t| t.dyn_into::<Element>().ok())
}

fn by_id(id: &str) -> Option<HtmlElement> {
    doc()
        .get_element_by_id(id)
        .map(JsCast::unchecked_into::<HtmlElement>)
}

fn input_value(id: &str) -> String {
    by_id(id)
        .and_then(|e| e.dyn_into::<HtmlInputElement>().ok())
        .map(|i| i.value())
        .unwrap_or_default()
}

fn set_html(id: &str, html: &str) {
    if let Some(e) = by_id(id) {
        e.set_inner_html(html);
    }
}

fn storage_get(key: &str) -> Option<String> {
    window()
        .local_storage()
        .ok()
        .flatten()
        .and_then(|s| s.get_item(key).ok().flatten())
}

fn storage_remove(key: &str) {
    if let Some(s) = window().local_storage().ok().flatten() {
        let _ = s.remove_item(key);
    }
}

fn storage_set(key: &str, value: &str) {
    if let Some(s) = window().local_storage().ok().flatten() {
        let _ = s.set_item(key, value);
    }
}

fn after(ms: i32, f: impl FnOnce() + 'static) {
    let cb = Closure::once_into_js(f);
    let _ = window().set_timeout_with_callback_and_timeout_and_arguments_0(cb.unchecked_ref(), ms);
}

/// Copies `text` to the clipboard (needs a secure context; 127.0.0.1 is one).
pub(crate) fn copy_text(text: &str) {
    let promise = js_sys::Reflect::get(&window().navigator(), &JsValue::from_str("clipboard"))
        .ok()
        .filter(|c| !c.is_undefined())
        .and_then(|c| {
            let f = js_sys::Reflect::get(&c, &JsValue::from_str("writeText")).ok()?;
            f.dyn_into::<js_sys::Function>()
                .ok()?
                .call1(&c, &JsValue::from_str(text))
                .ok()
        })
        .and_then(|p| p.dyn_into::<js_sys::Promise>().ok());
    spawn_local(async move {
        let ok = match promise {
            Some(p) => JsFuture::from(p).await.is_ok(),
            None => false,
        };
        toast(
            if ok { "ok" } else { "warn" },
            if ok {
                "Copied"
            } else {
                "Could not copy: select the text and press Ctrl+C"
            },
        );
    });
}

/// Clicks the first `sel` element once the notes view is running, for about two seconds. Its
/// toolbar is built at once but only answers after its session read; the sidebar heading is
/// written when that read is done, so it tells the two apart.
fn click_when_ready(sel: &'static str, tries: u32) {
    let ready = doc()
        .query_selector(".nbtitle")
        .ok()
        .flatten()
        .is_some_and(|t| t.text_content().is_some_and(|s| !s.is_empty()));
    let btn = doc()
        .query_selector(sel)
        .ok()
        .flatten()
        .and_then(|e| e.dyn_into::<HtmlElement>().ok());
    match btn {
        Some(b) if ready && !b.has_attribute("disabled") => b.click(),
        _ if tries > 0 => {
            let cb = Closure::once_into_js(move || click_when_ready(sel, tries - 1));
            let _ = window().request_animation_frame(cb.unchecked_ref());
        }
        _ => toast("warn", "That is not available right now."),
    }
}

// ---- Theme ------------------------------------------------------------------------------------

fn system_dark() -> bool {
    window()
        .match_media("(prefers-color-scheme: dark)")
        .ok()
        .flatten()
        .is_some_and(|m| m.matches())
}

fn theme() -> Theme {
    Theme::resolve(storage_get(THEME_KEY).as_deref(), system_dark())
}

/// Applies `t` to the page and, for a user's choice, remembers it (the key the main app reads).
fn set_theme(t: Theme, save: bool) {
    if let Some(root) = doc().document_element() {
        let _ = root.set_attribute("data-theme", t.as_str());
        let root: HtmlElement = root.unchecked_into();
        let _ = root.style().set_property("color-scheme", t.as_str());
    }
    if save {
        storage_set(THEME_KEY, t.as_str());
    }
    crate::web::redraw();
}

/// A choice from Settings: `system` forgets the stored theme so the page follows the system again.
fn choose_theme(mode: &str) {
    match mode {
        "dark" => set_theme(Theme::Dark, true),
        "light" => set_theme(Theme::Light, true),
        _ => {
            storage_remove(THEME_KEY);
            set_theme(Theme::resolve(None, system_dark()), false);
        }
    }
}

// ---- Toasts -----------------------------------------------------------------------------------

/// A message at the bottom right for five seconds; `kind` is `ok`, `info` or `warn`.
pub(crate) fn toast(kind: &str, msg: &str) {
    let Some(layer) = by_id("toasts") else { return };
    let Ok(t) = doc().create_element("div") else {
        return;
    };
    t.set_class_name(&format!("toast {kind}"));
    let _ = t.set_attribute("role", if kind == "warn" { "alert" } else { "status" });
    let icon = match kind {
        "ok" => Icon::Check.svg(14),
        "warn" => Icon::AlertTriangle.svg(14),
        _ => Icon::Info.svg(14),
    };
    t.set_inner_html(&format!(
        "<span class=\"ti\" aria-hidden=\"true\">{icon}</span><span>{}</span>",
        esc(msg)
    ));
    let _ = layer.append_child(&t);
    after(5000, move || t.remove());
}

// ---- Mount ------------------------------------------------------------------------------------

/// Builds the overlay layers, wires the delegated listeners and starts the effects that follow
/// the view, the open project and the fault. Called once from `App`.
pub(crate) fn mount(host: HtmlElement, fault_host: HtmlElement, nav: Nav) {
    let Ok(layer) = doc().create_element("div") else {
        return;
    };
    layer.set_id("overlays");
    layer.set_inner_html("<div id=\"layer\"></div><div id=\"toasts\" aria-live=\"polite\"></div>");
    let overlay: HtmlElement = layer.unchecked_into();
    if let Some(body) = doc().body() {
        let _ = body.append_child(&overlay);
    }
    hub(|h| {
        h.nav = Some(nav);
        h.host = Some(host.clone());
        h.fault_host = Some(fault_host.clone());
        h.recent = parse_recent(storage_get(RECENT_KEY).as_deref());
        h.panels = PanelPrefs::parse(storage_get(PANELS_KEY).as_deref());
    });
    set_theme(theme(), false);
    for t in [&host, &fault_host, &overlay] {
        listen(t, "click", false, |ev: MouseEvent| on_click(&ev));
        listen(t, "input", false, |ev: web_sys::Event| on_input(&ev));
    }
    listen(&window(), "keydown", true, |ev: KeyboardEvent| on_key(&ev));
    listen(&window(), "resize", false, move |_: web_sys::Event| {
        sync_panels(nav.view.get_untracked());
    });
    listen(&window(), "popstate", false, move |_: web_sys::Event| {
        let v = View::from_search(&window().location().search().unwrap_or_default());
        if nav.view.get_untracked() != v {
            hub(|h| h.url_synced = true);
            nav.go(v);
        }
    });
    if let Ok(Some(mq)) = window().match_media("(prefers-color-scheme: dark)") {
        listen(&mq, "change", false, move |_: web_sys::Event| {
            if Theme::follows_system(storage_get(THEME_KEY).as_deref()) {
                set_theme(theme(), false);
                if nav.view.get_untracked() == View::Settings {
                    render_settings();
                }
            }
        });
    }
    listen(&window(), "offline", false, |_: web_sys::Event| {
        toast(
            "warn",
            "You are offline. Changes are not saved until the server is back.",
        );
    });
    listen(&window(), "online", false, |_: web_sys::Event| {
        toast("ok", "Back online");
    });
    // The effects in `App` may have run before the DOM existed; catch up once.
    on_view(nav.view.get_untracked());
    on_project(nav.ui.project.get_untracked());
    on_fault(nav.ui.fault.get_untracked(), nav.view.get_untracked());
}

fn mounted() -> bool {
    hub(|h| h.nav.is_some())
}

/// The view changed: keep the URL, the body's view attribute and the hub data current.
pub(crate) fn on_view(v: View) {
    if !mounted() {
        return;
    }
    if let Some(b) = doc().body() {
        let _ = b.set_attribute("data-view", v.as_str());
        let _ = b.class_list().remove_2("show-left", "show-insp");
    }
    sync_panels(v);
    sync_url(v);
    close_layers();
    match v {
        View::Home => {
            refresh_projects();
            refresh_health();
        }
        View::Settings => {
            refresh_workspace();
            refresh_role();
            refresh_health();
        }
        _ => {}
    }
    render_view();
}

/// Writes `?view=` to the address bar: the first call replaces the entry the page loaded with,
/// later ones add history so Back returns to the last view.
fn sync_url(v: View) {
    let loc = window().location();
    let search = loc.search().unwrap_or_default();
    let want = with_view(&search, v);
    if want == search || names_view(&search, v) {
        hub(|h| h.url_synced = true);
        return;
    }
    let first = !hub(|h| std::mem::replace(&mut h.url_synced, true));
    let url = format!("{}{want}", loc.pathname().unwrap_or_default());
    if let Ok(history) = window().history() {
        let _ = if first {
            history.replace_state_with_url(&JsValue::NULL, "", Some(&url))
        } else {
            history.push_state_with_url(&JsValue::NULL, "", Some(&url))
        };
    }
}

/// The open project resolved: remember it for Recent, and refresh what depends on it.
pub(crate) fn on_project(id: String) {
    if id.is_empty() || !mounted() {
        return;
    }
    let json = hub(|h| {
        push_recent(&mut h.recent, &id);
        h.root = None;
        h.root_err = None;
        h.role = None;
        serde_json::to_string(&h.recent).unwrap_or_default()
    });
    storage_set(RECENT_KEY, &json);
    match nav().view.get_untracked() {
        View::Home => render_view(),
        View::Settings => {
            refresh_workspace();
            refresh_role();
        }
        _ => {}
    }
}

fn render_view() {
    match nav().view.get_untracked() {
        View::Home => render_home(),
        View::Settings => render_settings(),
        _ => {}
    }
}

fn close_layers() {
    let opener = hub(|h| {
        h.pal = None;
        h.modal = None;
        h.share = None;
        h.menu = None;
        h.opener.take()
    });
    set_html("layer", "");
    if let Some(o) = opener.filter(|o| o.is_connected()) {
        let _ = o.focus();
    }
}

/// Notes what has focus as a layer opens (the first layer of a chain wins).
fn remember_opener() {
    hub(|h| {
        if h.opener.is_none() {
            h.opener = doc()
                .active_element()
                .and_then(|e| e.dyn_into::<HtmlElement>().ok());
        }
    });
}

// ---- Session and API --------------------------------------------------------------------------

async fn session() -> Result<Session, String> {
    if let Some(s) = hub(|h| h.session.clone()) {
        return Ok(s);
    }
    let v = fetch_json("GET", "/v1/session", None, None).await?;
    let s = Session {
        principal: v["principal_id"].as_str().unwrap_or_default().to_owned(),
        name: v["display_name"].as_str().unwrap_or_default().to_owned(),
    };
    hub(|h| h.session = Some(s.clone()));
    Ok(s)
}

/// A read, or a write through the page's one write path.
async fn api(method: &str, url: &str, body: Option<Value>) -> Result<Value, String> {
    if method == "GET" {
        return fetch_json(method, url, body.as_ref(), None).await;
    }
    write_json(method, url, body.as_ref()).await
}

/// A refusal that means this visit is not signed in: the pairing screen, on a LAN or remote visit.
fn report_fault(err: &str) {
    let f = fault_of(err);
    if f.needs_pairing(loopback()) {
        nav().ui.fault.set(Some(f));
    }
}

fn refresh_projects() {
    spawn_local(async move {
        let res = async {
            session().await?;
            fetch_json("GET", "/v1/graph/projects", None, None).await
        }
        .await;
        match res {
            Ok(v) => hub(|h| {
                h.projects = parse_projects(&v);
                h.loaded = true;
                h.load_error = None;
            }),
            Err(e) => {
                report_fault(&e);
                hub(|h| {
                    h.loaded = true;
                    h.load_error = Some(e);
                });
            }
        }
        if nav().view.get_untracked() == View::Home {
            // A re-render would drop the caret of a search being typed.
            let typing = by_id("home-q")
                .zip(doc().active_element())
                .is_some_and(|(q, a)| a.is_same_node(Some(&q)));
            if typing {
                render_cards();
            } else {
                render_home();
            }
        }
        if hub(|h| h.share.is_some()) {
            render_share();
        }
    });
}

fn refresh_health() {
    spawn_local(async move {
        let ok = fetch_json("GET", "/healthz", None, None).await.is_ok();
        hub(|h| h.healthy = Some(ok));
        if let Some(e) = by_id("health") {
            e.set_inner_html(&health_html(Some(ok)));
        }
    });
}

fn refresh_workspace() {
    refresh_workspace_then(false);
}

/// Reads the workspace root; `refocus` (a Retry the keyboard pressed) puts focus back in the card.
fn refresh_workspace_then(refocus: bool) {
    let p = project();
    if p.is_empty() {
        return;
    }
    spawn_local(async move {
        let r = api("GET", &format!("/v1/projects/{p}/workspace"), None).await;
        hub(|h| match r {
            Ok(v) => {
                h.root = Some(v["root"].as_str().map(str::to_owned));
                h.root_err = None;
            }
            Err(e) => {
                h.root = None;
                h.root_err = Some(api_message(&e));
            }
        });
        if nav().view.get_untracked() == View::Settings {
            set_html("ws-box", &workspace_html());
            if refocus {
                refocus_workspace();
            }
        }
    });
}

/// After the workspace card is rebuilt: the path field when open, else Change, else the card.
fn refocus_workspace() {
    let target = by_id("ws-in")
        .or_else(|| {
            by_id("sec-workspace").and_then(|s| {
                s.query_selector("[data-act=\"ws-change\"]:not([disabled])")
                    .ok()
                    .flatten()
                    .map(JsCast::unchecked_into::<HtmlElement>)
            })
        })
        .or_else(|| by_id("ws-box"));
    if let Some(t) = target {
        let _ = t.focus();
    }
}

fn refresh_role() {
    let p = project();
    if p.is_empty() {
        return;
    }
    spawn_local(async move {
        let r = api("GET", &format!("/v1/projects/{p}/members"), None).await;
        hub(|h| {
            h.role = r
                .ok()
                .and_then(|v| v["your_role"].as_str().map(str::to_owned))
        });
        if nav().view.get_untracked() == View::Settings {
            set_html("status-row", &status_html());
        }
    });
}

// ---- Home -------------------------------------------------------------------------------------

impl Hub {
    fn nav_ref(&self) -> Nav {
        self.nav.expect("shell_web::mount ran")
    }
}

fn render_home() {
    let html = hub(|h| home_html(h));
    if let Some(host) = hub(|h| h.host.clone()) {
        host.set_inner_html(&html);
    }
}

fn render_cards() {
    let html = hub(|h| cards_html(h));
    set_html("home-cards", &html);
}

fn action_label(act: &str) -> &'static str {
    match act {
        "rename" => "Rename…",
        "archive" => "Archive",
        "restore" => "Restore",
        "delete" => "Delete…",
        _ => "Open",
    }
}

fn side_item(act: &str, extra: &str, icon: Icon, label: &str, active: bool) -> String {
    format!(
        "<button type=\"button\" class=\"side-item{}\" data-act=\"{act}\" {extra}><span class=\"ic\" aria-hidden=\"true\">{}</span>{label}</button>",
        if active { " active" } else { "" },
        icon.svg(16)
    )
}

fn home_html(h: &Hub) -> String {
    let nav = h.nav_ref();
    let open = nav.ui.project.get_untracked();
    // A link to a project the list does not hold (deleted, or not this session's) is not "open".
    let ready = !open.is_empty() && (!h.loaded || h.projects.iter().any(|p| p.id == open));
    let list = matches!(
        h.scope,
        Scope::All | Scope::Owned | Scope::Shared | Scope::Public
    );
    let chips: String = Scope::CHIPS
        .iter()
        .map(|(s, label)| {
            format!(
                "<button class=\"chip-btn{}\" data-act=\"scope\" data-scope=\"{}\" aria-pressed=\"{}\">{label}</button>",
                if h.scope == *s { " on" } else { "" },
                s.as_str(),
                h.scope == *s
            )
        })
        .collect();
    let qc = |kind: &str, icon: Icon, label: &str| {
        format!(
            "<button type=\"button\" class=\"side-item\" data-act=\"qc\" data-kind=\"{kind}\" {}><span class=\"ic\" aria-hidden=\"true\">{}</span>{label}</button>",
            if ready { "" } else { "disabled title=\"Open a project first\"" },
            icon.svg(16)
        )
    };
    let current = h
        .projects
        .iter()
        .find(|p| p.id == open)
        .map(|p| p.name().to_owned());
    let rail_project = if ready {
        let pages: String = nav
            .ui
            .pages
            .get_untracked()
            .iter()
            .take(4)
            .map(|DesignPage { id, title }| {
                format!(
                    "<button type=\"button\" class=\"link-row\" data-act=\"page\" data-id=\"{}\"><span class=\"ic\" aria-hidden=\"true\">{}</span>{}</button>",
                    esc(id),
                    Icon::Page.svg(16),
                    esc(if title.is_empty() { "Untitled page" } else { title })
                )
            })
            .collect();
        format!(
            "<section class=\"rail-card\"><h2>{}</h2><div class=\"entry\">\
             <button type=\"button\" class=\"link-row\" data-act=\"view\" data-s=\"canvas\"><span class=\"ic\" aria-hidden=\"true\">{}</span>Canvas</button>{pages}\
             <button type=\"button\" class=\"link-row\" data-act=\"view\" data-s=\"notebooks\"><span class=\"ic\" aria-hidden=\"true\">{}</span>Notebooks</button>\
             <button type=\"button\" class=\"link-row\" data-act=\"view\" data-s=\"documents\"><span class=\"ic\" aria-hidden=\"true\">{}</span>Documents</button>\
             <button type=\"button\" class=\"link-row\" data-act=\"view\" data-s=\"graph\"><span class=\"ic\" aria-hidden=\"true\">{}</span>Graph (Read-only)</button>\
             </div></section>",
            esc(current.as_deref().unwrap_or("Open project")),
            Icon::Canvas.svg(16),
            Icon::Notebooks.svg(16),
            Icon::Documents.svg(16),
            Icon::Graph.svg(16),
        )
    } else {
        "<section class=\"rail-card\"><h2>No project open</h2><p class=\"muted\">Open or create a project to reach its canvas, notebooks and documents.</p></section>".to_owned()
    };
    let origin = window().location().origin().unwrap_or_default();
    format!(
        "<div class=\"home\">\
         <aside class=\"home-side\"><nav aria-label=\"Home\">{}{}{}{}</nav>\
         <div class=\"side-label\">QUICK CREATE</div>{}{}{}</aside>\
         <section class=\"home-main\"><header class=\"home-head\"><h1>{}</h1>\
         <div class=\"head-tools\"><input id=\"home-q\" type=\"search\" placeholder=\"Search projects\" aria-label=\"Search projects\" value=\"{}\">\
         <div class=\"chips\" role=\"group\" aria-label=\"Filter\">{chips}</div>\
         <div class=\"seg\" role=\"group\" aria-label=\"Layout\">\
         <button type=\"button\" data-act=\"layout\" data-grid=\"1\" aria-pressed=\"{}\" title=\"Grid view\" aria-label=\"Grid view\">{}</button>\
         <button type=\"button\" data-act=\"layout\" data-grid=\"0\" aria-pressed=\"{}\" title=\"List view\" aria-label=\"List view\">{}</button></div>\
         <button type=\"button\" class=\"primary\" data-act=\"new-project\">{}<span>New project</span></button></div></header>\
         <div id=\"home-cards\">{}</div></section>\
         <aside class=\"home-rail\">\
         <section class=\"rail-card\"><h2>Local server</h2><div id=\"health\">{}</div>\
         <div class=\"mono\">{}</div>\
         <h3>MCP</h3><div class=\"mono\">{}/mcp</div>\
         <button data-act=\"copy\" data-text=\"{}/mcp\">Copy URL</button></section>{rail_project}</aside></div>",
        side_item("scope", "data-scope=\"all\"", Icon::Home, "Home", list),
        side_item("scope", "data-scope=\"recent\"", Icon::Clock, "Recent", h.scope == Scope::Recent),
        side_item("scope", "data-scope=\"archived\"", Icon::Archive, "Archived", h.scope == Scope::Archived),
        side_item("settings", "", Icon::Settings, "Settings", false),
        qc("canvas", Icon::Canvas, "New canvas"),
        qc("notebook", Icon::Notebooks, "New notebook"),
        qc("doc", Icon::Documents, "New document"),
        match h.scope {
            Scope::Recent => "Recent projects",
            Scope::Archived => "Archived projects",
            _ => "Projects",
        },
        esc(&h.query),
        h.grid,
        Icon::LayoutGrid.svg(16),
        !h.grid,
        Icon::LayoutList.svg(16),
        Icon::Plus.svg(15),
        cards_html(h),
        health_html(h.healthy),
        esc(&host_name()),
        esc(&origin),
        esc(&origin)
    )
}

fn health_html(ok: Option<bool>) -> String {
    match ok {
        None => "<div class=\"kv\"><span class=\"dot\"></span>Checking…</div>".to_owned(),
        Some(true) => "<div class=\"kv\"><span class=\"dot ok\"></span>Healthy</div>".to_owned(),
        Some(false) => {
            "<div class=\"kv\"><span class=\"dot bad\"></span>Not reachable</div>".to_owned()
        }
    }
}

fn cards_html(h: &Hub) -> String {
    let class = if h.grid { "cards grid" } else { "cards list" };
    if !h.loaded {
        let sk =
            "<div class=\"card skeleton\" aria-hidden=\"true\"><span></span><span></span></div>";
        return format!(
            "<div class=\"{class}\" aria-busy=\"true\">{}</div>",
            sk.repeat(6)
        );
    }
    if let Some(e) = &h.load_error {
        return format!(
            "<div class=\"empty\"><div class=\"empty-title\">Could not load projects</div><p>{}</p>\
             <button data-act=\"reload-projects\">Try again</button></div>",
            esc(&api_message(e))
        );
    }
    let me = h.session.as_ref().map_or("", |s| s.principal.as_str());
    let open = h.nav_ref().ui.project.get_untracked();
    let shown = visible_projects(&h.projects, &h.query, h.scope, me, &h.recent);
    if shown.is_empty() {
        let fresh = h.projects.is_empty();
        let (title, text) = if fresh {
            ("No projects yet", "Create one to get started.")
        } else if h.scope == Scope::Archived {
            (
                "Nothing archived",
                "Archived projects wait here until you restore or delete them.",
            )
        } else {
            ("No projects match", "Try another search or filter.")
        };
        return format!(
            "<div class=\"empty\"><div class=\"empty-title\">{title}</div><p>{text}</p>{}</div>",
            if fresh {
                "<button class=\"primary\" data-act=\"new-project\">New project</button>"
            } else {
                ""
            }
        );
    }
    let cards: String = shown
        .iter()
        .map(|p| {
            let owner = !me.is_empty() && p.owner_id == me;
            let expanded = h.menu.as_deref() == Some(p.id.as_str());
            let menu = if expanded {
                let item = |act: &str, label: &str, danger: bool| {
                    format!(
                        "<button role=\"menuitem\" class=\"{}\" data-act=\"{act}\" data-id=\"{}\">{label}</button>",
                        if danger { "danger" } else { "" },
                        esc(&p.id)
                    )
                };
                let m: String = card_actions(owner, p.archived)
                    .into_iter()
                    .map(|(act, danger)| item(act, action_label(act), danger))
                    .collect();
                format!("<div class=\"menu\" role=\"menu\">{m}</div>")
            } else {
                String::new()
            };
            format!(
                "<article class=\"card{}\"><button class=\"card-open\" data-act=\"open\" data-id=\"{id}\">\
                 <span class=\"card-title\">{}</span><span class=\"card-meta\">{}{}{}{}</span></button>\
                 <button type=\"button\" class=\"card-menu\" data-act=\"menu\" data-id=\"{id}\" aria-haspopup=\"menu\" aria-expanded=\"{expanded}\" title=\"Project actions\" aria-label=\"Actions for {}\">{}</button>{menu}</article>",
                if p.id == open { " current" } else { "" },
                esc(p.name()),
                if p.id == open { "<span class=\"tag live\">Open</span>" } else { "" },
                if p.archived { "<span class=\"tag\">Archived</span>" } else { "" },
                format_args!("<span class=\"tag\">{}</span>", if p.is_public() { "Public" } else { "Private" }),
                format_args!("<span class=\"tag\">{}</span>", if owner { "Owner" } else { "Shared" }),
                esc(p.name()),
                Icon::MoreHorizontal.svg(16),
                id = esc(&p.id),
            )
        })
        .collect();
    format!("<div class=\"{class}\">{cards}</div>")
}

// ---- Settings ---------------------------------------------------------------------------------

fn render_settings() {
    let html = settings_html();
    if let Some(host) = hub(|h| h.host.clone()) {
        host.set_inner_html(&html);
    }
}

fn status_html() -> String {
    let (role, session) = hub(|h| (h.role.clone(), h.session.clone()));
    let role = role.map(|r| cap(&r));
    let local = loopback();
    let name = session.map(|s| s.name).filter(|n| !n.is_empty());
    // The role is the server's word; until it answers (or when it refuses, as for a project this
    // person only reads) none is claimed.
    let with_role = |lead: &str| match role.as_deref() {
        Some(r) => format!("{lead} · {r}"),
        None => lead.to_owned(),
    };
    let title = if local {
        with_role("Local Mode")
    } else {
        with_role(name.as_deref().unwrap_or("Signed in"))
    };
    let sub = if local {
        format!(
            "Signed in automatically on {} · no login gate",
            esc(&host_name())
        )
    } else {
        format!("Signed in over the network on {}", esc(&host_name()))
    };
    format!(
        "<span class=\"avatar\" aria-hidden=\"true\">{}</span><div class=\"grow\"><strong>{}</strong><div class=\"muted\">{sub}</div></div>\
         {}<span class=\"chip\">{}</span>",
        if local { "L" } else { "R" },
        esc(&title),
        role.as_deref()
            .map(|r| format!("<span class=\"chip\">{}</span>", esc(r)))
            .unwrap_or_default(),
        if local { "Loopback" } else { "LAN / remote" }
    )
}

fn workspace_html() -> String {
    let (root, edit, err, read_err) = hub(|h| {
        (
            h.root.clone(),
            h.ws_edit,
            h.ws_err.clone(),
            h.root_err.clone(),
        )
    });
    let local = loopback();
    if project().is_empty() {
        return "<p class=\"muted\">Open a project to bind its workspace folder.</p>".to_owned();
    }
    let path = match &root {
        None if read_err.is_some() => format!(
            "<span class=\"error\" role=\"alert\">Could not read the workspace: {}</span> <button data-act=\"ws-retry\">Try again</button>",
            esc(read_err.as_deref().unwrap_or_default())
        ),
        None => "<span class=\"muted\">Reading…</span>".to_owned(),
        Some(None) => "<span class=\"muted\">Not bound</span>".to_owned(),
        Some(Some(r)) => format!("<code class=\"path\">{}</code>", esc(r)),
    };
    let bound = matches!(root, Some(Some(_)));
    let form = if edit {
        format!(
            "<div class=\"row\"><input id=\"ws-in\" type=\"text\" class=\"grow\" placeholder=\"Absolute path to a git checkout\" aria-label=\"Workspace repo path\" spellcheck=\"false\">\
             <button class=\"primary\" data-act=\"ws-save\">Save</button><button data-act=\"ws-cancel\">Cancel</button></div>{}",
            err.map(|e| format!("<p class=\"error\" role=\"alert\">{}</p>", esc(&e))).unwrap_or_default()
        )
    } else {
        String::new()
    };
    format!(
        "<div class=\"row\"><div class=\"grow\">{path}</div>{}{}</div>{form}\
         <p class=\"muted\">{}</p>",
        if bound {
            "<span class=\"tag live\">Bound</span>"
        } else {
            ""
        },
        workspace_buttons(local && root.is_some(), bound),
        if local {
            "Only this machine can rebind the path (loopback-only guard)."
        } else {
            "The path can only be changed from the computer that runs the server (loopback-only guard)."
        }
    )
}

fn settings_html() -> String {
    let origin = window().location().origin().unwrap_or_default();
    let system = Theme::follows_system(storage_get(THEME_KEY).as_deref());
    let dark = theme() == Theme::Dark;
    let healthy = hub(|h| h.healthy);
    let keys: String = crate::design::Tool::DOCK
        .iter()
        .map(|(_, k, _, n)| format!("<li><kbd>{k}</kbd><span>{n} tool</span></li>"))
        .collect();
    let nav_item = |to: &str, label: &str| {
        format!("<button class=\"side-item\" data-act=\"goto\" data-to=\"{to}\">{label}</button>")
    };
    format!(
        "<div class=\"settings\"><aside class=\"set-nav\"><div class=\"side-label\">SETTINGS</div>{}{}{}{}{}{}{}</aside>\
         <div class=\"set-body\"><h1>Settings</h1>\
         <p class=\"lead\">Local-first: this machine owns the project. No sign-in on 127.0.0.1.</p>\
         <section id=\"sec-general\" class=\"set-card\"><h2>General</h2><div id=\"status-row\" class=\"status-row\">{}</div></section>\
         <section id=\"sec-workspace\" class=\"set-card\"><h2>Workspace repo path</h2><div id=\"ws-box\" tabindex=\"-1\">{}</div></section>\
         <section id=\"sec-appearance\" class=\"set-card\"><h2>Appearance</h2><div class=\"row\"><span>Theme</span>\
         <div class=\"seg\" role=\"group\" aria-label=\"Theme\">\
         <button data-act=\"theme\" data-mode=\"system\" aria-pressed=\"{}\">System</button>\
         <button data-act=\"theme\" data-mode=\"light\" aria-pressed=\"{}\">Light</button>\
         <button data-act=\"theme\" data-mode=\"dark\" aria-pressed=\"{}\">Dark</button></div></div></section>\
         <section id=\"sec-lan\" class=\"set-card\"><h2>Mobile / LAN access <span class=\"badge\">Planned</span></h2>\
         <p class=\"muted\">Pair a tablet or phone with a single-use token once the server runs with <code>--host</code> on your network. \
         Pairing, the QR code and paired-device revocation are not built yet; nothing below does anything.</p>\
         <div class=\"pair\"><div class=\"qr\" aria-hidden=\"true\">QR</div><div class=\"grow\"><div class=\"token\" aria-label=\"Example token\">•••-•••</div>\
         <p class=\"muted\">Expires after one use.</p><div class=\"row\"><button disabled>New token</button><button disabled>Paired devices (0)</button><button disabled>Revoke all</button></div></div></div></section>\
         <section id=\"sec-relay\" class=\"set-card\"><details><summary>Remote / Relay server <span class=\"badge\">Planned</span><span class=\"muted\"> Optional · not connected</span></summary>\
         <p class=\"muted\">Connect this machine to a relay or hosted server to sync with other people. Not built yet: cboard keeps working locally without it.</p>\
         <button disabled>Connect…</button></details></section>\
         <section id=\"sec-keys\" class=\"set-card\"><h2>Keyboard shortcuts</h2><ul class=\"keys\">\
         <li><kbd>Ctrl</kbd>+<kbd>K</kbd><span>Command palette (<kbd>⌘</kbd>+<kbd>K</kbd> on a Mac; in a text block it inserts a link)</span></li>\
         <li><kbd>Ctrl</kbd>+<kbd>\\</kbd><span>Toggle sidebars (<kbd>⌘</kbd>+<kbd>\\</kbd> on a Mac)</span></li>\
         <li><kbd>Esc</kbd><span>Close a dialog, or cancel a canvas gesture</span></li>{keys}\
         <li><kbd>Shift</kbd>+<kbd>1</kbd><span>Zoom the canvas to fit</span></li></ul></section>\
         <section id=\"sec-server\" class=\"set-card\"><h2>Server &amp; MCP</h2>\
         <div class=\"row\"><span class=\"label\">Server</span><code class=\"path grow\">{}</code><span id=\"health\">{}</span></div>\
         <div class=\"row\"><span class=\"label\">MCP URL</span><code class=\"path grow\">{}/mcp</code><button data-act=\"copy\" data-text=\"{}/mcp\">Copy</button></div></section>\
         </div></div>",
        nav_item("sec-general", "General"),
        nav_item("sec-workspace", "Workspace"),
        nav_item("sec-appearance", "Appearance"),
        nav_item("sec-lan", "Mobile / LAN"),
        nav_item("sec-relay", "Remote / Relay"),
        nav_item("sec-keys", "Keyboard shortcuts"),
        nav_item("sec-server", "Server &amp; MCP"),
        status_html(),
        workspace_html(),
        system,
        !system && !dark,
        !system && dark,
        esc(&origin),
        health_html(healthy),
        esc(&origin),
        esc(&origin),
    )
}

// ---- Error and pairing screens ----------------------------------------------------------------

/// Shows the screen for `f` over the main area, or hides it. The pairing screen covers the whole
/// page and only ever shows on a LAN or remote visit; Home and Settings stay reachable on every
/// other fault, so there is always a way back.
pub(crate) fn on_fault(f: Option<Fault>, view: View) {
    if !mounted() {
        return;
    }
    let Some(host) = hub(|h| h.fault_host.clone()) else {
        return;
    };
    let nav = nav();
    if f == Some(Fault::NoProject) && !view.is_hub() {
        // Replace, not push: Back must not return to a Canvas that redirects again.
        hub(|h| h.url_synced = false);
        nav.go(View::Home);
    }
    let (html, class) = match f {
        Some(f) if f.needs_pairing(loopback()) => (pairing_html(), "fault-wrap pairing"),
        Some(Fault::NoProject) | None => (String::new(), "fault-wrap hidden"),
        Some(_) if view.is_hub() => (String::new(), "fault-wrap hidden"),
        Some(f) => (fault_html(f), "fault-wrap"),
    };
    host.set_class_name(class);
    host.set_inner_html(&html);
    if let Some(b) = doc().body() {
        let _ = b
            .class_list()
            .toggle_with_force("fault-active", !html.is_empty());
    }
}

fn fault_html(f: Fault) -> String {
    let (icon, code, title, text, retry) = match f {
        Fault::NotFound => (
            Icon::FileQuestion.svg(26),
            Some("404"),
            "Project not found",
            "There is no project at this link, or this session cannot see it. Check the link, or pick another project.",
            None,
        ),
        Fault::Forbidden => (
            Icon::Lock.svg(26),
            Some("403"),
            "No access",
            "You do not have access to this project.",
            None,
        ),
        Fault::Unauthenticated => (
            Icon::Lock.svg(26),
            Some("401"),
            "Session ended",
            "This session is no longer signed in. Reload to start a new one.",
            Some("Reload"),
        ),
        Fault::Offline => (
            Icon::WifiOff.svg(26),
            None,
            "You are offline",
            "cboard cannot reach its server. Check that it is running, then try again.",
            Some("Retry now"),
        ),
        Fault::NoProject | Fault::Failed => (
            Icon::AlertTriangle.svg(26),
            None,
            "Something went wrong",
            "cboard could not load this project. Reload the page, or go back to Home.",
            Some("Reload"),
        ),
    };
    let eyebrow = code
        .map(|c| format!("<div class=\"fault-code\">{c}</div>"))
        .unwrap_or_default();
    format!(
        "<div class=\"fault\" role=\"alert\"><div class=\"fault-icon\" aria-hidden=\"true\">{icon}</div>{eyebrow}<h1>{title}</h1><p>{text}</p>\
         <div class=\"row center\">{}<button type=\"button\" class=\"primary\" data-act=\"home\">Back to Home</button></div></div>",
        retry.map(|r| format!("<button type=\"button\" data-act=\"reload\">{r}</button>")).unwrap_or_default()
    )
}

/// Frame 8's edge-case state. The server has no pairing endpoint yet, so the form is inert.
fn pairing_html() -> String {
    format!(
        "<div class=\"pair-card\"><div class=\"edge\">EDGE CASE · AUTH STATE</div>\
         <div class=\"logo-badge\" aria-hidden=\"true\">{}</div><h1>Connect to cboard</h1>\
         <p>This device isn't paired yet.</p>\
         <label class=\"field-label\" for=\"pair-token\">PAIRING TOKEN</label>\
         <input id=\"pair-token\" type=\"text\" placeholder=\"XXX-XXX\" disabled>\
         <button class=\"primary wide\" disabled>Pair device</button>\
         <p class=\"muted\"><span class=\"badge\">Planned</span> Pairing is not built yet. Open cboard on the computer that runs the server (127.0.0.1 skips this screen), or reload once the server lets this device in.</p>\
         <div class=\"row center\"><button data-act=\"reload\">Reload</button></div></div>",
        brand_svg(40)
    )
}

// ---- Events -----------------------------------------------------------------------------------

fn on_input(ev: &web_sys::Event) {
    let Some(t) = target_el(ev) else { return };
    let value = t
        .clone()
        .dyn_into::<HtmlInputElement>()
        .map(|i| i.value())
        .unwrap_or_default();
    match t.id().as_str() {
        "home-q" => {
            hub(|h| h.query = value);
            render_cards();
        }
        "pal-q" => {
            hub(|h| {
                if let Some(p) = &mut h.pal {
                    p.shown = filter_commands(&p.all, &value);
                    p.sel = 0;
                }
            });
            render_palette_list();
        }
        "m-in" => sync_modal_ok(),
        _ => {}
    }
}

/// The dialog's primary button: off while a request is in flight and, for Delete, until the
/// project's exact name is typed.
fn sync_modal_ok() {
    let value = input_value("m-in");
    let off = hub(|h| {
        h.modal_busy
            || match &h.modal {
                Some(Modal::Delete(id)) => !delete_enabled(&h.projects, id, &value),
                _ => false,
            }
    });
    if let Some(b) = by_id("m-ok") {
        let _ = if off {
            b.set_attribute("disabled", "")
        } else {
            b.remove_attribute("disabled")
        };
    }
}

/// One capture listener for the whole page: Ctrl or Cmd+K opens the palette; while a layer is
/// open it owns the keyboard, so the canvas tool keys never fire behind it.
fn on_key(ev: &KeyboardEvent) {
    if (ev.ctrl_key() || ev.meta_key()) && ev.key().eq_ignore_ascii_case("k") {
        // In a notes text block Ctrl+K is the editor's link shortcut: it keeps it.
        let in_text =
            target_el(ev).is_some_and(|t| t.closest("[data-block]").ok().flatten().is_some());
        if in_text && hub(|h| h.pal.is_none()) {
            return;
        }
        if hub(|h| h.menu.take()).is_some() {
            render_cards();
        }
        // The browsers would send this to the address bar or a search box.
        ev.prevent_default();
        ev.stop_propagation();
        if hub(|h| h.pal.is_some()) {
            close_layers();
        } else {
            open_palette();
        }
        return;
    }
    if (ev.ctrl_key() || ev.meta_key()) && ev.key() == "\\" {
        let layer = hub(|h| h.pal.is_some() || h.modal.is_some() || h.share.is_some());
        let nav = nav();
        let view = nav.view.get_untracked();
        let fault = nav.ui.fault.get_untracked().is_some();
        if !layer && !view.is_hub() && !fault {
            ev.prevent_default();
            ev.stop_propagation();
            toggle_all_panels(view);
            return;
        }
    }
    // A card menu or mobile/tablet sheet closes on Escape unless a layer sits above it.
    if ev.key() == "Escape" && !hub(|h| h.pal.is_some() || h.modal.is_some() || h.share.is_some()) {
        if let Some(id) = hub(|h| h.menu.take()) {
            ev.prevent_default();
            ev.stop_propagation();
            render_cards();
            if let Ok(Some(b)) =
                doc().query_selector(&format!("[data-act=\"menu\"][data-id=\"{id}\"]"))
            {
                let _ = b.unchecked_into::<HtmlElement>().focus();
            }
            return;
        }
        if close_sheets() {
            ev.prevent_default();
            ev.stop_propagation();
            return;
        }
    }
    let (pal, layer) = hub(|h| {
        (
            h.pal.is_some(),
            h.pal.is_some() || h.modal.is_some() || h.share.is_some(),
        )
    });
    if !layer {
        return;
    }
    ev.stop_propagation();
    match ev.key().as_str() {
        "Escape" => {
            ev.prevent_default();
            close_layers();
        }
        "ArrowDown" | "ArrowUp" if pal => {
            ev.prevent_default();
            let down = ev.key() == "ArrowDown";
            hub(|h| {
                if let Some(p) = &mut h.pal {
                    p.sel = step(p.sel, p.shown.len(), down);
                }
            });
            render_palette_list();
        }
        "Enter" if pal && !ev.is_composing() => {
            ev.prevent_default();
            let i = hub(|h| h.pal.as_ref().map(|p| p.sel));
            if let Some(i) = i {
                run_palette(i);
            }
        }
        "Enter" if !ev.is_composing() && hub(|h| h.modal.is_some()) => {
            // Enter in the dialog's text field submits it.
            if target_el(ev).is_some_and(|t| t.id() == "m-in") {
                ev.prevent_default();
                submit_modal();
            }
        }
        "Tab" => trap_focus(ev),
        _ => {}
    }
}

/// Keeps Tab inside the open dialog or popover.
fn trap_focus(ev: &KeyboardEvent) {
    let Some(layer) = by_id("layer") else { return };
    let Ok(list) =
        layer.query_selector_all("button:not([disabled]), input:not([disabled]), [tabindex=\"0\"]")
    else {
        return;
    };
    let n = list.length();
    if n == 0 {
        return;
    }
    let at = |i: u32| list.item(i).and_then(|e| e.dyn_into::<HtmlElement>().ok());
    let active = doc().active_element();
    let (first, last) = (at(0), at(n - 1));
    let inside = active.as_ref().is_some_and(|a| layer.contains(Some(a)));
    if ev.shift_key() && (!inside || active.as_ref() == first.as_ref().map(|f| f.as_ref())) {
        ev.prevent_default();
        if let Some(l) = last {
            let _ = l.focus();
        }
    } else if !ev.shift_key() && (!inside || active.as_ref() == last.as_ref().map(|l| l.as_ref())) {
        ev.prevent_default();
        if let Some(f) = first {
            let _ = f.focus();
        }
    }
}

/// Clicks on any hub layer; also called by the top bar for its `data-act` buttons.
pub(crate) fn on_click(ev: &MouseEvent) {
    // These actions rebuild the button that was pressed: keyboard focus goes back to its twin.
    let again = target_el(ev)
        .and_then(|t| t.closest("[data-act]").ok().flatten())
        .and_then(|e| {
            let act = e.get_attribute("data-act")?;
            if !matches!(
                act.as_str(),
                "scope" | "layout" | "menu" | "theme" | "ws-change" | "ws-cancel" | "ws-retry"
            ) {
                return None;
            }
            // Cancel and Retry leave only Change behind; the sidebar item and the chip share a scope.
            let twin = if act == "ws-cancel" || act == "ws-retry" {
                "ws-change"
            } else {
                act.as_str()
            };
            let list = e.class_list();
            let mut sel = format!(
                "{}[data-act=\"{twin}\"]",
                if list.contains("chip-btn") {
                    ".chip-btn"
                } else if list.contains("side-item") {
                    ".side-item"
                } else {
                    ""
                }
            );
            for k in ["data-id", "data-scope", "data-grid", "data-mode"] {
                if let Some(v) = e.get_attribute(k) {
                    sel += &format!("[{k}=\"{v}\"]");
                }
            }
            Some((act, sel))
        });
    handle_click(ev);
    let Some((act, sel)) = again else { return };
    let lost = doc()
        .active_element()
        .is_none_or(|a| a.tag_name() == "BODY");
    if act == "menu" && hub(|h| h.menu.is_some()) {
        // An opened menu takes focus, so it can be left with Escape.
        if let Ok(Some(i)) = doc().query_selector(".menu [role=\"menuitem\"]") {
            let _ = i.unchecked_into::<HtmlElement>().focus();
        }
    } else if lost {
        if let Ok(Some(b)) = doc().query_selector(&sel) {
            let _ = b.unchecked_into::<HtmlElement>().focus();
        }
    }
}

/// A dialog opened from a card's menu gives focus back to that card's menu button.
fn opener_menu(id: &str) {
    let b = doc()
        .query_selector(&format!("[data-act=\"menu\"][data-id=\"{id}\"]"))
        .ok()
        .flatten()
        .and_then(|e| e.dyn_into::<HtmlElement>().ok());
    hub(|h| h.opener = b);
}

fn handle_click(ev: &MouseEvent) {
    let Some(t) = target_el(ev) else { return };
    let el = t.closest("[data-act]").ok().flatten();
    let act = el
        .as_ref()
        .and_then(|e| e.get_attribute("data-act"))
        .unwrap_or_default();
    // A click anywhere but the card menu's own button closes it.
    if act != "menu" && hub(|h| h.menu.take()).is_some() {
        render_cards();
    }
    // The dim layer closes only on a click on itself, not on its dialog.
    if act == "backdrop" && !el.as_ref().is_some_and(|e| e.is_same_node(Some(&t))) {
        return;
    }
    let Some(el) = el else { return };
    let attr = |k: &str| el.get_attribute(k).unwrap_or_default();
    let nav = nav();
    match act.as_str() {
        "scope" => {
            hub(|h| h.scope = Scope::parse(&attr("data-scope")));
            nav.go(View::Home);
            render_home();
        }
        "layout" => {
            hub(|h| h.grid = attr("data-grid") == "1");
            render_home();
        }
        "settings" => nav.go(View::Settings),
        "home" => nav.go(View::Home),
        "view" => nav.go(match attr("data-s").as_str() {
            "notebooks" => View::Notebooks,
            "documents" => View::Documents,
            "graph" => View::Graph,
            _ => View::Canvas,
        }),
        "page" => {
            nav.go(View::Canvas);
            switch_page(attr("data-id"));
        }
        "qc" => quick_create(&attr("data-kind")),
        "new-project" => open_modal(Modal::NewProject),
        "open" => {
            let id = attr("data-id");
            if let Some(id) = Some(id).filter(|i| !i.is_empty()) {
                let _ = window().location().assign(&open_url(&id));
            }
        }
        "menu" => {
            let id = attr("data-id");
            hub(|h| {
                h.menu = if h.menu.as_deref() == Some(id.as_str()) {
                    None
                } else {
                    Some(id)
                }
            });
            render_cards();
        }
        "rename" => {
            opener_menu(&attr("data-id"));
            open_modal(Modal::Rename(attr("data-id")));
        }
        "delete" => {
            opener_menu(&attr("data-id"));
            open_modal(Modal::Delete(attr("data-id")));
        }
        "archive" => lifecycle(attr("data-id"), "archive"),
        "restore" => lifecycle(attr("data-id"), "restore"),
        "reload-projects" => {
            hub(|h| {
                h.loaded = false;
                h.load_error = None;
            });
            render_home();
            refresh_projects();
        }
        "modal-ok" => submit_modal(),
        "modal-cancel" | "close-layer" => close_layers(),
        "backdrop" => close_layers(),
        "theme" => {
            choose_theme(&attr("data-mode"));
            if nav.view.get_untracked() == View::Settings {
                render_settings();
            }
        }
        "copy" => copy_text(&attr("data-text")),
        "goto" => {
            if let Some(s) = by_id(&attr("data-to")) {
                s.scroll_into_view();
            }
        }
        "ws-change" => {
            hub(|h| {
                h.ws_edit = true;
                h.ws_err = None;
            });
            set_html("ws-box", &workspace_html());
            if let Some(i) = by_id("ws-in") {
                let _ = i.focus();
            }
        }
        "ws-retry" => {
            hub(|h| h.root_err = None);
            set_html("ws-box", &workspace_html());
            refresh_workspace_then(true);
        }
        "ws-cancel" => {
            hub(|h| h.ws_edit = false);
            set_html("ws-box", &workspace_html());
        }
        "ws-save" => save_workspace(),
        "ws-unbind" => unbind_workspace(),
        "palette" => {
            if hub(|h| h.pal.is_some()) {
                close_layers();
            } else {
                open_palette();
            }
        }
        "cmd" => {
            if let Ok(i) = attr("data-i").parse::<usize>() {
                run_palette(i);
            }
        }
        "share" => open_share(),
        "vis" => set_visibility(&attr("data-v")),
        "panel" => toggle_panel(true),
        "inspector" => toggle_panel(false),
        "reload" => {
            let _ = window().location().reload();
        }
        _ => {}
    }
}

fn viewport_width() -> f64 {
    window()
        .inner_width()
        .ok()
        .and_then(|v| v.as_f64())
        .unwrap_or(1440.0)
}

fn relayout_surfaces() {
    crate::web::redraw();
    crate::notes_web::relayout_open();
    crate::graph_web::redraw();
    after(200, || {
        crate::web::redraw();
        crate::notes_web::relayout_open();
        crate::graph_web::redraw();
    });
}

/// Closes any open slide-over sheet (phone/tablet) and returns whether one was open.
pub(crate) fn close_sheets() -> bool {
    let Some(b) = doc().body() else { return false };
    let list = b.class_list();
    let had = list.contains("show-left") || list.contains("show-insp");
    if had {
        let _ = list.remove_2("show-left", "show-insp");
        sync_panels(nav().view.get_untracked());
    }
    had
}

/// Phone and tablet widths show sidebars as slide-over sheets; one at a time.
fn toggle_sheet(class: &str) {
    if let Some(b) = doc().body() {
        let list = b.class_list();
        let on = list.contains(class);
        let _ = list.remove_2("show-left", "show-insp");
        if !on {
            let _ = list.add_1(class);
        }
    }
    sync_panels(nav().view.get_untracked());
}

fn left_is_sheet(w: f64, view: View) -> bool {
    view.has_left_panel() && (w < 768.0 || (w < 1200.0 && view == View::Canvas))
}

fn right_is_sheet(w: f64) -> bool {
    w < 1200.0
}

fn update_panels(view: View, f: impl FnOnce(&mut PanelPrefs)) {
    let json = hub(|h| {
        f(&mut h.panels);
        h.panels.to_json()
    });
    storage_set(PANELS_KEY, &json);
    sync_panels(view);
    relayout_surfaces();
}

fn toggle_panel(left: bool) {
    let view = nav().view.get_untracked();
    let w = viewport_width();
    if left {
        if left_is_sheet(w, view) {
            toggle_sheet("show-left");
        } else {
            update_panels(view, |p| p.toggle_left(view));
        }
    } else if right_is_sheet(w) {
        toggle_sheet("show-insp");
    } else {
        update_panels(view, |p| p.toggle_right(view));
    }
}

fn toggle_all_panels(view: View) {
    let w = viewport_width();
    if left_is_sheet(w, view) {
        if !close_sheets() {
            toggle_sheet("show-left");
        }
    } else if right_is_sheet(w) {
        if !close_sheets() {
            if view.has_left_panel() {
                // Tablet Notebooks/Documents: right outline is a sheet, left sidebar is inline.
                update_panels(view, |p| p.toggle_left(view));
            } else if view.has_right_panel() {
                // Tablet Graph: no left sidebar, right inspector is a slide-over sheet.
                toggle_sheet("show-insp");
            }
        }
    } else {
        update_panels(view, |p| p.toggle_both(view));
    }
}

/// Synchronizes body classes and top-bar toggle button labels/states with persisted sidebar state.
pub(crate) fn sync_panels(view: View) {
    let Some(b) = doc().body() else { return };
    let (left_col, right_col) = hub(|h| {
        (
            h.panels.left_collapsed(view),
            h.panels.right_collapsed(view),
        )
    });
    let list = b.class_list();
    let _ = list.toggle_with_force("collapse-left", left_col);
    let _ = list.toggle_with_force("collapse-right", right_col);
    let w = viewport_width();
    let left_sheet = list.contains("show-left");
    let right_sheet = list.contains("show-insp");
    let l_sheet = left_is_sheet(w, view);
    let r_sheet = right_is_sheet(w);
    let left_open = if l_sheet { left_sheet } else { !left_col };
    let right_open = if r_sheet { right_sheet } else { !right_col };
    let (left_name, right_name) = match view {
        View::Canvas => ("Pages and layers", "Inspector"),
        View::Notebooks => ("Notebooks", "Pages"),
        View::Documents => ("Documents", "Outline and margin ink"),
        View::Graph => ("Sidebar", "Node inspector"),
        View::Home | View::Settings => ("Sidebar", "Panel"),
    };
    if let Ok(Some(btn)) = doc().query_selector(".topbar [data-act=\"panel\"]") {
        let tip = format!(
            "{} {left_name} (Ctrl+\\)",
            if left_open { "Hide" } else { "Show" }
        );
        let _ = btn.set_attribute("title", &tip);
        let _ = btn.set_attribute("aria-label", left_name);
        let _ = btn.set_attribute("aria-expanded", if left_open { "true" } else { "false" });
        let _ = btn
            .class_list()
            .toggle_with_force("active", l_sheet && left_sheet);
    }
    if let Ok(Some(btn)) = doc().query_selector(".topbar [data-act=\"inspector\"]") {
        let tip = format!(
            "{} {right_name} (Ctrl+\\)",
            if right_open { "Hide" } else { "Show" }
        );
        let _ = btn.set_attribute("title", &tip);
        let _ = btn.set_attribute("aria-label", right_name);
        let _ = btn.set_attribute("aria-expanded", if right_open { "true" } else { "false" });
        let _ = btn
            .class_list()
            .toggle_with_force("active", r_sheet && right_sheet);
    }
}

/// Opens an in-app modal to rename a Canvas page (replaces native `window.prompt`).
pub(crate) fn open_rename_page(page: DesignPage) {
    open_modal(Modal::RenamePage(page));
}

/// Opens an in-app modal to insert a link URL in Notes/Documents (replaces native `window.prompt`).
pub(crate) fn open_link_dialog(on_submit: Box<dyn FnOnce(String)>) {
    open_modal(Modal::LinkUrl(Some(on_submit)));
}

/// Quick create: shows the surface, then presses the button the surface already has.
fn quick_create(kind: &str) {
    let nav = nav();
    match kind {
        "canvas" => {
            nav.go(View::Canvas);
            if nav.ui.editable.get_untracked() {
                create_page();
            } else {
                toast("warn", "This project is view only.");
            }
        }
        "notebook" => {
            nav.go(View::Notebooks);
            click_when_ready("[data-act=\"new-notebook\"]", 120);
        }
        _ => {
            nav.go(View::Documents);
            click_when_ready("[data-act=\"new-doc\"]", 120);
        }
    }
}

// ---- Projects: create, rename, archive, delete --------------------------------------------------

fn open_modal(m: Modal) {
    let (title, body, ok, danger) = hub(|h| {
        match &m {
        Modal::NewProject => (
            "New project".to_owned(),
            "<label class=\"field-label\" for=\"m-in\">Name</label><input id=\"m-in\" type=\"text\" maxlength=\"200\" autocomplete=\"off\" placeholder=\"Field research\">\
             <label class=\"check\"><input id=\"m-pub\" type=\"checkbox\"> Public: anyone with the link can read it</label>"
                .to_owned(),
            "Create",
            false,
        ),
        Modal::Rename(id) => {
            let cur = h.projects.iter().find(|p| &p.id == id).map(|p| p.title.clone()).unwrap_or_default();
            (
                "Rename project".to_owned(),
                format!(
                    "<label class=\"field-label\" for=\"m-in\">Name</label><input id=\"m-in\" type=\"text\" maxlength=\"200\" autocomplete=\"off\" value=\"{}\">",
                    esc(&cur)
                ),
                "Rename",
                false,
            )
        }
        Modal::Delete(id) => {
            let name = h.projects.iter().find(|p| &p.id == id).map(|p| p.title.clone()).unwrap_or_default();
            (
                format!("Delete project “{}”?", esc(&name)),
                "<p>This removes its canvases, notebooks and documents. It cannot be undone.</p>\
                 <label class=\"field-label\" for=\"m-in\">Type the project name to confirm</label>\
                 <input id=\"m-in\" type=\"text\" autocomplete=\"off\">"
                    .to_owned(),
                "Delete",
                true,
            )
        }
        Modal::RenamePage(page) => (
            "Rename page".to_owned(),
            format!(
                "<label class=\"field-label\" for=\"m-in\">Page name</label><input id=\"m-in\" type=\"text\" maxlength=\"200\" autocomplete=\"off\" value=\"{}\">",
                esc(&page.title)
            ),
            "Rename",
            false,
        ),
        Modal::LinkUrl(_) => (
            "Insert link".to_owned(),
            "<label class=\"field-label\" for=\"m-in\">URL</label><input id=\"m-in\" type=\"text\" autocomplete=\"off\" placeholder=\"https://example.com\">"
                .to_owned(),
            "Apply",
            false,
        ),
    }
    });
    remember_opener();
    hub(|h| {
        h.share = None;
        h.pal = None;
        h.modal_busy = false;
        h.modal = Some(m);
    });
    set_html(
        "layer",
        &format!(
            "<div class=\"backdrop\" data-act=\"backdrop\"><div class=\"dialog{}\" role=\"dialog\" aria-modal=\"true\" aria-label=\"{}\">\
             <h2>{title}</h2>{body}<p id=\"m-err\" class=\"error\" role=\"alert\"></p>\
             <div class=\"row end\"><button data-act=\"modal-cancel\">Cancel</button>\
             <button id=\"m-ok\" class=\"{}\" data-act=\"modal-ok\" {}>{ok}</button></div></div></div>",
            if danger { " danger" } else { "" },
            title,
            if danger { "primary danger" } else { "primary" },
            if danger { "disabled" } else { "" }
        ),
    );
    if let Some(i) = by_id("m-in") {
        let _ = i.focus();
    }
}

fn modal_error(msg: &str) {
    if let Some(e) = by_id("m-err") {
        e.set_text_content(Some(msg));
    }
}

fn submit_modal() {
    let text = input_value("m-in");
    // Enter bypasses the button: one request at a time, and Delete only with the name typed.
    if hub(|h| h.modal_busy) || by_id("m-ok").is_some_and(|b| b.has_attribute("disabled")) {
        return;
    }
    let local = hub(|h| match h.modal.as_mut() {
        Some(Modal::RenamePage(page)) => {
            if text.trim().is_empty() {
                return Some(Err("Enter a page name."));
            }
            let ops = rename_page_ops(page, &text);
            Some(Ok((ops, None)))
        }
        Some(Modal::LinkUrl(cb)) => {
            if text.trim().is_empty() {
                return Some(Err("Enter a link URL."));
            }
            Some(Ok((None, cb.take().map(|f| (f, text.trim().to_owned())))))
        }
        _ => None,
    });
    if let Some(res) = local {
        match res {
            Err(msg) => modal_error(msg),
            Ok((ops, link)) => {
                close_layers();
                if let Some(ops) = ops {
                    send_design_ops(ops);
                }
                if let Some((f, url)) = link {
                    f(url);
                }
            }
        }
        return;
    }
    let Some(kind) = hub(|h| {
        h.modal.as_ref().and_then(|m| match m {
            Modal::NewProject => Some((0, String::new())),
            Modal::Rename(id) => Some((1, id.clone())),
            Modal::Delete(id) => Some((2, id.clone())),
            Modal::RenamePage(_) | Modal::LinkUrl(_) => None,
        })
    }) else {
        return;
    };
    let public = by_id("m-pub")
        .and_then(|e| e.dyn_into::<HtmlInputElement>().ok())
        .is_some_and(|c| c.checked());
    if kind.0 != 2 && text.trim().is_empty() {
        modal_error("Enter a name.");
        return;
    }
    hub(|h| h.modal_busy = true);
    sync_modal_ok();
    spawn_local(async move {
        let res = match kind.0 {
            0 => {
                api(
                    "POST",
                    "/v1/projects",
                    Some(json!({"title": text.trim(), "visibility": if public { "public" } else { "private" }})),
                )
                .await
            }
            1 => api("POST", &format!("/v1/projects/{}/rename", kind.1), Some(json!({"title": text.trim()}))).await,
            _ => api("DELETE", &format!("/v1/projects/{}", kind.1), Some(json!({"confirmName": text}))).await,
        };
        match res {
            Ok(v) => {
                close_layers();
                match kind.0 {
                    0 => {
                        if let Some(id) = v["id"].as_str() {
                            let _ = window().location().assign(&open_url(id));
                        }
                    }
                    1 => {
                        toast("ok", "Project renamed");
                        if kind.1 == project() {
                            crate::web::load_title(nav().ui, kind.1.clone());
                        }
                    }
                    _ => toast("ok", "Project deleted"),
                }
                if kind.0 != 0 {
                    refresh_projects();
                }
            }
            Err(e) => {
                hub(|h| h.modal_busy = false);
                modal_error(&api_message(&e));
                sync_modal_ok();
            }
        }
    });
}

fn lifecycle(id: String, what: &'static str) {
    spawn_local(async move {
        match api(
            "POST",
            &format!("/v1/projects/{id}/{what}"),
            Some(json!({})),
        )
        .await
        {
            Ok(_) => toast(
                "ok",
                if what == "archive" {
                    "Project archived"
                } else {
                    "Project restored"
                },
            ),
            Err(e) => toast("warn", &api_message(&e)),
        }
        refresh_projects();
    });
}

fn save_workspace() {
    let p = project();
    let root = input_value("ws-in");
    if p.is_empty() || root.trim().is_empty() {
        hub(|h| h.ws_err = Some("Enter the absolute path of a git checkout.".into()));
        set_html("ws-box", &workspace_html());
        refocus_workspace();
        return;
    }
    spawn_local(async move {
        match api(
            "PUT",
            &format!("/v1/projects/{p}/workspace"),
            Some(json!({"root": root.trim()})),
        )
        .await
        {
            Ok(v) => {
                hub(|h| {
                    h.root = Some(v["root"].as_str().map(str::to_owned));
                    h.ws_edit = false;
                    h.ws_err = None;
                });
                crate::notes_web::refresh_workspace_docs();
                toast("ok", "Workspace bound");
            }
            Err(e) => hub(|h| h.ws_err = Some(api_message(&e))),
        }
        set_html("ws-box", &workspace_html());
        // A refused save keeps what was typed, and focus.
        if let Some(i) = by_id("ws-in").and_then(|e| e.dyn_into::<HtmlInputElement>().ok()) {
            i.set_value(&root);
        }
        refocus_workspace();
    });
}

fn unbind_workspace() {
    let p = project();
    if p.is_empty() {
        return;
    }
    spawn_local(async move {
        match api("DELETE", &format!("/v1/projects/{p}/workspace"), None).await {
            Ok(_) => {
                if project() == p {
                    hub(|h| {
                        h.root = Some(None);
                        h.root_err = None;
                    });
                }
                crate::notes_web::refresh_workspace_docs();
                toast("ok", "Workspace unbound");
            }
            Err(e) => toast("warn", &api_message(&e)),
        }
        // A path being typed in the open form survives the rebuild.
        let typed = input_value("ws-in");
        set_html("ws-box", &workspace_html());
        if let Some(i) = by_id("ws-in").and_then(|e| e.dyn_into::<HtmlInputElement>().ok()) {
            i.set_value(&typed);
        }
        refocus_workspace();
    });
}

// ---- Command palette --------------------------------------------------------------------------

fn palette_commands() -> Vec<Command> {
    let nav = nav();
    let open = nav.ui.project.get_untracked();
    let ready = !open.is_empty();
    let title = nav.ui.title.get_untracked();
    let title = if title.is_empty() {
        "this project".to_owned()
    } else {
        title
    };
    let cmd = |id: String, label: String, group: Group, icon: Icon| Command {
        id,
        label,
        group,
        icon,
    };
    let act = |id: &str, label: &str, icon: Icon| {
        cmd(id.to_owned(), label.to_owned(), Group::Actions, icon)
    };
    let mut v = Vec::new();
    if ready {
        v.push(act("act:canvas", "New canvas page", Icon::Canvas));
        v.push(act("act:notebook", "New notebook", Icon::Notebooks));
        v.push(act("act:doc", "New document", Icon::Documents));
        v.push(act("act:import", "Import PDF…", Icon::Upload));
        v.push(act("act:share", "Share this project…", Icon::Share));
    }
    v.push(act("act:project", "New project…", Icon::Plus));
    v.push(act(
        "act:theme",
        if theme() == Theme::Dark {
            "Switch to light theme"
        } else {
            "Switch to dark theme"
        },
        Icon::Theme,
    ));
    v.push(act("act:settings", "Open Settings", Icon::Settings));
    v.push(act("act:home", "Go to Home", Icon::Home));
    if ready {
        v.push(cmd(
            "go:canvas".into(),
            format!("Canvas · {title}"),
            Group::GoTo,
            Icon::Canvas,
        ));
        v.push(cmd(
            "go:notebooks".into(),
            format!("Notebooks · {title}"),
            Group::GoTo,
            Icon::Notebooks,
        ));
        v.push(cmd(
            "go:documents".into(),
            format!("Documents · {title}"),
            Group::GoTo,
            Icon::Documents,
        ));
        for DesignPage { id, title } in nav.ui.pages.get_untracked() {
            let name = if title.is_empty() {
                "Untitled page".to_owned()
            } else {
                title
            };
            v.push(cmd(
                format!("page:{id}"),
                format!("Canvas page · {name}"),
                Group::GoTo,
                Icon::Page,
            ));
        }
        // The notes views list their own notebooks or documents; only the open tab's list exists.
        if nav.view.get_untracked().is_notes() {
            let docs = nav.view.get_untracked() == View::Documents;
            if let Ok(list) = doc().query_selector_all(".nblist .nbs button.nb") {
                for i in 0..list.length() {
                    if let Some(e) = list.item(i) {
                        let name = e.text_content().unwrap_or_default();
                        v.push(cmd(
                            format!("nb:{i}"),
                            format!("{} · {name}", if docs { "Document" } else { "Notebook" }),
                            Group::GoTo,
                            if docs {
                                Icon::Documents
                            } else {
                                Icon::Notebooks
                            },
                        ));
                    }
                }
            }
            if docs {
                if let Ok(list) = doc().query_selector_all(".nblist .ws-sections button.nb") {
                    for i in 0..list.length() {
                        if let Some(e) = list.item(i) {
                            let name = e.text_content().unwrap_or_default();
                            v.push(cmd(
                                format!("ws:{i}"),
                                format!("Workspace · {name}"),
                                Group::GoTo,
                                Icon::Documents,
                            ));
                        }
                    }
                }
            }
        }
        v.push(cmd(
            "go:graph".into(),
            "Graph · read-only".into(),
            Group::GoTo,
            Icon::Graph,
        ));
    }
    hub(|h| {
        for p in h.projects.iter().filter(|p| !p.archived && p.id != open) {
            v.push(cmd(
                format!("project:{}", p.id),
                format!("Project · {}", p.name()),
                Group::GoTo,
                Icon::Home,
            ));
        }
    });
    v
}

fn open_palette() {
    let all = palette_commands();
    let shown = filter_commands(&all, "");
    remember_opener();
    hub(|h| {
        h.modal = None;
        h.share = None;
        h.pal = Some(Pal { sel: 0, all, shown });
    });
    set_html(
        "layer",
        &format!(
            "<div class=\"backdrop top\" data-act=\"backdrop\"><div class=\"palette\" role=\"dialog\" aria-modal=\"true\" aria-label=\"Command palette\">\
             <div class=\"pal-in\"><span class=\"ic\" aria-hidden=\"true\">{}</span>\
             <input id=\"pal-q\" type=\"text\" placeholder=\"Type a command or search…\" autocomplete=\"off\" spellcheck=\"false\" role=\"combobox\" aria-expanded=\"true\" aria-controls=\"pal-list\">\
             <kbd>Esc</kbd></div><div id=\"pal-list\" role=\"listbox\"></div>\
             <div class=\"pal-foot\">↑↓ move · Enter open · Esc close</div></div></div>",
            Icon::Search.svg(16)
        ),
    );
    render_palette_list();
    if let Some(i) = by_id("pal-q") {
        let _ = i.focus();
    }
    // Projects load in the background the first time (Home may never have been opened).
    if !hub(|h| h.loaded) {
        refresh_projects();
    }
}

fn render_palette_list() {
    let html = hub(|h| {
        let Some(p) = &h.pal else {
            return String::new();
        };
        if p.shown.is_empty() {
            return "<div class=\"pal-empty\">No matches</div>".to_owned();
        }
        let mut out = String::new();
        let mut last = None;
        for (pos, &i) in p.shown.iter().enumerate() {
            let c = &p.all[i];
            if last != Some(c.group) {
                out += &format!(
                    "<div class=\"pal-group\" role=\"presentation\">{}</div>",
                    c.group.title().to_uppercase()
                );
                last = Some(c.group);
            }
            out += &format!(
                "<div id=\"pal-opt-{pos}\" class=\"pal-item{}\" role=\"option\" aria-selected=\"{}\" data-act=\"cmd\" data-i=\"{pos}\"><span class=\"ic\" aria-hidden=\"true\">{}</span>{}</div>",
                if pos == p.sel { " sel" } else { "" },
                pos == p.sel,
                c.icon.svg(16),
                esc(&c.label)
            );
        }
        out
    });
    set_html("pal-list", &html);
    if let Some(q) = by_id("pal-q") {
        match hub(|h| {
            h.pal
                .as_ref()
                .filter(|p| !p.shown.is_empty())
                .map(|p| p.sel)
        }) {
            Some(sel) => {
                let _ = q.set_attribute("aria-activedescendant", &format!("pal-opt-{sel}"));
            }
            None => {
                let _ = q.remove_attribute("aria-activedescendant");
            }
        }
    }
    let sel_idx = hub(|h| h.pal.as_ref().map_or(0, |p| p.sel));
    if sel_idx == 0 {
        if let Some(list) = by_id("pal-list") {
            list.set_scroll_top(0);
        }
    } else if let Some(e) = doc().query_selector("#pal-list .sel").ok().flatten() {
        e.scroll_into_view();
    }
}

fn run_palette(pos: usize) {
    let Some(id) = hub(|h| {
        h.pal
            .as_ref()
            .and_then(|p| p.shown.get(pos).map(|&i| p.all[i].id.clone()))
    }) else {
        return;
    };
    close_layers();
    let nav = nav();
    let (kind, arg) = id.split_once(':').unwrap_or((id.as_str(), ""));
    match (kind, arg) {
        ("act", "canvas") => quick_create("canvas"),
        ("act", "notebook") => quick_create("notebook"),
        ("act", "doc") => quick_create("doc"),
        ("act", "import") => {
            nav.go(View::Notebooks);
            click_when_ready("[data-act=\"import-pdf\"]", 120);
        }
        ("act", "share") => open_share(),
        ("act", "project") => open_modal(Modal::NewProject),
        ("act", "theme") => {
            set_theme(theme().other(), true);
            if nav.view.get_untracked() == View::Settings {
                render_settings();
            }
        }
        ("act", "settings") => nav.go(View::Settings),
        ("act", "home") => nav.go(View::Home),
        ("go", "canvas") => nav.go(View::Canvas),
        ("go", "notebooks") => nav.go(View::Notebooks),
        ("go", "documents") => nav.go(View::Documents),
        ("go", "graph") => nav.go(View::Graph),
        ("page", id) => {
            nav.go(View::Canvas);
            switch_page(id.to_owned());
        }
        ("nb", i) => {
            if let Ok(list) = doc().query_selector_all(".nblist .nbs button.nb") {
                if let Some(b) = i.parse::<u32>().ok().and_then(|i| list.item(i)) {
                    b.unchecked_into::<HtmlElement>().click();
                }
            }
        }
        ("ws", i) => {
            nav.go(View::Documents);
            if let Ok(list) = doc().query_selector_all(".nblist .ws-sections button.nb") {
                if let Some(b) = i.parse::<u32>().ok().and_then(|i| list.item(i)) {
                    b.unchecked_into::<HtmlElement>().click();
                }
            }
        }
        ("project", id) => {
            let _ = window().location().assign(&open_url(id));
        }
        _ => {}
    }
}

// ---- Share ------------------------------------------------------------------------------------

fn open_share() {
    let p = project();
    if p.is_empty() {
        toast("warn", "Open a project first.");
        return;
    }
    remember_opener();
    hub(|h| {
        h.pal = None;
        h.modal = None;
        h.share = Some(Share::default());
    });
    render_share();
    if !hub(|h| h.loaded) {
        refresh_projects();
    }
    spawn_local(async move {
        let (members, sync) = (
            api("GET", &format!("/v1/projects/{p}/members"), None).await,
            api("GET", &format!("/v1/projects/{p}/sync"), None).await,
        );
        hub(|h| {
            if let Some(s) = &mut h.share {
                let list = members
                    .as_ref()
                    .ok()
                    .and_then(|v| v["members"].as_array())
                    .map(|rows| {
                        rows.iter()
                            .map(|m| {
                                let text = |k: &str| m[k].as_str().unwrap_or_default().to_owned();
                                let name = Some(text("display_name"))
                                    .filter(|n| !n.is_empty())
                                    .unwrap_or_else(|| text("email"));
                                (text("user_id"), name, text("role"))
                            })
                            .collect()
                    });
                s.members = Some(list.unwrap_or_default());
                s.role = members
                    .as_ref()
                    .ok()
                    .and_then(|v| v["your_role"].as_str())
                    .unwrap_or_default()
                    .to_owned();
                s.relay = sync.ok().map(|v| {
                    v["relay_url"]
                        .as_str()
                        .filter(|_| v["synced"] == true)
                        .map(str::to_owned)
                        .unwrap_or_default()
                });
            }
        });
        if hub(|h| h.share.is_some()) {
            render_share();
        }
    });
}

fn render_share() {
    // The popover is rebuilt as its data arrives: the control that had focus gets it back.
    let keep = doc()
        .active_element()
        .filter(|e| e.closest("#layer").ok().flatten().is_some())
        .and_then(|e| {
            let mut sel = format!("#layer [data-act=\"{}\"]", e.get_attribute("data-act")?);
            if let Some(v) = e.get_attribute("data-v") {
                sel += &format!("[data-v=\"{v}\"]");
            }
            Some(sel)
        });
    let html = hub(|h| {
        let Some(s) = &h.share else {
            return String::new();
        };
        let nav = h.nav_ref();
        let id = nav.ui.project.get_untracked();
        let entry = h.projects.iter().find(|p| p.id == id);
        let me = h
            .session
            .as_ref()
            .map(|x| x.principal.clone())
            .unwrap_or_default();
        let name = nav.ui.title.get_untracked();
        // Visibility comes from the project list; until it answers nothing is shown as chosen.
        let known = entry.is_some();
        let archived = entry.is_some_and(|e| e.archived);
        let public = entry.is_some_and(ProjectEntry::is_public);
        let owner = s.role == "owner" || entry.is_some_and(|e| !me.is_empty() && e.owner_id == me);
        let people = match &s.members {
            None => "<li class=\"muted\">Loading…</li>".to_owned(),
            Some(m) if m.is_empty() => "<li class=\"muted\">Members are not available.</li>".to_owned(),
            Some(m) => m
                .iter()
                .map(|(uid, who, role)| {
                    let you = !me.is_empty() && *uid == me;
                    format!(
                        "<li><span class=\"avatar\" aria-hidden=\"true\">{}</span><div class=\"grow\"><strong>{}</strong>{}</div><span class=\"chip\">{}</span></li>",
                        esc(&who.chars().next().map(|c| c.to_uppercase().to_string()).unwrap_or_else(|| "?".into())),
                        if you { "You".to_owned() } else { esc(who) },
                        if you && loopback() { "<div class=\"muted\">this device</div>".to_owned() } else { String::new() },
                        esc(&cap(role))
                    )
                })
                .collect(),
        };
        let vis = |v: &str, label: &str, on: bool| {
            format!(
                "<button class=\"radio\" role=\"radio\" aria-checked=\"{on}\" data-act=\"vis\" data-v=\"{v}\" {}><span class=\"rd\" aria-hidden=\"true\"></span>{label}</button>",
                if can_set_visibility(owner, known, archived) { "" } else { "disabled" }
            )
        };
        let origin = window().location().origin().unwrap_or_default();
        let link = format!("{origin}/next/?project={id}");
        let relay = match &s.relay {
            Some(r) if !r.is_empty() => format!("Syncing through {}.", esc(r)),
            Some(_) => "Not shared through a relay.".to_owned(),
            None => String::new(),
        };
        format!(
            "<div class=\"backdrop pop\" data-act=\"backdrop\"><section class=\"share-pop\" role=\"dialog\" aria-modal=\"true\" aria-label=\"Share project\">\
             <header><h2>Share “{}”</h2><button type=\"button\" class=\"icon-btn\" data-act=\"close-layer\" title=\"Close\" aria-label=\"Close\">{}</button></header>\
             <div class=\"row\"><select disabled aria-label=\"Role\"><option>Editor</option></select><input type=\"text\" disabled placeholder=\"Email address\" aria-label=\"Email address\" class=\"grow\"><button disabled>Invite</button><span class=\"badge\">Planned</span></div>\
             <h3>PEOPLE WITH ACCESS</h3><ul class=\"people\">{people}</ul>\
             <h3>GENERAL ACCESS</h3><div role=\"radiogroup\" aria-label=\"General access\">{}{}</div>{}\
             <h3>LOCAL LINK</h3><div class=\"row\"><code class=\"path grow\">{}</code><button data-act=\"copy\" data-text=\"{}\">Copy link</button></div>\
             <p class=\"muted\">{} {relay}</p>\
             <p class=\"muted\">Hosted invites and named presence are planned.</p></section></div>",
            esc(&name),
            Icon::Close.svg(16),
            vis("private", "Private: only the people above", known && !public),
            vis("public", "Public, read-only: anyone with the link", known && public),
            if !known {
                if h.loaded {
                    "<p class=\"muted\">This project's access could not be read.</p>"
                } else {
                    "<p class=\"muted\">Reading access…</p>"
                }
            } else if archived {
                "<p class=\"muted\">An archived project's access cannot change. Restore it first.</p>"
            } else if !owner {
                "<p class=\"muted\">Only the owner can change this.</p>"
            } else {
                ""
            },
            esc(&link),
            esc(&link),
            if loopback() {
                "This link opens only on this computer. Reaching it from a tablet or phone needs the server on your network and device pairing, which is planned."
            } else {
                "Anyone who can reach this server and has access can open this link."
            }
        )
    });
    set_html("layer", &html);
    let focus = keep.unwrap_or_else(|| "#layer [data-act=\"close-layer\"]".to_owned());
    if let Ok(Some(b)) = doc().query_selector(&focus) {
        let _ = b.unchecked_into::<HtmlElement>().focus();
    }
}

fn set_visibility(v: &str) {
    let (p, v) = (project(), v.to_owned());
    if p.is_empty() || (v != "private" && v != "public") {
        return;
    }
    spawn_local(async move {
        match api(
            "POST",
            &format!("/v1/projects/{p}/visibility"),
            Some(json!({"visibility": v})),
        )
        .await
        {
            Ok(_) => {
                hub(|h| {
                    if let Some(e) = h.projects.iter_mut().find(|e| e.id == p) {
                        e.visibility = v.clone();
                    }
                });
                toast(
                    "ok",
                    if v == "public" {
                        "Anyone with the link can read this project"
                    } else {
                        "Project is private"
                    },
                );
            }
            Err(e) => toast("warn", &api_message(&e)),
        }
        if hub(|h| h.share.is_some()) {
            render_share();
        }
    });
}

/// Navigates to Settings and scrolls directly to the Workspace repo path card.
pub(crate) fn open_workspace_settings() {
    nav().go(View::Settings);
    after(40, || {
        if let Some(s) = by_id("sec-workspace") {
            s.scroll_into_view();
        }
    });
}

/// Navigates to Documents and opens a repo-backed workspace `.md` file read-only.
pub(crate) fn open_workspace_doc(path: String) {
    nav().go(View::Documents);
    crate::notes_web::open_workspace_doc(path);
}
