use super::AppThemeMode;
use crate::{
    canvas_view::wheel_zoom_factor,
    scene::fit_camera,
    theme::{hex, palette},
};
use cboard_canvas::{Camera, Point as World};
use cboard_graph_layout::{node_radius, ForceLayout, GraphSkeletonEdge, GraphSkeletonNode};
use gpui_kit::{
    bounds, canvas, div, fill, font, point, px, size, App, Bounds, ContentMask, Context,
    EventEmitter, InteractiveElement as _, IntoElement, MouseButton, MouseDownEvent,
    MouseMoveEvent, ParentElement as _, PathBuilder, Pixels, Point, Render, ScrollEvent,
    Styled as _, TextAlign, TextRun, Window,
};
use std::{cell::Cell, collections::HashSet, rc::Rc};

pub(super) struct Pick(pub Option<String>);
pub(super) struct Plot {
    pub layout: ForceLayout,
    nodes: Vec<GraphSkeletonNode>,
    camera: Camera,
    bounds: Rc<Cell<Bounds<Pixels>>>,
    auto_fit: bool,
    drag: Option<(World, Option<usize>)>,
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
            selected: None,
            neighbors: HashSet::new(),
            focus: None,
            mode,
        }
    }
    pub fn sync(
        &mut self,
        nodes: Vec<GraphSkeletonNode>,
        edges: &[GraphSkeletonEdge],
        selection: Option<&str>,
    ) {
        let drag_id = self
            .drag
            .and_then(|(_, i)| i)
            .map(|i| self.layout.ids[i].clone());
        let focus_id = self.focus.map(|i| self.layout.ids[i].clone());
        if !self.layout.is_empty() {
            self.auto_fit = false;
        }
        self.layout.sync(&nodes, edges);
        self.focus = focus_id.and_then(|id| self.layout.index_of(&id));
        if let Some(id) = drag_id {
            self.drag = self
                .layout
                .index_of(&id)
                .map(|i| (self.drag.unwrap().0, Some(i)));
        }
        self.nodes = nodes;
        self.select(selection.and_then(|id| self.layout.index_of(id)));
    }
    fn select(&mut self, i: Option<usize>) {
        self.selected = i;
        self.neighbors = i.map(|i| self.layout.neighborhood(i)).unwrap_or_default();
    }
    pub fn include(&mut self, d: &cboard_graph_layout::GraphNodeDetail) {
        let mut edges: Vec<_> = self
            .layout
            .edges
            .iter()
            .map(|&(a, b)| GraphSkeletonEdge {
                id: String::new(),
                from: self.layout.ids[a].clone(),
                to: self.layout.ids[b].clone(),
                edge_type: String::new(),
                lifecycle: String::new(),
            })
            .collect();
        edges.extend(d.edges.iter().map(|e| GraphSkeletonEdge {
            id: e.id.clone(),
            from: e.from.clone(),
            to: e.to.clone(),
            edge_type: e.edge_type.clone(),
            lifecycle: e.lifecycle.clone(),
        }));
        self.nodes.push(GraphSkeletonNode {
            id: d.id.clone(),
            node_type: d.node_type.clone(),
            title: d.title.clone(),
            status: d.status.clone(),
            layer: d.layer.clone(),
            lifecycle: d.lifecycle.clone(),
            revision: d.revision,
            graph_revision: d.graph_revision,
            derivation: d.derivation.clone(),
            namespace: String::new(),
        });
        self.layout.sync(&self.nodes, &edges);
        self.jump(&d.id);
    }
    pub fn jump(&mut self, id: &str) {
        let i = self.layout.index_of(id);
        self.select(i);
        self.focus = i;
        self.frame();
    }
    pub fn fit(&mut self) {
        self.focus = None;
        self.auto_fit = true;
        self.frame();
    }
    fn frame(&mut self) {
        let b = self.bounds.get();
        let w = f64::from(f32::from(b.size.width));
        let h = f64::from(f32::from(b.size.height));
        if w <= 0. || h <= 0. {
            return;
        }
        if let Some(i) = self.focus {
            self.auto_fit = false;
            let at = self.layout.pos[i];
            let z = self.camera.zoom().max(1.);
            self.camera = Camera::new(World::new(at.x - w / (2. * z), at.y - h / (2. * z)), z);
        } else if self.auto_fit {
            self.camera = fit_camera(self.layout.bounds(1.), w, h, 42.);
        }
    }
    fn local(&self, p: Point<Pixels>) -> World {
        let v = p - self.bounds.get().origin;
        World::new(f32::from(v.x).into(), f32::from(v.y).into())
    }
    fn start(&mut self, p: World) {
        self.focus = None;
        self.auto_fit = false;
        let i = self
            .layout
            .hit_test(self.camera.screen_to_world(p), self.camera.zoom(), 1.);
        self.drag = Some((p, i));
        self.select(i);
    }
    fn motion(&mut self, p: World) {
        if let Some((prev, i)) = self.drag {
            if let Some(i) = i {
                self.layout.set_position(i, self.camera.screen_to_world(p));
                self.layout.reheat(0.25);
            } else {
                self.camera.pan_by(p.x - prev.x, p.y - prev.y);
            }
            self.drag = Some((p, i));
        }
    }
    fn paint(&self, b: Bounds<Pixels>, window: &mut Window, cx: &mut App) {
        let p = palette(self.mode);
        let z = self.camera.zoom();
        let coords: Vec<_> = self
            .layout
            .pos
            .iter()
            .map(|&pos| {
                let s = self.camera.world_to_screen(pos);
                b.origin + point(px(s.x as f32), px(s.y as f32))
            })
            .collect();
        let mut lines = PathBuilder::stroke(px(1.));
        let mut highlight = PathBuilder::stroke(px(1.8));
        for &(a, c) in &self.layout.edges {
            let pen = if self.selected == Some(a) || self.selected == Some(c) {
                &mut highlight
            } else {
                &mut lines
            };
            pen.move_to(coords[a]);
            pen.line_to(coords[c]);
        }
        if let Ok(path) = lines.build() {
            window.paint_path(
                path,
                p.border_strong
                    .opacity(if self.selected.is_some() { 0.18 } else { 0.7 }),
            );
        }
        if let Ok(path) = highlight.build() {
            window.paint_path(path, p.accent);
        }
        let mut labels = Vec::new();
        for (i, &at) in coords.iter().enumerate() {
            let r = px((node_radius(self.layout.degrees[i], 1.) * z).max(2.) as f32);
            let selected = self.selected == Some(i);
            let related = selected || self.neighbors.contains(&i);
            let color = self.layout.groups[i].color(self.mode.is_dark());
            let color = hex(u32::from_str_radix(&color[1..], 16).unwrap_or_default());
            let circle =
                |r| fill(bounds(at - point(r, r), size(r * 2., r * 2.)), color).corner_radii(r);
            if selected {
                window.paint_quad(
                    fill(
                        bounds(
                            at - point(r + px(4.), r + px(4.)),
                            size(r * 2. + px(8.), r * 2. + px(8.)),
                        ),
                        p.text,
                    )
                    .corner_radii(r + px(4.)),
                );
            }
            let mut quad = circle(r);
            if self.selected.is_some() && !related {
                quad.background = color.opacity(0.2).into();
            }
            window.paint_quad(quad);
            if b.contains(&at)
                && (related
                    || (self.selected.is_none()
                        && self
                            .layout
                            .should_show_label(i, z, 0.4, None, &self.neighbors, false)))
                && (selected || labels.len() < 50)
            {
                labels.push((i, at + point(r + px(4.), px(-8.))));
            }
        }
        for (i, at) in labels {
            let title: String = self.nodes[i].display_title().chars().take(40).collect();
            let run = TextRun {
                len: title.len(),
                font: font("Segoe UI"),
                color: p.text,
                background_color: Some(p.bg_app),
                underline: None,
                strikethrough: None,
            };
            let line = window
                .text_system()
                .shape_line(title.into(), px(12.), &[run], None);
            let _ = line.paint(at, px(16.), TextAlign::Left, None, window, cx);
        }
    }
}
impl Render for Plot {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let pinned = self.drag.and_then(|(_, i)| i);
        if self.layout.step(pinned) {
            window.request_animation_frame();
        }
        self.frame();
        let rect = self.bounds.clone();
        let view = cx.entity();
        div()
            .id("graph-plot")
            .size_full()
            .overflow_hidden()
            .bg(palette(self.mode).bg_app)
            .on_scroll(cx.listener(|this, e: &ScrollEvent, _, cx| {
                if let Some(f) = wheel_zoom_factor(e.delta) {
                    this.focus = None;
                    this.auto_fit = false;
                    this.camera.zoom_at(this.local(e.position), f);
                    cx.notify();
                }
            }))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, e: &MouseDownEvent, _, cx| {
                    this.start(this.local(e.position));
                    cx.emit(Pick(this.selected.map(|i| this.layout.ids[i].clone())));
                    cx.notify();
                }),
            )
            .on_mouse_move(cx.listener(|this, e: &MouseMoveEvent, _, cx| {
                if this.drag.is_some() {
                    this.motion(this.local(e.position));
                    cx.notify();
                }
            }))
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|this, _, _, _| this.drag = None),
            )
            .on_mouse_up_out(
                MouseButton::Left,
                cx.listener(|this, _, _, _| this.drag = None),
            )
            .child(
                canvas(
                    |_, _, _| (),
                    move |b, _, window, cx| {
                        if rect.replace(b) != b {
                            window.request_animation_frame();
                        }
                        window.with_content_mask(Some(ContentMask { bounds: b }), |window| {
                            view.update(cx, |plot, cx| plot.paint(b, window, cx))
                        });
                    },
                )
                .size_full(),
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
        plot.start(at);
        assert_eq!(plot.selected, Some(0));
        assert_eq!(plot.neighbors, HashSet::from([0, 1]));
        let end = World::new(at.x + 25., at.y + 21.);
        plot.motion(end);
        plot.sync(nodes.clone(), &edges, Some("a"));
        assert_eq!(plot.drag, Some((end, Some(0))));
        plot.layout.step(Some(0));
        assert_eq!(plot.layout.pos[0], plot.camera.screen_to_world(end));
        plot.start(World::new(-500., -500.));
        plot.motion(World::new(-460., -500.));
        let pan = plot.camera.world_to_screen(plot.layout.pos[0]);
        assert!((pan.x - end.x - 40.).abs() < 1e-6);
        let anchor = plot.camera.screen_to_world(pan);
        plot.camera.zoom_at(pan, 1.5);
        let before = plot.camera;
        plot.sync(nodes, &edges, Some("a"));
        assert_eq!(plot.camera, before);
        assert_eq!(plot.camera.screen_to_world(pan), anchor);
        plot.jump("b");
        assert_eq!(plot.selected, Some(1));
        let center = plot.camera.world_to_screen(plot.layout.pos[1]);
        assert!((center.x - 400.).abs() < 1e-6);
    }
}
