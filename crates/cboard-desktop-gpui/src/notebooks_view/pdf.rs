//! PDF files in Notebooks: importing one, and drawing the server's page images under the ink.

use super::*;
use crate::{
    image_cache::{ImageCache, ImageKey, LoadError},
    pdf_model,
};
use cboard_notes::notes::pdf_import_url;
use gpui_kit::{img, Image, ImageFormat, ImageSource, PathPromptOptions, RenderImage};
use std::path::PathBuf;

/// Memory for decoded page images.
const CACHE_BYTES: usize = 192 * 1024 * 1024;
/// Page requests running at once (the server renders two at a time).
const MAX_LOADING: usize = 2;
/// Thumbnails drawn before the strip has been laid out.
const FIRST_THUMBS: usize = 8;
const MISSING: &str =
    "This PDF has not arrived yet. It comes from a computer that has it, while the project is shared.";

pub(super) struct PdfViews {
    pub(super) cache: ImageCache<Arc<RenderImage>>,
    /// The file being imported.
    pub(super) importing: Option<String>,
    /// The first page of an import, opened once a read shows it.
    show_page: Option<String>,
    /// The page strip's scroll, to draw only the thumbnails near it.
    pub(super) strip_scroll: ScrollHandle,
}

impl PdfViews {
    pub(super) fn new() -> Self {
        Self {
            cache: ImageCache::new(CACHE_BYTES, MAX_LOADING),
            importing: None,
            show_page: None,
            strip_scroll: ScrollHandle::new(),
        }
    }
}

/// What the cache knows a page image as, and where it comes from.
fn page_image(project: &str, page: &Page, device: f64) -> Option<(ImageKey, String)> {
    let pdf = page.pdf.as_ref()?;
    let scale = pdf_model::page_scale(device);
    let key = ImageKey {
        id: format!("{}/{}", pdf.asset, pdf.index),
        variant: scale,
    };
    Some((key, pdf_model::page_path(project, pdf, scale)))
}

/// Off the UI thread: the server's PNG as GPUI's pixels, and what they cost.
fn decode(
    bytes: Vec<u8>,
    svg: gpui_kit::SvgRenderer,
) -> Result<(Arc<RenderImage>, usize), LoadError> {
    let image = Image::from_bytes(ImageFormat::Png, bytes)
        .to_image_data(svg)
        .map_err(|e| LoadError {
            missing: false,
            message: format!("unreadable page image: {e}"),
        })?;
    let size = image.size(0);
    let cost = size.width.0.max(0) as usize * size.height.0.max(0) as usize * 4;
    Ok((image, cost))
}

impl NotebooksView {
    /// Asks for a `.pdf` file with the system's dialog and imports it.
    pub fn choose_pdf(&mut self, cx: &mut Context<Self>) {
        if !self.editable || self.pdf.importing.is_some() {
            return;
        }
        let answer = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some("Import PDF".into()),
        });
        cx.spawn(async move |this, cx| {
            let answer = answer.await;
            let _ = this.update(cx, |view, cx| match answer {
                Ok(Ok(Some(paths))) => view.drop_files(&paths, cx),
                Ok(Err(e)) => {
                    view.error = Some(format!("File picker unavailable: {e}"));
                    cx.notify();
                }
                _ => {}
            });
        })
        .detach();
    }

    /// Files dropped on the notebook (or chosen in the dialog): the first PDF is imported.
    pub fn drop_files(&mut self, paths: &[PathBuf], cx: &mut Context<Self>) {
        if self.documents {
            return;
        }
        let pdf = paths
            .iter()
            .find(|p| p.extension().is_some_and(|e| e.eq_ignore_ascii_case("pdf")));
        if let Some(path) = pdf {
            self.import_pdf(path.clone(), cx);
        } else if let Some(path) = paths.first() {
            let name = pdf_model::title_of(path);
            self.error = Some(pdf_model::import_error(&name, Some(415), "", ""));
            cx.notify();
        }
    }

    /// Imports the file into the open notebook, or into a new one when none is open.
    pub fn import_pdf(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        let name = pdf_model::title_of(&path);
        let refusal = if !self.editable {
            Some("This project is read only.".to_owned())
        } else if let Some(running) = &self.pdf.importing {
            Some(format!(
                "\u{201c}{running}\u{201d} is still importing. Import {name} when it is done."
            ))
        } else if self.state.load != LoadState::Ready {
            Some("The notebooks are still loading.".to_owned())
        } else {
            None
        };
        let api = match (refusal, self.api.clone()) {
            (None, Some(api)) => api,
            (refusal, _) => {
                self.error =
                    Some(refusal.unwrap_or_else(|| "Importing needs the server.".to_owned()));
                cx.notify();
                return;
            }
        };
        self.commit_edit(cx);
        let url = pdf_import_url(
            &self.project,
            self.state.selection.notebook.as_deref(),
            &name,
        );
        let (call, file) = (Arc::clone(&api), name.clone());
        let Some(job) = api.spawn_write(async move {
            let read_name = file.clone();
            let data = tokio::task::spawn_blocking(move || {
                let unreadable =
                    |e: std::io::Error| format!("Could not read \u{201c}{read_name}\u{201d}: {e}");
                let len = std::fs::metadata(&path).map_err(unreadable)?.len();
                pdf_model::check_file(&read_name, len)?;
                std::fs::read(&path).map_err(unreadable)
            })
            .await
            .map_err(|e| e.to_string())??;
            call.upload(&url, "application/pdf", data)
                .await
                .map_err(|f| pdf_model::import_error(&file, f.status, &f.code, &f.message))
        }) else {
            return;
        };
        self.pdf.importing = Some(name);
        self.error = None;
        cx.spawn(async move |this, cx| {
            let result = job.await.unwrap_or_else(|e| Err(e.to_string()));
            let _ = this.update(cx, |view, cx| view.imported(result, cx));
        })
        .detach();
        cx.notify();
    }

    fn imported(&mut self, result: Result<Value, String>, cx: &mut Context<Self>) {
        self.pdf.importing = None;
        match result {
            Ok(reply) => {
                let notebook = reply["notebook"].as_str();
                if self.state.selection.notebook.is_none() {
                    if let Some(nb) = notebook {
                        self.state.open_created(nb.to_owned());
                    }
                }
                if self.state.selection.notebook.as_deref() == notebook {
                    self.pdf.show_page = reply["pages"][0].as_str().map(str::to_owned);
                }
                self.emit_selection(cx);
                self.refresh(cx);
            }
            Err(e) => self.error = Some(e),
        }
        cx.notify();
    }

    /// Opens the first page of an import once a read holds it.
    pub(super) fn show_imported_page(&mut self) {
        let Some(id) = &self.pdf.show_page else {
            return;
        };
        if self.state.pages.iter().any(|p| &p.id == id) {
            let id = id.clone();
            self.pdf.show_page = None;
            self.state.select_page(&id);
            self.pending_scroll = Some((id, false));
        }
    }

    /// Asks for the image of page `ix`, sharp at the zoom in force.
    pub(super) fn want_page_image(&mut self, ix: usize) {
        let device = f64::from(self.zoom * self.scale);
        if let Some((key, path)) = page_image(&self.project, &self.state.pages[ix], device) {
            self.pdf.cache.want(key, path, true);
        }
    }

    /// Asks for the thumbnail of page `ix` if the page strip shows it.
    pub(super) fn want_thumbnail(&mut self, ix: usize) {
        let strip = &self.pdf.strip_scroll;
        let view = strip.bounds();
        let near = match strip.bounds_for_item(ix) {
            Some(b) if view.size.height > px(0.0) => {
                let top = b.top() + strip.offset().y;
                top < view.bottom() + view.size.height
                    && top + b.size.height > view.top() - view.size.height
            }
            _ => ix < FIRST_THUMBS,
        };
        if !near {
            return;
        }
        let page = &self.state.pages[ix];
        let device = f64::from(THUMB_W * self.scale) / page.w.max(1.0);
        if let Some((key, path)) = page_image(&self.project, page, device) {
            self.pdf.cache.want(key, path, false);
        }
    }

    /// Starts the loads this frame asked for.
    pub(super) fn load_page_images(&mut self, cx: &mut Context<Self>) {
        let Some(api) = self.api.clone() else {
            return;
        };
        for (key, path) in self.pdf.cache.start() {
            let call = Arc::clone(&api);
            let Some(job) = api.spawn_future(async move { call.fetch_bytes(&path).await }) else {
                continue;
            };
            let svg = cx.svg_renderer();
            cx.spawn(async move |this, cx| {
                let failed = |missing, message| LoadError { missing, message };
                let result = match job.await {
                    Ok(Ok(bytes)) => {
                        cx.background_executor()
                            .spawn(async move { decode(bytes, svg) })
                            .await
                    }
                    Ok(Err(f)) => Err(failed(f.status == Some(404), f.message)),
                    Err(e) => Err(failed(false, e.to_string())),
                };
                let _ = this.update(cx, |view, cx| {
                    for old in view.pdf.cache.finish(&key, result) {
                        cx.drop_image(old, None);
                    }
                    cx.notify();
                });
            })
            .detach();
        }
    }

    /// Under the ink of a PDF page: its image, or why there is none yet.
    pub(super) fn render_page_image(&self, page: &Page) -> Option<AnyElement> {
        let device = f64::from(self.zoom * self.scale);
        let (key, _) = page_image(&self.project, page, device)?;
        let layer = |id: String| div().id(id).test_support().absolute().size_full();
        if let Some(image) = self.pdf.cache.best(&key) {
            return Some(
                layer(format!("nb-pdf-image-{}", page.id))
                    .child(img(ImageSource::Render(image)).size_full())
                    .into_any_element(),
            );
        }
        let (kind, text) = match self.pdf.cache.error(&key) {
            Some(e) if e.missing => ("missing", MISSING.to_owned()),
            Some(e) => (
                "error",
                format!("This page could not be shown: {}", e.message),
            ),
            None => ("loading", "Loading page\u{2026}".to_owned()),
        };
        Some(
            layer(format!("nb-pdf-{kind}-{}", page.id))
                .flex()
                .items_center()
                .justify_center()
                .p(px(24.0))
                .text_center()
                .text_color(hex(0x6b7280))
                .child(text)
                .into_any_element(),
        )
    }

    /// Over the ink, so that it can be clicked: tries a failed page again.
    pub(super) fn render_page_retry(
        &self,
        page: &Page,
        p: Palette,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let device = f64::from(self.zoom * self.scale);
        let (key, _) = page_image(&self.project, page, device)?;
        let failed = self.pdf.cache.error(&key).is_some_and(|e| !e.missing);
        (failed && self.pdf.cache.best(&key).is_none()).then(|| {
            div()
                .absolute()
                .bottom(px(16.0))
                .w_full()
                .flex()
                .justify_center()
                .child(
                    self.pill_button(format!("nb-pdf-retry-{}", page.id), "Try again", p)
                        .on_click(cx.listener(|view, _, _, cx| {
                            view.pdf.cache.retry_failed();
                            cx.notify();
                        })),
                )
                .into_any_element()
        })
    }

    /// The page image of a thumbnail.
    pub(super) fn render_thumbnail_image(&self, page: &Page) -> Option<AnyElement> {
        let device = f64::from(THUMB_W * self.scale) / page.w.max(1.0);
        let (key, _) = page_image(&self.project, page, device)?;
        let image = self.pdf.cache.best(&key)?;
        Some(
            div()
                .id(format!("nb-pdf-thumb-{}", page.id))
                .test_support()
                .absolute()
                .size_full()
                .child(img(ImageSource::Render(image)).size_full())
                .into_any_element(),
        )
    }
}

#[cfg(test)]
mod tests;
