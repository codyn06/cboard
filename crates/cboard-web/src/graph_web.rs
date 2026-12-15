//! Browser side of the #318 Read-only Knowledge Graph surface (decision `01a276ae…cb9`, Frame 11):
//! interactive HTML5 `<canvas>` force-directed renderer with Barnes-Hut layout, 1-hop focus dimming,
//! zoom-dependent collision-free labels, floating Graph settings drawer (Filters, Groups, Display),
//! slide-over Node Inspector with provenance/SHAs, and live revision polling.

use crate::design::fit_camera;
use crate::graph::{
    filter_graph, is_archived_node, is_safe_http_url, is_superseded_node, node_radius, short_sha,
    url_label, ForceLayout, GraphEdgesPage, GraphFilters, GraphNodeDetail, GraphSkeletonEdge,
    GraphSkeletonNode, GraphSkeletonPage, KindGroup, ProvenanceItem, StatusBucket,
    MAX_LOADED_EDGES, MAX_LOADED_NODES,
};
use crate::icons::Icon;
use crate::shell::esc;
use crate::web::{fetch_json, window};
use cboard_canvas::{Camera, Point};
use leptos::prelude::*;
use std::{
    cell::RefCell,
    collections::{HashMap, HashSet},
    rc::Rc,
};
use wasm_bindgen::{closure::Closure, JsCast};
use wasm_bindgen_futures::spawn_local;
use web_sys::{
    AddEventListenerOptions, CanvasRenderingContext2d, Element, HtmlCanvasElement, HtmlElement,
    HtmlInputElement, HtmlSelectElement, KeyboardEvent, PointerEvent, WheelEvent,
};

const ZOOM_STEP: f64 = 1.25;
const FIT_PAD: f64 = 56.0;
const POLL_MS: i32 = 8000;

enum GraphDrag {
    None,
    Pan {
        start: Point,
        last: Point,
        primary: bool,
    },
    Node {
        idx: usize,
        start: Point,
        moved: bool,
    },
    Pinch {
        dist: f64,
        mid: Point,
    },
}

struct GraphState {
    host: HtmlElement,
    canvas: HtmlCanvasElement,
    ctx: CanvasRenderingContext2d,
    project: RwSignal<String>,
    active: Signal<bool>,
    loaded_project: String,
    loaded_once: bool,
    loading: bool,
    load_error: Option<String>,
    truncated_server: bool,
    revision: i64,
    load_gen: u64,
    detail_gen: u64,
    polling: bool,
    all_nodes: Vec<GraphSkeletonNode>,
    all_edges: Vec<GraphSkeletonEdge>,
    node_map: HashMap<String, GraphSkeletonNode>,
    visible_nodes: Vec<GraphSkeletonNode>,
    visible_edges: Vec<GraphSkeletonEdge>,
    kind_counts: [usize; 6],
    search_matches: HashSet<String>,
    filters: GraphFilters,
    layout: ForceLayout,
    camera: Camera,
    needs_fit: bool,
    hovered_id: Option<String>,
    selected_id: Option<String>,
    selected_detail: Option<GraphNodeDetail>,
    detail_loading: bool,
    detail_error: Option<String>,
    body_expanded: bool,
    drawer_open: bool,
    drawer_collapsed: bool,
    sec_filters_open: bool,
    sec_groups_open: bool,
    sec_display_open: bool,
    drag: GraphDrag,
    pointers: HashMap<i32, Point>,
    frame_pending: bool,
}

#[derive(Clone)]
struct GraphShell(Rc<RefCell<GraphState>>);

thread_local! {
    static GRAPH: RefCell<Option<GraphShell>> = const { RefCell::new(None) };
}

/// Redraws the graph canvas when theme or sidebar width changes.
pub(crate) fn redraw() {
    if let Some(g) = GRAPH.with(|c| c.borrow().clone()) {
        g.render_drawer_groups();
        g.render_inspector();
        g.request_frame();
    }
}

fn doc() -> web_sys::Document {
    window().document().expect("a document")
}

fn dark_theme() -> bool {
    doc()
        .document_element()
        .and_then(|e| e.get_attribute("data-theme"))
        .is_some_and(|t| t == "dark")
}

fn reduced_motion() -> bool {
    window()
        .match_media("(prefers-reduced-motion: reduce)")
        .ok()
        .flatten()
        .is_some_and(|m| m.matches())
}

fn viewport_width() -> f64 {
    window()
        .inner_width()
        .ok()
        .and_then(|v| v.as_f64())
        .unwrap_or(1440.0)
}

fn offset(ev: &web_sys::MouseEvent) -> Point {
    Point::new(f64::from(ev.offset_x()), f64::from(ev.offset_y()))
}

fn dist(a: Point, b: Point) -> f64 {
    (a.x - b.x).hypot(a.y - b.y)
}

fn mid(a: Point, b: Point) -> Point {
    Point::new((a.x + b.x) * 0.5, (a.y + b.y) * 0.5)
}

fn query_el(root: &HtmlElement, sel: &str) -> Option<HtmlElement> {
    root.query_selector(sel)
        .ok()
        .flatten()
        .map(JsCast::unchecked_into)
}

fn typing_in_input(ev: &KeyboardEvent) -> bool {
    let Some(el) = ev.target().and_then(|t| t.dyn_into::<HtmlElement>().ok()) else {
        return false;
    };
    el.is_content_editable()
        || matches!(
            el.tag_name().to_ascii_lowercase().as_str(),
            "input" | "textarea" | "select"
        )
}

impl GraphShell {
    fn start(host: HtmlElement, active: Signal<bool>, project: RwSignal<String>) -> Self {
        let narrow = viewport_width() < 768.0;
        host.set_inner_html(&shell_markup(narrow));
        let canvas: HtmlCanvasElement = host
            .query_selector("canvas.graph-canvas")
            .ok()
            .flatten()
            .expect("graph canvas")
            .unchecked_into();
        let ctx = canvas
            .get_context("2d")
            .ok()
            .flatten()
            .expect("2d context")
            .unchecked_into::<CanvasRenderingContext2d>();

        let g = GraphShell(Rc::new(RefCell::new(GraphState {
            host,
            canvas,
            ctx,
            project,
            active,
            loaded_project: String::new(),
            loaded_once: false,
            loading: false,
            load_error: None,
            truncated_server: false,
            revision: 0,
            load_gen: 0,
            detail_gen: 0,
            polling: false,
            all_nodes: Vec::new(),
            all_edges: Vec::new(),
            node_map: HashMap::new(),
            visible_nodes: Vec::new(),
            visible_edges: Vec::new(),
            kind_counts: [0; 6],
            search_matches: HashSet::new(),
            filters: GraphFilters::default(),
            layout: ForceLayout::default(),
            camera: Camera::default(),
            needs_fit: true,
            hovered_id: None,
            selected_id: None,
            selected_detail: None,
            detail_loading: false,
            detail_error: None,
            body_expanded: false,
            drawer_open: !narrow,
            drawer_collapsed: false,
            sec_filters_open: true,
            sec_groups_open: true,
            sec_display_open: true,
            drag: GraphDrag::None,
            pointers: HashMap::new(),
            frame_pending: false,
        })));
        GRAPH.with(|c| *c.borrow_mut() = Some(g.clone()));
        g.listen();
        g.render_drawer_groups();
        g.render_inspector();
        g.render_status();
        g.sync_drawer_controls();

        // Poll for agent activity every 8s while Graph is open and the tab is visible.
        let poller = g.clone();
        let cb = Closure::<dyn FnMut()>::new(move || poller.poll_revision());
        let _ = window().set_interval_with_callback_and_timeout_and_arguments_0(
            cb.as_ref().unchecked_ref(),
            POLL_MS,
        );
        cb.forget();
        g
    }

    fn on_activate_or_project(&self) {
        let (is_active, proj, loaded, needs_fit, has_layout) = {
            let s = self.0.borrow();
            (
                s.active.get_untracked(),
                s.project.get_untracked(),
                s.loaded_project.clone(),
                s.needs_fit,
                !s.layout.is_empty(),
            )
        };
        if !is_active || proj.is_empty() {
            return;
        }
        if proj != loaded {
            self.load_graph(true);
        } else if needs_fit && has_layout {
            self.fit();
        } else {
            self.request_frame();
        }
    }

    fn load_graph(&self, reset_camera: bool) {
        let (project, include_code, include_inactive, gen) = {
            let mut s = self.0.borrow_mut();
            let p = s.project.get_untracked();
            if p.is_empty() {
                return;
            }
            s.load_gen += 1;
            s.loading = true;
            s.load_error = None;
            if p != s.loaded_project {
                s.loaded_project = p.clone();
                s.loaded_once = false;
                s.all_nodes.clear();
                s.all_edges.clear();
                s.node_map.clear();
                s.visible_nodes.clear();
                s.visible_edges.clear();
                s.layout = ForceLayout::default();
                s.selected_id = None;
                s.selected_detail = None;
                s.hovered_id = None;
                s.revision = 0;
                s.needs_fit = true;
            } else if reset_camera {
                s.needs_fit = true;
            }
            (
                p,
                s.filters.include_code,
                s.filters.needs_inactive(),
                s.load_gen,
            )
        };
        self.render_status();

        let me = self.clone();
        spawn_local(async move {
            let layer_q = if include_code {
                ""
            } else {
                "&layers=research,planning,handoff,whiteboard"
            };
            let inactive_q = if include_inactive {
                "&include_inactive=true"
            } else {
                ""
            };
            let mut nodes = Vec::new();
            let mut cursor: Option<String> = None;
            let mut rev = 0i64;
            let mut truncated = false;
            loop {
                let mut url = format!(
                    "/v1/graph/projects/{project}/query?fields=skeleton&limit=2000{layer_q}{inactive_q}"
                );
                if let Some(c) = &cursor {
                    url.push_str("&cursor=");
                    url.push_str(c);
                }
                match fetch_json("GET", &url, None, None).await.and_then(|v| {
                    serde_json::from_value::<GraphSkeletonPage>(v).map_err(|e| e.to_string())
                }) {
                    Ok(page) => {
                        if me.0.borrow().load_gen != gen {
                            return;
                        }
                        rev = rev.max(page.revision);
                        nodes.extend(page.nodes);
                        if nodes.len() >= MAX_LOADED_NODES {
                            nodes.truncate(MAX_LOADED_NODES);
                            truncated = true;
                            break;
                        }
                        if page.truncated {
                            if let Some(next) = page.next_cursor {
                                if cursor.as_deref() == Some(next.as_str()) {
                                    break;
                                }
                                cursor = Some(next);
                                continue;
                            }
                        }
                        truncated |= page.truncated;
                        break;
                    }
                    Err(e) => {
                        if me.0.borrow().load_gen != gen {
                            return;
                        }
                        {
                            let mut s = me.0.borrow_mut();
                            s.loading = false;
                            s.load_error = Some(crate::shell::api_message(&e));
                        }
                        me.render_status();
                        return;
                    }
                }
            }

            let loaded_ids: HashSet<String> = nodes.iter().map(|n| n.id.clone()).collect();
            let mut edges = Vec::new();
            let mut e_cursor: Option<String> = None;
            loop {
                let mut url = format!(
                    "/v1/graph/projects/{project}/edges?fields=skeleton&limit=5000{layer_q}{inactive_q}"
                );
                if let Some(c) = &e_cursor {
                    url.push_str("&cursor=");
                    url.push_str(c);
                }
                match fetch_json("GET", &url, None, None).await.and_then(|v| {
                    serde_json::from_value::<GraphEdgesPage>(v).map_err(|e| e.to_string())
                }) {
                    Ok(page) => {
                        if me.0.borrow().load_gen != gen {
                            return;
                        }
                        rev = rev.max(page.revision);
                        for e in page.edges {
                            if loaded_ids.contains(&e.from) && loaded_ids.contains(&e.to) {
                                edges.push(e);
                                if edges.len() >= MAX_LOADED_EDGES {
                                    truncated = true;
                                    break;
                                }
                            }
                        }
                        if edges.len() >= MAX_LOADED_EDGES {
                            break;
                        }
                        if page.truncated {
                            if let Some(next) = page.next_cursor {
                                if e_cursor.as_deref() == Some(next.as_str()) {
                                    break;
                                }
                                e_cursor = Some(next);
                                continue;
                            }
                        }
                        break;
                    }
                    Err(e) => {
                        if me.0.borrow().load_gen != gen {
                            return;
                        }
                        {
                            let mut s = me.0.borrow_mut();
                            s.loading = false;
                            s.load_error = Some(crate::shell::api_message(&e));
                        }
                        me.render_status();
                        return;
                    }
                }
            }

            {
                let mut s = me.0.borrow_mut();
                if s.load_gen != gen {
                    return;
                }
                s.loading = false;
                s.loaded_once = true;
                s.load_error = None;
                s.revision = rev;
                s.truncated_server = truncated;
                s.node_map = nodes.iter().map(|n| (n.id.clone(), n.clone())).collect();
                s.all_nodes = nodes;
                s.all_edges = edges;
            }
            me.apply_filters(false);
        });
    }

    fn poll_revision(&self) {
        let (is_active, proj, loaded_once, rev, loading, polling) = {
            let s = self.0.borrow();
            (
                s.active.get_untracked(),
                s.project.get_untracked(),
                s.loaded_once,
                s.revision,
                s.loading,
                s.polling,
            )
        };
        if !is_active || proj.is_empty() || !loaded_once || loading || polling || doc().hidden() {
            return;
        }
        self.0.borrow_mut().polling = true;
        let me = self.clone();
        spawn_local(async move {
            let url = format!("/v1/graph/projects/{proj}/query?since={rev}&limit=1");
            let res = fetch_json("GET", &url, None, None).await;
            let still_same = {
                let mut s = me.0.borrow_mut();
                s.polling = false;
                !s.loading && s.active.get_untracked() && s.project.get_untracked() == proj
            };
            if !still_same {
                return;
            }
            if let Ok(v) = res {
                if let Some(new_rev) = v["revision"].as_i64() {
                    let should_reload = {
                        let s = me.0.borrow();
                        !s.loading && new_rev > s.revision
                    };
                    if should_reload {
                        crate::shell_web::toast(
                            "info",
                            &format!("Graph updated to rev {new_rev} (agent activity)"),
                        );
                        me.load_graph(false);
                    }
                }
            }
        });
    }

    fn apply_filters(&self, reset_fit: bool) {
        let (warm_ticks, should_fit) = {
            let mut s = self.0.borrow_mut();
            let (vn, ve, counts, matches) = filter_graph(&s.all_nodes, &s.all_edges, &s.filters);
            s.visible_nodes = vn.clone();
            s.visible_edges = ve.clone();
            s.kind_counts = counts;
            s.search_matches = matches;
            s.layout.sync(&vn, &ve);
            if let Some(sel) = s.selected_id.clone() {
                if !s.node_map.contains_key(&sel) {
                    s.selected_id = None;
                    s.selected_detail = None;
                }
            }
            if reset_fit {
                s.needs_fit = true;
            }
            let ticks = if reduced_motion() {
                240
            } else if s.layout.len() > 250 {
                45
            } else {
                70
            };
            if s.layout.is_active() {
                s.layout.warm_start(ticks);
            }
            (ticks, s.needs_fit && !s.layout.is_empty())
        };
        let _ = warm_ticks;
        if should_fit {
            self.fit();
        }
        self.render_drawer_groups();
        self.render_status();
        self.render_inspector();
        self.request_frame();
    }

    fn select_node(&self, id: Option<String>, center: bool) {
        let (changed, proj, gen) = {
            let mut s = self.0.borrow_mut();
            let same = s.selected_id == id;
            s.selected_id = id.clone();
            s.body_expanded = false;
            if id.is_none() {
                s.selected_detail = None;
                s.detail_loading = false;
                s.detail_error = None;
                (false, String::new(), 0)
            } else {
                s.detail_gen += 1;
                s.detail_loading = !same || s.selected_detail.is_none();
                s.detail_error = None;
                if !same {
                    s.selected_detail = None;
                }
                (true, s.project.get_untracked(), s.detail_gen)
            }
        };
        if center {
            if let Some(ref nid) = id {
                self.center_on_node(nid);
            }
        }
        self.render_inspector();
        self.request_frame();
        if viewport_width() < 1200.0 && id.is_some() {
            if let Some(b) = doc().body() {
                let _ = b.class_list().add_1("show-insp");
                crate::shell_web::sync_panels(crate::shell::View::Graph);
            }
        }
        if !changed {
            if id.is_none() {
                self.render_inspector();
                self.request_frame();
            }
            return;
        }
        let Some(node_id) = id else { return };
        let me = self.clone();
        spawn_local(async move {
            let url = format!("/v1/graph/projects/{proj}/nodes/{node_id}?include_inactive=true");
            let res = fetch_json("GET", &url, None, None).await;
            let mut s = me.0.borrow_mut();
            if s.detail_gen != gen {
                return;
            }
            s.detail_loading = false;
            match res {
                Ok(v) => match GraphNodeDetail::parse(&v) {
                    Some(d) => {
                        s.selected_detail = Some(d);
                        s.detail_error = None;
                    }
                    None => s.detail_error = Some("Node details could not be parsed.".into()),
                },
                Err(e) => s.detail_error = Some(crate::shell::api_message(&e)),
            }
            drop(s);
            me.render_inspector();
        });
    }

    fn center_on_node(&self, id: &str) {
        let mut s = self.0.borrow_mut();
        let Some(idx) = s.layout.index_of(id) else {
            return;
        };
        let p = s.layout.pos[idx];
        let (w, h) = (
            f64::from(s.canvas.client_width()),
            f64::from(s.canvas.client_height()),
        );
        if w <= 0.0 || h <= 0.0 {
            return;
        }
        let z = s.camera.zoom().max(0.95);
        s.camera = Camera::new(Point::new(p.x - w / 2.0 / z, p.y - h / 2.0 / z), z);
    }

    fn view_size(&self) -> (f64, f64) {
        let s = self.0.borrow();
        (
            f64::from(s.canvas.client_width()),
            f64::from(s.canvas.client_height()),
        )
    }

    fn zoom_center(&self, factor: f64) {
        let (w, h) = self.view_size();
        self.0
            .borrow_mut()
            .camera
            .zoom_at(Point::new(w * 0.5, h * 0.5), factor);
        self.render_zoom();
        self.request_frame();
    }

    fn zoom_reset(&self) {
        let (w, h) = self.view_size();
        let mut s = self.0.borrow_mut();
        let factor = 1.0 / s.camera.zoom();
        s.camera.zoom_at(Point::new(w * 0.5, h * 0.5), factor);
        drop(s);
        self.render_zoom();
        self.request_frame();
    }

    fn fit(&self) {
        let (w, h) = self.view_size();
        let mut s = self.0.borrow_mut();
        let scale = s.filters.node_size_scale;
        match s.layout.bounds(scale) {
            Some(b) if w > 0.0 && h > 0.0 => {
                s.camera = fit_camera(&b, w, h, FIT_PAD);
                s.needs_fit = false;
            }
            _ if s.layout.is_empty() => {
                s.camera = Camera::default();
                s.needs_fit = false;
            }
            _ => {
                // Canvas is hidden (0x0): retain `needs_fit = true` until next visible frame.
            }
        }
        drop(s);
        self.render_zoom();
        self.request_frame();
    }

    fn rerun_layout(&self) {
        {
            let mut s = self.0.borrow_mut();
            s.layout.reheat(1.0);
            if reduced_motion() {
                s.layout.warm_start(240);
            }
        }
        self.request_frame();
    }

    fn request_frame(&self) {
        if std::mem::replace(&mut self.0.borrow_mut().frame_pending, true) {
            return;
        }
        let me = self.clone();
        let cb = Closure::once_into_js(move || {
            me.0.borrow_mut().frame_pending = false;
            me.tick_and_draw();
        });
        let _ = window().request_animation_frame(cb.unchecked_ref());
    }

    fn tick_and_draw(&self) {
        let keep_running = {
            let mut s = self.0.borrow_mut();
            if !s.active.get_untracked() {
                return;
            }
            let pinned = match s.drag {
                GraphDrag::Node { idx, .. } => Some(idx),
                _ => None,
            };
            let running = s.layout.step(pinned);
            if s.needs_fit && !s.layout.is_empty() {
                let (w, h) = (
                    f64::from(s.canvas.client_width()),
                    f64::from(s.canvas.client_height()),
                );
                if w > 0.0 && h > 0.0 {
                    if let Some(b) = s.layout.bounds(s.filters.node_size_scale) {
                        s.camera = fit_camera(&b, w, h, FIT_PAD);
                        s.needs_fit = false;
                    }
                }
            }
            running
        };
        self.draw();
        self.render_zoom();
        if keep_running {
            self.request_frame();
        }
    }

    fn draw(&self) {
        let s = self.0.borrow();
        let (w, h) = (
            f64::from(s.canvas.client_width()),
            f64::from(s.canvas.client_height()),
        );
        if w <= 0.0 || h <= 0.0 {
            return;
        }
        let dpr = window().device_pixel_ratio();
        let (pw, ph) = ((w * dpr) as u32, (h * dpr) as u32);
        if s.canvas.width() != pw || s.canvas.height() != ph {
            s.canvas.set_width(pw);
            s.canvas.set_height(ph);
        }
        let dark = dark_theme();
        let ctx = &s.ctx;
        let _ = ctx.set_transform(dpr, 0.0, 0.0, dpr, 0.0, 0.0);
        ctx.clear_rect(0.0, 0.0, w, h);
        ctx.set_fill_style_str(if dark { "#0b1220" } else { "#f8fafc" });
        ctx.fill_rect(0.0, 0.0, w, h);

        let cam = s.camera;
        let zoom = cam.zoom();
        let scale = s.filters.node_size_scale;
        let focus_id = s.hovered_id.as_deref().or(s.selected_id.as_deref());
        let focus_idx = focus_id.and_then(|id| s.layout.index_of(id));
        let focus_neighbors = focus_idx
            .map(|i| s.layout.neighborhood(i))
            .unwrap_or_default();

        // 1. Edges (thin 1px lines, optional arrows, 1-hop highlight).
        let base_edge = if dark { "#475569" } else { "#cbd5e1" };
        let active_edge = if dark { "#60a5fa" } else { "#2563eb" };
        for (ei, &(a, b)) in s.layout.edges.iter().enumerate() {
            let incident = focus_idx.is_some_and(|fi| a == fi || b == fi);
            let alpha = match focus_idx {
                Some(_) if incident => 0.88,
                Some(_) => 0.06,
                None => 0.45,
            };
            let pa = cam.world_to_screen(s.layout.pos[a]);
            let pb = cam.world_to_screen(s.layout.pos[b]);
            if (pa.x < -80.0 && pb.x < -80.0)
                || (pa.x > w + 80.0 && pb.x > w + 80.0)
                || (pa.y < -80.0 && pb.y < -80.0)
                || (pa.y > h + 80.0 && pb.y > h + 80.0)
            {
                continue;
            }
            ctx.save();
            ctx.set_global_alpha(alpha);
            ctx.set_stroke_style_str(if incident { active_edge } else { base_edge });
            ctx.set_line_width(if incident { 1.6 } else { 1.0 });
            if let Some(edge) = s.visible_edges.get(ei) {
                if matches!(edge.edge_type.as_str(), "contradicts" | "supersedes") {
                    let _ = ctx.set_line_dash(&js_sys::Array::of2(&4.0.into(), &3.0.into()));
                }
            }
            ctx.begin_path();
            ctx.move_to(pa.x, pa.y);
            ctx.line_to(pb.x, pb.y);
            ctx.stroke();

            if s.filters.show_arrows {
                let dx = pb.x - pa.x;
                let dy = pb.y - pa.y;
                let len = dx.hypot(dy);
                let target_r = node_radius(s.layout.degrees[b], scale) * zoom;
                if len > target_r + 8.0 {
                    let ux = dx / len;
                    let uy = dy / len;
                    let tip_x = pb.x - ux * (target_r + 2.0);
                    let tip_y = pb.y - uy * (target_r + 2.0);
                    let arrow_len = if incident { 7.5 } else { 5.5 };
                    let arrow_w = if incident { 3.2 } else { 2.4 };
                    ctx.set_fill_style_str(if incident { active_edge } else { base_edge });
                    ctx.begin_path();
                    ctx.move_to(tip_x, tip_y);
                    ctx.line_to(
                        tip_x - ux * arrow_len + uy * arrow_w,
                        tip_y - uy * arrow_len - ux * arrow_w,
                    );
                    ctx.line_to(
                        tip_x - ux * arrow_len - uy * arrow_w,
                        tip_y - uy * arrow_len + ux * arrow_w,
                    );
                    ctx.close_path();
                    ctx.fill();
                }
            }
            ctx.restore();
        }

        // 2. Nodes (degree-sized circles coloured by kind group).
        let ring_bg = if dark { "#0b1220" } else { "#ffffff" };
        let sel_ring = if dark { "#93c5fd" } else { "#1d4ed8" };
        let match_ring = if dark { "#fbbf24" } else { "#d97706" };
        for i in 0..s.layout.len() {
            let p = cam.world_to_screen(s.layout.pos[i]);
            let r = (node_radius(s.layout.degrees[i], scale) * zoom).max(2.5);
            if p.x + r < -20.0 || p.x - r > w + 20.0 || p.y + r < -20.0 || p.y - r > h + 20.0 {
                continue;
            }
            let is_focused = focus_idx == Some(i);
            let is_near = focus_neighbors.contains(&i);
            let is_match = s.search_matches.contains(&s.layout.ids[i]);
            let alpha = match focus_idx {
                Some(_) if is_focused || is_near => 1.0,
                Some(_) => 0.18,
                None => 0.96,
            };
            ctx.save();
            ctx.set_global_alpha(alpha);
            ctx.begin_path();
            let _ = ctx.arc(p.x, p.y, r, 0.0, std::f64::consts::TAU);
            ctx.set_fill_style_str(s.layout.groups[i].color(dark));
            ctx.fill();
            ctx.set_line_width(if is_focused { 2.5 } else { 1.2 });
            ctx.set_stroke_style_str(if is_focused {
                sel_ring
            } else if is_match {
                match_ring
            } else {
                ring_bg
            });
            ctx.stroke();
            if is_focused {
                ctx.begin_path();
                let _ = ctx.arc(p.x, p.y, r + 4.0, 0.0, std::f64::consts::TAU);
                ctx.set_global_alpha(0.28);
                ctx.set_line_width(2.0);
                ctx.set_stroke_style_str(sel_ring);
                ctx.stroke();
            } else if let Some(node) = s.visible_nodes.get(i) {
                if is_superseded_node(node) || is_archived_node(node) {
                    ctx.begin_path();
                    let _ = ctx.set_line_dash(&js_sys::Array::of2(&3.0.into(), &3.0.into()));
                    let _ = ctx.arc(p.x, p.y, r + 3.0, 0.0, std::f64::consts::TAU);
                    ctx.set_global_alpha(alpha * 0.75);
                    ctx.set_line_width(1.2);
                    ctx.set_stroke_style_str(if dark { "#94a3b8" } else { "#64748b" });
                    ctx.stroke();
                }
            }
            ctx.restore();
        }

        // 3. Labels (zoom & threshold gated, collision-avoided in priority order).
        let mut order: Vec<usize> = (0..s.layout.len())
            .filter(|&i| {
                let is_match = s.search_matches.contains(&s.layout.ids[i]);
                s.layout.should_show_label(
                    i,
                    zoom,
                    s.filters.label_threshold,
                    focus_idx,
                    &focus_neighbors,
                    is_match,
                )
            })
            .collect();
        order.sort_by_key(|&i| {
            let tier = if focus_idx == Some(i) {
                0usize
            } else if s.search_matches.contains(&s.layout.ids[i]) {
                1
            } else if focus_neighbors.contains(&i) {
                2
            } else {
                3
            };
            (tier, std::cmp::Reverse(s.layout.degrees[i]))
        });

        let text_color = if dark { "#e5e7eb" } else { "#0f172a" };
        let halo_color = if dark {
            "rgba(11, 18, 32, 0.85)"
        } else {
            "rgba(248, 250, 252, 0.88)"
        };
        let mut placed: Vec<(f64, f64, f64, f64)> = Vec::new();
        ctx.set_text_align("center");
        ctx.set_text_baseline("top");

        for i in order {
            let p = cam.world_to_screen(s.layout.pos[i]);
            let r = (node_radius(s.layout.degrees[i], scale) * zoom).max(2.5);
            if p.x < -80.0 || p.x > w + 80.0 || p.y < -40.0 || p.y > h + 40.0 {
                continue;
            }
            let title = s.visible_nodes[i].display_title();
            let short = truncate_label(title, 26);
            let is_focused = focus_idx == Some(i);
            let font = if is_focused {
                "600 12px system-ui, sans-serif"
            } else {
                "500 11px system-ui, sans-serif"
            };
            ctx.set_font(font);
            let tw = short.chars().count() as f64 * 6.4;
            let lx = p.x - tw * 0.5 - 4.0;
            let ly = p.y + r + 4.0;
            let lw = tw + 8.0;
            let lh = 16.0;
            if !is_focused
                && placed.iter().any(|&(ox, oy, ow, oh)| {
                    lx < ox + ow && lx + lw > ox && ly < oy + oh && ly + lh > oy
                })
            {
                continue;
            }
            placed.push((lx, ly, lw, lh));
            ctx.save();
            ctx.set_fill_style_str(halo_color);
            ctx.fill_rect(lx, ly - 1.0, lw, lh);
            ctx.set_fill_style_str(text_color);
            let _ = ctx.fill_text(&short, p.x, ly + 1.0);
            ctx.restore();
        }
    }

    fn render_zoom(&self) {
        let s = self.0.borrow();
        if let Some(el) = query_el(&s.host, ".graph-zoom .pct") {
            el.set_text_content(Some(&format!("{}%", (s.camera.zoom() * 100.0).round())));
        }
    }

    fn render_status(&self) {
        let s = self.0.borrow();
        if let Some(chip) = query_el(&s.host, ".graph-rev-chip") {
            let cap_note = if s.truncated_server {
                format!(" (capped at {MAX_LOADED_NODES})")
            } else {
                String::new()
            };
            chip.set_text_content(Some(&format!(
                "rev {} · {} nodes · {} edges{cap_note}",
                s.revision,
                s.visible_nodes.len(),
                s.visible_edges.len()
            )));
        }
        if let Some(empty) = query_el(&s.host, ".graph-empty") {
            let html = if s.loading && s.all_nodes.is_empty() {
                format!(
                    "<div class=\"empty-card\"><div class=\"empty-icon\" aria-hidden=\"true\">{}</div>\
                     <div class=\"empty-title\">Loading graph…</div>\
                     <p>Fetching project knowledge nodes and edges.</p></div>",
                    Icon::Graph.svg(22)
                )
            } else if let Some(err) = &s.load_error {
                format!(
                    "<div class=\"empty-card\"><div class=\"empty-icon\" aria-hidden=\"true\">{}</div>\
                     <div class=\"empty-title\">Could not load graph</div>\
                     <p>{}</p>\
                     <div class=\"empty-actions\"><button type=\"button\" class=\"primary\" data-gact=\"retry\">Try again</button></div></div>",
                    Icon::AlertTriangle.svg(22),
                    esc(err)
                )
            } else if s.all_nodes.is_empty() && !s.loading {
                format!(
                    "<div class=\"empty-card\"><div class=\"empty-icon\" aria-hidden=\"true\">{}</div>\
                     <div class=\"empty-title\">No graph nodes yet</div>\
                     <p>Agents contribute decisions, tasks, specs, and status notes to this graph over MCP.</p></div>",
                    Icon::Graph.svg(22)
                )
            } else if s.visible_nodes.is_empty() && !s.loading {
                format!(
                    "<div class=\"empty-card\"><div class=\"empty-icon\" aria-hidden=\"true\">{}</div>\
                     <div class=\"empty-title\">No nodes match these filters</div>\
                     <p>Adjust search, status, or kind toggles in Graph settings.</p>\
                     <div class=\"empty-actions\"><button type=\"button\" class=\"primary\" data-gact=\"reset-filters\">Reset filters</button></div></div>",
                    Icon::Search.svg(22)
                )
            } else {
                String::new()
            };
            let _ = empty
                .class_list()
                .toggle_with_force("hidden", html.is_empty());
            empty.set_inner_html(&html);
        }
    }

    fn render_drawer_groups(&self) {
        let s = self.0.borrow();
        let dark = dark_theme();
        if let Some(kinds_el) = query_el(&s.host, ".gd-kinds") {
            let html: String = KindGroup::ALL
                .iter()
                .map(|&g| {
                    let on = s.filters.kinds[g.index()];
                    format!(
                        "<button type=\"button\" class=\"gd-kind{}\" data-gact=\"toggle-kind\" data-kind=\"{}\" aria-pressed=\"{on}\">\
                         <span class=\"g-dot\" style=\"background:{}\"></span><span>{}</span></button>",
                        if on { " on" } else { "" },
                        g.index(),
                        g.color(dark),
                        g.label()
                    )
                })
                .collect();
            kinds_el.set_inner_html(&html);
        }
        if let Some(groups_el) = query_el(&s.host, ".gd-groups") {
            let html: String = KindGroup::ALL
                .iter()
                .map(|&g| {
                    let on = s.filters.kinds[g.index()];
                    let count = s.kind_counts[g.index()];
                    format!(
                        "<button type=\"button\" class=\"gd-group{}\" data-gact=\"toggle-kind\" data-kind=\"{}\" aria-pressed=\"{on}\">\
                         <span class=\"g-dot\" style=\"background:{}\"></span><span class=\"g-name\">{}</span>\
                         <span class=\"g-cnt\">{count}</span></button>",
                        if on { "" } else { " off" },
                        g.index(),
                        g.color(dark),
                        g.label()
                    )
                })
                .collect();
            groups_el.set_inner_html(&html);
        }
    }

    fn sync_drawer_controls(&self) {
        let s = self.0.borrow();
        if let Some(drawer) = query_el(&s.host, ".graph-drawer") {
            let _ = drawer
                .class_list()
                .toggle_with_force("hidden", !s.drawer_open);
            let _ = drawer
                .class_list()
                .toggle_with_force("collapsed", s.drawer_collapsed);
        }
        if let Some(btn) = query_el(&s.host, ".graph-drawer-btn") {
            let _ = btn.class_list().toggle_with_force("hidden", s.drawer_open);
        }
        if let Some(chev) = query_el(&s.host, "[data-gact=\"drawer-collapse\"]") {
            let _ = chev.set_attribute(
                "aria-expanded",
                if s.drawer_collapsed { "false" } else { "true" },
            );
            chev.set_inner_html(&if s.drawer_collapsed {
                Icon::ChevronDown.svg(15)
            } else {
                Icon::ChevronUp.svg(15)
            });
        }
        for (sel, checked) in [
            (
                "[data-gflag=\"hide_superseded\"]",
                s.filters.hide_superseded,
            ),
            ("[data-gflag=\"hide_archived\"]", s.filters.hide_archived),
            ("[data-gflag=\"include_code\"]", s.filters.include_code),
            ("[data-gflag=\"show_arrows\"]", s.filters.show_arrows),
        ] {
            if let Some(btn) = query_el(&s.host, sel) {
                let _ = btn.set_attribute("aria-checked", if checked { "true" } else { "false" });
            }
        }
        if let Some(search) =
            query_el(&s.host, "#graph-search").and_then(|e| e.dyn_into::<HtmlInputElement>().ok())
        {
            if search.value() != s.filters.search {
                search.set_value(&s.filters.search);
            }
        }
        if let Some(sel) = query_el(&s.host, "#graph-status-filter")
            .and_then(|e| e.dyn_into::<HtmlSelectElement>().ok())
        {
            sel.set_value(s.filters.status_bucket.as_str());
        }
        if let Some(lbl) = query_el(&s.host, ".gd-thresh-val") {
            lbl.set_text_content(Some(&format!(
                "{}%",
                (s.filters.label_threshold * 100.0).round()
            )));
        }
        if let Some(lbl) = query_el(&s.host, ".gd-size-val") {
            let v = s.filters.node_size_scale;
            lbl.set_text_content(Some(&if (v - 1.0).abs() < 0.05 {
                "by degree".to_owned()
            } else {
                format!("{v:.1}×")
            }));
        }
        for (sec_sel, open) in [
            (".gd-sec-filters", s.sec_filters_open),
            (".gd-sec-groups", s.sec_groups_open),
            (".gd-sec-display", s.sec_display_open),
        ] {
            if let Some(sec) = query_el(&s.host, sec_sel) {
                let _ = sec.class_list().toggle_with_force("closed", !open);
            }
            if let Some(btn) = query_el(&s.host, &format!("{sec_sel} .gd-sec-head")) {
                let _ = btn.set_attribute("aria-expanded", if open { "true" } else { "false" });
            }
        }
    }

    fn render_inspector(&self) {
        let s = self.0.borrow();
        let Some(insp) = query_el(&s.host, ".graph-inspector") else {
            return;
        };
        let Some(id) = s.selected_id.as_deref() else {
            insp.set_inner_html(&format!(
                "<div class=\"gi-empty\">\
                 <div class=\"empty-icon\" aria-hidden=\"true\">{}</div>\
                 <div class=\"gi-empty-title\">Select a node</div>\
                 <p>Click any node on the graph to inspect its body, provenance, linked docs, and 1-hop neighbors.</p>\
                 <p class=\"gi-foot\">Read-only · Structurally checked, not verified.</p></div>",
                Icon::Graph.svg(22)
            ));
            return;
        };

        let dark = dark_theme();
        let skel = s.node_map.get(id);
        let detail = s.selected_detail.as_ref().filter(|d| d.id == id);
        let group = detail
            .map(GraphNodeDetail::kind_group)
            .or_else(|| skel.map(GraphSkeletonNode::kind_group))
            .unwrap_or(KindGroup::Spec);
        let (bg, fg) = group.badge_colors(dark);
        let raw_title = detail
            .map(|d| d.title.as_str())
            .or_else(|| skel.map(GraphSkeletonNode::display_title))
            .unwrap_or("");
        let title = if raw_title.trim().is_empty() {
            id
        } else {
            raw_title
        };
        let node_type = detail
            .map(|d| d.node_type.as_str())
            .or_else(|| skel.map(|n| n.node_type.as_str()))
            .unwrap_or("node");
        let status = detail
            .and_then(|d| d.status.as_deref())
            .or_else(|| skel.and_then(|n| n.status.as_deref()))
            .unwrap_or("active");
        let rev = detail
            .map(|d| d.revision)
            .or_else(|| skel.map(|n| n.revision))
            .unwrap_or(1);
        let layer = detail
            .map(|d| d.layer.as_str())
            .or_else(|| skel.map(|n| n.layer.as_str()))
            .unwrap_or("");
        let derivation = detail
            .map(|d| d.derivation.as_str())
            .or_else(|| skel.map(|n| n.derivation.as_str()))
            .unwrap_or("");

        let body_html = if s.detail_loading && detail.is_none() {
            "<p class=\"muted\">Loading details…</p>".to_owned()
        } else if let Some(err) = &s.detail_error {
            format!("<p class=\"gi-err\">{}</p>", esc(err))
        } else if let Some(d) = detail {
            let text = d.body.trim();
            if text.is_empty() {
                "<p class=\"muted\">No body recorded.</p>".to_owned()
            } else {
                let char_count = text.chars().count();
                if char_count > 240 && !s.body_expanded {
                    let preview: String = text.chars().take(240).collect();
                    format!(
                        "<p class=\"gi-body\">{preview}…</p>\
                         <button type=\"button\" class=\"gi-link-btn\" data-gact=\"toggle-body\">Show more</button>",
                        preview = esc(&preview)
                    )
                } else if char_count > 240 {
                    format!(
                        "<p class=\"gi-body\">{}</p>\
                         <button type=\"button\" class=\"gi-link-btn\" data-gact=\"toggle-body\">Show less</button>",
                        esc(text)
                    )
                } else {
                    format!("<p class=\"gi-body\">{}</p>", esc(text))
                }
            }
        } else {
            String::new()
        };

        let mut linked_html = String::new();
        let mut supersede_html = String::new();
        let mut neighbors_html = String::new();
        let mut neighbor_count = 0usize;
        let mut primary_doc: Option<String> = None;

        if let Some(d) = detail {
            primary_doc = d.primary_workspace_doc().map(str::to_owned);
            for p in &d.provenance {
                match p {
                    ProvenanceItem::Repo {
                        path,
                        commit,
                        start_line,
                        end_line,
                        ..
                    } => {
                        let sha = short_sha(commit);
                        let loc = if *start_line > 0 {
                            if *end_line > *start_line {
                                format!("{path}:L{start_line}-{end_line}")
                            } else {
                                format!("{path}:L{start_line}")
                            }
                        } else {
                            path.clone()
                        };
                        if let Some(ws_path) = p.workspace_doc_path() {
                            linked_html.push_str(&format!(
                                "<button type=\"button\" class=\"gi-prov-link\" data-gact=\"open-ws\" data-path=\"{}\">\
                                 <span class=\"ic\" aria-hidden=\"true\">{}</span><span class=\"gi-prov-text\">{}</span>\
                                 <code class=\"gi-sha\">{}</code></button>",
                                esc(ws_path),
                                Icon::Documents.svg(14),
                                esc(&loc),
                                esc(sha),
                            ));
                        } else {
                            linked_html.push_str(&format!(
                                "<div class=\"gi-prov-row\"><span class=\"ic\" aria-hidden=\"true\">{}</span>\
                                 <span class=\"gi-prov-text\">{}</span><code class=\"gi-sha\">{}</code></div>",
                                Icon::Code.svg(14),
                                esc(&loc),
                                esc(sha),
                            ));
                        }
                    }
                    ProvenanceItem::Url { url } if is_safe_http_url(url) => {
                        linked_html.push_str(&format!(
                            "<a class=\"gi-prov-link\" href=\"{}\" target=\"_blank\" rel=\"noopener noreferrer\">\
                             <span class=\"ic\" aria-hidden=\"true\">{}</span><span class=\"gi-prov-text\">{}</span></a>",
                            esc(url),
                            Icon::ExternalLink.svg(14),
                            esc(&url_label(url)),
                        ));
                    }
                    ProvenanceItem::Url { .. } => {}
                    ProvenanceItem::Node { node_ref } | ProvenanceItem::Excerpt { node_ref } => {
                        let lbl = s
                            .node_map
                            .get(node_ref)
                            .map(|n| n.display_title().to_owned())
                            .unwrap_or_else(|| node_ref.chars().take(8).collect());
                        linked_html.push_str(&format!(
                            "<button type=\"button\" class=\"gi-prov-link\" data-gact=\"jump-node\" data-id=\"{}\">\
                             <span class=\"ic\" aria-hidden=\"true\">{}</span><span class=\"gi-prov-text\">{}</span></button>",
                            esc(node_ref),
                            Icon::Link.svg(14),
                            esc(&lbl),
                        ));
                    }
                    ProvenanceItem::Contribution { id: cid } => {
                        linked_html.push_str(&format!(
                            "<div class=\"gi-prov-row\"><span class=\"ic\" aria-hidden=\"true\">{}</span>\
                             <span class=\"gi-prov-text\">contribution {}</span></div>",
                            Icon::Info.svg(14),
                            esc(cid),
                        ));
                    }
                    ProvenanceItem::BoardElement {
                        board_id,
                        element_id,
                        ..
                    } => {
                        let b: String = board_id.chars().take(8).collect();
                        let e: String = element_id.chars().take(8).collect();
                        linked_html.push_str(&format!(
                            "<div class=\"gi-prov-row\"><span class=\"ic\" aria-hidden=\"true\">{}</span>\
                             <span class=\"gi-prov-text\">board {} · {}</span></div>",
                            Icon::Canvas.svg(14),
                            esc(&b),
                            esc(&e),
                        ));
                    }
                }
            }

            let (sup, sup_by) = d.supersede_links();
            if !sup.is_empty() || !sup_by.is_empty() || d.merged_into.is_some() {
                let mut rows = String::new();
                for target in sup {
                    let lbl = s
                        .node_map
                        .get(target)
                        .map(|n| n.display_title().to_owned())
                        .unwrap_or_else(|| target.chars().take(8).collect());
                    rows.push_str(&format!(
                        "<button type=\"button\" class=\"gi-nb-row\" data-gact=\"jump-node\" data-id=\"{}\">\
                         <span class=\"gi-rel\">supersedes</span><span class=\"gi-nb-title\">{}</span></button>",
                        esc(target),
                        esc(&lbl)
                    ));
                }
                for src in sup_by {
                    let lbl = s
                        .node_map
                        .get(src)
                        .map(|n| n.display_title().to_owned())
                        .unwrap_or_else(|| src.chars().take(8).collect());
                    rows.push_str(&format!(
                        "<button type=\"button\" class=\"gi-nb-row\" data-gact=\"jump-node\" data-id=\"{}\">\
                         <span class=\"gi-rel\">superseded by</span><span class=\"gi-nb-title\">{}</span></button>",
                        esc(src),
                        esc(&lbl)
                    ));
                }
                if let Some(m) = &d.merged_into {
                    let lbl = s
                        .node_map
                        .get(m)
                        .map(|n| n.display_title().to_owned())
                        .unwrap_or_else(|| m.chars().take(8).collect());
                    rows.push_str(&format!(
                        "<button type=\"button\" class=\"gi-nb-row\" data-gact=\"jump-node\" data-id=\"{}\">\
                         <span class=\"gi-rel\">merged into</span><span class=\"gi-nb-title\">{}</span></button>",
                        esc(m),
                        esc(&lbl)
                    ));
                }
                supersede_html =
                    format!("<div class=\"gi-sec\"><h4>SUPERSEDE HISTORY</h4>{rows}</div>");
            }

            let mut seen_nb = HashSet::new();
            for e in &d.edges {
                let (other_id, dir) = if e.from == d.id {
                    (&e.to, "out")
                } else {
                    (&e.from, "in")
                };
                if other_id == &d.id
                    || !seen_nb.insert((other_id.as_str(), e.edge_type.as_str(), dir))
                {
                    continue;
                }
                neighbor_count += 1;
                let nb_node = s.node_map.get(other_id);
                let nb_title = nb_node
                    .map(GraphSkeletonNode::display_title)
                    .unwrap_or(other_id.as_str());
                let nb_group = nb_node
                    .map(GraphSkeletonNode::kind_group)
                    .unwrap_or(KindGroup::Spec);
                neighbors_html.push_str(&format!(
                    "<button type=\"button\" class=\"gi-nb-row\" data-gact=\"jump-node\" data-id=\"{}\">\
                     <span class=\"g-dot\" style=\"background:{}\"></span>\
                     <span class=\"gi-nb-title\">{}</span>\
                     <span class=\"gi-nb-kind\">{}</span></button>",
                    esc(other_id),
                    nb_group.color(dark),
                    esc(nb_title),
                    esc(&format!("{} · {}", e.edge_type.replace('_', " "), nb_group.label()))
                ));
            }
        }

        if linked_html.is_empty() {
            linked_html =
                "<div class=\"muted\">No external links or file provenance.</div>".to_owned();
        }
        if neighbors_html.is_empty() && !s.detail_loading {
            neighbors_html = "<div class=\"muted\">No connected neighbors.</div>".to_owned();
        }

        let open_doc_btn = primary_doc
            .as_deref()
            .map(|p| {
                format!(
                    "<button type=\"button\" class=\"gi-primary\" data-gact=\"open-ws\" data-path=\"{}\">Open linked doc {}</button>",
                    esc(p),
                    Icon::ExternalLink.svg(14)
                )
            })
            .unwrap_or_default();

        let type_chip = if node_type != group.label() {
            format!("<span class=\"gi-type-chip\">{}</span>", esc(node_type))
        } else {
            String::new()
        };

        insp.set_inner_html(&format!(
            "<div class=\"gi-head\">\
             <div class=\"gi-badges\"><span class=\"gi-kind-pill\" style=\"background:{bg};color:{fg}\">{}</span>\
             {type_chip}</div>\
             <button type=\"button\" class=\"icon-btn\" data-gact=\"close-insp\" title=\"Close inspector\" aria-label=\"Close inspector\">{}</button></div>\
             <div class=\"gi-title\">{}</div>\
             <div class=\"gi-meta\"><span>{}</span><span>·</span><span>rev {rev}</span><span>·</span><span>{}</span><span>·</span><span>{}</span></div>\
             <div class=\"gi-sec\"><h4>BODY</h4>{body_html}</div>\
             <div class=\"gi-sec\"><h4>LINKED &amp; EVIDENCE</h4>{linked_html}</div>\
             {supersede_html}\
             <div class=\"gi-sec\"><h4>NEIGHBORS ({neighbor_count})</h4><div class=\"gi-nbs\">{neighbors_html}</div></div>\
             <div class=\"gi-actions\">{open_doc_btn}\
             <button type=\"button\" class=\"gi-secondary\" data-gact=\"copy-id\" data-id=\"{}\">{}<span>Copy id</span></button>\
             <button type=\"button\" class=\"gi-secondary\" data-gact=\"focus-node\" data-id=\"{}\">{}<span>Focus node</span></button></div>\
             <div class=\"gi-foot\">Read-only: agents write via MCP · Structurally checked, not verified.</div>",
            group.label(),
            Icon::Close.svg(15),
            esc(title),
            esc(status),
            esc(derivation),
            esc(layer),
            esc(id),
            Icon::Copy.svg(14),
            esc(id),
            Icon::Focus.svg(14),
        ));
    }

    fn listen(&self) {
        let (host, canvas) = {
            let s = self.0.borrow();
            (s.host.clone(), s.canvas.clone())
        };
        let target: &web_sys::EventTarget = canvas.as_ref();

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
        let leave = Closure::<dyn FnMut(PointerEvent)>::new(move |_| {
            let mut s = me.0.borrow_mut();
            if s.hovered_id.take().is_some() {
                drop(s);
                me.request_frame();
            }
        });

        let _ =
            target.add_event_listener_with_callback("pointerdown", down.as_ref().unchecked_ref());
        let _ = target.add_event_listener_with_callback("pointermove", mv.as_ref().unchecked_ref());
        let _ = target.add_event_listener_with_callback("pointerup", up.as_ref().unchecked_ref());
        let _ = target
            .add_event_listener_with_callback("pointercancel", cancel.as_ref().unchecked_ref());
        let _ =
            target.add_event_listener_with_callback("pointerleave", leave.as_ref().unchecked_ref());
        let opts = AddEventListenerOptions::new();
        opts.set_passive(false);
        let _ = target.add_event_listener_with_callback_and_add_event_listener_options(
            "wheel",
            wheel.as_ref().unchecked_ref(),
            &opts,
        );
        for c in [down, mv, up, cancel, leave] {
            c.forget();
        }
        wheel.forget();

        let me = self.clone();
        let click =
            Closure::<dyn FnMut(web_sys::MouseEvent)>::new(move |ev: web_sys::MouseEvent| {
                me.on_host_click(&ev);
            });
        let _ = host.add_event_listener_with_callback("click", click.as_ref().unchecked_ref());
        click.forget();

        let me = self.clone();
        let input = Closure::<dyn FnMut(web_sys::Event)>::new(move |ev: web_sys::Event| {
            me.on_host_input(&ev);
        });
        let _ = host.add_event_listener_with_callback("input", input.as_ref().unchecked_ref());
        input.forget();

        let me = self.clone();
        let change = Closure::<dyn FnMut(web_sys::Event)>::new(move |ev: web_sys::Event| {
            me.on_host_input(&ev);
        });
        let _ = host.add_event_listener_with_callback("change", change.as_ref().unchecked_ref());
        change.forget();

        let me = self.clone();
        let resize = Closure::<dyn FnMut()>::new(move || me.request_frame());
        let _ =
            window().add_event_listener_with_callback("resize", resize.as_ref().unchecked_ref());
        resize.forget();

        let me = self.clone();
        let key = Closure::<dyn FnMut(KeyboardEvent)>::new(move |ev: KeyboardEvent| me.on_key(&ev));
        let _ = window().add_event_listener_with_callback("keydown", key.as_ref().unchecked_ref());
        key.forget();
    }

    fn pointer_down(&self, ev: &PointerEvent) {
        crate::shell_web::close_sheets();
        if ev.button() != 0 && ev.button() != 1 {
            return;
        }
        if ev.button() == 1 {
            ev.prevent_default();
        }
        let p = offset(ev);
        let mut s = self.0.borrow_mut();
        let _ = s.canvas.set_pointer_capture(ev.pointer_id());
        s.pointers.insert(ev.pointer_id(), p);
        if s.pointers.len() == 2 {
            let ps: Vec<Point> = s.pointers.values().copied().collect();
            s.drag = GraphDrag::Pinch {
                dist: dist(ps[0], ps[1]),
                mid: mid(ps[0], ps[1]),
            };
            return;
        }
        if s.pointers.len() > 2 {
            return;
        }
        if ev.button() == 1 {
            s.drag = GraphDrag::Pan {
                start: p,
                last: p,
                primary: false,
            };
            return;
        }
        let world = s.camera.screen_to_world(p);
        let hit = s
            .layout
            .hit_test(world, s.camera.zoom(), s.filters.node_size_scale);
        s.drag = match hit {
            Some(idx) => GraphDrag::Node {
                idx,
                start: p,
                moved: false,
            },
            None => GraphDrag::Pan {
                start: p,
                last: p,
                primary: true,
            },
        };
    }

    fn pointer_move(&self, ev: &PointerEvent) {
        let p = offset(ev);
        let mut guard = self.0.borrow_mut();
        let s = &mut *guard;
        if let Some(entry) = s.pointers.get_mut(&ev.pointer_id()) {
            *entry = p;
            let cam = s.camera;
            match &mut s.drag {
                GraphDrag::None => {}
                GraphDrag::Pan { last, .. } => {
                    let (dx, dy) = (p.x - last.x, p.y - last.y);
                    *last = p;
                    s.camera.pan_by(dx, dy);
                }
                GraphDrag::Node { idx, start, moved } => {
                    if !*moved && dist(*start, p) < 4.0 {
                        return;
                    }
                    *moved = true;
                    let i = *idx;
                    let w = cam.screen_to_world(p);
                    s.layout.set_position(i, w);
                    s.layout.reheat(0.18);
                }
                GraphDrag::Pinch { dist: d0, mid: m0 } => {
                    let ps: Vec<Point> = s.pointers.values().copied().collect();
                    if ps.len() == 2 {
                        let (d, m) = (dist(ps[0], ps[1]), mid(ps[0], ps[1]));
                        let factor = if *d0 > 0.0 { d / *d0 } else { 1.0 };
                        let (dx, dy) = (m.x - m0.x, m.y - m0.y);
                        (*d0, *m0) = (d, m);
                        s.camera.pan_by(dx, dy);
                        s.camera.zoom_at(m, factor);
                    }
                }
            }
            drop(guard);
            self.request_frame();
            return;
        }

        // Hover hit-test when no button is pressed.
        let world = s.camera.screen_to_world(p);
        let hit_id = s
            .layout
            .hit_test(world, s.camera.zoom(), s.filters.node_size_scale)
            .and_then(|i| s.layout.ids.get(i).cloned());
        if hit_id != s.hovered_id {
            let _ = web_sys::HtmlElement::style(&s.canvas)
                .set_property("cursor", if hit_id.is_some() { "pointer" } else { "grab" });
            s.hovered_id = hit_id;
            drop(guard);
            self.request_frame();
        }
    }

    fn pointer_up(&self, ev: &PointerEvent) {
        let p = offset(ev);
        let (drag, click_id) = {
            let mut s = self.0.borrow_mut();
            if s.pointers.remove(&ev.pointer_id()).is_none() {
                return;
            }
            let drag = std::mem::replace(&mut s.drag, GraphDrag::None);
            let click_id = match drag {
                GraphDrag::Node {
                    idx, moved: false, ..
                } => s.layout.ids.get(idx).cloned(),
                GraphDrag::Pan { .. } => {
                    let world = s.camera.screen_to_world(p);
                    s.layout
                        .hit_test(world, s.camera.zoom(), s.filters.node_size_scale)
                        .and_then(|i| s.layout.ids.get(i).cloned())
                }
                _ => None,
            };
            (drag, click_id)
        };
        match drag {
            GraphDrag::Node { moved: false, .. } => {
                if let Some(id) = click_id {
                    self.select_node(Some(id), false);
                }
            }
            GraphDrag::Pan {
                start,
                primary: true,
                ..
            } if click_id.is_none()
                && dist(start, p) < 5.0
                && self.0.borrow().selected_id.is_some() =>
            {
                self.select_node(None, false);
            }
            _ => {}
        }
        self.request_frame();
    }

    fn pointer_cancel(&self, ev: &PointerEvent) {
        let mut s = self.0.borrow_mut();
        s.pointers.remove(&ev.pointer_id());
        s.drag = GraphDrag::None;
    }

    fn wheel(&self, ev: &WheelEvent) {
        ev.prevent_default();
        let dy = if ev.delta_mode() == 1 {
            ev.delta_y() * 16.0
        } else {
            ev.delta_y()
        };
        let p = offset(ev);
        self.0.borrow_mut().camera.zoom_at(p, (-dy * 0.0015).exp());
        self.render_zoom();
        self.request_frame();
    }

    fn on_key(&self, ev: &KeyboardEvent) {
        if !self.0.borrow().active.get_untracked() || ev.ctrl_key() || ev.meta_key() || ev.alt_key()
        {
            return;
        }
        if ev.key() == "Escape" {
            if crate::shell_web::close_sheets() {
                return;
            }
            if self.0.borrow().selected_id.is_some() {
                self.select_node(None, false);
                self.render_inspector();
                self.request_frame();
            }
            return;
        }
        if typing_in_input(ev) {
            return;
        }
        if ev.shift_key() && ev.code() == "Digit1" {
            ev.prevent_default();
            self.fit();
        } else if ev.key() == "/" {
            ev.prevent_default();
            {
                let mut s = self.0.borrow_mut();
                s.drawer_open = true;
                s.drawer_collapsed = false;
                s.sec_filters_open = true;
            }
            self.sync_drawer_controls();
            let host = self.0.borrow().host.clone();
            if let Some(input) = query_el(&host, "#graph-search") {
                let _ = input.focus();
            }
        }
    }

    fn on_host_input(&self, ev: &web_sys::Event) {
        let Some(t) = ev.target().and_then(|t| t.dyn_into::<Element>().ok()) else {
            return;
        };
        let id = t.id();
        match id.as_str() {
            "graph-search" => {
                if let Ok(inp) = t.dyn_into::<HtmlInputElement>() {
                    self.0.borrow_mut().filters.search = inp.value();
                    self.apply_filters(false);
                }
            }
            "graph-status-filter" => {
                if let Ok(sel) = t.dyn_into::<HtmlSelectElement>() {
                    self.0.borrow_mut().filters.status_bucket = StatusBucket::parse(&sel.value());
                    self.apply_filters(false);
                }
            }
            "graph-label-thresh" => {
                if let Ok(inp) = t.dyn_into::<HtmlInputElement>() {
                    if let Ok(v) = inp.value().parse::<f64>() {
                        self.0.borrow_mut().filters.label_threshold = (v / 100.0).clamp(0.0, 1.0);
                        self.sync_drawer_controls();
                        self.request_frame();
                    }
                }
            }
            "graph-node-size" => {
                if let Ok(inp) = t.dyn_into::<HtmlInputElement>() {
                    if let Ok(v) = inp.value().parse::<f64>() {
                        self.0.borrow_mut().filters.node_size_scale = (v / 100.0).clamp(0.5, 2.0);
                        self.sync_drawer_controls();
                        self.request_frame();
                    }
                }
            }
            _ => {}
        }
    }

    fn on_host_click(&self, ev: &web_sys::MouseEvent) {
        let Some(t) = ev.target().and_then(|t| t.dyn_into::<Element>().ok()) else {
            return;
        };
        let Some(el) = t.closest("[data-gact],[data-gflag]").ok().flatten() else {
            return;
        };
        if let Some(flag) = el.get_attribute("data-gflag") {
            let reload_needed = {
                let mut s = self.0.borrow_mut();
                let before_code = s.filters.include_code;
                let before_inact = s.filters.needs_inactive();
                match flag.as_str() {
                    "hide_superseded" => s.filters.hide_superseded = !s.filters.hide_superseded,
                    "hide_archived" => s.filters.hide_archived = !s.filters.hide_archived,
                    "include_code" => s.filters.include_code = !s.filters.include_code,
                    "show_arrows" => s.filters.show_arrows = !s.filters.show_arrows,
                    _ => {}
                }
                s.filters.include_code != before_code || s.filters.needs_inactive() != before_inact
            };
            self.sync_drawer_controls();
            if reload_needed {
                self.load_graph(false);
            } else {
                self.apply_filters(false);
            }
            return;
        }
        let act = el.get_attribute("data-gact").unwrap_or_default();
        match act.as_str() {
            "drawer-open" => {
                self.0.borrow_mut().drawer_open = true;
                self.sync_drawer_controls();
            }
            "drawer-close" => {
                self.0.borrow_mut().drawer_open = false;
                self.sync_drawer_controls();
            }
            "drawer-collapse" => {
                let mut s = self.0.borrow_mut();
                s.drawer_collapsed = !s.drawer_collapsed;
                drop(s);
                self.sync_drawer_controls();
            }
            "toggle-sec" => {
                let sec = el.get_attribute("data-sec").unwrap_or_default();
                let mut s = self.0.borrow_mut();
                match sec.as_str() {
                    "filters" => s.sec_filters_open = !s.sec_filters_open,
                    "groups" => s.sec_groups_open = !s.sec_groups_open,
                    "display" => s.sec_display_open = !s.sec_display_open,
                    _ => {}
                }
                drop(s);
                self.sync_drawer_controls();
            }
            "toggle-kind" => {
                if let Ok(idx) = el
                    .get_attribute("data-kind")
                    .unwrap_or_default()
                    .parse::<usize>()
                {
                    if idx < 6 {
                        let mut s = self.0.borrow_mut();
                        s.filters.kinds[idx] = !s.filters.kinds[idx];
                        drop(s);
                        self.apply_filters(false);
                    }
                }
            }
            "rerun" => self.rerun_layout(),
            "zoom-out" => self.zoom_center(1.0 / ZOOM_STEP),
            "zoom-in" => self.zoom_center(ZOOM_STEP),
            "zoom-reset" => self.zoom_reset(),
            "fit" => self.fit(),
            "retry" => self.load_graph(false),
            "reset-filters" => {
                let reload_needed = {
                    let mut s = self.0.borrow_mut();
                    let before = s.filters.needs_inactive();
                    s.filters.reset_filters();
                    s.filters.needs_inactive() != before
                };
                self.sync_drawer_controls();
                if reload_needed {
                    self.load_graph(false);
                } else {
                    self.apply_filters(true);
                }
            }
            "close-insp" => {
                crate::shell_web::close_sheets();
                self.select_node(None, false);
                self.render_inspector();
                self.request_frame();
            }
            "toggle-body" => {
                let mut s = self.0.borrow_mut();
                s.body_expanded = !s.body_expanded;
                drop(s);
                self.render_inspector();
            }
            "jump-node" => {
                if let Some(id) = el.get_attribute("data-id") {
                    self.select_node(Some(id), true);
                }
            }
            "focus-node" => {
                if let Some(id) = el.get_attribute("data-id") {
                    self.center_on_node(&id);
                    self.render_zoom();
                    self.request_frame();
                }
            }
            "copy-id" => {
                if let Some(id) = el.get_attribute("data-id") {
                    crate::shell_web::copy_text(&id);
                }
            }
            "open-ws" => {
                if let Some(path) = el.get_attribute("data-path") {
                    crate::shell_web::open_workspace_doc(path);
                }
            }
            _ => {}
        }
    }
}

fn truncate_label(s: &str, max: usize) -> String {
    let mut chars = s.chars();
    let head: String = chars.by_ref().take(max).collect();
    if chars.next().is_some() {
        format!("{head}…")
    } else {
        head
    }
}

fn switch_row(flag: &str, label: &str, checked: bool) -> String {
    format!(
        "<div class=\"gd-row\"><span>{label}</span>\
         <button type=\"button\" class=\"g-switch\" role=\"switch\" aria-checked=\"{checked}\" data-gflag=\"{flag}\" aria-label=\"{label}\">\
         <span class=\"g-knob\" aria-hidden=\"true\"></span></button></div>"
    )
}

fn shell_markup(narrow: bool) -> String {
    format!(
        "<div class=\"graph-banner\" role=\"note\">\
         <span class=\"ic\" aria-hidden=\"true\">{}</span>\
         <span class=\"gb-text\">Read-only: people never write graph nodes (D-17). Agents contribute with provenance.</span>\
         <span class=\"graph-rev-chip\">rev 0 · 0 nodes · 0 edges</span></div>\
         <div class=\"graph-body\">\
         <div class=\"graph-stage\">\
         <canvas class=\"graph-canvas\" aria-label=\"Knowledge graph canvas\"></canvas>\
         <button type=\"button\" class=\"graph-drawer-btn{}\" data-gact=\"drawer-open\" aria-label=\"Open graph settings\">{}<span>Graph settings</span></button>\
         <aside class=\"graph-drawer{}\" aria-label=\"Graph settings\">\
         <div class=\"gd-head\"><strong>Graph settings</strong>\
         <div class=\"gd-head-acts\">\
         <button type=\"button\" class=\"icon-btn\" data-gact=\"drawer-collapse\" title=\"Collapse drawer\" aria-label=\"Collapse drawer\" aria-expanded=\"true\">{}</button>\
         <button type=\"button\" class=\"icon-btn\" data-gact=\"drawer-close\" title=\"Close drawer\" aria-label=\"Close drawer\">{}</button>\
         </div></div>\
         <div class=\"gd-body\">\
         <section class=\"gd-sec gd-sec-filters\">\
         <button type=\"button\" class=\"gd-sec-head\" data-gact=\"toggle-sec\" data-sec=\"filters\" aria-expanded=\"true\">{}<span>Filters</span></button>\
         <div class=\"gd-sec-body\">\
         <input id=\"graph-search\" type=\"search\" placeholder=\"Search nodes…\" aria-label=\"Search graph nodes\">\
         {}{}{}\
         <div class=\"gd-row\"><span>Status</span>\
         <select id=\"graph-status-filter\" aria-label=\"Status filter\">\
         <option value=\"all\">All statuses</option>\
         <option value=\"open\">Open / Active</option>\
         <option value=\"done\">Decided / Done</option>\
         <option value=\"blocked\">Blocked / Risk</option></select></div>\
         <div class=\"gd-sub\">Kinds</div>\
         <div class=\"gd-kinds\"></div>\
         </div></section>\
         <section class=\"gd-sec gd-sec-groups\">\
         <button type=\"button\" class=\"gd-sec-head\" data-gact=\"toggle-sec\" data-sec=\"groups\" aria-expanded=\"true\">{}<span>Groups</span></button>\
         <div class=\"gd-sec-body\"><div class=\"gd-groups\"></div></div></section>\
         <section class=\"gd-sec gd-sec-display\">\
         <button type=\"button\" class=\"gd-sec-head\" data-gact=\"toggle-sec\" data-sec=\"display\" aria-expanded=\"true\">{}<span>Display</span></button>\
         <div class=\"gd-sec-body\">\
         {}\
         <div class=\"gd-slider-head\"><span>Label threshold</span><span class=\"gd-thresh-val\">60%</span></div>\
         <input id=\"graph-label-thresh\" class=\"g-range\" type=\"range\" min=\"0\" max=\"100\" value=\"60\" aria-label=\"Label threshold\">\
         <div class=\"gd-slider-head\"><span>Node size</span><span class=\"gd-size-val\">by degree</span></div>\
         <input id=\"graph-node-size\" class=\"g-range\" type=\"range\" min=\"50\" max=\"200\" value=\"100\" aria-label=\"Node size\">\
         <button type=\"button\" class=\"gd-rerun\" data-gact=\"rerun\">{}<span>Re-run layout</span></button>\
         </div></section>\
         </div></aside>\
         <div class=\"graph-empty hidden\"></div>\
         <div class=\"graph-zoom\" role=\"group\" aria-label=\"Zoom\">\
         <button type=\"button\" title=\"Zoom out\" aria-label=\"Zoom out\" data-gact=\"zoom-out\">{}</button>\
         <button type=\"button\" class=\"pct\" title=\"Reset to 100%\" aria-label=\"Reset zoom to 100%\" data-gact=\"zoom-reset\">100%</button>\
         <button type=\"button\" title=\"Zoom in\" aria-label=\"Zoom in\" data-gact=\"zoom-in\">{}</button>\
         <button type=\"button\" class=\"fit\" title=\"Zoom to fit (Shift+1)\" data-gact=\"fit\">Fit</button>\
         </div></div>\
         <aside class=\"graph-inspector\" aria-label=\"Node inspector\"></aside></div>",
        Icon::Lock.svg(14),
        if narrow { "" } else { " hidden" },
        Icon::Sliders.svg(15),
        if narrow { " hidden" } else { "" },
        Icon::ChevronUp.svg(15),
        Icon::Close.svg(15),
        Icon::ChevronDown.svg(13),
        switch_row("hide_superseded", "Hide superseded", true),
        switch_row("hide_archived", "Hide archived", true),
        switch_row("include_code", "Show code layer", false),
        Icon::ChevronDown.svg(13),
        Icon::ChevronDown.svg(13),
        switch_row("show_arrows", "Arrows", false),
        Icon::Refresh.svg(14),
        Icon::Minus.svg(16),
        Icon::Plus.svg(16),
    )
}

/// Leptos mount wrapper for the read-only Graph surface.
#[component]
pub(crate) fn GraphView(
    started: RwSignal<bool>,
    active: Signal<bool>,
    project: RwSignal<String>,
) -> impl IntoView {
    let host = NodeRef::<leptos::html::Div>::new();
    let mounted: Rc<RefCell<Option<GraphShell>>> = Rc::new(RefCell::new(None));
    let on_change = Rc::clone(&mounted);
    Effect::new(move |_| {
        let is_started = started.get();
        let is_active = active.get();
        let proj = project.get();
        let Some(div) = host.get() else {
            return;
        };
        if is_started && on_change.borrow().is_none() {
            let g = GraphShell::start(div.unchecked_into(), active, project);
            *on_change.borrow_mut() = Some(g);
        }
        if is_active && !proj.is_empty() {
            if let Some(g) = on_change.borrow().as_ref() {
                g.on_activate_or_project();
            }
        }
    });
    view! {
        <div class="graph-shell" node_ref=host></div>
    }
}
