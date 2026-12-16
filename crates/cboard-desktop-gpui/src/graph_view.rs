mod plot;
use self::plot::{Pick, Plot};
use crate::{
    api::{AbortOnDrop, ApiClient},
    graph_api::Snapshot,
    markdown::markdown,
    theme::{palette, AppThemeMode},
};
use cboard_graph_layout::*;
use gpui_kit::TestSupportExt as _;
use gpui_kit::{
    component::input::{Input, InputEvent, InputState},
    div, px, AnyElement, AppContext as _, Context, Entity, InteractiveElement as _, IntoElement,
    ParentElement as _, Render, StatefulInteractiveElement as _, Styled as _, Window,
};
use std::{sync::Arc, time::Duration};

pub(crate) struct GraphView {
    api: Arc<ApiClient>,
    project: String,
    snapshot: Snapshot,
    plot: Entity<Plot>,
    input: Entity<InputState>,
    filters: GraphFilters,
    kind: Option<String>,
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
        let input = cx.new(|cx| InputState::new(window, cx).placeholder("Find a node..."));
        cx.subscribe(&input, |this, input, event: &InputEvent, cx| match event {
            InputEvent::Change => {
                this.filters.search = input.read(cx).value().to_string();
                this.refilter(cx);
            }
            InputEvent::PressEnter { .. } => {
                let first = this.plot.read(cx).layout.ids.first().cloned();
                if let Some(id) = first {
                    this.jump(id, cx);
                }
            }
            _ => {}
        })
        .detach();
        let plot = cx.new(|_| Plot::new(mode));
        cx.subscribe(&plot, |this, _, pick: &Pick, cx| {
            this.inspect(pick.0.clone(), cx)
        })
        .detach();
        Self {
            api,
            project,
            snapshot: Snapshot::default(),
            plot,
            input,
            filters: GraphFilters::default(),
            kind: None,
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
        }
    }
    pub fn fit(&mut self, cx: &mut Context<Self>) {
        self.plot.update(cx, |p, cx| {
            p.fit();
            cx.notify()
        });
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
        if self.loading {
            self.pending = true;
            return;
        }
        let api = self.api.clone();
        let project = self.project.clone();
        let code = self.filters.include_code;
        let rev = self.loaded.then_some(self.snapshot.revision);
        let Some(job) = self
            .api
            .spawn_future(async move { api.graph_snapshot(&project, code, rev).await })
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
                if code == v.filters.include_code {
                    v.error = None;
                    match result {
                        Ok(Some(data)) => {
                            let initial = !v.loaded;
                            v.snapshot = data;
                            v.loaded = true;
                            v.sync(cx);
                            if let Some(id) = v.selected.clone() {
                                if initial {
                                    v.jump(id, cx);
                                } else {
                                    v.request_detail(id, cx);
                                }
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
                if std::mem::take(&mut v.pending) {
                    v.refresh(cx);
                }
                cx.notify();
            });
        })
        .detach();
    }
    fn sync(&mut self, cx: &mut Context<Self>) {
        let (mut nodes, mut edges, _, _) =
            filter_graph(&self.snapshot.nodes, &self.snapshot.edges, &self.filters);
        if let Some(kind) = &self.kind {
            nodes.retain(|n| n.node_type == *kind);
        }
        self.plot.update(cx, |p, cx| {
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
            p.sync(nodes, &edges, self.selected.as_deref());
            cx.notify()
        });
    }
    fn refilter(&mut self, cx: &mut Context<Self>) {
        self.inspect(None, cx);
        self.sync(cx);
        self.fit(cx);
        cx.notify();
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
        let Some(id) = id else { return };
        self.request_detail(id, cx);
    }
    fn request_detail(&mut self, id: String, cx: &mut Context<Self>) {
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
    fn inspector(&self, mode: AppThemeMode, cx: &mut Context<Self>) -> AnyElement {
        let p = palette(mode);
        let rail = div()
            .id("graph-inspector")
            .w(px(320.))
            .h_full()
            .flex_shrink_0()
            .bg(p.surface)
            .border_l_1()
            .border_color(p.border)
            .overflow_y_scroll()
            .p_4()
            .text_sm()
            .text_color(p.text);
        let Some(d) = &self.detail else {
            return rail
                .child(self.detail_error.clone().unwrap_or_else(|| {
                    if self.selected.is_some() {
                        "Loading node...".into()
                    } else {
                        "Select a node to inspect its details and connections.".into()
                    }
                }))
                .into_any_element();
        };
        let mut content = div()
            .flex()
            .flex_col()
            .gap_3()
            .child(
                div()
                    .text_xs()
                    .text_color(p.text_2)
                    .child(format!("{} / {}", d.layer, d.node_type)),
            )
            .child(div().text_lg().child(d.title.clone()))
            .child(
                div()
                    .px_2()
                    .rounded_md()
                    .bg(p.accent_soft)
                    .text_color(p.accent_text)
                    .child(d.status.clone().unwrap_or_else(|| d.lifecycle.clone())),
            )
            .child(markdown(&d.body, cx))
            .child(div().text_xs().text_color(p.text_2).child(format!(
                "Created {}  /  revision {}",
                d.created_at, d.revision
            )));
        for (i, item) in d.provenance.iter().enumerate() {
            match item {
                ProvenanceItem::Repo { commit, path, .. } => {
                    content = content.child(format!("{path} @ {commit}"))
                }
                ProvenanceItem::Url { url } if is_safe_http_url(url) => {
                    let url = url.clone();
                    content = content.child(
                        div()
                            .id(("source", i))
                            .cursor_pointer()
                            .text_color(p.accent_text)
                            .child(url_label(&url))
                            .on_click(move |_, _, cx| cx.open_url(&url)),
                    );
                }
                _ => {}
            }
        }
        if d.truncated_edges {
            content = content.child("Some connections were omitted by the graph limit.");
        }
        let titles: std::collections::HashMap<_, _> = self
            .snapshot
            .nodes
            .iter()
            .map(|n| (n.id.as_str(), n.display_title()))
            .collect();
        const PAGE: usize = 40;
        for outgoing in [true, false] {
            let direction = usize::from(outgoing);
            let total = d
                .edges
                .iter()
                .filter(|e| (e.from == d.id) == outgoing)
                .count();
            let page = self.pages[direction].min(total.saturating_sub(1) / PAGE);
            let mut links = vec![];
            for (i, e) in d
                .edges
                .iter()
                .enumerate()
                .filter(|(_, e)| (e.from == d.id) == outgoing)
                .skip(page * PAGE)
                .take(PAGE)
            {
                let id = if outgoing { &e.to } else { &e.from }.clone();
                let title = titles.get(id.as_str()).copied().unwrap_or(&id);
                links.push(
                    div()
                        .id(format!("graph-edge-{i}"))
                        .test_support()
                        .cursor_pointer()
                        .rounded_md()
                        .p_2()
                        .bg(p.surface_2)
                        .hover(move |s| s.bg(p.accent_soft))
                        .child(
                            div()
                                .text_xs()
                                .text_color(p.text_2)
                                .child(e.edge_type.clone()),
                        )
                        .child(title.to_owned())
                        .on_click(cx.listener(move |this, _, _, cx| this.jump(id.clone(), cx))),
                );
            }
            if !links.is_empty() {
                content = content
                    .child(if outgoing { "Outgoing" } else { "Incoming" })
                    .children(links);
                if total > PAGE {
                    content = content.child(
                        div()
                            .id(("edge-page", direction))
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
        rail.child(content).into_any_element()
    }
}

impl Render for GraphView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let plot = self.plot.read(cx);
        let mode = plot.mode;
        let p = palette(mode);
        let count = plot.layout.len();
        let button = |id: &'static str, title: String| {
            div()
                .id(id)
                .cursor_pointer()
                .bg(p.surface_2)
                .rounded_md()
                .px_3()
                .py_1()
                .hover(move |s| s.bg(p.accent_soft))
                .child(title)
        };
        let status = if let Some(err) = &self.error {
            err.clone()
        } else if self.loading && !self.loaded {
            "Loading graph...".into()
        } else {
            format!(
                "{count} nodes / {} edges{}",
                plot.layout.edges.len(),
                if self.snapshot.truncated {
                    " (limited)"
                } else {
                    ""
                }
            )
        };
        div()
            .size_full()
            .min_h_0()
            .flex()
            .flex_col()
            .text_color(p.text)
            .bg(p.surface)
            .child(
                div()
                    .flex()
                    .items_center()
                    .flex_wrap()
                    .gap_2()
                    .p_2()
                    .text_sm()
                    .border_b_1()
                    .border_color(p.border)
                    .child(div().w(px(210.)).child(Input::new(&self.input)))
                    .child(
                        button(
                            "graph-kind",
                            self.kind.clone().unwrap_or_else(|| "All kinds".into()),
                        )
                        .on_click(cx.listener(|this, _, _, cx| {
                            let kinds: std::collections::BTreeSet<_> =
                                this.snapshot.nodes.iter().map(|n| &n.node_type).collect();
                            this.kind = kinds
                                .into_iter()
                                .find(|k| Some(*k) > this.kind.as_ref())
                                .cloned();
                            this.refilter(cx);
                        })),
                    )
                    .child(
                        button(
                            "graph-status",
                            format!("Status: {}", self.filters.status_bucket.as_str()),
                        )
                        .on_click(cx.listener(|this, _, _, cx| {
                            use StatusBucket::*;
                            this.filters.status_bucket = match this.filters.status_bucket {
                                All => OpenActive,
                                OpenActive => DecidedDone,
                                DecidedDone => BlockedRisk,
                                BlockedRisk => All,
                            };
                            this.refilter(cx);
                        })),
                    )
                    .child(
                        button(
                            "graph-code",
                            if self.filters.include_code {
                                "Code nodes"
                            } else {
                                "Knowledge"
                            }
                            .into(),
                        )
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.filters.include_code = !this.filters.include_code;
                            this.kind = None;
                            this.snapshot = Snapshot::default();
                            this.loaded = false;
                            this.snapshot_job = None;
                            this.loading = false;
                            this.pending = false;
                            this.generation += 1;
                            this.refilter(cx);
                            this.refresh(cx);
                        })),
                    )
                    .child(
                        button("graph-fit", "Fit".into())
                            .on_click(cx.listener(|this, _, _, cx| this.fit(cx))),
                    )
                    .child(div().text_xs().text_color(p.text_2).child(status)),
            )
            .child(
                div()
                    .flex()
                    .flex_1()
                    .min_h_0()
                    .child(div().flex_1().min_w_0().h_full().child(self.plot.clone()))
                    .child(self.inspector(mode, cx)),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui_kit::{base::Root, size, test::TestWindowExt, TestAppContext};
    use serde_json::json;
    #[gpui_kit::test]
    fn inspector_edge_and_search(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        let mut graph = None;
        let window = cx.open_window(size(px(1080.), px(700.)), |window, cx| {
            let view = cx.new(|cx| {
                let api = Arc::new(ApiClient::new("http://127.0.0.1:1").unwrap());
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
                v.refilter(cx);
                assert_eq!(v.plot.read(cx).layout.ids, ["b"]);
                v.kind = Some("decision".into());
                v.refilter(cx);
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
        })
        .unwrap();
    }
}
