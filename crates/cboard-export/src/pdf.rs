//! The parsed SVG of each page, drawn into a PDF: paths stay paths, and text is written as text
//! with a subset of its font embedded, so it can be selected and searched. Only what
//! [`crate::svg`] writes is handled: no gradients, masks, filters or patterns.

use krilla::{
    color::rgb,
    geom::{PathBuilder, Point, Size, Transform},
    num::NormalizedF32,
    page::PageSettings,
    paint::{Fill, FillRule, LineCap, LineJoin, Stroke},
    surface::Surface,
    text::{Font, GlyphId, KrillaGlyph},
    Data,
};
use std::{collections::HashMap, sync::Arc};
use usvg::{fontdb, tiny_skia_path::PathSegment};

/// A page px is 3/4 of a point.
const PT_PER_PX: f64 = 0.75;
/// The largest page side PDF readers accept, in points.
const MAX_SIDE_PT: f64 = 14_400.0;

pub struct Pdf {
    document: krilla::Document,
    /// Embedded once for the whole file.
    fonts: HashMap<fontdb::ID, Option<Font>>,
}

fn transform(t: usvg::Transform) -> Transform {
    Transform::from_row(t.sx, t.ky, t.kx, t.sy, t.tx, t.ty)
}

fn path(data: &usvg::tiny_skia_path::Path) -> Option<krilla::geom::Path> {
    let mut b = PathBuilder::new();
    for segment in data.segments() {
        match segment {
            PathSegment::MoveTo(p) => b.move_to(p.x, p.y),
            PathSegment::LineTo(p) => b.line_to(p.x, p.y),
            PathSegment::QuadTo(c, p) => b.quad_to(c.x, c.y, p.x, p.y),
            PathSegment::CubicTo(c, d, p) => b.cubic_to(c.x, c.y, d.x, d.y, p.x, p.y),
            PathSegment::Close => b.close(),
        }
    }
    b.finish()
}

fn color(paint: &usvg::Paint) -> Option<krilla::paint::Paint> {
    match paint {
        usvg::Paint::Color(c) => Some(rgb::Color::new(c.red, c.green, c.blue).into()),
        _ => None,
    }
}

fn opacity(o: usvg::Opacity) -> NormalizedF32 {
    NormalizedF32::new(o.get()).unwrap_or(NormalizedF32::ONE)
}

fn fill(fill: Option<&usvg::Fill>) -> Option<Fill> {
    let fill = fill?;
    Some(Fill {
        paint: color(fill.paint())?,
        opacity: opacity(fill.opacity()),
        rule: match fill.rule() {
            usvg::FillRule::NonZero => FillRule::NonZero,
            usvg::FillRule::EvenOdd => FillRule::EvenOdd,
        },
    })
}

fn stroke(stroke: Option<&usvg::Stroke>) -> Option<Stroke> {
    let stroke = stroke?;
    Some(Stroke {
        paint: color(stroke.paint())?,
        width: stroke.width().get(),
        miter_limit: stroke.miterlimit().get(),
        line_cap: match stroke.linecap() {
            usvg::LineCap::Butt => LineCap::Butt,
            usvg::LineCap::Round => LineCap::Round,
            usvg::LineCap::Square => LineCap::Square,
        },
        line_join: match stroke.linejoin() {
            usvg::LineJoin::Miter | usvg::LineJoin::MiterClip => LineJoin::Miter,
            usvg::LineJoin::Round => LineJoin::Round,
            usvg::LineJoin::Bevel => LineJoin::Bevel,
        },
        opacity: opacity(stroke.opacity()),
        dash: None,
    })
}

impl Pdf {
    pub fn new() -> Self {
        Self {
            document: krilla::Document::new(),
            fonts: HashMap::new(),
        }
    }

    pub fn add_page(&mut self, tree: &usvg::Tree) -> Result<(), String> {
        let (w, h) = (
            f64::from(tree.size().width()),
            f64::from(tree.size().height()),
        );
        let scale = PT_PER_PX.min(MAX_SIDE_PT / w.max(h));
        let size = PageSettings::from_wh((w * scale) as f32, (h * scale) as f32)
            .ok_or("the page has no size")?;
        let mut page = self.document.start_page_with(size);
        let mut surface = page.surface();
        surface.push_transform(&Transform::from_scale(scale as f32, scale as f32));
        let fonts = &mut self.fonts;
        draw_group(&mut surface, tree.root(), tree.fontdb(), fonts);
        surface.pop();
        surface.finish();
        page.finish();
        Ok(())
    }

    pub fn finish(self) -> Result<Vec<u8>, String> {
        self.document
            .finish()
            .map_err(|e| format!("the PDF could not be written: {e:?}"))
    }
}

type Fonts = HashMap<fontdb::ID, Option<Font>>;

fn draw_group(
    surface: &mut Surface,
    group: &usvg::Group,
    db: &fontdb::Database,
    fonts: &mut Fonts,
) {
    surface.push_transform(&transform(group.transform()));
    let clip = group.clip_path().and_then(|c| {
        c.root().children().iter().find_map(|n| match n {
            usvg::Node::Path(p) => path(p.data()),
            _ => None,
        })
    });
    if let Some(clip) = &clip {
        surface.push_clip_path(clip, &FillRule::NonZero);
    }
    let faded = group.opacity().get() < 1.0;
    if faded {
        surface.push_opacity(opacity(group.opacity()));
    }
    for node in group.children() {
        match node {
            usvg::Node::Group(g) => draw_group(surface, g, db, fonts),
            usvg::Node::Path(p) if p.is_visible() => {
                let Some(data) = path(p.data()) else { continue };
                let (fill, stroke) = (fill(p.fill()), stroke(p.stroke()));
                if fill.is_some() || stroke.is_some() {
                    surface.set_fill(fill);
                    surface.set_stroke(stroke);
                    surface.draw_path(&data);
                }
            }
            usvg::Node::Text(t) => {
                for span in t.layouted().iter().filter(|s| s.visible) {
                    surface.set_fill(fill(span.fill.as_ref()));
                    surface.set_stroke(None);
                    draw_glyphs(surface, &span.positioned_glyphs, db, fonts);
                }
            }
            usvg::Node::Image(image) => draw_image(surface, image, db, fonts),
            _ => {}
        }
    }
    if faded {
        surface.pop();
    }
    if clip.is_some() {
        surface.pop();
    }
    surface.pop();
}

fn draw_image(
    surface: &mut Surface,
    image: &usvg::Image,
    db: &fontdb::Database,
    fonts: &mut Fonts,
) {
    if !image.is_visible() {
        return;
    }
    let data = |bytes: &Arc<Vec<u8>>| Data::from(bytes.clone());
    let raster = match image.kind() {
        usvg::ImageKind::PNG(b) => krilla::image::Image::from_png(data(b), true),
        usvg::ImageKind::JPEG(b) => krilla::image::Image::from_jpeg(data(b), true),
        usvg::ImageKind::GIF(b) => krilla::image::Image::from_gif(data(b), true),
        usvg::ImageKind::WEBP(b) => krilla::image::Image::from_webp(data(b), true),
        usvg::ImageKind::SVG(tree) => return draw_group(surface, tree.root(), db, fonts),
    };
    // A file that does not decode is left out rather than failing the whole export.
    let size = image.size();
    if let (Ok(raster), Some(size)) = (raster, Size::from_wh(size.width(), size.height())) {
        surface.draw_image(raster, size);
    }
}

/// Where a glyph goes and how large it is. Glyphs of a page are upright: its transform is a
/// scale and a move.
struct Placed<'a> {
    glyph: &'a usvg::layout::PositionedGlyph,
    x: f32,
    y: f32,
}

/// Draws the glyphs in runs that share a font and a baseline, each with the text it shows.
fn draw_glyphs(
    surface: &mut Surface,
    glyphs: &[usvg::layout::PositionedGlyph],
    db: &fontdb::Database,
    fonts: &mut Fonts,
) {
    let placed: Vec<Placed> = glyphs
        .iter()
        .map(|glyph| {
            let t = glyph.transform();
            Placed {
                glyph,
                x: t.tx,
                y: t.ty,
            }
        })
        .collect();
    let same = |a: &Placed, b: &Placed| {
        a.glyph.font == b.glyph.font && (a.y - b.y).abs() < 0.01 && b.x >= a.x
    };
    for run in placed.chunk_by(same) {
        let id = run[0].glyph.font;
        let font = fonts.entry(id).or_insert_with(|| {
            db.with_face_data(id, |data, index| {
                Font::new(Data::from(data.to_vec()), index)
            })
            .flatten()
        });
        let Some(font) = font.clone() else { continue };
        let size = run[0].glyph.font_size();
        let mut text = String::new();
        let mut out = Vec::with_capacity(run.len());
        // Glyphs of one cluster share its text, which only the last of them carries.
        let mut waiting = 0;
        for (i, p) in run.iter().enumerate() {
            let start = text.len();
            text.push_str(&p.glyph.text);
            let advance = run.get(i + 1).map_or(0.0, |next| (next.x - p.x) / size);
            out.push(KrillaGlyph::new(
                GlyphId::new(p.glyph.id.0),
                advance,
                0.0,
                0.0,
                0.0,
                start..text.len(),
                None,
            ));
            if p.glyph.text.is_empty() {
                waiting += 1;
            } else {
                let range = start..text.len();
                let from = out.len() - 1 - waiting;
                for g in &mut out[from..] {
                    g.text_range = range.clone();
                }
                waiting = 0;
            }
        }
        surface.draw_glyphs(
            Point::from_xy(run[0].x, run[0].y),
            &out,
            font,
            &text,
            size,
            false,
        );
    }
}
