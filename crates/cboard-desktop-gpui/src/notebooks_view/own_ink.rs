//! Which changes the held notebook already shows, so that they are not read again (#454).

use super::*;
use crate::{
    api::{percent_encode_component, ApiClient},
    notebooks_model::apply_ink::apply_ink,
};
use cboard_core::undo::CreatedNode;

#[cfg(test)]
mod tests;

/// The scene's numbers (#453) as far as this view knows them.
#[derive(Default)]
pub(super) struct Seen {
    /// The open notebook and the revision its held scene covers.
    pages: Option<(String, u64)>,
    /// The revision the notebook list covers.
    list: Option<u64>,
    /// The newest revision heard of: a read begun now covers it.
    known: Option<u64>,
    /// `known` when the latest list read and page read began: what a read under way will cover.
    list_at: Option<u64>,
    pages_at: Option<u64>,
    /// Own ink answered before an earlier own write was: it waits for that answer.
    early: Vec<Early>,
}

struct Early {
    notebook: String,
    previous: u64,
    revision: u64,
    sent: Value,
    created: Vec<CreatedNode>,
}

impl Seen {
    /// The waiting answer that follows revision `at`; drops those that `at` already covers.
    fn next_early(&mut self, notebook: &str, at: u64) -> Option<Early> {
        self.early
            .retain(|e| e.notebook == notebook && e.previous >= at);
        let i = self.early.iter().position(|e| e.previous == at)?;
        Some(self.early.swap_remove(i))
    }

    pub(super) fn pages_read_starts(&mut self) {
        self.pages_at = self.known;
    }

    pub(super) fn pages_applied(&mut self, notebook: &str, revision: Option<u64>) {
        self.pages = revision.map(|r| (notebook.to_owned(), r));
        self.known = self.known.max(revision);
    }

    pub(super) fn list_read_starts(&mut self) {
        self.list_at = self.known;
    }

    pub(super) fn list_applied(&mut self, revision: Option<u64>) {
        self.list = revision;
        self.known = self.known.max(revision);
    }
}

#[derive(serde::Deserialize)]
struct Stamped {
    nodes: Vec<cboard_notes::model::SceneNode>,
    #[serde(default)]
    truncated: bool,
    #[serde(default)]
    canvases: Vec<String>,
    #[serde(default)]
    designs: Vec<String>,
    #[serde(default)]
    design_pages: Vec<cboard_notes::model::DesignPage>,
    #[serde(default)]
    revision: Option<u64>,
}

/// [`ApiClient::fetch_notes_scene`] of one notebook, with the revision the read has seen.
pub(super) async fn read_pages(
    api: &ApiClient,
    project: &str,
    notebook: &str,
) -> Result<(SceneResponse, Option<u64>), String> {
    let path = format!(
        "/v1/projects/{}/scene?root={}",
        percent_encode_component(project),
        percent_encode_component(notebook)
    );
    let r: Stamped = api.send_get(&path).await?;
    let scene = SceneResponse {
        nodes: r.nodes,
        truncated: r.truncated,
        canvases: r.canvases,
        designs: r.designs,
        design_pages: r.design_pages,
    };
    Ok((scene, r.revision))
}

/// The notebook list, with a revision it is not older than. The list's own reply has none, so
/// the page lists, which read no content either, are asked first.
pub(super) async fn read_list(
    api: &ApiClient,
    project: &str,
) -> Result<(SceneResponse, Option<u64>), String> {
    #[derive(serde::Deserialize)]
    struct Numbered {
        #[serde(default)]
        revision: Option<u64>,
    }
    let path = format!(
        "/v1/projects/{}/scene/pages",
        percent_encode_component(project)
    );
    let at: Numbered = api.send_get(&path).await?;
    Ok((api.fetch_notebook_list(project).await?, at.revision))
}

impl NotebooksView {
    /// The server says the project changed, up to `revision`.
    pub fn changed(&mut self, revision: Option<u64>, cx: &mut Context<Self>) {
        let Some(r) = revision else {
            self.refresh(cx);
            return;
        };
        self.seen.known = self.seen.known.max(revision);
        // While a write is under way this may be what announces it: looked at again once answered.
        if self.writes_in_flight == 0 && !self.covered(r) {
            self.refresh(cx);
        }
    }

    /// Whether what is held, or a read under way, includes revision `r`.
    fn covered(&self, r: u64) -> bool {
        // A list read is followed by a page read, and both begin after what it was stamped with.
        if self.refresh_again || (self.list_task.is_some() && self.seen.list_at >= Some(r)) {
            return true;
        }
        let pages = self.state.selection.notebook.as_ref().is_none_or(|open| {
            matches!(&self.seen.pages, Some((nb, at)) if nb == open && *at >= r)
                || (self.pages_task.is_some() && self.seen.pages_at >= Some(r))
        });
        pages && self.seen.list >= Some(r)
    }

    /// Reads if anything heard of is still not held: a `changed` that came while a write was
    /// under way, even one whose own read has since failed.
    pub(super) fn after_writes(&mut self, cx: &mut Context<Self>) {
        if self.seen.known.is_some() {
            self.changed(self.seen.known, cx);
        }
    }

    /// The connection came back: the server may have started again, so read.
    pub fn reconnected(&mut self, cx: &mut Context<Self>) {
        self.seen = Seen::default();
        // A read begun before may answer with the older numbers.
        if self.list_task.take().is_some() {
            self.list_gen += 1;
            self.refresh_again = false;
        }
        if self.pages_task.take().is_some() {
            self.pages_gen += 1;
        }
        self.refresh(cx);
    }

    /// Takes an answered write into the held scene when that is provably what a read would bring:
    /// nobody else wrote since what is held, no read is under way, and the ops are ink whose
    /// effect on those rows is known. Writes run side by side, so an answer that comes before an
    /// earlier write's waits for it. `false` means: read.
    pub(super) fn apply_own(
        &mut self,
        sent: &Value,
        created: &[CreatedNode],
        revisions: Option<(u64, u64)>,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some((previous, revision)) = revisions else {
            return false;
        };
        let Some(nb) = self.state.selection.notebook.clone() else {
            return false;
        };
        let held = match &self.seen.pages {
            Some((n, at)) if *n == nb => *at,
            _ => return false,
        };
        let reading = self.list_task.is_some() || self.pages_task.is_some() || self.refresh_again;
        if reading || (self.documents && (self.ed.busy() || self.ed.dirty)) {
            return false;
        }
        if previous > held && self.writes_in_flight > 0 {
            // If the missing change is somebody else's, `after_writes` reads.
            self.seen.known = self.seen.known.max(Some(revision));
            self.seen.early.push(Early {
                notebook: nb,
                previous,
                revision,
                sent: sent.clone(),
                created: created.to_vec(),
            });
            return true;
        }
        if previous != held {
            return false;
        }
        let Some(mut scene) = self.state.scene.take() else {
            return false;
        };
        if !apply_ink(&mut scene, sent, created) {
            self.state.scene = Some(scene);
            return false;
        }
        let mut revision = revision;
        while let Some(next) = self.seen.next_early(&nb, revision) {
            if !apply_ink(&mut scene, &next.sent, &next.created) {
                break;
            }
            revision = next.revision;
        }
        // The same path as a read from here on.
        self.state.take_pages(&nb, scene);
        if let Some(scene) = &self.state.scene {
            self.pending
                .merge(&mut self.state.pages, scene, self.pages_gen);
        }
        // Ink changes nothing the list shows, so a list that was current still is.
        if self.seen.list.is_some_and(|at| at >= previous) {
            self.seen.list = self.seen.list.max(Some(revision));
        }
        self.seen.pages_applied(&nb, Some(revision));
        self.error = None;
        self.after_pages_applied();
        self.emit_selection(cx);
        if let Some(undo) = self.queued_replay.take() {
            self.replay(undo, cx);
        }
        self.after_writes(cx);
        true
    }
}
