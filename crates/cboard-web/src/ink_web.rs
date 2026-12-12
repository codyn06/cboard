//! Pen, eraser and live previews over each notes page (#284). One `<canvas class="ink">` per
//! page sits above the text; it takes pointer input only while the pen or eraser is active (a
//! class on the scroll area switches it, see `index.html`). Geometry lives in
//! `cboard_canvas::ink` and the stroke model in `crate::notes`; this file only touches the DOM.

use super::{colour, doc, now, Notes, TAG_EPHEMERAL};
use crate::notes::{
    default_pen, ink_create_ops, ink_delete_ops, still_present, stroke_meta, Eraser, Page,
};
use crate::web::window;
use cboard_canvas::ink::{
    cap_points, epsilon, erase_hits, pick_anchor, smooth, width_at, LiveSender, Sample, ERASER_TOL,
    MAX_STROKE_POINTS, PEN_COLOR, PEN_WIDTH, SMOOTH_STEPS,
};
use cboard_canvas::{Aabb, Point};
use cboard_core::ink::InkPoint;
use cboard_core::presence::{Ephemeral, LiveStrokeChunk};
use cboard_core::scene::PageTemplate;
use std::collections::HashMap;
use wasm_bindgen::{JsCast, JsValue};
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
    Eraser,
}

impl Tool {
    pub(super) fn parse(s: &str) -> Option<Self> {
        match s {
            "text" => Some(Self::Text),
            "pen" => Some(Self::Pen),
            "eraser" => Some(Self::Eraser),
            _ => None,
        }
    }

    fn as_str(self) -> &'static str {
        match self {
            Self::Text => "text",
            Self::Pen => "pen",
            Self::Eraser => "eraser",
        }
    }
}

/// The stroke being drawn: page-local samples.
struct Drawing {
    pointer: i32,
    page: String,
    samples: Vec<Sample>,
    sender: LiveSender,
    id: [u8; 16],
}

/// Another client's stroke in progress, in world coordinates.
struct Preview {
    points: Vec<(f64, f64)>,
    seen: f64,
    /// `fetch_gen` when its `done` frame came; the first fetch after that replaces it.
    done_gen: Option<u64>,
}

#[derive(Default)]
pub(super) struct InkState {
    pub(super) tool: Tool,
    drawing: Option<Drawing>,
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
    /// Forgets everything tied to the notebook being left.
    pub(super) fn reset(&mut self) {
        self.drawing = None;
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
fn samples_of(ev: &PointerEvent, rect: &web_sys::DomRect) -> Vec<Sample> {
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
                get_f64(e, "clientX")? - rect.left(),
                get_f64(e, "clientY")? - rect.top(),
                if p > 0.0 { p } else { 0.5 },
            ))
        })
        .collect()
}

fn draw_samples(ctx: &CanvasRenderingContext2d, s: &[Sample], base: f64, color: &str) {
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
                    Point::new(r.left() - pr.left(), r.top() - pr.top()),
                    r.bottom() - pr.top(),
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
    ) -> Vec<(String, Vec<Sample>, f64, String)> {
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
            for (_, samples, w, color) in self.placed_strokes(&page, &rects) {
                draw_samples(&ctx, &samples, w, &color);
            }
            let s = self.0.borrow();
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
                draw_samples(&ctx, &d.samples, PEN_WIDTH, PEN_COLOR);
            }
        }
        self.0.borrow_mut().ink.drawn.extend(drawn);
    }

    /// Marks every page for repainting and repaints.
    fn redraw_ink(&self) {
        self.0.borrow_mut().ink.dirty = true;
        self.draw_ink();
    }

    /// Switches the tool. Pen and eraser need edit rights and a complete read; switching to
    /// them blurs the text so no caret frames share the socket with live strokes.
    pub(super) fn set_tool(&self, tool: Tool) {
        if tool != Tool::Text && !self.ink_allowed() {
            self.status(if self.0.borrow().truncated {
                "Notebook too large for ink (over 2000 scene rows)"
            } else {
                "Read only"
            });
            return;
        }
        // An explicit choice: the first-page default never overrides it.
        self.0.borrow_mut().tool_defaulted = true;
        self.apply_tool(tool);
    }

    /// Switches to `tool` (already allowed) without recording a user choice.
    fn apply_tool(&self, tool: Tool) {
        self.abort_stroke();
        self.end_erase(true);
        self.0.borrow_mut().ink.tool = tool;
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
            self.0.borrow_mut().ink.tool = Tool::Text;
            self.redraw_ink();
        }
        let (root, tool) = {
            let s = self.0.borrow();
            (s.root.clone(), s.ink.tool)
        };
        root.set_class_name(&format!("pages tool-{}", tool.as_str()));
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

    /// Pointer input on an ink overlay (pen or eraser mode only).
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
        match (tool, kind.as_str()) {
            (Tool::Pen, "pointerdown") => {
                if self.0.borrow().ink.drawing.is_some() {
                    return; // A second pointer (a palm) never ends the stroke being drawn.
                }
                let samples = samples_of(ev, &rect);
                let mut sender = LiveSender::new();
                sender.push(&samples);
                self.0.borrow_mut().ink.drawing = Some(Drawing {
                    pointer: ev.pointer_id(),
                    page: page.clone(),
                    samples,
                    sender,
                    id: stroke_id(),
                });
                self.draw_local_tail(&page, 1);
                self.start_pump();
            }
            (Tool::Pen, "pointermove") => {
                let new = samples_of(ev, &rect);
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
            (Tool::Pen, "pointerup") => self.finish_stroke(ev.pointer_id()),
            (Tool::Pen, _) => {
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
                self.erase_at(&page, &samples_of(ev, &rect));
            }
            (Tool::Eraser, "pointermove") => {
                if self.0.borrow().ink.erasing {
                    self.erase_at(&page, &samples_of(ev, &rect));
                }
            }
            (Tool::Eraser, _) => self.end_erase(true),
            (Tool::Text, _) => {}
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
            draw_samples(&ctx, &d.samples[from..], PEN_WIDTH, PEN_COLOR);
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

    /// Pen-up: the last live frames, then smooth → cap → anchor → meta → one POST.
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
        let Some(meta) = stroke_meta(&samples, PEN_WIDTH, PEN_COLOR, anchor) else {
            return;
        };
        let ops = ink_create_ops(&page.id, page.layers.first().map(String::as_str), meta);
        self.post_result(ops, |me, r| {
            if r.is_err() {
                me.status("Stroke not saved");
            }
        });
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
                    .map(|(id, s, w, _)| (id.as_str(), s.as_slice(), *w)),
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
