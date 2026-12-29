//! Sending an export to the tab that holds what is exported.

use super::{CboardApp, DocsTab};
use crate::{
    model::{CommandKind, Surface},
    notebooks_view::NotesExport,
    scene::DesignPage,
};
use cboard_export::Format;
use gpui_kit::{Context, Window};

impl CboardApp {
    /// Opens the tab of an export chosen in the palette; it starts once the tab can read.
    pub(super) fn start_export(
        &mut self,
        what: CommandKind,
        window: Option<&mut Window>,
        cx: &mut Context<Self>,
    ) {
        let surface = match what {
            CommandKind::ExportDocument(_) => {
                self.docs_tab = DocsTab::Mine;
                Surface::Documents
            }
            CommandKind::ExportNotebook(_) => Surface::Notebooks,
            _ => Surface::Canvas,
        };
        self.pending_export = Some(what);
        self.switch_surface(surface, window, cx);
        cx.notify();
    }

    pub(super) fn run_pending_export(&mut self, cx: &mut Context<Self>) {
        let (view, what) = match self.pending_export {
            Some(CommandKind::ExportDocument(format)) => {
                (self.user_docs.clone(), NotesExport::Document(format))
            }
            Some(CommandKind::ExportNotebook(format)) => {
                (self.notebooks.clone(), NotesExport::Notebook(format))
            }
            Some(CommandKind::ExportCanvas(format)) => {
                if self.surface == Surface::Canvas
                    && !self.viewport.read(cx).is_loading()
                    && !self.awaits_scene()
                {
                    self.pending_export = None;
                    self.export_canvas(format, cx);
                }
                return;
            }
            _ => return,
        };
        if let Some(view) = view {
            self.pending_export = None;
            view.update(cx, |n, cx| n.request_export(what, cx));
        }
    }

    /// Exports the open page or the selected frame, with what is typed on the canvas and in the
    /// inspector.
    pub(super) fn export_canvas(&mut self, format: Format, cx: &mut Context<Self>) {
        self.flush_pending_canvas_edits(cx);
        let title = self
            .pages
            .iter()
            .find(|p| Some(&p.id) == self.active_page_id.as_ref())
            .map_or("Canvas", DesignPage::display_title)
            .to_owned();
        self.viewport
            .update(cx, |view, cx| view.export(format, &title, cx));
    }
}
