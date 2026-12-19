use super::AppThemeMode;
use crate::{
    scene::fit_camera,
    theme::{hex, palette},
};
use cboard_canvas::{Camera, Point as World};
use cboard_graph_layout::{
    is_archived_node, is_superseded_node, node_radius, ForceLayout, GraphSkeletonEdge,
    GraphSkeletonNode, KindGroup,
};
use gpui_kit::{
    assets::IconName as AssetIcon,
    bounds, canvas,
    component::{
        button::{Button, ButtonVariants as _},
        Icon, Sizable as _,
    },
    div, fill, font, point, px, quad, size, App, BorderStyle, Bounds, ContentMask, Context,
    CursorStyle, DispatchPhase, EventEmitter, Hsla, InteractiveElement as _, IntoElement,
    MouseButton, MouseDownEvent, MouseMoveEvent, ParentElement as _, PathBuilder, PinchEvent,
    Pixels, Point, Render, ScrollDelta, ScrollEvent, StatefulInteractiveElement as _, Styled as _,
    TextAlign, TextRun, Window,
};
use std::{cell::Cell, cmp::Reverse, collections::HashSet, rc::Rc};

pub(super) struct Pick(pub Option<String>);
pub const BASE_NODE_SIZE_MULTIPLIER: f64 = 2.0;
const NODE_DRAG_THRESHOLD: f64 = 4.0;
const BACKGROUND_CLICK_THRESHOLD: f64 = 5.0;

#[derive(Debug, Copy, Clone)]
struct Drag {
    start: World,
    last: World,
    node: Option<usize>,
    button: MouseButton,
    moved: bool,
}

pub(super) struct Plot {
    pub layout: ForceLayout,
    nodes: Vec<GraphSkeletonNode>,
    camera: Camera,
    bounds: Rc<Cell<Bounds<Pixels>>>,
    auto_fit: bool,
    drag: Option<Drag>,
    hovered: Option<usize>,
    dashed_edges: Vec<bool>,
    pub search_matches: HashSet<String>,
    pub arrows: bool,
    pub label_threshold: f64,
    pub node_size_scale: f64,
    selected: Option<usize>,
    neighbors: HashSet<usize>,
    focus: Option<usize>,
    pub mode: AppThemeMode,
}
impl EventEmitter<Pick> for Plot {}
impl Plot {
    pub fn new(mode: AppThemeMode) -> Self {
        Self {
            layout: ForceLayout::default(),
            nodes: vec![],
            camera: Camera::new(World::new(0., 0.), 1.),
            bounds: Default::default(),
            auto_fit: true,
            drag: None,
            hovered: None,
            dashed_edges: Vec::new(),
            search_matches: HashSet::new(),
            arrows: false,
            label_threshold: 0.60,
            node_size_scale: 1.0,
            selected: None,
            neighbors: HashSet::new(),
            focus: None,
            mode,
        }
    }
    #[cfg(test)]
    pub fn sync(
        &mut self,
        nodes: Vec<GraphSkeletonNode>,
        edges: &[GraphSkeletonEdge],
        selection: Option<&str>,
    ) {
        self.sync_with_layout(nodes, edges, selection, false);
    }

    pub fn sync_with_layout(
        &mut self,
        nodes: Vec<GraphSkeletonNode>,
        edges: &[GraphSkeletonEdge],
        selection: Option<&str>,
        full_layout: bool,
    ) {
        let drag_id = self
            .drag
            .and_then(|drag| drag.node)
            .map(|i| self.layout.ids[i].clone());
        let was_empty = self.layout.is_empty();
        // Live snapshots must never resume camera tracking after an explicit jump.
        if !was_empty {
            self.auto_fit = false;
        }
        self.layout.sync(&nodes, edges);
        self.layout.set_node_scale(self.effective_node_scale());
        if (full_layout || was_empty) && !nodes.is_empty() {
            self.layout.converge_full();
            if was_empty {
                self.auto_fit = true;
            }
        } else if self.layout.is_active() {
            self.layout
                .warm_start(if nodes.len() > 250 { 130 } else { 180 });
            self.layout.resolve_collisions(None, 4, 1.0);
        }
        self.focus = None;
        self.hovered = None;
        let ids: HashSet<_> = nodes.iter().map(|node| node.id.as_str()).collect();
        self.dashed_edges = edges
            .iter()
            .filter(|edge| {
                edge.from != edge.to
                    && ids.contains(edge.from.as_str())
                    && ids.contains(edge.to.as_str())
            })
            .map(|edge| matches!(edge.edge_type.as_str(), "contradicts" | "supersedes"))
            .collect();
        if let Some(id) = drag_id {
            self.drag = self
                .layout
                .index_of(&id)
                .zip(self.drag)
                .map(|(i, drag)| Drag {
                    node: Some(i),
                    ..drag
                });
        }
        self.nodes = nodes;
        self.select(selection.and_then(|id| self.layout.index_of(id)));
    }
    pub fn clear_selection(&mut self) {
        self.select(None);
    }
    fn select(&mut self, i: Option<usize>) {
        self.selected = i;
        self.neighbors = i.map(|i| self.layout.neighborhood(i)).unwrap_or_default();
    }
    pub fn jump(&mut self, id: &str) {
        let i = self.layout.index_of(id);
        self.select(i);
        self.focus = i;
        self.frame();
    }
    pub fn center_on(&mut self, id: &str) {
        if let Some(i) = self.layout.index_of(id) {
            self.focus = Some(i);
            self.frame();
        }
    }
    pub fn fit(&mut self) {
        self.focus = None;
        self.auto_fit = true;
        self.frame();
    }
    pub fn zoom_in(&mut self) {
        self.zoom_center(1.25);
    }
    pub fn zoom_out(&mut self) {
        self.zoom_center(0.8);
    }
    pub fn zoom_reset(&mut self) {
        self.zoom_center(1. / self.camera.zoom());
    }
    pub fn zoom_percent(&self) -> i64 {
        (self.camera.zoom() * 100.).round() as i64
    }
    pub fn viewport_height(&self) -> f32 {
        f32::from(self.bounds.get().size.height)
    }
    pub fn rerun_layout(&mut self) {
        self.layout.set_node_scale(self.effective_node_scale());
        self.layout.reheat(1.);
    }
    pub fn set_node_size_scale(&mut self, scale: f64) {
        self.node_size_scale = scale.clamp(0.5, 2.0);
        self.layout.set_node_scale(self.effective_node_scale());
        if !self.layout.is_empty() {
            let pinned = self.drag.and_then(|drag| drag.node);
            self.layout.resolve_collisions(pinned, 4, 1.0);
        }
    }
    pub fn effective_node_scale(&self) -> f64 {
        self.node_size_scale * BASE_NODE_SIZE_MULTIPLIER
    }
    fn frame(&mut self) {
        let b = self.bounds.get();
        let w = f64::from(f32::from(b.size.width));
        let h = f64::from(f32::from(b.size.height));
        if w <= 0. || h <= 0. {
            return;
        }
        if let Some(i) = self.focus.take() {
            self.auto_fit = false;
            let at = self.layout.pos[i];
            let z = self.camera.zoom().max(0.95);
            self.camera = Camera::new(World::new(at.x - w / (2. * z), at.y - h / (2. * z)), z);
        } else if self.auto_fit {
            self.camera = fit_camera(self.layout.bounds(self.effective_node_scale()), w, h, 56.);
            self.auto_fit = self.layout.is_empty();
        }
    }
    fn local(&self, p: Point<Pixels>) -> World {
        let v = p - self.bounds.get().origin;
        World::new(f32::from(v.x).into(), f32::from(v.y).into())
    }
    fn hit(&self, point: World) -> Option<usize> {
        self.layout.hit_test(
            self.camera.screen_to_world(point),
            self.camera.zoom(),
            self.effective_node_scale(),
        )
    }

    fn start(&mut self, point: World, button: MouseButton) {
        if self.drag.is_some() {
            return;
        }
        self.focus = None;
        self.auto_fit = false;
        let node = if button == MouseButton::Left {
            self.hit(point)
        } else {
            None
        };
        self.hovered = node;
        self.drag = Some(Drag {
            start: point,
            last: point,
            node,
            button,
            moved: false,
        });
    }

    fn motion(&mut self, point: World) -> bool {
        let Some(mut drag) = self.drag else {
            let hovered = self.hit(point);
            return std::mem::replace(&mut self.hovered, hovered) != hovered;
        };
        let distance = (point.x - drag.start.x).hypot(point.y - drag.start.y);
        let threshold = if drag.node.is_some() {
            NODE_DRAG_THRESHOLD
        } else {
            BACKGROUND_CLICK_THRESHOLD
        };
        if !drag.moved && distance < threshold && drag.button == MouseButton::Left {
            return false;
        }
        drag.moved = true;
        if let Some(i) = drag.node {
            self.layout
                .set_position(i, self.camera.screen_to_world(point));
            self.layout.reheat(0.18);
        } else {
            self.camera
                .pan_by(point.x - drag.last.x, point.y - drag.last.y);
        }
        drag.last = point;
        self.drag = Some(drag);
        true
    }

    fn release(&mut self, point: World, button: MouseButton, inside: bool) -> Option<Pick> {
        let drag = self.drag.filter(|drag| drag.button == button)?;
        self.drag = None;
        self.hovered = if inside { self.hit(point) } else { None };
        let distance = (point.x - drag.start.x).hypot(point.y - drag.start.y);
        let threshold = if drag.node.is_some() {
            NODE_DRAG_THRESHOLD
        } else {
            BACKGROUND_CLICK_THRESHOLD
        };
        if !inside || button != MouseButton::Left || drag.moved || distance >= threshold {
            return None;
        }
        self.select(drag.node);
        Some(Pick(self.selected.map(|i| self.layout.ids[i].clone())))
    }

    /// A wheel, or a Windows and Linux precision touchpad's Ctrl + wheel pinch, zooms about the
    /// pointer. Returns whether the view changed.
    fn wheel(&mut self, e: &ScrollEvent) -> bool {
        let delta = match e.delta {
            ScrollDelta::Pixels(p) => f64::from(f32::from(p.y)),
            ScrollDelta::Lines(p) => f64::from(p.y) * 16.,
        };
        if !delta.is_finite() || delta == 0. {
            return false;
        }
        let f = (delta * 0.0015).clamp(-4., 4.).exp();
        self.zoom_at(self.local(e.position), f);
        true
    }

    /// A trackpad pinch (macOS magnify) zooms about its centre.
    fn pinch(&mut self, e: &PinchEvent) -> bool {
        let Some(f) = crate::canvas_view::pinch_zoom_factor(e.delta) else {
            return false;
        };
        self.zoom_at(self.local(e.position), f);
        true
    }

    fn zoom_center(&mut self, factor: f64) {
        let b = self.bounds.get();
        self.zoom_at(
            World::new(
                f64::from(f32::from(b.size.width)) * 0.5,
                f64::from(f32::from(b.size.height)) * 0.5,
            ),
            factor,
        );
    }

    fn zoom_at(&mut self, anchor: World, factor: f64) {
        self.focus = None;
        self.auto_fit = false;
        self.camera.zoom_at(anchor, factor);
        self.hovered = self.hit(anchor);
    }
    fn paint(&self, bounds: Bounds<Pixels>, window: &mut Window, cx: &mut App) {
        let dark = self.mode.is_dark();
        let zoom = self.camera.zoom();
        let background = graph_background(dark);
        let border = hex(if dark { 0x1a1a1e } else { 0xffffff });
        let ring = hex(if dark { 0x93c5fd } else { 0x1d4ed8 });
        let match_ring = hex(if dark { 0xfbbf24 } else { 0xd97706 });
        let text = hex(if dark { 0xe5e7eb } else { 0x0f172a });
        let focus = self.hovered.or(self.selected);
        let hover_neighbors = self.hovered.map(|i| self.layout.neighborhood(i));
        let neighbors = hover_neighbors.as_ref().unwrap_or(&self.neighbors);
        let effective_scale = self.effective_node_scale();
        let coords: Vec<_> = self
            .layout
            .pos
            .iter()
            .map(|&pos| {
                let screen = self.camera.world_to_screen(pos);
                bounds.origin + point(px(screen.x as f32), px(screen.y as f32))
            })
            .collect();
        let radii: Vec<_> = self
            .layout
            .degrees
            .iter()
            .map(|&degree| px((node_radius(degree, effective_scale) * zoom).max(2.5) as f32))
            .collect();

        let edge_view = bounds.dilate(px(80.));
        for active in [false, true] {
            let alpha = if active {
                0.88
            } else if focus.is_some() {
                0.06
            } else {
                0.45
            };
            let color = hex(match (dark, active) {
                (true, true) => 0x60a5fa,
                (false, true) => 0x2563eb,
                (true, false) => 0x484852,
                (false, false) => 0xcbd5e1,
            })
            .opacity(alpha);
            let mut lines = PathBuilder::stroke(px(if active { 1.6 } else { 1. }));
            let mut arrows = PathBuilder::fill();
            for (index, &(a, b)) in self.layout.edges.iter().enumerate() {
                if focus.is_some_and(|i| i == a || i == b) != active {
                    continue;
                }
                let (start, end) = (coords[a], coords[b]);
                if !edge_view.intersects(&Bounds::from_corners(start.min(&end), start.max(&end))) {
                    continue;
                }
                let delta = end - start;
                let length = f32::from(delta.x).hypot(f32::from(delta.y));
                if length <= f32::EPSILON {
                    continue;
                }
                let direction = delta / length;
                if self.dashed_edges[index] {
                    // Cap tessellation work for very long, mostly offscreen edges.
                    if length <= 1600. {
                        for offset in (0..length.ceil() as usize).step_by(7) {
                            lines.move_to(start + direction * offset as f32);
                            lines.line_to(start + direction * (offset as f32 + 4.).min(length));
                        }
                    } else {
                        lines.move_to(start);
                        lines.line_to(end);
                    }
                } else {
                    lines.move_to(start);
                    lines.line_to(end);
                }
                let radius = f32::from(radii[b]);
                if self.arrows && length > radius + 8. {
                    let tip = end - direction * (radius + 2.);
                    let back = tip - direction * if active { 7.5 } else { 5.5 };
                    let side = point(-direction.y, direction.x) * if active { 3.2 } else { 2.4 };
                    arrows.move_to(tip);
                    arrows.line_to(back + side);
                    arrows.line_to(back - side);
                    arrows.close();
                }
            }
            if let Ok(path) = lines.build() {
                window.paint_path(path, color);
            }
            if let Ok(path) = arrows.build() {
                window.paint_path(path, color);
            }
        }

        let mut labels = Vec::new();
        for (i, (&at, &radius)) in coords.iter().zip(&radii).enumerate() {
            if !bounds.dilate(radius + px(20.)).contains(&at) {
                continue;
            }
            let focused = focus == Some(i);
            let selected = self.selected == Some(i);
            let near = neighbors.contains(&i);
            let matched = self.search_matches.contains(&self.nodes[i].id);
            let alpha = if focused || selected || near {
                1.
            } else if focus.is_none() {
                0.96
            } else {
                0.18
            };
            let group = self.layout.groups[i];
            let color = kind_color(group, dark);
            if focused || selected {
                let halo_radius = radius + px(5.);
                window.paint_quad(quad(
                    bounds_at(at, halo_radius),
                    halo_radius,
                    ring.opacity(0.),
                    px(1.8),
                    ring.opacity(if focused { 0.28 } else { 0.18 }),
                    BorderStyle::Solid,
                ));
            } else if is_superseded_node(&self.nodes[i]) || is_archived_node(&self.nodes[i]) {
                let inactive_radius = radius + px(3.);
                window.paint_quad(quad(
                    bounds_at(at, inactive_radius),
                    inactive_radius,
                    ring.opacity(0.),
                    px(1.2),
                    hex(if dark { 0x888894 } else { 0x64748b }).opacity(alpha * 0.75),
                    BorderStyle::Dashed,
                ));
            }
            window.paint_quad(quad(
                bounds_at(at, radius),
                radius,
                color.opacity(alpha),
                px(if focused || selected { 2.2 } else { 1. }),
                (if focused || selected {
                    ring
                } else if matched {
                    match_ring
                } else {
                    border
                })
                .opacity(alpha),
                BorderStyle::Solid,
            ));
            if selected
                || self.layout.should_show_label(
                    i,
                    zoom,
                    self.label_threshold,
                    focus,
                    neighbors,
                    matched,
                )
            {
                let priority = if focused || selected {
                    0
                } else if matched {
                    1
                } else if near {
                    2
                } else {
                    3
                };
                labels.push((priority, Reverse(self.layout.degrees[i]), i));
            }
        }
        labels.sort_unstable();
        let mut placed: Vec<Bounds<Pixels>> = Vec::new();
        for (priority, _, i) in labels {
            if placed.len() >= 80 {
                break;
            }
            let at = coords[i];
            let title = truncate_label(self.nodes[i].display_title());
            let font_size = px(if priority == 0 { 12. } else { 11. });
            let opacity = if priority < 3 {
                1.
            } else {
                (0.7 + zoom as f32 * 0.35).min(1.)
            };
            let run = TextRun {
                len: title.len(),
                font: font("Segoe UI"),
                color: text.opacity(opacity),
                background_color: None,
                underline: None,
                strikethrough: None,
            };
            let line = window
                .text_system()
                .shape_line(title.into(), font_size, &[run], None);
            let origin = point(at.x - line.width() * 0.5, at.y + radii[i] + px(4.));
            let panel = gpui_kit::bounds(
                origin - point(px(4.), px(1.)),
                size(line.width() + px(8.), px(17.)),
            );
            if !bounds.intersects(&panel)
                || (priority > 0 && placed.iter().any(|prior| prior.intersects(&panel)))
            {
                continue;
            }
            placed.push(panel);
            window.paint_quad(fill(panel, background.opacity(0.90)).corner_radii(px(3.)));
            let _ = line.paint(origin, px(15.), TextAlign::Left, None, window, cx);
        }
    }
}

fn graph_background(dark: bool) -> Hsla {
    hex(if dark { 0x1a1a1e } else { 0xf8fafc })
}

pub(super) fn kind_color(group: KindGroup, dark: bool) -> Hsla {
    hex(u32::from_str_radix(&group.color(dark)[1..], 16).unwrap_or_default())
}

fn bounds_at(at: Point<Pixels>, radius: Pixels) -> Bounds<Pixels> {
    bounds(at - point(radius, radius), size(radius * 2., radius * 2.))
}

fn truncate_label(title: &str) -> String {
    let mut chars = title.chars();
    let head: String = chars.by_ref().take(26).collect();
    if chars.next().is_some() {
        format!("{head}…")
    } else {
        head
    }
}

impl Render for Plot {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let pinned = self.drag.and_then(|drag| drag.node);
        if self.layout.step(pinned) {
            window.request_animation_frame();
        }
        self.frame();
        let rect = self.bounds.clone();
        let view = cx.entity();
        let mut plot = div()
            .id("graph-plot")
            .size_full()
            .overflow_hidden()
            .bg(graph_background(self.mode.is_dark()))
            .cursor(if self.drag.is_some_and(|drag| drag.moved) {
                CursorStyle::ClosedHand
            } else if self.hovered.is_some() {
                CursorStyle::PointingHand
            } else {
                CursorStyle::OpenHand
            })
            .on_scroll(cx.listener(|this, e: &ScrollEvent, _, cx| {
                if this.wheel(e) {
                    cx.notify();
                }
            }))
            .on_pinch(cx.listener(|this, e: &PinchEvent, _, cx| {
                if this.pinch(e) {
                    cx.notify();
                }
            }))
            .on_hover(cx.listener(|this, hovered: &bool, _, cx| {
                if !hovered && this.hovered.take().is_some() {
                    cx.notify();
                }
            }))
            .on_mouse_move(cx.listener(|this, e: &MouseMoveEvent, _, cx| {
                if this.drag.is_none() && this.motion(this.local(e.position)) {
                    cx.notify();
                }
            }))
            .child(
                canvas(
                    |_, _, _| (),
                    move |b, _, window, cx| {
                        if rect.replace(b) != b {
                            window.request_animation_frame();
                        }
                        let drag_view = view.downgrade();
                        window.on_mouse_event(move |event: &MouseMoveEvent, phase, _, cx| {
                            if phase != DispatchPhase::Capture {
                                return;
                            }
                            let Some(plot) = drag_view.upgrade() else {
                                return;
                            };
                            if plot.read(cx).drag.is_some() {
                                plot.update(cx, |plot, cx| {
                                    if plot.motion(plot.local(event.position)) {
                                        cx.notify();
                                    }
                                });
                            }
                        });
                        window.with_content_mask(Some(ContentMask { bounds: b }), |window| {
                            view.update(cx, |plot, cx| plot.paint(b, window, cx))
                        });
                    },
                )
                .size_full(),
            );
        for button in [MouseButton::Left, MouseButton::Middle] {
            plot = plot
                .on_mouse_down(
                    button,
                    cx.listener(move |this, e: &MouseDownEvent, _, cx| {
                        this.start(this.local(e.position), button);
                        cx.notify();
                    }),
                )
                .on_mouse_up(
                    button,
                    cx.listener(move |this, e: &gpui_kit::MouseUpEvent, _, cx| {
                        if let Some(pick) = this.release(this.local(e.position), button, true) {
                            cx.emit(pick);
                        }
                        cx.notify();
                    }),
                )
                .on_mouse_up_out(
                    button,
                    cx.listener(move |this, e: &gpui_kit::MouseUpEvent, _, cx| {
                        this.release(this.local(e.position), button, false);
                        cx.notify();
                    }),
                );
        }
        let p = palette(self.mode);
        let zoom = self.zoom_percent();
        div().relative().size_full().child(plot).child(
            div()
                .id("graph-zoom-controls")
                .absolute()
                .bottom(px(16.))
                .right(px(16.))
                .p(px(4.))
                .rounded(px(10.))
                .bg(p.surface)
                .border_1()
                .border_color(p.border)
                .shadow_md()
                .flex()
                .items_center()
                .gap(px(2.))
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_mouse_down(MouseButton::Middle, |_, _, cx| cx.stop_propagation())
                .on_scroll(|_, _, cx| cx.stop_propagation())
                .child(
                    Button::new("graph-zoom-out")
                        .small()
                        .ghost()
                        .icon(Icon::new(AssetIcon::Minus))
                        .tooltip("Zoom out")
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.zoom_out();
                            cx.notify();
                        })),
                )
                .child(
                    Button::new("graph-zoom-reset")
                        .small()
                        .ghost()
                        .label(format!("{zoom}%"))
                        .tooltip("Reset zoom to 100%")
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.zoom_reset();
                            cx.notify();
                        })),
                )
                .child(
                    Button::new("graph-zoom-in")
                        .small()
                        .ghost()
                        .icon(Icon::new(AssetIcon::Plus))
                        .tooltip("Zoom in")
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.zoom_in();
                            cx.notify();
                        })),
                )
                .child(div().w(px(1.)).h(px(16.)).mx(px(2.)).bg(p.border))
                .child(
                    Button::new("graph-fit")
                        .small()
                        .ghost()
                        .label("Fit")
                        .tooltip("Zoom to fit (Shift+1)")
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.fit();
                            cx.notify();
                        })),
                ),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    #[test]
    fn manipulate_and_refresh_without_camera_reset() {
        let mut plot = Plot::new(AppThemeMode::Light);
        plot.bounds
            .set(bounds(point(px(0.), px(0.)), size(px(800.), px(600.))));
        let nodes: Vec<GraphSkeletonNode> = serde_json::from_value(json!([
        {"id":"a","type":"decision"},{"id":"b","type":"task"},{"id":"c","type":"task"}
        ]))
        .unwrap();
        let edges: Vec<GraphSkeletonEdge> =
            serde_json::from_value(json!([{"id":"e","from":"a","to":"b","type":"implements"}]))
                .unwrap();
        plot.sync(nodes.clone(), &edges, None);
        plot.fit();
        let at = plot.camera.world_to_screen(plot.layout.pos[0]);
        plot.start(at, MouseButton::Left);
        assert_eq!(plot.selected, None);
        assert!(plot.release(at, MouseButton::Left, true).is_some());
        plot.start(at, MouseButton::Left);
        assert_eq!(plot.selected, Some(0));
        assert_eq!(plot.neighbors, HashSet::from([0, 1]));
        let before = plot.layout.pos[0];
        plot.motion(World::new(at.x + 2., at.y));
        assert_eq!(plot.layout.pos[0], before, "pointer jitter must not drag");
        let end = World::new(at.x + 25., at.y + 21.);
        plot.motion(end);
        plot.sync(nodes.clone(), &edges, Some("a"));
        assert_eq!(plot.drag.unwrap().last, end);
        assert_eq!(plot.drag.unwrap().node, Some(0));
        assert!(plot.release(end, MouseButton::Left, true).is_none());
        plot.layout.step(Some(0));
        assert_eq!(plot.layout.pos[0], plot.camera.screen_to_world(end));
        plot.start(World::new(-500., -500.), MouseButton::Left);
        plot.motion(World::new(-460., -500.));
        let pan = plot.camera.world_to_screen(plot.layout.pos[0]);
        assert!((pan.x - end.x - 40.).abs() < 1e-6);
        let anchor = plot.camera.screen_to_world(pan);
        plot.zoom_at(pan, 1.5);
        let before = plot.camera;
        plot.sync(nodes, &edges, Some("a"));
        assert_eq!(plot.camera, before);
        assert_eq!(plot.camera.screen_to_world(pan), anchor);
        plot.jump("b");
        assert_eq!(plot.selected, Some(1));
        let center = plot.camera.world_to_screen(plot.layout.pos[1]);
        assert!((center.x - 400.).abs() < 1e-6);
        let camera = plot.camera;
        plot.sync(plot.nodes.clone(), &edges, Some("b"));
        plot.layout.set_position(1, World::new(25., 30.));
        plot.frame();
        assert_eq!(plot.camera, camera);
    }

    #[test]
    fn label_threshold_node_size_and_zoom_controls() {
        let mut plot = Plot::new(AppThemeMode::Light);
        plot.bounds
            .set(bounds(point(px(0.), px(0.)), size(px(800.), px(600.))));
        let nodes: Vec<GraphSkeletonNode> = serde_json::from_value(json!([
            {"id":"hub","type":"decision","title":"Hub node"},
            {"id":"leaf","type":"task","title":"A very long task title exceeding twenty six characters"}
        ]))
        .unwrap();
        let edges: Vec<GraphSkeletonEdge> = serde_json::from_value(
            json!([{"id":"e","from":"leaf","to":"hub","type":"implements"}]),
        )
        .unwrap();
        plot.sync(nodes, &edges, None);
        plot.layout.degrees[0] = 10;
        plot.fit();

        assert_eq!(
            truncate_label("A very long task title exceeding twenty six characters"),
            "A very long task title exc…"
        );

        assert_eq!(graph_background(true), hex(0x1a1a1e));
        assert_eq!(graph_background(false), hex(0xf8fafc));
        assert!(!plot.layout.is_active());
        assert_eq!(plot.effective_node_scale(), 2.0);

        // Low threshold shows leaf at moderate zoom; high threshold suppresses it.
        assert!(plot
            .layout
            .should_show_label(1, 0.5, 0.1, None, &HashSet::new(), false));
        assert!(!plot
            .layout
            .should_show_label(1, 0.3, 0.9, None, &HashSet::new(), false));

        // Node size scale expands bounds, hit radius, and collision spacing without global reheat.
        let base_bounds = plot.layout.bounds(plot.effective_node_scale()).unwrap();
        let before_pos = plot.layout.pos.clone();
        plot.set_node_size_scale(2.0);
        assert_eq!(plot.effective_node_scale(), 4.0);
        assert_eq!(plot.layout.node_scale(), 4.0);
        assert!(!plot.layout.is_active());
        let scaled_bounds = plot.layout.bounds(plot.effective_node_scale()).unwrap();
        assert!(scaled_bounds.width() > base_bounds.width());
        let dist = (plot.layout.pos[1].x - plot.layout.pos[0].x)
            .hypot(plot.layout.pos[1].y - plot.layout.pos[0].y);
        assert!(
            dist >= node_radius(plot.layout.degrees[0], 4.0)
                + node_radius(plot.layout.degrees[1], 4.0)
                - 0.5
        );
        // If nodes were already well beyond min_dist at 1.0x, scaling up leaves them undisturbed.
        let min_dist_at_4 = node_radius(plot.layout.degrees[0], 4.0)
            + node_radius(plot.layout.degrees[1], 4.0)
            + 3.0;
        let orig_dist =
            (before_pos[1].x - before_pos[0].x).hypot(before_pos[1].y - before_pos[0].y);
        if orig_dist >= min_dist_at_4 {
            assert_eq!(plot.layout.pos, before_pos);
        }
        let edge_pt = World::new(
            plot.layout.pos[1].x + node_radius(1, 3.0),
            plot.layout.pos[1].y,
        );
        assert_eq!(
            plot.hit(plot.camera.world_to_screen(edge_pt)),
            Some(1),
            "node_size_scale should expand hit target"
        );

        // Zoom controls adjust zoom_percent and reset/fit cleanly.
        let initial_pct = plot.zoom_percent();
        plot.zoom_out();
        assert!(plot.zoom_percent() < initial_pct);
        plot.zoom_in();
        assert_eq!(plot.zoom_percent(), initial_pct);
        plot.zoom_out();
        plot.zoom_reset();
        assert_eq!(plot.zoom_percent(), 100);
        plot.fit();
        assert_eq!(plot.zoom_percent(), initial_pct);
    }

    #[test]
    fn ctrl_wheel_and_pinch_zoom_about_the_pointer_and_stay_in_range() {
        use gpui_kit::{Modifiers, TouchPhase};
        let mut plot = Plot::new(AppThemeMode::Light);
        plot.bounds
            .set(bounds(point(px(0.), px(0.)), size(px(800.), px(600.))));
        let nodes: Vec<GraphSkeletonNode> =
            serde_json::from_value(json!([{"id":"a","type":"decision","title":"A"}])).unwrap();
        plot.sync(nodes, &[], None);
        plot.zoom_reset();
        let pointer = point(px(200.), px(150.));
        let under = plot.camera.screen_to_world(plot.local(pointer));
        let ctrl_wheel = |dy: f32| ScrollEvent {
            position: pointer,
            delta: ScrollDelta::Pixels(point(px(0.), px(dy))),
            modifiers: Modifiers::control(),
            touch_phase: TouchPhase::Moved,
            source: Default::default(),
        };
        // Ctrl + wheel up zooms in, down zooms out, and the point under the pointer stays put.
        assert!(plot.wheel(&ctrl_wheel(120.)));
        assert!(plot.zoom_percent() > 100);
        let held = plot.camera.world_to_screen(under);
        let want = plot.local(pointer);
        assert!((held.x - want.x).abs() < 1e-6 && (held.y - want.y).abs() < 1e-6);
        assert!(plot.wheel(&ctrl_wheel(-240.)));
        assert!(plot.zoom_percent() < 100);
        // A pinch does the same; a zero delta changes nothing.
        let pinch = |d: f32| PinchEvent {
            position: pointer,
            delta: d,
            modifiers: Modifiers::default(),
            phase: TouchPhase::Moved,
        };
        plot.zoom_reset();
        assert!(plot.pinch(&pinch(0.2)));
        assert_eq!(plot.zoom_percent(), 120);
        assert!(plot.pinch(&pinch(-0.2)));
        assert!(plot.zoom_percent() < 120);
        assert!(!plot.pinch(&pinch(0.0)));
        assert!(!plot.wheel(&ctrl_wheel(0.)));
        // The camera's own bounds hold however long the gesture runs.
        for _ in 0..200 {
            plot.pinch(&pinch(0.5));
        }
        let top = plot.zoom_percent();
        plot.pinch(&pinch(0.5));
        assert_eq!(plot.zoom_percent(), top);
        for _ in 0..400 {
            plot.pinch(&pinch(-0.5));
        }
        assert!(plot.zoom_percent() >= 1);
    }
}
