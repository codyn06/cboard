//! Against the embedded server: the real import, render and scene routes.

use super::*;
use crate::{
    image_cache::ImageCache,
    notebooks_model::{add_page_ops, create_notebook_ops},
    runtime::EmbeddedServer,
};
use cboard_export::Format;
use gpui_kit::{base::Root, size, test::TestWindowExt, TestAppContext, WindowHandle};
use std::path::{Path, PathBuf};

#[path = "../../../../cboard-server/tests/common/pdf.rs"]
#[allow(dead_code)]
mod fixtures;
use fixtures::tiny_pdf;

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
        let server =
            EmbeddedServer::start_without_background(&dir.path().join("data"), Some(0)).unwrap();
        let api = ApiClient::new(server.base_url.clone()).unwrap();
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let project = rt
            .block_on(api.create_project("Pdf", "private"))
            .unwrap()
            .id;
        Self {
            server,
            api,
            rt,
            project,
            dir,
        }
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

    fn stop(mut self) {
        self.server.shutdown();
    }
}

struct Open {
    window: WindowHandle<Root>,
    view: Entity<NotebooksView>,
}

fn mount(cx: &mut TestAppContext, live: &Live) -> Open {
    cx.executor().allow_parking();
    cx.update(gpui_kit::init);
    let mut view = None;
    // Its own client: a pooled connection belongs to the runtime that opened it.
    let api = Arc::new(ApiClient::new(live.server.base_url.clone()).unwrap());
    let project = live.project.clone();
    let window = cx.open_window(size(px(1100.), px(700.)), |window, cx| {
        let v = cx.new(|cx| {
            NotebooksView::new(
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
    open.until(cx, "the notebooks are read", |_, v| {
        v.state.load == LoadState::Ready
    });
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

    /// Renders until `pred` holds: the server answers on its own threads.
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

    fn pages(&self, cx: &mut TestAppContext) -> Vec<Page> {
        cx.update(|cx| self.view.read(cx).state.pages.clone())
    }

    fn click(&self, cx: &mut TestAppContext, id: String) {
        self.step(cx, |window, cx| window.click(id, cx));
    }

    fn has(&self, cx: &mut TestAppContext, id: String) -> bool {
        self.step(cx, |window, _| window.try_find(id).is_some())
    }

    /// Whether page `page` shows its rendered image.
    fn shows(window: &mut Window, v: &NotebooksView, page: usize) -> bool {
        v.state
            .pages
            .get(page)
            .is_some_and(|p| window.try_find(format!("nb-pdf-image-{}", p.id)).is_some())
    }
}

fn two_pages() -> Vec<u8> {
    tiny_pdf(&[(612.0, 792.0), (300.0, 400.0)])
}

#[gpui_kit::test]
fn an_imported_pdf_takes_ink_and_text_and_is_deleted_whole(cx: &mut TestAppContext) {
    let live = Live::start();
    let path = live.file("Paper.pdf", &two_pages());
    let open = mount(cx, &live);

    // The dialog, with no notebook open: a new one, named after the file.
    open.click(cx, "nb-empty-import".into());
    assert!(cx.did_prompt_for_paths());
    cx.simulate_path_prompt_response(|options| {
        assert!(options.files && !options.directories && !options.multiple);
        Some(vec![path.clone()])
    });
    open.until(cx, "both pages show", |window, v| {
        v.state.pages.len() == 2 && Open::shows(window, v, 0)
    });
    cx.update(|cx| {
        let v = open.view.read(cx);
        assert_eq!(v.state.list[0].title, "Paper.pdf");
        assert_eq!(v.error, None);
        assert_eq!(v.pdf.importing, None);
        let sizes: Vec<(f64, f64, u32)> = v
            .state
            .pages
            .iter()
            .map(|p| (p.w, p.h, p.pdf.as_ref().unwrap().index))
            .collect();
        assert_eq!(sizes, [(816.0, 1056.0, 0), (400.0, 533.33, 1)]);
    });
    let pages = open.pages(cx);
    let page = pages[0].id.clone();
    // The page list has its thumbnails.
    assert!(open.has(cx, format!("nb-pdf-thumb-{page}")));
    // No paper templates on a PDF page.
    open.click(cx, "nb-template-grid".into());

    // Pen, then undo and redo.
    open.click(cx, format!("nb-ink-{page}"));
    open.until(cx, "the stroke is saved", |_, v| {
        v.state.pages[0].strokes.len() == 1 && !v.state.pages[0].layers.is_empty()
    });
    open.update(cx, |v, _, cx| v.undo(cx));
    let template = live
        .scene(None)
        .nodes
        .iter()
        .find(|n| n.id == page)
        .and_then(|n| n.meta.get("template").cloned());
    assert_eq!(template, None, "the template click wrote nothing");
    open.until(cx, "undo", |_, v| v.state.pages[0].strokes.is_empty());
    open.update(cx, |v, _, cx| v.redo(cx));
    open.until(cx, "redo", |_, v| v.state.pages[0].strokes.len() == 1);

    // Lasso picks it, the eraser takes it, highlighter draws another.
    open.update(cx, |v, _, cx| v.set_tool(Tool::Select, cx));
    open.click(cx, format!("nb-select-layer-{page}"));
    assert_eq!(cx.update(|cx| open.view.read(cx).selected_count()), 1);
    open.update(cx, |v, _, cx| v.set_tool(Tool::Eraser, cx));
    open.click(cx, format!("nb-ink-{page}"));
    open.until(cx, "erased", |_, v| v.state.pages[0].strokes.is_empty());
    open.update(cx, |v, _, cx| v.set_tool(Tool::Highlighter, cx));
    open.click(cx, format!("nb-ink-{page}"));
    open.until(cx, "highlighted", |_, v| {
        v.state.pages[0].strokes.iter().any(|s| s.highlighter)
    });

    // A text box, saved as a TextNode under the page.
    open.update(cx, |v, _, cx| v.set_tool(Tool::Text, cx));
    open.click(cx, format!("nb-text-layer-{page}"));
    open.step(cx, |window, cx| window.input("a note", cx));
    open.step(cx, |window, cx| window.press("enter", cx));
    open.until(cx, "the text is saved", |_, v| {
        v.state.pages[0]
            .blocks
            .iter()
            .any(|b| text_of(&b.spans) == "a note")
    });
    let nb = cx.update(|cx| open.view.read(cx).state.selection.notebook.clone().unwrap());
    let scene = live.scene(Some(&nb));
    let note = scene.nodes.iter().find(|n| n.text == "a note").unwrap();
    assert_eq!(
        (note.kind.as_str(), note.parent.as_deref()),
        ("TextNode", Some(&*page))
    );
    open.update(cx, |v, _, cx| v.undo(cx));
    open.until(cx, "the box is undone", |_, v| {
        v.state.pages[0].blocks.is_empty()
    });

    // Deleting a page of the PDF deletes the PDF, after a confirm that says so.
    open.update(cx, |v, _, cx| v.press_delete(&page, cx));
    open.until(cx, "armed", |_, v| v.delete_armed.is_some());
    assert_eq!(open.pages(cx).len(), 2);
    open.click(cx, format!("nb-page-delete-confirm-{page}"));
    open.until(cx, "the PDF is gone", |_, v| v.state.pages.is_empty());
    let scene = live.scene(None);
    assert!(scene.nodes.iter().all(|n| !n.kind.starts_with("Pdf")));
    live.stop();
}

#[gpui_kit::test]
fn a_dropped_pdf_joins_the_open_notebook_and_opens_at_its_first_page(cx: &mut TestAppContext) {
    let live = Live::start();
    live.write(create_notebook_ops("Mine"));
    let path = live.file("two.PDF", &two_pages());
    let open = mount(cx, &live);
    open.until(cx, "the first page", |_, v| v.state.pages.len() == 1);
    open.update(cx, |v, _, cx| v.drop_files(&[path], cx));
    open.until(cx, "the PDF pages", |window, v| {
        v.state.pages.len() == 3 && Open::shows(window, v, 1)
    });
    cx.update(|cx| {
        let v = open.view.read(cx);
        assert_eq!(v.state.list.len(), 1, "no new notebook");
        assert_eq!(v.state.selected_page_index(), Some(1));
    });
    // A page added afterwards comes after the PDF.
    let nb = cx.update(|cx| open.view.read(cx).state.selection.notebook.clone().unwrap());
    live.write(add_page_ops(&nb));
    open.update(cx, |v, _, cx| v.refresh(cx));
    open.until(cx, "four pages", |_, v| v.state.pages.len() == 4);
    assert!(open.pages(cx)[3].pdf.is_none());
    live.stop();
}

#[gpui_kit::test]
fn a_refused_import_says_why_and_adds_nothing(cx: &mut TestAppContext) {
    let live = Live::start();
    let garbage = live.file("bad.pdf", b"%PDF-1.4 garbage");
    let text = live.file("notes.txt", b"hello");
    let huge = live.file("huge.pdf", b"%PDF-");
    std::fs::File::options()
        .write(true)
        .open(&huge)
        .unwrap()
        .set_len(crate::pdf_model::MAX_PDF_BYTES + 1)
        .unwrap();
    let wide = live.file("wide.pdf", &tiny_pdf(&[(20_000.0, 500.0)]));
    let long = live.file("long.pdf", &tiny_pdf(&vec![(100.0, 100.0); 499]));
    let gone = Path::new("no-such-dir").join("gone.pdf");
    let open = mount(cx, &live);
    for (path, want) in [
        (garbage, "not a PDF that can be read"),
        (text, "not a PDF file"),
        (huge, "50 MB"),
        (wide, "too large"),
        (long, "too many pages"),
        (gone, "Could not read"),
    ] {
        let name = path.file_name().unwrap().to_string_lossy().into_owned();
        open.update(cx, |v, _, cx| {
            v.error = None;
            v.drop_files(&[path], cx);
        });
        open.until(cx, want, |_, v| {
            v.error.is_some() && v.pdf.importing.is_none()
        });
        let error = cx.update(|cx| open.view.read(cx).error.clone().unwrap());
        assert!(error.contains(want) && error.contains(&name), "{error}");
        assert!(open.has(cx, "nb-notice".into()));
    }
    assert!(live.scene(None).nodes.is_empty());
    live.stop();
}

#[gpui_kit::test]
fn the_window_says_that_an_import_is_running(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("slow.pdf");
    std::fs::write(&path, two_pages()).unwrap();
    let mut view = None;
    let api = Arc::new(ApiClient::unanswered());
    let window = cx.open_window(size(px(1100.), px(700.)), |window, cx| {
        let v = cx.new(|cx| {
            NotebooksView::new(
                Some(api),
                "p".into(),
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
    open.update(cx, |v, _, cx| {
        v.state.load = LoadState::Ready;
        v.drop_files(std::slice::from_ref(&path), cx);
    });
    assert!(open.has(cx, "nb-importing".into()));
    // One at a time.
    open.update(cx, |v, _, cx| v.drop_files(&[path], cx));
    let error = cx.update(|cx| open.view.read(cx).error.clone().unwrap());
    assert!(error.contains("still importing"), "{error}");
}

#[gpui_kit::test]
fn a_long_pdf_renders_only_near_the_view_and_within_its_budget(cx: &mut TestAppContext) {
    const PAGES: usize = 30;
    const BUDGET: usize = 16 * 1024 * 1024;
    let live = Live::start();
    let path = live.file("long.pdf", &tiny_pdf(&vec![(200.0, 260.0); PAGES]));
    let open = mount(cx, &live);
    open.update(cx, |v, _, cx| {
        v.pdf.cache = ImageCache::new(BUDGET, 2);
        v.import_pdf(path, cx);
    });
    open.until(cx, "the first page", |window, v| {
        v.state.pages.len() == PAGES && Open::shows(window, v, 0)
    });
    let pages = open.pages(cx);
    assert!(!open.has(cx, format!("nb-pdf-image-{}", pages[PAGES - 1].id)));
    for ix in (0..PAGES).step_by(3).chain([PAGES - 1]) {
        let id = pages[ix].id.clone();
        open.update(cx, |v, _, cx| v.select_page(&id, cx));
        // The scroll animation runs on the test clock.
        cx.executor()
            .advance_clock(std::time::Duration::from_secs(1));
        // The pages passed on the way may be over it until they are off the screen.
        open.until(cx, "the page renders within the budget", |window, v| {
            Open::shows(window, v, ix) && v.pdf.cache.bytes() <= BUDGET
        });
    }
    // The first page was let go: far from the view it is an empty sheet, and only its thumbnail,
    // still on screen in the page strip, may be left in the cache.
    assert!(!open.has(cx, format!("nb-pdf-image-{}", pages[0].id)));
    let asset = &pages[0].pdf.as_ref().unwrap().asset;
    let first = crate::image_cache::ImageKey {
        id: format!("{asset}/0"),
        variant: 400,
    };
    let largest = cx.update(|cx| {
        let held = open.view.read(cx).pdf.cache.best(&first);
        held.map_or(0, |image| image.size(0).width.0)
    });
    // The page at this zoom is over 250 px wide; a thumbnail is under.
    assert!(largest < 250, "page 0 still held at {largest} px wide");
    live.stop();
}

#[gpui_kit::test]
fn a_read_only_project_shows_a_pdf_and_takes_no_import_or_ink(cx: &mut TestAppContext) {
    let live = Live::start();
    let path = live.file("a.pdf", &two_pages());
    let open = mount(cx, &live);
    open.update(cx, |v, _, cx| v.import_pdf(path.clone(), cx));
    open.until(cx, "the pages", |window, v| Open::shows(window, v, 0));
    assert!(open.has(cx, "nb-import-pdf".into()));
    open.update(cx, |v, _, cx| v.set_editable(false, cx));
    let page = open.pages(cx)[0].id.clone();
    assert!(open.has(cx, format!("nb-pdf-image-{page}")));
    assert!(!open.has(cx, format!("nb-ink-{page}")));
    open.click(cx, "nb-import-pdf".into());
    assert!(!cx.did_prompt_for_paths());
    open.update(cx, |v, _, cx| v.drop_files(&[path], cx));
    let error = cx.update(|cx| open.view.read(cx).error.clone().unwrap());
    assert!(error.contains("read only"), "{error}");
    assert_eq!(open.pages(cx).len(), 2);
    live.stop();
}

/// A notebook whose second page is of a PDF that has not arrived.
fn mount_with_a_missing_pdf(cx: &mut TestAppContext, live: &Live) -> Open {
    live.write(create_notebook_ops("Shared"));
    let nb = live
        .scene(None)
        .nodes
        .iter()
        .find(|n| n.kind == "NotebookDoc")
        .unwrap()
        .id
        .clone();
    live.write(serde_json::json!([
        {"op": "create", "kind": "PdfDocument", "parent": nb, "client_id": "d",
         "meta": {"asset": "a".repeat(64), "page_count": 1, "title": "x"}},
        {"op": "create", "kind": "PdfPage", "parent": "$d",
         "meta": {"index": 0, "w": 816, "h": 1056}},
    ]));
    let open = mount(cx, live);
    open.until(cx, "both pages", |_, v| v.state.pages.len() == 2);
    open
}

#[gpui_kit::test]
fn a_pdf_this_computer_does_not_have_says_so(cx: &mut TestAppContext) {
    let live = Live::start();
    let open = mount_with_a_missing_pdf(cx, &live);
    let page = open.pages(cx)[1].id.clone();
    open.until(cx, "the notice", |window, _| {
        window.try_find(format!("nb-pdf-missing-{page}")).is_some()
    });
    assert!(!open.has(cx, format!("nb-pdf-image-{page}")));
    // It can still be written on.
    assert!(open.has(cx, format!("nb-ink-{page}")));
    live.stop();
}

/// Saves an export of the open notebook and returns the file.
fn exported(cx: &mut TestAppContext, live: &Live, open: &Open, format: Format) -> Vec<u8> {
    let target = live.dir.path().join(format!("out.{}", format.extension()));
    open.update(cx, |v, _, cx| {
        v.request_export(NotesExport::Notebook(format), cx)
    });
    let deadline = Instant::now() + std::time::Duration::from_secs(60);
    while !cx.did_prompt_for_new_path() {
        assert!(Instant::now() < deadline, "no save dialog");
        open.step(cx, |_, _| {});
    }
    cx.simulate_new_path_selection(|_: &Path| Some(target.clone()));
    open.until(cx, "the file is written", |_, _| target.exists());
    std::fs::read(&target).unwrap()
}

#[gpui_kit::test]
fn an_exported_notebook_shows_its_pdf_pages_under_the_ink(cx: &mut TestAppContext) {
    let live = Live::start();
    let path = live.file("two.pdf", &two_pages());
    let open = mount(cx, &live);
    open.update(cx, |v, _, cx| v.import_pdf(path, cx));
    open.until(cx, "the first page", |window, v| {
        v.state.pages.len() == 2 && Open::shows(window, v, 0)
    });

    let png = exported(cx, &live, &open, Format::Png);
    let picture = image::load_from_memory(&png).unwrap().to_rgb8();
    assert_eq!(picture.dimensions(), (816 * 2, 1056 * 2));
    // The fixture fills the lower left quarter in blue, and the rest is paper.
    assert_eq!(picture.get_pixel(400, 1800).0, [51, 102, 204]);
    assert_eq!(picture.get_pixel(1400, 300).0, [255, 255, 255]);

    let pdf = exported(cx, &live, &open, Format::Pdf);
    let has = |needle: &[u8]| pdf.windows(needle.len()).filter(|w| *w == needle).count();
    assert_eq!(has(b"/Subtype/Image") + has(b"/Subtype /Image"), 2);
    assert!(cx.update(|cx| open.view.read(cx).error.is_none()));
    live.stop();
}

#[gpui_kit::test]
fn an_export_says_which_pdf_pages_it_had_to_leave_blank(cx: &mut TestAppContext) {
    let live = Live::start();
    let open = mount_with_a_missing_pdf(cx, &live);
    exported(cx, &live, &open, Format::Pdf);
    open.until(cx, "the note", |_, v| {
        v.error
            .as_ref()
            .is_some_and(|e| e.contains("1 PDF page is not on this computer"))
    });
    live.stop();
}

#[gpui_kit::test]
fn an_export_that_cannot_read_a_pdf_page_writes_nothing_and_says_so(cx: &mut TestAppContext) {
    let mut live = Live::start();
    let path = live.file("two.pdf", &two_pages());
    let open = mount(cx, &live);
    open.update(cx, |v, _, cx| v.import_pdf(path, cx));
    open.until(cx, "the first page", |window, v| {
        v.state.pages.len() == 2 && Open::shows(window, v, 0)
    });
    live.server.shutdown();
    let target = live.dir.path().join("out.pdf");
    open.update(cx, |v, _, cx| {
        v.request_export(NotesExport::Notebook(Format::Pdf), cx)
    });
    let deadline = Instant::now() + std::time::Duration::from_secs(60);
    while !cx.did_prompt_for_new_path() {
        assert!(Instant::now() < deadline, "no save dialog");
        open.step(cx, |_, _| {});
    }
    cx.simulate_new_path_selection(|_: &Path| Some(target.clone()));
    open.until(cx, "the failure is shown", |_, v| {
        v.error
            .as_ref()
            .is_some_and(|e| e.starts_with("Could not export") && e.contains("PDF page"))
    });
    assert!(!target.exists());
}
