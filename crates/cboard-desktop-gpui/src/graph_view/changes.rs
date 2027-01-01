//! The Graph tab's "Changes" button and panel: what agents changed, newest first (#433).

use super::GraphView;
use crate::{
    api::{percent_encode_component, AbortOnDrop, ApiClient},
    theme::Palette,
};
use cboard_core::time::Timestamp;
use gpui_kit::{
    component::{
        button::{Button, ButtonVariants as _},
        Sizable as _,
    },
    div,
    prelude::FluentBuilder as _,
    px, AnyElement, Context, EventEmitter, FontWeight, InteractiveElement as _, IntoElement,
    MouseButton, ParentElement as _, StatefulInteractiveElement as _, Styled as _,
    TestSupportExt as _,
};
use serde::Deserialize;

/// The graph revision of a project that counts as seen: to be saved.
pub struct GraphSeen {
    pub project: String,
    pub revision: i64,
}
impl EventEmitter<GraphSeen> for GraphView {}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ChangesPage {
    revision: i64,
    items: Vec<Entry>,
    next_cursor: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Entry {
    revision: i64,
    created_at: String,
    by: Option<String>,
    code_sync: bool,
    total: i64,
    more: i64,
    nodes: Vec<ChangedNode>,
}

#[derive(Debug, Clone, Deserialize)]
struct ChangedNode {
    id: String,
    #[serde(rename = "type")]
    node_type: String,
    title: String,
    status: Option<String>,
    change: String,
    reason: Option<String>,
}

impl ApiClient {
    pub(crate) async fn graph_changes(
        &self,
        project: &str,
        cursor: Option<&str>,
    ) -> Result<ChangesPage, String> {
        let cursor = cursor.map_or_else(String::new, |c| {
            format!("?cursor={}", percent_encode_component(c))
        });
        self.send_get(&format!("/v1/graph/projects/{project}/changes{cursor}"))
            .await
    }
}

#[derive(Default)]
pub(crate) struct Changes {
    open: bool,
    /// The last graph revision seen; none before the first visit.
    seen: Option<i64>,
    /// `seen` as it was when the panel opened: what is marked new while it is read.
    baseline: Option<i64>,
    entries: Vec<Entry>,
    next: Option<String>,
    /// The graph revision the list was read at; none until the first read.
    revision: Option<i64>,
    loading: bool,
    error: Option<String>,
    more_error: Option<String>,
    job: Option<AbortOnDrop>,
    more_job: Option<AbortOnDrop>,
}

impl Changes {
    /// A newer first page replaces what it covers; older pages already loaded stay.
    fn merge(&mut self, page: ChangesPage) {
        let oldest = page.items.last().map(|e| e.revision);
        let overlaps = oldest.is_some_and(|o| self.entries.iter().any(|e| e.revision >= o));
        match (overlaps && page.next_cursor.is_some(), oldest) {
            (true, Some(oldest)) if self.entries.iter().any(|e| e.revision < oldest) => {
                let older: Vec<_> = self
                    .entries
                    .drain(..)
                    .filter(|e| e.revision < oldest)
                    .collect();
                self.entries = page.items;
                self.entries.extend(older);
            }
            _ => {
                self.entries = page.items;
                self.next = page.next_cursor;
            }
        }
        self.revision = Some(page.revision);
    }

    fn new_since(&self, entry: &Entry) -> bool {
        let since = if self.open { self.baseline } else { self.seen };
        since.is_some_and(|s| entry.revision > s)
    }

    fn badge(&self) -> Option<String> {
        let new = self.entries.iter().filter(|e| self.new_since(e)).count();
        let and_more = if new == self.entries.len() && self.next.is_some() {
            "+"
        } else {
            ""
        };
        (new > 0).then(|| format!("{new}{and_more}"))
    }
}

/// "5 min ago". An unreadable time is shown as it is.
fn ago(created: &str, now_ms: i64) -> String {
    let Ok(at) = Timestamp::parse(created) else {
        return created.to_owned();
    };
    let minutes = now_ms.saturating_sub(at.unix_ms()) / 60_000;
    match minutes {
        i64::MIN..=0 => "just now".into(),
        1..=59 => format!("{minutes} min ago"),
        60..=1439 => format!("{} h ago", minutes / 60),
        _ => format!("{} d ago", minutes / 1440),
    }
}

impl GraphView {
    pub(crate) fn set_seen(&mut self, seen: Option<i64>) {
        self.changes.seen = seen;
    }

    /// Called after each look at the graph: reads the list again when the revision moved.
    pub(super) fn sync_changes(&mut self, cx: &mut Context<Self>) {
        if !self.loaded {
            return;
        }
        let head = self.snapshot.revision;
        if self.changes.seen.is_none() {
            // The first visit: nothing is new, and this is where new starts.
            self.mark_seen(head, cx);
        }
        if self.changes.revision != Some(head) && !self.changes.loading {
            self.read_changes(cx);
        }
    }

    fn mark_seen(&mut self, revision: i64, cx: &mut Context<Self>) {
        if self.changes.seen != Some(revision) {
            self.changes.seen = Some(revision);
            cx.emit(GraphSeen {
                project: self.project.clone(),
                revision,
            });
        }
    }

    fn read_changes(&mut self, cx: &mut Context<Self>) {
        let (api, project) = (self.api.clone(), self.project.clone());
        let Some(job) = self
            .api
            .spawn_future(async move { api.graph_changes(&project, None).await })
        else {
            return;
        };
        self.changes.job = Some(AbortOnDrop(job.abort_handle()));
        self.changes.loading = true;
        self.changes.error = None;
        cx.spawn(async move |this, cx| {
            let result = job.await.map_err(|e| e.to_string()).and_then(|r| r);
            let _ = this.update(cx, |v, cx| {
                v.changes.loading = false;
                match result {
                    Ok(page) => {
                        let revision = page.revision;
                        v.changes.merge(page);
                        // What is in front of the reader counts as seen.
                        if v.changes.open {
                            v.mark_seen(revision, cx);
                        }
                    }
                    Err(e) => v.changes.error = Some(e),
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn read_older_changes(&mut self, cx: &mut Context<Self>) {
        let Some(cursor) = self.changes.next.clone() else {
            return;
        };
        let (api, project) = (self.api.clone(), self.project.clone());
        let asked = cursor.clone();
        let Some(job) = self
            .api
            .spawn_future(async move { api.graph_changes(&project, Some(&asked)).await })
        else {
            return;
        };
        self.changes.more_job = Some(AbortOnDrop(job.abort_handle()));
        self.changes.more_error = None;
        cx.spawn(async move |this, cx| {
            let result = job.await.map_err(|e| e.to_string()).and_then(|r| r);
            let _ = this.update(cx, |v, cx| {
                v.changes.more_job = None;
                // The list may have been replaced meanwhile.
                if v.changes.next.as_ref() != Some(&cursor) {
                    return;
                }
                match result {
                    Ok(page) => {
                        v.changes.entries.extend(page.items);
                        v.changes.next = page.next_cursor;
                    }
                    Err(e) => v.changes.more_error = Some(e),
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn open_changes(&mut self, narrow: bool, cx: &mut Context<Self>) {
        self.changes.open = true;
        self.changes.baseline = self.changes.seen;
        cx.emit(super::GraphSheetWanted::Close);
        if narrow {
            self.drawer_open = false;
        }
        match self.changes.revision {
            Some(revision) if self.changes.error.is_none() => self.mark_seen(revision, cx),
            _ if !self.changes.loading => self.read_changes(cx),
            _ => {}
        }
        cx.notify();
    }

    /// True when the panel was open.
    pub(super) fn close_changes(&mut self, cx: &mut Context<Self>) -> bool {
        let open = std::mem::take(&mut self.changes.open);
        if open {
            cx.notify();
        }
        open
    }

    /// The button at the top of the stage, and the panel under it.
    pub(super) fn render_changes(
        &self,
        narrow: bool,
        p: Palette,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let open = self.changes.open;
        let button = div()
            .absolute()
            .top(px(16.))
            .left(px(16.))
            .flex()
            .items_center()
            .gap(px(6.))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .child(
                Button::new("graph-changes-open")
                    .small()
                    .outline()
                    .bg(p.surface)
                    .map(|b| crate::touch_input::sized(b, self.phone))
                    .label("Changes")
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if !this.close_changes(cx) {
                            this.open_changes(narrow, cx);
                        }
                    })),
            )
            .when_some(self.changes.badge().filter(|_| !open), |el, count| {
                el.child(
                    div()
                        .id("graph-changes-badge")
                        .test_support()
                        .px(px(7.))
                        .rounded_full()
                        .bg(p.accent)
                        .text_color(p.on_accent)
                        .text_size(self.small(11.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(count),
                )
            })
            .into_any_element();
        if !open {
            return vec![button];
        }
        vec![button, self.render_changes_panel(narrow, p, cx)]
    }

    fn render_changes_panel(&self, narrow: bool, p: Palette, cx: &mut Context<Self>) -> AnyElement {
        let stage_w = self.plot.read(cx).viewport_width();
        let stage_h = self.plot.read(cx).viewport_height();
        let width = if stage_w > 0. {
            (stage_w - 32.).clamp(200., 340.)
        } else {
            340.
        };
        // Clear of the revision chip and the zoom buttons below.
        let height = if stage_h > 0. {
            (stage_h - if self.phone { 168. } else { 156. }).max(160.)
        } else {
            480.
        };
        let note = |id: &'static str, text: String, color| {
            div()
                .id(id)
                .test_support()
                .p(px(12.))
                .text_size(px(12.5))
                .text_color(color)
                .child(text)
        };
        let mut body = div()
            .id("graph-changes-list")
            .test_support()
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .flex()
            .flex_col();
        let graph_error = self.error.clone().filter(|_| !self.loaded);
        if let Some(error) = self.changes.error.clone().or(graph_error) {
            body = body
                .child(note(
                    "graph-changes-error",
                    format!("Could not load changes. {error}"),
                    p.danger,
                ))
                .child(
                    div().px(px(12.)).pb(px(8.)).child(
                        Button::new("graph-changes-retry")
                            .small()
                            .outline()
                            .label("Try again")
                            .on_click(cx.listener(|this, _, _, cx| {
                                if this.loaded {
                                    this.read_changes(cx);
                                } else {
                                    this.refresh(cx);
                                }
                            })),
                    ),
                );
        }
        if self.changes.revision.is_none() {
            if self.changes.error.is_none() && (self.loaded || self.error.is_none()) {
                body = body.child(note(
                    "graph-changes-loading",
                    "Loading changes…".into(),
                    p.text_2,
                ));
            }
        } else if self.changes.entries.is_empty() {
            body = body.child(note(
                "graph-changes-empty",
                "No changes yet. They appear here when an agent writes to the graph.".into(),
                p.text_2,
            ));
        }

        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_millis() as i64);
        let mut row = 0usize;
        for (i, entry) in self.changes.entries.iter().enumerate() {
            let who = entry.by.as_deref().unwrap_or("Agent");
            let mut head = format!("{} · {who}", ago(&entry.created_at, now));
            if entry.code_sync {
                head.push_str(&format!(" · Code sync, {} nodes", entry.total));
            }
            let mut block = div()
                .id(("graph-change", i))
                .test_support()
                .flex_none()
                .p(px(8.))
                .border_b_1()
                .border_color(p.border)
                .flex()
                .flex_col()
                .gap(px(2.))
                .child(
                    div()
                        .px(px(4.))
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap(px(6.))
                        .text_size(self.small(11.))
                        .text_color(p.text_2)
                        .child(div().min_w_0().truncate().child(head))
                        .when(self.changes.new_since(entry), |el| {
                            el.child(
                                div()
                                    .id(("graph-change-new", i))
                                    .test_support()
                                    .flex_none()
                                    .px(px(6.))
                                    .rounded_full()
                                    .bg(p.accent_soft)
                                    .text_color(p.accent_text)
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .child("New"),
                            )
                        }),
                );
            for node in &entry.nodes {
                let mut what = format!("{} · {}", node.node_type.replace('_', " "), node.change);
                if let Some(status) = &node.status {
                    what.push_str(&format!(" · {status}"));
                }
                let id = node.id.clone();
                block = block.child(
                    Button::new(("graph-change-node", row))
                        .ghost()
                        .w_full()
                        .h_auto()
                        .py(px(4.))
                        .px(px(4.))
                        .justify_start()
                        .child(
                            div()
                                .w(px(width - 40.))
                                .flex()
                                .flex_col()
                                .items_start()
                                .child(
                                    div()
                                        .w_full()
                                        .truncate()
                                        .text_size(px(12.5))
                                        .text_color(p.text)
                                        .child(node.title.clone()),
                                )
                                .child(
                                    div()
                                        .w_full()
                                        .truncate()
                                        .text_size(self.small(11.))
                                        .text_color(p.text_3)
                                        .child(what),
                                )
                                .when_some(node.reason.clone(), |el, reason| {
                                    el.child(
                                        div()
                                            .w_full()
                                            .whitespace_normal()
                                            .line_clamp(3)
                                            .text_size(self.small(11.5))
                                            .text_color(p.text_2)
                                            .child(format!("Why: {reason}")),
                                    )
                                }),
                        )
                        .on_click(cx.listener(move |this, _, _, cx| {
                            // A narrow window has no room for both the panel and the node.
                            if narrow {
                                this.close_changes(cx);
                            }
                            this.jump(id.clone(), cx);
                        })),
                );
                row += 1;
            }
            if entry.more > 0 && !entry.nodes.is_empty() {
                block = block.child(
                    div()
                        .px(px(4.))
                        .text_size(self.small(11.))
                        .text_color(p.text_3)
                        .child(format!("and {} more", entry.more)),
                );
            }
            body = body.child(block);
        }
        if let Some(error) = &self.changes.more_error {
            body = body.child(note("graph-changes-more-error", error.clone(), p.danger));
        }
        if self.changes.next.is_some() {
            body = body.child(
                div().p(px(8.)).flex_none().child(
                    Button::new("graph-changes-more")
                        .small()
                        .outline()
                        .w_full()
                        .label(if self.changes.more_job.is_some() {
                            "Loading…"
                        } else {
                            "Load more"
                        })
                        .on_click(cx.listener(|this, _, _, cx| {
                            if this.changes.more_job.is_none() {
                                this.read_older_changes(cx);
                            }
                        })),
                ),
            );
        }

        div()
            .id("graph-changes")
            .test_support()
            .absolute()
            .top(px(if self.phone { 68. } else { 56. }))
            .left(px(16.))
            .w(px(width))
            .max_h(px(height))
            .flex()
            .flex_col()
            .occlude()
            .rounded(px(10.))
            .bg(p.surface)
            .border_1()
            .border_color(p.border_strong)
            .shadow_lg()
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_mouse_down(MouseButton::Middle, |_, _, cx| cx.stop_propagation())
            .on_scroll(|_, _, cx| cx.stop_propagation())
            .child(
                div()
                    .px(px(12.))
                    .py(px(8.))
                    .border_b_1()
                    .border_color(p.border)
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .text_size(px(13.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .child("Recent changes"),
                    )
                    .child(
                        Button::new("graph-changes-close")
                            .xsmall()
                            .ghost()
                            .map(|b| crate::touch_input::sized(b, self.phone))
                            .label("Close")
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.close_changes(cx);
                            })),
                    ),
            )
            .child(body)
            .into_any_element()
    }
}

#[cfg(test)]
#[path = "changes_tests.rs"]
mod tests;
