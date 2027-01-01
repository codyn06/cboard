//! Word (`.docx`): a zip of a few WordprocessingML parts.

use super::{blocks, encode_url, mime, runs, Label, Run};
use crate::notes::{Align, Block, DocFont, ListMarker, Page, Picture, MAX_INDENT};
use cboard_core::scene::RichBlockKind;
use std::io::{Cursor, Write};

const XML: &str = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>"#;
const W: &str = "http://schemas.openxmlformats.org/wordprocessingml/2006/main";
const R: &str = "http://schemas.openxmlformats.org/officeDocument/2006/relationships";
const RELS: &str = "http://schemas.openxmlformats.org/package/2006/relationships";
/// Twentieths of a point: half an inch, one step of indent.
const STEP: u32 = 720;

pub fn to_docx(pages: &[Page], label: Label) -> Result<Vec<u8>, String> {
    let mut lists = Lists::default();
    let mut links: Vec<String> = Vec::new();
    let mut body = String::new();
    let mut media: Vec<Media> = Vec::new();
    for (block, marker) in blocks(pages) {
        match &block.picture {
            Some(p) => picture(block, p, &mut media, &mut body),
            None => paragraph(block, marker, &mut lists, &mut links, label, &mut body),
        }
    }
    if body.is_empty() {
        body.push_str("<w:p/>");
    }
    // US Letter with one inch margins, as the page on screen.
    let document = format!(
        r#"{XML}<w:document xmlns:w="{W}" xmlns:r="{R}"><w:body>{body}<w:sectPr><w:pgSz w:w="12240" w:h="15840"/><w:pgMar w:top="1440" w:right="1440" w:bottom="1440" w:left="1440" w:header="720" w:footer="720" w:gutter="0"/></w:sectPr></w:body></w:document>"#
    );
    let mut rels = format!(
        r#"{XML}<Relationships xmlns="{RELS}"><Relationship Id="rId1" Type="{R}/styles" Target="styles.xml"/><Relationship Id="rId2" Type="{R}/numbering" Target="numbering.xml"/>"#
    );
    for (i, url) in links.iter().enumerate() {
        rels.push_str(&format!(
            r#"<Relationship Id="rId{}" Type="{R}/hyperlink" Target="{}" TargetMode="External"/>"#,
            i + 3,
            escape(url)
        ));
    }
    for (i, m) in media.iter().enumerate() {
        rels.push_str(&format!(
            r#"<Relationship Id="rIdPic{}" Type="{R}/image" Target="{}"/>"#,
            i + 1,
            m.name
        ));
    }
    rels.push_str("</Relationships>");
    let package = format!(
        r#"{XML}<Relationships xmlns="{RELS}"><Relationship Id="rId1" Type="{R}/officeDocument" Target="word/document.xml"/></Relationships>"#
    );
    let parts = [
        ("[Content_Types].xml", content_types()),
        ("_rels/.rels", package),
        ("word/document.xml", document),
        ("word/styles.xml", styles()),
        ("word/numbering.xml", lists.xml()),
        ("word/_rels/document.xml.rels", rels),
    ];
    let media: Vec<(String, &[u8])> = media
        .iter()
        .map(|m| (format!("word/{}", m.name), m.data))
        .collect();
    let all: Vec<(&str, &[u8])> = parts
        .iter()
        .map(|(name, text)| (*name, text.as_bytes()))
        .chain(media.iter().map(|(name, data)| (name.as_str(), *data)))
        .collect();
    zip_parts(&all)
}

fn zip_parts(parts: &[(&str, &[u8])]) -> Result<Vec<u8>, String> {
    let fail = |e: &dyn std::fmt::Display| format!("could not build the Word file: {e}");
    let mut zip = zip::ZipWriter::new(Cursor::new(Vec::new()));
    // Stored, not compressed: text documents are small, and it needs no compressor.
    let options =
        zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Stored);
    for (name, text) in parts {
        zip.start_file(*name, options).map_err(|e| fail(&e))?;
        zip.write_all(text).map_err(|e| fail(&e))?;
    }
    Ok(zip.finish().map_err(|e| fail(&e))?.into_inner())
}

/// A picture's file in the package.
struct Media<'a> {
    name: String,
    data: &'a [u8],
}

/// English Metric Units: to a screen pixel, to a twentieth of a point, and the text area of the
/// page (6.5 by 9 inches).
const EMU_PX: u64 = 9525;
const EMU_TWIP: u64 = 635;
const PAGE_W: u64 = 5_943_600;
const PAGE_H: u64 = 8_229_600;

/// A picture in a paragraph of its own, with its caption under it; a note where the file is
/// missing.
fn picture<'a>(block: &Block, picture: &'a Picture, media: &mut Vec<Media<'a>>, out: &mut String) {
    let indent = u64::from(STEP * u32::from(block.look.indent.min(MAX_INDENT)));
    let mut props = String::new();
    if indent > 0 {
        props.push_str(&format!(r#"<w:ind w:left="{indent}"/>"#));
    }
    // Control characters are not allowed in XML.
    let clean = |text: &str| escape(&text.replace(|c: char| c.is_control(), " "));
    let line = |out: &mut String, style: &str, text: &str| {
        out.push_str(&format!(
            r#"<w:p><w:pPr><w:pStyle w:val="{style}"/>{props}</w:pPr><w:r><w:t xml:space="preserve">{text}</w:t></w:r></w:p>"#
        ));
    };
    let held = picture
        .data
        .as_deref()
        .and_then(|d| Some((mime(d)?.strip_prefix("image/")?, d.as_slice())));
    match held.zip(picture.size) {
        Some(((kind, data), (w, h))) => {
            let n = media.len() + 1;
            media.push(Media {
                name: format!("media/image{n}.{kind}"),
                data,
            });
            let (w, h) = (u64::from(w.max(1)), u64::from(h.max(1)));
            // No wider than the text, no taller than the page, never enlarged.
            let mut cx = (w * EMU_PX).min(PAGE_W.saturating_sub(indent * EMU_TWIP).max(EMU_PX));
            let mut cy = cx * h / w;
            if cy > PAGE_H {
                cy = PAGE_H;
                cx = cy * w / h;
            }
            let (cx, cy) = (cx.max(1), cy.max(1));
            let alt = clean(&picture.alt);
            let pic = "http://schemas.openxmlformats.org/drawingml/2006/picture";
            let main = "http://schemas.openxmlformats.org/drawingml/2006/main";
            let wp = "http://schemas.openxmlformats.org/drawingml/2006/wordprocessingDrawing";
            out.push_str("<w:p>");
            if !props.is_empty() {
                out.push_str(&format!("<w:pPr>{props}</w:pPr>"));
            }
            out.push_str(&format!(
                r#"<w:r><w:drawing><wp:inline xmlns:wp="{wp}" distT="0" distB="0" distL="0" distR="0"><wp:extent cx="{cx}" cy="{cy}"/><wp:docPr id="{n}" name="Picture {n}" descr="{alt}"/><a:graphic xmlns:a="{main}"><a:graphicData uri="{pic}"><pic:pic xmlns:pic="{pic}"><pic:nvPicPr><pic:cNvPr id="{n}" name="image{n}.{kind}"/><pic:cNvPicPr/></pic:nvPicPr><pic:blipFill><a:blip r:embed="rIdPic{n}"/><a:stretch><a:fillRect/></a:stretch></pic:blipFill><pic:spPr><a:xfrm><a:off x="0" y="0"/><a:ext cx="{cx}" cy="{cy}"/></a:xfrm><a:prstGeom prst="rect"><a:avLst/></a:prstGeom></pic:spPr></pic:pic></a:graphicData></a:graphic></wp:inline></w:drawing></w:r></w:p>"#
            ));
        }
        None => line(
            out,
            "Caption",
            &format!("[Picture not available: {}]", clean(&picture.alt)),
        ),
    }
    if !picture.caption.trim().is_empty() {
        line(out, "Caption", &clean(picture.caption.trim()));
    }
}

fn escape(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

fn is_rtl(c: char) -> bool {
    matches!(c,
        '\u{0590}'..='\u{08ff}'
        | '\u{fb1d}'..='\u{fdff}'
        | '\u{fe70}'..='\u{feff}'
        | '\u{10800}'..='\u{10fff}'
        | '\u{1e800}'..='\u{1eeff}')
}

fn paragraph(
    block: &Block,
    marker: ListMarker,
    lists: &mut Lists,
    links: &mut Vec<String>,
    label: Label,
    out: &mut String,
) {
    if block.look.divider {
        out.push_str(r#"<w:p><w:pPr><w:pBdr><w:bottom w:val="single" w:sz="6" w:space="1" w:color="BFBFBF"/></w:pBdr></w:pPr></w:p>"#);
        return;
    }
    let runs = runs(block, label);
    // The first letter with a direction sets the paragraph's.
    let bidi = runs
        .iter()
        .flat_map(|r| r.text.chars())
        .find(|&c| c.is_alphabetic() || is_rtl(c))
        .is_some_and(is_rtl);
    let num = lists.num(marker, block.look.indent);
    let style = match block.kind {
        _ if num.is_some() => Some("ListParagraph"),
        RichBlockKind::Heading => Some(["Heading1", "Heading2", "Heading3"][heading(block)]),
        RichBlockKind::Callout => Some("Quote"),
        RichBlockKind::Code | RichBlockKind::Math => Some("Code"),
        RichBlockKind::Paragraph | RichBlockKind::List => None,
    };
    let mut props = String::new();
    if let Some(style) = style {
        props.push_str(&format!(r#"<w:pStyle w:val="{style}"/>"#));
    }
    if let Some(num) = num {
        let level = block.look.indent.min(MAX_INDENT);
        props.push_str(&format!(
            r#"<w:numPr><w:ilvl w:val="{level}"/><w:numId w:val="{num}"/></w:numPr>"#
        ));
    }
    if bidi {
        props.push_str("<w:bidi/>");
    }
    // A list's level already sets its indent.
    if num.is_none() && block.look.indent > 0 {
        let own = u32::from(block.kind == RichBlockKind::Callout);
        let left = STEP * (u32::from(block.look.indent) + own);
        props.push_str(&format!(r#"<w:ind w:left="{left}"/>"#));
    }
    // In a right-to-left paragraph "left" means its start, which is on the right.
    let align = match (block.look.align, bidi) {
        (Align::Left, _) => None,
        (Align::Center, _) => Some("center"),
        (Align::Justify, _) => Some("both"),
        (Align::Right, false) => Some("right"),
        (Align::Right, true) => Some("left"),
    };
    if let Some(align) = align {
        props.push_str(&format!(r#"<w:jc w:val="{align}"/>"#));
    }
    out.push_str("<w:p>");
    if !props.is_empty() {
        out.push_str(&format!("<w:pPr>{props}</w:pPr>"));
    }
    let mut rest = runs.as_slice();
    while let Some(first) = rest.first() {
        let href = &first.style.href;
        let n = rest.iter().take_while(|r| r.style.href == *href).count();
        let (group, tail) = rest.split_at(n);
        rest = tail;
        let url = href.as_deref().and_then(target);
        let linked = url.is_some();
        if let Some(url) = url {
            let at = links.iter().position(|l| *l == url).unwrap_or_else(|| {
                links.push(url);
                links.len() - 1
            });
            out.push_str(&format!(r#"<w:hyperlink r:id="rId{}">"#, at + 3));
        }
        for run in group {
            text_run(block, run, linked, out);
        }
        if linked {
            out.push_str("</w:hyperlink>");
        }
    }
    out.push_str("</w:p>");
}

/// The relationship target of a link to `href`; `None` when it is not a URI even once escaped,
/// because Word then refuses to open the whole file.
fn target(href: &str) -> Option<String> {
    let url = encode_url(href, " \"<>\\^`{|}");
    // Brackets belong around an IPv6 host; further on, as in `?a[0]=1`, they are escaped.
    let host = url.find("://").map_or(0, |i| i + 3);
    let tail = url[host..]
        .find(['/', '?', '#'])
        .map_or(url.len(), |i| host + i);
    let url = format!("{}{}", &url[..tail], encode_url(&url[tail..], "[]"));
    // Word takes other scripts as they are; the parser knows ASCII only.
    let ascii: String = url
        .chars()
        .map(|c| if c.is_ascii() { c } else { 'a' })
        .collect();
    fluent_uri::Uri::parse(ascii.as_str())
        .is_ok()
        .then_some(url)
}

fn heading(block: &Block) -> usize {
    usize::from(block.level.clamp(1, 3) - 1)
}

fn text_run(block: &Block, run: &Run, linked: bool, out: &mut String) {
    let style = &run.style;
    let rtl = run.text.chars().any(is_rtl);
    // In the order the schema asks for.
    let mut props = String::new();
    if style.code {
        props.push_str(r#"<w:rStyle w:val="InlineCode"/>"#);
    } else if linked {
        props.push_str(r#"<w:rStyle w:val="Hyperlink"/>"#);
    }
    let font = match block.look.font {
        DocFont::Sans => None,
        DocFont::Serif => Some("Georgia"),
        DocFont::Mono => Some("Consolas"),
    };
    // Code keeps its own font.
    let code = style.code || block.kind == RichBlockKind::Code;
    if let Some(font) = font.filter(|_| !code) {
        props.push_str(&format!(
            r#"<w:rFonts w:ascii="{font}" w:hAnsi="{font}" w:cs="{font}"/>"#
        ));
    }
    if style.bold {
        props.push_str("<w:b/><w:bCs/>");
    }
    if style.italic {
        props.push_str("<w:i/><w:iCs/>");
    }
    if style.strike {
        props.push_str("<w:strike/>");
    }
    let hex = |c: &str| c.trim_start_matches('#').to_ascii_uppercase();
    if let Some(color) = &style.color {
        props.push_str(&format!(r#"<w:color w:val="{}"/>"#, hex(color)));
    }
    if let Some(points) = block.look.size {
        let half = u32::from(points) * 2;
        props.push_str(&format!(
            r#"<w:sz w:val="{half}"/><w:szCs w:val="{half}"/>"#
        ));
    }
    if style.underline {
        props.push_str(r#"<w:u w:val="single"/>"#);
    }
    if let Some(fill) = &style.highlight {
        // Word's own highlighter has a few fixed colours; shading takes any.
        props.push_str(&format!(
            r#"<w:shd w:val="clear" w:color="auto" w:fill="{}"/>"#,
            hex(fill)
        ));
    }
    if rtl {
        props.push_str("<w:rtl/>");
    }
    out.push_str("<w:r>");
    if !props.is_empty() {
        out.push_str(&format!("<w:rPr>{props}</w:rPr>"));
    }
    let mut from = 0;
    for (at, c) in run.text.match_indices(['\n', '\t']) {
        text_element(&run.text[from..at], out);
        out.push_str(if c == "\n" { "<w:br/>" } else { "<w:tab/>" });
        from = at + 1;
    }
    text_element(&run.text[from..], out);
    out.push_str("</w:r>");
}

fn text_element(text: &str, out: &mut String) {
    if !text.is_empty() {
        out.push_str(&format!(
            r#"<w:t xml:space="preserve">{}</w:t>"#,
            escape(text)
        ));
    }
}

const BULLETS: usize = 1;
const TICKED: usize = 2;
const UNTICKED: usize = 3;

/// The list definitions. Bullets and task boxes share one each; every numbered list gets its
/// own, so that it counts from 1.
#[derive(Default)]
struct Lists {
    numbered: usize,
    /// The numbered list running at each depth.
    open: [usize; MAX_INDENT as usize + 1],
}

impl Lists {
    fn num(&mut self, marker: ListMarker, indent: u8) -> Option<usize> {
        match marker {
            ListMarker::None => None,
            ListMarker::Bullet => Some(BULLETS),
            ListMarker::Task { checked: true } => Some(TICKED),
            ListMarker::Task { checked: false } => Some(UNTICKED),
            ListMarker::Number(n) => {
                let level = usize::from(indent.min(MAX_INDENT));
                if n == 1 {
                    self.numbered += 1;
                    self.open[level] = UNTICKED + self.numbered;
                }
                Some(self.open[level])
            }
        }
    }

    fn xml(&self) -> String {
        let count = UNTICKED + self.numbered;
        let mut out = format!(r#"{XML}<w:numbering xmlns:w="{W}">"#);
        for id in 1..=count {
            out.push_str(&format!(r#"<w:abstractNum w:abstractNumId="{id}">"#));
            for level in 0..=usize::from(MAX_INDENT) {
                let (format, text) = match id {
                    BULLETS => (
                        "bullet",
                        ["\u{2022}", "\u{25e6}", "\u{25aa}"][level % 3].into(),
                    ),
                    TICKED => ("bullet", "\u{2611}".into()),
                    UNTICKED => ("bullet", "\u{2610}".into()),
                    _ => (
                        ["decimal", "lowerLetter", "lowerRoman"][level % 3],
                        format!("%{}.", level + 1),
                    ),
                };
                let left = STEP * (level as u32 + 1);
                out.push_str(&format!(
                    r#"<w:lvl w:ilvl="{level}"><w:start w:val="1"/><w:numFmt w:val="{format}"/><w:lvlText w:val="{text}"/><w:lvlJc w:val="left"/><w:pPr><w:ind w:left="{left}" w:hanging="360"/></w:pPr></w:lvl>"#
                ));
            }
            out.push_str("</w:abstractNum>");
        }
        for id in 1..=count {
            out.push_str(&format!(
                r#"<w:num w:numId="{id}"><w:abstractNumId w:val="{id}"/></w:num>"#
            ));
        }
        out.push_str("</w:numbering>");
        out
    }
}

fn content_types() -> String {
    let main = "application/vnd.openxmlformats-officedocument.wordprocessingml";
    format!(
        r#"{XML}<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types"><Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/><Default Extension="xml" ContentType="application/xml"/><Default Extension="png" ContentType="image/png"/><Default Extension="jpeg" ContentType="image/jpeg"/><Default Extension="webp" ContentType="image/webp"/><Override PartName="/word/document.xml" ContentType="{main}.document.main+xml"/><Override PartName="/word/styles.xml" ContentType="{main}.styles+xml"/><Override PartName="/word/numbering.xml" ContentType="{main}.numbering+xml"/></Types>"#
    )
}

/// Word's built-in style names, so that headings show in its navigation pane and in other
/// editors. Sizes are the document's own, in half points.
fn styles() -> String {
    let mut out = format!(
        r#"{XML}<w:styles xmlns:w="{W}"><w:docDefaults><w:rPrDefault><w:rPr><w:rFonts w:ascii="Arial" w:eastAsia="Arial" w:hAnsi="Arial" w:cs="Arial"/><w:sz w:val="22"/><w:szCs w:val="22"/></w:rPr></w:rPrDefault><w:pPrDefault><w:pPr><w:spacing w:after="120"/></w:pPr></w:pPrDefault></w:docDefaults><w:style w:type="paragraph" w:default="1" w:styleId="Normal"><w:name w:val="Normal"/><w:qFormat/></w:style>"#
    );
    for (level, size, before) in [(1, 40, 320), (2, 32, 260), (3, 28, 200)] {
        out.push_str(&format!(
            r#"<w:style w:type="paragraph" w:styleId="Heading{level}"><w:name w:val="heading {level}"/><w:basedOn w:val="Normal"/><w:next w:val="Normal"/><w:qFormat/><w:pPr><w:keepNext/><w:spacing w:before="{before}" w:after="80"/><w:outlineLvl w:val="{}"/></w:pPr><w:rPr><w:b/><w:bCs/><w:sz w:val="{size}"/><w:szCs w:val="{size}"/></w:rPr></w:style>"#,
            level - 1
        ));
    }
    out.push_str(concat!(
        r#"<w:style w:type="paragraph" w:styleId="Quote"><w:name w:val="Quote"/><w:basedOn w:val="Normal"/><w:qFormat/><w:pPr><w:ind w:left="720"/></w:pPr><w:rPr><w:i/><w:iCs/><w:color w:val="595959"/></w:rPr></w:style>"#,
        r#"<w:style w:type="paragraph" w:styleId="Code"><w:name w:val="Code"/><w:basedOn w:val="Normal"/><w:qFormat/><w:pPr><w:shd w:val="clear" w:color="auto" w:fill="F2F2F2"/></w:pPr><w:rPr><w:rFonts w:ascii="Consolas" w:hAnsi="Consolas" w:cs="Consolas"/><w:sz w:val="20"/><w:szCs w:val="20"/></w:rPr></w:style>"#,
        r#"<w:style w:type="paragraph" w:styleId="Caption"><w:name w:val="caption"/><w:basedOn w:val="Normal"/><w:qFormat/><w:rPr><w:i/><w:iCs/><w:color w:val="595959"/><w:sz w:val="18"/><w:szCs w:val="18"/></w:rPr></w:style>"#,
        r#"<w:style w:type="paragraph" w:styleId="ListParagraph"><w:name w:val="List Paragraph"/><w:basedOn w:val="Normal"/><w:qFormat/><w:pPr><w:spacing w:after="40"/></w:pPr></w:style>"#,
        r#"<w:style w:type="character" w:styleId="InlineCode"><w:name w:val="Inline Code"/><w:rPr><w:rFonts w:ascii="Consolas" w:hAnsi="Consolas" w:cs="Consolas"/><w:shd w:val="clear" w:color="auto" w:fill="F2F2F2"/></w:rPr></w:style>"#,
        r#"<w:style w:type="character" w:styleId="Hyperlink"><w:name w:val="Hyperlink"/><w:rPr><w:color w:val="0563C1"/><w:u w:val="single"/></w:rPr></w:style>"#,
        "</w:styles>",
    ));
    out
}
