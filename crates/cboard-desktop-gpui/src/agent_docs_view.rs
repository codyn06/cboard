//! "From agents": the document pages agents write into the graph, to read. Nothing here writes.

use crate::{
    api::{percent_encode_component, AbortOnDrop, ApiClient, ReadError},
    docs_view::StartDocsSidebarResize,
    markdown::markdown_linked,
    repo_md::{self, LinkTarget, Section},
    shell_view::Destination,
    theme::{palette, AppThemeMode, Palette},
};
use gpui_kit::{
    component::theme::Theme, div, prelude::FluentBuilder as _, px, AnyElement, Context,
    EventEmitter, FocusHandle, FontWeight, InteractiveElement as _, IntoElement, KeyDownEvent,
    MouseButton, MouseDownEvent, ParentElement as _, Render, ScrollHandle, SharedString,
    StatefulInteractiveElement as _, Styled as _, Task, TestSupportExt as _, Window,
};
use serde_json::Value;
use std::{sync::Arc, time::Duration};

/// A place of another tab that a page links to.
pub struct OpenPlace(pub Destination);

const CITE_LINK: &str = "#cboard-cite-";
const PAGE_GONE: &str = "That page is no longer here.";
const FIRST_PAGE: &str = "That page is no longer here. This is its document's first page.";
const EMPTY: &str = "Agents write these pages from the project graph: ask a connected agent to \
                     write the project documents, and they appear here.";

#[derive(Debug, Clone, Default)]
struct Citation {
    number: u64,
    id: String,
    title: String,
    available: bool,
}

struct PageRow {
    id: String,
    title: String,
    stale: bool,
    sub: bool,
}

struct DocumentRows {
    slug: String,
    title: String,
    stale: bool,
    pages: Vec<PageRow>,
}

struct Tree {
    revision: i64,
    truncated: bool,
    documents: Vec<DocumentRows>,
}

struct PageData {
    title: String,
    written: String,
    stale: bool,
    /// The cited nodes that changed: id, title, and whether it can still be opened.
    changed: Vec<(String, String, bool)>,
    citations: Vec<Citation>,
    sections: Vec<Section>,
    prev: Option<(String, String)>,
    next: Option<(String, String)>,
}

/// A page of a document: the document's slug and the page's id.
type Place = (String, String);

struct Loaded {
    tree: Tree,
    selected: Option<Place>,
    page: Option<PageData>,
    /// The page that was open is not there any more.
    gone: bool,
}

fn text(v: &Value) -> String {
    v.as_str().unwrap_or("").to_owned()
}

fn list(v: &Value) -> &[Value] {
    v.as_array().map_or(&[], Vec::as_slice)
}

fn parse_tree(v: &Value) -> Tree {
    let documents = list(&v["documents"])
        .iter()
        .map(|d| {
            let mut pages = Vec::new();
            for p in list(&d["pages"]) {
                let row = |p: &Value, sub| PageRow {
                    id: text(&p["id"]),
                    title: text(&p["title"]),
                    stale: p["stale"] == true,
                    sub,
                };
                pages.push(row(p, false));
                pages.extend(list(&p["children"]).iter().map(|c| row(c, true)));
            }
            DocumentRows {
                slug: text(&d["slug"]),
                title: text(&d["title"]),
                stale: d["stale"] == true,
                pages,
            }
        })
        .filter(|d| !d.pages.is_empty())
        .collect();
    Tree {
        revision: v["revision"].as_i64().unwrap_or(0),
        truncated: v["truncated"] == true,
        documents,
    }
}

/// `2026-12-28T19:00:00.000Z` as `2026-12-28 19:00 UTC`.
fn written(at: &str) -> String {
    match (at.get(..10), at.get(11..16)) {
        (Some(day), Some(time)) => format!("Last written {day} {time} UTC"),
        _ => "Last written: unknown".to_owned(),
    }
}

fn parse_page(v: &Value) -> PageData {
    let citations: Vec<Citation> = list(&v["citations"])
        .iter()
        .map(|c| Citation {
            number: c["number"].as_u64().unwrap_or(0),
            id: text(&c["nodeId"]),
            title: text(&c["title"]),
            available: c["available"] == true,
        })
        .collect();
    let changed = list(&v["stale"])
        .iter()
        .map(|s| {
            let id = text(&s["id"]);
            let open = citations.iter().any(|c| c.id == id && c.available);
            (id, text(&s["title"]), open)
        })
        .collect();
    let neighbour = |p: &Value| (!p["id"].is_null()).then(|| (text(&p["id"]), text(&p["title"])));
    PageData {
        title: text(&v["page"]["title"]),
        written: written(v["page"]["lastWritten"].as_str().unwrap_or("")),
        stale: v["page"]["stale"] == true,
        changed,
        sections: repo_md::sections(&linked_body(
            v["page"]["body"].as_str().unwrap_or(""),
            &citations,
        )),
        citations,
        prev: neighbour(&v["prev"]),
        next: neighbour(&v["next"]),
    }
}

/// The page text as Markdown, with its citations as links. Raw HTML is shown as the text it is;
/// code is left as written.
fn linked_body(body: &str, citations: &[Citation]) -> String {
    let mut out = String::with_capacity(body.len());
    let mut prose = String::new();
    let mut fence: Option<(char, usize)> = None;
    for line in body.split_inclusive('\n') {
        let t = line.trim_start_matches(' ');
        let mark = t.chars().next().filter(|c| matches!(c, '`' | '~'));
        let n = mark.map_or(0, |m| t.chars().take_while(|c| *c == m).count());
        match (fence, mark) {
            // Backticks again on the line make it a code span, not a fence.
            (None, Some(m))
                if n >= 3 && line.len() - t.len() <= 3 && !(m == '`' && t[n..].contains('`')) =>
            {
                link_prose(&std::mem::take(&mut prose), citations, &mut out);
                fence = Some((m, n));
                out.push_str(line);
            }
            (Some((open, len)), _) => {
                if mark == Some(open) && n >= len && t.trim_end().len() == n {
                    fence = None;
                }
                out.push_str(line);
            }
            _ if line.trim().is_empty() => {
                // A code span never runs past its paragraph.
                link_prose(&std::mem::take(&mut prose), citations, &mut out);
                out.push_str(line);
            }
            _ => prose.push_str(line),
        }
    }
    link_prose(&prose, citations, &mut out);
    out
}

fn link_prose(text: &str, citations: &[Citation], out: &mut String) {
    let cite_at = |rest: &str| {
        let (start, end, token) = cboard_core::graph::documents::cite_matches(rest)
            .into_iter()
            .next()?;
        let c = citations
            .iter()
            .find(|c| c.id.eq_ignore_ascii_case(token))?;
        (start == 0).then_some((end, c))
    };
    let mut at = 0;
    let mut slashes = 0usize;
    while let Some(c) = text[at..].chars().next() {
        let rest = &text[at..];
        let escaped = slashes % 2 == 1;
        slashes = if c == '\\' { slashes + 1 } else { 0 };
        if c == '`' && !escaped {
            let run = rest.len() - rest.trim_start_matches('`').len();
            match closing_ticks(&rest[run..], run) {
                Some(close) => {
                    let end = run + close + run;
                    let mut code = rest[..end].to_owned();
                    for c in citations {
                        code =
                            code.replace(&format!("[[cite:{}]]", c.id), &format!("[{}]", c.number));
                    }
                    out.push_str(&code);
                    at += end;
                }
                None => {
                    out.push_str(&rest[..run]);
                    at += run;
                }
            }
            continue;
        }
        if c == '[' && !escaped {
            if let Some((len, cite)) = cite_at(rest) {
                // `![` would make the link an image.
                if out.ends_with('!') {
                    out.push(' ');
                }
                if cite.available {
                    out.push_str(&format!("[\\[{}\\]]({CITE_LINK}{})", cite.number, cite.id));
                } else {
                    out.push_str(&format!("\\[{}\\]", cite.number));
                }
                at += len;
                continue;
            }
        }
        if c == '<' && !escaped {
            let next = rest[1..].chars().next();
            let tag = next.is_some_and(|n| n.is_ascii_alphabetic() || "/!?".contains(n));
            if tag && !rest.starts_with("<http://") && !rest.starts_with("<https://") {
                out.push('\\');
            }
        }
        out.push(c);
        at += c.len_utf8();
    }
}

/// Where the next run of exactly `run` backticks starts.
fn closing_ticks(text: &str, run: usize) -> Option<usize> {
    let mut at = 0;
    while let Some(found) = text[at..].find('`') {
        let start = at + found;
        let len = text[start..].len() - text[start..].trim_start_matches('`').len();
        if len == run {
            return Some(start);
        }
        at = start + len;
    }
    None
}

impl ApiClient {
    /// The documents and the page to show. `None` when nothing changed since `known`.
    async fn agent_docs(
        &self,
        project: &str,
        known: Option<i64>,
        want: Option<Place>,
    ) -> Result<Option<Loaded>, ReadError> {
        let root = format!("/v1/graph/projects/{project}");
        if let Some(revision) = known {
            let v: Value = self
                .get_response(&format!(
                    "{root}/query?fields=skeleton&since={revision}&limit=1"
                ))
                .await?;
            if v["revision"].as_i64() == Some(revision) {
                return Ok(None);
            }
        }
        let tree = parse_tree(&self.get_response(&format!("{root}/documents")).await?);
        let first_of = |d: &DocumentRows| Some((d.slug.clone(), d.pages.first()?.id.clone()));
        let found = want.as_ref().and_then(|(_, page)| {
            tree.documents.iter().find_map(|d| {
                d.pages
                    .iter()
                    .any(|p| &p.id == page)
                    .then(|| (d.slug.clone(), page.clone()))
            })
        });
        let gone = want.is_some() && found.is_none();
        let selected = found.or_else(|| {
            want.as_ref()
                .and_then(|(slug, _)| tree.documents.iter().find(|d| &d.slug == slug))
                .or_else(|| tree.documents.first())
                .and_then(first_of)
        });
        let page = match &selected {
            Some((slug, page)) => {
                let slug = percent_encode_component(slug);
                let page = percent_encode_component(page);
                let v: Value = self
                    .get_response(&format!("{root}/documents/{slug}/pages/{page}"))
                    .await?;
                Some(parse_page(&v))
            }
            None => None,
        };
        Ok(Some(Loaded {
            tree,
            selected,
            page,
            gone,
        }))
    }
}

pub struct AgentDocsView {
    api: Arc<ApiClient>,
    project: String,
    tree: Option<Tree>,
    selected: Option<Place>,
    page: Option<PageData>,
    error: Option<String>,
    notice: Option<&'static str>,
    shown: bool,
    job: Option<Task<()>>,
    scroll: ScrollHandle,
    focus: Option<FocusHandle>,
    sidebar_open: bool,
    sidebar_width: f32,
}

impl EventEmitter<OpenPlace> for AgentDocsView {}
impl EventEmitter<StartDocsSidebarResize> for AgentDocsView {}

impl AgentDocsView {
    pub fn new(api: Arc<ApiClient>, project: String, cx: &mut Context<Self>) -> Self {
        let executor = cx.background_executor().clone();
        cx.spawn(async move |this, cx| loop {
            executor.timer(Duration::from_secs(12)).await;
            let alive = this.update(cx, |v, cx| {
                if v.shown && v.job.is_none() {
                    v.load(false, cx);
                }
            });
            if alive.is_err() {
                break;
            }
        })
        .detach();
        Self {
            api,
            project,
            tree: None,
            selected: None,
            page: None,
            error: None,
            notice: None,
            shown: false,
            job: None,
            scroll: ScrollHandle::new(),
            focus: None,
            sidebar_open: true,
            sidebar_width: 280.0,
        }
    }

    pub fn set_sidebar(&mut self, open: bool, width: f32, cx: &mut Context<Self>) {
        let width = if width.is_finite() { width } else { 280.0 };
        if self.sidebar_open != open || (self.sidebar_width - width).abs() > 0.5 {
            self.sidebar_open = open;
            self.sidebar_width = width;
            cx.notify();
        }
    }

    /// Whether the tab is on screen. Entering it reads what changed meanwhile.
    pub fn set_shown(&mut self, shown: bool, cx: &mut Context<Self>) {
        if shown && !self.shown && self.job.is_none() {
            self.load(false, cx);
        }
        self.shown = shown;
    }

    pub fn open_page(&mut self, slug: String, page: String, cx: &mut Context<Self>) {
        let place = Some((slug, page));
        if self.selected == place && self.page.is_some() {
            return;
        }
        self.selected = place;
        self.page = None;
        self.error = None;
        self.notice = None;
        self.scroll.set_offset(Default::default());
        self.load(true, cx);
    }

    /// The page open in the reader.
    pub fn selected_page(&self) -> Option<&str> {
        self.selected.as_ref().map(|(_, page)| page.as_str())
    }

    fn load(&mut self, force: bool, cx: &mut Context<Self>) {
        let known = self
            .tree
            .as_ref()
            .filter(|_| !force && self.error.is_none())
            .map(|t| t.revision);
        let api = self.api.clone();
        let project = self.project.clone();
        let want = self.selected.clone();
        let Some(job) = self
            .api
            .spawn_future(async move { api.agent_docs(&project, known, want).await })
        else {
            return;
        };
        let abort = AbortOnDrop(job.abort_handle());
        self.job = Some(cx.spawn(async move |this, cx| {
            let _abort = abort;
            let result = job
                .await
                .unwrap_or_else(|e| Err(ReadError::temporary(e.to_string())));
            let _ = this.update(cx, |view, cx| {
                view.job = None;
                view.received(result);
                cx.notify();
            });
        }));
        cx.notify();
    }

    fn received(&mut self, result: Result<Option<Loaded>, ReadError>) {
        match result {
            Err(e) => self.error = Some(e.message),
            Ok(None) => self.error = None,
            Ok(Some(loaded)) => {
                self.error = None;
                if loaded.gone {
                    let slug = |p: &Option<Place>| p.as_ref().map(|p| p.0.clone());
                    self.notice = Some(if slug(&self.selected) == slug(&loaded.selected) {
                        FIRST_PAGE
                    } else {
                        PAGE_GONE
                    });
                    self.scroll.set_offset(Default::default());
                }
                self.tree = Some(loaded.tree);
                self.selected = loaded.selected;
                self.page = loaded.page;
            }
        }
    }

    /// A click on a link in the page. The same rules as in the Workspace reader.
    fn follow_link(&mut self, url: &str, cx: &mut Context<Self>) {
        let Some(page) = &self.page else { return };
        if let Some(id) = url.strip_prefix(CITE_LINK) {
            if page.citations.iter().any(|c| c.id == id && c.available) {
                cx.emit(OpenPlace(Destination::Node(id.to_owned())));
            }
            return;
        }
        match repo_md::resolve_link("", url, &|_| true) {
            LinkTarget::External(url) => cx.open_url(&url),
            LinkTarget::Anchor(id) => {
                if let Some(ix) = page
                    .sections
                    .iter()
                    .position(|s| s.id.as_deref() == Some(&id))
                {
                    // The page's heading block comes before the sections.
                    self.scroll.scroll_to_top_of_item(1 + ix);
                    cx.notify();
                }
            }
            LinkTarget::Doc { path, .. } => {
                cx.emit(OpenPlace(Destination::Workspace(path)));
            }
            LinkTarget::Unresolved => {}
        }
    }

    /// Up and down walk the pages in the order the rail lists them.
    fn key(&mut self, ev: &KeyDownEvent, cx: &mut Context<Self>) {
        let step: isize = match ev.keystroke.key.as_str() {
            "up" => -1,
            "down" => 1,
            _ => return,
        };
        let Some(tree) = &self.tree else { return };
        let all: Vec<Place> = tree
            .documents
            .iter()
            .flat_map(|d| d.pages.iter().map(|p| (d.slug.clone(), p.id.clone())))
            .collect();
        let at = all
            .iter()
            .position(|p| Some(&p.1) == self.selected.as_ref().map(|s| &s.1));
        if let Some((slug, page)) = at
            .and_then(|i| i.checked_add_signed(step))
            .and_then(|i| all.into_iter().nth(i))
        {
            self.open_page(slug, page, cx);
            cx.stop_propagation();
        }
    }

    fn link(
        &self,
        id: impl Into<SharedString>,
        label: String,
        p: Palette,
    ) -> gpui_kit::Stateful<gpui_kit::Div> {
        let id: SharedString = id.into();
        div()
            .id(id)
            .cursor_pointer()
            .text_color(p.accent_text)
            .child(label)
    }

    fn badge(id: String, p: Palette) -> AnyElement {
        div()
            .id(SharedString::from(id))
            .test_support()
            .flex_none()
            .rounded_sm()
            .px_1()
            .text_xs()
            .bg(p.warn_soft)
            .text_color(p.warn)
            .child("Out of date")
            .into_any_element()
    }

    fn render_rail(&self, tree: &Tree, p: Palette, cx: &mut Context<Self>) -> AnyElement {
        let mut rows = div()
            .id("agent-list")
            .test_support()
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .p_2();
        if tree.truncated {
            rows = rows.child(div().text_color(p.warn).child("Showing some of the pages"));
        }
        for doc in &tree.documents {
            rows = rows.child(
                div()
                    .id(SharedString::from(format!("agent-doc-{}", doc.slug)))
                    .test_support()
                    .flex()
                    .items_center()
                    .gap_2()
                    .px_2()
                    .pt_2()
                    .pb_1()
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(div().flex_1().min_w_0().truncate().child(doc.title.clone()))
                    .when(doc.stale, |this| {
                        this.child(Self::badge(format!("agent-doc-stale-{}", doc.slug), p))
                    }),
            );
            for page in &doc.pages {
                let active = self.selected_page() == Some(page.id.as_str());
                let (slug, id) = (doc.slug.clone(), page.id.clone());
                rows = rows.child(
                    div()
                        .id(SharedString::from(format!("agent-page-{}", page.id)))
                        .test_support()
                        .flex()
                        .items_center()
                        .gap_2()
                        .cursor_pointer()
                        .rounded_md()
                        .py_1()
                        .pr_2()
                        .pl(px(if page.sub { 28.0 } else { 12.0 }))
                        .bg(if active {
                            p.accent_soft
                        } else {
                            p.surface_sidebar
                        })
                        .hover(move |s| s.bg(p.surface_2))
                        .child(
                            div()
                                .id(SharedString::from(format!("agent-page-{}-label", page.id)))
                                .test_support()
                                .flex_1()
                                .min_w_0()
                                .truncate()
                                .child(page.title.clone()),
                        )
                        .when(page.stale, |this| {
                            this.child(Self::badge(format!("agent-stale-mark-{}", page.id), p))
                        })
                        .on_click(cx.listener(move |view, _, window, cx| {
                            if let Some(focus) = &view.focus {
                                focus.focus(window, cx);
                            }
                            view.open_page(slug.clone(), id.clone(), cx);
                        })),
                );
            }
        }
        div()
            .flex()
            .flex_col()
            .flex_none()
            .w(px(self.sidebar_width))
            .max_w_full()
            .h_full()
            .bg(p.surface_sidebar)
            .child(
                div()
                    .p_3()
                    .text_size(px(13.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child("From agents"),
            )
            .child(rows)
            .into_any_element()
    }

    fn render_error(&self, error: &str, p: Palette, cx: &mut Context<Self>) -> AnyElement {
        div()
            .id("agent-error")
            .test_support()
            .flex()
            .flex_wrap()
            .items_center()
            .gap_3()
            .p_3()
            .text_color(p.warn)
            .child(format!("Could not read the documents. {error}"))
            .child(
                self.link("agent-retry", "Retry".into(), p)
                    .test_support()
                    .on_click(cx.listener(|view, _, _, cx| view.load(true, cx))),
            )
            .into_any_element()
    }

    fn render_page(&self, page: &PageData, p: Palette, cx: &mut Context<Self>) -> AnyElement {
        let id = self.selected_page().unwrap_or_default().to_owned();
        let mut head = div()
            .flex()
            .flex_col()
            .gap_1()
            .pb_3()
            .child(
                div()
                    .id("agent-title")
                    .test_support()
                    .text_size(px(20.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(page.title.clone()),
            )
            .child(
                div()
                    .id("agent-written")
                    .test_support()
                    .text_xs()
                    .text_color(p.text_2)
                    .child(page.written.clone()),
            );
        if page.stale {
            let mut note = div()
                .id("agent-stale-note")
                .test_support()
                .flex()
                .flex_wrap()
                .items_center()
                .gap_x_3()
                .rounded_md()
                .p_2()
                .bg(p.warn_soft)
                .child(
                    div()
                        .text_color(p.warn)
                        .child("Out of date. Changed since it was written:"),
                );
            for (node, title, open) in &page.changed {
                note = if *open {
                    let target = node.clone();
                    note.child(
                        self.link(format!("agent-stale-{node}"), title.clone(), p)
                            .test_support()
                            .on_click(cx.listener(move |_, _, _, cx| {
                                cx.emit(OpenPlace(Destination::Node(target.clone())))
                            })),
                    )
                } else {
                    note.child(
                        div()
                            .text_color(p.text_3)
                            .child("a node that is no longer available"),
                    )
                };
            }
            head = head.child(note);
        }
        let mut body = div()
            .id(SharedString::from(format!("agent-content-{id}")))
            .test_support()
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .track_scroll(&self.scroll)
            .p_4()
            .child(head);
        for (ix, section) in page.sections.iter().enumerate() {
            let weak = cx.weak_entity();
            body = body.child(
                div()
                    .id(SharedString::from(format!("agent-section-{ix}")))
                    .test_support()
                    .child(markdown_linked(
                        SharedString::from(format!("agent-md-{id}-{ix}")),
                        &section.text,
                        move |url, _, app| {
                            let url = url.to_owned();
                            let _ = weak.update(app, |view, cx| view.follow_link(&url, cx));
                        },
                    )),
            );
        }
        let mut foot = div().flex().flex_col().gap_1().pt_4();
        if !page.citations.is_empty() {
            foot = foot.child(div().text_xs().text_color(p.text_2).child("Cited here"));
        }
        for c in &page.citations {
            foot = foot.child(if c.available {
                let target = c.id.clone();
                self.link(
                    format!("agent-cite-{}", c.number),
                    format!("[{}] {}", c.number, c.title),
                    p,
                )
                .test_support()
                .on_click(cx.listener(move |_, _, _, cx| {
                    cx.emit(OpenPlace(Destination::Node(target.clone())))
                }))
                .into_any_element()
            } else {
                div()
                    .id(SharedString::from(format!("agent-cite-{}", c.number)))
                    .test_support()
                    .text_color(p.text_3)
                    .child(format!("[{}] No longer available", c.number))
                    .into_any_element()
            });
        }
        let neighbour = |id: &'static str, label: String, to: &(String, String)| {
            let slug = self
                .selected
                .as_ref()
                .map(|s| s.0.clone())
                .unwrap_or_default();
            let page = to.0.clone();
            self.link(id, label, p).test_support().on_click(
                cx.listener(move |view, _, _, cx| view.open_page(slug.clone(), page.clone(), cx)),
            )
        };
        let mut turn = div().flex().justify_between().gap_3().pt_3();
        turn = match &page.prev {
            Some(to) => turn.child(neighbour("agent-prev", format!("Previous: {}", to.1), to)),
            None => turn.child(div()),
        };
        if let Some(to) = &page.next {
            turn = turn.child(neighbour("agent-next", format!("Next: {}", to.1), to));
        }
        body.child(foot.child(turn)).into_any_element()
    }
}

impl Render for AgentDocsView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = palette(if Theme::global(cx).is_dark() {
            AppThemeMode::AshDark
        } else {
            AppThemeMode::Light
        });
        let focus = self.focus.get_or_insert_with(|| cx.focus_handle()).clone();
        let root = div()
            .id("agent-docs")
            .test_support()
            .track_focus(&focus)
            .on_key_down(cx.listener(|view, ev, _, cx| view.key(ev, cx)))
            .size_full()
            .flex()
            .overflow_hidden()
            .relative()
            .text_sm()
            .text_color(p.text)
            .bg(p.surface);
        let message = |id: &'static str, text: &'static str| {
            div()
                .id(id)
                .test_support()
                .size_full()
                .flex()
                .items_center()
                .justify_center()
                .p_4()
                .text_center()
                .text_color(p.text_2)
                .child(text)
        };
        let Some(tree) = &self.tree else {
            return match &self.error {
                Some(error) => root.child(self.render_error(error, p, cx)),
                None => root.child(message("agent-loading", "Loading documents…")),
            };
        };
        if tree.documents.is_empty() {
            return root
                .flex_col()
                .when_some(self.error.as_ref(), |this, error| {
                    this.child(self.render_error(error, p, cx))
                })
                .child(message("agent-empty", EMPTY));
        }
        let rail = self.render_rail(tree, p, cx);
        let mut reader = div().flex_1().min_w_0().h_full().flex().flex_col();
        if let Some(notice) = self.notice {
            reader = reader.child(
                div()
                    .id("agent-notice")
                    .test_support()
                    .p_2()
                    .text_color(p.warn)
                    .child(notice),
            );
        }
        if let Some(error) = &self.error {
            reader = reader.child(self.render_error(error, p, cx));
        }
        reader = match &self.page {
            Some(page) => reader.child(self.render_page(page, p, cx)),
            None if self.error.is_none() => reader.child(message("agent-loading", "Loading page…")),
            None => reader,
        };
        let (inline, over_page) = crate::narrow::left_panel(
            self.sidebar_open,
            self.sidebar_width,
            f32::from(window.viewport_size().width),
            p,
            rail,
        );
        root.when_some(inline, |this, rail| {
            this.child(rail).child(
                div()
                    .id("resize-left-rail")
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
                            cx.emit(StartDocsSidebarResize(ev.position.x.into()));
                        }),
                    ),
            )
        })
        .child(reader)
        .children(over_page)
    }
}

#[cfg(test)]
#[path = "agent_docs_view/tests.rs"]
mod tests;
