//! The picture `inspect_ui_frame` adds when asked (#420): what the app draws of one node, as a
//! PNG. A scene can be hostile, so everything is measured before it is drawn.

use super::{authorized, components, inspect_ui_frame, Args, ToolFail};
use crate::{app::AppState, mcp::ok_result, picture};
use base64::Engine as _;
use cboard_core::component::COMPONENT;
use cboard_core::policy::Action;
use cboard_core::scene::{SceneError, SceneNodeKind};
use cboard_core::style::Styles;
use cboard_export::canvas::{scene_layers, sheet, Built, Node, Nothing};
use cboard_export::{Item, Options, Sheet};
use cboard_storage::access::Principal;
use cboard_sync::scene::{design_tokens, node_json, styles_of};
use image::codecs::png::{CompressionType, FilterType, PngEncoder};
use image::{ExtendedColorType, ImageEncoder as _, ImageFormat, ImageReader};
use loro::LoroDoc;
use rusqlite::OptionalExtension;
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};
use std::io::Cursor;
use std::sync::Arc;
use tokio::sync::Semaphore;

/// Longest side of the picture, in pixels.
const MAX_SIDE: f64 = 1568.0;
/// The PNG export's two pixels for each page px.
const SCALE: f64 = 2.0;
/// Most bytes of the base64 of the picture.
const MAX_BASE64: usize = 1_000_000;
const MAX_PNG: usize = MAX_BASE64 / 4 * 3;
const MAX_LAYERS: usize = 5_000;
/// Text and meta of the layers drawn, the mains of their copies counted once for each copy.
const MAX_SCENE_BYTES: usize = 4_000_000;
const MAX_TEXT_BYTES: usize = 200_000;
/// Characters outside ASCII: each one may be looked for in every font of the computer.
const MAX_CHARACTERS: usize = 2_000;
/// Pixels painted, all layers together: overlapping layers cost time, not size.
const MAX_PAINTED: f64 = 400e6;
/// Picture files of the scene: pixels read, then bytes and pixels drawn.
const MAX_SOURCE_PIXELS: u64 = 160_000_000;
const MAX_DRAWN_BYTES: usize = 32_000_000;
const MAX_DRAWN_PIXELS: u64 = 200_000_000;
/// Picture files made smaller at the same time, and the pixels they may hold between them.
const AT_ONCE: usize = 8;
const AT_ONCE_PIXELS: u64 = 24_000_000;
/// Pictures drawn at the same time.
static DRAWING: Semaphore = Semaphore::const_new(2);

const TOO_LARGE: &str = "it is too large to draw";
const NOT_DRAWN: &str = "it could not be drawn";

struct Scene {
    root: String,
    chosen: Option<String>,
    nodes: Vec<Node>,
    styles: Styles,
}

/// `inspect_ui_frame` with `picture`: today's text, and the picture after it.
pub async fn call(st: &Arc<AppState>, p: Principal, id: String, a: Args, limit: usize) -> Value {
    let node = a
        .get("node_id")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_owned();
    let mode = a
        .get("mode")
        .and_then(Value::as_str)
        .unwrap_or("default")
        .to_owned();
    let data = match inspect_ui_frame(st, p.clone(), id.clone(), a).await {
        Ok(data) => data,
        Err(f) => return crate::mcp::fail_result(&f),
    };
    let drawn = draw(st, p, id, node, mode).await;
    let (note, image) = match drawn {
        Ok((png, w, h)) => (json!({"width": w, "height": h}), Some(png)),
        Err(reason) => (json!({"reason": reason}), None),
    };
    let mut data = data;
    data["picture"] = note.clone();
    let mut out = ok_result(&data, limit);
    // A reply cut for its length still says what became of the picture.
    if let Some(text) = out["content"][0]["text"].as_str() {
        if let Ok(mut body) = serde_json::from_str::<Value>(text) {
            if body["truncated"] == true && body.get("data").is_none() {
                body["picture"] = note;
                out["content"][0]["text"] = body.to_string().into();
            }
        }
    }
    if let (Some(png), Some(content)) = (image, out["content"].as_array_mut()) {
        content.push(json!({"type": "image", "data": png, "mimeType": "image/png"}));
    }
    out
}

async fn draw(
    st: &Arc<AppState>,
    p: Principal,
    id: String,
    node: String,
    mode: String,
) -> Result<(String, u32, u32), String> {
    let failed = |_: ToolFail| NOT_DRAWN.to_owned();
    let id = authorized(st, p, id, Action::BoardRead, None)
        .await
        .map_err(failed)?;
    let _permit = DRAWING.acquire().await.map_err(|_| NOT_DRAWN.to_owned())?;
    let scene = st
        .scene
        .read(&id, |d| collect(d, &node, &mode))
        .await
        .map_err(|_| NOT_DRAWN.to_owned())??;
    let st = Arc::clone(st);
    tokio::task::spawn_blocking(move || {
        // The permit goes with the work: a caller that hangs up does not free it early.
        let _permit = _permit;
        render(&st, &id, scene)
    })
    .await
    .unwrap_or_else(|_| Err(NOT_DRAWN.to_owned()))
}

/// Replaces `{"$token": "name"}` with the token's value in `mode`, or in `default`.
fn with_tokens(v: &mut Value, tokens: &Value, mode: &str) {
    match v {
        Value::Object(o) if o.len() == 1 && o.get("$token").is_some_and(Value::is_string) => {
            let name = o["$token"].as_str().unwrap_or_default();
            let hit = tokens[mode]
                .get(name)
                .or_else(|| tokens["default"].get(name));
            if let Some(value) = hit.map(|h| h["value"].clone()) {
                *v = value;
            }
        }
        Value::Object(o) => o.values_mut().for_each(|x| with_tokens(x, tokens, mode)),
        Value::Array(a) => a.iter_mut().for_each(|x| with_tokens(x, tokens, mode)),
        _ => {}
    }
}

fn read(doc: &LoroDoc, id: &str) -> Result<Value, SceneError> {
    let mut node = node_json(doc, id)?;
    // Not drawn, and both can be large.
    if let Some(o) = node.as_object_mut() {
        o.remove("richtext");
        o.remove("backlinks");
    }
    Ok(node)
}

fn weight(node: &Value) -> usize {
    node["text"].as_str().map_or(0, str::len) + node["meta"].to_string().len()
}

/// The nodes to draw `asked` from: itself, what is in it, what it is in, and the mains of the
/// copies among them.
fn collect(doc: &LoroDoc, asked: &str, mode: &str) -> Result<Scene, String> {
    let gone = |_: SceneError| NOT_DRAWN.to_owned();
    let mut top = read(doc, asked).map_err(gone)?;
    let mut above = Vec::new();
    while let Some(parent) = top["parent"].as_str().map(str::to_owned) {
        if above.len() >= 256 {
            return Err(TOO_LARGE.to_owned());
        }
        above.push(top);
        top = read(doc, &parent).map_err(gone)?;
    }
    above.push(top);
    // `above` runs from the asked node up; a page only holds layers, anything else is one.
    let page = above
        .last()
        .is_some_and(|n| n["kind"] == SceneNodeKind::SpatialCanvas.as_str());
    let root = match above.last() {
        Some(n) if page => n["id"].as_str().unwrap_or_default().to_owned(),
        _ => String::new(),
    };
    let chosen = (root != asked).then(|| asked.to_owned());

    let mut found = Vec::new();
    let mut bytes = 0;
    let mut stack: Vec<(String, usize)> = vec![(asked.to_owned(), 0)];
    while let Some((id, position)) = stack.pop() {
        if found.len() >= MAX_LAYERS {
            return Err(TOO_LARGE.to_owned());
        }
        let mut node = read(doc, &id).map_err(gone)?;
        node["position"] = json!(position);
        bytes += weight(&node);
        if bytes > MAX_SCENE_BYTES {
            return Err(TOO_LARGE.to_owned());
        }
        for (i, child) in node["children"]
            .as_array()
            .into_iter()
            .flatten()
            .enumerate()
        {
            stack.extend(child.as_str().map(|c| (c.to_owned(), i)));
        }
        found.push(node);
    }
    found.extend(above.into_iter().skip(1));
    components::mains(&|id| read(doc, id), &mut found).map_err(gone)?;
    if found.len() > 2 * MAX_LAYERS || copied_bytes(&found) > MAX_SCENE_BYTES {
        return Err(TOO_LARGE.to_owned());
    }

    let tokens = design_tokens(doc);
    let styles = styles_of(doc);
    let nodes = found
        .into_iter()
        .map(|mut j| {
            let mut meta = j["meta"].take();
            with_tokens(&mut meta, &tokens, mode);
            let text = j["text"].as_str().unwrap_or_default().to_owned();
            // What the scene table holds as the title.
            let title = meta
                .get("title")
                .or_else(|| meta.get("name"))
                .and_then(Value::as_str)
                .unwrap_or_else(|| text.lines().next().unwrap_or_default())
                .chars()
                .take(200)
                .collect();
            let id = j["id"].as_str().unwrap_or_default().to_owned();
            Node {
                kind: j["kind"].as_str().unwrap_or_default().to_owned(),
                // The page itself is not a layer of itself.
                parent: j["parent"]
                    .as_str()
                    .map(str::to_owned)
                    .or_else(|| (id != root).then(String::new)),
                position: j["position"].as_i64().unwrap_or(0),
                title,
                text,
                meta,
                id,
            }
        })
        .collect();
    Ok(Scene {
        root,
        chosen,
        nodes,
        styles,
    })
}

/// How much the copies among `nodes` would hold once their mains' layers are written out.
fn copied_bytes(nodes: &[Value]) -> usize {
    let mut children: HashMap<&str, Vec<&Value>> = HashMap::new();
    let mut by_id = HashMap::new();
    for n in nodes {
        by_id.insert(n["id"].as_str().unwrap_or_default(), n);
        if let Some(p) = n["parent"].as_str() {
            children.entry(p).or_default().push(n);
        }
    }
    fn size<'a>(
        id: &'a str,
        by_id: &HashMap<&'a str, &'a Value>,
        children: &HashMap<&'a str, Vec<&'a Value>>,
        known: &mut HashMap<&'a str, usize>,
        depth: usize,
    ) -> usize {
        if let Some(&n) = known.get(id) {
            return n;
        }
        let Some(&node) = by_id.get(id) else { return 0 };
        if depth > 128 {
            return 0;
        }
        // A loop counts once.
        known.insert(id, 0);
        let mut total = weight(node);
        let named = node["meta"][COMPONENT].as_str();
        let inside = children.get(id).into_iter().flatten();
        for next in inside.filter_map(|c| c["id"].as_str()).chain(named) {
            total = total.saturating_add(size(next, by_id, children, known, depth + 1));
        }
        known.insert(id, total);
        total
    }
    let mut known = HashMap::new();
    nodes
        .iter()
        .filter_map(|n| n["meta"][COMPONENT].as_str())
        .fold(0usize, |total, main| {
            total.saturating_add(size(main, &by_id, &children, &mut known, 0))
        })
}

fn render(st: &AppState, project: &str, scene: Scene) -> Result<(String, u32, u32), String> {
    let layers = scene_layers(&scene.root, scene.nodes, &scene.styles);
    if layers.len() > MAX_LAYERS {
        return Err(TOO_LARGE.to_owned());
    }
    let drawn = sheet(
        &scene.root,
        layers.iter().map(Built::layer),
        scene.chosen.as_deref(),
    )
    .map_err(|why| {
        match why {
            Nothing::Hidden => "it is hidden",
            Nothing::Gone => "it has no size",
            Nothing::Empty => "it is empty",
        }
        .to_owned()
    })?;
    let view = drawn.view;
    let longest = view.w.max(view.h);
    if !(view.w > 0.0 && view.h > 0.0) {
        return Err("it is empty".to_owned());
    }
    if !longest.is_finite() || longest > cboard_export::MAX_COORD {
        return Err(TOO_LARGE.to_owned());
    }
    let scale = SCALE.min(MAX_SIDE / longest);
    check(&drawn, scale)?;
    let files = pictures(st, project, &drawn, scale)?;
    let options = Options {
        // The app's text font: the system's.
        font_family: ".SystemUIFont",
        files: &|asset| files.get(asset).cloned(),
    };
    let (png, w, h) = cboard_export::to_png_within(&drawn, &options, scale, MAX_PNG, &encode_reply)
        .map_err(|_| NOT_DRAWN.to_owned())?;
    Ok((base64::engine::general_purpose::STANDARD.encode(png), w, h))
}

fn encode_png(rgba: &[u8], w: u32, h: u32, how: CompressionType) -> Result<Vec<u8>, String> {
    let mut out = Vec::new();
    PngEncoder::new_with_quality(&mut out, how, FilterType::Adaptive)
        .write_image(rgba, w, h, ExtendedColorType::Rgba8)
        .map_err(|e| e.to_string())?;
    Ok(out)
}

/// Quick compression, which takes a fraction of the drawing's time. The thorough one is tried
/// only when it could spare shrinking the picture.
fn encode_reply(rgba: &[u8], w: u32, h: u32) -> Result<Vec<u8>, String> {
    let quick = encode_png(rgba, w, h, CompressionType::Fast)?;
    if quick.len() <= MAX_PNG || quick.len() > 2 * MAX_PNG {
        return Ok(quick);
    }
    encode_png(rgba, w, h, CompressionType::Default)
}

/// The painter gives a layer that it clips or fades a surface as large as all of the layer's
/// content, up to this many times the picture on each side.
const SURFACE: f64 = 5.0;
/// A pixel of such a surface takes as long as this many painted ones (measured: 12 ns).
const SURFACE_COST: f64 = 4.0;

/// Text and overlapping area of what is about to be drawn.
fn check(drawn: &Sheet, scale: f64) -> Result<(), String> {
    let canvas = drawn.view.w * drawn.view.h * scale * scale;
    let surface = |w: f64, h: f64| {
        SURFACE_COST
            * (w * scale).min(SURFACE * drawn.view.w * scale)
            * (h * scale).min(SURFACE * drawn.view.h * scale)
    };
    let (mut text, mut painted) = (0, 0.0);
    let mut characters = HashSet::new();
    for item in &drawn.items {
        painted += match item {
            Item::Rect { rect, .. } | Item::Ellipse { rect, .. } | Item::Image { rect, .. } => {
                (rect.w * rect.h * scale * scale).min(canvas)
            }
            Item::Icon {
                rect, width, color, ..
            } => {
                let side = rect.w.min(rect.h) * (1.0 + width / 24.0);
                if color.0[3] < 255 {
                    surface(side, side)
                } else {
                    (side * side * scale * scale).min(canvas)
                }
            }
            Item::Text(t) => {
                text += t.text.len();
                if text <= MAX_TEXT_BYTES {
                    characters.extend(t.text.chars().filter(|c| !c.is_ascii()));
                }
                // Lines are not wrapped here, and those below the box are not drawn.
                let line = t.text.lines().map(|l| l.chars().count()).max().unwrap_or(0);
                let lines = t.text.lines().count() as f64 * t.line_height;
                let below = t.clip.map_or(f64::MAX, |r| r.h + t.line_height);
                surface(line as f64 * t.size, lines.min(below))
            }
            Item::Line { .. } => 0.0,
        };
    }
    if text > MAX_TEXT_BYTES || characters.len() > MAX_CHARACTERS || painted > MAX_PAINTED {
        return Err(TOO_LARGE.to_owned());
    }
    Ok(())
}

/// The picture files the sheet shows, no larger than they are drawn. One that cannot be read is
/// left out, and the painter draws a box in its place.
fn pictures(
    st: &AppState,
    project: &str,
    drawn: &Sheet,
    scale: f64,
) -> Result<HashMap<String, Vec<u8>>, String> {
    // By asset: the largest width and height it is drawn at, and how often.
    let mut wanted: HashMap<&str, (f64, f64, usize)> = HashMap::new();
    for item in &drawn.items {
        if let Item::Image { rect, asset, .. } = item {
            let use_ = wanted.entry(asset).or_default();
            use_.0 = use_.0.max((rect.w * scale).min(MAX_SIDE));
            use_.1 = use_.1.max((rect.h * scale).min(MAX_SIDE));
            use_.2 += 1;
        }
    }
    let conn = st.db.reader().map_err(|_| NOT_DRAWN.to_owned())?;
    let mut shrunk = Shrunk::default();
    // Files are made smaller a few at a time, holding no more than `AT_ONCE_PIXELS` decoded.
    let mut batch = Vec::new();
    let mut held = 0u64;
    let mut read = 0u64;
    let at_once = std::thread::available_parallelism().map_or(1, |n| n.get().min(AT_ONCE));
    for (asset, (w, h, uses)) in wanted {
        let data: Option<Vec<u8>> = conn
            .query_row(
                "SELECT data FROM project_assets
                 WHERE project_id = ?1 AND sha256 = ?2 AND asset_kind = 'image'
                   AND byte_size <= ?3",
                rusqlite::params![project, asset, picture::MAX_UPLOAD as i64],
                |r| r.get(0),
            )
            .optional()
            .map_err(|_| NOT_DRAWN.to_owned())?;
        let Some(data) = data.filter(|d| d.len() <= picture::MAX_UPLOAD) else {
            continue;
        };
        // Files also come from other computers, so their size is checked before decoding.
        let Ok(info) = picture::inspect(&data) else {
            continue;
        };
        let source = u64::from(info.w) * u64::from(info.h);
        read += source;
        if read > MAX_SOURCE_PIXELS {
            return Err(TOO_LARGE.to_owned());
        }
        if batch.len() >= at_once || (held + source > AT_ONCE_PIXELS && !batch.is_empty()) {
            shrunk.add(&mut batch)?;
            held = 0;
        }
        held += source;
        batch.push((asset.to_owned(), data, w, h, uses));
    }
    shrunk.add(&mut batch)?;
    Ok(shrunk.files)
}

/// The files made smaller so far, and what they will cost to draw.
#[derive(Default)]
struct Shrunk {
    files: HashMap<String, Vec<u8>>,
    bytes: usize,
    pixels: u64,
}

impl Shrunk {
    fn add(&mut self, batch: &mut Vec<(String, Vec<u8>, f64, f64, usize)>) -> Result<(), String> {
        let done: Vec<_> = std::thread::scope(|scope| {
            let running: Vec<_> = batch
                .drain(..)
                .map(|(asset, data, w, h, uses)| {
                    scope.spawn(move || (asset, fitted(data, w, h), uses))
                })
                .collect();
            running.into_iter().filter_map(|r| r.join().ok()).collect()
        });
        for (asset, fitted, uses) in done {
            let Some((data, size)) = fitted else {
                continue;
            };
            self.bytes = self.bytes.saturating_add(data.len().saturating_mul(uses));
            self.pixels = self.pixels.saturating_add(size.saturating_mul(uses as u64));
            if self.bytes > MAX_DRAWN_BYTES || self.pixels > MAX_DRAWN_PIXELS {
                return Err(TOO_LARGE.to_owned());
            }
            self.files.insert(asset, data);
        }
        Ok(())
    }
}

/// The file, scaled down when it is larger than a box of `w` by `h`, and its pixel count.
fn fitted(data: Vec<u8>, w: f64, h: f64) -> Option<(Vec<u8>, u64)> {
    let format = image::guess_format(&data).ok()?;
    let open = || ImageReader::with_format(Cursor::new(&data), format);
    let (sw, sh) = open().into_dimensions().ok()?;
    let by = (w / f64::from(sw)).max(h / f64::from(sh));
    if by >= 1.0 {
        let pixels = u64::from(sw) * u64::from(sh);
        return Some((data, pixels));
    }
    let side = |v: u32| ((f64::from(v) * by).ceil() as u32).max(1);
    let (nw, nh) = (side(sw), side(sh));
    let small = open().decode().ok()?.thumbnail_exact(nw, nh);
    let out = if format == ImageFormat::Jpeg {
        let mut out = Vec::new();
        small.write_to(&mut Cursor::new(&mut out), format).ok()?;
        out
    } else {
        encode_png(small.to_rgba8().as_raw(), nw, nh, CompressionType::Fast).ok()?
    };
    Some((out, u64::from(nw) * u64::from(nh)))
}
