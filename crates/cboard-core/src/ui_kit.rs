//! The built-in UI kit (#411): plain, neutral components made only from rectangles, ellipses,
//! text and icons. Placing one creates its main component on first use.

use crate::scene::{SceneNodeKind, SceneOp};
use serde_json::{json, Map, Value};

/// How a `component` value names a kit item before it has a main: `kit:<key>`.
pub const PREFIX: &str = "kit:";

const PAPER: &str = "#ffffff";
const INK: &str = "#111827";
const MUTED: &str = "#6b7280";
const LINE: &str = "#d1d5db";
const SOFT: &str = "#f3f4f6";
const SOLID: &str = "#1f2937";
const NONE: &str = "none";

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Shape {
    Rect,
    Ellipse,
    Text(&'static str),
    /// A Lucide icon by name, its lines in the part's `stroke`.
    Icon(&'static str),
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Part {
    pub name: &'static str,
    pub shape: Shape,
    pub x: f64,
    pub y: f64,
    pub w: f64,
    pub h: f64,
    pub fill: &'static str,
    pub stroke: &'static str,
    pub radius: f64,
    pub font_size: f64,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct KitItem {
    pub key: &'static str,
    pub name: &'static str,
    pub w: f64,
    pub h: f64,
    /// Bottom to top.
    pub parts: &'static [Part],
}

const fn part(
    name: &'static str,
    shape: Shape,
    at: (f64, f64, f64, f64),
    fill: &'static str,
) -> Part {
    Part {
        name,
        shape,
        x: at.0,
        y: at.1,
        w: at.2,
        h: at.3,
        fill,
        stroke: NONE,
        radius: 0.0,
        font_size: 14.0,
    }
}

const fn rect(
    name: &'static str,
    at: (f64, f64, f64, f64),
    fill: &'static str,
    radius: f64,
) -> Part {
    let mut p = part(name, Shape::Rect, at, fill);
    p.radius = radius;
    p
}

const fn outlined(
    name: &'static str,
    at: (f64, f64, f64, f64),
    fill: &'static str,
    radius: f64,
) -> Part {
    let mut p = rect(name, at, fill, radius);
    p.stroke = LINE;
    p
}

const fn dot(name: &'static str, at: (f64, f64, f64, f64), fill: &'static str) -> Part {
    part(name, Shape::Ellipse, at, fill)
}

/// An icon in `ink`. An older cboard shows its box, outlined.
const fn icon(
    name: &'static str,
    drawing: &'static str,
    at: (f64, f64, f64),
    ink: &'static str,
) -> Part {
    let mut p = part(name, Shape::Icon(drawing), (at.0, at.1, at.2, at.2), NONE);
    p.stroke = ink;
    p
}

/// A line of text; its box is one line of `size` high.
const fn text(
    name: &'static str,
    words: &'static str,
    x: f64,
    y: f64,
    w: f64,
    size: f64,
    ink: &'static str,
) -> Part {
    let mut p = part(name, Shape::Text(words), (x, y, w, size * 1.25 + 2.0), ink);
    p.font_size = size;
    p
}

const fn item(
    key: &'static str,
    name: &'static str,
    w: f64,
    h: f64,
    parts: &'static [Part],
) -> KitItem {
    KitItem {
        key,
        name,
        w,
        h,
        parts,
    }
}

pub const KIT: [KitItem; 14] = [
    item(
        "primary-button",
        "Primary button",
        120.0,
        36.0,
        &[
            rect("Background", (0.0, 0.0, 120.0, 36.0), SOLID, 8.0),
            text("Label", "Button", 38.0, 8.0, 60.0, 14.0, PAPER),
        ],
    ),
    item(
        "secondary-button",
        "Secondary button",
        120.0,
        36.0,
        &[
            outlined("Background", (0.0, 0.0, 120.0, 36.0), PAPER, 8.0),
            text("Label", "Button", 38.0, 8.0, 60.0, 14.0, INK),
        ],
    ),
    item(
        "text-field",
        "Text field",
        240.0,
        60.0,
        &[
            text("Label", "Label", 0.0, 0.0, 240.0, 12.0, MUTED),
            outlined("Box", (0.0, 22.0, 240.0, 36.0), PAPER, 6.0),
            text("Value", "Placeholder", 12.0, 30.0, 216.0, 14.0, MUTED),
        ],
    ),
    item(
        "search-field",
        "Search field",
        240.0,
        36.0,
        &[
            outlined("Box", (0.0, 0.0, 240.0, 36.0), PAPER, 18.0),
            icon("Lens", "search", (12.0, 10.0, 16.0), MUTED),
            text("Value", "Search", 38.0, 8.0, 186.0, 14.0, MUTED),
        ],
    ),
    item(
        "checkbox",
        "Checkbox",
        140.0,
        20.0,
        &[
            rect("Box", (0.0, 1.0, 18.0, 18.0), SOLID, 4.0),
            icon("Mark", "check", (2.0, 3.0, 14.0), PAPER),
            text("Label", "Checkbox", 28.0, 0.0, 112.0, 14.0, INK),
        ],
    ),
    item(
        "switch",
        "Switch",
        140.0,
        24.0,
        &[
            rect("Track", (0.0, 0.0, 44.0, 24.0), SOLID, 12.0),
            dot("Knob", (23.0, 3.0, 18.0, 18.0), PAPER),
            text("Label", "Switch", 54.0, 2.0, 86.0, 14.0, INK),
        ],
    ),
    item(
        "card",
        "Card",
        280.0,
        160.0,
        &[
            outlined("Background", (0.0, 0.0, 280.0, 160.0), PAPER, 10.0),
            text("Title", "Card title", 16.0, 16.0, 248.0, 16.0, INK),
            text(
                "Body",
                "Supporting text for this card.",
                16.0,
                44.0,
                248.0,
                13.0,
                MUTED,
            ),
            rect("Divider", (16.0, 110.0, 248.0, 1.0), LINE, 0.0),
            text("Action", "Open", 16.0, 126.0, 248.0, 13.0, INK),
        ],
    ),
    item(
        "list-row",
        "List row",
        320.0,
        56.0,
        &[
            rect("Background", (0.0, 0.0, 320.0, 56.0), PAPER, 0.0),
            icon("Icon", "circle-user", (12.0, 12.0, 32.0), MUTED),
            text("Title", "List item", 56.0, 9.0, 220.0, 14.0, INK),
            text("Detail", "Secondary line", 56.0, 30.0, 220.0, 12.0, MUTED),
            icon("Chevron", "chevron-right", (294.0, 20.0, 16.0), MUTED),
            rect("Divider", (0.0, 55.0, 320.0, 1.0), LINE, 0.0),
        ],
    ),
    item(
        "navigation-bar",
        "Navigation bar",
        720.0,
        56.0,
        &[
            outlined("Background", (0.0, 0.0, 720.0, 56.0), PAPER, 0.0),
            text("Title", "Product", 20.0, 17.0, 140.0, 16.0, INK),
            text("Link 1", "Home", 440.0, 18.0, 70.0, 14.0, INK),
            text("Link 2", "Projects", 520.0, 18.0, 80.0, 14.0, MUTED),
            text("Link 3", "Settings", 610.0, 18.0, 90.0, 14.0, MUTED),
        ],
    ),
    item(
        "tab-bar",
        "Tab bar",
        360.0,
        44.0,
        &[
            rect("Background", (0.0, 0.0, 360.0, 44.0), PAPER, 0.0),
            text("Tab 1", "Overview", 28.0, 12.0, 80.0, 14.0, INK),
            text("Tab 2", "Activity", 152.0, 12.0, 80.0, 14.0, MUTED),
            text("Tab 3", "Files", 278.0, 12.0, 60.0, 14.0, MUTED),
            rect("Divider", (0.0, 43.0, 360.0, 1.0), LINE, 0.0),
            rect("Selected", (0.0, 41.0, 120.0, 3.0), SOLID, 0.0),
        ],
    ),
    item(
        "side-navigation",
        "Side navigation",
        220.0,
        320.0,
        &[
            outlined("Background", (0.0, 0.0, 220.0, 320.0), PAPER, 0.0),
            text("Title", "Workspace", 16.0, 16.0, 188.0, 15.0, INK),
            rect("Selected", (8.0, 52.0, 204.0, 32.0), SOFT, 6.0),
            text("Item 1", "Home", 16.0, 58.0, 188.0, 14.0, INK),
            text("Item 2", "Projects", 16.0, 96.0, 188.0, 14.0, MUTED),
            text("Item 3", "Documents", 16.0, 132.0, 188.0, 14.0, MUTED),
            text("Item 4", "Settings", 16.0, 168.0, 188.0, 14.0, MUTED),
        ],
    ),
    item(
        "dialog",
        "Dialog",
        360.0,
        180.0,
        &[
            outlined("Background", (0.0, 0.0, 360.0, 180.0), PAPER, 12.0),
            text("Title", "Dialog title", 24.0, 22.0, 312.0, 17.0, INK),
            text(
                "Body",
                "Say what happens next.",
                24.0,
                58.0,
                312.0,
                13.0,
                MUTED,
            ),
            outlined("Cancel button", (144.0, 124.0, 92.0, 34.0), PAPER, 8.0),
            text("Cancel", "Cancel", 168.0, 131.0, 60.0, 14.0, INK),
            rect("Confirm button", (244.0, 124.0, 92.0, 34.0), SOLID, 8.0),
            text("Confirm", "Confirm", 264.0, 131.0, 66.0, 14.0, PAPER),
        ],
    ),
    item(
        "badge",
        "Badge",
        64.0,
        22.0,
        &[
            rect("Background", (0.0, 0.0, 64.0, 22.0), SOFT, 11.0),
            text("Label", "Badge", 14.0, 2.0, 46.0, 12.0, INK),
        ],
    ),
    item(
        "avatar",
        "Avatar",
        40.0,
        40.0,
        &[
            dot("Circle", (0.0, 0.0, 40.0, 40.0), LINE),
            text("Initials", "AB", 11.0, 11.0, 24.0, 13.0, INK),
        ],
    ),
];

/// The item with this key or name, whatever the case.
pub fn find(named: &str) -> Option<&'static KitItem> {
    let named = named.strip_prefix(PREFIX).unwrap_or(named).trim();
    KIT.iter()
        .find(|k| k.key.eq_ignore_ascii_case(named) || k.name.eq_ignore_ascii_case(named))
}

impl Part {
    pub fn kind(&self) -> SceneNodeKind {
        match self.shape {
            Shape::Text(_) => SceneNodeKind::TextNode,
            _ => SceneNodeKind::VectorPath,
        }
    }

    pub fn words(&self) -> Option<&'static str> {
        match self.shape {
            Shape::Text(words) => Some(words),
            _ => None,
        }
    }

    pub fn meta(&self) -> Map<String, Value> {
        let mut meta = Map::new();
        let mut set = |key: &str, value: Value| {
            meta.insert(key.to_owned(), value);
        };
        set("title", json!(self.name));
        set("x", json!(self.x));
        set("y", json!(self.y));
        set("w", json!(self.w));
        set("h", json!(self.h));
        set("fill", json!(self.fill));
        match self.shape {
            Shape::Rect => set("shape", json!("rect")),
            Shape::Ellipse => set("shape", json!("ellipse")),
            Shape::Text(_) => set("font_size", json!(self.font_size)),
            Shape::Icon(drawing) => {
                set("shape", json!("icon"));
                set("icon", json!(drawing));
            }
        }
        if self.stroke != NONE {
            set("stroke", json!(self.stroke));
            let width = match self.shape {
                Shape::Icon(_) => 2.0,
                _ => 1.0,
            };
            set("stroke_width", json!(width));
        }
        if self.radius > 0.0 {
            set("radius", json!(self.radius));
        }
        meta
    }
}

impl KitItem {
    /// The meta of this item's main component.
    pub fn meta(&self) -> Map<String, Value> {
        [
            ("title", json!(self.name)),
            (crate::component::KIT, json!(self.key)),
            ("x", json!(0.0)),
            ("y", json!(0.0)),
            ("w", json!(self.w)),
            ("h", json!(self.h)),
        ]
        .into_iter()
        .map(|(k, v)| (k.to_owned(), v))
        .collect()
    }

    /// The writes that make this item's main component at the scene root, with id `$client_id`.
    pub fn main_ops(&self, client_id: &str) -> Vec<SceneOp> {
        let create = |kind, parent: Option<String>, client_id, meta, text| SceneOp::Create {
            kind,
            parent,
            index: None,
            client_id,
            meta,
            text,
        };
        let main = create(
            SceneNodeKind::ComponentMaster,
            None,
            Some(client_id.to_owned()),
            self.meta(),
            None,
        );
        let parts = self.parts.iter().map(|p| {
            create(
                p.kind(),
                Some(format!("${client_id}")),
                None,
                p.meta(),
                p.words().map(str::to_owned),
            )
        });
        std::iter::once(main).chain(parts).collect()
    }
}

#[cfg(test)]
mod tests;
