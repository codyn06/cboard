//! How the canvas paints scene nodes, as a [`Sheet`]. The app's export and the server's pictures
//! for agents both come through here.

mod scene;

pub use scene::{scene_layers, Built, Node};

use crate::{content_bounds, icons, Color, Item, Rect, Sheet, Text};
use cboard_canvas::{Aabb, Point};
use cboard_core::{component::CopyState, scene::SceneNodeKind};
use serde_json::Value;
use std::collections::{HashMap, HashSet};

pub const FRAME_TITLE_MIN_WIDTH_PX: f32 = 28.0;
pub const TEXT_LOD_MIN_PX: f32 = 5.5;
pub const ELLIPSE_PATH_MIN_PX: f32 = 24.0;
pub const MAX_RADIUS: f64 = 4096.0;
/// Room around the content of an exported page.
const PAGE_MARGIN: f64 = 24.0;

// The light theme's colours.
const PAGE: Color = Color::rgb(0xf1f5f9);
const SURFACE: Color = Color::rgb(0xf1f5f9);
const BORDER: Color = Color::rgb(0xcbd5e1);
const MUTED: Color = Color::rgb(0x475569);
pub const INK: Color = Color::rgb(0x0f172a);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Shape {
    Frame,
    Rect,
    Ellipse,
    Text,
    /// A `VectorPath` with `shape: "icon"` naming an icon there is.
    Icon,
    Other,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Paint {
    Default,
    None,
    Fixed(Color),
}

#[derive(Debug, Clone, PartialEq)]
pub struct Style {
    pub opacity: f32,
    pub radius: f32,
    pub fill: Paint,
    pub stroke: Paint,
    pub stroke_width: f32,
    pub font_size: f32,
    pub frame_title: String,
}

/// One layer as the painter needs it. A parent comes before its children and siblings bottom to
/// top.
pub struct Layer<'a> {
    pub id: &'a str,
    pub parent: &'a str,
    pub kind: Option<SceneNodeKind>,
    pub shape: Shape,
    /// Its own flag or one on something around it.
    pub hidden: bool,
    pub local: Option<Aabb>,
    pub style: Style,
    pub meta: &'a Value,
    pub text: &'a str,
    /// The state of a copy that cannot be shown, or `Ready`.
    pub copy: Option<CopyState>,
}

/// Why there is nothing to show.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Nothing {
    Hidden,
    Gone,
    Empty,
}

pub fn shape_of(kind: Option<SceneNodeKind>, meta: &Value) -> Shape {
    match kind {
        Some(SceneNodeKind::Frame) => Shape::Frame,
        Some(SceneNodeKind::TextNode) => Shape::Text,
        Some(SceneNodeKind::VectorPath) => match meta.get("shape").and_then(Value::as_str) {
            Some("ellipse") => Shape::Ellipse,
            // Another name, or none, draws as a box, as an older cboard draws every icon.
            Some("icon") if icon_of(meta).is_some() => Shape::Icon,
            _ => Shape::Rect,
        },
        _ => Shape::Other,
    }
}

/// The icon `meta` names, if there is one of that name.
pub fn icon_of(meta: &Value) -> Option<&'static str> {
    icons::find(meta.get("icon")?.as_str()?)
}

/// The style of a layer: `meta` is what it shows, `own` what it stores itself.
pub fn style_of(meta: &Value, own: &Value, title: &str, shape: Shape) -> Style {
    let number = |key: &str, default: f64, min: f64, max: f64| {
        meta.get(key)
            .and_then(Value::as_f64)
            .filter(|v| v.is_finite())
            .unwrap_or(default)
            .clamp(min, max) as f32
    };
    let paint = |key: &str| {
        meta.get(key)
            .and_then(Value::as_str)
            .map_or(Paint::Default, parse_paint)
    };
    let frame_title = if shape == Shape::Frame {
        own.get("title")
            .and_then(Value::as_str)
            .filter(|t| !t.is_empty())
            .unwrap_or(title)
            .replace(['\r', '\n'], " ")
    } else {
        String::new()
    };
    Style {
        opacity: number("opacity", 1.0, 0.0, 1.0),
        radius: number("radius", 0.0, 0.0, MAX_RADIUS),
        fill: paint("fill"),
        stroke: paint("stroke"),
        stroke_width: number(
            "stroke_width",
            if shape == Shape::Icon {
                f64::from(icons::STROKE_WIDTH)
            } else {
                1.0
            },
            0.0,
            64.0,
        ),
        font_size: number("font_size", 16.0, 6.0, 256.0),
        frame_title,
    }
}

pub fn parse_hex_color(raw: &str) -> Option<Color> {
    let trimmed = raw.trim();
    let hex = trimmed.strip_prefix('#').unwrap_or(trimmed);
    if !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    let byte = |i: usize| u8::from_str_radix(&hex[i..i + 2], 16).ok();
    let nibble = |i: usize| u8::from_str_radix(&hex[i..i + 1], 16).ok().map(|n| n * 17);
    Some(Color(match hex.len() {
        3 => [nibble(0)?, nibble(1)?, nibble(2)?, 255],
        4 => [nibble(0)?, nibble(1)?, nibble(2)?, nibble(3)?],
        6 => [byte(0)?, byte(2)?, byte(4)?, 255],
        8 => [byte(0)?, byte(2)?, byte(4)?, byte(6)?],
        _ => return None,
    }))
}

/// A CSS colour as the canvas reads one: `Paint::None` for `none`, and no answer at all for
/// anything it does not know.
pub fn parse_css_paint(raw: &str) -> Option<Paint> {
    let s = raw.trim().to_ascii_lowercase();
    let named = match s.as_str() {
        "none" => return Some(Paint::None),
        "transparent" => return Some(Paint::Fixed(Color([0, 0, 0, 0]))),
        "white" => Some(0xffffff),
        "black" => Some(0x000000),
        "red" => Some(0xef4444),
        "blue" => Some(0x3b82f6),
        "green" => Some(0x22c55e),
        "yellow" => Some(0xeab308),
        "orange" => Some(0xf97316),
        "purple" => Some(0xa855f7),
        "gray" | "grey" => Some(0x9ca3af),
        "slate" => Some(0x64748b),
        _ => None,
    };
    if let Some(rgb) = named {
        return Some(Paint::Fixed(Color::rgb(rgb)));
    }
    if s.starts_with('#') {
        return parse_hex_color(&s).map(Paint::Fixed);
    }
    let channel = |raw: &str| {
        let f: f32 = raw.parse().ok()?;
        f.is_finite().then(|| f.clamp(0.0, 255.0).round() as u8)
    };
    let inside = |open: &str| Some(s.strip_prefix(open)?.strip_suffix(')'));
    if let Some(Some(inner)) = inside("rgba(") {
        let parts: Vec<&str> = inner.split(',').map(str::trim).collect();
        if let [r, g, b, a] = parts[..] {
            let a: f32 = a.parse().ok().filter(|a: &f32| a.is_finite())?;
            let a = (a.clamp(0.0, 1.0) * 255.0).round() as u8;
            return Some(Paint::Fixed(Color([
                channel(r)?,
                channel(g)?,
                channel(b)?,
                a,
            ])));
        }
    }
    if let Some(Some(inner)) = inside("rgb(") {
        let parts: Vec<&str> = inner.split(',').map(str::trim).collect();
        if let [r, g, b] = parts[..] {
            return Some(Paint::Fixed(Color([
                channel(r)?,
                channel(g)?,
                channel(b)?,
                255,
            ])));
        }
    }
    None
}

pub fn parse_paint(raw: &str) -> Paint {
    parse_css_paint(raw).unwrap_or(Paint::Default)
}

pub fn quantize_font_px(raw_px: f32) -> f32 {
    let clamped = raw_px.clamp(TEXT_LOD_MIN_PX, 96.0);
    if clamped < 16.0 {
        (clamped * 2.0).round() * 0.5
    } else {
        clamped.round()
    }
}

pub fn should_cull_tiny_shape(raw_w: f32, raw_h: f32) -> bool {
    raw_w < 1.0 && raw_h < 1.0
}

pub fn should_use_ellipse_path(sw: f32, sh: f32) -> bool {
    sw >= ELLIPSE_PATH_MIN_PX && sh >= ELLIPSE_PATH_MIN_PX
}

/// The fill and the line a shape has when its layer says nothing, in the light theme.
fn default_paint(shape: Shape) -> (Color, Option<Color>) {
    match shape {
        Shape::Frame => (Color::rgb(0xffffff), Some(Color::rgb(0x94a3b8))),
        Shape::Rect => (Color::rgb(0xbfdbfe), None),
        Shape::Ellipse => (Color::rgb(0xbbf7d0), None),
        Shape::Icon => (Color([0, 0, 0, 0]), Some(INK)),
        Shape::Text | Shape::Other => (Color([0, 0, 0, 0]), None),
    }
}

/// What the canvas shows of the page whose root is `root`, or of one `chosen` node of it, in the
/// light theme: the layers only, without selection, handles, guides or grid.
pub fn sheet<'a>(
    root: &str,
    layers: impl IntoIterator<Item = Layer<'a>>,
    chosen: Option<&str>,
) -> Result<Sheet, Nothing> {
    // Where the children of each node start.
    let mut origins: HashMap<&str, Point> = HashMap::from([(root, Point::new(0.0, 0.0))]);
    let mut inside: HashSet<&str> = HashSet::new();
    let mut chosen_box = None;
    let mut chosen_group = false;
    let mut items = Vec::new();
    for layer in layers {
        let is_chosen = chosen == Some(layer.id);
        if layer.hidden {
            if is_chosen {
                return Err(Nothing::Hidden);
            }
            continue;
        }
        let Some(&origin) = origins.get(layer.parent) else {
            continue;
        };
        if is_chosen || inside.contains(layer.parent) {
            inside.insert(layer.id);
        }
        // A group draws nothing: its x and y place its children.
        if layer.kind == Some(SceneNodeKind::Group) {
            let at = |k: &str| {
                layer
                    .meta
                    .get(k)
                    .and_then(Value::as_f64)
                    .filter(|v| v.is_finite())
                    .unwrap_or(0.0)
            };
            origins.insert(layer.id, Point::new(origin.x + at("x"), origin.y + at("y")));
            chosen_group |= is_chosen;
            continue;
        }
        let Some(local) = layer.local else {
            continue;
        };
        let world = cboard_canvas::design::to_world(local, origin);
        origins.insert(layer.id, world.min);
        if is_chosen {
            chosen_box = Some(world);
        }
        if chosen.is_none() || inside.contains(layer.id) {
            // The title sits above its frame, so it is not part of the frame's own picture.
            paint_layer(&layer, world, !is_chosen, &mut items);
        }
    }
    let view = match (chosen, chosen_box) {
        (Some(_), Some(b)) => Rect::new(b.min.x, b.min.y, b.width(), b.height()),
        // A group reaches as far as what it shows.
        (Some(_), None) if chosen_group => content_bounds(&items).ok_or(Nothing::Empty)?,
        (Some(_), None) => return Err(Nothing::Gone),
        (None, _) => {
            let b = content_bounds(&items).ok_or(Nothing::Empty)?;
            Rect::new(
                b.x - PAGE_MARGIN,
                b.y - PAGE_MARGIN,
                b.w + 2.0 * PAGE_MARGIN,
                b.h + 2.0 * PAGE_MARGIN,
            )
        }
    };
    Ok(Sheet {
        view,
        background: chosen.is_none().then_some(PAGE),
        items,
    })
}

/// The words on the box that stands in for a copy that cannot be shown.
pub fn broken_words(state: CopyState) -> Option<&'static str> {
    Some(match state {
        CopyState::Ready => return None,
        CopyState::Missing => "Missing component",
        CopyState::Loop => "Component holds itself",
        CopyState::TooLarge => "Too many copies to show",
    })
}

/// One layer as the canvas paints it at zoom 1.
fn paint_layer(layer: &Layer, world: Aabb, titled: bool, out: &mut Vec<Item>) {
    let style = &layer.style;
    let opacity = style.opacity;
    let (raw_w, raw_h) = (world.width(), world.height());
    if opacity <= 0.0 || should_cull_tiny_shape(raw_w as f32, raw_h as f32) {
        return;
    }
    let (x, y) = (world.min.x, world.min.y);
    let (w, h) = (raw_w.max(1.0), raw_h.max(1.0));
    let rect = Rect::new(x, y, w, h);
    let radius = f64::from(style.radius);
    let (default_fill, default_stroke) = default_paint(layer.shape);
    let resolve = |paint: Paint, default: Option<Color>| {
        match paint {
            Paint::None => None,
            Paint::Fixed(c) => Some(c),
            Paint::Default => default,
        }
        .map(|c| c.faded(opacity))
        .filter(|c| c.0[3] > 0)
    };
    let fill = resolve(style.fill, Some(default_fill));
    let stroke = (style.stroke_width > 0.0)
        .then(|| resolve(style.stroke, default_stroke))
        .flatten()
        .map(|c| (f64::from(style.stroke_width.max(1.0)), c));

    let mut shape = |fill: Option<Color>, radius: f64| {
        if fill.is_some() || stroke.is_some() {
            out.push(Item::Rect {
                rect,
                radius,
                fill,
                border: stroke,
            });
        }
    };
    match layer.shape {
        Shape::Ellipse if should_use_ellipse_path(w as f32, h as f32) => {
            out.push(Item::Ellipse { rect, fill, stroke });
        }
        Shape::Ellipse => shape(fill, w.min(h) * 0.5),
        Shape::Text => shape(None, 0.0),
        // Its line is drawn along its shape, not around its box.
        Shape::Icon => {
            if let (Some(name), Some((_, color))) = (icon_of(layer.meta), stroke) {
                out.push(Item::Icon {
                    rect,
                    name: name.to_owned(),
                    width: f64::from(style.stroke_width),
                    color,
                });
            }
        }
        Shape::Frame | Shape::Rect | Shape::Other => shape(fill, radius),
    }

    if let Some(words) = layer.copy.and_then(broken_words) {
        out.push(Item::Rect {
            rect,
            radius: 4.0,
            fill: Some(SURFACE),
            border: Some((1.0, BORDER)),
        });
        out.push(Item::Text(Text {
            x: x + 8.0,
            y: y + 8.0,
            text: words.to_owned(),
            size: 12.0,
            line_height: 15.0,
            color: MUTED,
            bold: false,
            wrap: None,
            clip: Some(rect),
        }));
    }

    if layer.kind == Some(SceneNodeKind::ImageNode) {
        if let Some(asset) = layer.meta.get("asset").and_then(Value::as_str) {
            out.push(Item::Image {
                rect,
                radius,
                opacity,
                asset: asset.to_owned(),
            });
        }
    }

    if titled
        && layer.shape == Shape::Frame
        && !style.frame_title.is_empty()
        && w >= f64::from(FRAME_TITLE_MIN_WIDTH_PX)
    {
        let (size, line) = (12.0, 15.0);
        let top = y - line - 2.0;
        out.push(Item::Text(Text {
            x,
            y: top,
            text: style.frame_title.clone(),
            size,
            line_height: line,
            color: MUTED,
            bold: false,
            wrap: None,
            clip: Some(Rect::new(x, top - 2.0, w.max(24.0), line + 4.0)),
        }));
    }

    if layer.shape == Shape::Text && !layer.text.is_empty() {
        let ink = match style.fill {
            Paint::Fixed(c) => c,
            Paint::None | Paint::Default => INK,
        };
        let size = f64::from(quantize_font_px(style.font_size));
        out.push(Item::Text(Text {
            x,
            y,
            text: layer.text.to_owned(),
            size,
            line_height: size * 1.25,
            color: ink.faded(opacity),
            bold: false,
            wrap: None,
            clip: Some(rect),
        }));
    }
}
