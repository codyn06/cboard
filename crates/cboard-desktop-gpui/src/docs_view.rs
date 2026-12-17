use crate::{
    api::{AbortOnDrop, ApiClient},
    markdown::markdown,
    theme::{palette, AppThemeMode},
};
use gpui_kit::{
    component::{
        input::{Input, InputEvent, InputState},
        theme::Theme,
    },
    div, px, AppContext as _, Context, Entity, EventEmitter, InteractiveElement as _, IntoElement,
    ParentElement as _, Render, StatefulInteractiveElement as _, Styled as _, Task,
    TestSupportExt as _, Window,
};
use serde::Deserialize;
use std::{
    sync::Arc,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

pub struct JumpToNode(pub String);
impl EventEmitter<JumpToNode> for DocsView {}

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

    // The workspace API exposes activity timestamps, not process state.
    fn badge(&self, now: u64) -> &'static str {
        if self.section == Section::Docs {
            "MD"
        } else if self.mtime_ms > 0 && now.abs_diff(self.mtime_ms) < 120_000 {
            "Live"
        } else {
            "Recent"
        }
    }
}

#[derive(Deserialize)]
pub(crate) struct Listing {
    entries: Vec<Entry>,
    truncated: bool,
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

pub struct DocsView {
    refresh_error: Option<String>,
    file_warning: Option<String>,
    api: Arc<ApiClient>,
    project: String,
    input: Option<Entity<InputState>>,
    query: String,
    list: Option<Result<Listing, String>>,
    selected: Option<String>,
    body: Option<Result<String, String>>,
    reading: Option<Task<()>>,
    listing: Option<Task<()>>,
}

impl DocsView {
    fn empty(api: Arc<ApiClient>, project: String) -> Self {
        Self {
            api,
            project,
            input: None,
            query: String::new(),
            list: None,
            refresh_error: None,
            file_warning: None,
            selected: None,
            body: None,
            reading: None,
            listing: None,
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

    fn received(&mut self, result: Result<String, crate::api::ReadError>) {
        self.file_warning = None;
        match result {
            Err(err) if err.transient && matches!(self.body, Some(Ok(_))) => {
                self.file_warning = Some(err.message)
            }
            other => self.body = Some(other.map_err(|e| e.message)),
        }
    }
    fn open(&mut self, path: String, cx: &mut Context<Self>) {
        if self.selected.as_ref() != Some(&path) {
            self.body = None;
            self.file_warning = None;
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
                cx.notify();
            });
        }));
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
        let input = self.input.get_or_insert_with(|| {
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
        });
        let mut sidebar = div()
            .flex()
            .flex_col()
            .w(px(280.))
            .max_w_full()
            .h_full()
            .bg(p.surface_sidebar)
            .border_r_1()
            .border_color(p.border)
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .p_3()
                    .child("Workspace Docs")
                    .child(
                        div()
                            .id("docs-refresh")
                            .test_support()
                            .cursor_pointer()
                            .text_color(p.accent_text)
                            .child(if self.listing.is_some() {
                                "Refreshing…"
                            } else {
                                "Refresh"
                            })
                            .on_click(cx.listener(|view, _, _, cx| view.refresh(cx))),
                    ),
            )
            .child(
                div().px_3().child(
                    Input::new(input)
                        .id("docs-search")
                        .aria_label("Search documents and runs"),
                ),
            );
        let mut rows = div()
            .id("docs-list")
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
                    let entries: Vec<_> = list
                        .entries
                        .iter()
                        .filter(|e| e.section == section && e.matches(&self.query))
                        .collect();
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
                            if self.query.is_empty() {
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
                                        .child(div().flex_1().min_w_0().truncate().child(
                                            if entry.title.is_empty() {
                                                path.rsplit('/')
                                                    .next()
                                                    .unwrap_or_default()
                                                    .to_owned()
                                            } else {
                                                entry.title.clone()
                                            },
                                        ))
                                        .child(
                                            div()
                                                .rounded_sm()
                                                .px_1()
                                                .text_xs()
                                                .bg(p.surface_3)
                                                .text_color(if badge == "Live" {
                                                    p.live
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
                                        .child(path.clone()),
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
            let mut header = div()
                .p_3()
                .border_b_1()
                .border_color(p.border)
                .child(entry.path.clone())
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
                .p_4();
            match &self.body {
                None => output = output.child("Loading file…"),
                Some(Err(err)) => {
                    output = output.child(div().text_color(p.danger).child(err.clone()))
                }
                Some(Ok(text)) => {
                    if entry.section == Section::Runs {
                        if let Some(status) = run_status(text) {
                            header = header.child(
                                div()
                                    .text_sm()
                                    .text_color(p.accent_text)
                                    .child(format!("Status · {status}")),
                            );
                        }
                    }
                    if let Some(node) = linked_node(text, &self.project).map(str::to_owned) {
                        header = header.child(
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
                    if entry.section == Section::Runs {
                        output =
                            output.child(div().pb_2().text_color(p.text_2).child("Run output"));
                    }
                    output = output.child(markdown(text, cx));
                }
            }
            reader = reader.child(header).child(output);
        } else {
            reader = reader
                .items_center()
                .justify_center()
                .text_color(p.text_2)
                .child("Select a document or run to read it here.");
        }
        div()
            .size_full()
            .flex()
            .overflow_hidden()
            .text_sm()
            .text_color(p.text)
            .child(sidebar)
            .child(reader)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui_kit::{base::Root, size, test::TestWindowExt, TestAppContext};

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
                    api.fetch_workspace_file(&project, &e.path).await.unwrap(),
                    "# Guide"
                );
            }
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
        let api = Arc::new(ApiClient::new("http://127.0.0.1:1").unwrap());
        let mut view = DocsView::empty(api, "demo".into());
        view.received(Ok("previous".into()));
        view.received(Err(crate::api::ReadError::temporary("unavailable".into())));
        assert!(view.file_warning.is_some());
        assert_eq!(view.body.as_ref().unwrap().as_deref(), Ok("previous"));
        view.received(Ok("current".into()));
        assert!(view.file_warning.is_none());
        assert_eq!(view.body.unwrap().unwrap(), "current");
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
    }

    #[gpui_kit::test]
    fn rendered_run_jumps_to_node(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        let jumped = std::rc::Rc::new(std::cell::RefCell::new(String::new()));
        let result = jumped.clone();
        let window = cx.open_window(size(px(960.), px(640.)), |window, cx| {
            let view = cx.new(|_| {
                let api = Arc::new(ApiClient::new("http://127.0.0.1:1").unwrap());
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
            window.click("docs-jump", cx);
        })
        .unwrap();
        assert_eq!(
            jumped.borrow().as_str(),
            "019a4000-0000-7000-8000-000000000013"
        );
    }
}
