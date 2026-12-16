use cboard_canvas::design::{world_boxes, LocalNode};
use cboard_canvas::{bounds_from_meta, Aabb, Camera, Item, Point, SceneIndex, MAX_ZOOM, MIN_ZOOM};
use cboard_core::scene::SceneNodeKind;
use gpui_kit::{rgba, Rgba};
use serde::Deserialize;
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};

pub const ZOOM_STEP: f64 = 1.25;
pub const FIT_PAD: f64 = 48.0;
const GRID_CELL: f64 = 256.0;

#[derive(Debug, Clone, Deserialize)]
pub struct SceneNode {
    pub id: String,
    pub kind: String,
    #[serde(default)]
    pub parent: Option<String>,
    #[serde(default)]
    pub position: i64,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub text: String,
    #[serde(default)]
    pub meta: Value,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct DesignPage {
    pub id: String,
    #[serde(default)]
    pub title: String,
}

impl DesignPage {
    pub fn display_title(&self) -> &str {
        if self.title.trim().is_empty() {
            "Untitled page"
        } else {
            &self.title
        }
    }
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct CreatedSceneNode {
    #[serde(default)]
    pub client_id: Option<String>,
    #[serde(default)]
    pub node_id: String,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct SceneOpsReply {
    #[serde(default)]
    pub applied: usize,
    #[serde(default)]
    pub created: Vec<CreatedSceneNode>,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct SceneResponse {
    #[serde(default)]
    pub nodes: Vec<SceneNode>,
    #[serde(default)]
    pub truncated: bool,
    #[serde(default)]
    pub canvases: Vec<String>,
    #[serde(default)]
    pub designs: Vec<String>,
    #[serde(default)]
    pub design_pages: Vec<DesignPage>,
}

const NEW_PAGE_CLIENT_ID: &str = "new-page";

/// Returns the first `"Page N"` title not already taken in `pages`.
pub fn next_page_title(pages: &[DesignPage]) -> String {
    (pages.len() + 1..)
        .map(|n| format!("Page {n}"))
        .find(|t| !pages.iter().any(|p| p.title == *t))
        .unwrap_or_else(|| "Page 1".to_owned())
}

pub fn create_page_ops(title: &str) -> Value {
    json!([{
        "op": "create",
        "kind": "SpatialCanvas",
        "client_id": NEW_PAGE_CLIENT_ID,
        "meta": {
            "title": title.trim(),
            "surface": "design"
        }
    }])
}

pub fn created_page_id(reply: &SceneOpsReply) -> Option<String> {
    reply
        .created
        .iter()
        .find(|c| c.client_id.as_deref() == Some(NEW_PAGE_CLIENT_ID))
        .map(|c| c.node_id.clone())
        .filter(|id| !id.is_empty())
}

pub fn rename_page_ops(page: &DesignPage, title: &str) -> Option<Value> {
    let trimmed = title.trim();
    (!trimmed.is_empty() && trimmed != page.title).then(|| {
        json!([{
            "op": "set_meta",
            "node": page.id,
            "key": "title",
            "value": trimmed
        }])
    })
}

pub fn delete_page_ops(page_id: &str) -> Value {
    json!([{ "op": "delete", "node": page_id }])
}

/// Computes the next active page id after deleting `deleted_id`.
/// If the active page wasn't deleted, it remains active; otherwise prefers the
/// next sibling (or previous if deleting the last entry), or `None` when empty.
pub fn next_page_after_delete(
    pages: &[DesignPage],
    deleted_id: &str,
    active_id: Option<&str>,
) -> Option<String> {
    if let Some(cur) = active_id {
        if cur != deleted_id && pages.iter().any(|p| p.id == cur) {
            return Some(cur.to_owned());
        }
    }
    let idx = pages.iter().position(|p| p.id == deleted_id)?;
    if idx + 1 < pages.len() {
        Some(pages[idx + 1].id.clone())
    } else if idx > 0 {
        Some(pages[idx - 1].id.clone())
    } else {
        None
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Shape {
    Frame,
    Rect,
    Ellipse,
    Text,
    Other,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum PaintColor {
    Default,
    None,
    Fixed(Rgba),
}

#[derive(Debug, Clone)]
pub struct LayerStyle {
    pub opacity: f32,
    pub radius: f32,
    pub fill: PaintColor,
    pub stroke: PaintColor,
    pub frame_title: String,
}

#[derive(Debug, Clone)]
pub struct Layer {
    pub node: SceneNode,
    pub kind: Option<SceneNodeKind>,
    pub shape: Shape,
    pub depth: usize,
    pub local: Option<Aabb>,
    pub world: Option<Aabb>,
    pub style: LayerStyle,
}

impl Layer {
    pub fn parent(&self) -> &str {
        self.node.parent.as_deref().unwrap_or_default()
    }

    pub fn kind_name(&self) -> &str {
        match self.shape {
            Shape::Frame => "Frame",
            Shape::Rect => "Rectangle",
            Shape::Ellipse => "Ellipse",
            Shape::Text => "Text",
            Shape::Other => self.node.kind.as_str(),
        }
    }

    pub fn name(&self) -> String {
        let title_or_text = if self.shape == Shape::Text {
            self.node.text.chars().take(24).collect::<String>()
        } else {
            self.node
                .meta
                .get("title")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .map(str::to_owned)
                .unwrap_or_else(|| self.node.title.clone())
        };
        if title_or_text.trim().is_empty() {
            self.kind_name().to_owned()
        } else {
            title_or_text
        }
    }

    pub fn label(&self) -> String {
        let name = self.name();
        if name == self.kind_name() {
            name
        } else {
            format!("{} · {name}", self.kind_name())
        }
    }
}

fn parse_paint_color(meta: &Value, key: &str) -> PaintColor {
    match meta.get(key).and_then(Value::as_str) {
        Some(raw) if raw.trim().eq_ignore_ascii_case("none") => PaintColor::None,
        Some(raw) => parse_css_color(raw).map_or(PaintColor::Default, PaintColor::Fixed),
        None => PaintColor::Default,
    }
}

fn build_layer_style(n: &SceneNode, shape: Shape) -> LayerStyle {
    let opacity = n
        .meta
        .get("opacity")
        .and_then(Value::as_f64)
        .filter(|v| v.is_finite())
        .unwrap_or(1.0)
        .clamp(0.0, 1.0) as f32;
    let radius = n
        .meta
        .get("radius")
        .and_then(Value::as_f64)
        .filter(|v| v.is_finite())
        .unwrap_or(0.0)
        .max(0.0) as f32;
    let fill = parse_paint_color(&n.meta, "fill");
    let stroke = parse_paint_color(&n.meta, "stroke");
    let frame_title = if shape == Shape::Frame {
        n.meta
            .get("title")
            .and_then(Value::as_str)
            .filter(|t| !t.is_empty())
            .unwrap_or(n.title.as_str())
            .replace(['\r', '\n'], " ")
    } else {
        String::new()
    };
    LayerStyle {
        opacity,
        radius,
        fill,
        stroke,
        frame_title,
    }
}

fn shape_of(kind: Option<SceneNodeKind>, meta: &Value) -> Shape {
    match kind {
        Some(SceneNodeKind::Frame) => Shape::Frame,
        Some(SceneNodeKind::TextNode) => Shape::Text,
        Some(SceneNodeKind::VectorPath) => match meta.get("shape").and_then(Value::as_str) {
            Some("ellipse") => Shape::Ellipse,
            _ => Shape::Rect,
        },
        _ => Shape::Other,
    }
}

#[derive(Debug, Clone)]
pub struct DesignScene {
    pub root: String,
    pub truncated: bool,
    layers: Vec<Layer>,
    by_id: HashMap<String, usize>,
    children: HashMap<String, Vec<usize>>,
    pub index: SceneIndex,
}

impl DesignScene {
    pub fn new(resp: &SceneResponse, root: &str) -> Self {
        let mut kids: HashMap<&str, Vec<&SceneNode>> = HashMap::new();
        for n in &resp.nodes {
            if let Some(p) = n.parent.as_deref() {
                kids.entry(p).or_default().push(n);
            }
        }
        for list in kids.values_mut() {
            list.sort_by_key(|n| n.position);
        }

        let locals: Vec<LocalNode> = resp
            .nodes
            .iter()
            .map(|n| LocalNode {
                id: &n.id,
                parent: n.parent.as_deref(),
                local: bounds_from_meta(&n.meta),
            })
            .collect();
        let world = world_boxes(root, &locals);

        let mut layers = Vec::new();
        let mut seen = HashSet::new();
        let mut stack: Vec<(&SceneNode, usize)> = kids
            .get(root)
            .map(|l| l.iter().rev().map(|n| (*n, 0)).collect())
            .unwrap_or_default();

        while let Some((n, depth)) = stack.pop() {
            if !seen.insert(n.id.as_str()) {
                continue;
            }
            let kind = SceneNodeKind::parse(&n.kind);
            let shape = shape_of(kind, &n.meta);
            let style = build_layer_style(n, shape);
            layers.push(Layer {
                node: n.clone(),
                kind,
                shape,
                depth,
                local: bounds_from_meta(&n.meta),
                world: world.get(n.id.as_str()).copied(),
                style,
            });
            if let Some(l) = kids.get(n.id.as_str()) {
                stack.extend(l.iter().rev().map(|c| (*c, depth + 1)));
            }
        }

        let by_id: HashMap<String, usize> = layers
            .iter()
            .enumerate()
            .map(|(i, l)| (l.node.id.clone(), i))
            .collect();
        let mut children: HashMap<String, Vec<usize>> = HashMap::new();
        for (i, l) in layers.iter().enumerate() {
            children.entry(l.parent().to_owned()).or_default().push(i);
        }

        let items = layers
            .iter()
            .enumerate()
            .filter_map(|(z, l)| {
                Some(Item {
                    id: l.node.id.clone(),
                    kind: l.kind,
                    z: z as i64,
                    bounds: l.world?,
                })
            })
            .collect();

        Self {
            root: root.to_owned(),
            truncated: resp.truncated,
            layers,
            by_id,
            children,
            index: SceneIndex::new(GRID_CELL, items),
        }
    }

    pub fn layers(&self) -> &[Layer] {
        &self.layers
    }

    pub fn get(&self, id: &str) -> Option<&Layer> {
        self.by_id.get(id).map(|&i| &self.layers[i])
    }

    /// Topmost sibling first, each followed by its children, matching the Layers panel order.
    pub fn rows(&self) -> Vec<&Layer> {
        self.row_indices(false)
            .into_iter()
            .map(|i| &self.layers[i])
            .collect()
    }

    /// Flattened layer indices into [`Self::layers`] in Layers-panel order.
    pub fn row_indices(&self, frames_only: bool) -> Vec<usize> {
        fn walk(s: &DesignScene, parent: &str, frames_only: bool, out: &mut Vec<usize>) {
            for &i in s.children.get(parent).into_iter().flatten().rev() {
                let layer = &s.layers[i];
                if !frames_only || layer.shape == Shape::Frame {
                    out.push(i);
                }
                walk(s, &layer.node.id, frames_only, out);
            }
        }
        let mut out = Vec::with_capacity(self.layers.len());
        walk(self, &self.root, frames_only, &mut out);
        out
    }

    pub fn layer_index(&self, id: &str) -> Option<usize> {
        self.by_id.get(id).copied()
    }

    pub fn bounds(&self) -> Option<Aabb> {
        self.layers.iter().filter_map(|l| l.world).reduce(|a, b| {
            Aabb::from_corners(
                Point::new(a.min.x.min(b.min.x), a.min.y.min(b.min.y)),
                Point::new(a.max.x.max(b.max.x), a.max.y.max(b.max.y)),
            )
        })
    }

    pub fn is_empty(&self) -> bool {
        self.layers.is_empty()
    }

    /// Topmost drawable layer containing `world_point`.
    pub fn hit_test(&self, world_point: Point) -> Option<&Layer> {
        let probe = Aabb::from_corners(world_point, world_point);
        self.index
            .visible(&probe)
            .into_iter()
            .rev()
            .find(|item| item.bounds.contains(world_point))
            .and_then(|item| self.get(&item.id))
    }

    pub fn keep(&self, selected: Option<String>) -> Option<String> {
        selected.filter(|id| self.by_id.contains_key(id))
    }
}

pub fn fit_camera(content: Option<Aabb>, view_w: f64, view_h: f64, pad: f64) -> Camera {
    let Some(b) = content else {
        return Camera::default();
    };
    if !view_w.is_finite() || !view_h.is_finite() || view_w <= 0.0 || view_h <= 0.0 {
        return Camera::default();
    }
    let avail_w = (view_w - pad * 2.0).max(32.0);
    let avail_h = (view_h - pad * 2.0).max(32.0);
    let cw = b.width().max(1.0);
    let ch = b.height().max(1.0);
    let zoom = (avail_w / cw)
        .min(avail_h / ch)
        .min(1.0)
        .clamp(MIN_ZOOM, MAX_ZOOM);
    let cx = (b.min.x + b.max.x) * 0.5;
    let cy = (b.min.y + b.max.y) * 0.5;
    let origin = Point::new(cx - (view_w * 0.5) / zoom, cy - (view_h * 0.5) / zoom);
    Camera::new(origin, zoom)
}

pub fn zoom_percent(cam: &Camera) -> u32 {
    (cam.zoom() * 100.0).round().clamp(10.0, 800.0) as u32
}

pub fn field_value(layer: &Layer, key: &str) -> String {
    match key {
        "x" => fmt_num(layer.local.map(|b| b.min.x)),
        "y" => fmt_num(layer.local.map(|b| b.min.y)),
        "w" => fmt_num(layer.local.map(|b| b.width())),
        "h" => fmt_num(layer.local.map(|b| b.height())),
        "fill" => layer
            .node
            .meta
            .get("fill")
            .and_then(Value::as_str)
            .unwrap_or("default")
            .to_owned(),
        "stroke" => layer
            .node
            .meta
            .get("stroke")
            .and_then(Value::as_str)
            .unwrap_or("none")
            .to_owned(),
        "radius" => fmt_num(layer.node.meta.get("radius").and_then(Value::as_f64)),
        "opacity" => {
            let op = layer
                .node
                .meta
                .get("opacity")
                .and_then(Value::as_f64)
                .filter(|v| v.is_finite())
                .unwrap_or(1.0)
                .clamp(0.0, 1.0);
            format!("{:.0}%", op * 100.0)
        }
        _ => String::new(),
    }
}

fn fmt_num(v: Option<f64>) -> String {
    match v.filter(|n| n.is_finite()) {
        Some(n) if (n.fract()).abs() < 0.05 => format!("{:.0}", n.round()),
        Some(n) => format!("{n:.1}"),
        None => "—".to_owned(),
    }
}

pub fn parse_css_color(raw: &str) -> Option<Rgba> {
    let s = raw.trim().to_ascii_lowercase();
    if s.is_empty() || s == "none" {
        return None;
    }
    if s == "transparent" {
        return Some(rgba(0x0000_0000));
    }
    match s.as_str() {
        "white" => return Some(rgba(0xffff_ffff)),
        "black" => return Some(rgba(0x0000_00ff)),
        "red" => return Some(rgba(0xef44_44ff)),
        "blue" => return Some(rgba(0x3b82_f6ff)),
        "green" => return Some(rgba(0x22c5_5eff)),
        "yellow" => return Some(rgba(0xeab3_08ff)),
        "orange" => return Some(rgba(0xf973_16ff)),
        "purple" => return Some(rgba(0xa855_f7ff)),
        "gray" | "grey" => return Some(rgba(0x9ca3_afff)),
        "slate" => return Some(rgba(0x6474_8bff)),
        _ => {}
    }

    if let Some(hex_str) = s.strip_prefix('#') {
        if !hex_str.is_ascii() {
            return None;
        }
        let bytes = hex_str.as_bytes();
        let expand = |b: u8| -> Option<u8> {
            let n = (b as char).to_digit(16)? as u8;
            Some(n * 17)
        };
        let (r, g, b, a) = match bytes.len() {
            3 => (expand(bytes[0])?, expand(bytes[1])?, expand(bytes[2])?, 255),
            4 => (
                expand(bytes[0])?,
                expand(bytes[1])?,
                expand(bytes[2])?,
                expand(bytes[3])?,
            ),
            6 => (
                u8::from_str_radix(&hex_str[0..2], 16).ok()?,
                u8::from_str_radix(&hex_str[2..4], 16).ok()?,
                u8::from_str_radix(&hex_str[4..6], 16).ok()?,
                255,
            ),
            8 => (
                u8::from_str_radix(&hex_str[0..2], 16).ok()?,
                u8::from_str_radix(&hex_str[2..4], 16).ok()?,
                u8::from_str_radix(&hex_str[4..6], 16).ok()?,
                u8::from_str_radix(&hex_str[6..8], 16).ok()?,
            ),
            _ => return None,
        };
        let packed = ((r as u32) << 24) | ((g as u32) << 16) | ((b as u32) << 8) | (a as u32);
        return Some(rgba(packed));
    }

    if let Some(inner) = s
        .strip_prefix("rgba(")
        .and_then(|rest| rest.strip_suffix(')'))
    {
        let parts: Vec<&str> = inner.split(',').map(str::trim).collect();
        if parts.len() == 4 {
            let r = parse_channel(parts[0])?;
            let g = parse_channel(parts[1])?;
            let b = parse_channel(parts[2])?;
            let a_f: f32 = parts[3].parse().ok()?;
            if !a_f.is_finite() {
                return None;
            }
            let a = (a_f.clamp(0.0, 1.0) * 255.0).round() as u8;
            return Some(rgba(
                ((r as u32) << 24) | ((g as u32) << 16) | ((b as u32) << 8) | (a as u32),
            ));
        }
    }

    if let Some(inner) = s
        .strip_prefix("rgb(")
        .and_then(|rest| rest.strip_suffix(')'))
    {
        let parts: Vec<&str> = inner.split(',').map(str::trim).collect();
        if parts.len() == 3 {
            let r = parse_channel(parts[0])?;
            let g = parse_channel(parts[1])?;
            let b = parse_channel(parts[2])?;
            return Some(rgba(
                ((r as u32) << 24) | ((g as u32) << 16) | ((b as u32) << 8) | 255,
            ));
        }
    }

    None
}

fn parse_channel(raw: &str) -> Option<u8> {
    let f: f32 = raw.parse().ok()?;
    if !f.is_finite() {
        return None;
    }
    Some(f.clamp(0.0, 255.0).round() as u8)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn parses_css_colors_and_rejects_garbage() {
        assert_eq!(parse_css_color("#fff"), Some(rgba(0xffff_ffff)));
        assert_eq!(parse_css_color("#1e293b"), Some(rgba(0x1e29_3bff)));
        assert_eq!(parse_css_color("#1e293b80"), Some(rgba(0x1e29_3b80)));
        assert_eq!(
            parse_css_color("rgba(37, 99, 235, 0.5)"),
            Some(rgba(0x2563_eb80))
        );
        assert_eq!(parse_css_color("rgb(10, 20, 30)"), Some(rgba(0x0a14_1eff)));
        assert_eq!(parse_css_color("transparent"), Some(rgba(0x0000_0000)));
        assert_eq!(parse_css_color("#€€"), None);
        assert_eq!(parse_css_color("#😀😀"), None);
        assert_eq!(parse_css_color("not-a-color"), None);
    }

    #[test]
    fn design_scene_computes_world_boxes_and_hit_tests_children_first() {
        let resp = SceneResponse {
            nodes: vec![
                SceneNode {
                    id: "frame1".into(),
                    kind: "Frame".into(),
                    parent: Some("root".into()),
                    position: 0,
                    title: "Hero".into(),
                    text: String::new(),
                    meta: json!({"x": 100.0, "y": 100.0, "w": 400.0, "h": 300.0}),
                },
                SceneNode {
                    id: "rect1".into(),
                    kind: "VectorPath".into(),
                    parent: Some("frame1".into()),
                    position: 0,
                    title: String::new(),
                    text: String::new(),
                    meta: json!({"x": 20.0, "y": 30.0, "w": 120.0, "h": 80.0}),
                },
                SceneNode {
                    id: "text1".into(),
                    kind: "TextNode".into(),
                    parent: Some("frame1".into()),
                    position: 1,
                    title: String::new(),
                    text: "Hello GPUI".into(),
                    meta: json!({"x": 20.0, "y": 140.0, "w": 200.0, "h": 32.0}),
                },
            ],
            truncated: false,
            canvases: vec!["root".into()],
            designs: vec!["root".into()],
            design_pages: vec![DesignPage {
                id: "root".into(),
                title: "Page 1".into(),
            }],
        };

        let scene = DesignScene::new(&resp, "root");
        assert_eq!(scene.layers().len(), 3);
        let rect = scene.get("rect1").unwrap();
        assert_eq!(rect.world, Some(Aabb::from_xywh(120.0, 130.0, 120.0, 80.0)));

        // Inside child rect -> child wins over enclosing frame.
        let hit = scene.hit_test(Point::new(150.0, 150.0)).unwrap();
        assert_eq!(hit.node.id, "rect1");

        // Inside frame outside children -> frame wins.
        let hit_frame = scene.hit_test(Point::new(450.0, 350.0)).unwrap();
        assert_eq!(hit_frame.node.id, "frame1");

        // Outside everything -> None.
        assert!(scene.hit_test(Point::new(10.0, 10.0)).is_none());
    }

    #[test]
    fn fit_camera_centers_content_and_zoom_at_preserves_anchor() {
        let box_world = Aabb::from_xywh(100.0, 200.0, 400.0, 200.0);
        let mut cam = fit_camera(Some(box_world), 1000.0, 600.0, FIT_PAD);
        assert!((cam.zoom() - 1.0).abs() < 1e-6);
        let center_screen = cam.world_to_screen(Point::new(300.0, 300.0));
        assert!((center_screen.x - 500.0).abs() < 1e-6);
        assert!((center_screen.y - 300.0).abs() < 1e-6);

        let anchor = Point::new(420.0, 260.0);
        let before = cam.screen_to_world(anchor);
        cam.zoom_at(anchor, ZOOM_STEP);
        let after = cam.screen_to_world(anchor);
        assert!((before.x - after.x).abs() < 1e-6);
        assert!((before.y - after.y).abs() < 1e-6);
        assert_eq!(zoom_percent(&cam), 125);
    }

    #[test]
    fn page_lifecycle_helpers_and_delete_fallback() {
        let pages = vec![
            DesignPage {
                id: "p1".into(),
                title: "Page 1".into(),
            },
            DesignPage {
                id: "p2".into(),
                title: "Page 2".into(),
            },
            DesignPage {
                id: "p3".into(),
                title: "Page 4".into(),
            },
        ];
        assert_eq!(next_page_title(&pages), "Page 5");
        assert_eq!(next_page_title(&[]), "Page 1");

        let create = create_page_ops("  Specs ");
        assert_eq!(create[0]["op"], "create");
        assert_eq!(create[0]["kind"], "SpatialCanvas");
        assert_eq!(create[0]["meta"]["title"], "Specs");
        assert_eq!(create[0]["meta"]["surface"], "design");

        let reply = SceneOpsReply {
            applied: 1,
            created: vec![CreatedSceneNode {
                client_id: Some("new-page".into()),
                node_id: "12@34".into(),
            }],
        };
        assert_eq!(created_page_id(&reply).as_deref(), Some("12@34"));

        assert!(rename_page_ops(&pages[0], "  ").is_none());
        assert!(rename_page_ops(&pages[0], "Page 1").is_none());
        let ren = rename_page_ops(&pages[0], " Overview ").unwrap();
        assert_eq!(ren[0]["op"], "set_meta");
        assert_eq!(ren[0]["node"], "p1");
        assert_eq!(ren[0]["value"], "Overview");

        let del = delete_page_ops("p2");
        assert_eq!(del[0]["op"], "delete");
        assert_eq!(del[0]["node"], "p2");

        // Deleting inactive page keeps active page.
        assert_eq!(
            next_page_after_delete(&pages, "p2", Some("p1")).as_deref(),
            Some("p1")
        );
        // Deleting active middle page picks next sibling.
        assert_eq!(
            next_page_after_delete(&pages, "p2", Some("p2")).as_deref(),
            Some("p3")
        );
        // Deleting active last page picks previous sibling.
        assert_eq!(
            next_page_after_delete(&pages, "p3", Some("p3")).as_deref(),
            Some("p2")
        );
        // Deleting sole page returns None.
        assert_eq!(next_page_after_delete(&pages[..1], "p1", Some("p1")), None);
    }
}
