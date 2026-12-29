//! Exporting the open document or notebook.

use super::{
    block_text_px, build_paint, color as view_color, paper, text_line_px, DocMenu, NotebooksView,
    PaintStroke, BOX_W, DRAFT_ID,
};
use crate::{
    api::HttpFailure,
    canvas_view::export::color,
    export_file::{save_export, Exported, Progress, FAILED},
    notebooks_model::{
        clamp_box, dot_diameter_dev, template_lines_dev, LoadState, HIGHLIGHT_ALPHA,
    },
    pdf_model::page_path,
    theme::{hex, AppThemeMode, Palette},
};
use cboard_core::{
    notes::Span,
    scene::{PageTemplate, RichBlockKind},
};
use cboard_export::{Format, Item, Options, Rect, Sheet, Text};
use cboard_notes::{
    export::{export_document, file_name, ExportFormat},
    notes::{text_of, Block, BlockLook, ListStyle, Page},
};
use gpui_kit::{
    component::theme::Theme, div, px, AnyElement, Context, Hsla, InteractiveElement as _,
    IntoElement as _, MouseButton, ParentElement as _, StatefulInteractiveElement as _,
    Styled as _, TestSupportExt as _,
};
use std::{
    collections::{HashMap, HashSet},
    sync::Mutex,
    time::Duration,
};

/// The default ink of a text box, and the border and padding around its text.
const BOX_INK: u32 = 0x1f2328;
const BOX_EDGE: f64 = 1.0;
const BOX_PAD: f64 = 4.0;

/// What an export button or palette command asks for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NotesExport {
    Document(ExportFormat),
    /// The open notebook: all pages as a PDF, the open one as a PNG.
    Notebook(Format),
}

/// How often a page the server is too busy for is asked for, and the wait in between.
const PAGE_TRIES: u32 = 4;
const PAGE_PAUSE: Duration = Duration::from_secs(3);

/// How the picture of a PDF page came back.
#[derive(Debug, PartialEq)]
enum PdfPage {
    Drawn(Vec<u8>),
    /// The file is not on this computer.
    Absent,
    /// The file is here and this page cannot be drawn.
    Broken,
}

/// Reads one page. An error is a reason to stop the export: the page may well be readable later.
fn read_pdf_page(
    pause: Duration,
    mut fetch: impl FnMut() -> Result<Vec<u8>, HttpFailure>,
) -> Result<PdfPage, String> {
    let mut tries = 1;
    loop {
        let failure = match fetch() {
            Ok(png) => return Ok(PdfPage::Drawn(png)),
            Err(f) => f,
        };
        match failure.status {
            Some(404) => return Ok(PdfPage::Absent),
            Some(422) => return Ok(PdfPage::Broken),
            Some(503) if tries < PAGE_TRIES => std::thread::sleep(pause),
            Some(503) if failure.code == "PDF_SLOW" => return Ok(PdfPage::Broken),
            _ => return Err(failure.message),
        }
        tries += 1;
    }
}

/// The PDF pages an export had to leave blank, or why it must stop.
#[derive(Default)]
struct PdfPages {
    absent: usize,
    broken: usize,
    failed: Option<String>,
}

impl PdfPages {
    fn note(&self) -> Option<String> {
        let some = |n: usize, one: &str, many: &str, why: &str| {
            let pages = if n == 1 { one } else { many };
            (n > 0).then(|| format!("{n} PDF {pages} {why}"))
        };
        let why: Vec<String> = [
            some(self.absent, "page is", "pages are", "not on this computer"),
            some(self.broken, "page", "pages", "could not be drawn"),
        ]
        .into_iter()
        .flatten()
        .collect();
        (!why.is_empty()).then(|| format!("Exported with blank pages: {}.", why.join(" and ")))
    }
}

impl NotebooksView {
    /// The name the save dialog suggests: the title, as typed so far.
    pub fn export_file_name(&self, format: ExportFormat, cx: &gpui_kit::App) -> String {
        let typed = self.title_typed_in(cx).then(|| self.title_text(cx));
        let title = typed
            .as_deref()
            .or_else(|| self.state.selected_notebook().map(|n| n.title.as_str()));
        file_name(title.unwrap_or_default(), format.extension())
    }

    /// Exports the open document or notebook, once it has loaded.
    pub fn request_export(&mut self, what: NotesExport, cx: &mut Context<Self>) {
        self.pending_export = Some(what);
        cx.notify();
    }

    /// Starts an export asked for before there was anything to read.
    pub(super) fn run_pending_export(&mut self, cx: &mut Context<Self>) {
        if self.pending_export.is_none()
            || self.state.load == LoadState::Loading
            || self.pages_task.is_some()
        {
            return;
        }
        match self.pending_export.take() {
            Some(NotesExport::Document(format)) => self.export(format, cx),
            Some(NotesExport::Notebook(format)) => self.export_notebook(format, cx),
            None => {}
        }
    }

    /// The text in the open box, when it is filled in and so is what the user has written.
    fn typed_box(&self, cx: &gpui_kit::App) -> Option<(&str, String)> {
        let id = self.editing.as_deref()?;
        self.pending_edit_text
            .is_none()
            .then(|| (id, self.edit_value(cx)))
    }

    /// The notebook's pages with the text still being typed, saved or not.
    pub fn export_pages(&self, cx: &gpui_kit::App) -> Vec<Page> {
        let mut pages = self.state.pages.clone();
        let Some((id, text)) = self.typed_box(cx) else {
            return pages;
        };
        if id != DRAFT_ID {
            let block = pages
                .iter_mut()
                .flat_map(|p| &mut p.blocks)
                .find(|b| b.id == id);
            if let Some(block) = block {
                block.spans = vec![Span::plain(&text)];
            }
            return pages;
        }
        let draft = self.draft.as_ref().filter(|_| !text.trim().is_empty());
        if let Some((draft, page)) =
            draft.and_then(|d| Some((d, pages.iter_mut().find(|p| p.id == d.page)?)))
        {
            let (x, y) = clamp_box(page, draft.at.0, draft.at.1);
            page.blocks.push(Block {
                id: DRAFT_ID.to_owned(),
                kind: RichBlockKind::Paragraph,
                spans: vec![Span::plain(&text)],
                pos: page.blocks.len(),
                level: 1,
                list: ListStyle::default(),
                checked: false,
                x: Some(x),
                y: Some(y),
                w: Some(BOX_W),
                picture: None,
                look: BlockLook {
                    size: self.text_pt,
                    ..BlockLook::default()
                },
            });
        }
        pages
    }

    /// Asks where to save the notebook as a PDF, or its open page as a PNG.
    fn export_notebook(&mut self, format: Format, cx: &mut Context<Self>) {
        self.doc_menu = None;
        cx.notify();
        let sheets = self.notebook_sheets(format, cx);
        let sheets = match sheets {
            Ok(sheets) => sheets,
            Err(e) => {
                self.error = Some(format!("{FAILED}: {e}"));
                return;
            }
        };
        let title = self.state.selected_notebook().map(|n| n.title.as_str());
        let name = file_name(title.unwrap_or_default(), format.extension());
        let family = Theme::global(cx).font_family.to_string();
        let api = self.api.clone();
        let make = move || {
            // One at a time and as they are drawn: a long PDF is never held whole, and the server,
            // which draws few at once, has slots left for the screen.
            let tally = Mutex::new(PdfPages::default());
            let read = |path: &str| {
                let mut tally = tally.lock().unwrap_or_else(|p| p.into_inner());
                if tally.failed.is_some() {
                    return None;
                }
                let page = read_pdf_page(PAGE_PAUSE, || match &api {
                    Some(api) => api.fetch_bytes_blocking(path),
                    None => Err(HttpFailure {
                        status: None,
                        code: String::new(),
                        message: "there is no server".to_owned(),
                    }),
                });
                match page {
                    Ok(PdfPage::Drawn(png)) => return Some(png),
                    Ok(PdfPage::Absent) => tally.absent += 1,
                    Ok(PdfPage::Broken) => tally.broken += 1,
                    Err(e) => tally.failed = Some(e),
                }
                None
            };
            let options = Options {
                font_family: &family,
                files: &read,
            };
            let out = match (format, &sheets[..]) {
                (Format::Png, [page]) => cboard_export::to_png(page, &options),
                _ => cboard_export::to_pdf(&sheets, &options),
            };
            let tally = tally.into_inner().unwrap_or_else(|p| p.into_inner());
            if let Some(e) = tally.failed {
                return Err(format!("a PDF page could not be read: {e}"));
            }
            let mut out = Exported::from(out?);
            let notes: Vec<String> = tally.note().into_iter().chain(out.note).collect();
            out.note = (!notes.is_empty()).then(|| notes.join(" "));
            Ok(out)
        };
        save_export(&name, format.extension(), make, Self::export_progress, cx);
    }

    fn notebook_sheets(&self, format: Format, cx: &gpui_kit::App) -> Result<Vec<Sheet>, String> {
        if self.state.pages.is_empty() {
            return Err("there is no open notebook".to_owned());
        }
        if self.state.pages_truncated {
            return Err("the notebook is too large to load in full".to_owned());
        }
        let mut pages = self.export_pages(cx);
        if format == Format::Png {
            let open = self.state.selected_page_index().unwrap_or(0);
            pages = pages.into_iter().skip(open).take(1).collect();
        }
        let mut colors = self.state.block_colors.clone();
        // A new box takes the ink it is shown in; the default ink is not a colour of its own.
        if self.ink_custom.is_some() || self.color_ix != 0 {
            colors.insert(DRAFT_ID.to_owned(), self.ink_color());
        }
        let sheets = pages
            .iter()
            .map(|page| notebook_sheet(&self.project, page, &colors, &self.eraser.erased))
            .collect::<Result<Vec<_>, _>>()?;
        if format == Format::Png {
            let view = sheets[0].view;
            cboard_export::png_size(view.w, view.h)?;
        }
        Ok(sheets)
    }

    /// Fetches the files of the document's pictures, then saves it.
    fn export(&mut self, format: ExportFormat, cx: &mut Context<Self>) {
        self.doc_menu = None;
        cx.notify();
        self.with_picture_files(format, cx, move |view, pages, cx| {
            view.save_document(format, &pages, cx)
        });
    }

    /// Asks where to save, then writes the document as it is now, typed text included. Reading is
    /// all it does, so a read-only project can export too.
    fn save_document(&mut self, format: ExportFormat, pages: &[Page], cx: &mut Context<Self>) {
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
        let make = move || Ok(Exported { bytes, note: None });
        save_export(&name, format.extension(), make, Self::export_progress, cx);
    }

    fn export_progress(&mut self, progress: Progress, cx: &mut Context<Self>) {
        match progress {
            Progress::Writing => return,
            Progress::Failed(e) => self.error = Some(e),
            Progress::Done(note) => {
                let failed = self.error.as_ref().is_some_and(|e| e.starts_with(FAILED));
                if note.is_some() || failed {
                    self.error = note;
                }
            }
        }
        cx.notify();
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
        let choices: Vec<(String, String, NotesExport)> = if self.documents {
            ExportFormat::ALL
                .into_iter()
                .map(|format| {
                    let id = format!("doc-export-{}", format.extension());
                    (id, format.label().to_owned(), NotesExport::Document(format))
                })
                .collect()
        } else {
            [
                (Format::Pdf, "Notebook as PDF"),
                (Format::Png, "This page as PNG"),
            ]
            .into_iter()
            .map(|(format, label)| {
                let id = format!("nb-export-{}", format.extension());
                (id, label.to_owned(), NotesExport::Notebook(format))
            })
            .collect()
        };
        choices
            .into_iter()
            .map(|(id, label, what)| {
                div()
                    .id(id)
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
                    .on_click(cx.listener(move |view, _, _, cx| view.request_export(what, cx)))
                    .child(label)
                    .into_any_element()
            })
            .collect()
    }
}

/// The largest page side that is drawn; the ruling of a larger one would take forever.
const MAX_PAGE_SIDE: f64 = 16_384.0;

/// The scale a PDF page is drawn at, in hundredths: that of a PNG export.
const PDF_PAGE_SCALE: u32 = (cboard_export::PNG_SCALE * 100.0) as u32;

/// What lies under the ink and text of a page: the picture of a PDF page, or its paper's ruling.
fn page_background(project: &str, page: &Page) -> Vec<Item> {
    if let Some(pdf) = &page.pdf {
        return vec![Item::Image {
            rect: Rect::new(0.0, 0.0, page.w, page.h),
            radius: 0.0,
            opacity: 1.0,
            asset: page_path(project, pdf, PDF_PAGE_SCALE),
        }];
    }
    let look = paper(AppThemeMode::Light);
    let (w, h) = (page.w, page.h);
    let lines = template_lines_dev(page.template, w, h, 1.0, 1.0);
    let quad = |x: f64, y: f64, w: f64, h: f64, c: Hsla, radius: f64| Item::Rect {
        rect: Rect::new(x, y, w, h),
        radius,
        fill: Some(color(c)),
        border: None,
    };
    let rows = lines.rows.iter().map(|&y| f64::from(y));
    let cols = lines.cols.iter().map(|&x| f64::from(x));
    if page.template == PageTemplate::Dotted {
        let d = f64::from(dot_diameter_dev(1.0, 1.0));
        return rows
            .flat_map(|y| {
                let dot = move |x: f64| quad(x - d / 2.0, y - d / 2.0, d, d, look.dot, d / 2.0);
                cols.clone().map(dot)
            })
            .collect();
    }
    rows.map(|y| quad(0.0, y, w, 1.0, look.rule, 0.0))
        .chain(cols.map(|x| quad(x, 0.0, 1.0, h, look.rule, 0.0)))
        .collect()
}

fn ink(stroke: &PaintStroke) -> Item {
    let c = color(stroke.color);
    Item::Line {
        points: stroke
            .pts
            .iter()
            .map(|&(x, y)| (f64::from(x), f64::from(y)))
            .collect(),
        width: f64::from(stroke.width.max(1.0)),
        color: if stroke.highlighter {
            c.faded(HIGHLIGHT_ALPHA)
        } else {
            c
        },
    }
}

/// A notebook page as the screen paints it in the light theme: paper, highlighter, text boxes,
/// then pen ink.
pub(crate) fn notebook_sheet(
    project: &str,
    page: &Page,
    colors: &HashMap<String, String>,
    hidden: &HashSet<String>,
) -> Result<Sheet, String> {
    let sane = |v: f64| v > 0.0 && v <= MAX_PAGE_SIDE;
    if !sane(page.w) || !sane(page.h) {
        return Err("a page is too large to export".to_owned());
    }
    let paint = build_paint(page, hidden);
    let mut items = page_background(project, page);
    items.extend(paint.highlights.strokes.iter().map(ink));
    for (i, block) in page.blocks.iter().enumerate() {
        let size = block_text_px(block);
        // The box's border and padding, as `text_box` lays it out.
        items.push(Item::Text(Text {
            x: block.x.unwrap_or(48.0) + BOX_EDGE + BOX_PAD,
            y: block.y.unwrap_or(48.0 + 40.0 * i as f64) + BOX_EDGE,
            text: text_of(&block.spans),
            size: f64::from(size),
            line_height: f64::from(text_line_px(size)),
            color: color(
                colors
                    .get(&block.id)
                    .map_or(hex(BOX_INK), |c| view_color(c)),
            ),
            bold: block.kind == RichBlockKind::Heading,
            wrap: Some(block.w.unwrap_or(BOX_W) - 2.0 * (BOX_EDGE + BOX_PAD)),
            clip: None,
        }));
    }
    items.extend(paint.pens.strokes.iter().map(ink));
    Ok(Sheet {
        view: Rect::new(0.0, 0.0, page.w, page.h),
        background: Some(color(paper(AppThemeMode::Light).sheet)),
        items,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use cboard_canvas::ink::Sample;
    use cboard_export::Color;
    use cboard_notes::notes::Stroke;

    fn stroke(id: &str, color: &str, highlighter: bool, y: f64) -> Stroke {
        Stroke {
            id: id.into(),
            anchor: None,
            x: 0.0,
            y,
            w: 100.0,
            h: 0.0,
            stroke_width: if highlighter { 14.0 } else { 4.0 },
            color: color.into(),
            highlighter,
            samples: vec![Sample::new(10.0, 0.0, 1.0), Sample::new(110.0, 0.0, 1.0)],
        }
    }

    fn page(template: PageTemplate) -> Page {
        Page {
            id: "p".into(),
            template,
            w: 200.0,
            h: 120.0,
            blocks: vec![Block {
                id: "b".into(),
                kind: RichBlockKind::Heading,
                spans: vec![Span::plain("Title")],
                pos: 0,
                level: 1,
                list: ListStyle::default(),
                checked: false,
                x: Some(20.0),
                y: Some(30.0),
                w: Some(150.0),
                picture: None,
                look: BlockLook::default(),
            }],
            layers: Vec::new(),
            strokes: vec![
                stroke("pen", "#dc2626", false, 50.0),
                stroke("mark", "#ca8a04", true, 60.0),
                stroke("gone", "#000000", false, 70.0),
            ],
            pdf: None,
        }
    }

    #[test]
    fn a_busy_server_is_asked_again_and_only_a_page_that_cannot_be_drawn_is_left_out() {
        let failure = |status: Option<u16>, code: &str| HttpFailure {
            status,
            code: code.to_owned(),
            message: "why".to_owned(),
        };
        let ask = |answers: Vec<Result<Vec<u8>, HttpFailure>>| {
            let mut answers = answers.into_iter();
            let got = read_pdf_page(Duration::ZERO, || answers.next().unwrap());
            (got, answers.len())
        };
        let busy = || Err(failure(Some(503), "PDF_BUSY"));
        let slow = || Err(failure(Some(503), "PDF_SLOW"));
        assert_eq!(
            ask(vec![busy(), slow(), Ok(vec![1])]),
            (Ok(PdfPage::Drawn(vec![1])), 0)
        );
        assert_eq!(
            ask(vec![busy(), busy(), busy(), busy()]),
            (Err("why".into()), 0)
        );
        assert_eq!(
            ask(vec![busy(), slow(), slow(), slow()]),
            (Ok(PdfPage::Broken), 0)
        );
        assert_eq!(
            ask(vec![Err(failure(Some(404), ""))]),
            (Ok(PdfPage::Absent), 0)
        );
        assert_eq!(
            ask(vec![Err(failure(Some(422), "PDF_INVALID"))]),
            (Ok(PdfPage::Broken), 0)
        );
        assert_eq!(ask(vec![Err(failure(None, ""))]), (Err("why".into()), 0));

        let pages = |absent, broken| PdfPages {
            absent,
            broken,
            failed: None,
        };
        assert_eq!(pages(0, 0).note(), None);
        assert_eq!(
            pages(1, 2).note().unwrap(),
            "Exported with blank pages: 1 PDF page is not on this computer and 2 PDF pages could \
             not be drawn."
        );
    }

    #[test]
    fn a_page_is_paper_then_highlighter_then_text_then_pen() {
        let colors = HashMap::from([("b".to_owned(), "#2563eb".to_owned())]);
        let hidden = HashSet::from(["gone".to_owned()]);
        let sheet = notebook_sheet("p", &page(PageTemplate::Ruled), &colors, &hidden).unwrap();
        assert_eq!(sheet.view, Rect::new(0.0, 0.0, 200.0, 120.0));
        assert_eq!(sheet.background, Some(Color::rgb(0xffffff)));
        let [rule, mark, text, pen] = &sheet.items[..] else {
            panic!("{:#?}", sheet.items);
        };
        assert_eq!(
            *rule,
            Item::Rect {
                rect: Rect::new(0.0, 96.0, 200.0, 1.0),
                radius: 0.0,
                fill: Some(Color::rgb(0xd3dbe8)),
                border: None,
            }
        );
        assert!(matches!(mark, Item::Line { width, color, points }
            if *width == 14.0 && *color == Color::rgb(0xca8a04).faded(0.35)
                && points[..] == [(10.0, 60.0), (110.0, 60.0)]));
        let Item::Text(text) = text else {
            panic!("{text:?}");
        };
        assert_eq!((text.x, text.y, text.wrap), (25.0, 31.0, Some(140.0)));
        assert_eq!((text.size, text.line_height, text.bold), (24.0, 32.0, true));
        assert_eq!(text.color, Color::rgb(0x2563eb));
        assert!(matches!(pen, Item::Line { color, .. } if *color == Color::rgb(0xdc2626)));
    }

    #[test]
    fn grid_and_dotted_paper_are_drawn_and_a_huge_page_is_refused() {
        let none = (HashMap::new(), HashSet::new());
        let count = |t| {
            let mut p = page(t);
            p.blocks.clear();
            p.strokes.clear();
            notebook_sheet("p", &p, &none.0, &none.1)
                .unwrap()
                .items
                .len()
        };
        assert_eq!(count(PageTemplate::Blank), 0);
        // 24 px cells on 200 x 120: rows at 24, 48, 72, 96 and columns at 24..192.
        assert_eq!(count(PageTemplate::Grid), 4 + 8);
        assert_eq!(count(PageTemplate::Dotted), 4 * 8);
        let mut huge = page(PageTemplate::Ruled);
        huge.h = 1e12;
        assert!(notebook_sheet("p", &huge, &none.0, &none.1).is_err());
    }
}
