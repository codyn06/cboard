//! The palette's rows: the commands, then what the open project holds (#431).

use super::{CboardApp, Destination};
use crate::{
    model::{build_commands, filter_commands},
    palette_search::{child_index, fetch, SearchStatus, MIN_CHARS},
};
use gpui_kit::{Context, Task, Window};
use std::{sync::Arc, time::Duration};

/// How long the typing pauses before a search.
const PAUSE: Duration = Duration::from_millis(150);

#[derive(Default)]
pub(super) struct PaletteSearch {
    project: Option<String>,
    query: String,
    status: SearchStatus,
    /// Replaced by a newer query, which drops the older one's reply.
    _task: Option<Task<()>>,
}

static OFF: SearchStatus = SearchStatus::Off;

impl CboardApp {
    /// Searches for the palette's text, unless that is what is shown.
    pub(super) fn search_palette(&mut self, cx: &mut Context<Self>) {
        let query = self.palette_query.trim().to_owned();
        let target = self.api.clone().zip(self.active_project_id.clone());
        let Some((api, project)) = target.filter(|_| query.chars().count() >= MIN_CHARS) else {
            self.palette_search = PaletteSearch::default();
            return;
        };
        let same = self.palette_search.project.as_ref() == Some(&project)
            && self.palette_search.query == query;
        if same {
            return;
        }
        let task = cx.spawn({
            let (project, query) = (project.clone(), query.clone());
            async move |this, cx| {
                cx.background_executor().timer(PAUSE).await;
                let asked = Arc::clone(&api);
                let request =
                    api.spawn_future(async move { fetch(&asked, &project, &query).await });
                let Some(request) = request else { return };
                let reply = request.await.unwrap_or_else(|e| Err(e.to_string()));
                let _ = this.update(cx, |app, cx| {
                    app.palette_search.status = match reply {
                        Ok(hits) => SearchStatus::Done(hits),
                        Err(e) => SearchStatus::Failed(e),
                    };
                    cx.notify();
                });
            }
        });
        self.palette_search = PaletteSearch {
            project: Some(project),
            query,
            status: SearchStatus::Searching,
            _task: Some(task),
        };
    }

    pub(super) fn reset_palette_search(&mut self) {
        self.palette_search = PaletteSearch::default();
    }

    /// Nothing of a project that is no longer open.
    pub(super) fn palette_results(&self) -> &SearchStatus {
        if self.palette_search.project == self.active_project_id {
            &self.palette_search.status
        } else {
            &OFF
        }
    }

    fn palette_command_count(&self) -> usize {
        let all = build_commands(
            &self.projects,
            self.active_project_id.is_some(),
            self.theme_mode.is_dark(),
        );
        filter_commands(&all, &self.palette_query).len()
    }

    pub(super) fn palette_row_count(&self) -> usize {
        self.palette_command_count() + self.palette_results().hits().len()
    }

    pub(super) fn scroll_to_palette_row(&self) {
        let commands = self.palette_command_count();
        let child = match self.palette_index.checked_sub(commands) {
            Some(hit) => child_index(commands, self.palette_results().hits(), hit),
            None => self.palette_index,
        };
        self.palette_scroll.scroll_to_item(child);
    }

    /// Enter below the commands.
    pub(super) fn activate_search_hit(&mut self, cx: &mut Context<Self>) {
        let hits = self.palette_results().hits();
        let index = self
            .palette_index
            .saturating_sub(self.palette_command_count());
        let Some(hit) = hits.get(index.min(hits.len().saturating_sub(1))) else {
            return;
        };
        self.open_search_hit(hit.destination(), None, cx);
    }

    pub(crate) fn open_search_hit(
        &mut self,
        place: Destination,
        window: Option<&mut Window>,
        cx: &mut Context<Self>,
    ) {
        self.palette_open = false;
        if let Some(window) = window {
            self.focus_handle.focus(window, cx);
        }
        self.open_destination(place, cx);
        cx.notify();
    }
}
