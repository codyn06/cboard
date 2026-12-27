//! Pictures in Documents (#342): adding them by button, paste and drop, and drawing them between
//! the text blocks.

use super::*;
use crate::{
    doc_editor::{self as de, EditKind, Sel},
    image_cache::ImageKey,
};
use cboard_notes::{export::ExportFormat, notes::Picture};
use gpui_kit::{img, ClipboardEntry, ImageFormat, ImageSource, PathPromptOptions, Window};
use std::{io::Cursor, path::PathBuf};

/// The server's upload limit (`cboard_server::picture::MAX_UPLOAD`).
const MAX_BYTES: u64 = cboard_server::picture::MAX_UPLOAD as u64;
/// The box of a picture that cannot be drawn.
const PLACEHOLDER: (f32, f32) = (320.0, 120.0);
/// The tallest a picture is drawn, however narrow `meta` says it is.
const MAX_HEIGHT: f32 = 4000.0;
/// Pictures loaded before the sheet has been laid out.
const FIRST_PICTURES: usize = 4;
const MISSING: &str = "This picture has not arrived yet. It comes from a computer that has it, \
                       while the project is shared.";

/// What the view holds for pictures besides the blocks.
pub(super) struct PictureUi {
    /// The picture whose alt text and caption are being edited.
    pub(super) describing: Option<String>,
    pub(super) alt: Entity<InputState>,
    pub(super) caption: Entity<InputState>,
}

impl PictureUi {
    pub(super) fn new(window: &mut Window, cx: &mut Context<NotebooksView>) -> Self {
        let mut input = |hint: &'static str| {
            let input = cx.new(|cx| InputState::new(window, cx).placeholder(hint));
            cx.subscribe_in(&input, window, |view, _, ev: &InputEvent, window, cx| {
                if let InputEvent::PressEnter { .. } = ev {
                    view.commit_description(window, cx);
                }
            })
            .detach();
            input
        };
        Self {
            describing: None,
            alt: input("What the picture shows, for those who cannot see it"),
            caption: input("Caption (optional)"),
        }
    }
}

/// A file or a pasted picture on its way into the project.
enum Source {
    File(PathBuf),
    Pasted(ImageFormat, Vec<u8>),
}

fn quoted(name: &str) -> String {
    format!("\u{201c}{name}\u{201d}")
}

fn too_large(name: &str) -> String {
    format!(
        "{name} is too large: a picture may be up to {} MB.",
        MAX_BYTES / (1024 * 1024)
    )
}

/// What a refused upload says.
fn refusal(name: &str, status: Option<u16>, code: &str, message: &str) -> String {
    match (status, code) {
        (_, "IMAGE_TYPE") => {
            format!("{name} was not added: only PNG, JPEG and WebP pictures can be added.")
        }
        (_, "IMAGE_INVALID") => format!("{name} is not a picture that can be read."),
        (_, "IMAGE_TOO_LARGE") => format!("{name} was not added: {message}."),
        (Some(413), _) => too_large(name),
        _ => format!("Could not add {name}: {message}"),
    }
}

/// The type of an image file, by its first bytes.
pub(super) fn format_of(bytes: &[u8]) -> ImageFormat {
    match bytes {
        [0xff, 0xd8, 0xff, ..] => ImageFormat::Jpeg,
        [b'R', b'I', b'F', b'F', _, _, _, _, b'W', b'E', b'B', b'P', ..] => ImageFormat::Webp,
        _ => ImageFormat::Png,
    }
}

/// A picture that is not already compressed (a Windows screenshot is a bitmap) as a PNG.
fn as_png(bytes: &[u8], format: image::ImageFormat) -> Option<Vec<u8>> {
    let mut reader = image::ImageReader::with_format(Cursor::new(bytes), format);
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(cboard_server::picture::MAX_SIDE);
    limits.max_image_height = Some(cboard_server::picture::MAX_SIDE);
    reader.limits(limits);
    let mut out = Cursor::new(Vec::new());
    reader
        .decode()
        .ok()?
        .write_to(&mut out, image::ImageFormat::Png)
        .ok()?;
    Some(out.into_inner())
}

/// Off the UI thread: the name to report and the bytes to send.
fn read(source: Source) -> Result<(String, Option<String>, Vec<u8>), String> {
    match source {
        Source::File(path) => {
            let title = crate::pdf_model::title_of(&path);
            let name = quoted(&title);
            let unreadable = |e: std::io::Error| format!("Could not read {name}: {e}");
            if std::fs::metadata(&path).map_err(unreadable)?.len() > MAX_BYTES {
                return Err(too_large(&name));
            }
            let data = std::fs::read(&path).map_err(unreadable)?;
            let alt = path.file_stem().map(|s| s.to_string_lossy().into_owned());
            Ok((name, alt, data))
        }
        Source::Pasted(format, bytes) => {
            let name = "The pasted picture".to_owned();
            let data = match format {
                ImageFormat::Png | ImageFormat::Jpeg | ImageFormat::Webp => Some(bytes),
                ImageFormat::Bmp => as_png(&bytes, image::ImageFormat::Bmp),
                ImageFormat::Tiff => as_png(&bytes, image::ImageFormat::Tiff),
                _ => return Err(refusal(&name, None, "IMAGE_TYPE", "")),
            }
            .ok_or_else(|| refusal(&name, None, "IMAGE_INVALID", ""))?;
            if data.len() as u64 > MAX_BYTES {
                return Err(too_large(&name));
            }
            Ok((name, None, data))
        }
    }
}

/// The size a picture is drawn at: its own, or as wide as `room` allows.
fn drawn_size(size: (u32, u32), room: f32) -> (f32, f32) {
    let (w, h) = (size.0.max(1) as f32, size.1.max(1) as f32);
    let wide = w.min(room);
    let tall = wide * h / w;
    if tall > MAX_HEIGHT {
        (MAX_HEIGHT * w / h, MAX_HEIGHT)
    } else {
        (wide, tall)
    }
}

fn picture_path(project: &str, asset: &str) -> String {
    format!("/v1/projects/{project}/images/{asset}")
}

fn key(asset: &str) -> ImageKey {
    ImageKey {
        id: asset.to_owned(),
        variant: 0,
    }
}

impl NotebooksView {
    /// Asks for picture files with the system's dialog and adds them at the caret.
    pub fn choose_picture(&mut self, cx: &mut Context<Self>) {
        if !self.docs_live() {
            return;
        }
        let answer = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: true,
            prompt: Some("Insert picture".into()),
        });
        cx.spawn(async move |this, cx| {
            let answer = answer.await;
            let _ = this.update(cx, |view, cx| match answer {
                Ok(Ok(Some(paths))) => view.drop_pictures(&paths, None, cx),
                Ok(Err(e)) => {
                    view.error = Some(format!("File picker unavailable: {e}"));
                    cx.notify();
                }
                _ => {}
            });
        })
        .detach();
    }

    /// Files dropped on a document at `at` (window space), or chosen in the dialog.
    pub fn drop_pictures(
        &mut self,
        paths: &[PathBuf],
        at: Option<gpui_kit::Point<Pixels>>,
        cx: &mut Context<Self>,
    ) {
        let block = at.and_then(|at| self.ed_hit(at)).map(|hit| hit.block);
        let sources = paths.iter().cloned().map(Source::File).collect();
        self.add_pictures(sources, block, cx);
    }

    /// A paste that holds no text: copied image files, or a picture itself. False leaves the paste
    /// to the text.
    pub(super) fn paste_pictures(&mut self, cx: &mut Context<Self>) -> bool {
        let Some(item) = cx.read_from_clipboard() else {
            return false;
        };
        let entries = item.into_entries().collect::<Vec<_>>();
        if entries
            .iter()
            .any(|e| matches!(e, ClipboardEntry::String(s) if !s.text().is_empty()))
        {
            return false;
        }
        let sources: Vec<Source> = entries
            .into_iter()
            .flat_map(|entry| match entry {
                ClipboardEntry::ExternalPaths(paths) => {
                    paths.paths().iter().cloned().map(Source::File).collect()
                }
                ClipboardEntry::Image(image) => {
                    vec![Source::Pasted(image.format, image.bytes)]
                }
                ClipboardEntry::String(_) => Vec::new(),
            })
            .collect();
        if sources.is_empty() {
            return false;
        }
        self.add_pictures(sources, None, cx);
        true
    }

    /// Uploads `sources` and then puts them in the document as one edit, after `block` (the caret's
    /// when not said).
    fn add_pictures(&mut self, sources: Vec<Source>, block: Option<usize>, cx: &mut Context<Self>) {
        if sources.is_empty() {
            return;
        }
        let refused = if !self.editable {
            Some("This project is read only.")
        } else if self.annotate {
            Some("Leave Annotate to add a picture.")
        } else if !self.docs_live() || self.state.pages.is_empty() {
            Some("Open a document to add a picture to it.")
        } else {
            None
        };
        let api = match (refused, self.api.clone()) {
            (None, Some(api)) => api,
            (refused, _) => {
                self.error = Some(
                    refused
                        .unwrap_or("Adding pictures needs the server.")
                        .into(),
                );
                cx.notify();
                return;
            }
        };
        // Named, not numbered: typing goes on while the files are sent.
        let after = block
            .or_else(|| self.ed.active.then_some(self.ed.sel.head.block))
            .and_then(|ix| self.ed_blocks().get(ix))
            .map(|b| b.id.clone());
        let page = self.ed.page.clone();
        let url = format!("/v1/projects/{}/images", self.project);
        let call = Arc::clone(&api);
        let Some(job) = api.spawn_write(async move {
            let (mut pictures, mut failed) = (Vec::new(), None);
            for source in sources {
                let added = async {
                    let (name, alt, data) = tokio::task::spawn_blocking(move || read(source))
                        .await
                        .map_err(|e| e.to_string())??;
                    let reply = call
                        .upload(&url, "application/octet-stream", data)
                        .await
                        .map_err(|f| refusal(&name, f.status, &f.code, &f.message))?;
                    let side = |k: &str| reply[k].as_u64().and_then(|v| u32::try_from(v).ok());
                    Ok::<_, String>(Picture {
                        asset: reply["asset"].as_str().map(str::to_owned),
                        size: side("w").zip(side("h")),
                        alt: alt.unwrap_or_default(),
                        ..Picture::default()
                    })
                };
                match added.await {
                    Ok(picture) => pictures.push(picture),
                    Err(e) => failed = failed.or(Some(e)),
                }
            }
            Ok::<_, String>((pictures, failed))
        }) else {
            return;
        };
        self.error = None;
        cx.spawn(async move |this, cx| {
            let result = job.await.unwrap_or_else(|e| Err(e.to_string()));
            let _ = this.update(cx, |view, cx| {
                match result {
                    Ok((pictures, failed)) => {
                        view.error = failed;
                        view.pictures_added(&page, after, pictures, cx);
                    }
                    Err(e) => view.error = Some(format!("Could not add the picture: {e}")),
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn pictures_added(
        &mut self,
        page: &str,
        after: Option<String>,
        pictures: Vec<Picture>,
        cx: &mut Context<Self>,
    ) {
        if pictures.is_empty() {
            return;
        }
        let put = self.ed.page == page
            && self.ed_edit(EditKind::Other, true, cx, |blocks, _, ids| {
                let mut at = after
                    .and_then(|id| blocks.iter().position(|b| b.id == id))
                    .unwrap_or(blocks.len().saturating_sub(1));
                let mut caret = None;
                for picture in pictures {
                    let next = de::insert_picture(blocks, at, picture, ids);
                    // The next one goes right after this one.
                    at = next.block.saturating_sub(1);
                    caret = Some(Sel::caret(next));
                }
                caret
            });
        if !put {
            self.error =
                Some("The picture was not added: the document was closed meanwhile.".into());
        }
    }

    /// The "Insert picture" button of a document's header, beside Export.
    pub(super) fn picture_button(&self, p: Palette, cx: &mut Context<Self>) -> AnyElement {
        div()
            .id("doc-picture-insert")
            .test_support()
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
            .on_click(cx.listener(|view, _, _, cx| view.choose_picture(cx)))
            .child("Insert picture")
            .into_any_element()
    }

    /// Asks for the pictures on or near the screen.
    pub(super) fn want_pictures(&mut self) {
        if !self.documents {
            return;
        }
        let view = self.scroll.bounds();
        let rects = self.block_rects.borrow();
        let wanted: Vec<String> = self
            .state
            .pages
            .iter()
            .flat_map(|p| &p.blocks)
            .filter_map(|b| Some((&b.id, b.picture.as_ref()?.asset.as_ref()?)))
            .enumerate()
            .filter(|(n, (id, _))| match rects.get(*id) {
                Some(r) if view.size.height > px(0.0) => {
                    r.top() < view.bottom() + view.size.height
                        && r.bottom() > view.top() - view.size.height
                }
                _ => *n < FIRST_PICTURES,
            })
            .map(|(_, (_, asset))| asset.clone())
            .collect();
        drop(rects);
        for asset in wanted {
            self.pdf
                .cache
                .want(key(&asset), picture_path(&self.project, &asset), true);
        }
    }

    /// A picture's place on the sheet.
    pub(super) fn render_picture(
        &self,
        b: &Block,
        selected: bool,
        p: Palette,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let Some(picture) = b.picture.as_deref() else {
            return div().into_any_element();
        };
        let room = DOC_COLUMN_W - INDENT_PX * f32::from(b.look.indent);
        let key = picture.asset.as_deref().map(key);
        let shown = key.as_ref().filter(|_| picture.size.is_some());
        let image = shown.and_then(|k| self.pdf.cache.best(k));
        let (w, h) = picture
            .size
            .filter(|_| key.is_some())
            .map_or(PLACEHOLDER, |size| drawn_size(size, room));
        let note = |kind: &str, text: String| {
            div()
                .id(format!("doc-picture-{kind}-{}", b.id))
                .test_support()
                .size_full()
                .flex()
                .items_center()
                .justify_center()
                .p(px(12.0))
                .bg(p.surface_2)
                .text_center()
                .text_size(px(12.5))
                .text_color(p.text_3)
                .child(text)
                .into_any_element()
        };
        let content = match image {
            Some(image) => div()
                .id(format!("doc-picture-image-{}", b.id))
                .test_support()
                .size_full()
                .child(img(ImageSource::Render(image)).size_full())
                .into_any_element(),
            None => {
                let (kind, mut text) = match (shown, shown.and_then(|k| self.pdf.cache.error(k))) {
                    (None, _) => ("unknown", "This picture cannot be shown.".to_owned()),
                    (Some(_), Some(e)) if e.missing => ("missing", MISSING.to_owned()),
                    (Some(_), Some(e)) => (
                        "error",
                        format!("This picture could not be shown: {}", e.message),
                    ),
                    (Some(_), None) => ("loading", "Loading picture\u{2026}".to_owned()),
                };
                if !picture.alt.is_empty() {
                    text = format!("{}\n{text}", picture.alt);
                }
                note(kind, text)
            }
        };
        let live = self.docs_live();
        let rects = Rc::clone(&self.block_rects);
        let rect_id = b.id.clone();
        let (from_caption, from_button) = (b.id.clone(), b.id.clone());
        div()
            .id(format!("doc-block-{}", b.id))
            .test_support()
            .relative()
            .w_full()
            .my(px(8.0))
            .pl(px(INDENT_PX * f32::from(b.look.indent)))
            .flex()
            .flex_col()
            .map(|this| match b.look.align {
                Align::Center => this.items_center(),
                Align::Right => this.items_end(),
                _ => this.items_start(),
            })
            .when(live, |this| this.cursor_pointer())
            .child(
                gpui_kit::canvas(
                    move |bounds, _, _| {
                        rects.borrow_mut().insert(rect_id.clone(), bounds);
                    },
                    |_, _, _, _| {},
                )
                .absolute()
                .size_full(),
            )
            .child(
                div()
                    .id(format!("doc-picture-{}", b.id))
                    .test_support()
                    .relative()
                    .w(px(w))
                    .h(px(h))
                    .flex_none()
                    .child(content)
                    .when(selected, |this| {
                        this.child(
                            div()
                                .id(format!("doc-picture-selected-{}", b.id))
                                .test_support()
                                .absolute()
                                .inset_0()
                                .border_2()
                                .border_color(p.accent),
                        )
                    }),
            )
            .when(!picture.caption.is_empty(), |this| {
                this.child(
                    div()
                        .id(format!("doc-picture-caption-{}", b.id))
                        .test_support()
                        .max_w(px(room))
                        .pt(px(4.0))
                        .italic()
                        .text_size(px(12.5))
                        .text_color(p.text_2)
                        .child(picture.caption.clone())
                        .when(live, |this| {
                            this.on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                                .on_click(cx.listener(move |view, _, window, cx| {
                                    view.describe_picture(&from_caption, window, cx)
                                }))
                        }),
                )
            })
            .when(
                live && self.pictures.describing.as_deref() == Some(b.id.as_str()),
                |this| this.child(self.render_description(p, cx)),
            )
            .when(selected && live, |this| {
                this.child(
                    div()
                        .pt(px(4.0))
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .child(
                            self.pill_button(
                                format!("doc-picture-describe-{}", b.id),
                                "Alt text and caption",
                                p,
                            )
                            .on_click(cx.listener(
                                move |view, _, window, cx| {
                                    view.describe_picture(&from_button, window, cx)
                                },
                            )),
                        ),
                )
            })
            .into_any_element()
    }

    /// Opens the fields for a picture's alt text and caption.
    pub fn describe_picture(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        if !self.docs_live() {
            return;
        }
        let Some(picture) = self
            .ed_blocks()
            .iter()
            .find(|b| b.id == id)
            .and_then(|b| b.picture.clone())
        else {
            return;
        };
        self.save_description(cx);
        let ui = &self.pictures;
        ui.alt
            .update(cx, |i, cx| i.set_value(picture.alt.clone(), window, cx));
        ui.caption
            .update(cx, |i, cx| i.set_value(picture.caption.clone(), window, cx));
        ui.alt.update(cx, |i, cx| i.focus(window, cx));
        self.pictures.describing = Some(id.to_owned());
        cx.notify();
    }

    /// What the two fields say: alt text and caption.
    fn typed_description(&self, cx: &gpui_kit::App) -> (String, String) {
        let text = |input: &Entity<InputState>| input.read(cx).value().trim().to_owned();
        (text(&self.pictures.alt), text(&self.pictures.caption))
    }

    /// The two fields are open and differ from the picture's words.
    pub(super) fn description_typed_in(&self, cx: &gpui_kit::App) -> bool {
        let Some(id) = &self.pictures.describing else {
            return false;
        };
        let block = self.ed_blocks().iter().find(|b| b.id == *id);
        let (alt, caption) = self.typed_description(cx);
        block
            .and_then(|b| b.picture.as_ref())
            .is_some_and(|p| p.alt.trim() != alt || p.caption.trim() != caption)
    }

    /// Saves the two fields and gives the keyboard back to the document.
    pub fn commit_description(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.pictures.describing.is_some() {
            self.save_description(cx);
            self.ed.focus.focus(window, cx);
        }
    }

    /// Writes the two fields to the picture, as one undo step, and closes them. While the project
    /// takes no edits they stay open with what was typed.
    pub(super) fn save_description(&mut self, cx: &mut Context<Self>) {
        if !self.docs_live() {
            return;
        }
        let typed = self.description_typed_in(cx);
        let Some(id) = self.pictures.describing.take() else {
            return;
        };
        cx.notify();
        if !typed {
            return;
        }
        let (alt, caption) = self.typed_description(cx);
        self.ed_edit(EditKind::Other, true, cx, |blocks, sel, _| {
            let picture = blocks.iter_mut().find(|b| b.id == id)?.picture.as_mut()?;
            picture.alt = alt;
            picture.caption = caption;
            Some(sel)
        });
    }

    /// The two fields under the picture being described.
    fn render_description(&self, p: Palette, cx: &mut Context<Self>) -> AnyElement {
        let field = |id: &'static str, label: &'static str, input: &Entity<InputState>| {
            div()
                .flex()
                .flex_col()
                .gap(px(2.0))
                .child(div().text_size(px(11.5)).text_color(p.text_3).child(label))
                .child(Input::new(input).id(id))
        };
        div()
            .id("doc-picture-entry")
            .test_support()
            .mt(px(6.0))
            .w(px(360.0))
            .p(px(10.0))
            .rounded(px(8.0))
            .bg(p.surface)
            .border_1()
            .border_color(p.border_strong)
            .flex()
            .flex_col()
            .gap(px(8.0))
            .text_size(px(13.0))
            .cursor_default()
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_key_down(cx.listener(|view, ev: &KeyDownEvent, window, cx| {
                if ev.keystroke.key == "escape" {
                    view.pictures.describing = None;
                    view.ed.focus.focus(window, cx);
                    cx.stop_propagation();
                    cx.notify();
                }
            }))
            .child(field("doc-picture-alt", "Alt text", &self.pictures.alt))
            .child(field(
                "doc-picture-caption-input",
                "Caption",
                &self.pictures.caption,
            ))
            .child(
                self.pill_button("doc-picture-apply", "Save", p).on_click(
                    cx.listener(|view, _, window, cx| view.commit_description(window, cx)),
                ),
            )
            .into_any_element()
    }

    /// Runs `then` with the document's pages holding the files of their pictures, as an export
    /// needs them. A document without pictures goes straight on.
    pub(super) fn with_picture_files(
        &mut self,
        format: ExportFormat,
        cx: &mut Context<Self>,
        then: impl FnOnce(&mut Self, Vec<Page>, &mut Context<Self>) + 'static,
    ) {
        let mut pages = self.state.pages.clone();
        let assets: HashSet<String> = pages
            .iter()
            .flat_map(|p| &p.blocks)
            .filter_map(|b| b.picture.as_ref()?.asset.clone())
            .collect();
        let Some(api) = self.api.clone().filter(|_| !assets.is_empty()) else {
            return then(self, pages, cx);
        };
        let project = self.project.clone();
        let call = Arc::clone(&api);
        let Some(job) = api.spawn_future(async move {
            let mut files: HashMap<String, Arc<Vec<u8>>> = HashMap::new();
            for asset in assets {
                let Ok(mut data) = call.fetch_bytes(&picture_path(&project, &asset)).await else {
                    continue;
                };
                // Not every Word shows WebP.
                if format == ExportFormat::Docx && format_of(&data) == ImageFormat::Webp {
                    let webp = data;
                    let png = tokio::task::spawn_blocking(move || {
                        as_png(&webp, image::ImageFormat::WebP)
                    });
                    let Ok(Some(png)) = png.await else {
                        continue;
                    };
                    data = png;
                }
                files.insert(asset, Arc::new(data));
            }
            files
        }) else {
            return then(self, pages, cx);
        };
        cx.spawn(async move |this, cx| {
            let files = job.await.unwrap_or_default();
            let mut missing = 0;
            for picture in pages
                .iter_mut()
                .flat_map(|p| &mut p.blocks)
                .filter_map(|b| b.picture.as_mut())
            {
                picture.data = picture.asset.as_ref().and_then(|a| files.get(a).cloned());
                missing += usize::from(picture.asset.is_some() && picture.data.is_none());
            }
            let _ = this.update(cx, |view, cx| {
                if missing > 0 {
                    view.error = Some(format!(
                        "{missing} picture(s) are not on this computer and are marked as missing \
                         in the export."
                    ));
                }
                then(view, pages, cx);
            });
        })
        .detach();
    }
}

#[cfg(test)]
mod tests;
