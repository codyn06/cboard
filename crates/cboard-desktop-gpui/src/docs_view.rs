use crate::{
    api::{AbortOnDrop, ApiClient},
    markdown::markdown_linked,
    model::{remaining_spin_duration, REFRESH_SPIN_PERIOD},
    repo_md::{self, LinkTarget},
    theme::{palette, AppThemeMode},
};
use gpui_kit::{
    assets::IconName as AssetIcon,
    component::{
        input::{Input, InputEvent, InputState},
        select::{SearchableVec, Select, SelectEvent, SelectState},
        theme::Theme,
        Icon, IndexPath, Sizable as _,
    },
    div, percentage,
    prelude::FluentBuilder as _,
    px, Animation, AnimationExt as _, AppContext as _, ClipboardItem, Context, Entity,
    EventEmitter, FontWeight, InteractiveElement as _, IntoElement, MouseButton, MouseDownEvent,
    ParentElement as _, Render, ScrollHandle, StatefulInteractiveElement as _, Styled as _, Task,
    TestSupportExt as _, Transformation, Window,
};
use serde::Deserialize;
use std::{
    cmp::Ordering,
    collections::{BTreeSet, HashMap},
    sync::Arc,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

pub struct JumpToNode(pub String);
impl EventEmitter<JumpToNode> for DocsView {}

pub struct StartDocsSidebarResize(pub f32);
impl EventEmitter<StartDocsSidebarResize> for DocsView {}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum DocSortBy {
    Date,
    Name,
    FileType,
    Size,
}

const DOC_SORT_OPTIONS: [&str; 4] = ["Sort: Date", "Sort: Name", "Sort: Type", "Sort: Size"];

fn doc_sort_from_label(label: &str) -> DocSortBy {
    match label {
        "Sort: Name" => DocSortBy::Name,
        "Sort: Type" => DocSortBy::FileType,
        "Sort: Size" => DocSortBy::Size,
        _ => DocSortBy::Date,
    }
}

impl DocSortBy {
    fn default_dir(self) -> SortDir {
        match self {
            Self::Date | Self::Size => SortDir::Desc,
            Self::Name | Self::FileType => SortDir::Asc,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum SortDir {
    Desc,
    Asc,
}

impl SortDir {
    fn toggle(self) -> Self {
        match self {
            Self::Desc => Self::Asc,
            Self::Asc => Self::Desc,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum DocSectionFilter {
    All,
    Docs,
    Runs,
    Live,
}

#[derive(Clone, Copy, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
enum Section {
    Docs,
    Runs,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Entry {
    section: Section,
    path: String,
    title: String,
    size: u64,
    mtime_ms: u64,
}

impl Entry {
    fn matches(&self, query: &str) -> bool {
        query.is_empty()
            || self.title.to_lowercase().contains(query)
            || self.path.to_lowercase().contains(query)
    }

    fn display_name(&self) -> &str {
        if self.title.is_empty() {
            self.path.rsplit('/').next().unwrap_or(&self.path)
        } else {
            &self.title
        }
    }

    fn extension(&self) -> String {
        let filename = self.path.rsplit('/').next().unwrap_or(&self.path);
        match filename.rsplit_once('.') {
            Some((_, ext)) if !ext.is_empty() => format!(".{}", ext.to_ascii_lowercase()),
            _ => String::new(),
        }
    }

    fn is_live(&self, now: u64) -> bool {
        self.section == Section::Runs && self.mtime_ms > 0 && now.abs_diff(self.mtime_ms) < 120_000
    }

    // The workspace API exposes activity timestamps, not process state.
    fn badge(&self, now: u64) -> &'static str {
        if self.section == Section::Docs {
            "MD"
        } else if self.is_live(now) {
            "Live"
        } else {
            "Recent"
        }
    }
}

fn available_extensions(entries: &[Entry]) -> Vec<String> {
    entries
        .iter()
        .map(Entry::extension)
        .filter(|ext| !ext.is_empty())
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect()
}

fn format_file_size(bytes: u64) -> String {
    if bytes < 1024 {
        format!("{bytes} B")
    } else if bytes < 1024 * 1024 {
        if bytes < 10 * 1024 {
            format!("{:.1} KB", bytes as f64 / 1024.0)
        } else {
            format!("{} KB", bytes / 1024)
        }
    } else {
        format!("{:.1} MB", bytes as f64 / (1024.0 * 1024.0))
    }
}

#[allow(clippy::too_many_arguments)]
fn filter_and_sort_entries<'a>(
    entries: &'a [Entry],
    query: &str,
    section: Section,
    section_filter: DocSectionFilter,
    ext_filter: Option<&str>,
    sort_by: DocSortBy,
    sort_dir: SortDir,
    now: u64,
) -> Vec<&'a Entry> {
    let out: Vec<&'a Entry> = entries
        .iter()
        .filter(|e| {
            if e.section != section || !e.matches(query) {
                return false;
            }
            let section_ok = match section_filter {
                DocSectionFilter::All => true,
                DocSectionFilter::Docs => section == Section::Docs,
                DocSectionFilter::Runs => section == Section::Runs,
                DocSectionFilter::Live => e.is_live(now),
            };
            if !section_ok {
                return false;
            }
            match ext_filter {
                Some(ext) => e.extension() == ext,
                None => true,
            }
        })
        .collect();

    // The lowercase names are made once per entry, not once per comparison.
    let mut keyed: Vec<(String, &'a Entry)> = out
        .into_iter()
        .map(|e| {
            let key = if sort_by == DocSortBy::Name {
                e.display_name().to_lowercase()
            } else {
                String::new()
            };
            (key, e)
        })
        .collect();
    keyed.sort_by(|(ka, a), (kb, b)| {
        let primary = match sort_by {
            DocSortBy::Date => a.mtime_ms.cmp(&b.mtime_ms),
            DocSortBy::Name => ka.cmp(kb),
            DocSortBy::FileType => a.extension().cmp(&b.extension()),
            DocSortBy::Size => a.size.cmp(&b.size),
        };
        let ordered = match sort_dir {
            SortDir::Asc => primary,
            SortDir::Desc => primary.reverse(),
        };
        if ordered == Ordering::Equal {
            a.path.cmp(&b.path)
        } else {
            ordered
        }
    });

    keyed.into_iter().map(|(_, e)| e).collect()
}

#[derive(Deserialize)]
pub(crate) struct Listing {
    entries: Vec<Entry>,
    truncated: bool,
}

impl Listing {
    /// The workspace docs (not the runs) as (path, title), for the `[[` picker.
    pub(crate) fn docs(&self) -> Vec<(String, String)> {
        self.entries
            .iter()
            .filter(|e| e.section == Section::Docs)
            .map(|e| (e.path.clone(), e.display_name().to_owned()))
            .collect()
    }
}

fn run_status(text: &str) -> Option<&str> {
    text.lines().take(32).find_map(|line| {
        let (key, value) = line.split_once(':')?;
        let status = value.trim_matches([' ', '*', '`', '"']);
        (key.trim_matches(['-', ' ', '*'])
            .eq_ignore_ascii_case("status")
            && !status.is_empty()
            && status.len() <= 48)
            .then_some(status)
    })
}

fn linked_node<'a>(text: &'a str, project: &str) -> Option<&'a str> {
    text.lines().find_map(|line| {
        let line = line.trim().trim_start_matches(['-', '*', ' ']);
        let raw = if let Some((_, uri)) = line.split_once("cboard://projects/") {
            let (pid, id) = uri.split_once("/graph/nodes/")?;
            if pid != project {
                return None;
            }
            id.get(..36)?
        } else if let Some((_, token)) = line
            .split_once("[[cite:")
            .or_else(|| line.split_once("[[wikilink:"))
        {
            token.split_once("]]")?.0
        } else if let Some((_, id)) = line
            .split_once("cboard://node/")
            .or_else(|| line.split_once("](/graph/nodes/"))
        {
            id.split([')', '?', '#']).next()?
        } else {
            let (key, value) = line.split_once(':')?;
            match key
                .trim_matches([' ', '*', '`'])
                .to_ascii_lowercase()
                .as_str()
            {
                "node" | "node_id" | "nodeid" | "graph_node_id" | "graph node" | "linked node" => {
                    value
                }
                _ => return None,
            }
        };
        let id = raw.trim_matches([' ', '*', '`', '"', '\'']);
        cboard_core::graph::documents::is_uuid_shape(id).then_some(id)
    })
}

/// The "Live" badge colour, darkened on a light background so it reads at 4.5:1.
fn live_on(live: gpui_kit::Hsla, background: gpui_kit::Hsla) -> gpui_kit::Hsla {
    crate::theme::live_on(live, background)
}

/// What a file's text parses to for the reader. The text changes only when the file is read again,
/// so it is parsed once and drawn from the copy on every frame in between.
struct Parsed {
    run_status: Option<String>,
    node: Option<String>,
    sections: Vec<repo_md::Section>,
}

pub struct DocsView {
    parsed: std::cell::RefCell<Option<(u64, std::rc::Rc<Parsed>)>>,
    refresh_error: Option<String>,
    file_warning: Option<String>,
    api: Arc<ApiClient>,
    project: String,
    input: Option<Entity<InputState>>,
    sort_select: Option<Entity<SelectState<SearchableVec<&'static str>>>>,
    query: String,
    sort_by: DocSortBy,
    sort_dir: SortDir,
    section_filter: DocSectionFilter,
    ext_filter: Option<String>,
    sidebar_open: bool,
    sidebar_width: f32,
    list: Option<Result<Listing, String>>,
    selected: Option<String>,
    body: Option<Result<String, String>>,
    /// The SHA-256 the server reports for the open file.
    sha: Option<String>,
    reading: Option<Task<()>>,
    listing: Option<Task<()>>,
    spin_started: Option<Instant>,
    spin_gen: u64,
    spin_stop_task: Option<Task<()>>,
    /// The reader's scroll, to jump to a heading.
    scroll: ScrollHandle,
    /// A heading id to scroll to once the file being opened has arrived.
    pending_fragment: Option<(String, String)>,
    /// The last heading jumped to (its section index), for tests.
    last_jump: Option<usize>,
    /// A link that did not lead anywhere, shown under the file's header.
    link_notice: Option<String>,
    /// How many graph nodes point at each file, and when that was read.
    pointers: Option<HashMap<String, usize>>,
    pointers_at: Option<Instant>,
    /// The counts stopped at the read limit: a file's true count may be higher.
    pointers_partial: bool,
    pointers_task: Option<Task<()>>,
}

/// How long a read of the pointer counts is used before the next open reads them again.
const POINTERS_TTL: Duration = Duration::from_secs(60);

impl DocsView {
    fn empty(api: Arc<ApiClient>, project: String) -> Self {
        Self {
            api,
            project,
            input: None,
            sort_select: None,
            query: String::new(),
            parsed: std::cell::RefCell::new(None),
            sort_by: DocSortBy::Date,
            sort_dir: SortDir::Desc,
            section_filter: DocSectionFilter::All,
            ext_filter: None,
            sidebar_open: true,
            sidebar_width: 280.0,
            list: None,
            refresh_error: None,
            file_warning: None,
            selected: None,
            body: None,
            sha: None,
            reading: None,
            listing: None,
            spin_started: None,
            spin_gen: 0,
            spin_stop_task: None,
            scroll: ScrollHandle::new(),
            pending_fragment: None,
            last_jump: None,
            link_notice: None,
            pointers: None,
            pointers_at: None,
            pointers_partial: false,
            pointers_task: None,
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

    pub fn is_refresh_spinning(&self) -> bool {
        self.listing.is_some() || self.spin_started.is_some()
    }

    fn start_refresh_spin(&mut self, cx: &mut Context<Self>) {
        if self.spin_started.is_none() {
            self.spin_gen = self.spin_gen.wrapping_add(1);
            self.spin_started = Some(Instant::now());
        }
        self.spin_stop_task = None;
        cx.notify();
    }

    fn finish_refresh_spin(&mut self, cx: &mut Context<Self>) {
        let Some(started) = self.spin_started else {
            return;
        };
        let rem = remaining_spin_duration(started.elapsed(), REFRESH_SPIN_PERIOD);
        if rem.is_zero() {
            self.spin_started = None;
            self.spin_stop_task = None;
            return;
        }
        let expected_gen = self.spin_gen;
        let executor = cx.background_executor().clone();
        self.spin_stop_task = Some(cx.spawn(async move |this, cx| {
            executor.timer(rem).await;
            let _ = this.update(cx, |view, cx| {
                if view.spin_gen == expected_gen && view.listing.is_none() {
                    view.spin_started = None;
                    view.spin_stop_task = None;
                    cx.notify();
                }
            });
        }));
    }

    fn refresh_manual(&mut self, cx: &mut Context<Self>) {
        self.start_refresh_spin(cx);
        // The button asks for what is true now, so the graph counts are read again too.
        self.pointers_at = None;
        self.refresh(cx);
        if self.listing.is_none() {
            self.finish_refresh_spin(cx);
        }
    }

    pub fn new(api: Arc<ApiClient>, project: String, cx: &mut Context<Self>) -> Self {
        let mut view = Self::empty(api, project);
        view.refresh(cx);
        let executor = cx.background_executor().clone();
        cx.spawn(async move |this, cx| loop {
            executor.timer(Duration::from_secs(15)).await;
            if this
                .update(cx, |view, cx| {
                    if view.listing.is_none() {
                        view.refresh(cx);
                    }
                })
                .is_err()
            {
                break;
            }
        })
        .detach();
        view
    }

    fn current(&self) -> Option<&Entry> {
        let path = self.selected.as_ref()?;
        self.list
            .as_ref()?
            .as_ref()
            .ok()?
            .entries
            .iter()
            .find(|e| &e.path == path)
    }

    fn refresh(&mut self, cx: &mut Context<Self>) {
        if self.listing.is_some() {
            return;
        }
        let api = self.api.clone();
        let project = self.project.clone();
        let Some(job) = self
            .api
            .spawn_future(async move { api.fetch_workspace_docs(&project).await })
        else {
            return;
        };
        let abort = AbortOnDrop(job.abort_handle());
        self.listing = Some(cx.spawn(async move |this, cx| {
            let _abort = abort;
            let result = job
                .await
                .unwrap_or_else(|e| Err(crate::api::ReadError::temporary(e.to_string())));
            let _ = this.update(cx, |view, cx| {
                view.listing = None;
                view.finish_refresh_spin(cx);
                view.refresh_error = None;
                if let Err(e) = &result {
                    if matches!(view.list, Some(Ok(_))) && e.transient {
                        view.refresh_error = Some(e.message.clone());
                        cx.notify();
                        return;
                    }
                }
                let previous = view.current().map(|e| (e.mtime_ms, e.size));
                view.list = Some(result.map_err(|e| e.message).map(|mut list| {
                    list.entries.sort_by_key(|e| {
                        if e.section == Section::Runs {
                            std::cmp::Reverse(e.mtime_ms)
                        } else {
                            std::cmp::Reverse(0)
                        }
                    });
                    list
                }));
                if let Some(entry) = view.current() {
                    if previous != Some((entry.mtime_ms, entry.size))
                        || view.file_warning.is_some()
                        || matches!(view.body, Some(Err(_)))
                    {
                        view.open(entry.path.clone(), cx);
                    }
                } else if view.selected.is_some() {
                    // Keep a directly-opened path (e.g., from a Graph provenance link) alive so its
                    // direct file read or missing-file error renders instead of wiping to empty.
                    if previous.is_some() {
                        view.selected = None;
                        view.reading = None;
                        view.body = None;
                    }
                } else {
                    view.selected = None;
                    view.reading = None;
                    view.body = None;
                }
                cx.notify();
            });
        }));
    }

    pub fn open_path(&mut self, path: String, cx: &mut Context<Self>) {
        self.open(path, cx);
        cx.notify();
    }

    fn received(&mut self, result: Result<(String, String), crate::api::ReadError>) {
        self.file_warning = None;
        let result = result.map(|(text, sha)| {
            self.sha = (!sha.is_empty()).then_some(sha);
            text
        });
        match result {
            Err(err) if err.transient && matches!(self.body, Some(Ok(_))) => {
                self.file_warning = Some(err.message)
            }
            other => {
                if other.is_err() {
                    self.sha = None;
                }
                self.body = Some(other.map_err(|e| e.message))
            }
        }
    }
    fn open(&mut self, path: String, cx: &mut Context<Self>) {
        if self.selected.as_ref() != Some(&path) {
            self.body = None;
            self.sha = None;
            self.file_warning = None;
            self.link_notice = None;
            if self
                .pending_fragment
                .as_ref()
                .is_some_and(|(p, _)| *p != path)
            {
                self.pending_fragment = None;
            }
            self.scroll.set_offset(Default::default());
        }
        self.selected = Some(path.clone());
        let api = self.api.clone();
        let project = self.project.clone();
        let Some(job) = self
            .api
            .spawn_future(async move { api.fetch_workspace_file(&project, &path).await })
        else {
            return;
        };
        // Replacing the GPUI task drops the previous receiver on rapid selection.
        let abort = AbortOnDrop(job.abort_handle());
        self.reading = Some(cx.spawn(async move |this, cx| {
            let _abort = abort;
            let result = job
                .await
                .unwrap_or_else(|e| Err(crate::api::ReadError::temporary(e.to_string())));
            let _ = this.update(cx, |view, cx| {
                view.received(result);
                // Only for the file the link named: another one opened since drops it.
                if let Some((path, fragment)) = view.pending_fragment.take() {
                    if view.selected.as_deref() == Some(path.as_str()) {
                        view.jump_to(&fragment);
                    }
                }
                cx.notify();
            });
        }));
        self.read_pointers(cx);
        cx.notify();
    }

    /// Reads how many graph nodes point at each file, unless that was read a moment ago.
    fn read_pointers(&mut self, cx: &mut Context<Self>) {
        if self.pointers_task.is_some()
            || self
                .pointers_at
                .is_some_and(|at| at.elapsed() < POINTERS_TTL)
        {
            return;
        }
        let api = self.api.clone();
        let project = self.project.clone();
        let Some(job) = self
            .api
            .spawn_future(async move { api.fetch_pointer_counts(&project).await })
        else {
            return;
        };
        let abort = AbortOnDrop(job.abort_handle());
        self.pointers_task = Some(cx.spawn(async move |this, cx| {
            let _abort = abort;
            let counts = job.await.ok().and_then(Result::ok);
            let _ = this.update(cx, |view, cx| {
                view.pointers_task = None;
                view.pointers_at = Some(Instant::now());
                // A failed read keeps the last counts; none yet means none are shown.
                if let Some((counts, partial)) = counts {
                    view.pointers = Some(counts);
                    view.pointers_partial = partial;
                }
                cx.notify();
            });
        }));
    }

    /// A reader that has not read anything and reads nothing (tests).
    pub(crate) fn new_unloaded(api: Arc<ApiClient>, project: String) -> Self {
        Self::empty(api, project)
    }

    /// Shows `open` with `body` as the reader would after a listing and a read, and `pointers` as
    /// the counts, and stops the reads that would replace them (tests).
    pub(crate) fn seed_for_test(
        &mut self,
        docs: &[(&str, &str)],
        open: &str,
        body: &str,
        pointers: &[(&str, usize)],
        cx: &mut Context<Self>,
    ) {
        self.list = Some(Ok(Listing {
            truncated: false,
            entries: docs
                .iter()
                .map(|(path, title)| Entry {
                    section: Section::Docs,
                    path: (*path).into(),
                    title: (*title).into(),
                    size: body.len() as u64,
                    mtime_ms: 1,
                })
                .collect(),
        }));
        self.selected = Some(open.into());
        self.body = Some(Ok(body.into()));
        self.sha = Some("0123456789abcdef".into());
        self.pointers = Some(pointers.iter().map(|(p, n)| ((*p).into(), *n)).collect());
        self.pointers_at = Some(Instant::now());
        self.listing = Some(cx.spawn(async move |_, _| std::future::pending::<()>().await));
        self.reading = None;
        cx.notify();
    }

    /// The file open in the reader (tests).
    pub(crate) fn selected_for_test(&self) -> Option<&str> {
        self.selected.as_deref()
    }

    /// The open file's text, parsed (once per text and project; see [Parsed]).
    fn parsed_body(&self, text: &str) -> std::rc::Rc<Parsed> {
        use std::hash::{Hash, Hasher};
        let mut h = std::collections::hash_map::DefaultHasher::new();
        text.hash(&mut h);
        self.project.hash(&mut h);
        let key = h.finish();
        if let Some((k, p)) = self.parsed.borrow().as_ref() {
            if *k == key {
                return std::rc::Rc::clone(p);
            }
        }
        let p = std::rc::Rc::new(Parsed {
            run_status: run_status(text).map(str::to_owned),
            node: linked_node(text, &self.project).map(str::to_owned),
            sections: repo_md::sections(text),
        });
        *self.parsed.borrow_mut() = Some((key, std::rc::Rc::clone(&p)));
        p
    }

    /// How many graph nodes point at the open file, once the counts are in.
    pub fn pointer_count(&self) -> Option<usize> {
        let path = self.selected.as_ref()?;
        Some(self.pointers.as_ref()?.get(path).copied().unwrap_or(0))
    }

    /// The section a heading id names, in the file being read.
    fn section_index(&self, id: &str) -> Option<usize> {
        let Some(Ok(text)) = &self.body else {
            return None;
        };
        repo_md::sections(text)
            .iter()
            .position(|s| s.id.as_deref() == Some(id))
    }

    /// Scrolls the reader to the heading with this id.
    fn jump_to(&mut self, id: &str) -> bool {
        let Some(ix) = self.section_index(id) else {
            self.link_notice = Some(format!("No heading #{id} in this file."));
            return false;
        };
        // A run's output has one line before the sections.
        let lead = usize::from(self.current().is_some_and(|e| e.section == Section::Runs));
        self.scroll.scroll_to_top_of_item(lead + ix);
        self.last_jump = Some(ix);
        self.link_notice = None;
        true
    }

    /// The section the last heading jump went to, for tests.
    #[cfg(test)]
    pub fn last_jump(&self) -> Option<usize> {
        self.last_jump
    }

    /// A click on a link in the file being read.
    fn follow_link(&mut self, url: &str, cx: &mut Context<Self>) {
        let Some(from) = self.selected.clone() else {
            return;
        };
        let known =
            |p: &str| matches!(&self.list, Some(Ok(l)) if l.entries.iter().any(|e| e.path == p));
        match repo_md::resolve_link(&from, url, &known) {
            LinkTarget::External(url) => cx.open_url(&url),
            LinkTarget::Anchor(id) => {
                self.jump_to(&id);
            }
            LinkTarget::Doc { path, fragment } => {
                self.link_notice = None;
                self.pending_fragment = fragment.map(|f| (path.clone(), f));
                self.open(path, cx);
            }
            LinkTarget::Unresolved => {
                let partial = matches!(&self.list, Some(Ok(l)) if l.truncated);
                self.link_notice = Some(if partial {
                    format!("Cannot open {url}: it is not in the partial file list shown.")
                } else {
                    format!("Cannot open {url}: not a file in this workspace.")
                });
            }
        }
        cx.notify();
    }
}

impl Render for DocsView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = palette(if Theme::global(cx).is_dark() {
            AppThemeMode::AshDark
        } else {
            AppThemeMode::Light
        });
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_millis() as u64;
        let input = self
            .input
            .get_or_insert_with(|| {
                let input =
                    cx.new(|cx| InputState::new(window, cx).placeholder("Search titles and paths"));
                cx.subscribe(&input, |view, input, event: &InputEvent, cx| {
                    if matches!(event, InputEvent::Change) {
                        view.query = input.read(cx).value().trim().to_lowercase();
                        cx.notify();
                    }
                })
                .detach();
                input
            })
            .clone();
        let sort_select = self
            .sort_select
            .get_or_insert_with(|| {
                let select = cx.new(|cx| {
                    SelectState::new(
                        SearchableVec::new(DOC_SORT_OPTIONS.to_vec()),
                        Some(IndexPath::default()),
                        window,
                        cx,
                    )
                });
                cx.subscribe(
                    &select,
                    |view, _, event: &SelectEvent<SearchableVec<&'static str>>, cx| {
                        let SelectEvent::Confirm(choice) = event;
                        let by = choice.map(doc_sort_from_label).unwrap_or(DocSortBy::Date);
                        if view.sort_by != by {
                            view.sort_by = by;
                            view.sort_dir = by.default_dir();
                            cx.notify();
                        }
                    },
                )
                .detach();
                select
            })
            .clone();
        let exts = match &self.list {
            Some(Ok(list)) => available_extensions(&list.entries),
            _ => Vec::new(),
        };
        let active_ext = self
            .ext_filter
            .as_deref()
            .filter(|ext| exts.iter().any(|candidate| candidate == ext))
            .map(str::to_owned);
        let exts_for_cycle = exts.clone();
        let sort_by = self.sort_by;
        let sort_dir = self.sort_dir;
        let section_filter = self.section_filter;
        let refreshing = self.is_refresh_spinning();
        let spin_gen = self.spin_gen;

        let mut sidebar = div()
            .flex()
            .flex_col()
            .flex_none()
            .w(px(self.sidebar_width))
            .max_w_full()
            .h_full()
            .bg(p.surface_sidebar)
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .p_3()
                    .child(
                        div()
                            .text_size(px(13.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(p.text)
                            .child("Workspace Docs"),
                    )
                    .child(
                        div()
                            .id("docs-refresh")
                            .test_support()
                            .size(px(26.))
                            .rounded(px(6.))
                            .bg(p.surface_2)
                            .border_1()
                            .border_color(p.border)
                            .cursor_pointer()
                            .hover(|st| st.bg(p.surface_3).border_color(p.border_strong))
                            .flex()
                            .items_center()
                            .justify_center()
                            .child(if refreshing {
                                Icon::new(AssetIcon::RefreshCw)
                                    .xsmall()
                                    .text_color(p.accent_text)
                                    .with_animation(
                                        ("docs-refresh-spin", spin_gen),
                                        Animation::new(REFRESH_SPIN_PERIOD).repeat(),
                                        |this, delta| {
                                            this.transform(Transformation::rotate(percentage(
                                                delta.clamp(0., 1.),
                                            )))
                                        },
                                    )
                                    .into_any_element()
                            } else {
                                Icon::new(AssetIcon::RefreshCw)
                                    .xsmall()
                                    .text_color(p.text_2)
                                    .into_any_element()
                            })
                            .on_click(cx.listener(|view, _, _, cx| view.refresh_manual(cx))),
                    ),
            )
            .child(
                div().px_3().child(
                    Input::new(&input)
                        .id("docs-search")
                        .aria_label("Search documents and runs"),
                ),
            )
            .child(
                div().px_3().pt(px(8.)).child(
                    div()
                        .p(px(2.))
                        .rounded(px(7.))
                        .bg(p.bg_app)
                        .border_1()
                        .border_color(p.border)
                        .flex()
                        .items_center()
                        .gap(px(2.))
                        .children(
                            [
                                (DocSectionFilter::All, "docs-filter-all", "All"),
                                (DocSectionFilter::Docs, "docs-filter-docs", "Docs"),
                                (DocSectionFilter::Runs, "docs-filter-runs", "Runs"),
                                (DocSectionFilter::Live, "docs-filter-live", "Live"),
                            ]
                            .into_iter()
                            .map(|(filter_kind, id, label)| {
                                let active = section_filter == filter_kind;
                                div()
                                    .id(id)
                                    .test_support()
                                    .flex_1()
                                    .h(px(22.))
                                    .rounded(px(5.))
                                    .cursor_pointer()
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .border_1()
                                    .border_color(if active {
                                        p.border_strong
                                    } else {
                                        gpui_kit::rgba(0x0000_0000).into()
                                    })
                                    .when(active, |this| {
                                        this.bg(p.surface_3)
                                            .text_color(p.text)
                                            .font_weight(FontWeight::SEMIBOLD)
                                    })
                                    .when(!active, |this| {
                                        this.text_color(p.text_3)
                                            .font_weight(FontWeight::MEDIUM)
                                            .hover(|st| st.bg(p.surface_2).text_color(p.text_2))
                                    })
                                    .text_size(px(11.))
                                    .on_click(cx.listener(move |view, _, _, cx| {
                                        view.section_filter = filter_kind;
                                        cx.notify();
                                    }))
                                    .child(label)
                            }),
                        ),
                ),
            )
            .child(
                div()
                    .px_3()
                    .pt(px(6.))
                    .pb(px(8.))
                    .border_b_1()
                    .border_color(p.border)
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .child(
                        div().flex_1().min_w_0().child(
                            Select::new(&sort_select)
                                .id("docs-sort-select")
                                .xsmall()
                                .menu_width(px(128.)),
                        ),
                    )
                    .child(
                        div()
                            .id("docs-filter-ext")
                            .test_support()
                            .w(px(74.))
                            .h(px(24.))
                            .px(px(6.))
                            .rounded(px(6.))
                            .cursor_pointer()
                            .flex_none()
                            .bg(if active_ext.is_some() {
                                p.accent_soft
                            } else {
                                p.surface_2
                            })
                            .border_1()
                            .border_color(if active_ext.is_some() {
                                p.accent
                            } else {
                                p.border
                            })
                            .hover(|st| st.bg(p.surface_3).border_color(p.border_strong))
                            .flex()
                            .items_center()
                            .justify_center()
                            .text_size(px(11.))
                            .font_weight(if active_ext.is_some() {
                                FontWeight::SEMIBOLD
                            } else {
                                FontWeight::MEDIUM
                            })
                            .text_color(if active_ext.is_some() {
                                p.accent_text
                            } else {
                                p.text_2
                            })
                            .on_click(cx.listener(move |view, _, _, cx| {
                                if exts_for_cycle.is_empty() {
                                    view.ext_filter = None;
                                } else {
                                    let next = match view.ext_filter.as_deref().and_then(|cur| {
                                        exts_for_cycle.iter().position(|e| e == cur)
                                    }) {
                                        None => Some(exts_for_cycle[0].clone()),
                                        Some(idx) if idx + 1 < exts_for_cycle.len() => {
                                            Some(exts_for_cycle[idx + 1].clone())
                                        }
                                        Some(_) => None,
                                    };
                                    view.ext_filter = next;
                                }
                                cx.notify();
                            }))
                            .child(
                                div()
                                    .truncate()
                                    .child(active_ext.as_deref().unwrap_or("All types").to_owned()),
                            ),
                    )
                    .child(
                        div()
                            .id("docs-sort-dir")
                            .test_support()
                            .size(px(24.))
                            .rounded(px(6.))
                            .cursor_pointer()
                            .flex_none()
                            .bg(p.surface_2)
                            .border_1()
                            .border_color(p.border)
                            .hover(|st| st.bg(p.surface_3).border_color(p.border_strong))
                            .flex()
                            .items_center()
                            .justify_center()
                            .on_click(cx.listener(|view, _, _, cx| {
                                view.sort_dir = view.sort_dir.toggle();
                                cx.notify();
                            }))
                            .child(
                                Icon::new(match sort_dir {
                                    SortDir::Asc => AssetIcon::ArrowUp,
                                    SortDir::Desc => AssetIcon::ArrowDown,
                                })
                                .xsmall()
                                .text_color(p.text_2),
                            ),
                    ),
            );
        let mut rows = div()
            .id("docs-list")
            .test_support()
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .p_2();
        if let Some(err) = &self.refresh_error {
            rows = rows.child(div().text_color(p.warn).child(err.clone()));
        }
        match &self.list {
            None => rows = rows.child("Loading workspace…"),
            Some(Err(err)) => {
                rows = rows.child(div().p_2().text_color(p.warn).child(
                    if err.contains("workspace root") || err.contains("WORKSPACE_") {
                        "Choose an existing repository in Settings to browse workspace files."
                            .to_owned()
                    } else {
                        err.clone()
                    },
                ))
            }
            Some(Ok(list)) => {
                if list.truncated {
                    rows = rows.child(
                        div()
                            .text_color(p.warn)
                            .child("Showing a partial file list"),
                    );
                }
                for (section, label) in [(Section::Docs, "docs/"), (Section::Runs, "Active Runs")] {
                    let include_section = match section_filter {
                        DocSectionFilter::All => true,
                        DocSectionFilter::Docs => section == Section::Docs,
                        DocSectionFilter::Runs | DocSectionFilter::Live => section == Section::Runs,
                    };
                    if !include_section {
                        continue;
                    }
                    let entries = filter_and_sort_entries(
                        &list.entries,
                        &self.query,
                        section,
                        section_filter,
                        active_ext.as_deref(),
                        sort_by,
                        sort_dir,
                        now,
                    );
                    rows = rows.child(
                        div()
                            .p_2()
                            .text_color(p.text_2)
                            .child(format!("{label}  ·  {}", entries.len())),
                    );
                    if section == Section::Runs {
                        rows = rows.child(
                            div()
                                .px_2()
                                .pb_2()
                                .text_xs()
                                .text_color(p.text_2)
                                .child("Live = updated within 2 minutes"),
                        );
                    }
                    if entries.is_empty() {
                        rows = rows.child(div().p_2().text_color(p.text_3).child(
                            if self.query.is_empty()
                                && active_ext.is_none()
                                && section_filter == DocSectionFilter::All
                            {
                                "No files"
                            } else {
                                "No matches"
                            },
                        ));
                    }
                    for entry in entries {
                        let path = entry.path.clone();
                        let active = self.selected.as_ref() == Some(&path);
                        let badge = entry.badge(now);
                        let display_name = entry.display_name().to_owned();
                        let size_label = format_file_size(entry.size);
                        rows = rows.child(
                            div()
                                .id(format!("docs-row-{path}"))
                                .test_support()
                                .cursor_pointer()
                                .rounded_md()
                                .p_2()
                                .bg(if active {
                                    p.accent_soft
                                } else {
                                    p.surface_sidebar
                                })
                                .hover(move |s| s.bg(p.surface_2))
                                .child(
                                    div()
                                        .flex()
                                        .items_center()
                                        .gap_2()
                                        .child(
                                            div().flex_1().min_w_0().truncate().child(display_name),
                                        )
                                        .child(
                                            div()
                                                .rounded_sm()
                                                .px_1()
                                                .text_xs()
                                                .bg(p.surface_3)
                                                .text_color(if badge == "Live" {
                                                    live_on(p.live, p.surface_3)
                                                } else {
                                                    p.text_2
                                                })
                                                .child(badge),
                                        ),
                                )
                                .child(
                                    div()
                                        .text_xs()
                                        .truncate()
                                        .text_color(p.text_2)
                                        .child(format!("{path} · {size_label}")),
                                )
                                .on_click(
                                    cx.listener(move |view, _, _, cx| view.open(path.clone(), cx)),
                                ),
                        );
                    }
                }
            }
        }
        sidebar = sidebar.child(rows);
        let mut reader = div()
            .flex_1()
            .min_w_0()
            .h_full()
            .flex()
            .flex_col()
            .bg(p.surface);
        if let Some(entry) = self.current() {
            if let Some(warning) = &self.file_warning {
                reader = reader.child(
                    div()
                        .p_2()
                        .text_color(p.warn)
                        .child(format!("Showing previous version. {warning}")),
                );
            }
            let age = now.saturating_sub(entry.mtime_ms) / 60_000;
            let modified = if entry.mtime_ms == 0 {
                "Unknown date".into()
            } else if age < 1 {
                "Updated just now".into()
            } else if age < 60 {
                format!("Updated {age} min ago")
            } else if age < 1440 {
                format!("Updated {} h ago", age / 60)
            } else {
                format!("Updated {} d ago", age / 1440)
            };
            let copy_path = entry.path.clone();
            let reload_path = entry.path.clone();
            let mut header = div()
                .p_3()
                .border_b_1()
                .border_color(p.border)
                .child(
                    div()
                        .flex()
                        .flex_wrap()
                        .items_center()
                        .gap_2()
                        .child(div().flex_1().child(entry.path.clone()))
                        .when_some(self.sha.clone(), |this, sha| {
                            let short: String = sha.chars().take(7).collect();
                            this.child(
                                div()
                                    .id("docs-sha")
                                    .test_support()
                                    .text_xs()
                                    .text_color(p.text_2)
                                    .child(short),
                            )
                        })
                        .child(
                            div()
                                .id("docs-copy-path")
                                .test_support()
                                .cursor_pointer()
                                .text_xs()
                                .text_color(p.accent_text)
                                .child("Copy path")
                                .on_click(cx.listener(move |_, _, _, cx| {
                                    cx.write_to_clipboard(ClipboardItem::new_string(
                                        copy_path.clone(),
                                    ));
                                })),
                        )
                        .child(
                            div()
                                .id("docs-reload-file")
                                .test_support()
                                .cursor_pointer()
                                .text_xs()
                                .text_color(p.accent_text)
                                .child("Refresh")
                                .on_click(cx.listener(move |view, _, _, cx| {
                                    view.open(reload_path.clone(), cx);
                                })),
                        ),
                )
                .child(div().text_xs().text_color(p.text_2).child(format!(
                    "{}  ·  {} bytes  ·  {modified}  ·  Read only",
                    entry.badge(now),
                    entry.size
                )));
            let mut output = div()
                .id(format!("docs-content-{}", entry.path))
                .flex_1()
                .min_h_0()
                .overflow_y_scroll()
                .track_scroll(&self.scroll)
                .p_4();
            match &self.body {
                None => output = output.child("Loading file…"),
                Some(Err(err)) => {
                    output = output.child(div().text_color(p.danger).child(err.clone()))
                }
                Some(Ok(text)) => {
                    let parsed = self.parsed_body(text);
                    if entry.section == Section::Runs {
                        if let Some(status) = parsed.run_status.as_deref() {
                            header = header.child(
                                div()
                                    .text_sm()
                                    .text_color(p.accent_text)
                                    .child(format!("Status · {status}")),
                            );
                        }
                    }
                    let node = parsed.node.clone();
                    let inbound = (entry.section == Section::Docs)
                        .then(|| self.pointer_count())
                        .flatten();
                    if node.is_some() || inbound.is_some() {
                        // Outbound: the graph node this file names. Inbound: the nodes that name it.
                        let mut pointers = div()
                            .id("docs-pointers")
                            .test_support()
                            .mt_1()
                            .flex()
                            .flex_wrap()
                            .items_center()
                            .gap_x_3()
                            .child(
                                div()
                                    .text_xs()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(p.text_3)
                                    .child("GRAPH POINTERS"),
                            );
                        if let Some(node) = node {
                            pointers = pointers.child(
                                div()
                                    .id("docs-jump")
                                    .test_support()
                                    .cursor_pointer()
                                    .text_color(p.accent_text)
                                    .child(format!("Open graph node  ·  {node}"))
                                    .on_click(cx.listener(move |_, _, _, cx| {
                                        cx.emit(JumpToNode(node.clone()))
                                    })),
                            );
                        }
                        if let Some(n) = inbound {
                            pointers = pointers.child(
                                div()
                                    .id("docs-inbound")
                                    .test_support()
                                    .text_color(p.text_2)
                                    .child(repo_md::pointer_label(n, self.pointers_partial)),
                            );
                        }
                        header = header.child(pointers);
                    }
                    let sections = &parsed.sections;
                    let headings: Vec<_> = sections
                        .iter()
                        .filter_map(|s| s.id.clone().map(|id| (id, s.title.clone(), s.level)))
                        .collect();
                    if headings.len() >= 2 {
                        header = header.child(
                            div()
                                .id("docs-outline")
                                .test_support()
                                .mt_1()
                                .max_h(px(72.0))
                                .overflow_y_scroll()
                                .flex()
                                .flex_wrap()
                                .gap_x_2()
                                .children(headings.into_iter().map(|(id, title, level)| {
                                    let target = id.clone();
                                    div()
                                        .id(format!("docs-heading-{id}"))
                                        .test_support()
                                        .cursor_pointer()
                                        .text_xs()
                                        .pl(px(f32::from(level.saturating_sub(1)) * 8.0))
                                        .text_color(p.accent_text)
                                        .child(title)
                                        .on_click(cx.listener(move |view, _, _, cx| {
                                            view.jump_to(&target);
                                            cx.notify();
                                        }))
                                })),
                        );
                    }
                    if entry.section == Section::Runs {
                        output =
                            output.child(div().pb_2().text_color(p.text_2).child("Run output"));
                    }
                    // Each section is its own view, so a heading can be scrolled to.
                    let path = entry.path.clone();
                    for (ix, section) in sections.iter().enumerate() {
                        let weak = cx.weak_entity();
                        output = output.child(
                            div().id(format!("docs-section-{ix}")).test_support().child(
                                markdown_linked(
                                    format!("docs-md-{path}-{ix}"),
                                    &section.text,
                                    move |url, _, app| {
                                        let url = url.to_owned();
                                        let _ =
                                            weak.update(app, |view, cx| view.follow_link(&url, cx));
                                    },
                                ),
                            ),
                        );
                    }
                }
            }
            if let Some(notice) = &self.link_notice {
                header = header.child(
                    div()
                        .id("docs-link-notice")
                        .test_support()
                        .text_xs()
                        .text_color(p.warn)
                        .child(notice.clone()),
                );
            }
            reader = reader.child(header).child(output);
        } else {
            reader = reader
                .items_center()
                .justify_center()
                .text_color(p.text_2)
                .child("Select a document or run to read it here.");
        }
        let (inline, over_page) = crate::narrow::left_panel(
            self.sidebar_open,
            self.sidebar_width,
            f32::from(window.viewport_size().width),
            p,
            sidebar.into_any_element(),
        );
        div()
            .size_full()
            .flex()
            .overflow_hidden()
            .text_sm()
            .text_color(p.text)
            .relative()
            .when_some(inline, |this, sidebar| {
                this.child(sidebar).child(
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
mod tests {
    use super::*;
    use gpui_kit::{base::Root, size, test::TestWindowExt, TestAppContext};

    #[test]
    fn the_live_badge_darkens_on_a_light_surface_only() {
        let live = gpui_kit::hsla(0.39, 0.76, 0.36, 1.0);
        assert!(live_on(live, gpui_kit::hsla(0.0, 0.0, 0.95, 1.0)).l < live.l);
        assert_eq!(live_on(live, gpui_kit::hsla(0.0, 0.0, 0.15, 1.0)), live);
    }

    #[test]
    fn isolated_workspace_and_graph_transport() {
        let data = tempfile::tempdir().unwrap();
        let root = tempfile::tempdir().unwrap();
        std::fs::create_dir(root.path().join(".git")).unwrap();
        for path in ["docs/guide.md", ".cboard/runs/build.md"] {
            let file = root.path().join(path);
            std::fs::create_dir_all(file.parent().unwrap()).unwrap();
            std::fs::write(file, "# Guide").unwrap();
        }
        let mut server = crate::runtime::EmbeddedServer::start(data.path(), Some(0)).unwrap();
        let api = ApiClient::new(server.base_url.clone()).unwrap();
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        rt.block_on(async {
            let project = api.create_project("Reader", "private").await.unwrap().id;
            api.set_workspace_root(&project, root.path().to_str().unwrap())
                .await
                .unwrap();
            let listing = api.fetch_workspace_docs(&project).await.unwrap();
            assert_eq!(listing.entries.len(), 2);
            for e in listing.entries {
                assert_eq!(
                    api.fetch_workspace_file(&project, &e.path).await.unwrap().0,
                    "# Guide"
                );
                let sha = api.fetch_workspace_file(&project, &e.path).await.unwrap().1;
                assert_eq!(sha.len(), 64, "the server reports the file's SHA-256");
            }
            // The inbound pointer read goes through the same query route: a fresh project has none.
            assert!(api
                .fetch_pointer_counts(&project)
                .await
                .unwrap()
                .0
                .is_empty());
            for code in [false, true] {
                for inactive in [false, true] {
                    let graph = api
                        .graph_snapshot(&project, code, inactive, None)
                        .await
                        .unwrap()
                        .unwrap();
                    assert!(graph.nodes.is_empty());
                }
            }
        });
        drop(api);
        server.shutdown();
    }
    #[test]
    fn failed_file_refresh_retains_the_last_good_version_until_retry() {
        let api = Arc::new(ApiClient::unanswered());
        let mut view = DocsView::empty(api, "demo".into());
        view.received(Ok(("previous".into(), "aaaaaaaa".into())));
        view.received(Err(crate::api::ReadError::temporary("unavailable".into())));
        assert!(view.file_warning.is_some());
        assert_eq!(view.body.as_ref().unwrap().as_deref(), Ok("previous"));
        assert_eq!(
            view.sha.as_deref(),
            Some("aaaaaaaa"),
            "the old version keeps its hash"
        );
        view.received(Ok(("current".into(), String::new())));
        assert!(view.file_warning.is_none());
        assert_eq!(view.body.clone().unwrap().unwrap(), "current");
        assert_eq!(view.sha, None, "no hash from the server shows no chip");
        view.received(Ok(("current".into(), "bbbbbbbb".into())));
        view.received(Err(crate::api::ReadError::invalid("gone")));
        assert_eq!(view.sha, None, "a hash never sits beside an error");
    }
    #[test]
    fn reads_explicit_metadata_and_rejects_unrelated_links() {
        assert_eq!(run_status("- **Status:** complete"), Some("complete"));
        assert_eq!(
            linked_node(
                "[task](cboard://projects/test/graph/nodes/019a4000-0000-7000-8000-000000000012)",
                "test"
            ),
            Some("019a4000-0000-7000-8000-000000000012")
        );
        assert_eq!(linked_node("node: ../other", "test"), None);
        assert_eq!(linked_node("[task](https://example.org)", "test"), None);
    }

    #[test]
    fn matches_titles_and_paths_and_distinguishes_recent_updates() {
        let entry = Entry {
            path: ".cboard/runs/check.md".into(),
            title: "Review".into(),
            section: Section::Runs,
            mtime_ms: 1,
            size: 35,
        };
        assert!(entry.matches("review"));
        assert!(entry.matches("check"));
        assert!(!entry.matches("docs"));
        assert_eq!(entry.badge(1000), "Live");
        assert_eq!(entry.badge(600_000), "Recent");
        assert_eq!(entry.extension(), ".md");
    }

    #[test]
    fn sorts_and_filters_workspace_entries_by_date_name_type_and_size() {
        let now = 200_000_u64;
        let entries = vec![
            Entry {
                section: Section::Docs,
                path: "docs/zeta.md".into(),
                title: "Zeta Guide".into(),
                size: 1200,
                mtime_ms: 100,
            },
            Entry {
                section: Section::Docs,
                path: "docs/alpha.txt".into(),
                title: "Alpha Notes".into(),
                size: 320,
                mtime_ms: 300,
            },
            Entry {
                section: Section::Docs,
                path: "docs/beta.json".into(),
                title: "Beta Spec".into(),
                size: 2400,
                mtime_ms: 200,
            },
            Entry {
                section: Section::Runs,
                path: ".cboard/runs/live-run.md".into(),
                title: "Live Run".into(),
                size: 500,
                mtime_ms: 190_000,
            },
            Entry {
                section: Section::Runs,
                path: ".cboard/runs/old-run.md".into(),
                title: "Old Run".into(),
                size: 700,
                mtime_ms: 1_000,
            },
        ];

        assert_eq!(
            available_extensions(&entries),
            vec![".json".to_owned(), ".md".to_owned(), ".txt".to_owned()]
        );

        let by_date_desc: Vec<_> = filter_and_sort_entries(
            &entries,
            "",
            Section::Docs,
            DocSectionFilter::All,
            None,
            DocSortBy::Date,
            SortDir::Desc,
            now,
        )
        .into_iter()
        .map(|e| e.title.as_str())
        .collect();
        assert_eq!(by_date_desc, vec!["Alpha Notes", "Beta Spec", "Zeta Guide"]);

        let by_name_asc: Vec<_> = filter_and_sort_entries(
            &entries,
            "",
            Section::Docs,
            DocSectionFilter::Docs,
            None,
            DocSortBy::Name,
            SortDir::Asc,
            now,
        )
        .into_iter()
        .map(|e| e.title.as_str())
        .collect();
        assert_eq!(by_name_asc, vec!["Alpha Notes", "Beta Spec", "Zeta Guide"]);

        let by_type_asc: Vec<_> = filter_and_sort_entries(
            &entries,
            "",
            Section::Docs,
            DocSectionFilter::Docs,
            None,
            DocSortBy::FileType,
            SortDir::Asc,
            now,
        )
        .into_iter()
        .map(|e| e.title.as_str())
        .collect();
        assert_eq!(by_type_asc, vec!["Beta Spec", "Zeta Guide", "Alpha Notes"]);

        let by_size_desc: Vec<_> = filter_and_sort_entries(
            &entries,
            "",
            Section::Docs,
            DocSectionFilter::Docs,
            None,
            DocSortBy::Size,
            SortDir::Desc,
            now,
        )
        .into_iter()
        .map(|e| e.title.as_str())
        .collect();
        assert_eq!(by_size_desc, vec!["Beta Spec", "Zeta Guide", "Alpha Notes"]);

        let only_md: Vec<_> = filter_and_sort_entries(
            &entries,
            "",
            Section::Docs,
            DocSectionFilter::All,
            Some(".md"),
            DocSortBy::Name,
            SortDir::Asc,
            now,
        )
        .into_iter()
        .map(|e| e.path.as_str())
        .collect();
        assert_eq!(only_md, vec!["docs/zeta.md"]);

        let live_runs: Vec<_> = filter_and_sort_entries(
            &entries,
            "",
            Section::Runs,
            DocSectionFilter::Live,
            None,
            DocSortBy::Date,
            SortDir::Desc,
            now,
        )
        .into_iter()
        .map(|e| e.title.as_str())
        .collect();
        assert_eq!(live_runs, vec!["Live Run"]);
    }

    /// A reader on `docs/a.md` (three headings, two links) with `docs/b.md` listed too.
    fn reader_with_two_docs(
        cx: &mut TestAppContext,
    ) -> (gpui_kit::WindowHandle<Root>, Entity<DocsView>) {
        cx.update(gpui_kit::init);
        let holder = std::rc::Rc::new(std::cell::RefCell::new(None));
        let hold = holder.clone();
        let window = cx.open_window(size(px(960.), px(640.)), |window, cx| {
            let view = cx.new(|_| {
                let api = Arc::new(ApiClient::unanswered());
                let mut view = DocsView::empty(api, "test".into());
                let entry = |path: &str| Entry {
                    section: Section::Docs,
                    path: path.into(),
                    title: path.into(),
                    size: 10,
                    mtime_ms: 1,
                };
                view.list = Some(Ok(Listing {
                    truncated: false,
                    entries: vec![entry("docs/a.md"), entry("docs/b.md")],
                }));
                view.selected = Some("docs/a.md".into());
                view.body = Some(Ok(concat!(
                    "# Alpha\nSee [the second part](#second-part) and [B](b.md#deep).\n\n",
                    "## Second part\ntext\n\n## Second part\nagain\n"
                )
                .into()));
                view
            });
            *hold.borrow_mut() = Some(view.clone());
            Root::new(view, window, cx)
        });
        let view = holder.borrow().as_ref().unwrap().clone();
        (window, view)
    }

    #[gpui_kit::test]
    fn headings_get_ids_and_relative_links_navigate_inside_the_app(cx: &mut TestAppContext) {
        let (window, view) = reader_with_two_docs(cx);
        cx.update_window(window.into(), |_, window, cx| {
            window.render_frame(cx);
            // Every heading has an id; repeats are numbered like GitHub's.
            for id in ["alpha", "second-part", "second-part-1"] {
                assert!(
                    window.try_find(format!("docs-heading-{id}")).is_some(),
                    "outline entry {id}"
                );
            }
            assert!(window.try_find("docs-section-2").is_some());
            // An outline click and an in-file anchor both scroll to the section.
            window.click("docs-heading-second-part-1", cx);
            assert_eq!(view.read(cx).last_jump(), Some(2));
            view.update(cx, |v, cx| v.follow_link("#second-part", cx));
            assert_eq!(view.read(cx).last_jump(), Some(1));
            // A heading that is not there says so.
            view.update(cx, |v, cx| v.follow_link("#nope", cx));
            window.render_frame(cx);
            assert!(window.try_find("docs-link-notice").is_some());
            // A relative path to a listed file opens it, remembering the heading to jump to.
            view.update(cx, |v, cx| v.follow_link("b.md#deep", cx));
            assert_eq!(view.read(cx).selected.as_deref(), Some("docs/b.md"));
            assert_eq!(
                view.read(cx).pending_fragment,
                Some(("docs/b.md".to_owned(), "deep".to_owned()))
            );
            // A path that is not listed does not leave the workspace or open anything.
            view.update(cx, |v, cx| v.follow_link("../../etc/passwd", cx));
            assert_eq!(view.read(cx).selected.as_deref(), Some("docs/b.md"));
            window.render_frame(cx);
            assert!(window.try_find("docs-link-notice").is_some());
        })
        .unwrap();
    }

    #[gpui_kit::test]
    fn graph_pointers_show_how_many_nodes_cite_the_open_file(cx: &mut TestAppContext) {
        let (window, view) = reader_with_two_docs(cx);
        cx.update_window(window.into(), |_, window, cx| {
            window.render_frame(cx);
            assert_eq!(
                view.read(cx).pointer_count(),
                None,
                "nothing is shown before the read"
            );
            assert!(window.try_find("docs-inbound").is_none());
            view.update(cx, |v, cx| {
                v.pointers = Some(HashMap::from([("docs/a.md".to_owned(), 3)]));
                cx.notify();
            });
            window.render_frame(cx);
            assert_eq!(view.read(cx).pointer_count(), Some(3));
            assert!(window.try_find("docs-pointers").is_some());
            assert!(window.try_find("docs-inbound").is_some());
            assert!(
                window.try_find("docs-jump").is_none(),
                "no outbound node in this file"
            );
        })
        .unwrap();
    }

    #[gpui_kit::test]
    fn rendered_run_jumps_to_node(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        let jumped = std::rc::Rc::new(std::cell::RefCell::new(String::new()));
        let result = jumped.clone();
        let view_holder = std::rc::Rc::new(std::cell::RefCell::new(None));
        let holder_clone = view_holder.clone();
        let window = cx.open_window(size(px(960.), px(640.)), |window, cx| {
            let view = cx.new(|_| {
                let api = Arc::new(ApiClient::unanswered());
                let mut view = DocsView::empty(api, "test".into());
                let path = ".cboard/runs/check.md".to_string();
                let entry = Entry {
                    section: Section::Runs,
                    path: path.clone(),
                    title: "Check".into(),
                    size: 42,
                    mtime_ms: 1,
                };
                view.list = Some(Ok(Listing {
                    truncated: false,
                    entries: vec![entry],
                }));
                view.selected = Some(path);
                let body = concat!(
                    "# Check\nnode_id: 019a4000-0000-7000-8000-000000000013\n\n",
                    "- [link](https://example.org)\n\n|a|b|\n|-|-|\n|1|2|\n\n```\nok\n```"
                );
                view.body = Some(Ok(body.into()));
                view
            });
            *holder_clone.borrow_mut() = Some(view.clone());
            cx.subscribe(&view, move |_, _, event: &JumpToNode, _| {
                *result.borrow_mut() = event.0.clone();
            })
            .detach();
            Root::new(view, window, cx)
        });
        cx.update_window(window.into(), |_, window, cx| {
            window.render_frame(cx);
            for mode in [AppThemeMode::Light, AppThemeMode::AshDark] {
                crate::theme::apply_theme(mode, Some(window), cx);
                window.render_frame(cx);
                assert_eq!(Theme::global(cx).is_dark(), mode.is_dark());
            }
            assert!(window.try_find("docs-refresh").is_some());
            assert!(window.try_find("docs-filter-runs").is_some());
            assert!(window.try_find("docs-sort-select").is_some());
            assert!(window.try_find("docs-filter-ext").is_some());
            assert!(window.try_find("docs-sort-dir").is_some());
            assert!(window.try_find("resize-left-rail").is_some());

            window.click("docs-filter-docs", cx);
            window.render_frame(cx);
            assert!(window.try_find("docs-row-.cboard/runs/check.md").is_none());

            window.click("docs-filter-all", cx);
            window.render_frame(cx);
            assert!(window.try_find("docs-row-.cboard/runs/check.md").is_some());

            let view_entity = view_holder.borrow().as_ref().unwrap().clone();
            window.click("docs-sort-dir", cx);
            window.render_frame(cx);
            assert_eq!(view_entity.read(cx).sort_dir, SortDir::Asc);

            let ext_size_before = window.find("docs-filter-ext").bounds().size;
            window.click("docs-filter-ext", cx);
            window.render_frame(cx);
            assert_eq!(view_entity.read(cx).ext_filter.as_deref(), Some(".md"));
            assert_eq!(
                window.find("docs-filter-ext").bounds().size,
                ext_size_before
            );

            window.click("docs-refresh", cx);
            assert!(view_entity.read(cx).is_refresh_spinning());

            view_entity.update(cx, |v, cx| v.set_sidebar(false, 280.0, cx));
            window.render_frame(cx);
            assert!(window.try_find("docs-list").is_none());
            assert!(window.try_find("resize-left-rail").is_none());

            view_entity.update(cx, |v, cx| v.set_sidebar(true, 300.0, cx));
            window.render_frame(cx);
            assert!(window.try_find("docs-list").is_some());
            assert!(window.try_find("resize-left-rail").is_some());

            window.click("docs-jump", cx);
        })
        .unwrap();
        assert_eq!(
            jumped.borrow().as_str(),
            "019a4000-0000-7000-8000-000000000013"
        );
    }

    #[gpui_kit::test]
    fn open_path_missing_from_listing_keeps_selected_target(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        let mut view_entity = None;
        let window = cx.open_window(size(px(800.), px(600.)), |window, cx| {
            let api = Arc::new(ApiClient::unanswered());
            let view = cx.new(|cx| {
                let mut v = DocsView::new_unloaded(api, "proj".into());
                v.open_path("docs/missing.md".into(), cx);
                v
            });
            view_entity = Some(view.clone());
            Root::new(view, window, cx)
        });
        let view_entity = view_entity.unwrap();
        cx.update_window(window.into(), |_, _, cx| {
            view_entity.update(cx, |v, _| {
                // Simulate listing finishing without docs/missing.md while selected is directly opened.
                let previous = v.current().map(|e| (e.mtime_ms, e.size));
                v.list = Some(Ok(Listing {
                    entries: vec![],
                    truncated: false,
                }));
                assert!(previous.is_none());
                assert!(v.current().is_none());
                assert_eq!(v.selected.as_deref(), Some("docs/missing.md"));
            });
        })
        .unwrap();
    }
}
