//! A layer as CSS declarations (#420). Only numbers, parsed colours and fixed words are written,
//! so nothing typed into the document can end up in the text.

use super::{DesignScene, Layer, PaintColor, Shape};
use cboard_core::layout::{self, stack_axis, Axis};
use cboard_core::scene::SceneNodeKind;
use cboard_export::canvas;
use gpui_kit::Rgba;
use serde_json::Value;

/// What the canvas draws text with.
const LINE_HEIGHT: f64 = 1.25;

fn number(v: f64) -> String {
    let text = format!("{v:.2}");
    let text = text.trim_end_matches('0').trim_end_matches('.');
    if text == "-0" { "0" } else { text }.to_owned()
}

fn length(v: f64) -> String {
    match number(v).as_str() {
        "0" => "0".to_owned(),
        n => format!("{n}px"),
    }
}

fn color(c: Rgba) -> String {
    let byte = |v: f32| (v.clamp(0.0, 1.0) * 255.0).round() as u8;
    let (r, g, b) = (byte(c.r), byte(c.g), byte(c.b));
    if byte(c.a) == 255 {
        format!("#{r:02x}{g:02x}{b:02x}")
    } else {
        format!("rgba({r}, {g}, {b}, {})", number(f64::from(c.a)))
    }
}

impl DesignScene {
    /// The declarations for layer `id`, one to a line. Colours left to the theme are not written.
    pub fn css(&self, id: &str) -> Option<String> {
        let layer = self.get(id)?;
        let world = layer.world?;
        let mut out: Vec<(&str, String)> = Vec::new();
        let parent = self.get(layer.parent());
        let in_flow = parent.is_some_and(|p| stack_axis(p.kind, &p.node.meta).is_some())
            && layer.node.meta.get(layout::ABSOLUTE) != Some(&Value::Bool(true));
        if !in_flow {
            let origin = parent.and_then(|p| p.world).map(|b| b.min);
            let (ox, oy) = origin.map_or((0.0, 0.0), |o| (o.x, o.y));
            out.push(("position", "absolute".to_owned()));
            out.push(("left", length(world.min.x - ox)));
            out.push(("top", length(world.min.y - oy)));
        }
        out.push(("width", length(world.width())));
        out.push(("height", length(world.height())));
        flexbox(layer, &mut out);

        let style = &layer.style;
        if layer.shape == Shape::Icon {
            // CSS has no icons: what it can say, and which drawing goes there.
            if let PaintColor::Fixed(c) = style.stroke {
                out.push(("color", color(c)));
            }
            out.push(("stroke-width", number(f64::from(style.stroke_width))));
            if style.opacity < 1.0 {
                out.push(("opacity", number(f64::from(style.opacity))));
            }
            let name = canvas::icon_of(&layer.node.meta)?;
            let declarations: String = out.iter().map(|(k, v)| format!("{k}: {v};\n")).collect();
            return Some(format!("/* Lucide icon: {name} */\n{declarations}"));
        }
        let fill = match style.fill {
            PaintColor::Fixed(c) => Some(color(c)),
            _ => None,
        };
        if layer.shape == Shape::Text {
            out.push(("font-size", length(f64::from(style.font_size))));
            out.push(("font-weight", "400".to_owned()));
            out.push(("line-height", number(LINE_HEIGHT)));
            out.push(("text-align", "left".to_owned()));
            out.extend(fill.map(|c| ("color", c)));
        } else if layer.kind != Some(SceneNodeKind::Group) {
            out.extend(fill.map(|c| ("background-color", c)));
        }
        if let PaintColor::Fixed(c) = style.stroke {
            if style.stroke_width > 0.0 {
                let width = length(f64::from(style.stroke_width));
                out.push(("border", format!("{width} solid {}", color(c))));
                // A row or column has it already.
                if !out.iter().any(|(key, _)| *key == "box-sizing") {
                    out.push(("box-sizing", "border-box".to_owned()));
                }
            }
        }
        if layer.shape == Shape::Ellipse {
            out.push(("border-radius", "50%".to_owned()));
        } else if style.radius > 0.0 {
            out.push(("border-radius", length(f64::from(style.radius))));
        }
        if style.opacity < 1.0 {
            out.push(("opacity", number(f64::from(style.opacity))));
        }
        Some(out.iter().map(|(k, v)| format!("{k}: {v};\n")).collect())
    }
}

fn flexbox(layer: &Layer, out: &mut Vec<(&str, String)>) {
    let meta = &layer.node.meta;
    let Some(axis) = stack_axis(layer.kind, meta) else {
        return;
    };
    let word = |key| match meta.get(key).and_then(Value::as_str) {
        Some("center") => "center",
        Some("end") => "flex-end",
        Some("space_between") => "space-between",
        _ => "flex-start",
    };
    let direction = match axis {
        Axis::Row => "row",
        Axis::Column => "column",
    };
    out.push(("display", "flex".to_owned()));
    out.push(("flex-direction", direction.to_owned()));
    // Rounded and limited as the layout itself reads them.
    let gap = meta.get(layout::GAP).and_then(Value::as_f64).unwrap_or(0.0);
    out.push(("gap", length(gap.round().clamp(0.0, 10_000.0))));
    let [top, right, bottom, left] = layout::padding(meta).map(|v| length(v as f64));
    out.push(("padding", format!("{top} {right} {bottom} {left}")));
    out.push(("box-sizing", "border-box".to_owned()));
    out.push(("align-items", word(layout::ALIGN).to_owned()));
    out.push(("justify-content", word(layout::JUSTIFY).to_owned()));
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scene::SceneNode;
    use serde_json::json;

    fn scene(nodes: &[(&str, &str, &str, Value)]) -> DesignScene {
        let nodes: Vec<SceneNode> = nodes
            .iter()
            .map(|(id, kind, parent, meta)| SceneNode {
                id: (*id).into(),
                kind: (*kind).into(),
                parent: Some((*parent).into()),
                position: 0,
                title: "*/ } a { b: c".into(),
                text: "url(evil); } body {".into(),
                meta: meta.clone(),
            })
            .collect();
        DesignScene::from_nodes("page", false, &nodes)
    }

    #[test]
    fn a_row_and_the_text_in_it_become_flexbox_and_font_rules() {
        let row = json!({"x": 10, "y": 20, "w": 300, "h": 100, "layout": "row", "layout_gap": 8,
            "layout_padding": [4, 6, 4, 6], "layout_align": "center",
            "layout_justify": "space_between", "fill": "#11223380", "stroke": "#000000",
            "stroke_width": 2, "opacity": 0.5});
        let text = json!({"shape": "text", "x": 0, "y": 0, "w": 80, "h": 20, "font_size": 14,
            "fill": "#ff0000"});
        let s = scene(&[("f", "Frame", "page", row), ("t", "TextNode", "f", text)]);
        assert_eq!(
            s.css("f").unwrap(),
            "position: absolute;\nleft: 10px;\ntop: 20px;\nwidth: 300px;\nheight: 100px;\n\
             display: flex;\nflex-direction: row;\ngap: 8px;\npadding: 4px 6px 4px 6px;\n\
             box-sizing: border-box;\nalign-items: center;\njustify-content: space-between;\n\
             background-color: rgba(17, 34, 51, 0.5);\nborder: 2px solid #000000;\n\
             opacity: 0.5;\n"
        );
        // Placed by the row, so it has no position of its own.
        let text = s.css("t").unwrap();
        assert!(text.starts_with("width: "), "{text}");
        assert!(text.ends_with(
            "font-size: 14px;\nfont-weight: 400;\nline-height: 1.25;\ntext-align: left;\n\
             color: #ff0000;\n"
        ));
    }

    #[test]
    fn nothing_from_the_document_is_written_as_it_stands() {
        let bad = "red; } body { x: y";
        let meta = json!({"shape": "ellipse", "x": 0, "y": 0, "w": 10.5, "h": 10, "fill": bad,
            "stroke": bad, "radius": bad, "opacity": bad, "title": bad});
        let s = scene(&[("e", "VectorPath", "page", meta)]);
        assert_eq!(
            s.css("e").unwrap(),
            "position: absolute;\nleft: 0;\ntop: 0;\nwidth: 10.5px;\nheight: 10px;\n\
             border-radius: 50%;\n"
        );
        assert_eq!(s.css("missing"), None);
    }
}
