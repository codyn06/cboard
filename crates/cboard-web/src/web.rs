//! Browser side of the shell: the Leptos page, pointer and wheel input, drawing, HTTP and the
//! scene socket. All drawing and hit testing go through the culled index (`cboard-canvas`).

use crate::model::{
    bbox_param, create_rect_ops, fetch_window, fill_of, index_of, move_ops, SceneResponse,
    Settling, CLICK_SLOP, DEFAULT_RECT,
};
use cboard_canvas::{Aabb, Camera, Point, SceneIndex};
use leptos::prelude::*;
use serde_json::Value;
use std::{cell::RefCell, collections::HashMap, rc::Rc};
use wasm_bindgen::{closure::Closure, JsCast, JsValue};
use wasm_bindgen_futures::{spawn_local, JsFuture};
use web_sys::{
    AddEventListenerOptions, BinaryType, CanvasRenderingContext2d, Headers, HtmlCanvasElement,
    MessageEvent, PointerEvent, Request, RequestCredentials, RequestInit, Response, WebSocket,
    WheelEvent,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Mode {
    Canvas,
    Notes,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Tool {
    Select,
    Rect,
}

#[wasm_bindgen::prelude::wasm_bindgen(start)]
pub fn start() {
    leptos::mount::mount_to_body(App);
}

#[component]
fn App() -> impl IntoView {
    let status = RwSignal::new(String::from("Loading…"));
    let notes_status = RwSignal::new(String::new());
    let tool = RwSignal::new(Tool::Select);
    // `?notes` in the URL opens the notes view first.
    let start_notes = window()
        .location()
        .search()
        .is_ok_and(|s| web_sys::UrlSearchParams::new_with_str(&s).is_ok_and(|q| q.has("notes")));
    let mode = RwSignal::new(if start_notes {
        Mode::Notes
    } else {
        Mode::Canvas
    });
    let notes_started = RwSignal::new(start_notes);
    let canvas = NodeRef::<leptos::html::Canvas>::new();
    let started = std::cell::Cell::new(false);
    Effect::new(move |_| {
        if let Some(el) = canvas.get() {
            if !started.replace(true) {
                Shell::start(el, status, tool);
            }
        }
    });
    view! {
        <div class="bar">
            <button class:active=move || mode.get() == Mode::Canvas on:click=move |_| mode.set(Mode::Canvas)>
                "Canvas"
            </button>
            <button class:active=move || mode.get() == Mode::Notes
                on:click=move |_| { notes_started.set(true); mode.set(Mode::Notes) }>
                "Notes"
            </button>
            <span class="sep"></span>
            <button class:active=move || tool.get() == Tool::Select class:hidden=move || mode.get() != Mode::Canvas
                on:click=move |_| tool.set(Tool::Select)>
                "Select"
            </button>
            <button class:active=move || tool.get() == Tool::Rect class:hidden=move || mode.get() != Mode::Canvas
                on:click=move |_| tool.set(Tool::Rect)>
                "Rectangle"
            </button>
            <span class="status">
                {move || if mode.get() == Mode::Notes { notes_status.get() } else { status.get() }}
            </span>
        </div>
        // Both views stay mounted once started (their shells hold DOM references); CSS hides one.
        <canvas node_ref=canvas class:hidden=move || mode.get() != Mode::Canvas></canvas>
        <div class="notes-wrap" class:hidden=move || mode.get() != Mode::Notes>
            <crate::notes_web::NotesView status=notes_status active=notes_started />
        </div>
    }
}

enum Drag {
    None,
    Pan {
        last: Point,
    },
    Move {
        id: String,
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
    status: RwSignal<String>,
    tool: RwSignal<Tool>,
    project: String,
    csrf: String,
    editable: bool,
    canvas_root: Option<String>,
    camera: Camera,
    index: SceneIndex,
    fetched: Option<Aabb>,
    fetching: bool,
    refetch_again: bool,
    /// Numbers fetches as they start.
    fetch_seq: u64,
    settling: Option<Settling>,
    drag: Drag,
    pointers: HashMap<i32, Point>,
    frame_pending: bool,
}

#[derive(Clone)]
struct Shell(Rc<RefCell<State>>);

pub(crate) fn window() -> web_sys::Window {
    web_sys::window().expect("a browser window")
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
    let init = RequestInit::new();
    init.set_method(method);
    init.set_credentials(RequestCredentials::SameOrigin);
    let headers = Headers::new().map_err(js_err)?;
    if let Some(b) = body {
        headers
            .set("content-type", "application/json")
            .map_err(js_err)?;
        init.set_body(&JsValue::from_str(&b.to_string()));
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

/// `?project=<id>` in the URL, else the project open in the main app.
pub(crate) async fn resolve_project() -> Result<Option<String>, String> {
    let search = window().location().search().map_err(js_err)?;
    if let Some(p) = web_sys::UrlSearchParams::new_with_str(&search)
        .ok()
        .and_then(|q| q.get("project"))
        .filter(|p| !p.is_empty())
    {
        return Ok(Some(p));
    }
    let v = fetch_json("GET", "/v1/session/active-project", None, None).await?;
    Ok(v["project_id"].as_str().map(str::to_owned))
}

fn offset(ev: &web_sys::MouseEvent) -> Point {
    Point::new(f64::from(ev.offset_x()), f64::from(ev.offset_y()))
}

impl Shell {
    fn start(el: HtmlCanvasElement, status: RwSignal<String>, tool: RwSignal<Tool>) {
        let Some(ctx) = el
            .get_context("2d")
            .ok()
            .flatten()
            .and_then(|c| c.dyn_into::<CanvasRenderingContext2d>().ok())
        else {
            status.set("This browser has no 2D canvas.".into());
            return;
        };
        let shell = Shell(Rc::new(RefCell::new(State {
            el,
            ctx,
            status,
            tool,
            project: String::new(),
            csrf: String::new(),
            editable: false,
            canvas_root: None,
            camera: Camera::default(),
            index: SceneIndex::new(crate::model::CELL, Vec::new()),
            fetched: None,
            fetching: false,
            refetch_again: false,
            fetch_seq: 0,
            settling: None,
            drag: Drag::None,
            pointers: HashMap::new(),
            frame_pending: false,
        })));
        shell.listen();
        spawn_local(async move {
            if let Err(e) = shell.init().await {
                shell.status(format!("Could not load: {e}"));
            }
        });
    }

    fn status(&self, s: impl Into<String>) {
        self.0.borrow().status.set(s.into());
    }

    async fn init(&self) -> Result<(), String> {
        let session = fetch_json("GET", "/v1/session", None, None).await?;
        let csrf = session["csrf_token"]
            .as_str()
            .unwrap_or_default()
            .to_owned();
        let Some(project) = resolve_project().await? else {
            self.status("No project is open. Open one in the main app or add ?project=<id>.");
            return Ok(());
        };
        {
            let mut s = self.0.borrow_mut();
            s.csrf = csrf;
            s.project = project;
        }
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
                    me.0.borrow_mut().editable = edit;
                    me.status(if edit { "Ready" } else { "Read only" });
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
                me.0.borrow_mut().editable = false;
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

    fn viewport(&self) -> Aabb {
        let s = self.0.borrow();
        s.camera.viewport(
            f64::from(s.el.client_width()),
            f64::from(s.el.client_height()),
        )
    }

    /// Fetches the window around the viewport; a request while one is in flight runs after it.
    fn refetch(&self) {
        {
            let mut s = self.0.borrow_mut();
            if s.project.is_empty() {
                return;
            }
            if s.fetching {
                s.refetch_again = true;
                return;
            }
            s.fetching = true;
            s.fetch_seq += 1;
        }
        let seq = self.0.borrow().fetch_seq;
        let window_box = fetch_window(&self.viewport());
        let url = format!(
            "/v1/projects/{}/scene?{}",
            self.0.borrow().project,
            bbox_param(&window_box)
        );
        let me = self.clone();
        spawn_local(async move {
            let got = fetch_json("GET", &url, None, None).await.and_then(|v| {
                serde_json::from_value::<SceneResponse>(v).map_err(|e| e.to_string())
            });
            let again = {
                let mut s = me.0.borrow_mut();
                s.fetching = false;
                match &got {
                    Ok(resp) => {
                        s.index = index_of(resp);
                        s.fetched = Some(window_box);
                        if let Some(c) = resp.canvases.first() {
                            s.canvas_root = Some(c.clone());
                        }
                    }
                    Err(_) => s.fetched = None,
                }
                if s.settling.as_ref().is_some_and(|h| h.done(seq)) {
                    s.settling = None;
                }
                std::mem::take(&mut s.refetch_again)
            };
            match got {
                Ok(resp) if resp.truncated => {
                    me.status("Showing the first 2,000 nodes here; zoom in for the rest.")
                }
                Ok(_) => {}
                Err(e) => me.status(format!("Could not load the scene: {e}")),
            }
            me.request_frame();
            if again {
                me.refetch();
            }
        });
    }

    /// Refetches when the viewport left the fetched window (after a pan or zoom).
    fn ensure_fetched(&self) {
        let covered = self
            .0
            .borrow()
            .fetched
            .is_some_and(|f| f.covers(&self.viewport()));
        if !covered {
            self.refetch();
        }
    }

    fn send_ops(&self, ops: Value) {
        let (url, csrf) = {
            let s = self.0.borrow();
            (
                format!("/v1/projects/{}/scene/ops", s.project),
                s.csrf.clone(),
            )
        };
        let me = self.clone();
        spawn_local(async move {
            // The commit's "changed" hint refetches; this covers a dropped socket too.
            let res = fetch_json("POST", &url, Some(&ops), Some(&csrf)).await;
            {
                // A held drop ends with the first fetch after an accepted move, or at once.
                let mut s = me.0.borrow_mut();
                let next = s.fetch_seq + 1;
                match (&res, s.settling.as_mut()) {
                    // Only the POST of the held move itself (a create may finish first).
                    (Ok(_), Some(h)) if ops == move_ops(&h.id, &h.bounds) => h.after = Some(next),
                    (Err(_), Some(h)) if ops == move_ops(&h.id, &h.bounds) => s.settling = None,
                    _ => {}
                }
            }
            if let Err(e) = res {
                me.status(format!("Edit refused: {e}"));
            }
            me.refetch();
        });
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
        let cam = s.camera;
        let view = cam.viewport(f64::from(w), f64::from(h));
        let moving = match (&s.drag, &s.settling) {
            (Drag::Move { id, cur, .. }, _) => Some((id.as_str(), *cur, true)),
            (_, Some(h)) => Some((h.id.as_str(), h.bounds, false)),
            _ => None,
        };
        let rect = |b: &Aabb, fill: &str, stroke: &str| {
            let p = cam.world_to_screen(b.min);
            let (bw, bh) = (b.width() * cam.zoom(), b.height() * cam.zoom());
            ctx.set_fill_style_str(fill);
            ctx.fill_rect(p.x, p.y, bw, bh);
            ctx.set_stroke_style_str(stroke);
            ctx.set_line_width(1.0);
            ctx.stroke_rect(p.x + 0.5, p.y + 0.5, bw, bh);
        };
        let mut held_kind = None;
        for item in s.index.visible(&view) {
            match moving {
                Some((id, ..)) if id == item.id => held_kind = Some(item.kind),
                _ => rect(&item.bounds, fill_of(item.kind), "#64748b"),
            }
        }
        match moving {
            Some((_, cur, true)) => rect(&cur, "#bfdbfe", "#2563eb"),
            Some((_, cur, false)) => rect(&cur, fill_of(held_kind.flatten()), "#64748b"),
            None => {}
        }
        if let Drag::Create { from, to } = &s.drag {
            rect(
                &Aabb::from_corners(*from, *to),
                "rgba(37,99,235,0.15)",
                "#2563eb",
            );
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
        let wheel = Closure::<dyn FnMut(WheelEvent)>::new(move |ev: WheelEvent| me.wheel(&ev));
        let me = self.clone();
        let resize = Closure::<dyn FnMut()>::new(move || {
            me.request_frame();
            me.ensure_fetched();
        });
        let _ =
            target.add_event_listener_with_callback("pointerdown", down.as_ref().unchecked_ref());
        let _ = target.add_event_listener_with_callback("pointermove", mv.as_ref().unchecked_ref());
        for name in ["pointerup", "pointercancel"] {
            let _ = target.add_event_listener_with_callback(name, up.as_ref().unchecked_ref());
        }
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
        for c in [down, mv, up] {
            c.forget();
        }
        wheel.forget();
        resize.forget();
        self.request_frame();
    }

    fn pointer_down(&self, ev: &PointerEvent) {
        let p = offset(ev);
        let mut s = self.0.borrow_mut();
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
        let world = s.camera.screen_to_world(p);
        s.drag = if s.editable && s.tool.get_untracked() == Tool::Rect {
            Drag::Create {
                from: world,
                to: world,
            }
        } else if let Some(hit) = s
            .editable
            .then(|| s.index.hit_test(world, CLICK_SLOP / s.camera.zoom()))
            .flatten()
        {
            Drag::Move {
                id: hit.id.clone(),
                from: world,
                orig: hit.bounds,
                cur: hit.bounds,
            }
        } else {
            Drag::Pan { last: p }
        };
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
        let mut moved_view = false;
        match &mut s.drag {
            Drag::None => return,
            Drag::Pan { last } => {
                let (dx, dy) = (p.x - last.x, p.y - last.y);
                *last = p;
                s.camera.pan_by(dx, dy);
                moved_view = true;
            }
            Drag::Move {
                from, orig, cur, ..
            } => {
                let w = cam.screen_to_world(p);
                let (dx, dy) = (w.x - from.x, w.y - from.y);
                *cur = Aabb::from_xywh(
                    orig.min.x + dx,
                    orig.min.y + dy,
                    orig.width(),
                    orig.height(),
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
                moved_view = true;
            }
        }
        drop(guard);
        self.request_frame();
        if moved_view {
            self.ensure_fetched();
        }
    }

    fn pointer_up(&self, ev: &PointerEvent) {
        let mut s = self.0.borrow_mut();
        if s.pointers.remove(&ev.pointer_id()).is_none() {
            return;
        }
        let drag = std::mem::replace(&mut s.drag, Drag::None);
        let slop = CLICK_SLOP / s.camera.zoom();
        let canvas = s.canvas_root.clone();
        drop(s);
        match drag {
            Drag::Move { id, orig, cur, .. } => {
                if (cur.min.x - orig.min.x).abs() > slop || (cur.min.y - orig.min.y).abs() > slop {
                    let ops = move_ops(&id, &cur);
                    self.0.borrow_mut().settling = Some(Settling {
                        id,
                        bounds: cur,
                        after: None,
                    });
                    self.send_ops(ops);
                }
            }
            Drag::Create { from, to } => {
                let r = if (to.x - from.x).abs() < slop && (to.y - from.y).abs() < slop {
                    Aabb::from_xywh(from.x, from.y, DEFAULT_RECT.0, DEFAULT_RECT.1)
                } else {
                    Aabb::from_corners(from, to)
                };
                self.send_ops(create_rect_ops(canvas.as_deref(), &r));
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
        self.ensure_fetched();
    }
}

fn dist(a: Point, b: Point) -> f64 {
    (a.x - b.x).hypot(a.y - b.y)
}

fn mid(a: Point, b: Point) -> Point {
    Point::new((a.x + b.x) / 2.0, (a.y + b.y) / 2.0)
}
