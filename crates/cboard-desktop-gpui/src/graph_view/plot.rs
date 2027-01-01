use super::AppThemeMode;
use crate::{
    scene::fit_camera,
    theme::{hex, palette},
    touch_input::{gestures, Gesture, SLOP},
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
    div, fill, font, point,
    prelude::FluentBuilder as _,
    px, quad, size, App, BorderStyle, Bounds, ContentMask, Context, CursorStyle, DispatchPhase,
    EventEmitter, Hsla, InteractiveElement as _, IntoElement, MouseButton, MouseDownEvent,
    MouseMoveEvent, ParentElement as _, PathBuilder, PinchEvent, Pixels, Point, Render,
    ScrollDelta, ScrollEvent, ScrollSource, StatefulInteractiveElement as _, Styled as _, Task,
    TextAlign, TextRun, Window,
};
use std::{
    cell::Cell,
    cmp::Reverse,
    collections::{HashMap, HashSet},
    rc::Rc,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    },
};

pub(super) struct Pick(pub Option<String>);
pub const BASE_NODE_SIZE_MULTIPLIER: f64 = 2.0;
const NODE_DRAG_THRESHOLD: f64 = 4.0;
const BACKGROUND_CLICK_THRESHOLD: f64 = 5.0;
/// How near its centre a finger hits a small node.
const TOUCH_HIT: f64 = 22.0;

#[derive(Debug, Copy, Clone)]
struct Drag {
    start: World,
    last: World,
    node: Option<usize>,
    button: MouseButton,
    moved: bool,
}

/// A finger that moves the graph.
#[derive(Debug, Copy, Clone)]
struct Finger {
    from: World,
    last: World,
    /// The camera it found, to go back to.
    camera: Camera,
    moved: bool,
}

/// What the camera was last asked to show, to be done again on the final positions.
enum Aim {
    Fit,
    Node(String),
}

/// A layout being computed in the background.
struct Job {
    generation: u64,
    /// Set on drop, so a computation already running gives up.
    stop: Arc<AtomicBool>,
    /// The only nodes the result may place; `None` for all of them.
    moves: Option<HashSet<String>>,
    /// Dropping it cancels the computation.
    _task: Option<Task<()>>,
    /// A whole-graph layout, not only the new nodes.
    full: bool,
    /// Nothing laid out has been shown yet, so only seeds could be drawn.
    first: bool,
    /// Nodes still on their seeds.
    unsettled: HashSet<String>,
    /// Nodes the user placed since the start; the result must not move them.
    dragged: HashSet<String>,
    /// With the camera it left, to tell whether something else moved it since.
    aim: Option<(Aim, Camera)>,
}

impl Drop for Job {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

enum Work {
    Full,
    New(HashSet<usize>),
    Warm,
}

impl Work {
    fn run(self, mut layout: ForceLayout, stop: &AtomicBool) -> ForceLayout {
        let stop = || stop.load(Ordering::Relaxed);
        let ticks = if layout.len() > 250 { 130 } else { 180 };
        match self {
            Work::Full => layout.converge_full_until(&stop),
            Work::New(movable) => layout.settle_new_until(&movable, ticks, &stop),
            Work::Warm => {
                layout.warm_start_until(ticks, &stop);
                layout.resolve_collisions(None, 4, 1.0);
            }
        }
        layout
    }
}

pub(super) struct Plot {
    job: Option<Job>,
    generation: u64,
    pub layout: ForceLayout,
    pub(super) nodes: Vec<GraphSkeletonNode>,
    pub(super) camera: Camera,
    bounds: Rc<Cell<Bounds<Pixels>>>,
    pub(super) auto_fit: bool,
    drag: Option<Drag>,
    finger: Option<Finger>,
    /// Where the zoom buttons are; a finger there is theirs.
    controls: Rc<Cell<Bounds<Pixels>>>,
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
    /// The zoom buttons are then at the top, clear of the sheet over the lower half.
    pub(super) phone: bool,
}
impl EventEmitter<Pick> for Plot {}
impl Plot {
    pub fn new(mode: AppThemeMode) -> Self {
        Self {
            job: None,
            generation: 0,
            layout: ForceLayout::default(),
            nodes: vec![],
            camera: Camera::new(World::new(0., 0.), 1.),
            bounds: Default::default(),
            auto_fit: true,
            drag: None,
            finger: None,
            controls: Default::default(),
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
            phone: false,
        }
    }
    /// A layout for the shown nodes is being computed in the background.
    ///
    /// INV: `layout.ids`, edges and selection are current as soon as a sync returns; only positions
    /// arrive later, matched by node id, and never move a node the user dragged meanwhile.
    #[cfg(test)]
    pub fn is_settling(&self) -> bool {
        self.job.is_some()
    }

    #[cfg(test)]
    pub fn sync(
        &mut self,
        nodes: Vec<GraphSkeletonNode>,
        edges: &[GraphSkeletonEdge],
        selection: Option<&str>,
    ) {
        if let Some((work, layout)) = self.apply_sync(nodes, edges, selection, false) {
            self.arrive(work.run(layout, &AtomicBool::new(false)));
        }
    }

    pub fn sync_with_layout(
        &mut self,
        nodes: Vec<GraphSkeletonNode>,
        edges: &[GraphSkeletonEdge],
        selection: Option<&str>,
        full_layout: bool,
        cx: &mut Context<Self>,
    ) {
        let Some((work, layout)) = self.apply_sync(nodes, edges, selection, full_layout) else {
            return;
        };
        // Nothing to arrange: not worth a frame without the node.
        if layout.len() <= 1 {
            let aim = self.arrive(work.run(layout, &AtomicBool::new(false)));
            self.aim_again(aim);
            return;
        }
        self.spawn_job(work, layout, cx);
    }

    /// Computes the open job in the background.
    fn spawn_job(&mut self, work: Work, layout: ForceLayout, cx: &mut Context<Self>) {
        let Some(job) = self.job.as_ref() else {
            return;
        };
        let stop = job.stop.clone();
        let generation = self.generation;
        let task = cx.spawn(async move |this, cx| {
            let done = cx
                .background_executor()
                .spawn(async move { work.run(layout, &stop) })
                .await;
            let _ = this.update(cx, |plot, cx| {
                if plot.job.as_ref().map(|job| job.generation) == Some(generation) {
                    let aim = plot.arrive(done);
                    plot.aim_again(aim);
                    cx.notify();
                }
            });
        });
        if let Some(job) = self.job.as_mut() {
            job._task = Some(task);
        }
    }

    /// Updates everything but the positions at once, and says what is left to compute.
    fn apply_sync(
        &mut self,
        nodes: Vec<GraphSkeletonNode>,
        edges: &[GraphSkeletonEdge],
        selection: Option<&str>,
        full_layout: bool,
    ) -> Option<(Work, ForceLayout)> {
        if !full_layout && self.job.is_some() && self.same_graph(&nodes, edges) {
            // Restarting would compute the same thing, and a steady refresh would never finish.
            self.layout.set_node_scale(self.effective_node_scale());
            self.layout.groups = nodes.iter().map(|node| node.kind_group()).collect();
            self.dashed_edges = dashed_edges(&nodes, edges);
            self.nodes = nodes;
            self.select(selection.and_then(|id| self.layout.index_of(id)));
            return None;
        }
        let drag_id = self
            .drag
            .and_then(|drag| drag.node)
            .map(|i| self.layout.ids[i].clone());
        let hovered_id = self.hovered.and_then(|i| self.layout.ids.get(i).cloned());
        let prev_ids = self.layout.ids.clone();
        let was_empty = self.layout.is_empty();
        // Live snapshots must never resume camera tracking after an explicit jump.
        if !was_empty {
            self.auto_fit = false;
        }
        let old = self.job.take();
        let unsettled = old.as_ref().map(|job| job.unsettled.clone());
        let fresh = self
            .layout
            .resync(&nodes, edges, &unsettled.unwrap_or_default());
        self.layout.set_node_scale(self.effective_node_scale());
        let full = !nodes.is_empty()
            && (full_layout || was_empty || old.as_ref().is_some_and(|job| job.full));
        let first = was_empty || old.as_ref().is_some_and(|job| job.first);
        let work = if full {
            if was_empty {
                self.auto_fit = true;
            }
            Some(Work::Full)
        } else if !self.layout.is_active() {
            None
        } else if fresh.len() * 2 <= nodes.len() {
            Some(Work::New(fresh.clone()))
        } else {
            Some(Work::Warm)
        };
        if work.is_none()
            && self.node_size_scale > 1.0
            && !nodes.is_empty()
            && prev_ids != self.layout.ids
        {
            // Re-showing nodes at >1x scale can reintroduce overlaps when all nodes were cached.
            let pinned = drag_id.as_deref().and_then(|id| self.layout.index_of(id));
            self.layout.resolve_collisions(pinned, 4, 1.0);
        }
        self.focus = None;
        self.hovered = hovered_id.and_then(|id| self.layout.index_of(&id));
        self.dashed_edges = dashed_edges(&nodes, edges);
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

        let work = work?;
        let layout = self.layout.clone();
        // The per-frame step would only work on positions about to be replaced.
        self.layout.alpha = 0.0;
        self.generation += 1;
        let moves = match &work {
            Work::New(fresh) => Some(self.ids_of(self.layout.settle_set(fresh))),
            _ => None,
        };
        let mut old = old;
        let mut dragged = self.dragging();
        // Nodes placed by hand stay placed, unless a whole new layout was asked for.
        if let Some(old) = old.as_ref().filter(|_| !full_layout) {
            dragged.extend(
                old.dragged
                    .iter()
                    .filter(|id| self.layout.index_of(id).is_some())
                    .cloned(),
            );
        }
        let aim = match old.as_mut() {
            Some(old) => old.aim.take(),
            None => was_empty.then_some((Aim::Fit, self.camera)),
        };
        self.job = Some(Job {
            generation: self.generation,
            stop: Default::default(),
            moves,
            _task: None,
            full,
            first,
            unsettled: self.ids_of(fresh),
            dragged,
            aim,
        });
        Some((work, layout))
    }

    fn ids_of(&self, indices: HashSet<usize>) -> HashSet<String> {
        indices
            .into_iter()
            .map(|i| self.layout.ids[i].clone())
            .collect()
    }

    /// The node in the user's hand, if any.
    fn dragging(&self) -> HashSet<String> {
        self.ids_of(self.drag.and_then(|drag| drag.node).into_iter().collect())
    }

    /// Whether the layout already holds exactly these nodes, in order, and these edges.
    fn same_graph(&self, nodes: &[GraphSkeletonNode], edges: &[GraphSkeletonEdge]) -> bool {
        let ids = &self.layout.ids;
        if nodes.len() != ids.len() || nodes.iter().zip(ids).any(|(node, id)| node.id != *id) {
            return false;
        }
        let at: HashMap<&str, usize> = ids.iter().map(String::as_str).zip(0..).collect();
        edges
            .iter()
            .filter_map(|e| Some((*at.get(e.from.as_str())?, *at.get(e.to.as_str())?)))
            .filter(|(a, b)| a != b)
            .eq(self.layout.edges.iter().copied())
    }

    /// Takes the finished positions, and returns what the camera still has to show.
    fn arrive(&mut self, done: ForceLayout) -> Option<(Aim, Camera)> {
        let mut job = self.job.take()?;
        let at: HashMap<&str, World> = done
            .ids
            .iter()
            .map(String::as_str)
            .zip(done.pos.iter().copied())
            .collect();
        for i in 0..self.layout.len() {
            let id = self.layout.ids[i].as_str();
            let meant = job.moves.as_ref().is_none_or(|ids| ids.contains(id));
            if let Some(&p) = at.get(id).filter(|_| meant && !job.dragged.contains(id)) {
                self.layout.set_position(i, p);
            }
        }
        // The node size changed while this was being computed.
        if done.node_scale() != self.layout.node_scale() {
            let pinned = self.drag.and_then(|drag| drag.node);
            self.layout.resolve_collisions(pinned, 4, 1.0);
        }
        job.aim.take()
    }

    fn aim_again(&mut self, aim: Option<(Aim, Camera)>) {
        let Some((aim, camera)) = aim else {
            return;
        };
        if camera != self.camera {
            self.unpend();
            return;
        }
        match aim {
            Aim::Fit => {
                self.focus = None;
                self.auto_fit = true;
            }
            Aim::Node(id) => self.focus = self.layout.index_of(&id),
        }
        self.frame();
    }

    fn aim(&mut self, aim: Aim) {
        if let Some(job) = self.job.as_mut() {
            job.aim = Some((aim, self.camera));
        }
    }

    /// Forgets a framing `frame` has not carried out yet.
    fn unpend(&mut self) {
        self.focus = None;
        self.auto_fit = false;
    }

    /// The camera or a node was taken in hand.
    fn drop_aim(&mut self) {
        self.unpend();
        if let Some(job) = self.job.as_mut() {
            job.aim = None;
        }
    }

    fn unshown(&self) -> bool {
        self.job.as_ref().is_some_and(|job| job.first)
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
        self.aim(Aim::Node(id.to_owned()));
        self.frame();
    }
    pub fn center_on(&mut self, id: &str) {
        if let Some(i) = self.layout.index_of(id) {
            self.focus = Some(i);
            self.aim(Aim::Node(id.to_owned()));
            self.frame();
        }
    }
    pub fn fit(&mut self) {
        self.focus = None;
        self.auto_fit = true;
        self.aim(Aim::Fit);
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
    pub fn viewport_width(&self) -> f32 {
        f32::from(self.bounds.get().size.width)
    }
    /// Shows a camera chosen elsewhere, such as a restored one.
    pub fn set_camera(&mut self, camera: Camera) {
        self.drop_aim();
        self.camera = camera;
    }
    pub fn rerun_layout(&mut self) {
        self.layout.set_node_scale(self.effective_node_scale());
        self.layout.reheat(1.);
        // An addition still being computed would overwrite the rerun. The first layout is kept:
        // there is nothing to show without it, and the rerun carries on from its result.
        if !self.unshown() {
            self.job = None;
        }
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
        // The camera waits for real positions on first open.
        if w <= 0. || h <= 0. || self.unshown() {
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
        } else {
            return;
        }
        if let Some((_, camera)) = self.job.as_mut().and_then(|job| job.aim.as_mut()) {
            *camera = self.camera;
        }
    }
    #[cfg(any(test, feature = "test-seams"))]
    pub(super) fn node_at(&self, id: &str) -> Option<Point<Pixels>> {
        if self.unshown() {
            return None;
        }
        let at = self
            .camera
            .world_to_screen(self.layout.pos[self.layout.index_of(id)?]);
        Some(self.bounds.get().origin + point(px(at.x as f32), px(at.y as f32)))
    }

    fn local(&self, p: Point<Pixels>) -> World {
        let v = p - self.bounds.get().origin;
        World::new(f32::from(v.x).into(), f32::from(v.y).into())
    }
    fn hit(&self, point: World) -> Option<usize> {
        if self.unshown() {
            return None;
        }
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
        self.drop_aim();
        if let Some(i) = drag.node {
            if let Some(job) = self.job.as_mut() {
                job.dragged.insert(self.layout.ids[i].clone());
                job.unsettled.remove(&self.layout.ids[i]);
            }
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

    /// One finger pans the graph, and a tap selects. Returns whether it claims the finger.
    fn finger(&mut self, gesture: &Gesture) -> (bool, Option<Pick>) {
        let on_controls = |at| self.controls.get().contains(&at);
        match *gesture {
            Gesture::DragStart { from, at } if !on_controls(from) => {
                let start = self.local(from);
                self.finger = Some(Finger {
                    from: start,
                    last: start,
                    camera: self.camera,
                    moved: false,
                });
                self.finger_to(self.local(at));
                return (true, None);
            }
            Gesture::DragMove(at) => self.finger_to(self.local(at)),
            Gesture::DragEnd(at) => {
                self.finger_to(self.local(at));
                self.finger = None;
            }
            Gesture::DragCancel => {
                if let Some(finger) = self.finger.take().filter(|finger| finger.moved) {
                    self.camera = finger.camera;
                }
            }
            Gesture::Tap(at) if !on_controls(at) => {
                let node = self.touch_hit(self.local(at));
                self.select(node);
                // What the pointer would show over it.
                self.hovered = node;
                let id = node.map(|i| self.layout.ids[i].clone());
                return (false, Some(Pick(id)));
            }
            _ => {}
        }
        (false, None)
    }

    fn finger_to(&mut self, point: World) {
        let Some(mut finger) = self.finger else {
            return;
        };
        // As far as a tap may move.
        let strayed = (point.x - finger.from.x).hypot(point.y - finger.from.y) > f64::from(SLOP);
        if !finger.moved && !strayed {
            return;
        }
        finger.moved = true;
        self.drop_aim();
        self.camera
            .pan_by(point.x - finger.last.x, point.y - finger.last.y);
        finger.last = point;
        self.finger = Some(finger);
    }

    /// The node whose centre is nearest, of those a finger at `point` reaches.
    fn touch_hit(&self, point: World) -> Option<usize> {
        if self.unshown() {
            return None;
        }
        let zoom = self.camera.zoom();
        let scale = self.effective_node_scale();
        (0..self.layout.len())
            .filter_map(|i| {
                let at = self.camera.world_to_screen(self.layout.pos[i]);
                let away = (point.x - at.x).hypot(point.y - at.y);
                let radius = node_radius(self.layout.degrees[i], scale) * zoom;
                (away <= radius.max(TOUCH_HIT)).then_some((i, away))
            })
            // The one drawn last is on top.
            .rev()
            .min_by(|a, b| a.1.total_cmp(&b.1))
            .map(|(i, _)| i)
    }

    /// A wheel, or a Windows and Linux precision touchpad's Ctrl + wheel pinch, zooms about the
    /// pointer. Returns whether the view changed.
    fn wheel(&mut self, e: &ScrollEvent) -> bool {
        let delta = match e.delta {
            ScrollDelta::Pixels(p) => f64::from(f32::from(p.y)),
            ScrollDelta::Lines(p) => f64::from(p.y) * 16.,
        };
        // A finger whose drag could not be claimed scrolls, and still only pans.
        if e.source == ScrollSource::Touch {
            let by = e.delta.pixel_delta(px(16.));
            self.drop_aim();
            self.camera
                .pan_by(f32::from(by.x).into(), f32::from(by.y).into());
            return true;
        }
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
        self.drop_aim();
        self.camera.zoom_at(anchor, factor);
        self.hovered = self.hit(anchor);
    }
    fn paint(&self, bounds: Bounds<Pixels>, window: &mut Window, cx: &mut App) {
        if self.unshown() {
            return;
        }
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
        // Group parallel / opposing edges on the same unordered pair so they curve apart cleanly.
        let mut pair_totals: std::collections::HashMap<(usize, usize), usize> =
            std::collections::HashMap::new();
        for &(a, b) in &self.layout.edges {
            let key = (a.min(b), a.max(b));
            *pair_totals.entry(key).or_insert(0) += 1;
        }
        let mut pair_seen: std::collections::HashMap<(usize, usize), usize> =
            std::collections::HashMap::new();
        let edge_slots: Vec<f32> = self
            .layout
            .edges
            .iter()
            .map(|&(a, b)| {
                let key = (a.min(b), a.max(b));
                let total = pair_totals[&key];
                let idx = *pair_seen.entry(key).and_modify(|c| *c += 1).or_insert(0);
                if total <= 1 {
                    0.0
                } else {
                    let centered = idx as f32 - (total as f32 - 1.0) * 0.5;
                    let dir_sign = if a <= b { 1.0 } else { -1.0 };
                    centered * 16.0 * dir_sign
                }
            })
            .collect();

        for active in [false, true] {
            let alpha = if active {
                0.88
            } else if focus.is_some() {
                if dark {
                    0.08
                } else {
                    0.14
                }
            } else if dark {
                0.50
            } else {
                0.60
            };
            let color = hex(match (dark, active) {
                (true, true) => 0x60a5fa,
                (false, true) => 0x2563eb,
                (true, false) => 0x52525e,
                (false, false) => 0x94a3b8,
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
                let perp = point(-direction.y, direction.x);
                let curve_offset = edge_slots[index];
                let ctrl = if curve_offset.abs() > 0.1 {
                    Some((start + end) * 0.5 + perp * curve_offset)
                } else {
                    None
                };

                if self.dashed_edges[index] {
                    if let Some(ctrl_pt) = ctrl {
                        let steps = ((length / 7.0).ceil() as usize).clamp(4, 240);
                        for s in (0..steps).step_by(2) {
                            let t0 = s as f32 / steps as f32;
                            let t1 = ((s + 1) as f32 / steps as f32).min(1.0);
                            let p0 = quad_bezier(start, ctrl_pt, end, t0);
                            let p1 = quad_bezier(start, ctrl_pt, end, t1);
                            lines.move_to(p0);
                            lines.line_to(p1);
                        }
                    } else if let Some((t_lo, t_hi)) = clip_segment_t(start, end, edge_view) {
                        let seg_start = start + delta * t_lo;
                        let vis_len = (t_hi - t_lo) * length;
                        let dash_step = (vis_len / 240.0).max(7.0);
                        let dash_on = (dash_step * 0.57).max(4.0);
                        let mut offset = 0.0_f32;
                        while offset < vis_len {
                            lines.move_to(seg_start + direction * offset);
                            lines.line_to(seg_start + direction * (offset + dash_on).min(vis_len));
                            offset += dash_step;
                        }
                    }
                } else if let Some(ctrl_pt) = ctrl {
                    lines.move_to(start);
                    lines.curve_to(end, ctrl_pt);
                } else {
                    lines.move_to(start);
                    lines.line_to(end);
                }
                let radius = f32::from(radii[b]);
                if self.arrows && length > radius + 8. {
                    let arrive_dir = if let Some(ctrl_pt) = ctrl {
                        let d = end - ctrl_pt;
                        let dl = f32::from(d.x).hypot(f32::from(d.y));
                        if dl > f32::EPSILON {
                            d / dl
                        } else {
                            direction
                        }
                    } else {
                        direction
                    };
                    let tip = end - arrive_dir * (radius + 2.);
                    let back = tip - arrive_dir * if active { 7.5 } else { 5.5 };
                    let side = point(-arrive_dir.y, arrive_dir.x) * if active { 3.2 } else { 2.4 };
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
            let hovered = self.hovered == Some(i);
            let selected = self.selected == Some(i);
            let focused = focus == Some(i);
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
            if selected {
                let halo_radius = radius + px(6.);
                window.paint_quad(quad(
                    bounds_at(at, halo_radius),
                    halo_radius,
                    ring.opacity(0.),
                    px(2.0),
                    ring.opacity(0.36),
                    BorderStyle::Solid,
                ));
            } else if hovered {
                let halo_radius = radius + px(4.5);
                window.paint_quad(quad(
                    bounds_at(at, halo_radius),
                    halo_radius,
                    ring.opacity(0.),
                    px(1.5),
                    ring.opacity(0.45),
                    BorderStyle::Dashed,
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
                px(if selected {
                    2.4
                } else if hovered {
                    1.6
                } else {
                    1.
                }),
                (if selected {
                    ring
                } else if hovered {
                    ring.opacity(0.85)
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
        let node_boxes: Vec<Bounds<Pixels>> = coords
            .iter()
            .zip(&radii)
            .map(|(&at, &r)| bounds_at(at, r + px(2.)))
            .collect();
        let mut placed: Vec<Bounds<Pixels>> = Vec::new();
        for (priority, _, i) in labels {
            if placed.len() >= 80 {
                break;
            }
            let at = coords[i];
            let max_chars = if priority == 0 || zoom >= 1.5 { 56 } else { 26 };
            let title = truncate_label_to(self.nodes[i].display_title(), max_chars);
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
            let lw = line.width();
            let candidates = [
                point(at.x - lw * 0.5, at.y + radii[i] + px(4.)),
                point(at.x - lw * 0.5, at.y - radii[i] - px(21.)),
                point(at.x + radii[i] + px(6.), at.y - px(7.5)),
            ];
            let overlaps_other_node = |panel: &Bounds<Pixels>| {
                node_boxes
                    .iter()
                    .enumerate()
                    .any(|(j, nb)| j != i && nb.intersects(panel))
            };
            let mut chosen = None;
            for origin in candidates {
                let panel =
                    gpui_kit::bounds(origin - point(px(4.), px(1.)), size(lw + px(8.), px(17.)));
                if !bounds.intersects(&panel) {
                    continue;
                }
                if overlaps_other_node(&panel) {
                    continue;
                }
                if priority > 0 && placed.iter().any(|prior| prior.intersects(&panel)) {
                    continue;
                }
                chosen = Some((origin, panel));
                break;
            }
            if chosen.is_none() && priority == 0 {
                let origin = candidates[0];
                let panel =
                    gpui_kit::bounds(origin - point(px(4.), px(1.)), size(lw + px(8.), px(17.)));
                if bounds.intersects(&panel) {
                    chosen = Some((origin, panel));
                }
            }
            let Some((origin, panel)) = chosen else {
                continue;
            };
            placed.push(panel);
            window.paint_quad(fill(panel, background.opacity(0.90)).corner_radii(px(3.)));
            let _ = line.paint(origin, px(15.), TextAlign::Left, None, window, cx);
        }
    }
}

/// Which of the drawn edges are dashed, in the layout's edge order.
fn dashed_edges(nodes: &[GraphSkeletonNode], edges: &[GraphSkeletonEdge]) -> Vec<bool> {
    let ids: HashSet<_> = nodes.iter().map(|node| node.id.as_str()).collect();
    edges
        .iter()
        .filter(|edge| {
            edge.from != edge.to
                && ids.contains(edge.from.as_str())
                && ids.contains(edge.to.as_str())
        })
        .map(|edge| matches!(edge.edge_type.as_str(), "contradicts" | "supersedes"))
        .collect()
}

fn quad_bezier(p0: Point<Pixels>, p1: Point<Pixels>, p2: Point<Pixels>, t: f32) -> Point<Pixels> {
    let u = 1.0 - t;
    p0 * (u * u) + p1 * (2.0 * u * t) + p2 * (t * t)
}

fn clip_segment_t(a: Point<Pixels>, b: Point<Pixels>, rect: Bounds<Pixels>) -> Option<(f32, f32)> {
    let dx = f32::from(b.x - a.x);
    let dy = f32::from(b.y - a.y);
    let mut t0 = 0.0_f32;
    let mut t1 = 1.0_f32;
    for (p, q) in [
        (-dx, f32::from(a.x - rect.left())),
        (dx, f32::from(rect.right() - a.x)),
        (-dy, f32::from(a.y - rect.top())),
        (dy, f32::from(rect.bottom() - a.y)),
    ] {
        if p.abs() <= f32::EPSILON {
            if q < 0.0 {
                return None;
            }
        } else {
            let r = q / p;
            if p < 0.0 {
                if r > t1 {
                    return None;
                }
                t0 = t0.max(r);
            } else {
                if r < t0 {
                    return None;
                }
                t1 = t1.min(r);
            }
        }
    }
    (t0 <= t1).then_some((t0, t1))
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

#[cfg(test)]
fn truncate_label(title: &str) -> String {
    truncate_label_to(title, 26)
}

fn truncate_label_to(title: &str, max_chars: usize) -> String {
    let mut chars = title.chars();
    let head: String = chars.by_ref().take(max_chars).collect();
    if chars.next().is_some() {
        format!("{head}…")
    } else {
        head
    }
}

impl Render for Plot {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let pinned = self.drag.and_then(|drag| drag.node);
        // Seeds that are not shown need no steps, and the reheat must still be there on arrival.
        if !self.unshown() && self.layout.step(pinned) {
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
        let fingers = gestures(cx, |this: &mut Self, gesture, _, cx| {
            let (claims, pick) = this.finger(gesture);
            if let Some(pick) = pick {
                cx.emit(pick);
            }
            cx.notify();
            claims
        });
        let controls = self.controls.clone();
        let phone = self.phone;
        let sized = move |b: Button| crate::touch_input::sized(b, phone);
        div()
            .relative()
            .size_full()
            .child(plot)
            .child(fingers)
            .child(
                div()
                    .id("graph-zoom-controls")
                    .absolute()
                    .map(|this| {
                        if phone {
                            this.top(px(68.))
                        } else {
                            this.bottom(px(16.))
                        }
                    })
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
                        canvas(move |b, _, _| controls.set(b), |_, _, _, _| {})
                            .absolute()
                            .top_0()
                            .left_0()
                            .size_full(),
                    )
                    .child(
                        Button::new("graph-zoom-out")
                            .map(sized)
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
                            .map(sized)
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
                            .map(sized)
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
                            .map(sized)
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
        use gpui_kit::Modifiers;
        use gpui_kit::TouchPhase;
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

    /// A plot in a window, with two small nodes 30 px apart on screen.
    fn shown(cx: &mut TestAppContext) -> (Entity<Plot>, &mut VisualTestContext) {
        cx.update(gpui_kit::init);
        let (plot, cx) = cx.add_window_view(|_, _| Plot::new(AppThemeMode::Light));
        let (nodes, _) = graph(2);
        plot.update(cx, |p, cx| {
            p.sync(nodes, &[], None);
            p.layout.set_position(0, World::new(0., 0.));
            p.layout.set_position(1, World::new(120., 0.));
            p.layout.alpha = 0.;
            p.set_camera(Camera::new(World::new(-1000., -1000.), 0.25));
            cx.notify();
        });
        cx.run_until_parked();
        (plot, cx)
    }

    fn node_at(plot: &Entity<Plot>, cx: &mut VisualTestContext, i: usize) -> Point<Pixels> {
        plot.update(cx, |p, _| {
            let at = p.camera.world_to_screen(p.layout.pos[i]);
            p.bounds.get().origin + point(px(at.x as f32), px(at.y as f32))
        })
    }

    fn touch(cx: &mut VisualTestContext, phase: TouchPhase, position: Point<Pixels>) {
        cx.simulate_event(TouchEvent {
            id: TouchId(1),
            phase,
            position,
            ..TouchEvent::default()
        });
        cx.run_until_parked();
    }

    fn tap(cx: &mut VisualTestContext, at: Point<Pixels>) {
        touch(cx, TouchPhase::Started, at);
        touch(cx, TouchPhase::Ended, at);
    }

    fn camera(plot: &Entity<Plot>, cx: &mut VisualTestContext) -> Camera {
        plot.update(cx, |p, _| p.camera)
    }

    #[gpui_kit::test]
    fn one_finger_pans_in_any_direction_and_never_zooms(cx: &mut TestAppContext) {
        let (plot, cx) = shown(cx);
        // Also when it starts on a node, which stays where it is.
        let from = node_at(&plot, cx, 0);
        let before = camera(&plot, cx);
        let pos = plot.update(cx, |p, _| p.layout.pos.clone());
        let to = from + point(px(80.), px(60.));
        touch(cx, TouchPhase::Started, from);
        touch(cx, TouchPhase::Moved, to);
        touch(cx, TouchPhase::Ended, to);
        assert_eq!(camera(&plot, cx).zoom(), before.zoom());
        let moved = node_at(&plot, cx, 0) - from;
        assert_eq!(moved, point(px(80.), px(60.)));
        plot.update(cx, |p, _| {
            assert_eq!(p.layout.pos, pos);
            assert_eq!(p.selected, None, "a drag is no tap");
        });
    }

    #[test]
    fn a_pan_or_a_touch_scroll_replaces_a_fit_that_still_waits() {
        let at = point(px(100.), px(100.));
        let to = at + point(px(40.), px(0.));
        let mut plot = Plot::new(AppThemeMode::Light);
        assert!(plot.auto_fit);
        plot.finger(&Gesture::DragStart { from: at, at });
        assert!(plot.auto_fit, "it has not moved yet");
        plot.finger(&Gesture::DragMove(to));
        assert!(!plot.auto_fit);

        let mut plot = Plot::new(AppThemeMode::Light);
        plot.focus = Some(0);
        let before = plot.camera;
        plot.wheel(&ScrollEvent {
            delta: ScrollDelta::Pixels(point(px(0.), px(40.))),
            source: ScrollSource::Touch,
            ..Default::default()
        });
        assert!(!plot.auto_fit && plot.focus.is_none());
        assert_ne!(plot.camera, before);
        assert_eq!(plot.camera.zoom(), before.zoom(), "a finger never zooms");
    }

    #[gpui_kit::test]
    fn a_tap_selects_the_nearest_node_within_22_px(cx: &mut TestAppContext) {
        let (plot, cx) = shown(cx);
        let before = camera(&plot, cx);
        let (a, b) = (node_at(&plot, cx, 0), node_at(&plot, cx, 1));
        assert_eq!(b.x - a.x, px(30.));
        let selected = |plot: &Entity<Plot>, cx: &mut VisualTestContext| {
            plot.update(cx, |p, _| (p.selected, p.hovered))
        };
        // The mouse does not reach as far.
        plot.update(cx, |p, _| {
            assert_eq!(p.hit(p.local(a - point(px(20.), px(0.)))), None)
        });
        tap(cx, a - point(px(20.), px(0.)));
        assert_eq!(selected(&plot, cx), (Some(0), Some(0)));
        tap(cx, a + point(px(17.), px(0.)));
        assert_eq!(selected(&plot, cx), (Some(1), Some(1)), "nearest wins");
        tap(cx, a - point(px(30.), px(0.)));
        assert_eq!(selected(&plot, cx), (None, None));
        assert_eq!(camera(&plot, cx), before);
    }

    #[gpui_kit::test]
    fn a_pan_the_system_takes_is_undone(cx: &mut TestAppContext) {
        let (plot, cx) = shown(cx);
        let before = camera(&plot, cx);
        let from = node_at(&plot, cx, 0);
        touch(cx, TouchPhase::Started, from);
        touch(cx, TouchPhase::Moved, from + point(px(50.), px(50.)));
        assert_ne!(camera(&plot, cx), before);
        touch(cx, TouchPhase::Cancelled, from);
        assert_eq!(camera(&plot, cx), before);
        plot.update(cx, |p, _| assert_eq!(p.selected, None));
    }

    #[gpui_kit::test]
    fn a_finger_on_the_zoom_buttons_does_not_pan(cx: &mut TestAppContext) {
        let (plot, cx) = shown(cx);
        let controls = plot.update(cx, |p, _| p.controls.get());
        assert!(controls.size.width > px(0.));
        // A tap works the button at the right end, "Fit". It goes first: the swipe flings, and
        // a finger that stops a fling is no tap.
        let start = camera(&plot, cx);
        tap(cx, point(controls.right() - px(16.), controls.center().y));
        assert_ne!(camera(&plot, cx), start);
        let before = camera(&plot, cx);
        let from = controls.center();
        touch(cx, TouchPhase::Started, from);
        touch(cx, TouchPhase::Moved, from - point(px(0.), px(90.)));
        touch(cx, TouchPhase::Ended, from - point(px(0.), px(90.)));
        assert_eq!(camera(&plot, cx), before);
    }

    #[gpui_kit::test]
    fn the_wheel_still_zooms_after_a_touch(cx: &mut TestAppContext) {
        let (plot, cx) = shown(cx);
        let at = node_at(&plot, cx, 0);
        tap(cx, at);
        let before = camera(&plot, cx);
        cx.simulate_event(ScrollEvent {
            position: at,
            delta: ScrollDelta::Pixels(point(px(0.), px(120.))),
            ..Default::default()
        });
        assert!(camera(&plot, cx).zoom() > before.zoom());
    }

    #[test]
    fn reshowing_hidden_nodes_at_2x_scale_resolves_overlap() {
        let mut plot = Plot::new(AppThemeMode::Light);
        plot.bounds
            .set(bounds(point(px(0.), px(0.)), size(px(800.), px(600.))));
        let a: GraphSkeletonNode =
            serde_json::from_value(json!({"id":"a","type":"decision","title":"A"})).unwrap();
        let b: GraphSkeletonNode =
            serde_json::from_value(json!({"id":"b","type":"task","title":"B"})).unwrap();
        plot.sync(vec![a.clone(), b.clone()], &[], None);
        // Place nodes closer than 2x scale min_dist, then hide b, scale up to 2.0, and reshow b.
        plot.layout.set_position(0, World::new(0., 0.));
        plot.layout.set_position(1, World::new(26., 0.));
        plot.sync(vec![a.clone()], &[], None);
        plot.set_node_size_scale(2.0);
        plot.sync(vec![a, b], &[], None);
        let min_dist = node_radius(plot.layout.degrees[0], plot.effective_node_scale())
            + node_radius(plot.layout.degrees[1], plot.effective_node_scale());
        let dist = (plot.layout.pos[1].x - plot.layout.pos[0].x)
            .hypot(plot.layout.pos[1].y - plot.layout.pos[0].y);
        assert!(
            dist >= min_dist - 0.5,
            "reshown node overlapped at 2.0x scale: dist={dist} < min_dist={min_dist}"
        );
    }

    #[test]
    fn sync_preserves_hover_for_surviving_node_and_clears_when_removed() {
        let mut plot = Plot::new(AppThemeMode::Light);
        plot.bounds
            .set(bounds(point(px(0.), px(0.)), size(px(800.), px(600.))));
        let a: GraphSkeletonNode =
            serde_json::from_value(json!({"id":"a","type":"decision","title":"A"})).unwrap();
        let b: GraphSkeletonNode =
            serde_json::from_value(json!({"id":"b","type":"task","title":"B"})).unwrap();
        plot.sync(vec![a.clone(), b.clone()], &[], None);
        plot.hovered = Some(1);
        // Re-sync with b moved to index 0 preserves hover on "b".
        plot.sync(vec![b, a.clone()], &[], None);
        assert_eq!(plot.hovered, Some(0));
        // Re-sync without "b" clears hover cleanly.
        plot.sync(vec![a], &[], None);
        assert_eq!(plot.hovered, None);
    }

    use gpui_kit::{
        AppContext as _, Entity, TestAppContext, TouchEvent, TouchId, TouchPhase, VisualTestContext,
    };

    fn graph(n: usize) -> (Vec<GraphSkeletonNode>, Vec<GraphSkeletonEdge>) {
        let node = |i: usize| json!({"id": format!("n{i}"), "type": "decision"});
        let edge = |i: usize| {
            json!({"id": format!("e{i}"), "type": "supports",
                "from": format!("n{i}"), "to": format!("n{}", i / 2)})
        };
        (
            serde_json::from_value((0..n).map(node).collect()).unwrap(),
            serde_json::from_value((1..n).map(edge).collect()).unwrap(),
        )
    }

    fn plot(cx: &mut TestAppContext) -> Entity<Plot> {
        let plot = cx.new(|_| Plot::new(AppThemeMode::Light));
        plot.update(cx, |p, _| {
            p.bounds
                .set(bounds(point(px(0.), px(0.)), size(px(800.), px(600.))))
        });
        plot
    }

    fn sync(plot: &Entity<Plot>, cx: &mut TestAppContext, n: usize, selection: Option<&str>) {
        let (nodes, edges) = graph(n);
        plot.update(cx, |p, cx| {
            p.sync_with_layout(nodes, &edges, selection, false, cx)
        });
    }

    fn direct(n: usize) -> ForceLayout {
        let (nodes, edges) = graph(n);
        let mut layout = ForceLayout::default();
        layout.sync(&nodes, &edges);
        layout.set_node_scale(BASE_NODE_SIZE_MULTIPLIER);
        layout.converge_full();
        layout
    }

    #[gpui_kit::test]
    fn the_later_of_two_syncs_wins(cx: &mut TestAppContext) {
        let plot = plot(cx);
        sync(&plot, cx, 30, None);
        sync(&plot, cx, 40, Some("n3"));
        cx.run_until_parked();
        plot.update(cx, |p, _| {
            assert!(!p.is_settling());
            // The same positions as converging directly, from fresh seeds.
            assert_eq!(p.layout.pos, direct(40).pos);
            assert_eq!(p.selected, Some(3), "selection survives");
        });
    }

    #[gpui_kit::test]
    fn a_node_removed_while_settling_stays_removed(cx: &mut TestAppContext) {
        let plot = plot(cx);
        sync(&plot, cx, 40, None);
        sync(&plot, cx, 20, None);
        cx.run_until_parked();
        plot.update(cx, |p, _| assert_eq!(p.layout.pos, direct(20).pos));
    }

    #[gpui_kit::test]
    fn zero_and_one_node_start_no_job(cx: &mut TestAppContext) {
        let plot = plot(cx);
        for n in [0, 1, 0] {
            sync(&plot, cx, n, None);
            plot.update(cx, |p, _| assert!(!p.is_settling(), "{n} nodes"));
        }
    }

    #[gpui_kit::test]
    fn a_node_dragged_while_settling_keeps_its_place(cx: &mut TestAppContext) {
        let plot = plot(cx);
        sync(&plot, cx, 30, None);
        cx.run_until_parked();
        // An addition keeps the old nodes on screen, so one of them can be dragged.
        sync(&plot, cx, 33, None);
        let placed = plot.update(cx, |p, _| {
            assert!(p.is_settling());
            let at = p.camera.world_to_screen(p.layout.pos[0]);
            p.start(at, MouseButton::Left);
            let i = p.drag.unwrap().node.expect("a node is under the pointer");
            p.motion(World::new(at.x + 90., at.y + 70.));
            p.release(World::new(at.x + 90., at.y + 70.), MouseButton::Left, true);
            (i, p.layout.pos[i])
        });
        cx.run_until_parked();
        plot.update(cx, |p, _| {
            assert!(!p.is_settling());
            assert_eq!(p.layout.pos[placed.0], placed.1);
        });
    }

    #[gpui_kit::test]
    fn a_pan_while_settling_keeps_the_camera(cx: &mut TestAppContext) {
        let plot = plot(cx);
        sync(&plot, cx, 30, None);
        let camera = plot.update(cx, |p, _| {
            p.start(World::new(10., 10.), MouseButton::Left);
            p.motion(World::new(60., 40.));
            p.release(World::new(60., 40.), MouseButton::Left, true);
            p.camera
        });
        cx.run_until_parked();
        plot.update(cx, |p, _| assert_eq!(p.camera, camera));
    }

    #[gpui_kit::test]
    fn a_fit_or_jump_while_settling_frames_the_final_positions(cx: &mut TestAppContext) {
        for jump in [false, true] {
            let plot = plot(cx);
            sync(&plot, cx, 30, None);
            plot.update(cx, |p, _| if jump { p.jump("n7") } else { p.fit() });
            cx.run_until_parked();
            plot.update(cx, |p, _| {
                if jump {
                    let at = p.camera.world_to_screen(p.layout.pos[7]);
                    assert!((at.x - 400.).abs() < 1e-6 && (at.y - 300.).abs() < 1e-6);
                } else {
                    let all = p.layout.bounds(p.effective_node_scale());
                    assert_eq!(p.camera, fit_camera(all, 800., 600., 56.));
                }
            });
        }
    }

    /// Drags node `i` by (90, 70) screen pixels and returns where it was left.
    fn drag(p: &mut Plot, i: usize) -> World {
        let at = p.camera.world_to_screen(p.layout.pos[i]);
        p.start(at, MouseButton::Left);
        p.drag.as_mut().unwrap().node = Some(i);
        let to = World::new(at.x + 90., at.y + 70.);
        p.motion(to);
        p.release(to, MouseButton::Left, true);
        p.layout.pos[i]
    }

    #[gpui_kit::test]
    fn a_finished_drag_survives_a_replaced_job(cx: &mut TestAppContext) {
        let plot = plot(cx);
        sync(&plot, cx, 10, None);
        cx.run_until_parked();
        sync(&plot, cx, 30, None);
        let at = plot.update(cx, |p, _| drag(p, 0));
        sync(&plot, cx, 31, None);
        cx.run_until_parked();
        plot.update(cx, |p, _| assert_eq!(p.layout.pos[0], at));
    }

    #[gpui_kit::test]
    fn a_cancelled_aim_leaves_nothing_pending(cx: &mut TestAppContext) {
        for how in ["zoom", "restore", "set directly"] {
            let plot = plot(cx);
            sync(&plot, cx, 30, None);
            let camera = plot.update(cx, |p, _| {
                p.jump("n7");
                let other = Camera::new(World::new(500., 500.), 0.5);
                match how {
                    "zoom" => p.zoom_in(),
                    "restore" => p.set_camera(other),
                    _ => p.camera = other,
                }
                p.camera
            });
            cx.run_until_parked();
            plot.update(cx, |p, _| {
                p.frame();
                assert_eq!(p.camera, camera, "{how}");
            });
        }
    }

    #[gpui_kit::test]
    fn a_pending_fit_frames_a_single_node(cx: &mut TestAppContext) {
        let plot = plot(cx);
        sync(&plot, cx, 30, None);
        plot.update(cx, |p, _| p.fit());
        sync(&plot, cx, 1, None);
        plot.update(cx, |p, _| {
            let all = p.layout.bounds(p.effective_node_scale());
            assert_eq!(p.camera, fit_camera(all, 800., 600., 56.));
        });
    }

    #[gpui_kit::test]
    fn neighbours_that_followed_a_drag_do_not_snap_back(cx: &mut TestAppContext) {
        let plot = plot(cx);
        sync(&plot, cx, 30, None);
        cx.run_until_parked();
        sync(&plot, cx, 31, None);
        let followed = plot.update(cx, |p, _| {
            drag(p, 0);
            for _ in 0..20 {
                p.layout.step(None);
            }
            p.layout.pos.clone()
        });
        cx.run_until_parked();
        plot.update(cx, |p, _| {
            let near = p.layout.neighborhood(30);
            for i in (0..30).filter(|i| !near.contains(i)) {
                assert_eq!(p.layout.pos[i], followed[i], "node {i}");
            }
        });
    }

    #[gpui_kit::test]
    fn a_rerun_during_a_job_is_not_lost(cx: &mut TestAppContext) {
        let plot = plot(cx);
        sync(&plot, cx, 30, None);
        plot.update(cx, |p, _| p.rerun_layout());
        cx.run_until_parked();
        plot.update(cx, |p, _| {
            assert_eq!(p.layout.pos, direct(30).pos);
            assert_eq!(p.layout.alpha, 1.0, "the first layout arrives, then reruns");
        });
        plot.update(cx, |p, _| p.layout.alpha = 0.0);
        sync(&plot, cx, 31, None);
        let before = plot.update(cx, |p, _| {
            p.rerun_layout();
            p.layout.pos.clone()
        });
        cx.run_until_parked();
        plot.update(cx, |p, _| {
            assert!(!p.is_settling());
            assert_eq!(p.layout.pos, before, "nothing overwrites the rerun");
            assert_eq!(p.layout.alpha, 1.0);
        });
    }

    #[gpui_kit::test]
    fn an_identical_sync_keeps_the_running_job(cx: &mut TestAppContext) {
        let plot = plot(cx);
        sync(&plot, cx, 30, None);
        let generation = plot.update(cx, |p, _| p.generation);
        sync(&plot, cx, 30, Some("n3"));
        plot.update(cx, |p, _| {
            assert_eq!(p.generation, generation);
            assert!(p.is_settling());
            assert_eq!(p.selected, Some(3));
        });
        cx.run_until_parked();
        plot.update(cx, |p, _| assert_eq!(p.layout.pos, direct(30).pos));
    }
}
