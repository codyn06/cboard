//! Against the embedded server: adding pictures to a document, showing them and exporting.

use super::*;
use crate::{notebooks_model::create_document_ops, runtime::EmbeddedServer};
use gpui_kit::{
    base::Root, size, test::TestWindowExt, ClipboardItem, Image, TestAppContext, WindowHandle,
};
use std::{path::Path, time::Instant};

fn encoded(format: image::ImageFormat, w: u32, h: u32) -> Vec<u8> {
    let mut out = Cursor::new(Vec::new());
    image::RgbaImage::from_pixel(w, h, image::Rgba([200, 30, 30, 255]))
        .write_to(&mut out, format)
        .unwrap();
    out.into_inner()
}

struct Live {
    server: EmbeddedServer,
    api: ApiClient,
    rt: tokio::runtime::Runtime,
    project: String,
    dir: tempfile::TempDir,
}

impl Live {
    fn start() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let server = EmbeddedServer::start(&dir.path().join("data"), Some(0)).unwrap();
        let api = ApiClient::new(server.base_url.clone()).unwrap();
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let project = rt
            .block_on(api.create_project("Pictures", "private"))
            .unwrap()
            .id;
        let live = Self {
            server,
            api,
            rt,
            project,
            dir,
        };
        live.write(create_document_ops("Notes"));
        live
    }

    fn file(&self, name: &str, bytes: &[u8]) -> PathBuf {
        let path = self.dir.path().join(name);
        std::fs::write(&path, bytes).unwrap();
        path
    }

    fn write(&self, ops: Value) {
        self.rt
            .block_on(self.api.write_scene_ops(&self.project, ops))
            .unwrap();
    }

    fn scene(&self, root: Option<&str>) -> SceneResponse {
        self.rt
            .block_on(self.api.fetch_notes_scene(&self.project, root))
            .unwrap()
    }

    /// The blocks of the document as the server holds them.
    fn saved(&self) -> Vec<Block> {
        let notebooks = cboard_notes::notes::notebooks(&self.scene(None));
        let tree = self.scene(Some(&notebooks[0].id));
        cboard_notes::notes::pages_of(&tree, &notebooks[0].id)
            .remove(0)
            .blocks
    }
}

struct Open {
    window: WindowHandle<Root>,
    view: Entity<NotebooksView>,
}

fn mount(cx: &mut TestAppContext, live: &Live) -> Open {
    cx.executor().allow_parking();
    cx.update(gpui_kit::init);
    cx.update(crate::shell_view::register_keybindings);
    let mut view = None;
    let api = Arc::new(ApiClient::new(live.server.base_url.clone()).unwrap());
    let project = live.project.clone();
    let window = cx.open_window(size(px(1200.), px(800.)), |window, cx| {
        let v = cx.new(|cx| {
            NotebooksView::new_documents(
                Some(api),
                project,
                NotebookSelection::default(),
                None,
                window,
                cx,
            )
        });
        view = Some(v.clone());
        Root::new(v, window, cx)
    });
    let open = Open {
        window,
        view: view.unwrap(),
    };
    open.until(cx, "the documents are read", |_, v| {
        v.state.load == LoadState::Ready
    });
    open.update(cx, |v, _, cx| {
        let first = v.state.list[0].id.clone();
        v.select_notebook(&first, cx);
    });
    open.until(cx, "the document is open", |_, v| !v.state.pages.is_empty());
    open
}

impl Open {
    fn step<R>(
        &self,
        cx: &mut TestAppContext,
        f: impl FnOnce(&mut Window, &mut gpui_kit::App) -> R,
    ) -> R {
        let out = cx
            .update_window(self.window.into(), |_, window, cx| {
                window.render_frame(cx);
                f(window, cx)
            })
            .unwrap();
        cx.run_until_parked();
        out
    }

    #[track_caller]
    fn until(
        &self,
        cx: &mut TestAppContext,
        what: &str,
        mut pred: impl FnMut(&mut Window, &NotebooksView) -> bool,
    ) {
        let deadline = Instant::now() + std::time::Duration::from_secs(60);
        loop {
            cx.run_until_parked();
            // Writes are batched behind a timer.
            cx.executor()
                .advance_clock(std::time::Duration::from_millis(200));
            let done = self.step(cx, |window, cx| {
                window.render_frame(cx);
                pred(window, self.view.read(cx))
            });
            if done {
                return;
            }
            assert!(
                Instant::now() < deadline,
                "timed out waiting for: {what} (notice: {:?})",
                cx.update(|cx| self.view.read(cx).error.clone())
            );
            std::thread::yield_now();
        }
    }

    fn update(
        &self,
        cx: &mut TestAppContext,
        f: impl FnOnce(&mut NotebooksView, &mut Window, &mut Context<NotebooksView>),
    ) {
        self.step(cx, |window, cx| {
            self.view.update(cx, |v, cx| f(v, window, cx));
        });
    }

    fn blocks(&self, cx: &mut TestAppContext) -> Vec<Block> {
        cx.update(|cx| self.view.read(cx).ed_blocks().to_vec())
    }

    fn shape(&self, cx: &mut TestAppContext) -> Vec<String> {
        shape(&self.blocks(cx))
    }

    fn has(&self, cx: &mut TestAppContext, id: String) -> bool {
        self.step(cx, |window, _| window.try_find(id).is_some())
    }

    fn saved(&self, cx: &mut TestAppContext) {
        self.until(cx, "the document is saved", |_, v| !v.unsaved());
    }
}

fn shape(blocks: &[Block]) -> Vec<String> {
    blocks
        .iter()
        .map(|b| match &b.picture {
            Some(p) => format!("<{}>", p.alt),
            None => cboard_notes::notes::text_of(&b.spans),
        })
        .collect()
}

fn shows(window: &mut Window, v: &NotebooksView, ix: usize) -> bool {
    v.ed_blocks().get(ix).is_some_and(|b| {
        window
            .try_find(format!("doc-picture-image-{}", b.id))
            .is_some()
    })
}

#[gpui_kit::test]
fn pictures_are_inserted_shown_described_deleted_and_brought_back(cx: &mut TestAppContext) {
    let live = Live::start();
    let wide = live.file("Wide.png", &encoded(image::ImageFormat::Png, 2000, 1000));
    let small = live.file("Small.jpg", &{
        let mut out = Cursor::new(Vec::new());
        image::RgbImage::new(40, 20)
            .write_to(&mut out, image::ImageFormat::Jpeg)
            .unwrap();
        out.into_inner()
    });
    let open = mount(cx, &live);

    // The header's button and the file dialog.
    open.step(cx, |window, cx| window.click("doc-picture-insert", cx));
    assert!(cx.did_prompt_for_paths());
    cx.simulate_path_prompt_response(|options| {
        assert!(options.files && !options.directories && options.multiple);
        Some(vec![wide.clone(), small.clone()])
    });
    open.until(cx, "both pictures show", |window, v| {
        shows(window, v, 0) && shows(window, v, 1)
    });
    assert_eq!(open.shape(cx), ["<Wide>", "<Small>", ""]);
    // The server's reply replaces the ids that new blocks start with.
    open.saved(cx);
    // As wide as the page at most, and never enlarged.
    let ids: Vec<String> = open.blocks(cx).iter().map(|b| b.id.clone()).collect();
    let size_of = |cx: &mut TestAppContext, id: &str| {
        open.step(cx, |window, _| {
            let b = window.find(format!("doc-picture-{id}")).bounds();
            (f32::from(b.size.width), f32::from(b.size.height))
        })
    };
    assert_eq!(size_of(cx, &ids[0]), (680.0, 340.0));
    assert_eq!(size_of(cx, &ids[1]), (40.0, 20.0));
    assert_eq!(shape(&live.saved()), ["<Wide>", "<Small>", ""]);

    // A click selects; the button opens the two fields.
    let id = open.blocks(cx)[1].id.clone();
    let click = id.clone();
    open.step(cx, |window, cx| {
        window.click(format!("doc-picture-{click}"), cx)
    });
    assert!(open.has(cx, format!("doc-picture-selected-{id}")));
    open.step(cx, |window, cx| {
        window.click(format!("doc-picture-describe-{click}"), cx)
    });
    open.update(cx, |v, window, cx| {
        v.pictures
            .alt
            .update(cx, |i, cx| i.set_value("A red square", window, cx));
        v.pictures
            .caption
            .update(cx, |i, cx| i.set_value("Figure 1", window, cx));
    });
    open.step(cx, |window, cx| window.click("doc-picture-apply", cx));
    assert!(open.has(cx, format!("doc-picture-caption-{id}")));
    open.saved(cx);
    assert_eq!(
        live.saved()[1].picture.as_ref().unwrap().caption,
        "Figure 1"
    );

    // The keyboard deletes the selected picture, and undo brings it back in one step.
    let click = id.clone();
    open.step(cx, |window, cx| {
        window.click(format!("doc-picture-{click}"), cx)
    });
    open.step(cx, |window, cx| window.press("backspace", cx));
    assert_eq!(open.shape(cx), ["<Wide>", ""]);
    open.saved(cx);
    assert_eq!(shape(&live.saved()), ["<Wide>", ""]);
    open.update(cx, |v, window, cx| v.doc_undo(window, cx));
    assert_eq!(open.shape(cx), ["<Wide>", "<A red square>", ""]);
    open.saved(cx);
    assert_eq!(shape(&live.saved()), ["<Wide>", "<A red square>", ""]);
    open.update(cx, |v, window, cx| v.doc_redo(window, cx));
    assert_eq!(open.shape(cx), ["<Wide>", ""]);
    open.saved(cx);

    // A new view, as after a restart.
    let again = mount(cx, &live);
    again.until(cx, "the picture shows again", |window, v| {
        shows(window, v, 0)
    });
}

#[gpui_kit::test]
fn copied_files_and_pictures_paste_and_other_files_are_refused(cx: &mut TestAppContext) {
    let live = Live::start();
    let svg = live.file("Logo.svg", b"<svg xmlns='http://www.w3.org/2000/svg'/>");
    let renamed = live.file("Notes.png", b"just text");
    let open = mount(cx, &live);

    // A screenshot: a bitmap with no file, stored as PNG.
    let bitmap = encoded(image::ImageFormat::Bmp, 30, 10);
    cx.update(|cx| {
        cx.write_to_clipboard(ClipboardItem::new_image(&Image::from_bytes(
            ImageFormat::Bmp,
            bitmap,
        )))
    });
    open.update(cx, |v, _, cx| v.ed_paste(cx));
    open.until(cx, "the pasted picture shows", |window, v| {
        shows(window, v, 0)
    });
    open.saved(cx);
    let asset = live.saved()[0].picture.clone().unwrap().asset.unwrap();
    let stored = live
        .rt
        .block_on(
            live.api
                .fetch_bytes(&format!("/v1/projects/{}/images/{asset}", live.project)),
        )
        .unwrap();
    assert!(stored.starts_with(b"\x89PNG"));

    // Copied image files.
    let file = live.file("Copy.webp", &encoded(image::ImageFormat::WebP, 8, 8));
    cx.update(|cx| {
        cx.write_to_clipboard(ClipboardItem {
            entries: vec![ClipboardEntry::ExternalPaths(gpui_kit::ExternalPaths(
                [file].into_iter().collect(),
            ))],
        })
    });
    open.update(cx, |v, _, cx| v.ed_paste(cx));
    open.until(cx, "the copied file shows", |_, v| {
        shape(v.ed_blocks()).contains(&"<Copy>".into())
    });
    let before = open.shape(cx);

    for (path, name) in [(&svg, "Logo.svg"), (&renamed, "Notes.png")] {
        let path = path.clone();
        open.update(cx, |v, _, cx| v.drop_pictures(&[path], None, cx));
        open.until(cx, "the refusal is shown", |_, v| {
            v.error
                .as_ref()
                .is_some_and(|e| e.contains(name) && e.contains("only PNG, JPEG and WebP pictures"))
        });
    }
    assert_eq!(open.shape(cx), before);
}

#[gpui_kit::test]
fn a_picture_that_arrives_or_is_nonsense_is_shown_as_it_can_be(cx: &mut TestAppContext) {
    let live = Live::start();
    let bytes = encoded(image::ImageFormat::Png, 6, 6);
    let hash = {
        use sha2::{Digest, Sha256};
        format!("{:x}", Sha256::digest(&bytes))
    };
    let notebooks = cboard_notes::notes::notebooks(&live.scene(None));
    let tree = live.scene(Some(&notebooks[0].id));
    let page = cboard_notes::notes::pages_of(&tree, &notebooks[0].id)[0]
        .id
        .clone();
    let node = |meta: Value| serde_json::json!({"op": "create", "kind": "ImageNode", "parent": page, "meta": meta});
    live.write(Value::Array(vec![
        node(serde_json::json!({"asset": hash, "w": 6, "h": 6})),
        node(serde_json::json!({})),
        node(serde_json::json!({"asset": "../../secret", "w": 1e308, "h": -1})),
        node(serde_json::json!({"asset": "f".repeat(64)})),
        node(serde_json::json!({"asset": "e".repeat(64), "w": 1, "h": 100000, "indent": 200})),
    ]));
    let open = mount(cx, &live);
    let ids: Vec<String> = open.blocks(cx).iter().map(|b| b.id.clone()).collect();
    let arriving = ids[0].clone();
    open.until(cx, "the missing file is noticed", |window, _| {
        window
            .try_find(format!("doc-picture-missing-{arriving}"))
            .is_some()
    });
    for id in &ids[1..4] {
        assert!(open.has(cx, format!("doc-picture-unknown-{id}")), "{id}");
    }

    // The file arrives, as from the relay, and the view is told that the scene changed.
    let file = live.file("Late.png", &bytes);
    live.rt.block_on(async {
        live.api
            .upload(
                &format!("/v1/projects/{}/images", live.project),
                "application/octet-stream",
                std::fs::read(file).unwrap(),
            )
            .await
            .unwrap();
    });
    open.update(cx, |v, _, cx| v.refresh(cx));
    open.until(cx, "the picture shows", |window, v| shows(window, v, 0));
}

#[gpui_kit::test]
fn exports_carry_the_pictures(cx: &mut TestAppContext) {
    let live = Live::start();
    let webp = live.file("Chart.webp", &encoded(image::ImageFormat::WebP, 12, 6));
    let open = mount(cx, &live);
    open.update(cx, |v, _, cx| v.drop_pictures(&[webp], None, cx));
    open.until(cx, "the picture shows", |window, v| shows(window, v, 0));
    open.saved(cx);

    for (format, name) in [
        (ExportFormat::Markdown, "o.md"),
        (ExportFormat::Docx, "o.docx"),
    ] {
        let target = live.dir.path().join(name);
        open.update(cx, |v, _, cx| {
            v.request_export(NotesExport::Document(format), cx)
        });
        let deadline = Instant::now() + std::time::Duration::from_secs(60);
        while !cx.did_prompt_for_new_path() {
            assert!(Instant::now() < deadline, "no save dialog");
            open.step(cx, |_, _| {});
        }
        cx.simulate_new_path_selection(|_: &Path| Some(target.clone()));
        open.until(cx, "the file is written", |_, _| target.exists());
        let bytes = std::fs::read(&target).unwrap();
        if format == ExportFormat::Markdown {
            let text = String::from_utf8(bytes).unwrap();
            assert!(text.contains("![Chart][picture-1]"), "{text}");
            assert!(text.contains("[picture-1]: data:image/webp;base64,"));
        } else {
            let has = |needle: &[u8]| bytes.windows(needle.len()).any(|w| w == needle);
            // Stored uncompressed: the picture went in as a PNG.
            assert!(has(b"word/media/image1.png") && has(b"\x89PNG\r\n"));
        }
    }
}

/// Opens the fields of the picture at `ix` and types both, without saving.
fn describe(open: &Open, cx: &mut TestAppContext, ix: usize, alt: &str, caption: &str) {
    let id = open.blocks(cx)[ix].id.clone();
    let (alt, caption) = (alt.to_owned(), caption.to_owned());
    open.update(cx, move |v, window, cx| {
        v.describe_picture(&id, window, cx);
        let ui = &v.pictures;
        ui.alt.update(cx, |i, cx| i.set_value(alt, window, cx));
        ui.caption
            .update(cx, |i, cx| i.set_value(caption, window, cx));
    });
}

#[gpui_kit::test]
fn words_typed_for_a_picture_are_kept_unless_escape_is_pressed(cx: &mut TestAppContext) {
    let live = Live::start();
    let file = live.file("Cat.png", &encoded(image::ImageFormat::Png, 40, 20));
    let open = mount(cx, &live);
    open.update(cx, |v, _, cx| {
        v.drop_pictures(&[file.clone(), file], None, cx)
    });
    open.until(cx, "both pictures show", |window, v| {
        shows(window, v, 0) && shows(window, v, 1)
    });
    open.saved(cx);

    // A click elsewhere in the document.
    describe(&open, cx, 0, "A cat", "Tom");
    let other = open.blocks(cx)[1].id.clone();
    open.step(cx, |window, cx| {
        window.click(format!("doc-picture-{other}"), cx)
    });
    assert_eq!(open.shape(cx), ["<A cat>", "<Cat>", ""]);

    // The fields of another picture.
    describe(&open, cx, 0, "A cat asleep", "Tom");
    describe(&open, cx, 1, "A dog", "");
    assert_eq!(open.shape(cx), ["<A cat asleep>", "<Cat>", ""]);

    // Closing the window.
    open.update(cx, |v, _, cx| v.commit_all(cx));
    open.saved(cx);
    assert_eq!(shape(&live.saved()), ["<A cat asleep>", "<A dog>", ""]);
    assert_eq!(live.saved()[0].picture.as_ref().unwrap().caption, "Tom");

    // Nothing typed is no edit.
    describe(&open, cx, 1, "A dog", "");
    open.update(cx, |v, _, cx| {
        v.commit_all(cx);
        assert!(!v.unsaved());
    });

    describe(&open, cx, 1, "A mouse", "");
    open.step(cx, |window, cx| window.press("escape", cx));
    open.update(cx, |v, _, cx| v.commit_all(cx));
    assert_eq!(open.shape(cx), ["<A cat asleep>", "<A dog>", ""]);

    // The project stops taking edits while the words are being typed.
    describe(&open, cx, 1, "A mouse", "");
    open.update(cx, |v, _, cx| {
        v.set_editable(false, cx);
        v.commit_all(cx);
        assert!(v.edits_refused(cx));
    });
}

#[gpui_kit::test]
fn cut_and_copied_pictures_come_back_when_pasted(cx: &mut TestAppContext) {
    let live = Live::start();
    let file = live.file("Cat.png", &encoded(image::ImageFormat::Png, 40, 20));
    let open = mount(cx, &live);
    open.update(cx, |v, _, cx| {
        v.ed_edit(EditKind::Other, true, cx, |blocks, _, ids| {
            if blocks.is_empty() {
                blocks.push(de::blank(ids.next()));
            }
            Some(Sel::default())
        });
        v.ed.active = true;
        v.ed_type_paste("one", cx);
    });
    open.update(cx, |v, _, cx| v.drop_pictures(&[file], None, cx));
    open.until(cx, "the picture shows", |window, v| shows(window, v, 1));
    assert_eq!(open.shape(cx), ["one", "<Cat>", ""]);
    open.update(cx, |v, _, cx| v.ed_type_paste("two", cx));
    open.saved(cx);

    open.update(cx, |v, window, cx| v.ed_select_all(window, cx));
    open.update(cx, |v, _, cx| v.ed_copy(true, cx));
    assert_eq!(open.shape(cx), [""]);
    open.update(cx, |v, _, cx| v.ed_paste(cx));
    assert_eq!(open.shape(cx), ["one", "<Cat>", "two"]);
    open.saved(cx);
    assert_eq!(shape(&live.saved()), ["one", "<Cat>", "two"]);

    // One picture, selected by a click.
    let id = open.blocks(cx)[1].id.clone();
    open.step(cx, |window, cx| {
        window.click(format!("doc-picture-{id}"), cx)
    });
    open.update(cx, |v, _, cx| v.ed_copy(true, cx));
    assert_eq!(open.shape(cx), ["one", "two"]);
    open.update(cx, |v, _, cx| v.ed_paste(cx));
    open.update(cx, |v, _, cx| v.ed_paste(cx));
    assert_eq!(
        open.shape(cx).iter().filter(|s| *s == "<Cat>").count(),
        2,
        "{:?}",
        open.shape(cx)
    );

    // What was copied since, here or in another app, wins.
    let before = open.shape(cx).len();
    cx.update(|cx| cx.write_to_clipboard(ClipboardItem::new_string("text".into())));
    open.update(cx, |v, _, cx| v.ed_paste(cx));
    let shape = open.shape(cx);
    assert_eq!(shape.len(), before);
    assert!(shape.iter().any(|s| s.contains("text")), "{shape:?}");
}
