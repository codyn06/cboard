//! Opening one place of the open project from another tab: a link, a search result, a list entry.

use super::{CboardApp, DocsTab};
use crate::{
    doc_text::{parse_target, CiteTarget},
    model::{Surface, ToastKind},
};
use gpui_kit::Context;

const PAGE_GONE: &str = "That page is no longer here.";
pub(super) const LAYER_GONE: &str = "That layer is no longer here.";

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Destination {
    /// A graph node, by id.
    Node(String),
    /// A file of the repository, by path.
    Workspace(String),
    /// A notebook, or a typed document. A text block names its page by itself.
    Notes {
        document: bool,
        id: String,
        page: Option<String>,
        block: Option<String>,
    },
    /// A canvas page and the layer to select on it.
    Canvas { page: String, layer: Option<String> },
}

impl CboardApp {
    /// Shows `place` in its tab. One that is gone says so there.
    pub fn open_destination(&mut self, place: Destination, cx: &mut Context<Self>) {
        let surface = match &place {
            Destination::Node(_) => Surface::Graph,
            Destination::Workspace(_) | Destination::Notes { document: true, .. } => {
                Surface::Documents
            }
            Destination::Notes { .. } => Surface::Notebooks,
            Destination::Canvas { .. } => Surface::Canvas,
        };
        match place {
            Destination::Node(id) => self.jump = Some(id),
            Destination::Workspace(path) => {
                self.open_doc_path = Some(path);
                self.docs_tab = DocsTab::Workspace;
            }
            Destination::Notes { document, .. } => {
                if document {
                    self.docs_tab = DocsTab::Mine;
                }
                self.pending_note = Some(place);
            }
            Destination::Canvas { page, layer } => {
                self.switch_surface(surface, None, cx);
                return self.open_canvas_place(page, layer, cx);
            }
        }
        self.switch_surface(surface, None, cx);
    }

    pub(super) fn open_cite(&mut self, target: &str, cx: &mut Context<Self>) {
        match parse_target(target) {
            CiteTarget::Workspace(path) => self.open_destination(Destination::Workspace(path), cx),
            CiteTarget::Graph(id) => self.open_destination(Destination::Node(id), cx),
            // The view that shows the chip opens its own documents.
            CiteTarget::Document(_) => {}
        }
    }

    pub(super) fn open_canvas_place(
        &mut self,
        page: String,
        layer: Option<String>,
        cx: &mut Context<Self>,
    ) {
        self.pending_place = None;
        let here = self.active_page_id.as_deref() == Some(page.as_str());
        let listed = self.pages.iter().any(|p| p.id == page);
        let known = layer
            .as_ref()
            .is_none_or(|l| self.scene.as_ref().is_some_and(|s| s.get(l).is_some()));
        if self.awaits_scene() && ((here && !known) || (!here && !listed)) {
            self.pending_place = Some((page, layer));
            return;
        }
        match (&self.scene, layer) {
            (Some(scene), Some(layer)) if here => {
                if scene.get(&layer).is_some() {
                    self.select_layers(vec![layer.clone()], true, cx);
                    self.zoom_to_layer_from_rail(&layer, cx);
                } else {
                    self.toast(ToastKind::Info, LAYER_GONE, cx);
                }
            }
            (_, layer) if here || listed => {
                self.pending_main = layer;
                self.switch_page_from_rail(page, cx);
            }
            _ => self.toast(ToastKind::Info, PAGE_GONE, cx),
        }
    }

    /// Hands a waiting note to its view, which exists by now.
    pub(super) fn open_pending_note(&mut self, cx: &mut Context<Self>) {
        let Some(Destination::Notes { document, .. }) = &self.pending_note else {
            return;
        };
        let view = if *document {
            self.user_docs.clone()
        } else {
            self.notebooks.clone()
        };
        let Some(view) = view else { return };
        if let Some(Destination::Notes {
            id, page, block, ..
        }) = self.pending_note.take()
        {
            view.update(cx, |v, cx| v.open_at(&id, page, block, cx));
        }
    }
}
