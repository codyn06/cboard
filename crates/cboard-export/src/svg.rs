//! A sheet as SVG text. Everything that comes from the sheet is checked here: numbers that are
//! not real are left out, and text is escaped.

use crate::{
    fonts, icons, wrap, Color, Item, Options, Rect, Sheet, Text, MAX_COORD, MAX_ITEMS,
    MAX_TEXT_BYTES,
};
use base64::Engine as _;
use std::{collections::HashMap, fmt::Write as _, sync::Arc};

/// A missing picture: a quiet box with a border.
const PLACEHOLDER_FILL: Color = Color::rgb(0xe2e8f0);
const PLACEHOLDER_BORDER: Color = Color::rgb(0x94a3b8);
const MAX_IMAGE_BYTES: usize = 32 * 1024 * 1024;
const MAX_IMAGE_PIXELS: usize = 40_000_000;
/// Words are measured at this size; widths scale with it.
const MEASURE_SIZE: f64 = 100.0;
const MEASURE_BATCH: usize = 10_000;

fn real(v: f64) -> bool {
    v.is_finite() && v.abs() <= MAX_COORD
}

pub fn real_rect(r: &Rect) -> bool {
    real(r.x) && real(r.y) && real(r.w) && real(r.h) && r.w >= 0.0 && r.h >= 0.0
}

/// Whether every number of `item` can be drawn.
pub fn drawable(item: &Item) -> bool {
    match item {
        Item::Rect {
            rect,
            radius,
            border,
            ..
        } => real_rect(rect) && real(*radius) && border.is_none_or(|b| real(b.0)),
        Item::Ellipse { rect, stroke, .. } => real_rect(rect) && stroke.is_none_or(|s| real(s.0)),
        Item::Text(t) => {
            [t.x, t.y, t.size, t.line_height].into_iter().all(real)
                && t.size > 0.0
                && t.line_height > 0.0
                && t.wrap.is_none_or(real)
                && t.clip.as_ref().is_none_or(real_rect)
        }
        Item::Line { points, width, .. } => {
            !points.is_empty() && real(*width) && points.iter().all(|p| real(p.0) && real(p.1))
        }
        Item::Image { rect, radius, .. } => real_rect(rect) && real(*radius),
        Item::Icon { rect, width, .. } => real_rect(rect) && real(*width),
    }
}

/// Text as XML takes it: no characters XML forbids, markup escaped.
fn escape(text: &str, out: &mut String) {
    for c in text.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\t' => out.push_str("    "),
            c if c.is_control() || matches!(c, '\u{fffe}' | '\u{ffff}') => {}
            c => out.push(c),
        }
    }
}

fn paint(out: &mut String, attr: &str, color: Color) {
    let [r, g, b, a] = color.0;
    let _ = write!(out, r##" {attr}="#{r:02x}{g:02x}{b:02x}""##);
    if a < 255 {
        let _ = write!(out, r#" {attr}-opacity="{}""#, f64::from(a) / 255.0);
    }
}

fn fill(out: &mut String, color: Option<Color>) {
    match color {
        Some(c) => paint(out, "fill", c),
        None => out.push_str(r#" fill="none""#),
    }
}

fn rect_tag(out: &mut String, r: Rect, radius: f64) {
    let _ = write!(
        out,
        r#"<rect x="{}" y="{}" width="{}" height="{}""#,
        r.x, r.y, r.w, r.h
    );
    let radius = radius.min(r.w / 2.0).min(r.h / 2.0);
    if radius > 0.0 {
        let _ = write!(out, r#" rx="{radius}""#);
    }
}

fn boxed(
    out: &mut String,
    r: Rect,
    radius: f64,
    color: Option<Color>,
    border: Option<(f64, Color)>,
) {
    if r.w <= 0.0 || r.h <= 0.0 {
        return;
    }
    if color.is_some_and(|c| c.0[3] > 0) {
        rect_tag(out, r, radius);
        fill(out, color);
        out.push_str("/>");
    }
    let Some((width, color)) = border.filter(|(w, c)| *w > 0.0 && c.0[3] > 0) else {
        return;
    };
    // An SVG stroke is centred on its path: move the path in by half the width.
    let width = width.min(r.w / 2.0).min(r.h / 2.0);
    let inner = Rect::new(
        r.x + width / 2.0,
        r.y + width / 2.0,
        r.w - width,
        r.h - width,
    );
    let radius = radius.min(r.w / 2.0).min(r.h / 2.0) - width / 2.0;
    rect_tag(out, inner, radius);
    out.push_str(r#" fill="none""#);
    paint(out, "stroke", color);
    let _ = write!(out, r#" stroke-width="{width}"/>"#);
}

/// The open `<text` tag, without its closing bracket.
fn text_tag(out: &mut String, x: f64, y: f64, size: f64, bold: bool, family: &str) {
    let _ = write!(
        out,
        r#"<text x="{x}" y="{y}" font-family="{family}, sans-serif" font-size="{size}""#
    );
    if bold {
        out.push_str(r#" font-weight="700""#);
    }
    out.push_str(r#" xml:space="preserve""#);
}

/// Widths of runs at [`MEASURE_SIZE`], by family, boldness and text.
#[derive(Default)]
struct Widths(HashMap<(String, bool, String), f64>);

/// Ends a measured run, so the spaces before it are counted.
const STOP: char = '|';

impl Widths {
    fn of(&self, coverage: &fonts::Coverage, text: &str, bold: bool) -> f64 {
        coverage
            .runs(text)
            .into_iter()
            .map(|(family, run)| {
                let key = |t: String| (family.to_owned(), bold, t);
                let get = |t: String| self.0.get(&key(t)).copied().unwrap_or_default();
                (get(format!("{run}{STOP}")) - get(STOP.to_string())).max(0.0)
            })
            .sum()
    }

    /// Lays out, on its own, each run of `texts` not measured yet and reads how wide it came out.
    fn measure<'a>(
        &mut self,
        coverage: &fonts::Coverage,
        texts: impl IntoIterator<Item = (&'a str, bool)>,
        parse: &dyn Fn(&str) -> Result<usvg::Tree, String>,
    ) -> Result<(), String> {
        let mut wanted = std::collections::BTreeSet::new();
        for (text, bold) in texts {
            for (family, run) in coverage.runs(text) {
                for t in [format!("{run}{STOP}"), STOP.to_string()] {
                    let key = (family.to_owned(), bold, t);
                    if !self.0.contains_key(&key) {
                        wanted.insert(key);
                    }
                }
            }
        }
        let wanted: Vec<_> = wanted.into_iter().collect();
        for batch in wanted.chunks(MEASURE_BATCH) {
            let mut svg =
                String::from(r#"<svg xmlns="http://www.w3.org/2000/svg" width="1" height="1">"#);
            for (i, (family, bold, run)) in batch.iter().enumerate() {
                text_tag(&mut svg, 0.0, 0.0, MEASURE_SIZE, *bold, family);
                let _ = write!(svg, r#" id="m{i}">"#);
                escape(run, &mut svg);
                svg.push_str("</text>");
            }
            svg.push_str("</svg>");
            let tree = parse(&svg)?;
            for node in tree.root().children() {
                let usvg::Node::Text(t) = node else {
                    continue;
                };
                let id = t
                    .id()
                    .strip_prefix('m')
                    .and_then(|i| i.parse::<usize>().ok());
                if let Some(key) = id.and_then(|i| batch.get(i)) {
                    self.0
                        .insert(key.clone(), f64::from(t.bounding_box().width()));
                }
            }
        }
        Ok(())
    }
}

/// Measures what wrapping needs: every word of the wrapped texts, and the characters of the words
/// that do not fit on a line by themselves.
fn widths_of<'a>(
    texts: impl Iterator<Item = &'a Text> + Clone,
    coverage: &fonts::Coverage,
    parse: &dyn Fn(&str) -> Result<usvg::Tree, String>,
) -> Result<Widths, String> {
    let mut widths = Widths::default();
    let wrapped = texts.filter(|t| t.wrap.is_some());
    if wrapped.clone().next().is_none() {
        return Ok(widths);
    }
    let words = wrapped.clone().flat_map(|t| {
        let parts = t.text.lines().flat_map(wrap::parts);
        parts.map(|p| (p.1, t.bold))
    });
    let spaces = [false, true]
        .into_iter()
        .flat_map(|b| [("x x", b), ("xx", b)]);
    widths.measure(coverage, words.chain(spaces), parse)?;

    let mut long = Vec::new();
    for t in wrapped {
        let max = t.wrap.unwrap_or_default() * MEASURE_SIZE / t.size;
        for (_, run) in t.text.lines().flat_map(wrap::parts) {
            if widths.of(coverage, run, t.bold) > max {
                long.extend(
                    run.char_indices()
                        .map(|(i, c)| (&run[i..i + c.len_utf8()], t.bold)),
                );
            }
        }
    }
    widths.measure(coverage, long, parse)?;
    Ok(widths)
}

fn lines_of(t: &Text, widths: &Widths, coverage: &fonts::Coverage) -> Vec<String> {
    let paragraphs = t.text.split('\n').map(|l| l.trim_end_matches('\r'));
    let Some(max) = t.wrap else {
        return paragraphs.map(str::to_owned).collect();
    };
    let scale = t.size / MEASURE_SIZE;
    let width = |run: &str| widths.of(coverage, run, t.bold) * scale;
    let space = (width("x x") - width("xx")).max(0.0);
    paragraphs
        .flat_map(|p| wrap::lines(p, max, space, &width))
        .collect()
}

/// The data URI of a raster file of a sane size; `None` for anything else.
fn data_uri(bytes: &[u8]) -> Option<String> {
    let mime = match bytes {
        [0x89, b'P', b'N', b'G', ..] => "image/png",
        [0xff, 0xd8, 0xff, ..] => "image/jpeg",
        [b'G', b'I', b'F', b'8', ..] => "image/gif",
        [b'R', b'I', b'F', b'F', _, _, _, _, b'W', b'E', b'B', b'P', ..] => "image/webp",
        _ => return None,
    };
    let size = imagesize::blob_size(bytes).ok()?;
    let sane = bytes.len() <= MAX_IMAGE_BYTES
        && size.width.saturating_mul(size.height) <= MAX_IMAGE_PIXELS;
    sane.then(|| {
        let data = base64::engine::general_purpose::STANDARD.encode(bytes);
        format!("data:{mime};base64,{data}")
    })
}

/// Parses SVG with the fonts of this computer.
pub fn parser() -> impl Fn(&str) -> Result<usvg::Tree, String> {
    let options = usvg::Options {
        fontdb: fonts::database(),
        font_resolver: fonts::resolver(),
        // Only the data written here is a picture: nothing is read from a path.
        image_href_resolver: usvg::ImageHrefResolver {
            resolve_string: Box::new(|_, _| None),
            ..usvg::ImageHrefResolver::default()
        },
        ..usvg::Options::default()
    };
    move |svg| {
        usvg::Tree::from_str(svg, &options).map_err(|e| format!("the page could not be drawn: {e}"))
    }
}

pub fn write(
    sheet: &Sheet,
    options: &Options,
    parse: &dyn Fn(&str) -> Result<usvg::Tree, String>,
) -> Result<String, String> {
    let view = sheet.view;
    if !real_rect(&view) || view.w <= 0.0 || view.h <= 0.0 {
        return Err("the page has no size".to_owned());
    }
    if sheet.items.len() > MAX_ITEMS {
        return Err("the page has too many items".to_owned());
    }
    let items = sheet.items.iter().filter(|i| drawable(i));
    let texts = items.clone().filter_map(|i| match i {
        Item::Text(t) => Some(t),
        _ => None,
    });
    if texts.clone().map(|t| t.text.len()).sum::<usize>() > MAX_TEXT_BYTES {
        return Err("the page has too much text".to_owned());
    }
    let family = fonts::family(options.font_family);
    let coverage = fonts::Coverage::new(&family);
    let mut widths = widths_of(texts, &coverage, parse)?;
    let (ascent, descent) = fonts::ascent_descent(&fonts::database(), &family);
    // One asset drawn many times is read and encoded once.
    let mut files: HashMap<&str, Option<Arc<str>>> = HashMap::new();

    let mut out = format!(
        r#"<svg xmlns="http://www.w3.org/2000/svg" width="{}" height="{}" viewBox="{} {} {} {}">"#,
        view.w, view.h, view.x, view.y, view.w, view.h
    );
    if let Some(bg) = sheet.background {
        boxed(&mut out, view, 0.0, Some(bg), None);
    }
    let mut clips = 0usize;
    let clip = |out: &mut String, clips: &mut usize, r: Rect, radius: f64| {
        let id = *clips;
        *clips += 1;
        let _ = write!(out, r#"<clipPath id="c{id}">"#);
        rect_tag(out, r, radius);
        let _ = write!(out, r#"/></clipPath><g clip-path="url(#c{id})">"#);
    };
    for item in items {
        match item {
            Item::Rect {
                rect,
                radius,
                fill,
                border,
            } => boxed(&mut out, *rect, *radius, *fill, *border),
            Item::Ellipse {
                rect,
                fill: color,
                stroke,
            } => {
                if rect.w <= 0.0 || rect.h <= 0.0 {
                    continue;
                }
                let (rx, ry) = (rect.w / 2.0, rect.h / 2.0);
                let _ = write!(
                    out,
                    r#"<ellipse cx="{}" cy="{}" rx="{rx}" ry="{ry}""#,
                    rect.x + rx,
                    rect.y + ry
                );
                fill(&mut out, *color);
                if let Some((width, color)) = stroke {
                    paint(&mut out, "stroke", *color);
                    let _ = write!(out, r#" stroke-width="{width}""#);
                }
                out.push_str("/>");
            }
            Item::Line {
                points,
                width,
                color,
            } => {
                if *width <= 0.0 {
                    continue;
                }
                if let [(x, y)] = points[..] {
                    let _ = write!(out, r#"<circle cx="{x}" cy="{y}" r="{}""#, width / 2.0);
                    paint(&mut out, "fill", *color);
                } else {
                    out.push_str(r#"<path d="M"#);
                    for (x, y) in points {
                        let _ = write!(out, " {x} {y}");
                    }
                    let _ = write!(out, r#"" fill="none" stroke-width="{width}""#);
                    paint(&mut out, "stroke", *color);
                }
                out.push_str("/>");
            }
            Item::Text(t) => {
                if let Some(r) = t.clip {
                    if r.w <= 0.0 || r.h <= 0.0 {
                        continue;
                    }
                    clip(&mut out, &mut clips, r, 0.0);
                }
                let bottom = t.clip.map_or(view.y + view.h, |r| r.y + r.h);
                let drop = (t.line_height - (ascent + descent) * t.size) / 2.0 + ascent * t.size;
                let lines = lines_of(t, &widths, &coverage);
                for (i, line) in lines.iter().enumerate() {
                    let top = t.y + i as f64 * t.line_height;
                    if top >= bottom {
                        break;
                    }
                    if line.trim().is_empty() {
                        continue;
                    }
                    let runs = coverage.runs(line);
                    // A run after another starts where that one ends.
                    if runs.len() > 1 {
                        widths.measure(&coverage, runs.iter().map(|r| (r.1, t.bold)), parse)?;
                    }
                    let mut x = t.x;
                    for (family, run) in runs {
                        text_tag(&mut out, x, top + drop, t.size, t.bold, family);
                        paint(&mut out, "fill", t.color);
                        out.push('>');
                        escape(run, &mut out);
                        out.push_str("</text>");
                        x += widths.of(&coverage, run, t.bold) * t.size / MEASURE_SIZE;
                    }
                }
                if t.clip.is_some() {
                    out.push_str("</g>");
                }
            }
            Item::Icon {
                rect,
                name,
                width,
                color,
            } => {
                let side = rect.w.min(rect.h);
                if side <= 0.0 || *width <= 0.0 {
                    continue;
                }
                let at = (
                    rect.x + (rect.w - side) / 2.0,
                    rect.y + (rect.h - side) / 2.0,
                    side,
                );
                // The group's opacity, so that lines crossing each other do not darken.
                let [r, g, b, a] = color.0;
                let mut ink = format!(r##" stroke="#{r:02x}{g:02x}{b:02x}""##);
                if a < 255 {
                    let _ = write!(ink, r#" opacity="{}""#, f64::from(a) / 255.0);
                }
                icons::group(&mut out, name, at, *width, &ink);
            }
            Item::Image {
                rect,
                radius,
                opacity,
                asset,
            } => {
                if rect.w <= 0.0 || rect.h <= 0.0 {
                    continue;
                }
                let uri = files
                    .entry(asset.as_str())
                    .or_insert_with(|| {
                        (options.files)(asset)
                            .and_then(|bytes| data_uri(&bytes))
                            .map(Arc::from)
                    })
                    .clone();
                let opacity = if opacity.is_finite() {
                    opacity.clamp(0.0, 1.0)
                } else {
                    1.0
                };
                let Some(uri) = uri else {
                    let fade = |c: Color| c.faded(opacity);
                    boxed(
                        &mut out,
                        *rect,
                        *radius,
                        Some(fade(PLACEHOLDER_FILL)),
                        Some((1.0, fade(PLACEHOLDER_BORDER))),
                    );
                    continue;
                };
                clip(&mut out, &mut clips, *rect, *radius);
                let _ = write!(
                    out,
                    r#"<image x="{}" y="{}" width="{}" height="{}" opacity="{opacity}" preserveAspectRatio="none" href="{uri}"/></g>"#,
                    rect.x, rect.y, rect.w, rect.h
                );
            }
        }
    }
    out.push_str("</svg>");
    Ok(out)
}
