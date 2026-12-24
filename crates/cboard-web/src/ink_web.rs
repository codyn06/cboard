//! Pen, eraser and live previews over each notes page (#284). One `<canvas class="ink">` per
//! page sits above the text; it takes pointer input only while the pen or eraser is active (a
//! class on the scroll area switches it, see `index.html`). Geometry lives in
//! `cboard_canvas::ink` and the stroke model in `crate::notes`; this file only touches the DOM.

use super::{colour, doc, now, too_large_for_ink, Notes, TAG_EPHEMERAL};
use crate::notes::{
    default_pen, ink_create_ops, ink_delete_ops, pages_class, same_stroke, still_present,
    stroke_from_meta, stroke_meta, Eraser, Page, Stroke,
};
use crate::shell::{api_message, retry_ms, write_failure, WriteFailure};
use crate::web::{sleep, window, write_json};
use cboard_canvas::ink::{
    cap_points, epsilon, erase_hits, pick_anchor, smooth, width_at, LiveSender, Sample, ERASER_TOL,
    MAX_STROKE_POINTS, PEN_WIDTH, SMOOTH_STEPS,
};
use cboard_canvas::{Aabb, Point};
use cboard_core::ink::InkPoint;
use cboard_core::presence::{Ephemeral, LiveStrokeChunk};
use cboard_core::scene::PageTemplate;
use leptos::prelude::GetUntracked;
use serde_json::Value;
use std::collections::{HashMap, VecDeque};
use wasm_bindgen::{JsCast, JsValue};
use wasm_bindgen_futures::spawn_local;
use web_sys::{CanvasRenderingContext2d, Element, HtmlCanvasElement, HtmlElement, PointerEvent};

/// A remote preview goes 5 s after its last frame.
const PREVIEW_TTL_MS: f64 = 5000.0;
/// Bounds on what peers can make this tab hold and draw.
const MAX_PREVIEWS: usize = 64;
const MAX_PREVIEW_POINTS: usize = MAX_STROKE_POINTS;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(super) enum Tool {
    #[default]
    Text,
    Pen,
    Highlighter,
    Eraser,
    Lasso,
}

impl Tool {
    pub(super) fn parse(s: &str) -> Option<Self> {
        match s {
            "text" => Some(Self::Text),
            "pen" => Some(Self::Pen),
            "highlighter" => Some(Self::Highlighter),
            "eraser" => Some(Self::Eraser),
            "lasso" => Some(Self::Lasso),
            _ => None,
        }
    }

    fn as_str(self) -> &'static str {
        match self {
            Self::Text => "text",
            Self::Pen => "pen",
            Self::Highlighter => "highlighter",
            Self::Eraser => "eraser",
            Self::Lasso => "lasso",
        }
    }
}

/// The stroke being drawn: page-local samples.
struct Drawing {
    pointer: i32,
    highlighter: bool,
    color: String,
    width: f64,
    page: String,
    samples: Vec<Sample>,
    sender: LiveSender,
    id: [u8; 16],
}

/// A finished stroke the server does not have yet.
#[derive(Clone)]
struct Unsaved {
    notebook: String,
    page: String,
    layer: Option<String>,
    meta: Value,
    /// `meta` as drawn until the saved stroke arrives.
    stroke: Stroke,
}

/// Another client's stroke in progress, in world coordinates.
struct Preview {
    points: Vec<(f64, f64)>,
    seen: f64,
    /// `fetch_gen` when its `done` frame came; the first fetch after that replaces it.
    done_gen: Option<u64>,
}

/// A lasso gesture: the polygon being drawn, or a drag of the selection (`from` is where it began).
struct Lasso {
    pointer: i32,
    page: String,
    path: Vec<(f64, f64)>,
    from: Option<(f64, f64)>,
}

/// Strokes picked by a lasso, on one page, and the live offset of a drag in progress.
struct Selection {
    page: String,
    ids: Vec<String>,
    delta: (f64, f64),
}

/// Colour presets of the ink toolbar (#316); the first is the pen's default.
pub(super) const INK_COLORS: [&str; 5] = ["#1e293b", "#2563eb", "#dc2626", "#16a34a", "#ca8a04"];
/// Pen width presets; a highlighter is `HIGHLIGHT_X` times as wide, at `HIGHLIGHT_ALPHA`.
pub(super) const INK_WIDTHS: [f64; 3] = [2.0, 4.0, 8.0];
const HIGHLIGHT_X: f64 = 6.0;
const HIGHLIGHT_ALPHA: f64 = 0.35;

#[derive(Default)]
pub(super) struct InkState {
    pub(super) tool: Tool,
    /// Chosen colour and pen width (`None`: the defaults `INK_COLORS[0]`, `PEN_WIDTH`).
    pub(super) color: Option<String>,
    pub(super) width: Option<f64>,
    lasso: Option<Lasso>,
    selection: Option<Selection>,
    drawing: Option<Drawing>,
    /// Finished strokes, oldest first; kept across notebook switches until saved.
    unsaved: VecDeque<Unsaved>,
    /// [`Notes::save_strokes`] is running.
    saving: bool,
    erasing: bool,
    pub(super) eraser: Eraser,
    previews: HashMap<(u64, [u8; 16]), Preview>,
    /// A `requestAnimationFrame` loop is pacing live frames.
    pumping: bool,
    /// Saved strokes, erasures or previews changed: the next draw repaints every page.
    pub(super) dirty: bool,
    /// What each page was last painted from (box, pixel ratio, anchor positions); a relayout that
    /// changes none of it (typing that moves no anchor) repaints nothing.
    drawn: HashMap<String, String>,
}

impl InkState {
    /// The colour and nib width a new stroke takes (a highlighter's is wider).
    fn nib(&self, highlighter: bool) -> (String, f64) {
        let color = self
            .color
            .clone()
            .unwrap_or_else(|| INK_COLORS[0].to_owned());
        let w = self.width.unwrap_or(PEN_WIDTH);
        (color, if highlighter { w * HIGHLIGHT_X } else { w })
    }

    /// Forgets everything tied to the notebook being left.
    pub(super) fn reset(&mut self) {
        self.drawing = None;
        self.lasso = None;
        self.selection = None;
        self.erasing = false;
        self.eraser = Eraser::default();
        self.previews.clear();
        self.dirty = true;
    }
}

/// The overlay canvas of a new page element; it also swallows clicks so a pen tap never reaches
/// the page-click handler that creates text blocks.
pub(super) fn overlay() -> HtmlCanvasElement {
    let c: HtmlCanvasElement = doc()
        .create_element("canvas")
        .expect("canvas")
        .unchecked_into();
    c.set_class_name("ink");
    let stop =
        wasm_bindgen::closure::Closure::<dyn FnMut(web_sys::Event)>::new(|ev: web_sys::Event| {
            ev.stop_propagation()
        });
    let _ = c.add_event_listener_with_callback("click", stop.as_ref().unchecked_ref());
    stop.forget();
    c
}

fn ctx_of(c: &HtmlCanvasElement) -> Option<CanvasRenderingContext2d> {
    c.get_context("2d")
        .ok()
        .flatten()
        .and_then(|x| x.dyn_into::<CanvasRenderingContext2d>().ok())
}

fn get_f64(v: &JsValue, k: &str) -> Option<f64> {
    js_sys::Reflect::get(v, &JsValue::from_str(k))
        .ok()?
        .as_f64()
}

/// Page-local samples of a pointer event, coalesced events included when the browser has them.
/// `clientX`/`clientY` are read as floats (web-sys rounds them to integers).
/// `scale` is the page's zoom: the rect is in screen px, the samples come out in page px.
fn samples_of(ev: &PointerEvent, rect: &web_sys::DomRect, scale: f64) -> Vec<Sample> {
    let evs: Vec<JsValue> = js_sys::Reflect::get(ev, &JsValue::from_str("getCoalescedEvents"))
        .ok()
        .and_then(|f| f.dyn_into::<js_sys::Function>().ok())
        .and_then(|f| f.call0(ev).ok())
        .map(|a| js_sys::Array::from(&a).iter().collect())
        .filter(|v: &Vec<JsValue>| !v.is_empty())
        .unwrap_or_else(|| vec![ev.clone().into()]);
    evs.iter()
        .filter_map(|e| {
            let p = get_f64(e, "pressure").unwrap_or(0.5) as f32;
            Some(Sample::new(
                (get_f64(e, "clientX")? - rect.left()) / scale,
                (get_f64(e, "clientY")? - rect.top()) / scale,
                if p > 0.0 { p } else { 0.5 },
            ))
        })
        .collect()
}

/// A highlighter stroke: one translucent path of constant width, so its own overlaps stay even.
fn draw_highlight(ctx: &CanvasRenderingContext2d, s: &[Sample], width: f64, color: &str) {
    let Some(first) = s.first() else { return };
    ctx.save();
    ctx.set_global_alpha(HIGHLIGHT_ALPHA);
    ctx.set_stroke_style_str(color);
    ctx.set_line_cap("round");
    ctx.set_line_join("round");
    ctx.set_line_width(width);
    ctx.begin_path();
    ctx.move_to(first.x, first.y);
    // A lone tap is a dot: the round cap draws it from a zero-length line.
    ctx.line_to(first.x, first.y);
    for p in &s[1..] {
        ctx.line_to(p.x, p.y);
    }
    ctx.stroke();
    ctx.restore();
}

fn draw_samples(ctx: &CanvasRenderingContext2d, s: &[Sample], base: f64, color: &str, hl: bool) {
    if hl {
        return draw_highlight(ctx, s, base, color);
    }
    ctx.set_stroke_style_str(color);
    ctx.set_fill_style_str(color);
    ctx.set_line_cap("round");
    ctx.set_line_join("round");
    if let [one] = s {
        ctx.begin_path();
        let _ = ctx.arc(
            one.x,
            one.y,
            width_at(base, one.p) / 2.0,
            0.0,
            std::f64::consts::TAU,
        );
        ctx.fill();
        return;
    }
    for w in s.windows(2) {
        ctx.begin_path();
        ctx.set_line_width(width_at(base, w[1].p));
        ctx.move_to(w[0].x, w[0].y);
        ctx.line_to(w[1].x, w[1].y);
        ctx.stroke();
    }
}

fn draw_polyline(ctx: &CanvasRenderingContext2d, pts: &[(f64, f64)], width: f64, color: &str) {
    if pts.len() < 2 {
        return;
    }
    ctx.set_stroke_style_str(color);
    ctx.set_line_cap("round");
    ctx.set_line_join("round");
    ctx.set_line_width(width);
    ctx.begin_path();
    ctx.move_to(pts[0].0, pts[0].1);
    for p in &pts[1..] {
        ctx.line_to(p.0, p.1);
    }
    ctx.stroke();
}

/// A dashed box around the selected strokes' samples.
fn draw_selection(ctx: &CanvasRenderingContext2d, picked: &[Sample]) {
    let Some(b) = picked_box(picked) else { return };
    ctx.save();
    ctx.set_stroke_style_str("#2563eb");
    ctx.set_line_width(1.0);
    let _ = ctx.set_line_dash(&js_sys::Array::of2(&4.0.into(), &3.0.into()));
    ctx.stroke_rect(
        b.min.x - 4.0,
        b.min.y - 4.0,
        b.width() + 8.0,
        b.height() + 8.0,
    );
    ctx.restore();
}

fn draw_lasso_path(ctx: &CanvasRenderingContext2d, path: &[(f64, f64)]) {
    if path.len() < 2 {
        return;
    }
    ctx.save();
    ctx.set_stroke_style_str("#2563eb");
    ctx.set_line_width(1.0);
    let _ = ctx.set_line_dash(&js_sys::Array::of2(&4.0.into(), &3.0.into()));
    ctx.begin_path();
    ctx.move_to(path[0].0, path[0].1);
    for p in &path[1..] {
        ctx.line_to(p.0, p.1);
    }
    ctx.stroke();
    ctx.restore();
}

fn picked_box(s: &[Sample]) -> Option<Aabb> {
    let first = s.first()?;
    let mut b = Aabb::from_corners(Point::new(first.x, first.y), Point::new(first.x, first.y));
    for p in s {
        b.min = Point::new(b.min.x.min(p.x), b.min.y.min(p.y));
        b.max = Point::new(b.max.x.max(p.x), b.max.y.max(p.y));
    }
    Some(b)
}

fn stroke_id() -> [u8; 16] {
    let mut id = [0u8; 16];
    for b in &mut id {
        *b = (js_sys::Math::random() * 256.0) as u8;
    }
    id
}

impl Notes {
    fn page_at(&self, page_id: &str) -> Option<(Page, Aabb)> {
        let s = self.0.borrow();
        let i = s.pages.iter().position(|p| p.id == page_id)?;
        Some((s.pages[i].clone(), *s.boxes.get(i)?))
    }

    fn page_el(&self, page_id: &str) -> Option<HtmlElement> {
        self.0
            .borrow()
            .root
            .query_selector(&format!("[data-page=\"{page_id}\"]"))
            .ok()
            .flatten()
            .map(|e| e.unchecked_into())
    }

    fn ink_canvas(&self, page_id: &str) -> Option<HtmlCanvasElement> {
        self.page_el(page_id)?
            .query_selector("canvas.ink")
            .ok()
            .flatten()
            .map(|e| e.unchecked_into())
    }

    /// The canvas context with the device-pixel transform set, drawing in CSS px.
    fn ink_ctx(&self, page_id: &str) -> Option<CanvasRenderingContext2d> {
        let ctx = ctx_of(&self.ink_canvas(page_id)?)?;
        let dpr = window().device_pixel_ratio();
        let _ = ctx.set_transform(dpr, 0.0, 0.0, dpr, 0.0, 0.0);
        Some(ctx)
    }

    /// Top-left corners (and bottoms) of the page's blocks, page-relative, from one bounding-box
    /// read each (not `offsetTop`, which is measured from `.flow`).
    fn block_rects(&self, page_id: &str) -> HashMap<String, (Point, f64)> {
        let mut out = HashMap::new();
        let Some(pel) = self.page_el(page_id) else {
            return out;
        };
        let pr = pel.get_bounding_client_rect();
        // Page px, whatever the zoom.
        let sc = self.page_scale(page_id, &pr);
        let Ok(list) = pel.query_selector_all("[data-block]") else {
            return out;
        };
        for i in 0..list.length() {
            let Some(e) = list.item(i).and_then(|n| n.dyn_into::<Element>().ok()) else {
                continue;
            };
            let r = e.get_bounding_client_rect();
            out.insert(
                e.get_attribute("data-block").unwrap_or_default(),
                (
                    Point::new((r.left() - pr.left()) / sc, (r.top() - pr.top()) / sc),
                    (r.bottom() - pr.top()) / sc,
                ),
            );
        }
        out
    }

    /// The page's strokes in page coordinates, erased ones left out.
    fn placed_strokes(
        &self,
        page: &Page,
        rects: &HashMap<String, (Point, f64)>,
    ) -> Vec<(String, Vec<Sample>, f64, String, bool)> {
        let s = self.0.borrow();
        page.strokes
            .iter()
            .filter(|st| !s.ink.eraser.erased.contains(&st.id))
            .map(|st| {
                let tl = st
                    .anchor
                    .as_ref()
                    .and_then(|(a, _, _)| rects.get(a))
                    .map(|r| r.0);
                (
                    st.id.clone(),
                    st.placed(st.origin(tl)),
                    st.stroke_width,
                    st.color.clone(),
                    st.highlighter,
                )
            })
            .collect()
    }

    /// Sizes the page's ink canvas to its CSS size times the device pixel ratio.
    pub(super) fn size_ink(&self, pel: &HtmlElement, b: &Aabb) {
        let Some(c) = pel
            .query_selector("canvas.ink")
            .ok()
            .flatten()
            .map(|e| e.unchecked_into::<HtmlCanvasElement>())
        else {
            return;
        };
        let dpr = window().device_pixel_ratio();
        let (w, h) = (
            (b.width() * dpr).round() as u32,
            (b.height() * dpr).round() as u32,
        );
        if c.width() != w || c.height() != h {
            // Resizing clears the canvas.
            c.set_width(w);
            c.set_height(h);
            self.0.borrow_mut().ink.dirty = true;
        }
    }

    /// Repaints the ink of pages whose drawing inputs changed (all of them when `dirty`): saved
    /// strokes, remote previews, then the local stroke. No viewport culling: a page paints once
    /// and scrolls natively (#284, deferred).
    pub(super) fn draw_ink(&self) {
        let force = std::mem::take(&mut self.0.borrow_mut().ink.dirty);
        let dpr = window().device_pixel_ratio();
        let n = self.0.borrow().pages.len();
        let mut drawn = Vec::new();
        for i in 0..n {
            let (page, b) = {
                let s = self.0.borrow();
                let (Some(p), Some(b)) = (s.pages.get(i), s.boxes.get(i)) else {
                    continue;
                };
                (p.clone(), *b)
            };
            let anchored = page.strokes.iter().any(|st| st.anchor.is_some());
            let rects = if anchored {
                self.block_rects(&page.id)
            } else {
                HashMap::new()
            };
            let mut anchors: Vec<(&String, (i64, i64))> = rects
                .iter()
                .map(|(id, r)| (id, ((r.0.x * 10.0) as i64, (r.0.y * 10.0) as i64)))
                .collect();
            anchors.sort();
            let sig = format!("{b:?}|{dpr}|{anchors:?}");
            if !force && self.0.borrow().ink.drawn.get(&page.id) == Some(&sig) {
                continue;
            }
            drawn.push((page.id.clone(), sig));
            let Some(ctx) = self.ink_ctx(&page.id) else {
                continue;
            };
            ctx.clear_rect(0.0, 0.0, b.width(), b.height());
            let sel = self
                .0
                .borrow()
                .ink
                .selection
                .as_ref()
                .filter(|s| s.page == page.id)
                .map(|s| (s.ids.clone(), s.delta));
            let mut picked: Vec<Sample> = Vec::new();
            let anchored: std::collections::HashSet<&str> = page
                .strokes
                .iter()
                .filter(|s| s.anchor.is_some())
                .map(|s| s.id.as_str())
                .collect();
            let moving: std::collections::HashSet<&str> = sel
                .as_ref()
                .map(|(ids, _)| ids.iter().map(String::as_str).collect())
                .unwrap_or_default();
            for (id, mut samples, w, color, hl) in self.placed_strokes(&page, &rects) {
                // Anchored strokes are not moved by the lasso, so the preview leaves them too.
                if let Some((_, d)) = sel
                    .as_ref()
                    .filter(|_| moving.contains(id.as_str()) && !anchored.contains(id.as_str()))
                {
                    for p in &mut samples {
                        *p = Sample::new(p.x + d.0, p.y + d.1, p.p);
                    }
                    picked.extend_from_slice(&samples);
                }
                draw_samples(&ctx, &samples, w, &color, hl);
            }
            draw_selection(&ctx, &picked);
            let s = self.0.borrow();
            for u in s.ink.unsaved.iter().filter(|u| u.page == page.id) {
                // Skipped once a read brought the saved one: a highlighter drawn twice is darker.
                if !page.strokes.iter().any(|st| same_stroke(st, &u.stroke)) {
                    let st = &u.stroke;
                    let samples = st.placed(st.origin(None));
                    draw_samples(&ctx, &samples, st.stroke_width, &st.color, st.highlighter);
                }
            }
            for ((peer, _), pv) in &s.ink.previews {
                // Translated to this page; the canvas clips what lies on other pages.
                let local: Vec<(f64, f64)> = pv
                    .points
                    .iter()
                    .map(|p| (p.0 - b.min.x, p.1 - b.min.y))
                    .collect();
                draw_polyline(&ctx, &local, PEN_WIDTH, &colour(*peer));
            }
            if let Some(d) = s.ink.drawing.as_ref().filter(|d| d.page == page.id) {
                draw_samples(&ctx, &d.samples, d.width, &d.color, d.highlighter);
            }
            if let Some(l) = s.ink.lasso.as_ref().filter(|l| l.page == page.id) {
                draw_lasso_path(&ctx, &l.path);
            }
        }
        self.0.borrow_mut().ink.drawn.extend(drawn);
    }

    /// Marks every page for repainting and repaints.
    pub(super) fn redraw_ink(&self) {
        self.0.borrow_mut().ink.dirty = true;
        self.draw_ink();
    }

    /// Switches the tool. Pen and eraser need edit rights and a complete read; switching to
    /// them blurs the text so no caret frames share the socket with live strokes.
    pub(super) fn set_tool(&self, tool: Tool) {
        if tool != Tool::Text && !self.ink_allowed() {
            self.status(if self.0.borrow().truncated {
                too_large_for_ink()
            } else {
                "Read only".into()
            });
            return;
        }
        // An explicit choice: the first-page default never overrides it. Picking a drawing tool on
        // a Document shows its margin ink (hidden ink cannot be drawn on).
        let shown = {
            let mut s = self.0.borrow_mut();
            s.tool_defaulted = true;
            let was_hidden = tool != Tool::Text && s.margin_hidden;
            if tool != Tool::Text {
                s.margin_hidden = false;
            }
            was_hidden
        };
        self.apply_tool(tool);
        if shown {
            // The toggle's label follows.
            self.refresh_chrome();
        }
    }

    /// Switches to `tool` (already allowed) without recording a user choice.
    fn apply_tool(&self, tool: Tool) {
        self.abort_stroke();
        self.end_erase(true);
        {
            let mut s = self.0.borrow_mut();
            s.ink.tool = tool;
            // A selection or half-drawn lasso belongs to the lasso tool (Delete must not reach it).
            if tool != Tool::Lasso {
                s.ink.lasso = None;
                s.ink.selection = None;
            }
        }
        self.redraw_ink();
        if tool != Tool::Text {
            if let Some(a) = doc()
                .active_element()
                .and_then(|e| e.dyn_into::<HtmlElement>().ok())
            {
                let _ = a.blur();
            }
            self.0.borrow_mut().focused = None;
        }
        self.sync_tool_ui();
    }

    fn ink_allowed(&self) -> bool {
        self.can_edit() && !self.0.borrow().truncated
    }

    /// Buttons and overlay mode follow the tool; pen and eraser drop back to Text when editing or
    /// a complete read is no longer there.
    pub(super) fn sync_tool_ui(&self) {
        let allowed = self.ink_allowed();
        // The open notebook's starting tool, once its pages are in. A handwritten notebook waits
        // for edit rights (they can arrive after the first fetch) and never takes the caret from
        // a focused block. The flag is set before `apply_tool`, which calls back in here.
        let first = {
            let s = self.0.borrow();
            (!s.tool_defaulted && s.focused.is_none())
                .then(|| s.pages.first().map(|p| p.template))
                .flatten()
        };
        if let Some(pen) = first.and_then(|t| default_pen(t, allowed)) {
            self.0.borrow_mut().tool_defaulted = true;
            self.apply_tool(if pen { Tool::Pen } else { Tool::Text });
            return;
        }
        if !allowed && self.0.borrow().ink.tool != Tool::Text {
            self.abort_stroke();
            // Editing is gone: hidden strokes that were not sent show again.
            self.end_erase(false);
            {
                let mut s = self.0.borrow_mut();
                s.ink.tool = Tool::Text;
                s.ink.lasso = None;
                s.ink.selection = None;
            }
            self.redraw_ink();
        }
        let (root, tool, hidden, filter) = {
            let s = self.0.borrow();
            (
                s.root.clone(),
                s.ink.tool,
                s.margin_hidden,
                s.filter.get_untracked(),
            )
        };
        root.set_class_name(&pages_class(tool.as_str(), hidden, filter));
        self.sync_ink_controls(allowed);
        if let Ok(list) = doc().query_selector_all("[data-tool]") {
            for i in 0..list.length() {
                let Some(b) = list.item(i).and_then(|n| n.dyn_into::<Element>().ok()) else {
                    continue;
                };
                let t = b.get_attribute("data-tool").and_then(|t| Tool::parse(&t));
                let _ = b.class_list().toggle_with_force("active", t == Some(tool));
                if t != Some(Tool::Text) {
                    let _ = if allowed {
                        b.remove_attribute("disabled")
                    } else {
                        b.set_attribute("disabled", "")
                    };
                }
            }
        }
    }

    /// Write gates and the pickers' marks: every `data-write` control follows edit rights (the
    /// margin-ink toggle and the page strip only change the view, so they stay on), the colour and
    /// width presets show the choice, and Delete shows while strokes are selected.
    fn sync_ink_controls(&self, allowed: bool) {
        let editable = self.can_edit();
        let (color, width, selected) = {
            let s = self.0.borrow();
            let (c, w) = s.ink.nib(false);
            (c, w, s.ink.selection.is_some())
        };
        let Some(host) = self.0.borrow().root.closest(".notes").ok().flatten() else {
            return;
        };
        let each = |sel: &str, f: &dyn Fn(&Element)| {
            if let Ok(list) = host.query_selector_all(sel) {
                for i in 0..list.length() {
                    if let Some(e) = list.item(i).and_then(|n| n.dyn_into::<Element>().ok()) {
                        f(&e);
                    }
                }
            }
        };
        let set = |e: &Element, off: bool| {
            let _ = if off {
                e.set_attribute("disabled", "")
            } else {
                e.remove_attribute("disabled")
            };
        };
        each("[data-write]", &|e| set(e, !editable));
        each("[data-color]", &|e| {
            let on = e.get_attribute("data-color").as_deref() == Some(color.as_str());
            let _ = e.class_list().toggle_with_force("active", on);
            set(e, !allowed);
        });
        each("[data-width]", &|e| {
            let on = e
                .get_attribute("data-width")
                .and_then(|w| w.parse::<f64>().ok())
                .is_some_and(|w| (w - width).abs() < 0.01);
            let _ = e.class_list().toggle_with_force("active", on);
            set(e, !allowed);
        });
        each("[data-act=\"lasso-delete\"]", &|e| {
            let _ = if selected && editable {
                e.remove_attribute("hidden")
            } else {
                e.set_attribute("hidden", "")
            };
        });
    }

    pub(super) fn set_ink_color(&self, c: &str) {
        if INK_COLORS.contains(&c) {
            self.0.borrow_mut().ink.color = Some(c.to_owned());
            self.sync_tool_ui();
        }
    }

    pub(super) fn set_ink_width(&self, w: f64) {
        if INK_WIDTHS.contains(&w) {
            self.0.borrow_mut().ink.width = Some(w);
            self.sync_tool_ui();
        }
    }

    /// Pointer input on an ink overlay (pen, highlighter, eraser or lasso mode only).
    pub(super) fn on_pointer(&self, ev: &PointerEvent) {
        let tool = self.0.borrow().ink.tool;
        if tool == Tool::Text {
            return;
        }
        let Some(canvas) = ev
            .target()
            .and_then(|t| t.dyn_into::<HtmlCanvasElement>().ok())
            .filter(|c| c.class_name() == "ink")
        else {
            return;
        };
        let Some(page) = canvas
            .parent_element()
            .and_then(|p| p.get_attribute("data-page"))
        else {
            return;
        };
        let kind = ev.type_();
        if kind == "pointerdown" {
            ev.prevent_default();
            if !self.ink_allowed() || ev.button() != 0 {
                return;
            }
            let _ = canvas.set_pointer_capture(ev.pointer_id());
        }
        let rect = canvas.get_bounding_client_rect();
        let scale = self.page_scale(&page, &rect);
        match (tool, kind.as_str()) {
            (Tool::Pen | Tool::Highlighter, "pointerdown") => {
                if self.0.borrow().ink.drawing.is_some() {
                    return; // A second pointer (a palm) never ends the stroke being drawn.
                }
                let samples = samples_of(ev, &rect, scale);
                let mut sender = LiveSender::new();
                sender.push(&samples);
                let hl = tool == Tool::Highlighter;
                let (color, width) = self.0.borrow().ink.nib(hl);
                self.0.borrow_mut().ink.drawing = Some(Drawing {
                    highlighter: hl,
                    color,
                    width,
                    pointer: ev.pointer_id(),
                    page: page.clone(),
                    samples,
                    sender,
                    id: stroke_id(),
                });
                self.draw_local_tail(&page, 1);
                self.start_pump();
            }
            (Tool::Pen | Tool::Highlighter, "pointermove") => {
                let new = samples_of(ev, &rect, scale);
                let n = new.len();
                {
                    let mut s = self.0.borrow_mut();
                    let Some(d) = s
                        .ink
                        .drawing
                        .as_mut()
                        .filter(|d| d.pointer == ev.pointer_id())
                    else {
                        return;
                    };
                    d.samples.extend_from_slice(&new);
                    d.sender.push(&new);
                }
                self.draw_local_tail(&page, n + 1);
            }
            (Tool::Pen | Tool::Highlighter, "pointerup") => self.finish_stroke(ev.pointer_id()),
            (Tool::Pen | Tool::Highlighter, _) => {
                // pointercancel, or lostpointercapture without a pointerup (which already took
                // the stroke): drop the stroke, tell peers it is done.
                let ours = self
                    .0
                    .borrow()
                    .ink
                    .drawing
                    .as_ref()
                    .is_some_and(|d| d.pointer == ev.pointer_id());
                if ours {
                    self.abort_stroke();
                }
            }
            (Tool::Eraser, "pointerdown") => {
                self.0.borrow_mut().ink.erasing = true;
                self.erase_at(&page, &samples_of(ev, &rect, scale));
            }
            (Tool::Eraser, "pointermove") => {
                if self.0.borrow().ink.erasing {
                    self.erase_at(&page, &samples_of(ev, &rect, scale));
                }
            }
            (Tool::Eraser, _) => self.end_erase(true),
            (Tool::Lasso, "pointerdown") => {
                self.lasso_down(ev, &page, &samples_of(ev, &rect, scale))
            }
            (Tool::Lasso, "pointermove") => {
                self.lasso_move(ev.pointer_id(), &samples_of(ev, &rect, scale))
            }
            (Tool::Lasso, "pointerup") => self.lasso_up(ev.pointer_id()),
            (Tool::Lasso, _) => self.lasso_cancel(ev.pointer_id()),
            (Tool::Text, _) => {}
        }
    }

    /// The page's zoom as the browser shows it: its on-screen width over its own width.
    pub(super) fn page_scale(&self, page_id: &str, rect: &web_sys::DomRect) -> f64 {
        let w = self
            .0
            .borrow()
            .pages
            .iter()
            .find(|p| p.id == page_id)
            .map_or(0.0, |p| p.w);
        let s = rect.width() / w;
        if s.is_finite() && s > 0.0 {
            s
        } else {
            1.0
        }
    }

    /// The selection's box on `page`, with any drag offset.
    fn selection_box(&self, page: &str) -> Option<Aabb> {
        let (pg, _) = self.page_at(page)?;
        let (ids, d) = {
            let s = self.0.borrow();
            let sel = s.ink.selection.as_ref().filter(|s| s.page == page)?;
            (sel.ids.clone(), sel.delta)
        };
        let rects = HashMap::new();
        let picked: Vec<Sample> = self
            .placed_strokes(&pg, &rects)
            .into_iter()
            .filter(|(id, ..)| ids.contains(id))
            .flat_map(|(_, s, ..)| s)
            .map(|p| Sample::new(p.x + d.0, p.y + d.1, p.p))
            .collect();
        picked_box(&picked).map(|b| b.inflate(4.0))
    }

    fn lasso_down(&self, ev: &PointerEvent, page: &str, pts: &[Sample]) {
        let Some(p) = pts.first() else { return };
        {
            let s = self.0.borrow();
            let moving = s
                .ink
                .selection
                .as_ref()
                .is_some_and(|x| x.delta != (0.0, 0.0));
            // One gesture at a time; a move not yet saved is not built on (its strokes are stale).
            if s.ink.lasso.is_some() || moving {
                return;
            }
        }
        let inside = self
            .selection_box(page)
            .is_some_and(|b| b.contains(Point::new(p.x, p.y)));
        {
            let mut s = self.0.borrow_mut();
            if !inside {
                s.ink.selection = None;
            }
            s.ink.lasso = Some(Lasso {
                pointer: ev.pointer_id(),
                page: page.to_owned(),
                path: if inside { Vec::new() } else { vec![(p.x, p.y)] },
                from: inside.then_some((p.x, p.y)),
            });
        }
        self.redraw_ink();
        self.sync_ink_controls(self.ink_allowed());
    }

    fn lasso_move(&self, pointer: i32, pts: &[Sample]) {
        let Some(p) = pts.last() else { return };
        {
            let mut s = self.0.borrow_mut();
            let ink = &mut s.ink;
            let Some(l) = ink.lasso.as_mut().filter(|l| l.pointer == pointer) else {
                return;
            };
            match l.from {
                Some(f) => {
                    if let Some(sel) = ink.selection.as_mut() {
                        sel.delta = (p.x - f.0, p.y - f.1);
                    }
                }
                None => {
                    // shortcut: a point per 2 px and at most 2000 keep the polygon test cheap.
                    let far = l
                        .path
                        .last()
                        .is_none_or(|q| (q.0 - p.x).hypot(q.1 - p.y) >= 2.0);
                    if far && l.path.len() < 2000 {
                        l.path.push((p.x, p.y));
                    }
                }
            }
        }
        self.redraw_ink();
    }

    /// Lift: a polygon selects strokes; a drag of the selection moves them (one atomic batch).
    fn lasso_up(&self, pointer: i32) {
        let l = {
            let mut s = self.0.borrow_mut();
            if s.ink.lasso.as_ref().map(|l| l.pointer) != Some(pointer) {
                return;
            }
            s.ink.lasso.take()
        };
        let Some(l) = l else { return };
        let Some((page, _)) = self.page_at(&l.page) else {
            // The page went away mid-gesture: nothing to save, and no move is left pending.
            if let Some(sel) = self.0.borrow_mut().ink.selection.as_mut() {
                sel.delta = (0.0, 0.0);
            }
            return;
        };
        if l.from.is_some() {
            let (ids, d) = {
                let mut s = self.0.borrow_mut();
                let Some(sel) = s.ink.selection.as_mut() else {
                    return;
                };
                (sel.ids.clone(), std::mem::take(&mut sel.delta))
            };
            if d.0.hypot(d.1) < 1.0 {
                self.redraw_ink();
                return;
            }
            let ops = crate::notes::lasso_move_ops(&page.strokes, &ids, d.0, d.1);
            if ops.as_array().is_none_or(Vec::is_empty) {
                self.redraw_ink();
                return;
            }
            // The strokes stay at their new place until the refetch brings the saved ones.
            if let Some(sel) = self.0.borrow_mut().ink.selection.as_mut() {
                sel.delta = d;
            }
            self.post_result(ops, |me, r| {
                if r.is_err() {
                    me.status("Move not saved");
                }
                me.refetch_then(|me| {
                    if let Some(sel) = me.0.borrow_mut().ink.selection.as_mut() {
                        sel.delta = (0.0, 0.0);
                    }
                    me.redraw_ink();
                });
            });
            return;
        }
        let rects = if page.template == PageTemplate::Doc {
            self.block_rects(&page.id)
        } else {
            HashMap::new()
        };
        let placed = self.placed_strokes(&page, &rects);
        let ids = crate::notes::lasso_hits(
            &l.path,
            placed.iter().map(|(id, s, ..)| (id.as_str(), s.as_slice())),
        );
        self.0.borrow_mut().ink.selection = (!ids.is_empty()).then_some(Selection {
            page: l.page,
            ids,
            delta: (0.0, 0.0),
        });
        let picked = self.has_selection();
        self.redraw_ink();
        self.sync_ink_controls(self.ink_allowed());
        if picked {
            // The scroll area takes the keys (Delete, Escape): nothing else is focused in ink mode.
            let root = self.0.borrow().root.clone();
            let _ = root.focus();
        }
    }

    /// A cancelled gesture (a palm, a browser gesture): only its own pointer ends it, and a drag
    /// of the selection snaps back unsaved.
    fn lasso_cancel(&self, pointer: i32) {
        let had = {
            let mut s = self.0.borrow_mut();
            let ink = &mut s.ink;
            match ink.lasso.take_if(|l| l.pointer == pointer) {
                Some(l) => {
                    if l.from.is_some() {
                        if let Some(sel) = ink.selection.as_mut() {
                            sel.delta = (0.0, 0.0);
                        }
                    }
                    true
                }
                None => false,
            }
        };
        if had {
            self.redraw_ink();
        }
    }

    /// Whether a lasso selection is there (the Delete button and key act on it).
    pub(super) fn has_selection(&self) -> bool {
        self.0.borrow().ink.selection.is_some()
    }

    /// Deletes the selected strokes; the selection goes with them.
    pub(super) fn delete_selection(&self) {
        let sel = self.0.borrow_mut().ink.selection.take();
        let Some(sel) = sel.filter(|_| self.ink_allowed()) else {
            return;
        };
        self.redraw_ink();
        self.sync_ink_controls(self.ink_allowed());
        // Only strokes still there: one a peer erased would fail the whole atomic batch.
        let ids = still_present(&sel.ids, &self.0.borrow().pages);
        if ids.is_empty() {
            return;
        }
        self.post_result(ink_delete_ops(&ids), |me, r| {
            if r.is_err() {
                me.status("Delete not saved");
            }
            me.refetch();
        });
    }

    /// Escape drops the selection.
    pub(super) fn clear_selection(&self) {
        if self.0.borrow_mut().ink.selection.take().is_some() {
            self.redraw_ink();
            self.sync_ink_controls(self.ink_allowed());
        }
    }

    /// Draws the last `n` local samples (the new part of the stroke).
    fn draw_local_tail(&self, page: &str, n: usize) {
        let Some(ctx) = self.ink_ctx(page) else {
            return;
        };
        let s = self.0.borrow();
        if let Some(d) = &s.ink.drawing {
            let from = d.samples.len().saturating_sub(n);
            draw_samples(&ctx, &d.samples[from..], d.width, &d.color, d.highlighter);
        }
    }

    /// Starts the live-frame loop unless it runs already.
    fn start_pump(&self) {
        if !std::mem::replace(&mut self.0.borrow_mut().ink.pumping, true) {
            self.pump();
        }
    }

    /// One live frame per animation frame while a stroke is drawn (Decision 3); the loop ends
    /// with the stroke.
    fn pump(&self) {
        let frame = {
            let mut s = self.0.borrow_mut();
            let t = now();
            let Some(d) = s.ink.drawing.as_mut() else {
                s.ink.pumping = false;
                return;
            };
            d.sender
                .tick(t)
                .map(|(seq, pts)| (d.page.clone(), d.id, seq, pts))
        };
        if let Some((page, id, seq, pts)) = frame {
            self.send_live(&page, id, seq, &pts, false);
        }
        let me = self.clone();
        let cb = wasm_bindgen::closure::Closure::once_into_js(move || me.pump());
        if window()
            .request_animation_frame(cb.unchecked_ref())
            .is_err()
        {
            self.0.borrow_mut().ink.pumping = false;
        }
    }

    /// Ends an eraser gesture: its hits are sent (one Delete batch per lift), or shown again when
    /// editing is no longer allowed.
    fn end_erase(&self, send: bool) {
        let was = std::mem::replace(&mut self.0.borrow_mut().ink.erasing, false);
        if !was {
            return;
        }
        if send && self.ink_allowed() {
            self.send_erase();
        } else {
            let mut s = self.0.borrow_mut();
            let unsent = s.ink.eraser.take_unsent();
            s.ink.eraser.forget(&unsent);
        }
    }

    fn send_live(&self, page: &str, id: [u8; 16], seq: u32, pts: &[Sample], done: bool) {
        let Some((_, b)) = self.page_at(page) else {
            return;
        };
        let (ws, peer) = {
            let s = self.0.borrow();
            (s.ws.clone(), s.peer)
        };
        let Some(ws) = ws else { return };
        let chunk = LiveStrokeChunk {
            peer,
            stroke_id: id,
            seq,
            // World coordinates: page-local plus the page's `layout_pages` origin.
            points: pts
                .iter()
                .map(|p| InkPoint {
                    x: (p.x + b.min.x) as f32,
                    y: (p.y + b.min.y) as f32,
                    pressure: p.p,
                    tilt_x: 0.0,
                    tilt_y: 0.0,
                })
                .collect(),
            done,
        };
        if let Ok(payload) = Ephemeral::LiveStroke(chunk).encode() {
            let mut frame = vec![TAG_EPHEMERAL];
            frame.extend(payload);
            let _ = ws.send_with_u8_array(&frame);
        }
    }

    /// Ends the local stroke without saving it (cancel, tool switch); peers get `done`.
    fn abort_stroke(&self) {
        let d = self.0.borrow_mut().ink.drawing.take();
        if let Some(mut d) = d {
            for (seq, pts, done) in d.sender.finish() {
                self.send_live(&d.page, d.id, seq, &pts, done);
            }
            self.redraw_ink();
        }
    }

    /// Pen-up: the last live frames, then smooth → cap → anchor → meta → the save queue.
    fn finish_stroke(&self, pointer: i32) {
        let d = {
            let mut s = self.0.borrow_mut();
            if s.ink.drawing.as_ref().map(|d| d.pointer) != Some(pointer) {
                return;
            }
            s.ink.drawing.take()
        };
        let Some(mut d) = d else { return };
        for (seq, pts, done) in d.sender.finish() {
            self.send_live(&d.page, d.id, seq, &pts, done);
        }
        let Some((page, _)) = self.page_at(&d.page) else {
            return;
        };
        let samples = cap_points(&smooth(&d.samples, SMOOTH_STEPS), epsilon(1.0));
        let Some(first) = samples.first().copied() else {
            return;
        };
        let rects = if page.template == PageTemplate::Doc {
            self.block_rects(&page.id)
        } else {
            HashMap::new()
        };
        let blocks: Vec<(&str, f64, f64)> = page
            .blocks
            .iter()
            .filter_map(|b| rects.get(&b.id).map(|r| (b.id.as_str(), r.0.y, r.1)))
            .collect();
        let anchor = pick_anchor(&blocks, first.y).and_then(|id| Some((id, rects.get(id)?.0)));
        let Some(meta) = stroke_meta(&samples, d.width, &d.color, d.highlighter, anchor) else {
            return;
        };
        let Some(stroke) = stroke_from_meta("", &meta) else {
            return;
        };
        {
            let mut s = self.0.borrow_mut();
            let notebook = s.current.clone().unwrap_or_default();
            s.ink.unsaved.push_back(Unsaved {
                notebook,
                page: page.id,
                layer: page.layers.into_iter().next(),
                meta,
                stroke,
            });
            if std::mem::replace(&mut s.ink.saving, true) {
                return;
            }
        }
        let me = self.clone();
        spawn_local(async move { me.save_strokes().await });
    }

    /// Saves the queued strokes one by one. Like `send_text`, a stroke is dropped only when the
    /// server refuses it, and one that may have been written is looked for before it is resent.
    async fn save_strokes(&self) {
        let url = self.ops_url();
        let mut attempt = 0;
        let mut check = false;
        // The layer the last save made, for strokes finished before a read showed it.
        let mut made: Option<(String, String)> = None;
        loop {
            let next = {
                let mut s = self.0.borrow_mut();
                s.ink.saving = !s.ink.unsaved.is_empty();
                s.ink.unsaved.front().cloned()
            };
            let Some(u) = next else { return };
            let result = if check {
                match self.read_pages(&u.notebook).await {
                    Ok(pages) => {
                        let page = pages.into_iter().find(|p| p.id == u.page);
                        check = false;
                        if !page
                            .is_some_and(|p| p.strokes.iter().any(|s| same_stroke(s, &u.stroke)))
                        {
                            continue;
                        }
                        Ok(Value::Null)
                    }
                    Err(e) => Err(e),
                }
            } else {
                let layer = u.layer.as_deref().or(made
                    .as_ref()
                    .filter(|(page, _)| *page == u.page)
                    .map(|(_, layer)| layer.as_str()));
                let ops = ink_create_ops(&u.page, layer, u.meta.clone());
                let new_layer = layer.is_none();
                let r = write_json("POST", &url, Some(&ops)).await;
                if let (true, Ok(v)) = (new_layer, &r) {
                    made = v["created"][0]["node_id"]
                        .as_str()
                        .map(|id| (u.page.clone(), id.to_owned()));
                }
                r
            };
            match result {
                Ok(_) => {
                    if attempt > 0 {
                        self.status("Saved");
                    }
                }
                Err(e) => match write_failure(&e) {
                    WriteFailure::Refused => {
                        self.status(format!("Stroke not saved: {}", api_message(&e)));
                    }
                    failure => {
                        check |= failure == WriteFailure::Unknown;
                        self.status(format!(
                            "Stroke not saved yet, it is kept and retried: {}",
                            api_message(&e)
                        ));
                        sleep(retry_ms(attempt)).await;
                        attempt += 1;
                        continue;
                    }
                },
            }
            attempt = 0;
            check = false;
            {
                let mut s = self.0.borrow_mut();
                s.ink.unsaved.pop_front();
            }
            self.refetch();
        }
    }

    fn erase_at(&self, page_id: &str, pts: &[Sample]) {
        let Some((page, _)) = self.page_at(page_id) else {
            return;
        };
        let rects = self.block_rects(&page.id);
        let placed = self.placed_strokes(&page, &rects);
        let mut hit = false;
        for p in pts {
            let ids: Vec<String> = erase_hits(
                placed
                    .iter()
                    .map(|(id, s, w, _, _)| (id.as_str(), s.as_slice(), *w)),
                Point::new(p.x, p.y),
                ERASER_TOL,
            )
            .into_iter()
            .map(str::to_owned)
            .collect();
            let mut s = self.0.borrow_mut();
            for id in ids {
                hit |= s.ink.eraser.hit(&id);
            }
        }
        if hit {
            self.redraw_ink();
        }
    }

    /// One Delete batch per eraser lift with the ids not sent yet. Deletes are all or nothing:
    /// on any failure, refetch, keep the ids still there and send once more.
    fn send_erase(&self) {
        let ids = self.0.borrow_mut().ink.eraser.take_unsent();
        if ids.is_empty() {
            return;
        }
        self.post_result(ink_delete_ops(&ids), move |me, r| {
            if r.is_ok() {
                return;
            }
            me.refetch_then(move |me| {
                let left = still_present(&ids, &me.0.borrow().pages);
                if left.is_empty() {
                    return;
                }
                me.post_result(ink_delete_ops(&left), move |me, r| {
                    if r.is_err() {
                        me.status("Erase not saved");
                        me.0.borrow_mut().ink.eraser.forget(&left);
                        me.redraw_ink();
                    }
                });
            });
        });
    }

    /// A remote live frame: extends that peer's preview and draws the new part.
    pub(super) fn on_live(&self, c: LiveStrokeChunk) {
        let (gen, mine) = {
            let s = self.0.borrow();
            (s.fetch_gen, s.peer == c.peer)
        };
        if mine {
            return;
        }
        let new: Vec<(f64, f64)> = c
            .points
            .iter()
            .map(|p| (f64::from(p.x), f64::from(p.y)))
            .filter(|p| p.0.is_finite() && p.1.is_finite())
            .collect();
        let tail = {
            let mut s = self.0.borrow_mut();
            let key = (c.peer, c.stroke_id);
            if !s.ink.previews.contains_key(&key) && s.ink.previews.len() >= MAX_PREVIEWS {
                return;
            }
            let pv = s.ink.previews.entry(key).or_insert(Preview {
                points: Vec::new(),
                seen: 0.0,
                done_gen: None,
            });
            pv.seen = now();
            if c.done {
                pv.done_gen = Some(gen);
            }
            let room = MAX_PREVIEW_POINTS.saturating_sub(pv.points.len());
            let new = &new[..new.len().min(room)];
            let mut tail: Vec<(f64, f64)> = pv.points.last().copied().into_iter().collect();
            tail.extend(new);
            pv.points.extend_from_slice(new);
            tail
        };
        let Some(&(x, y)) = tail.last() else { return };
        let target = {
            let s = self.0.borrow();
            s.boxes
                .iter()
                .position(|b| b.contains(Point::new(x, y)))
                .and_then(|i| Some((s.pages.get(i)?.id.clone(), s.boxes[i])))
        };
        if let Some((page, b)) = target {
            if let Some(ctx) = self.ink_ctx(&page) {
                let local: Vec<(f64, f64)> = tail
                    .iter()
                    .map(|p| (p.0 - b.min.x, p.1 - b.min.y))
                    .collect();
                draw_polyline(&ctx, &local, PEN_WIDTH, &colour(c.peer));
            }
        }
    }

    /// Drops finished previews once a fetch that started after their `done` frame (`gen`)
    /// brought in a stroke this tab did not have, and any preview silent for 5 s. Returns
    /// whether any went (and marks the ink for repainting).
    pub(super) fn drop_previews(&self, gen: Option<u64>, new_stroke: bool) -> bool {
        let t = now();
        let mut s = self.0.borrow_mut();
        let before = s.ink.previews.len();
        let saved =
            |p: &Preview| new_stroke && gen.is_some_and(|g| p.done_gen.is_some_and(|d| d < g));
        s.ink
            .previews
            .retain(|_, p| t - p.seen <= PREVIEW_TTL_MS && !saved(p));
        let gone = s.ink.previews.len() != before;
        s.ink.dirty |= gone;
        gone
    }
}
