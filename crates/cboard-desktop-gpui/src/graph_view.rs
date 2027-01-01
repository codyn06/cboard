mod changes;
mod phone;
mod plot;
pub(crate) use self::changes::GraphSeen;
pub use self::phone::GraphSheetWanted;
use self::plot::{Pick, Plot};
use crate::{
    api::{AbortOnDrop, ApiClient},
    graph_api::Snapshot,
    markdown::markdown,
    prefs::GraphDisplay,
    theme::{hex, palette, AppThemeMode, Palette},
    touch_input::TARGET,
};
use cboard_graph_layout::*;
use gpui_kit::{
    assets::IconName as AssetIcon,
    component::{
        button::{Button, ButtonVariants as _},
        input::{Input, InputEvent, InputState},
        select::{SearchableVec, Select, SelectEvent, SelectState},
        slider::{Slider, SliderEvent, SliderState},
        Icon, IndexPath, Sizable as _,
    },
    div,
    prelude::FluentBuilder as _,
    px, AnyElement, AppContext as _, ClipboardItem, Context, Entity, EventEmitter, FontWeight,
    InteractiveElement as _, IntoElement, MouseButton, MouseDownEvent, ParentElement as _, Render,
    StatefulInteractiveElement as _, Styled as _, TestSupportExt as _, TextAlign, Window,
};
use std::{collections::HashSet, sync::Arc, time::Duration};

pub struct OpenWorkspaceDoc(pub String);
impl EventEmitter<OpenWorkspaceDoc> for GraphView {}

pub struct OpenBoardElement {
    pub board_id: String,
    pub element_id: String,
}
impl EventEmitter<OpenBoardElement> for GraphView {}

pub struct StartGraphSidebarResize(pub f32);
impl EventEmitter<StartGraphSidebarResize> for GraphView {}

/// A display setting was changed by hand: the settings to save.
pub struct GraphDisplayChanged(pub GraphDisplay);
impl EventEmitter<GraphDisplayChanged> for GraphView {}

#[derive(Clone)]
pub(crate) struct SavedGraphState {
    pub snapshot: Snapshot,
    pub loaded: bool,
    pub filters: GraphFilters,
    pub selected: Option<String>,
    pub drawer_open: bool,
    pub drawer_collapsed: bool,
    pub sec_filters_open: bool,
    pub sec_groups_open: bool,
    pub sec_display_open: bool,
    pub camera: cboard_canvas::Camera,
}

const STATUS_OPTIONS: [&str; 4] = [
    "All statuses",
    "Open / Active",
    "Decided / Done",
    "Blocked / Risk",
];

fn status_bucket_from_label(label: &str) -> StatusBucket {
    match label {
        "Open / Active" => StatusBucket::OpenActive,
        "Decided / Done" => StatusBucket::DecidedDone,
        "Blocked / Risk" => StatusBucket::BlockedRisk,
        _ => StatusBucket::All,
    }
}

pub(crate) struct GraphView {
    api: Arc<ApiClient>,
    connect_live: bool,
    project: String,
    snapshot: Snapshot,
    plot: Entity<Plot>,
    input: Entity<InputState>,
    status_select: Entity<SelectState<SearchableVec<&'static str>>>,
    label_slider: Entity<SliderState>,
    size_slider: Entity<SliderState>,
    filters: GraphFilters,
    kind_counts: [usize; 6],
    drawer_open: bool,
    drawer_collapsed: bool,
    narrow_drawer: crate::narrow::Parked,
    sec_filters_open: bool,
    sec_groups_open: bool,
    sec_display_open: bool,
    selected: Option<String>,
    detail: Option<GraphNodeDetail>,
    error: Option<String>,
    detail_error: Option<String>,
    loading: bool,
    generation: u64,
    overlay: bool,
    navigation_pending: bool,
    pending: bool,
    loaded: bool,
    request: u64,
    snapshot_job: Option<AbortOnDrop>,
    detail_job: Option<AbortOnDrop>,
    pages: [usize; 2],
    inspector_open: bool,
    inspector_width: f32,
    changes: changes::Changes,
    /// The window is a phone's, see [`phone`].
    phone: bool,
}

impl GraphView {
    pub fn new(
        api: Arc<ApiClient>,
        project: String,
        mode: AppThemeMode,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let mut view = Self::empty(api, project, mode, window, cx);
        view.connect_live = true;
        view.refresh(cx);
        let executor = cx.background_executor().clone();
        cx.spawn(async move |this, cx| loop {
            executor.timer(Duration::from_secs(12)).await;
            if this.update(cx, |v, cx| v.refresh(cx)).is_err() {
                break;
            }
        })
        .detach();
        view
    }

    fn empty(
        api: Arc<ApiClient>,
        project: String,
        mode: AppThemeMode,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let input = cx.new(|cx| InputState::new(window, cx).placeholder("Search nodes…"));
        cx.subscribe(&input, |this, input, event: &InputEvent, cx| match event {
            InputEvent::Change => {
                let next = input.read(cx).value().to_string();
                this.filters.search = next;
                this.refilter(false, cx);
            }
            InputEvent::PressEnter { .. } => {
                let query = this.filters.search.trim().to_ascii_lowercase();
                if query.is_empty() {
                    return;
                }
                let best = {
                    let plot = this.plot.read(cx);
                    let visible = &plot.layout.ids;
                    let nodes = &plot.nodes;
                    visible
                        .iter()
                        .enumerate()
                        .min_by_key(|(idx, id)| {
                            let title = nodes
                                .get(*idx)
                                .map(GraphSkeletonNode::display_title)
                                .unwrap_or(id.as_str())
                                .to_ascii_lowercase();
                            let rank = if title == query {
                                0u8
                            } else if title.starts_with(&query) {
                                1
                            } else if title.contains(&query) {
                                2
                            } else {
                                3
                            };
                            (rank, *idx)
                        })
                        .map(|(_, id)| id.clone())
                };
                if let Some(id) = best {
                    this.jump(id, cx);
                }
            }
            _ => {}
        })
        .detach();

        let status_select = cx.new(|cx| {
            SelectState::new(
                SearchableVec::new(STATUS_OPTIONS.to_vec()),
                Some(IndexPath::default()),
                window,
                cx,
            )
        });
        cx.subscribe(
            &status_select,
            |this, _, event: &SelectEvent<SearchableVec<&'static str>>, cx| {
                let SelectEvent::Confirm(choice) = event;
                let bucket = choice
                    .map(status_bucket_from_label)
                    .unwrap_or(StatusBucket::All);
                if this.filters.status_bucket != bucket {
                    this.filters.status_bucket = bucket;
                    this.refilter(false, cx);
                }
            },
        )
        .detach();

        let label_slider = cx.new(|_| {
            SliderState::new()
                .min(0.0)
                .max(100.0)
                .step(1.0)
                .default_value(60.0)
        });
        cx.subscribe(&label_slider, |this, _, event: &SliderEvent, cx| {
            // Saved on release only: a drag ticks on every step.
            let (val, released) = match event {
                SliderEvent::Change(val) => (val, false),
                SliderEvent::Release(val) => (val, true),
            };
            this.set_label_threshold((f64::from(val.start()) / 100.0).clamp(0.0, 1.0), cx);
            if released {
                this.emit_display(cx);
            }
        })
        .detach();

        let size_slider = cx.new(|_| {
            SliderState::new()
                .min(50.0)
                .max(200.0)
                .step(5.0)
                .default_value(100.0)
        });
        cx.subscribe(&size_slider, |this, _, event: &SliderEvent, cx| {
            // Saved on release only: a drag ticks on every step.
            let (val, released) = match event {
                SliderEvent::Change(val) => (val, false),
                SliderEvent::Release(val) => (val, true),
            };
            this.set_node_size_scale((f64::from(val.start()) / 100.0).clamp(0.5, 2.0), cx);
            if released {
                this.emit_display(cx);
            }
        })
        .detach();

        let plot = cx.new(|_| Plot::new(mode));
        cx.subscribe(&plot, |this, _, pick: &Pick, cx| {
            this.inspect(pick.0.clone(), cx)
        })
        .detach();

        Self {
            api,
            connect_live: false,
            project,
            snapshot: Snapshot::default(),
            plot,
            input,
            status_select,
            label_slider,
            size_slider,
            filters: GraphFilters::default(),
            kind_counts: [0; 6],
            // Open at once when the window is wide enough to leave the graph room.
            drawer_open: window.viewport_size().width >= px(1280.0),
            drawer_collapsed: false,
            narrow_drawer: Default::default(),
            sec_filters_open: true,
            sec_groups_open: true,
            sec_display_open: true,
            selected: None,
            detail: None,
            error: None,
            detail_error: None,
            loading: false,
            generation: 0,
            overlay: false,
            navigation_pending: false,
            pending: false,
            loaded: false,
            request: 0,
            snapshot_job: None,
            detail_job: None,
            pages: [0; 2],
            inspector_open: true,
            inspector_width: 320.0,
            changes: Default::default(),
            phone: false,
        }
    }

    pub fn set_inspector_sidebar(&mut self, open: bool, width: f32, cx: &mut Context<Self>) {
        let width = if width.is_finite() { width } else { 320.0 };
        if self.inspector_open != open || (self.inspector_width - width).abs() > 0.5 {
            self.inspector_open = open;
            self.inspector_width = width;
            cx.notify();
        }
    }

    /// Applies saved display settings to the drawer controls and the plot.
    pub fn set_display(
        &mut self,
        display: GraphDisplay,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.set_arrows(display.show_arrows, cx);
        self.set_label_threshold(display.label_threshold, cx);
        self.set_node_size_scale(display.node_size_scale, cx);
        self.sync_sliders(window, cx);
    }

    fn sync_sliders(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.label_slider.update(cx, |s, cx| {
            s.set_value((self.filters.label_threshold * 100.0) as f32, window, cx);
        });
        self.size_slider.update(cx, |s, cx| {
            s.set_value((self.filters.node_size_scale * 100.0) as f32, window, cx);
        });
    }

    fn emit_display(&mut self, cx: &mut Context<Self>) {
        cx.emit(GraphDisplayChanged(GraphDisplay {
            show_arrows: self.filters.show_arrows,
            label_threshold: self.filters.label_threshold,
            node_size_scale: self.filters.node_size_scale,
        }));
    }

    /// The settings the drawer holds and the ones the plot draws with.
    #[cfg(test)]
    pub(crate) fn display_for_test(&self, cx: &gpui_kit::App) -> (GraphDisplay, GraphDisplay) {
        let plot = self.plot.read(cx);
        (
            GraphDisplay {
                show_arrows: self.filters.show_arrows,
                label_threshold: self.filters.label_threshold,
                node_size_scale: self.filters.node_size_scale,
            },
            GraphDisplay {
                show_arrows: plot.arrows,
                label_threshold: plot.label_threshold,
                node_size_scale: plot.node_size_scale,
            },
        )
    }

    fn set_arrows(&mut self, arrows: bool, cx: &mut Context<Self>) {
        self.filters.show_arrows = arrows;
        self.plot.update(cx, |p, cx| {
            p.arrows = arrows;
            cx.notify();
        });
        cx.notify();
    }

    fn set_label_threshold(&mut self, threshold: f64, cx: &mut Context<Self>) {
        self.filters.label_threshold = threshold.clamp(0.0, 1.0);
        self.plot.update(cx, |p, cx| {
            p.label_threshold = self.filters.label_threshold;
            cx.notify();
        });
        cx.notify();
    }

    fn set_node_size_scale(&mut self, scale: f64, cx: &mut Context<Self>) {
        self.filters.node_size_scale = scale.clamp(0.5, 2.0);
        self.plot.update(cx, |p, cx| {
            p.set_node_size_scale(self.filters.node_size_scale);
            cx.notify();
        });
        cx.notify();
    }

    pub fn fit(&mut self, cx: &mut Context<Self>) {
        self.plot.update(cx, |p, cx| {
            p.fit();
            cx.notify()
        });
    }

    pub fn zoom_in(&mut self, cx: &mut Context<Self>) {
        self.plot.update(cx, |p, cx| {
            p.zoom_in();
            cx.notify()
        });
    }

    pub fn zoom_out(&mut self, cx: &mut Context<Self>) {
        self.plot.update(cx, |p, cx| {
            p.zoom_out();
            cx.notify()
        });
    }

    pub fn zoom_reset(&mut self, cx: &mut Context<Self>) {
        self.plot.update(cx, |p, cx| {
            p.zoom_reset();
            cx.notify()
        });
    }

    /// Puts the cursor in the search box (the `/` shortcut), opening the drawer & Filters if needed.
    pub fn focus_search(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.phone {
            cx.emit(GraphSheetWanted::Filters);
        } else {
            self.drawer_open = true;
            self.drawer_collapsed = false;
        }
        self.sec_filters_open = true;
        self.input.update(cx, |input, cx| input.focus(window, cx));
        cx.notify();
    }

    /// True when the settings drawer was lying over a narrow window.
    pub fn close_narrow_overlay(&mut self, cx: &mut Context<Self>) -> bool {
        let open = self.narrow_drawer.active() && self.drawer_open;
        if open {
            self.drawer_open = false;
            cx.notify();
        }
        open
    }

    pub fn save_state(&self, cx: &gpui_kit::App) -> SavedGraphState {
        SavedGraphState {
            snapshot: self.snapshot.clone(),
            loaded: self.loaded,
            filters: self.filters.clone(),
            selected: self.selected.clone(),
            drawer_open: self.narrow_drawer.wide(self.drawer_open),
            drawer_collapsed: self.drawer_collapsed,
            sec_filters_open: self.sec_filters_open,
            sec_groups_open: self.sec_groups_open,
            sec_display_open: self.sec_display_open,
            camera: self.plot.read(cx).camera,
        }
    }

    pub fn restore_state(
        &mut self,
        state: SavedGraphState,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.filters = state.filters;
        self.drawer_open = state.drawer_open;
        self.drawer_collapsed = state.drawer_collapsed;
        self.sec_filters_open = state.sec_filters_open;
        self.sec_groups_open = state.sec_groups_open;
        self.sec_display_open = state.sec_display_open;
        let q = self.filters.search.clone();
        self.input
            .update(cx, |inp, cx| inp.set_value(q, window, cx));
        let status_idx = match self.filters.status_bucket {
            StatusBucket::All => 0,
            StatusBucket::OpenActive => 1,
            StatusBucket::DecidedDone => 2,
            StatusBucket::BlockedRisk => 3,
        };
        self.status_select.update(cx, |sel, cx| {
            sel.set_selected_index(Some(IndexPath::new(status_idx)), window, cx);
        });
        self.sync_sliders(window, cx);
        if state.loaded {
            self.snapshot = state.snapshot;
            self.loaded = true;
            self.selected = state.selected.clone();
            self.sync(cx);
            let saved_cam = state.camera;
            self.plot.update(cx, |p, cx| {
                p.set_camera(saved_cam);
                p.auto_fit = false;
                cx.notify();
            });
            if let Some(id) = state.selected {
                self.request_detail(id, cx);
            }
        }
        cx.notify();
    }

    pub fn clear_selection(&mut self, cx: &mut Context<Self>) -> bool {
        if self.close_changes(cx) {
            return true;
        }
        if self.selected.is_none() {
            return false;
        }
        self.plot.update(cx, |p, cx| {
            p.clear_selection();
            cx.notify();
        });
        self.inspect(None, cx);
        true
    }

    pub fn set_mode(&mut self, mode: AppThemeMode, cx: &mut Context<Self>) {
        if self.plot.read(cx).mode != mode {
            self.plot.update(cx, |p, cx| {
                p.mode = mode;
                cx.notify()
            });
            cx.notify();
        }
    }

    pub fn refresh(&mut self, cx: &mut Context<Self>) {
        self.refresh_with_force(false, cx);
    }

    fn refresh_with_force(&mut self, force_full: bool, cx: &mut Context<Self>) {
        if !self.connect_live {
            return;
        }
        if self.loading {
            self.pending = true;
            return;
        }
        let api = self.api.clone();
        let project = self.project.clone();
        let code = self.filters.include_code;
        let inactive = self.filters.needs_inactive();
        let rev = (!force_full && self.loaded).then_some(self.snapshot.revision);
        let Some(job) = self
            .api
            .spawn_future(async move { api.graph_snapshot(&project, code, inactive, rev).await })
        else {
            return;
        };
        self.snapshot_job = Some(AbortOnDrop(job.abort_handle()));
        self.loading = true;
        self.generation += 1;
        let generation = self.generation;
        cx.spawn(async move |this, cx| {
            let result = job.await.map_err(|e| e.to_string()).and_then(|r| r);
            let _ = this.update(cx, |v, cx| {
                if generation != v.generation {
                    return;
                }
                v.loading = false;
                if (code, inactive) == (v.filters.include_code, v.filters.needs_inactive()) {
                    v.error = None;
                    match result {
                        Ok(Some(data)) => {
                            let initial = !v.loaded;
                            v.snapshot = data;
                            v.loaded = true;
                            v.sync_with_layout(initial || force_full, cx);
                            if let Some(id) = v.selected.clone() {
                                if initial {
                                    v.jump(id, cx);
                                } else {
                                    v.request_detail(id, cx);
                                }
                            } else if initial {
                                v.fit(cx);
                            }
                        }
                        Ok(None) => {
                            if v.navigation_pending && v.detail_error.is_some() {
                                if let Some(id) = v.selected.clone() {
                                    v.request_detail(id, cx);
                                }
                            }
                        }
                        Err(e) => v.error = Some(e),
                    }
                }
                v.sync_changes(cx);
                if std::mem::take(&mut v.pending) {
                    v.refresh(cx);
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn reload_snapshot(&mut self, cx: &mut Context<Self>) {
        self.snapshot_job = None;
        self.loading = false;
        self.pending = false;
        self.error = None;
        self.generation += 1;
        self.sync(cx);
        self.refresh_with_force(true, cx);
        cx.notify();
    }

    fn sync(&mut self, cx: &mut Context<Self>) {
        self.sync_with_layout(false, cx);
    }

    fn sync_with_layout(&mut self, full_layout: bool, cx: &mut Context<Self>) {
        let (mut nodes, mut edges, counts, matches) =
            filter_graph(&self.snapshot.nodes, &self.snapshot.edges, &self.filters);
        self.kind_counts = counts;
        self.plot.update(cx, |p, cx| {
            p.search_matches = matches;
            p.arrows = self.filters.show_arrows;
            p.label_threshold = self.filters.label_threshold;
            p.node_size_scale = self.filters.node_size_scale;
            self.overlay = false;
            // Keep a linked node visible across refreshes even outside this filter or layer.
            if let Some(d) = self
                .detail
                .as_ref()
                .filter(|d| !nodes.iter().any(|n| n.id == d.id))
            {
                self.overlay = true;
                edges.extend(d.edges.iter().map(|e| GraphSkeletonEdge {
                    id: e.id.clone(),
                    from: e.from.clone(),
                    to: e.to.clone(),
                    edge_type: e.edge_type.clone(),
                    lifecycle: e.lifecycle.clone(),
                }));
                nodes.push(GraphSkeletonNode {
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
            }
            p.sync_with_layout(nodes, &edges, self.selected.as_deref(), full_layout, cx);
            cx.notify()
        });
    }

    fn refilter(&mut self, reset_fit: bool, cx: &mut Context<Self>) {
        self.overlay = false;
        self.sync(cx);
        if let Some(id) = self.selected.as_deref() {
            if self.plot.read(cx).layout.index_of(id).is_none() {
                self.inspect(None, cx);
            }
        }
        if reset_fit {
            self.fit(cx);
        }
        cx.notify();
    }

    fn reset_filters(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let before_inactive = self.filters.needs_inactive();
        self.filters.reset_filters();
        self.input
            .update(cx, |inp, cx| inp.set_value("", window, cx));
        self.status_select.update(cx, |sel, cx| {
            sel.set_selected_index(Some(IndexPath::default()), window, cx)
        });
        if self.filters.needs_inactive() != before_inactive {
            self.reload_snapshot(cx);
        } else {
            self.refilter(true, cx);
        }
    }

    pub fn jump(&mut self, id: String, cx: &mut Context<Self>) {
        if self.loaded {
            self.inspect(Some(id.clone()), cx);
            self.plot.update(cx, |p, cx| {
                p.jump(&id);
                cx.notify();
            });
            self.navigation_pending = self.plot.read(cx).layout.index_of(&id).is_none();
        } else {
            self.selected = Some(id);
            cx.emit(GraphSheetWanted::Node);
        }
    }

    fn inspect(&mut self, id: Option<String>, cx: &mut Context<Self>) {
        if self.selected != id {
            self.pages = [0; 2];
        }
        self.selected = id.clone();
        self.detail_job = None;
        self.detail = None;
        self.detail_error = None;
        self.navigation_pending = false;
        if self.overlay {
            self.sync(cx);
        }
        self.request += 1;

        cx.notify();
        cx.emit(match id {
            Some(_) => GraphSheetWanted::Node,
            None => GraphSheetWanted::NodeClosed,
        });
        let Some(id) = id else { return };
        self.request_detail(id, cx);
    }

    fn request_detail(&mut self, id: String, cx: &mut Context<Self>) {
        if !self.connect_live {
            return;
        }
        self.request += 1;
        let token = self.request;
        let api = self.api.clone();
        let project = self.project.clone();
        let Some(job) = self
            .api
            .spawn_future(async move { api.graph_detail(&project, &id).await })
        else {
            return;
        };
        self.detail_error = None;
        self.detail_job = Some(AbortOnDrop(job.abort_handle()));
        cx.spawn(async move |this, cx| {
            let result = job
                .await
                .map_err(|e| crate::api::ReadError::temporary(e.to_string()))
                .and_then(|r| r);
            let _ = this.update(cx, |v, cx| {
                if token != v.request {
                    return;
                }
                match result {
                    Ok(detail) => {
                        let outside = v.plot.read(cx).layout.index_of(&detail.id).is_none();
                        let overlay = v.overlay;
                        let id = detail.id.clone();
                        v.detail_error = None;
                        v.detail = Some(detail);
                        if outside || overlay {
                            v.sync(cx);
                        }
                        if v.navigation_pending {
                            v.navigation_pending = false;
                            v.plot.update(cx, |p, cx| {
                                p.jump(&id);
                                cx.notify();
                            });
                        }
                    }
                    Err(e) => {
                        v.detail = None;
                        v.navigation_pending &= e.transient;
                        v.detail_error = Some(e.message);
                        v.sync(cx);
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn toggle_kind(&mut self, index: usize, cx: &mut Context<Self>) {
        if index < self.filters.kinds.len() {
            self.filters.kinds[index] = !self.filters.kinds[index];
            self.refilter(false, cx);
        }
    }

    fn render_rev_pill(&self, p: Palette, cx: &Context<Self>) -> impl IntoElement {
        let plot = self.plot.read(cx);
        let (chip_text, chip_color) = if let Some(err) = &self.error {
            if self.snapshot.nodes.is_empty() {
                (err.clone(), p.danger)
            } else {
                (
                    format!(
                        "rev {} · {} nodes · {} edges",
                        self.snapshot.revision,
                        plot.layout.len(),
                        plot.layout.edges.len(),
                    ),
                    p.text_2,
                )
            }
        } else if self.loading && !self.loaded {
            ("Loading graph…".to_owned(), p.text_2)
        } else {
            let cap_note = if self.snapshot.truncated {
                format!(" (capped at {MAX_LOADED_NODES})")
            } else {
                String::new()
            };
            (
                format!(
                    "rev {} · {} nodes · {} edges{cap_note}",
                    self.snapshot.revision,
                    plot.layout.len(),
                    plot.layout.edges.len()
                ),
                p.text_2,
            )
        };

        let stage_w = self.plot.read(cx).viewport_width();
        let stack_chip = stage_w > 0. && stage_w < 460.;
        div()
            .id("graph-rev-chip")
            .test_support()
            .absolute()
            .bottom(px(if stack_chip && !self.phone { 60. } else { 16. }))
            .left(px(16.))
            .h(px(32.))
            .px(px(12.))
            .rounded(px(10.))
            .bg(p.surface)
            .border_1()
            .border_color(p.border)
            .shadow_md()
            .flex()
            .items_center()
            .text_size(self.small(11.5))
            .text_color(chip_color)
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_mouse_down(MouseButton::Middle, |_, _, cx| cx.stop_propagation())
            .on_scroll(|_, _, cx| cx.stop_propagation())
            .child(chip_text)
    }

    fn render_section_header(
        id: &'static str,
        label: &'static str,
        open: bool,
        p: Palette,
        on_click: impl Fn(&mut Self, &gpui_kit::ClickEvent, &mut Window, &mut Context<Self>) + 'static,
        phone: bool,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        div()
            .id(id)
            .test_support()
            .w_full()
            .when(phone, |this| this.min_h(px(TARGET)))
            .cursor_pointer()
            .flex()
            .items_center()
            .gap(px(6.))
            .on_click(cx.listener(on_click))
            .child(
                Icon::new(if open {
                    AssetIcon::ChevronDown
                } else {
                    AssetIcon::ChevronRight
                })
                .xsmall()
                .text_color(p.text_2),
            )
            .child(
                div()
                    .text_size(px(13.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(p.text)
                    .child(label),
            )
    }

    fn render_switch_row(
        id: &'static str,
        label: &'static str,
        checked: bool,
        p: Palette,
        phone: bool,
        on_change: impl Fn(&mut Self, bool, &mut Context<Self>) + 'static,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let dark = p.bg_app.to_rgb().r < 0.5;
        let off_bg = if dark { hex(0x33333a) } else { hex(0xd4d4d8) };
        let off_thumb = if dark { hex(0xc4c4cc) } else { hex(0xffffff) };
        div()
            .flex()
            .items_center()
            .justify_between()
            .gap(px(8.))
            .child(div().text_size(px(12.5)).text_color(p.text_2).child(label))
            .child({
                let knob = div()
                    .w(px(30.))
                    .h(px(16.))
                    .p(px(2.))
                    .rounded_full()
                    .border_1()
                    .border_color(if checked { p.accent } else { p.border_strong })
                    .bg(if checked { p.accent } else { off_bg })
                    .flex()
                    .items_center()
                    .when(checked, |this| this.justify_end())
                    .when(!checked, |this| this.justify_start())
                    .child(div().size(px(10.)).rounded_full().bg(if checked {
                        hex(0xffffff)
                    } else {
                        off_thumb
                    }));
                div()
                    .id(id)
                    .test_support()
                    .flex()
                    .items_center()
                    .justify_end()
                    .cursor_pointer()
                    .when(phone, |this| this.size(px(TARGET)))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        on_change(this, !checked, cx);
                    }))
                    .child(knob)
            })
    }

    /// Filters, groups and display, for the drawer and for a phone's sheet.
    fn settings_sections(
        &self,
        mode: AppThemeMode,
        p: Palette,
        cx: &mut Context<Self>,
    ) -> gpui_kit::Div {
        let dark = mode.is_dark();
        let phone = self.phone;
        let side = px(if phone { 0. } else { 14. });

        let mut kind_rows = Vec::with_capacity(3);
        let mut group_rows = Vec::with_capacity(3);
        for pair in KindGroup::ALL.chunks(2) {
            let k_cells = pair.iter().map(|&group| {
                let idx = group.index();
                let on = self.filters.kinds[idx];
                div()
                    .id(("graph-kind", idx))
                    .test_support()
                    .flex_1()
                    .min_w_0()
                    .h(px(if phone { TARGET } else { 26. }))
                    .px(px(10.))
                    .rounded_full()
                    .border_1()
                    .border_color(if on { p.border_strong } else { p.border })
                    .bg(if on { p.surface } else { p.surface_sidebar })
                    .opacity(if on { 1.0 } else { 0.48 })
                    .cursor_pointer()
                    .hover(|st| st.bg(p.surface_2))
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .on_click(cx.listener(move |this, _, _, cx| this.toggle_kind(idx, cx)))
                    .child(
                        div()
                            .size(px(8.))
                            .flex_none()
                            .rounded_full()
                            .bg(plot::kind_color(group, dark)),
                    )
                    .child(
                        div()
                            .text_size(self.small(11.5))
                            .font_weight(if on {
                                FontWeight::MEDIUM
                            } else {
                                FontWeight::NORMAL
                            })
                            .text_color(if on { p.text } else { p.text_2 })
                            .truncate()
                            .child(group.label()),
                    )
            });
            kind_rows.push(div().flex().gap(px(6.)).children(k_cells));

            let g_cells = pair.iter().map(|&group| {
                let idx = group.index();
                let on = self.filters.kinds[idx];
                let count = self.kind_counts[idx];
                div()
                    .id(("graph-group", idx))
                    .test_support()
                    .flex_1()
                    .min_w_0()
                    .px(px(4.))
                    .py(px(3.))
                    .when(phone, |this| this.min_h(px(TARGET)))
                    .rounded(px(4.))
                    .opacity(if on { 1.0 } else { 0.45 })
                    .cursor_pointer()
                    .hover(|st| st.bg(p.surface_2))
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .on_click(cx.listener(move |this, _, _, cx| this.toggle_kind(idx, cx)))
                    .child(
                        div()
                            .size(px(8.))
                            .flex_none()
                            .rounded_full()
                            .bg(plot::kind_color(group, dark)),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_size(px(12.))
                            .text_color(p.text_2)
                            .child(group.label()),
                    )
                    .child(
                        div()
                            .text_size(self.small(11.5))
                            .text_color(p.text_3)
                            .child(count.to_string()),
                    )
            });
            group_rows.push(div().flex().gap(px(6.)).children(g_cells));
        }

        let thresh_pct = format!("{:.0}%", self.filters.label_threshold * 100.);
        let size_lbl = format!("{:.1}×", self.filters.node_size_scale);

        div()
            .flex()
            .flex_col()
            .child(
                div()
                    .px(side)
                    .py(px(10.))
                    .border_b_1()
                    .border_color(p.border)
                    .flex()
                    .flex_col()
                    .gap(px(8.))
                    .child(Self::render_section_header(
                        "graph-sec-filters",
                        "Filters",
                        self.sec_filters_open,
                        p,
                        |this, _, _, cx| {
                            this.sec_filters_open = !this.sec_filters_open;
                            cx.notify();
                        },
                        phone,
                        cx,
                    ))
                    .when(self.sec_filters_open, |this| {
                        this.child(
                            Input::new(&self.input)
                                .id("graph-search")
                                .small()
                                .map(|i| crate::touch_input::sized(i, phone)),
                        )
                        .child(Self::render_switch_row(
                            "graph-flag-hide-superseded",
                            "Hide superseded",
                            self.filters.hide_superseded,
                            p,
                            phone,
                            |this, checked, cx| {
                                let before = this.filters.needs_inactive();
                                this.filters.hide_superseded = checked;
                                if this.filters.needs_inactive() != before {
                                    this.reload_snapshot(cx);
                                } else {
                                    this.refilter(false, cx);
                                }
                            },
                            cx,
                        ))
                        .child(Self::render_switch_row(
                            "graph-flag-hide-archived",
                            "Hide archived",
                            self.filters.hide_archived,
                            p,
                            phone,
                            |this, checked, cx| {
                                let before = this.filters.needs_inactive();
                                this.filters.hide_archived = checked;
                                if this.filters.needs_inactive() != before {
                                    this.reload_snapshot(cx);
                                } else {
                                    this.refilter(false, cx);
                                }
                            },
                            cx,
                        ))
                        .child(Self::render_switch_row(
                            "graph-flag-include-code",
                            "Show code layer",
                            self.filters.include_code,
                            p,
                            phone,
                            |this, checked, cx| {
                                this.filters.include_code = checked;
                                this.reload_snapshot(cx);
                            },
                            cx,
                        ))
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .justify_between()
                                .gap(px(8.))
                                .child(
                                    div()
                                        .text_size(px(12.5))
                                        .text_color(p.text_2)
                                        .child("Status"),
                                )
                                .child(
                                    div().w(px(142.)).child(
                                        Select::new(&self.status_select)
                                            .id("graph-status-select")
                                            .small()
                                            .map(|s| crate::touch_input::sized(s, phone))
                                            .menu_width(px(156.)),
                                    ),
                                ),
                        )
                        .child(
                            div()
                                .pt(px(2.))
                                .text_size(self.small(10.5))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(p.text_3)
                                .child("KINDS"),
                        )
                        .child(div().flex().flex_col().gap(px(6.)).children(kind_rows))
                    }),
            )
            .child(
                div()
                    .px(side)
                    .py(px(10.))
                    .border_b_1()
                    .border_color(p.border)
                    .flex()
                    .flex_col()
                    .gap(px(8.))
                    .child(Self::render_section_header(
                        "graph-sec-groups",
                        "Groups",
                        self.sec_groups_open,
                        p,
                        |this, _, _, cx| {
                            this.sec_groups_open = !this.sec_groups_open;
                            cx.notify();
                        },
                        phone,
                        cx,
                    ))
                    .when(self.sec_groups_open, |this| {
                        this.child(div().flex().flex_col().gap(px(4.)).children(group_rows))
                    }),
            )
            .child(
                div()
                    .px(side)
                    .py(px(10.))
                    .flex()
                    .flex_col()
                    .gap(px(8.))
                    .child(Self::render_section_header(
                        "graph-sec-display",
                        "Display",
                        self.sec_display_open,
                        p,
                        |this, _, _, cx| {
                            this.sec_display_open = !this.sec_display_open;
                            cx.notify();
                        },
                        phone,
                        cx,
                    ))
                    .when(self.sec_display_open, |this| {
                        this.child(Self::render_switch_row(
                            "graph-flag-show-arrows",
                            "Arrows",
                            self.filters.show_arrows,
                            p,
                            phone,
                            |this, checked, cx| {
                                this.set_arrows(checked, cx);
                                this.emit_display(cx);
                            },
                            cx,
                        ))
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .justify_between()
                                .child(
                                    div()
                                        .text_size(px(12.5))
                                        .text_color(p.text_2)
                                        .child("Label threshold"),
                                )
                                .child(
                                    div()
                                        .id("graph-thresh-val")
                                        .test_support()
                                        .text_size(self.small(11.5))
                                        .text_color(p.text_3)
                                        .child(thresh_pct),
                                ),
                        )
                        .child(
                            Slider::new(&self.label_slider)
                                .horizontal()
                                .bg(p.accent)
                                .accessibility_label("Label threshold"),
                        )
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .justify_between()
                                .child(
                                    div()
                                        .text_size(px(12.5))
                                        .text_color(p.text_2)
                                        .child("Node size"),
                                )
                                .child(
                                    div()
                                        .id("graph-size-val")
                                        .test_support()
                                        .text_size(self.small(11.5))
                                        .text_color(p.text_3)
                                        .child(size_lbl),
                                ),
                        )
                        .child(
                            Slider::new(&self.size_slider)
                                .horizontal()
                                .bg(p.accent)
                                .accessibility_label("Node size"),
                        )
                        .child(
                            Button::new("graph-relayout")
                                .small()
                                .map(|b| crate::touch_input::sized(b, phone))
                                .outline()
                                .w_full()
                                .icon(Icon::new(AssetIcon::RefreshCw))
                                .label("Re-run layout")
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.plot.update(cx, |plot, cx| {
                                        plot.rerun_layout();
                                        cx.notify();
                                    });
                                })),
                        )
                    }),
            )
    }

    fn render_settings_drawer(
        &self,
        mode: AppThemeMode,
        p: Palette,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        if !self.drawer_open || self.phone {
            let phone = self.phone;
            return div()
                .id("graph-drawer-open")
                .test_support()
                .absolute()
                .top(px(16.))
                .right(px(16.))
                .h(px(if phone { TARGET } else { 32. }))
                .px(px(12.))
                .rounded(px(10.))
                .bg(p.surface)
                .border_1()
                .border_color(p.border)
                .shadow_md()
                .cursor_pointer()
                .hover(|st| st.bg(p.surface_2))
                .flex()
                .items_center()
                .gap(px(6.))
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_mouse_down(MouseButton::Middle, |_, _, cx| cx.stop_propagation())
                .on_scroll(|_, _, cx| cx.stop_propagation())
                .on_click(cx.listener(|this, _, _, cx| {
                    if this.phone {
                        cx.emit(GraphSheetWanted::Filters);
                    } else {
                        this.drawer_open = true;
                        cx.notify();
                    }
                }))
                .child(
                    Icon::new(AssetIcon::SlidersHorizontal)
                        .xsmall()
                        .text_color(p.text_2),
                )
                .child(
                    div()
                        .text_size(px(12.5))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(p.text)
                        .child("Graph settings"),
                )
                .into_any_element();
        }

        let stage_h = self.plot.read(cx).viewport_height();
        let max_body_h = if stage_h > 0. {
            (stage_h - 124.).clamp(48., 700.)
        } else {
            480.
        };

        let header = div()
            .px(px(12.))
            .py(px(8.))
            .when(!self.drawer_collapsed, |this| {
                this.border_b_1().border_color(p.border)
            })
            .flex()
            .items_center()
            .justify_between()
            .child(
                div()
                    .text_size(px(13.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(p.text)
                    .child("Graph settings"),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(2.))
                    .child(
                        Button::new("graph-drawer-collapse")
                            .small()
                            .ghost()
                            .icon(Icon::new(if self.drawer_collapsed {
                                AssetIcon::ChevronDown
                            } else {
                                AssetIcon::ChevronUp
                            }))
                            .tooltip(if self.drawer_collapsed {
                                "Expand drawer"
                            } else {
                                "Collapse drawer"
                            })
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.drawer_collapsed = !this.drawer_collapsed;
                                cx.notify();
                            })),
                    )
                    .child(
                        Button::new("graph-drawer-close")
                            .small()
                            .ghost()
                            .icon(Icon::new(AssetIcon::X))
                            .tooltip("Close drawer")
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.drawer_open = false;
                                cx.notify();
                            })),
                    ),
            );

        let body = div()
            .id("graph-drawer-body")
            .overflow_y_scroll()
            .max_h(px(max_body_h))
            .child(self.settings_sections(mode, p, cx));

        div()
            .id("graph-drawer")
            .test_support()
            .absolute()
            .top(px(16.))
            .right(px(16.))
            .w(px(268.))
            .rounded(px(10.))
            .bg(p.surface)
            .border_1()
            .border_color(p.border)
            .shadow_md()
            .flex()
            .flex_col()
            .overflow_hidden()
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_mouse_down(MouseButton::Middle, |_, _, cx| cx.stop_propagation())
            .on_scroll(|_, _, cx| cx.stop_propagation())
            .child(header)
            .when(!self.drawer_collapsed, |this| this.child(body))
            .into_any_element()
    }

    fn render_stage_overlay(&self, p: Palette, cx: &mut Context<Self>) -> Option<AnyElement> {
        let layout_empty = self.plot.read(cx).layout.is_empty();
        let (icon, title, body, action) = if self.loading && self.snapshot.nodes.is_empty() {
            (
                AssetIcon::Network,
                "Loading graph…",
                "Fetching project knowledge nodes and edges.".to_owned(),
                None,
            )
        } else if let Some(err) = self
            .error
            .as_ref()
            .filter(|_| self.snapshot.nodes.is_empty())
        {
            (
                AssetIcon::TriangleAlert,
                "Could not load graph",
                err.clone(),
                Some(("graph-retry", "Try again", true)),
            )
        } else if self.loaded && self.snapshot.nodes.is_empty() {
            (
                AssetIcon::Network,
                "No graph nodes yet",
                "Agents contribute decisions, tasks, specs, and status notes to this graph over MCP.".to_owned(),
                None,
            )
        } else if self.loaded && !self.snapshot.nodes.is_empty() && layout_empty {
            (
                AssetIcon::Search,
                "No nodes match these filters",
                "Adjust search, status, or kind toggles in Graph settings.".to_owned(),
                Some(("graph-reset-filters", "Reset filters", false)),
            )
        } else {
            return None;
        };

        let mut card = div()
            .id("graph-stage-empty")
            .w(px(340.))
            .p(px(24.))
            .rounded(px(12.))
            .bg(p.surface)
            .border_1()
            .border_color(p.border)
            .shadow_md()
            .flex()
            .flex_col()
            .items_center()
            .gap(px(10.))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_mouse_down(MouseButton::Middle, |_, _, cx| cx.stop_propagation())
            .child(
                div()
                    .size(px(42.))
                    .rounded(px(10.))
                    .bg(p.surface_2)
                    .border_1()
                    .border_color(p.border)
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(Icon::new(icon).text_color(p.text_2)),
            )
            .child(
                div()
                    .text_size(px(15.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(p.text)
                    .text_align(TextAlign::Center)
                    .child(title),
            )
            .child(
                div()
                    .text_size(px(12.5))
                    .text_color(p.text_2)
                    .text_align(TextAlign::Center)
                    .child(body),
            );

        if let Some((btn_id, btn_label, is_retry)) = action {
            card = card.child(
                Button::new(btn_id)
                    .small()
                    .primary()
                    .label(btn_label)
                    .on_click(cx.listener(move |this, _, window, cx| {
                        if is_retry {
                            this.refresh(cx);
                        } else {
                            this.reset_filters(window, cx);
                        }
                    })),
            );
        }

        Some(
            div()
                .absolute()
                .inset_0()
                .flex()
                .items_center()
                .justify_center()
                .child(card)
                .into_any_element(),
        )
    }

    fn inspector(&self, mode: AppThemeMode, cx: &mut Context<Self>) -> AnyElement {
        let p = palette(mode);
        let dark = mode.is_dark();
        let phone = self.phone;
        let rail = div()
            .id("graph-inspector")
            .test_support()
            .max_w_full()
            .flex_shrink_0()
            .bg(p.surface);
        // A phone's sheet has the width, and scrolls.
        let rail = if phone {
            rail.w_full()
        } else {
            rail.w(px(self.inspector_width)).h_full()
        };

        let Some(selected_id) = self.selected.clone() else {
            return rail
                .child(
                    div()
                        .id("graph-inspector-empty")
                        .test_support()
                        .size_full()
                        .px(px(24.))
                        .flex()
                        .flex_col()
                        .items_center()
                        .justify_center()
                        .gap(px(10.))
                        .child(
                            div()
                                .size(px(44.))
                                .rounded(px(12.))
                                .bg(p.surface_2)
                                .border_1()
                                .border_color(p.border)
                                .flex()
                                .items_center()
                                .justify_center()
                                .child(Icon::new(AssetIcon::Network).text_color(p.text_2)),
                        )
                        .child(
                            div()
                                .text_size(px(15.))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(p.text)
                                .text_align(TextAlign::Center)
                                .child("Select a node"),
                        )
                        .child(
                            div()
                                .text_size(px(12.5))
                                .text_color(p.text_2)
                                .text_align(TextAlign::Center)
                                .child("Click any node on the graph to inspect its body, provenance, linked docs, and 1-hop neighbors."),
                        )
                        .child(
                            div()
                                .pt(px(4.))
                                .text_size(self.small(11.5))
                                .text_color(p.text_3)
                                .text_align(TextAlign::Center)
                                .child("Read-only · Structurally checked, not verified."),
                        ),
                )
                .into_any_element();
        };

        let rail = rail
            .when(!phone, |this| this.overflow_y_scroll().p_4())
            .text_sm()
            .text_color(p.text);
        let skel = self.snapshot.nodes.iter().find(|n| n.id == selected_id);
        let detail = self.detail.as_ref().filter(|d| d.id == selected_id);
        if skel.is_none() && detail.is_none() {
            if let Some(err) = self.detail_error.clone() {
                return rail
                    .child(
                        div()
                            .id("graph-node-not-found")
                            .test_support()
                            .flex()
                            .flex_col()
                            .gap_2()
                            .child(
                                div()
                                    .text_sm()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(p.text)
                                    .child("Node not found"),
                            )
                            .child(
                                div()
                                    .text_size(self.small(11.5))
                                    .text_color(p.text_3)
                                    .child(selected_id),
                            )
                            .child(div().text_size(px(12.5)).text_color(p.danger).child(err))
                            .child(
                                Button::new("graph-clear-missing")
                                    .map(|b| crate::touch_input::sized(b, phone))
                                    .small()
                                    .outline()
                                    .label("Clear selection")
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.clear_selection(cx);
                                    })),
                            ),
                    )
                    .into_any_element();
            }
        }
        let group = detail
            .map(GraphNodeDetail::kind_group)
            .or_else(|| skel.map(GraphSkeletonNode::kind_group))
            .unwrap_or(KindGroup::Spec);
        let (badge_bg_hex, badge_fg_hex) = group.badge_colors(dark);
        let badge_bg = hex(u32::from_str_radix(&badge_bg_hex[1..], 16).unwrap_or_default());
        let badge_fg = hex(u32::from_str_radix(&badge_fg_hex[1..], 16).unwrap_or_default());

        let node_type = detail
            .map(|d| d.node_type.as_str())
            .or_else(|| skel.map(|n| n.node_type.as_str()))
            .unwrap_or("node");
        let raw_title = detail
            .map(|d| d.title.as_str())
            .or_else(|| skel.map(GraphSkeletonNode::display_title))
            .unwrap_or("");
        let title = if raw_title.trim().is_empty() {
            selected_id.clone()
        } else {
            raw_title.to_owned()
        };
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

        let header = div()
            .flex()
            .items_center()
            .justify_between()
            .gap(px(8.))
            .child(
                div()
                    .flex()
                    .items_center()
                    .flex_wrap()
                    .gap(px(6.))
                    .child(
                        div()
                            .px(px(10.))
                            .py(px(3.))
                            .rounded_full()
                            .bg(badge_bg)
                            .text_color(badge_fg)
                            .text_size(self.small(11.5))
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(group.label()),
                    )
                    .when(node_type != group.label(), |this| {
                        this.child(
                            div()
                                .px(px(8.))
                                .py(px(2.))
                                .rounded_full()
                                .bg(p.surface_2)
                                .text_color(p.text_2)
                                .text_size(self.small(11.))
                                .child(node_type.to_owned()),
                        )
                    }),
            )
            .when(!phone, |this| {
                this.child(
                    Button::new("graph-inspector-close")
                        .small()
                        .ghost()
                        .icon(Icon::new(AssetIcon::X))
                        .tooltip("Close inspector")
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.clear_selection(cx);
                        })),
                )
            });

        let mut meta_parts = vec![status.to_owned(), format!("rev {rev}")];
        if !derivation.is_empty() {
            meta_parts.push(derivation.to_owned());
        }
        if !layer.is_empty() {
            meta_parts.push(layer.to_owned());
        }

        let mut content = div()
            .flex()
            .flex_col()
            .gap_3()
            .child(header)
            .when(!phone, |this| {
                this.child(
                    div()
                        .text_lg()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(p.text)
                        .child(title),
                )
            })
            .child(
                div()
                    .text_size(px(12.))
                    .text_color(p.text_2)
                    .child(meta_parts.join(" · ")),
            );

        let Some(d) = detail else {
            content = content.child(
                div()
                    .text_size(px(12.5))
                    .text_color(if self.detail_error.is_some() {
                        p.danger
                    } else {
                        p.text_2
                    })
                    .child(
                        self.detail_error
                            .clone()
                            .unwrap_or_else(|| "Loading details…".to_owned()),
                    ),
            );
            return rail.child(content).into_any_element();
        };

        let body_text = d.body.trim();
        let body_el: AnyElement = if body_text.is_empty() {
            div()
                .text_size(px(12.5))
                .text_color(p.text_3)
                .child("No body recorded.")
                .into_any_element()
        } else {
            markdown(body_text, cx).into_any_element()
        };
        content = content
            .child(
                div()
                    .text_size(self.small(10.5))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(p.text_3)
                    .child("BODY"),
            )
            .child(body_el);

        let node_map: std::collections::HashMap<_, _> = self
            .snapshot
            .nodes
            .iter()
            .map(|n| (n.id.as_str(), n))
            .collect();

        let mut prov_rows: Vec<AnyElement> = Vec::new();
        for (i, item) in d.provenance.iter().enumerate() {
            match item {
                ProvenanceItem::Repo {
                    path,
                    commit,
                    start_line,
                    end_line,
                    ..
                } => {
                    let sha = short_sha(commit).to_owned();
                    let loc = if *start_line > 0 {
                        if *end_line > *start_line {
                            format!("{path}:L{start_line}-{end_line}")
                        } else {
                            format!("{path}:L{start_line}")
                        }
                    } else {
                        path.clone()
                    };
                    if let Some(ws_path) = item.workspace_doc_path() {
                        let ws_path = ws_path.to_owned();
                        prov_rows.push(
                            div()
                                .id(("graph-prov-ws", i))
                                .when(phone, |this| this.min_h(px(TARGET)))
                                .cursor_pointer()
                                .rounded_md()
                                .p_2()
                                .bg(p.surface_2)
                                .hover(|st| st.bg(p.accent_soft))
                                .flex()
                                .items_center()
                                .gap(px(6.))
                                .on_click(cx.listener(move |_, _, _, cx| {
                                    cx.emit(OpenWorkspaceDoc(ws_path.clone()));
                                }))
                                .child(
                                    Icon::new(AssetIcon::FileText)
                                        .xsmall()
                                        .text_color(p.accent_text),
                                )
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w_0()
                                        .truncate()
                                        .text_size(px(12.))
                                        .text_color(p.accent_text)
                                        .child(loc),
                                )
                                .child(
                                    div()
                                        .text_size(self.small(11.))
                                        .text_color(p.text_3)
                                        .child(sha),
                                )
                                .into_any_element(),
                        );
                    } else {
                        prov_rows.push(
                            div()
                                .rounded_md()
                                .p_2()
                                .bg(p.surface_2)
                                .flex()
                                .items_center()
                                .gap(px(6.))
                                .child(Icon::new(AssetIcon::Code).xsmall().text_color(p.text_2))
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w_0()
                                        .truncate()
                                        .text_size(px(12.))
                                        .text_color(p.text_2)
                                        .child(loc),
                                )
                                .child(
                                    div()
                                        .text_size(self.small(11.))
                                        .text_color(p.text_3)
                                        .child(sha),
                                )
                                .into_any_element(),
                        );
                    }
                }
                ProvenanceItem::Url { url } if is_safe_http_url(url) => {
                    let url_open = url.clone();
                    prov_rows.push(
                        div()
                            .id(("source", i))
                            .when(phone, |this| this.min_h(px(TARGET)))
                            .cursor_pointer()
                            .rounded_md()
                            .p_2()
                            .bg(p.surface_2)
                            .hover(|st| st.bg(p.accent_soft))
                            .flex()
                            .items_center()
                            .gap(px(6.))
                            .on_click(move |_, _, cx| cx.open_url(&url_open))
                            .child(
                                Icon::new(AssetIcon::ExternalLink)
                                    .xsmall()
                                    .text_color(p.accent_text),
                            )
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .truncate()
                                    .text_size(px(12.))
                                    .text_color(p.accent_text)
                                    .child(url_label(url)),
                            )
                            .into_any_element(),
                    );
                }
                ProvenanceItem::Node { node_ref } | ProvenanceItem::Excerpt { node_ref } => {
                    let lbl = node_map
                        .get(node_ref.as_str())
                        .map(|n| n.display_title().to_owned())
                        .unwrap_or_else(|| node_ref.chars().take(8).collect());
                    let target = node_ref.clone();
                    prov_rows.push(
                        div()
                            .id(("graph-prov-node", i))
                            .when(phone, |this| this.min_h(px(TARGET)))
                            .cursor_pointer()
                            .rounded_md()
                            .p_2()
                            .bg(p.surface_2)
                            .hover(|st| st.bg(p.accent_soft))
                            .flex()
                            .items_center()
                            .gap(px(6.))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.jump(target.clone(), cx);
                            }))
                            .child(
                                Icon::new(AssetIcon::Link)
                                    .xsmall()
                                    .text_color(p.accent_text),
                            )
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .truncate()
                                    .text_size(px(12.))
                                    .text_color(p.accent_text)
                                    .child(lbl),
                            )
                            .into_any_element(),
                    );
                }
                ProvenanceItem::Contribution { id: cid } => {
                    prov_rows.push(
                        div()
                            .rounded_md()
                            .p_2()
                            .bg(p.surface_2)
                            .flex()
                            .items_center()
                            .gap(px(6.))
                            .child(Icon::new(AssetIcon::Info).xsmall().text_color(p.text_2))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .truncate()
                                    .text_size(px(12.))
                                    .text_color(p.text_2)
                                    .child(format!("contribution {cid}")),
                            )
                            .into_any_element(),
                    );
                }
                ProvenanceItem::BoardElement {
                    board_id,
                    element_id,
                    ..
                } => {
                    let b: String = board_id.chars().take(8).collect();
                    let e: String = element_id.chars().take(8).collect();
                    let bid = board_id.clone();
                    let eid = element_id.clone();
                    prov_rows.push(
                        div()
                            .id(("graph-prov-board", i))
                            .when(phone, |this| this.min_h(px(TARGET)))
                            .test_support()
                            .cursor_pointer()
                            .rounded_md()
                            .p_2()
                            .bg(p.surface_2)
                            .hover(|st| st.bg(p.accent_soft))
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap(px(6.))
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(px(6.))
                                    .min_w_0()
                                    .child(
                                        Icon::new(AssetIcon::Frame)
                                            .xsmall()
                                            .text_color(p.accent_text),
                                    )
                                    .child(
                                        div()
                                            .truncate()
                                            .text_size(px(12.))
                                            .text_color(p.text)
                                            .child(format!("board {b} · {e}")),
                                    ),
                            )
                            .child(
                                Icon::new(AssetIcon::ExternalLink)
                                    .xsmall()
                                    .text_color(p.text_3),
                            )
                            .on_click(cx.listener(move |_, _, _, cx| {
                                cx.emit(OpenBoardElement {
                                    board_id: bid.clone(),
                                    element_id: eid.clone(),
                                });
                            }))
                            .into_any_element(),
                    );
                }
                ProvenanceItem::Url { .. } => {}
            }
        }

        content = content.child(
            div()
                .text_size(self.small(10.5))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(p.text_3)
                .child("LINKED & EVIDENCE"),
        );
        if prov_rows.is_empty() {
            content = content.child(
                div()
                    .text_size(px(12.))
                    .text_color(p.text_3)
                    .child("No external links or file provenance."),
            );
        } else {
            content = content.child(div().flex().flex_col().gap(px(4.)).children(prov_rows));
        }

        let (sup, sup_by) = d.supersede_links();
        if !sup.is_empty() || !sup_by.is_empty() || d.merged_into.is_some() {
            let mut sup_rows = Vec::new();
            let items = sup
                .into_iter()
                .map(|id| ("supersedes", id))
                .chain(sup_by.into_iter().map(|id| ("superseded by", id)))
                .chain(d.merged_into.as_deref().map(|id| ("merged into", id)));
            for (idx, (rel, target_id)) in items.enumerate() {
                let lbl = node_map
                    .get(target_id)
                    .map(|n| n.display_title().to_owned())
                    .unwrap_or_else(|| target_id.chars().take(8).collect());
                let jump_id = target_id.to_owned();
                sup_rows.push(
                    div()
                        .id(("graph-sup", idx))
                        .when(phone, |this| this.min_h(px(TARGET)))
                        .cursor_pointer()
                        .rounded_md()
                        .p_2()
                        .bg(p.surface_2)
                        .hover(|st| st.bg(p.accent_soft))
                        .flex()
                        .items_center()
                        .gap(px(6.))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.jump(jump_id.clone(), cx);
                        }))
                        .child(
                            div()
                                .text_size(self.small(11.))
                                .text_color(p.text_3)
                                .child(rel),
                        )
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .truncate()
                                .text_size(px(12.))
                                .text_color(p.text)
                                .child(lbl),
                        ),
                );
            }
            content = content
                .child(
                    div()
                        .text_size(self.small(10.5))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(p.text_3)
                        .child("SUPERSEDE HISTORY"),
                )
                .child(div().flex().flex_col().gap(px(4.)).children(sup_rows));
        }

        if d.truncated_edges {
            content = content.child(
                div()
                    .text_size(px(12.))
                    .text_color(p.text_3)
                    .child("Some connections were omitted by the graph limit."),
            );
        }

        let neighbor_total = {
            let mut seen = HashSet::new();
            d.edges
                .iter()
                .filter(|e| {
                    let (other, dir) = if e.from == d.id {
                        (&e.to, "out")
                    } else {
                        (&e.from, "in")
                    };
                    other != &d.id && seen.insert((other.as_str(), e.edge_type.as_str(), dir))
                })
                .count()
        };
        content = content.child(
            div()
                .text_size(self.small(10.5))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(p.text_3)
                .child(format!("NEIGHBORS ({neighbor_total})")),
        );

        const PAGE: usize = 40;
        let mut any_neighbor = false;
        let mut row_idx = 0usize;
        for outgoing in [true, false] {
            let direction = usize::from(outgoing);
            let mut seen_dir = HashSet::new();
            let deduped: Vec<_> = d
                .edges
                .iter()
                .filter(|e| (e.from == d.id) == outgoing && e.from != e.to)
                .filter(|e| {
                    let other = if outgoing {
                        e.to.as_str()
                    } else {
                        e.from.as_str()
                    };
                    seen_dir.insert((other, e.edge_type.as_str()))
                })
                .collect();
            let total = deduped.len();
            let page = self.pages[direction].min(total.saturating_sub(1) / PAGE);
            let mut links = vec![];
            for e in deduped.into_iter().skip(page * PAGE).take(PAGE) {
                any_neighbor = true;
                let id = if outgoing { &e.to } else { &e.from }.clone();
                let nb = node_map.get(id.as_str()).copied();
                let title = nb.map(GraphSkeletonNode::display_title).unwrap_or(&id);
                let nb_group = nb
                    .map(GraphSkeletonNode::kind_group)
                    .unwrap_or(KindGroup::Spec);
                let edge_row_id = format!("graph-edge-{row_idx}");
                row_idx += 1;
                links.push(
                    div()
                        .id(edge_row_id)
                        .when(phone, |this| this.min_h(px(TARGET)))
                        .test_support()
                        .cursor_pointer()
                        .rounded_md()
                        .p_2()
                        .bg(p.surface_2)
                        .hover(move |s| s.bg(p.accent_soft))
                        .flex()
                        .items_center()
                        .gap(px(8.))
                        .child(
                            div()
                                .size(px(8.))
                                .flex_none()
                                .rounded_full()
                                .bg(plot::kind_color(nb_group, dark)),
                        )
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .flex()
                                .flex_col()
                                .child(
                                    div()
                                        .truncate()
                                        .text_size(px(12.5))
                                        .text_color(p.text)
                                        .child(title.to_owned()),
                                )
                                .child(
                                    div().text_size(self.small(11.)).text_color(p.text_2).child(
                                        format!(
                                            "{} · {}",
                                            e.edge_type.replace('_', " "),
                                            nb_group.label()
                                        ),
                                    ),
                                ),
                        )
                        .on_click(cx.listener(move |this, _, _, cx| this.jump(id.clone(), cx))),
                );
            }
            if !links.is_empty() {
                content = content
                    .child(
                        div()
                            .text_size(self.small(11.5))
                            .text_color(p.text_2)
                            .child(if outgoing { "Outgoing" } else { "Incoming" }),
                    )
                    .children(links);
                if total > PAGE {
                    content = content.child(
                        div()
                            .id(("edge-page", direction))
                            .when(phone, |this| this.min_h(px(TARGET)))
                            .text_size(px(12.))
                            .text_color(p.accent_text)
                            .cursor_pointer()
                            .child(format!(
                                "Page {} of {} / Next",
                                page + 1,
                                total.div_ceil(PAGE)
                            ))
                            .on_click(cx.listener(move |v, _, _, cx| {
                                v.pages[direction] = (page + 1) % total.div_ceil(PAGE);
                                cx.notify();
                            })),
                    );
                }
            }
        }
        if !any_neighbor {
            content = content.child(
                div()
                    .text_size(px(12.))
                    .text_color(p.text_3)
                    .child("No connected neighbors."),
            );
        }

        let primary_doc = d.primary_workspace_doc().map(str::to_owned);
        let copy_id = d.id.clone();
        let focus_id = d.id.clone();
        let mut actions = div().pt(px(4.)).flex().flex_wrap().gap(px(6.));
        if let Some(doc_path) = primary_doc {
            actions = actions.child(
                Button::new("graph-open-doc")
                    .map(|b| crate::touch_input::sized(b, phone))
                    .small()
                    .primary()
                    .w_full()
                    .icon(Icon::new(AssetIcon::ExternalLink))
                    .label("Open linked doc")
                    .on_click(cx.listener(move |_, _, _, cx| {
                        cx.emit(OpenWorkspaceDoc(doc_path.clone()));
                    })),
            );
        }
        actions = actions
            .child(
                Button::new("graph-copy-id")
                    .map(|b| crate::touch_input::sized(b, phone))
                    .small()
                    .outline()
                    .flex_1()
                    .min_w(px(96.))
                    .icon(Icon::new(AssetIcon::Copy))
                    .label("Copy id")
                    .on_click(move |_, _, cx| {
                        cx.write_to_clipboard(ClipboardItem::new_string(copy_id.clone()));
                    }),
            )
            .child(
                Button::new("graph-focus-node")
                    .map(|b| crate::touch_input::sized(b, phone))
                    .small()
                    .outline()
                    .flex_1()
                    .min_w(px(104.))
                    .icon(Icon::new(AssetIcon::Crosshair))
                    .label("Focus node")
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.plot.update(cx, |plot, cx| {
                            plot.center_on(&focus_id);
                            cx.notify();
                        });
                    })),
            );

        content = content.child(actions).child(
            div()
                .pt(px(2.))
                .text_size(self.small(11.))
                .text_color(p.text_3)
                .child("Read-only: agents write via MCP · Structurally checked, not verified."),
        );

        rail.child(content).into_any_element()
    }
}

impl Render for GraphView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let mode = self.plot.read(cx).mode;
        let p = palette(mode);
        let width = f32::from(window.viewport_size().width);
        let narrow = crate::narrow::SizeClass::of_window(window).is_narrow();
        self.narrow_drawer.apply(narrow, &mut self.drawer_open);
        let phone = self.phone;
        let drawer_shade = (narrow && !phone && self.drawer_open).then(|| {
            let close = cx.listener(|this, _: &MouseDownEvent, _, cx| {
                this.close_narrow_overlay(cx);
            });
            crate::narrow::backdrop("graph-drawer-backdrop", 0.0, 0.0, close)
        });
        let stage_overlay = self.render_stage_overlay(p, cx);
        let changes = self.render_changes(narrow, p, cx);
        div()
            .size_full()
            .min_h_0()
            .flex()
            .text_color(p.text)
            .bg(p.bg_app)
            .child(
                div()
                    .id("graph-stage")
                    .test_support()
                    .relative()
                    .flex_1()
                    .min_w_0()
                    .h_full()
                    .overflow_hidden()
                    .child(self.plot.clone())
                    .when_some(stage_overlay, |this, overlay| this.child(overlay))
                    .child(self.render_rev_pill(p, cx))
                    .children(drawer_shade)
                    .child(self.render_settings_drawer(mode, p, cx))
                    .children(changes),
            )
            .when(self.inspector_open && !narrow && !phone, |this| {
                this.child(
                    div()
                        .id("resize-right-rail")
                        .test_support()
                        .w(px(5.0))
                        .h_full()
                        .flex_none()
                        .cursor_col_resize()
                        .bg(p.border)
                        .hover(|st| st.bg(p.accent))
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(|_, ev: &MouseDownEvent, _, cx| {
                                cx.emit(StartGraphSidebarResize(ev.position.x.into()));
                            }),
                        ),
                )
                .child(self.inspector(mode, cx))
            })
            .when(self.inspector_open && narrow && !phone, |this| {
                let w = crate::narrow::panel_width(self.inspector_width, width);
                let side = crate::shell_view::ResizeSide::Right;
                this.relative()
                    .child(crate::narrow::panel(side, w, p, self.inspector(mode, cx)))
            })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui_kit::{base::Root, size, test::TestWindowExt, Focusable as _, TestAppContext};
    use serde_json::json;

    /// A graph view over `n` linked nodes that has not laid them out yet.
    fn unlaid(
        cx: &mut TestAppContext,
        n: usize,
    ) -> (gpui_kit::WindowHandle<Root>, gpui_kit::Entity<GraphView>) {
        cx.update(gpui_kit::init);
        let mut graph = None;
        let window = cx.open_window(size(px(1080.), px(700.)), |window, cx| {
            let view = cx.new(|cx| {
                let api = Arc::new(ApiClient::unanswered());
                GraphView::empty(api, "demo".into(), AppThemeMode::Light, window, cx)
            });
            graph = Some(view.clone());
            Root::new(view, window, cx)
        });
        let graph = graph.unwrap();
        graph.update(cx, |v, _| {
            let node = |i: usize| json!({"id": format!("n{i}"), "title": "N", "type": "decision"});
            let edge = |i: usize| {
                json!({"id": format!("e{i}"), "type": "supports",
                    "from": format!("n{}", i % n), "to": format!("n{}", (i * 7 + 1) % n)})
            };
            v.snapshot.nodes = serde_json::from_value((0..n).map(node).collect()).unwrap();
            v.snapshot.edges = serde_json::from_value((0..n * 2).map(edge).collect()).unwrap();
            v.loaded = true;
        });
        (window, graph)
    }

    #[gpui_kit::test]
    fn a_layout_is_computed_off_the_ui_thread_and_shown_when_ready(cx: &mut TestAppContext) {
        let (_window, graph) = unlaid(cx, 40);
        let seeded = graph.update(cx, |v, cx| {
            v.sync_with_layout(true, cx);
            let plot = v.plot.read(cx);
            assert_eq!(plot.layout.len(), 40, "the nodes are there at once");
            assert!(plot.is_settling(), "the positions are still being computed");
            plot.layout.pos.clone()
        });
        cx.run_until_parked();
        graph.update(cx, |v, cx| {
            let plot = v.plot.read(cx);
            assert!(!plot.is_settling());
            assert_ne!(plot.layout.pos, seeded, "the finished layout is shown");
        });
    }

    /// `cargo test --release -p cboard-desktop-gpui --lib layout_block_timing -- --ignored --nocapture`.
    #[gpui_kit::test]
    #[ignore = "timing report, run with --release --ignored --nocapture"]
    fn layout_block_timing(cx: &mut TestAppContext) {
        let (_window, graph) = unlaid(cx, 1500);
        let mut timed = |full: bool| {
            let t = std::time::Instant::now();
            graph.update(cx, |v, cx| v.sync_with_layout(full, cx));
            let blocked = t.elapsed().as_secs_f64() * 1e3;
            cx.run_until_parked();
            let ready = t.elapsed().as_secs_f64() * 1e3;
            graph.update(cx, |v, _| {
                let mut one = v.snapshot.nodes[0].clone();
                one.id = "added".into();
                v.snapshot.nodes.push(one);
                let mut link = v.snapshot.edges[0].clone();
                (link.id, link.from, link.to) = ("added-e".into(), "added".into(), "n3".into());
                v.snapshot.edges.push(link);
            });
            (blocked, ready)
        };
        let open = timed(true);
        let add = timed(false);
        println!(
            "RESULT layout open_blocked_ms={:.1} open_ready_ms={:.1} add_blocked_ms={:.1} add_ready_ms={:.1}",
            open.0, open.1, add.0, add.1
        );
    }

    #[gpui_kit::test]
    fn inspector_edge_and_search(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        let mut graph = None;
        let window = cx.open_window(size(px(1080.), px(700.)), |window, cx| {
            let view = cx.new(|cx| {
                let api = Arc::new(ApiClient::unanswered());
                GraphView::empty(api, "demo".into(), AppThemeMode::Light, window, cx)
            });
            view.update(cx, |v, cx| {
                let val = json!({
                    "node":{"id":"a","title":"Plan","type":"decision","body":"# Plan"},
                    "edges":[{"id":"e","type":"implements","from":"b","to":"a"}]
                });
                let task = json!({"id":"b","title":"Build","type":"task","status":"doing"});
                v.snapshot.nodes = serde_json::from_value(json!([val["node"], task])).unwrap();
                v.snapshot.edges = serde_json::from_value(val["edges"].clone()).unwrap();
                v.loaded = true;
                v.detail = GraphNodeDetail::parse(&val);
                v.selected = Some("a".into());
                v.sync(cx);
            });
            graph = Some(view.clone());
            Root::new(view, window, cx)
        });
        let graph = graph.unwrap();
        cx.update_window(window.into(), |_, window, cx| {
            window.render_frame(cx);
            window.click("graph-edge-0", cx);
            graph.update(cx, |v, cx| {
                assert_eq!(v.selected.as_deref(), Some("b"));
                v.filters.search = "build".into();
                v.filters.status_bucket = StatusBucket::OpenActive;
                v.refilter(false, cx);
                assert_eq!(v.plot.read(cx).layout.ids, ["b"]);
                v.filters.kinds[KindGroup::Task.index()] = false;
                v.refilter(false, cx);
                assert!(v.plot.read(cx).layout.is_empty());
                v.detail = GraphNodeDetail::parse(
                    &json!({"node":{"id":"a","type":"decision","title":"Linked"}}),
                );
                v.selected = Some("a".into());
                v.sync(cx);
                assert!(v.overlay);
                assert_eq!(v.plot.read(cx).layout.ids, ["a"]);
                v.inspect(None, cx);
                assert!(v.plot.read(cx).layout.is_empty());
            });
            window.render_frame(cx);
            assert!(window.find("graph-inspector-empty").bounds().size.width > px(0.));
        })
        .unwrap();
    }

    #[gpui_kit::test]
    fn settings_drawer_controls_and_zoom_pill(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        let mut graph = None;
        let window = cx.open_window(size(px(1280.), px(820.)), |window, cx| {
            let view = cx.new(|cx| {
                let api = Arc::new(ApiClient::unanswered());
                GraphView::empty(api, "demo".into(), AppThemeMode::Light, window, cx)
            });
            view.update(cx, |v, cx| {
                v.snapshot.revision = 42;
                v.snapshot.nodes = serde_json::from_value(json!([
                    {"id":"n1","title":"Decide layout","type":"decision","status":"decided","lifecycle":"active"},
                    {"id":"n2","title":"Build drawer","type":"task","status":"doing","lifecycle":"active"},
                    {"id":"n3","title":"Old decision","type":"decision","status":"superseded","lifecycle":"superseded"},
                    {"id":"n4","title":"Dropped bug","type":"open_issue","status":"wontfix","lifecycle":"withdrawn"}
                ]))
                .unwrap();
                v.snapshot.edges = serde_json::from_value(json!([
                    {"id":"e1","from":"n2","to":"n1","type":"implements","lifecycle":"active"}
                ]))
                .unwrap();
                v.loaded = true;
                v.sync(cx);
                v.fit(cx);
            });
            graph = Some(view.clone());
            Root::new(view, window, cx)
        });
        let graph = graph.unwrap();
        cx.update_window(window.into(), |_, window, cx| {
            window.render_frame(cx);
            // A 1280 px window leaves room, so the drawer starts open; close it for the rest.
            assert!(window.try_find("graph-drawer").is_some());
            graph.update(cx, |v, cx| {
                v.drawer_open = false;
                cx.notify();
            });
            window.render_frame(cx);
            assert!(window.try_find("graph-banner").is_none());
            assert!(window.find("graph-rev-chip").bounds().size.width > px(0.));
            assert!(window.find("graph-inspector-empty").bounds().size.width > px(0.));
            assert!(window.find("graph-drawer-open").bounds().size.width > px(0.));
            assert!(window.try_find("graph-drawer").is_none());

            graph.update(cx, |v, cx| {
                assert!(!v.drawer_open);
                assert!(!v.drawer_collapsed);
                assert_eq!(v.kind_counts[KindGroup::Decision.index()], 1);
                assert_eq!(v.kind_counts[KindGroup::Task.index()], 1);
                assert_eq!(v.plot.read(cx).layout.len(), 2);
            });

            // Open drawer from closed default state
            window.click("graph-drawer-open", cx);
            assert!(graph.read(cx).drawer_open);
            assert!(window.find("graph-drawer").bounds().size.width > px(0.));

            // Collapse & expand drawer
            window.click("graph-drawer-collapse", cx);
            assert!(graph.read(cx).drawer_collapsed);
            window.click("graph-drawer-collapse", cx);
            assert!(!graph.read(cx).drawer_collapsed);

            // Close & reopen drawer
            window.click("graph-drawer-close", cx);
            assert!(!graph.read(cx).drawer_open);
            assert!(window.find("graph-drawer-open").bounds().size.width > px(0.));
            window.click("graph-drawer-open", cx);
            assert!(graph.read(cx).drawer_open);

            // Toggle collapsible sections (collapse Filters & Groups so Display & Re-run layout are in view)
            window.click("graph-sec-filters", cx);
            assert!(!graph.read(cx).sec_filters_open);
            window.click("graph-sec-filters", cx);
            assert!(graph.read(cx).sec_filters_open);
            window.click("graph-sec-groups", cx);
            assert!(!graph.read(cx).sec_groups_open);
            window.click("graph-sec-groups", cx);
            assert!(graph.read(cx).sec_groups_open);
            window.click("graph-sec-display", cx);
            assert!(!graph.read(cx).sec_display_open);
            window.click("graph-sec-display", cx);
            assert!(graph.read(cx).sec_display_open);

            // Kind pill hides task nodes while keeping live kind_counts; Groups row restores it
            window.click(("graph-kind", KindGroup::Task.index()), cx);
            graph.update(cx, |v, cx| {
                assert!(!v.filters.kinds[KindGroup::Task.index()]);
                assert_eq!(v.kind_counts[KindGroup::Task.index()], 1);
                assert_eq!(v.plot.read(cx).layout.ids, ["n1"]);
            });
            window.click(("graph-group", KindGroup::Task.index()), cx);
            graph.update(cx, |v, cx| {
                assert!(v.filters.kinds[KindGroup::Task.index()]);
                assert_eq!(v.plot.read(cx).layout.len(), 2);
            });

            // Switches: Hide superseded, Hide archived, Arrows
            window.click("graph-flag-hide-superseded", cx);
            assert!(!graph.read(cx).filters.hide_superseded);
            assert_eq!(graph.read(cx).plot.read(cx).layout.len(), 3);
            window.click("graph-flag-hide-archived", cx);
            assert!(!graph.read(cx).filters.hide_archived);
            assert_eq!(graph.read(cx).plot.read(cx).layout.len(), 4);
            window.click("graph-sec-filters", cx);
            window.click("graph-sec-groups", cx);
            window.click("graph-flag-show-arrows", cx);
            assert!(graph.read(cx).filters.show_arrows);
            assert!(graph.read(cx).plot.read(cx).arrows);

            // Sliders: Label threshold & Node size
            graph.update(cx, |v, cx| {
                v.label_slider
                    .update(cx, |s, cx| s.set_value(25.0, window, cx));
                v.set_label_threshold(0.25, cx);
                v.size_slider
                    .update(cx, |s, cx| s.set_value(150.0, window, cx));
                v.set_node_size_scale(1.5, cx);
                assert!((v.plot.read(cx).label_threshold - 0.25).abs() < 1e-6);
                assert!((v.plot.read(cx).node_size_scale - 1.5).abs() < 1e-6);
            });

            // Re-run layout button reheats alpha
            window.click("graph-relayout", cx);
            assert!(graph.read(cx).plot.read(cx).layout.alpha >= 0.9);

            // Floating zoom pill controls
            let start_zoom = graph.read(cx).plot.read(cx).zoom_percent();
            window.click("graph-zoom-in", cx);
            assert!(graph.read(cx).plot.read(cx).zoom_percent() > start_zoom);
            window.click("graph-zoom-out", cx);
            assert_eq!(graph.read(cx).plot.read(cx).zoom_percent(), start_zoom);
            window.click("graph-zoom-out", cx);
            assert!(graph.read(cx).plot.read(cx).zoom_percent() < start_zoom);
            window.click("graph-zoom-reset", cx);
            assert_eq!(graph.read(cx).plot.read(cx).zoom_percent(), 100);
            window.click("graph-fit", cx);
            assert_eq!(graph.read(cx).plot.read(cx).zoom_percent(), start_zoom);

            // Inspector right-rail toggle & width sync
            assert!(window.try_find("graph-inspector").is_some());
            assert!(window.try_find("resize-right-rail").is_some());
            graph.update(cx, |v, cx| v.set_inspector_sidebar(false, 260.0, cx));
            window.render_frame(cx);
            assert!(window.try_find("graph-inspector").is_none());
            assert!(window.try_find("resize-right-rail").is_none());
            graph.update(cx, |v, cx| v.set_inspector_sidebar(true, 300.0, cx));
            window.render_frame(cx);
            assert!(window.try_find("graph-inspector").is_some());
            assert!(window.try_find("resize-right-rail").is_some());
        })
        .unwrap();
    }

    #[gpui_kit::test]
    fn slash_shortcut_opens_drawer_and_focuses_search_when_closed(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        let mut graph = None;
        let window = cx.open_window(size(px(900.), px(700.)), |window, cx| {
            let view = cx.new(|cx| {
                let api = Arc::new(ApiClient::unanswered());
                GraphView::empty(api, "demo".into(), AppThemeMode::Light, window, cx)
            });
            graph = Some(view.clone());
            Root::new(view, window, cx)
        });
        let graph = graph.unwrap();
        cx.update_window(window.into(), |_, window, cx| {
            window.render_frame(cx);
            assert!(!graph.read(cx).drawer_open);
            graph.update(cx, |v, cx| {
                v.drawer_collapsed = true;
                v.sec_filters_open = false;
                v.focus_search(window, cx);
            });
            window.render_frame(cx);
            let g = graph.read(cx);
            assert!(g.drawer_open, "slash must open closed drawer");
            assert!(!g.drawer_collapsed, "slash must uncollapse drawer");
            assert!(g.sec_filters_open, "slash must expand filters section");
            assert!(
                g.input.focus_handle(cx).is_focused(window),
                "slash must focus search input"
            );
        })
        .unwrap();
    }

    #[gpui_kit::test]
    fn press_enter_on_empty_search_does_not_jump_and_nonempty_picks_title_match(
        cx: &mut TestAppContext,
    ) {
        cx.update(gpui_kit::init);
        let mut graph = None;
        let window = cx.open_window(size(px(1280.), px(820.)), |window, cx| {
            let view = cx.new(|cx| {
                let api = Arc::new(ApiClient::unanswered());
                GraphView::empty(api, "demo".into(), AppThemeMode::Light, window, cx)
            });
            view.update(cx, |v, cx| {
                v.snapshot.nodes = serde_json::from_value(json!([
                    {"id":"z","title":"Zebra","type":"decision"},
                    {"id":"a","title":"Alpha","type":"task","body":"mentions zebra"}
                ]))
                .unwrap();
                v.loaded = true;
                v.drawer_open = true;
                v.drawer_collapsed = false;
                v.sec_filters_open = true;
                v.sync(cx);
            });
            graph = Some(view.clone());
            Root::new(view, window, cx)
        });
        let graph = graph.unwrap();
        cx.update_window(window.into(), |_, window, cx| {
            window.render_frame(cx);
            window.click("graph-search", cx);
            window.render_frame(cx);
            window.press("enter", cx);
        })
        .unwrap();
        cx.update_window(window.into(), |_, window, cx| {
            assert!(
                graph.read(cx).selected.is_none(),
                "PressEnter with empty search must not jump to an arbitrary first node"
            );
            window.input("Alpha", cx);
            window.render_frame(cx);
        })
        .unwrap();
        cx.update_window(window.into(), |_, window, cx| {
            window.press("enter", cx);
        })
        .unwrap();
        cx.update_window(window.into(), |_, _, cx| {
            assert_eq!(graph.read(cx).selected.as_deref(), Some("a"));
        })
        .unwrap();
    }

    #[gpui_kit::test]
    fn inspector_neighbor_header_matches_rendered_rows_with_duplicate_edges(
        cx: &mut TestAppContext,
    ) {
        cx.update(gpui_kit::init);
        let mut graph = None;
        let window = cx.open_window(size(px(1280.), px(820.)), |window, cx| {
            let view = cx.new(|cx| {
                let api = Arc::new(ApiClient::unanswered());
                GraphView::empty(api, "demo".into(), AppThemeMode::Light, window, cx)
            });
            view.update(cx, |v, cx| {
                let val = json!({
                    "node":{"id":"a","title":"Plan","type":"decision"},
                    "edges":[
                        {"id":"e1","type":"implements","from":"b","to":"a"},
                        {"id":"e2","type":"implements","from":"b","to":"a"}
                    ]
                });
                let task = json!({"id":"b","title":"Build","type":"task"});
                v.snapshot.nodes = serde_json::from_value(json!([val["node"], task])).unwrap();
                v.snapshot.edges = serde_json::from_value(val["edges"].clone()).unwrap();
                v.loaded = true;
                v.detail = GraphNodeDetail::parse(&val);
                v.selected = Some("a".into());
                v.sync(cx);
            });
            graph = Some(view.clone());
            Root::new(view, window, cx)
        });
        let _ = graph.unwrap();
        cx.update_window(window.into(), |_, window, cx| {
            window.render_frame(cx);
            assert!(window.try_find("graph-edge-0").is_some());
            assert!(
                window.try_find("graph-edge-1").is_none(),
                "duplicate (neighbor, edge_type, dir) edges must not render duplicate rows past NEIGHBORS (1)"
            );
        })
        .unwrap();
    }

    #[gpui_kit::test]
    fn short_and_narrow_stage_overlays_do_not_overlap(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        let window = cx.open_window(size(px(640.), px(260.)), |window, cx| {
            let view = cx.new(|cx| {
                let api = Arc::new(ApiClient::unanswered());
                let mut g = GraphView::empty(api, "demo".into(), AppThemeMode::Light, window, cx);
                g.drawer_open = true;
                g.inspector_open = true;
                g.inspector_width = 240.0;
                g
            });
            Root::new(view, window, cx)
        });
        cx.update_window(window.into(), |_, window, cx| {
            window.render_frame(cx);
            let zoom_left = window.find("graph-zoom-out").bounds().left() - px(4.0);
            let zoom_top = window.find("graph-zoom-out").bounds().top() - px(4.0);
            let rev_right = window.find("graph-rev-chip").bounds().right();
            assert!(
                rev_right <= zoom_left
                    || window.find("graph-rev-chip").bounds().bottom() <= zoom_top,
                "rev chip ({rev_right:?}) overlaps zoom controls ({zoom_left:?}) on narrow stage"
            );
            if let Some(drawer) = window.try_find("graph-drawer") {
                assert!(
                    drawer.bounds().bottom() <= zoom_top,
                    "graph-drawer bottom ({:?}) overlaps zoom controls top ({:?}) on short stage",
                    drawer.bounds().bottom(),
                    zoom_top
                );
            }
        })
        .unwrap();
    }

    #[gpui_kit::test]
    fn board_element_provenance_navigates_and_missing_node_shows_not_found(
        cx: &mut TestAppContext,
    ) {
        cx.update(gpui_kit::init);
        let mut graph = None;
        let navigated = std::rc::Rc::new(std::cell::RefCell::new(None));
        let nav_copy = std::rc::Rc::clone(&navigated);
        let window = cx.open_window(size(px(1080.), px(700.)), |window, cx| {
            let view = cx.new(|cx| {
                let api = Arc::new(ApiClient::unanswered());
                GraphView::empty(api, "demo".into(), AppThemeMode::Light, window, cx)
            });
            cx.subscribe(&view, move |_, _, ev: &OpenBoardElement, _| {
                *nav_copy.borrow_mut() = Some((ev.board_id.clone(), ev.element_id.clone()));
            })
            .detach();
            view.update(cx, |v, cx| {
                let val = json!({
                    "node":{
                        "id":"a",
                        "title":"Linked",
                        "type":"decision",
                        "provenance":[{"kind":"board_element","boardId":"board-1","elementId":"elem-9"}]
                    },
                    "edges":[]
                });
                v.snapshot.nodes = serde_json::from_value(json!([val["node"]])).unwrap();
                v.loaded = true;
                v.detail = GraphNodeDetail::parse(&val);
                v.selected = Some("a".into());
                v.sync(cx);
            });
            graph = Some(view.clone());
            Root::new(view, window, cx)
        });
        let graph = graph.unwrap();
        cx.update_window(window.into(), |_, window, cx| {
            window.render_frame(cx);
            window.click(("graph-prov-board", 0usize), cx);
        })
        .unwrap();
        assert_eq!(
            *navigated.borrow(),
            Some(("board-1".into(), "elem-9".into()))
        );

        cx.update_window(window.into(), |_, window, cx| {
            graph.update(cx, |v, cx| {
                v.selected = Some("missing-id".into());
                v.detail = None;
                v.detail_error = Some("404 Not Found".into());
                cx.notify();
            });
            window.render_frame(cx);
            assert!(
                window.try_find("graph-node-not-found").is_some(),
                "missing target node must show explicit Node not found state"
            );
        })
        .unwrap();
    }

    #[gpui_kit::test]
    fn display_settings_apply_to_the_view_and_report_only_finished_changes(
        cx: &mut TestAppContext,
    ) {
        cx.update(gpui_kit::init);
        let mut graph = None;
        let window = cx.open_window(size(px(1280.), px(820.)), |window, cx| {
            let view = cx.new(|cx| {
                let api = Arc::new(ApiClient::unanswered());
                GraphView::empty(api, "demo".into(), AppThemeMode::Light, window, cx)
            });
            graph = Some(view.clone());
            Root::new(view, window, cx)
        });
        let graph = graph.unwrap();
        let seen = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
        cx.update(|cx| {
            let seen = seen.clone();
            cx.subscribe(&graph, move |_, ev: &GraphDisplayChanged, _| {
                seen.borrow_mut().push(ev.0)
            })
            .detach();
        });
        let saved = GraphDisplay {
            show_arrows: true,
            label_threshold: 0.25,
            node_size_scale: 1.5,
        };
        cx.update_window(window.into(), |_, window, cx| {
            graph.update(cx, |v, cx| {
                v.set_display(saved, window, cx);
                assert_eq!(v.display_for_test(cx), (saved, saved));
                assert_eq!(v.label_slider.read(cx).value().start(), 25.0);
                assert_eq!(v.size_slider.read(cx).value().start(), 150.0);
            });
        })
        .unwrap();
        assert!(
            seen.borrow().is_empty(),
            "applying saved settings is not a change"
        );

        let (label, size_slider) =
            graph.read_with(cx, |v, _| (v.label_slider.clone(), v.size_slider.clone()));
        label.update(cx, |_, cx| cx.emit(SliderEvent::Change(40.0.into())));
        cx.run_until_parked();
        assert!(seen.borrow().is_empty(), "a drag tick is not saved");
        label.update(cx, |_, cx| cx.emit(SliderEvent::Release(40.0.into())));
        size_slider.update(cx, |_, cx| cx.emit(SliderEvent::Change(80.0.into())));
        size_slider.update(cx, |_, cx| cx.emit(SliderEvent::Release(80.0.into())));
        cx.run_until_parked();
        assert_eq!(
            *seen.borrow(),
            [
                GraphDisplay {
                    label_threshold: 0.4,
                    ..saved
                },
                GraphDisplay {
                    label_threshold: 0.4,
                    node_size_scale: 0.8,
                    ..saved
                },
            ]
        );
    }
}
