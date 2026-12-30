//! A page of shapes, text and ink, written as SVG, PNG or PDF. The caller decides what is on the
//! page and how it looks; PNG and PDF are both made from the SVG, so the three agree.

pub mod canvas;
/// The rasteriser already linked here, for the desktop app.
pub use resvg::tiny_skia;
mod fonts;
pub mod icons;
mod pdf;
mod svg;
#[cfg(test)]
mod tests;
mod wrap;

/// Red, green, blue, alpha.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Color(pub [u8; 4]);

impl Color {
    pub const fn rgb(v: u32) -> Self {
        Self([(v >> 16) as u8, (v >> 8) as u8, v as u8, 255])
    }

    /// The same colour with its alpha times `by`.
    pub fn faded(self, by: f32) -> Self {
        let [r, g, b, a] = self.0;
        let a = (f32::from(a) * by.clamp(0.0, 1.0)).round() as u8;
        Self([r, g, b, a])
    }
}

/// A box in page px.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Rect {
    pub x: f64,
    pub y: f64,
    pub w: f64,
    pub h: f64,
}

impl Rect {
    pub const fn new(x: f64, y: f64, w: f64, h: f64) -> Self {
        Self { x, y, w, h }
    }
}

/// Text whose top-left is `(x, y)`, one line under the other.
#[derive(Debug, Clone, PartialEq)]
pub struct Text {
    pub x: f64,
    pub y: f64,
    pub text: String,
    pub size: f64,
    pub line_height: f64,
    pub color: Color,
    pub bold: bool,
    /// Break lines that are wider than this.
    pub wrap: Option<f64>,
    /// Nothing is drawn outside this box, and no line starts below it.
    pub clip: Option<Rect>,
}

/// One thing on a page, drawn over the ones before it.
#[derive(Debug, Clone, PartialEq)]
pub enum Item {
    Rect {
        rect: Rect,
        radius: f64,
        fill: Option<Color>,
        /// Width and colour of a border drawn inside the box.
        border: Option<(f64, Color)>,
    },
    Ellipse {
        rect: Rect,
        fill: Option<Color>,
        /// Width and colour of a line centred on the edge.
        stroke: Option<(f64, Color)>,
    },
    Text(Text),
    /// A line through `points`; one point is a dot.
    Line {
        points: Vec<(f64, f64)>,
        width: f64,
        color: Color,
    },
    /// The raster file the caller knows as `asset`; a neutral box when it has none.
    Image {
        rect: Rect,
        radius: f64,
        opacity: f32,
        asset: String,
    },
    /// The icon `name` of [`icons`], square in the middle of `rect`. `width` is the line width
    /// in the icon's 24 x 24 box.
    Icon {
        rect: Rect,
        name: String,
        width: f64,
        color: Color,
    },
}

#[derive(Debug, Clone, PartialEq)]
pub struct Sheet {
    /// The part of the page plane that is exported.
    pub view: Rect,
    pub background: Option<Color>,
    pub items: Vec<Item>,
}

/// The bytes of the file the caller knows by this name (its hash).
pub type Files<'a> = &'a (dyn Fn(&str) -> Option<Vec<u8>> + Sync);

pub struct Options<'a> {
    /// The font of the text, as the screen names it.
    pub font_family: &'a str,
    pub files: Files<'a>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Format {
    Svg,
    Png,
    Pdf,
}

impl Format {
    pub fn extension(self) -> &'static str {
        match self {
            Self::Svg => "svg",
            Self::Png => "png",
            Self::Pdf => "pdf",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Output {
    pub bytes: Vec<u8>,
    /// Characters no font on this computer has; they show as empty boxes.
    pub missing: Vec<char>,
}

/// PNG pixels per page px.
pub const PNG_SCALE: f64 = 2.0;
/// Longest side and largest area of a PNG: beyond this the picture takes over 160 MB to draw.
pub const MAX_PNG_SIDE: f64 = 16_384.0;
pub const MAX_PNG_PIXELS: f64 = 40_000_000.0;
/// Numbers further out than this do not come from a real page.
pub const MAX_COORD: f64 = 1e7;
pub const MAX_ITEMS: usize = 200_000;
/// Pages of a PDF laid out at the same time.
const MAX_LANES: usize = 8;
pub const MAX_PAGES: usize = 2_000;
/// Most bytes of text on one page.
pub const MAX_TEXT_BYTES: usize = 2_000_000;

/// The pixel size of the PNG of a `w` x `h` page, or why there cannot be one.
pub fn png_size(w: f64, h: f64) -> Result<(u32, u32), String> {
    let (pw, ph) = ((w * PNG_SCALE).ceil(), (h * PNG_SCALE).ceil());
    // Not `<`: a size that is not a number must fail too.
    let fits = pw >= 1.0 && ph >= 1.0 && pw.max(ph) <= MAX_PNG_SIDE && pw * ph <= MAX_PNG_PIXELS;
    if fits {
        Ok((pw as u32, ph as u32))
    } else {
        Err(format!(
            "the page is too large for a PNG ({pw} x {ph} pixels); export it as SVG or PDF"
        ))
    }
}

fn bounds_of(item: &Item) -> Option<Rect> {
    if !svg::drawable(item) {
        return None;
    }
    let grown = |r: Rect, by: f64| Rect::new(r.x - by, r.y - by, r.w + 2.0 * by, r.h + 2.0 * by);
    Some(match item {
        Item::Rect { rect, .. } | Item::Image { rect, .. } | Item::Icon { rect, .. } => *rect,
        Item::Ellipse { rect, stroke, .. } => grown(*rect, stroke.map_or(0.0, |s| s.0 / 2.0)),
        // Unclipped text has no measured width: count its first character cell per line.
        Item::Text(t) => t.clip.unwrap_or_else(|| {
            let lines = t.text.split('\n').count() as f64;
            Rect::new(t.x, t.y, t.wrap.unwrap_or(t.size), lines * t.line_height)
        }),
        Item::Line { points, width, .. } => points
            .iter()
            .map(|&(x, y)| Rect::new(x, y, 0.0, 0.0))
            .reduce(union)
            .map(|r| grown(r, width / 2.0))?,
    })
}

fn union(a: Rect, b: Rect) -> Rect {
    let (x, y) = (a.x.min(b.x), a.y.min(b.y));
    let w = (a.x + a.w).max(b.x + b.w) - x;
    let h = (a.y + a.h).max(b.y + b.h) - y;
    Rect::new(x, y, w, h)
}

/// The box around everything in `items`; `None` when nothing has a place.
pub fn content_bounds(items: &[Item]) -> Option<Rect> {
    items.iter().filter_map(bounds_of).reduce(union)
}

/// The characters that came out as the "no such glyph" box.
fn missing(tree: &usvg::Tree) -> Vec<char> {
    fn walk(group: &usvg::Group, out: &mut std::collections::BTreeSet<char>) {
        for node in group.children() {
            match node {
                usvg::Node::Group(g) => walk(g, out),
                usvg::Node::Text(t) => {
                    let glyphs = t.layouted().iter().flat_map(|s| &s.positioned_glyphs);
                    for glyph in glyphs.filter(|g| g.id.0 == 0) {
                        out.extend(glyph.text.chars().filter(|c| !c.is_whitespace()));
                    }
                }
                _ => {}
            }
        }
    }
    let mut out = std::collections::BTreeSet::new();
    walk(tree.root(), &mut out);
    out.into_iter().collect()
}

pub fn to_svg(sheet: &Sheet, options: &Options) -> Result<Output, String> {
    let parse = svg::parser();
    let svg = svg::write(sheet, options, &parse)?;
    let missing = missing(&parse(&svg)?);
    Ok(Output {
        bytes: svg.into_bytes(),
        missing,
    })
}

pub fn to_png(sheet: &Sheet, options: &Options) -> Result<Output, String> {
    let (w, h) = png_size(sheet.view.w, sheet.view.h)?;
    let parse = svg::parser();
    let tree = parse(&svg::write(sheet, options, &parse)?)?;
    let mut pixmap = resvg::tiny_skia::Pixmap::new(w, h).ok_or("not enough memory for the PNG")?;
    let scale = PNG_SCALE as f32;
    resvg::render(
        &tree,
        resvg::tiny_skia::Transform::from_scale(scale, scale),
        &mut pixmap.as_mut(),
    );
    Ok(Output {
        bytes: pixmap.encode_png().map_err(|e| e.to_string())?,
        missing: missing(&tree),
    })
}

/// Writes straight RGBA pixels of the given width and height as a PNG.
pub type EncodePng<'a> = &'a dyn Fn(&[u8], u32, u32) -> Result<Vec<u8>, String>;

/// The sheet as a PNG at `scale` pixels per page px, scaled down further until `encode` makes at
/// most `max_bytes` of it. Returns the file and its size in pixels.
pub fn to_png_within(
    sheet: &Sheet,
    options: &Options,
    mut scale: f64,
    max_bytes: usize,
    encode: EncodePng,
) -> Result<(Vec<u8>, u32, u32), String> {
    let parse = svg::parser();
    let tree = parse(&svg::write(sheet, options, &parse)?)?;
    let (w, h) = (sheet.view.w, sheet.view.h);
    for _ in 0..8 {
        // Rounding up must not add a pixel to a side that fits exactly.
        let side = |v: f64| ((v * scale - 1e-6).ceil() as u32).max(1);
        let (pw, ph) = (side(w), side(h));
        if f64::from(pw) * f64::from(ph) > MAX_PNG_PIXELS {
            break;
        }
        let mut pixmap =
            resvg::tiny_skia::Pixmap::new(pw, ph).ok_or("not enough memory for the PNG")?;
        let by = scale as f32;
        resvg::render(
            &tree,
            resvg::tiny_skia::Transform::from_scale(by, by),
            &mut pixmap.as_mut(),
        );
        let straight: Vec<u8> = pixmap
            .pixels()
            .iter()
            .flat_map(|p| {
                let c = p.demultiply();
                [c.red(), c.green(), c.blue(), c.alpha()]
            })
            .collect();
        let bytes = encode(&straight, pw, ph)?;
        if bytes.len() <= max_bytes {
            return Ok((bytes, pw, ph));
        }
        scale *= (max_bytes as f64 / bytes.len() as f64).sqrt() * 0.9;
    }
    Err("the page is too detailed for a picture".to_owned())
}

/// A PDF with one page per sheet, in order.
pub fn to_pdf(sheets: &[Sheet], options: &Options) -> Result<Output, String> {
    if sheets.is_empty() {
        return Err("there are no pages".to_owned());
    }
    if sheets.len() > MAX_PAGES {
        return Err(format!("there are more than {MAX_PAGES} pages"));
    }
    let parse = svg::parser();
    let mut pdf = pdf::Pdf::new();
    let mut absent = std::collections::BTreeSet::new();
    // Laying text out is nearly all the time, so a few pages are laid out at once. No more than
    // those are held, so memory does not grow with the drawn size of the whole file.
    let lanes = std::thread::available_parallelism().map_or(1, |n| n.get().min(MAX_LANES));
    let lay_out = |sheet: &Sheet| parse(&svg::write(sheet, options, &parse)?);
    for some in sheets.chunks(lanes) {
        let trees: Vec<Result<usvg::Tree, String>> = std::thread::scope(|scope| {
            let running: Vec<_> = some
                .iter()
                .map(|sheet| scope.spawn(|| lay_out(sheet)))
                .collect();
            running
                .into_iter()
                .map(|r| {
                    r.join()
                        .unwrap_or_else(|_| Err("a page could not be drawn".to_owned()))
                })
                .collect()
        });
        for tree in trees {
            let tree = tree?;
            absent.extend(missing(&tree));
            pdf.add_page(&tree)?;
        }
    }
    Ok(Output {
        bytes: pdf.finish()?,
        missing: absent.into_iter().collect(),
    })
}
