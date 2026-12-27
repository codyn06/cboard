//! Exporting the open document.

use super::{DocMenu, NotebooksView};
use crate::{export_file::replace_file, notebooks_model::LoadState, theme::Palette};
use cboard_notes::export::{export_document, file_name, ExportFormat};
use cboard_notes::notes::Page;
use gpui_kit::{
    div, px, AnyElement, AppContext as _, Context, InteractiveElement as _, IntoElement as _,
    MouseButton, ParentElement as _, StatefulInteractiveElement as _, Styled as _,
    TestSupportExt as _,
};
use std::io::Write;

const FAILED: &str = "Could not export";

impl NotebooksView {
    /// The name the save dialog suggests: the title, as typed so far.
    pub fn export_file_name(&self, format: ExportFormat, cx: &gpui_kit::App) -> String {
        let typed = self.title_typed_in(cx).then(|| self.title_text(cx));
        let title = typed
            .as_deref()
            .or_else(|| self.state.selected_notebook().map(|n| n.title.as_str()));
        file_name(title.unwrap_or_default(), format.extension())
    }

    /// Exports the open document, once it has loaded.
    pub fn request_export(&mut self, format: ExportFormat, cx: &mut Context<Self>) {
        self.pending_export = Some(format);
        cx.notify();
    }

    /// Starts an export asked for before there was a document to read.
    pub(super) fn run_pending_export(&mut self, cx: &mut Context<Self>) {
        if self.pending_export.is_none()
            || self.state.load == LoadState::Loading
            || self.pages_task.is_some()
        {
            return;
        }
        if let Some(format) = self.pending_export.take() {
            self.export(format, cx);
        }
    }

    /// Fetches the files of the document's pictures, then saves it.
    fn export(&mut self, format: ExportFormat, cx: &mut Context<Self>) {
        self.doc_menu = None;
        cx.notify();
        self.with_picture_files(format, cx, move |view, pages, cx| {
            view.save_export(format, &pages, cx)
        });
    }

    /// Asks where to save, then writes the document as it is now, typed text included. Reading is
    /// all it does, so a read-only project can export too.
    fn save_export(&mut self, format: ExportFormat, pages: &[Page], cx: &mut Context<Self>) {
        let bytes = if self.state.pages.is_empty() {
            Err("there is no open document".to_owned())
        } else if self.state.pages_truncated {
            Err("the document is too large to load in full".to_owned())
        } else {
            export_document(format, pages, &|t| self.cite_label(t))
        };
        let bytes = match bytes {
            Ok(bytes) => bytes,
            Err(e) => {
                self.error = Some(format!("{FAILED}: {e}"));
                return;
            }
        };
        let name = self.export_file_name(format, cx);
        let start = std::env::home_dir().unwrap_or_default();
        let chosen = cx.prompt_for_new_path(&start, Some(&name));
        cx.spawn(async move |this, cx| {
            let result = match chosen.await {
                Ok(Ok(Some(path))) => {
                    let shown = path.file_name().unwrap_or(path.as_os_str());
                    let shown = shown.to_string_lossy().into_owned();
                    cx.background_spawn(async move {
                        replace_file(&path, |file| file.write_all(&bytes))
                    })
                    .await
                    .map_err(|e| format!("{FAILED} {shown}: {e}"))
                }
                Ok(Err(e)) => Err(format!("{FAILED}: the save dialog did not open: {e}")),
                // Cancelled.
                Ok(Ok(None)) | Err(_) => return,
            };
            let _ = this.update(cx, |view, cx| {
                match result {
                    Err(e) => view.error = Some(e),
                    Ok(()) if view.error.as_ref().is_some_and(|e| e.starts_with(FAILED)) => {
                        view.error = None;
                    }
                    Ok(()) => {}
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// The Export button of a document's header.
    pub(super) fn export_button(&self, p: Palette, cx: &mut Context<Self>) -> AnyElement {
        div()
            .id("doc-export")
            .test_support()
            .relative()
            .flex_none()
            .px(px(10.0))
            .py(px(3.0))
            .rounded(px(6.0))
            .cursor_pointer()
            .text_size(px(12.5))
            .text_color(p.text_2)
            .hover(|st| st.bg(p.surface_2))
            // The title field saves on blur; the text selection stays.
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_click(cx.listener(|view, _, _, cx| view.toggle_menu(DocMenu::Export, cx)))
            .child(self.bar_anchor("doc-export"))
            .child("Export")
            .into_any_element()
    }

    /// The choice of format under the Export button.
    pub(super) fn export_choices(&self, p: Palette, cx: &mut Context<Self>) -> Vec<AnyElement> {
        ExportFormat::ALL
            .into_iter()
            .map(|format| {
                div()
                    .id(format!("doc-export-{}", format.extension()))
                    .test_support()
                    .w(px(160.0))
                    .h(px(28.0))
                    .px(px(8.0))
                    .rounded(px(6.0))
                    .flex()
                    .items_center()
                    .cursor_pointer()
                    .text_size(px(12.5))
                    .text_color(p.text)
                    .hover(|st| st.bg(p.surface_2))
                    .on_click(cx.listener(move |view, _, _, cx| view.export(format, cx)))
                    .child(format.label())
                    .into_any_element()
            })
            .collect()
    }
}
