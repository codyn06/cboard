//! Pure rules of PDF pages in Notebooks: what a page image is asked for, how a failed import reads,
//! and the scene ops that differ from a canvas page. No GPUI, no I/O.

use crate::api::percent_encode_component;
use cboard_notes::{model::SceneResponse, notes::PdfRef};
use std::path::Path;

/// The server's upload limit (`cboard_server::pdf::MAX_UPLOAD`).
pub const MAX_PDF_BYTES: u64 = cboard_server::pdf::MAX_UPLOAD as u64;

/// The render scale asked for, in hundredths, for a page drawn at `device` pixels per page px:
/// the next quarter step up, so it is never coarser than the screen and small zoom steps reuse it.
/// The server takes at most 4.
pub fn page_scale(device: f64) -> u32 {
    let device = if device.is_finite() { device } else { 1.0 };
    ((device * 4.0 - 1e-6).ceil().clamp(1.0, 16.0) as u32) * 25
}

/// The route of one page image at `scale` hundredths.
pub fn page_path(project: &str, pdf: &PdfRef, scale: u32) -> String {
    format!(
        "/v1/projects/{project}/pdf/{}/page/{}?scale={}",
        percent_encode_component(&pdf.asset),
        pdf.index,
        f64::from(scale) / 100.0
    )
}

/// What to call the document: the file's name.
pub fn title_of(path: &Path) -> String {
    path.file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default()
}

fn too_large(name: &str) -> String {
    format!("\u{201c}{name}\u{201d} is too large: a PDF may be up to 50 MB.")
}

/// Refuses a file before it is read.
pub fn check_file(name: &str, len: u64) -> Result<(), String> {
    if len > MAX_PDF_BYTES {
        return Err(too_large(name));
    }
    Ok(())
}

/// What a refused import says.
pub fn import_error(name: &str, status: Option<u16>, code: &str, message: &str) -> String {
    let file = format!("\u{201c}{name}\u{201d}");
    match (status, code) {
        (_, "PDF_INVALID") => format!("{file} is not a PDF that can be read."),
        (_, "PDF_TOO_LARGE") => format!("{file} is too large: {message}."),
        (Some(413), _) => too_large(name),
        (_, "PDF_TOO_MANY_PAGES") => format!("{file} has too many pages: {message}."),
        (_, "PDF_BUSY") => format!("The PDF reader is busy. Import {file} again: try again soon."),
        (Some(415), _) => format!("{file} is not a PDF file."),
        _ => format!("Could not import {file}: {message}"),
    }
}

/// The `PdfDocument` that page `page` belongs to.
pub fn document_of(scene: &SceneResponse, page: &str) -> Option<String> {
    let parent = scene
        .nodes
        .iter()
        .find(|n| n.id == page)?
        .parent
        .as_deref()?;
    scene
        .nodes
        .iter()
        .any(|n| n.id == parent && n.kind == "PdfDocument")
        .then(|| parent.to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::notebooks_model::new_text_box_ops;
    use cboard_core::scene::PageTemplate;
    use cboard_notes::notes::Page;
    use serde_json::json;

    fn page(pdf: bool) -> Page {
        Page {
            id: "p".into(),
            template: PageTemplate::Blank,
            w: 816.0,
            h: 1056.0,
            blocks: Vec::new(),
            layers: Vec::new(),
            strokes: Vec::new(),
            pdf: pdf.then(|| PdfRef {
                asset: "ab".into(),
                index: 2,
            }),
        }
    }

    #[test]
    fn a_page_image_is_asked_for_at_a_quarter_step_that_is_never_coarser() {
        for (device, want) in [
            (1.0, 100),
            (0.9, 100),
            (1.26, 150),
            (2.0, 200),
            (0.01, 25),
            (9.0, 400),
            (f64::NAN, 100),
        ] {
            assert_eq!(page_scale(device), want, "{device}");
        }
        assert_eq!(
            page_path("P", &page(true).pdf.unwrap(), 150),
            "/v1/projects/P/pdf/ab/page/2?scale=1.5"
        );
    }

    #[test]
    fn a_file_is_named_and_refused_before_it_is_read() {
        assert_eq!(title_of(Path::new("dir/My paper.PDF")), "My paper.PDF");
        assert!(check_file("a.pdf", MAX_PDF_BYTES).is_ok());
        let e = check_file("a.pdf", MAX_PDF_BYTES + 1).unwrap_err();
        assert!(e.contains("a.pdf") && e.contains("50 MB"), "{e}");
    }

    #[test]
    fn each_refusal_reads_as_a_clear_message() {
        for (status, code, has) in [
            (Some(422), "PDF_INVALID", "not a PDF that can be read"),
            (Some(422), "PDF_TOO_LARGE", "too large"),
            (Some(413), "PAYLOAD_TOO_LARGE", "50 MB"),
            (Some(422), "PDF_TOO_MANY_PAGES", "too many pages"),
            (Some(503), "PDF_BUSY", "try again"),
            (Some(415), "UNSUPPORTED_MEDIA_TYPE", "not a PDF file"),
            (None, "", "server says"),
        ] {
            let text = import_error("a.pdf", status, code, "server says");
            assert!(
                text.contains("a.pdf") && text.contains(has),
                "{code}: {text}"
            );
        }
        // The server's numbers (pages, size) are kept.
        let text = import_error(
            "a.pdf",
            Some(422),
            "PDF_TOO_MANY_PAGES",
            "600 pages, at most 498",
        );
        assert!(text.contains("498"), "{text}");
    }

    #[test]
    fn a_text_box_on_a_pdf_page_is_a_text_node() {
        let on_pdf = new_text_box_ops(&page(true), (10.0, 20.0), Some("#2563eb"));
        assert_eq!(on_pdf[0]["kind"], "TextNode");
        assert_eq!(on_pdf[0]["parent"], "p");
        assert_eq!(on_pdf[0]["meta"]["x"], 10.0);
        assert_eq!(on_pdf[0]["meta"]["color"], "#2563eb");
        assert_eq!(
            new_text_box_ops(&page(false), (10.0, 20.0), None)[0]["kind"],
            "RichBlock"
        );
    }

    #[test]
    fn a_pdf_page_names_its_document() {
        let scene: SceneResponse = serde_json::from_value(json!({"nodes": [
            {"id": "doc", "kind": "PdfDocument", "parent": "nb", "position": 0, "title": "", "meta": {}},
            {"id": "p", "kind": "PdfPage", "parent": "doc", "position": 0, "title": "", "meta": {}},
            {"id": "c", "kind": "SpatialCanvas", "parent": "nb", "position": 1, "title": "", "meta": {}},
        ]}))
        .unwrap();
        assert_eq!(document_of(&scene, "p").as_deref(), Some("doc"));
        assert_eq!(document_of(&scene, "c"), None);
    }
}
