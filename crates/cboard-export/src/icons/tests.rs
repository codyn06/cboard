use super::*;
use crate::{Color, Item, Options, Rect, Sheet};

/// The attributes each element may have, all of them numbers or path data.
const ALLOWED: [(&str, &[&str]); 7] = [
    ("path", &["d"]),
    ("circle", &["cx", "cy", "r"]),
    ("ellipse", &["cx", "cy", "rx", "ry"]),
    ("rect", &["x", "y", "width", "height", "rx", "ry"]),
    ("line", &["x1", "y1", "x2", "y2"]),
    ("polyline", &["points"]),
    ("polygon", &["points"]),
];

fn sheet(items: Vec<Item>, side: f64) -> Sheet {
    Sheet {
        view: Rect::new(0.0, 0.0, side, side),
        background: None,
        items,
    }
}

fn options() -> Options<'static> {
    Options {
        font_family: "sans-serif",
        files: &|_| None,
    }
}

fn icon(name: &str, rect: Rect, color: Color) -> Item {
    Item::Icon {
        rect,
        name: name.to_owned(),
        width: 2.0,
        color,
    }
}

fn pixels(png: &[u8]) -> resvg::tiny_skia::Pixmap {
    resvg::tiny_skia::Pixmap::decode_png(png).unwrap()
}

#[test]
fn every_icon_is_simple_elements_with_numbers_and_draws() {
    assert!(data::DATA.len() >= 100);
    assert!(data::DATA.windows(2).all(|w| w[0].0 < w[1].0), "sorted");
    for &(name, words, body) in data::DATA {
        assert!(
            name.chars()
                .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-'),
            "{name}"
        );
        assert!(!words.contains(['<', '"', '&']), "{name}");
        for element in body.split_inclusive("/>") {
            let inner = element
                .strip_prefix('<')
                .and_then(|e| e.strip_suffix("/>"))
                .unwrap_or_else(|| panic!("{name}: {element}"));
            let (tag, mut rest) = inner.split_once(' ').unwrap();
            let (_, keys) = ALLOWED
                .iter()
                .find(|a| a.0 == tag)
                .unwrap_or_else(|| panic!("{name}: <{tag}>"));
            while !rest.is_empty() {
                let (key, after) = rest.split_once("=\"").unwrap();
                let (value, after) = after.split_once('"').unwrap();
                assert!(keys.contains(&key.trim()), "{name}: {key}");
                let path = key.trim() == "d";
                assert!(
                    value.chars().all(|c| c.is_ascii_digit()
                        || " ,.+-eE".contains(c)
                        || (path && "MmLlHhVvCcSsQqTtAaZz".contains(c))),
                    "{name}: {value}"
                );
                rest = after;
            }
        }
        let drawn = crate::to_png_within(
            &sheet(
                vec![icon(name, Rect::new(0.0, 0.0, 24.0, 24.0), Color::rgb(0))],
                24.0,
            ),
            &options(),
            1.0,
            usize::MAX,
            &png,
        )
        .unwrap();
        assert!(
            pixels(&drawn.0).pixels().iter().any(|p| p.alpha() > 0),
            "{name} draws nothing"
        );
    }
}

#[test]
fn icons_are_found_by_name_and_searched_by_words() {
    assert_eq!(find("search"), Some("search"));
    assert_eq!(find("Search"), None);
    assert_eq!(find("no-such"), None);
    assert_eq!(search("chevron right")[0], "chevron-right");
    // A word of the drawing, not of its name.
    assert!(
        search("magnifying").contains(&"search"),
        "{:?}",
        search("magnifying")
    );
    assert!(search("zzzz").is_empty());
    assert_eq!(search("").len(), data::DATA.len());
}

#[test]
fn the_canvas_mask_is_the_exported_drawing() {
    // A wide box: the icon keeps its shape, in the middle.
    let exported = crate::to_png_within(
        &sheet(
            vec![icon(
                "house",
                Rect::new(0.0, 0.0, 96.0, 48.0),
                Color::rgb(0),
            )],
            96.0,
        ),
        &options(),
        1.0,
        usize::MAX,
        &png,
    )
    .unwrap();
    let exported = pixels(&exported.0);
    let svg = mask("house", 48, 2.0).unwrap();
    let tree = usvg::Tree::from_str(&svg, &usvg::Options::default()).unwrap();
    let mut masked = resvg::tiny_skia::Pixmap::new(48, 48).unwrap();
    resvg::render(&tree, Default::default(), &mut masked.as_mut());
    for y in 0..48 {
        for x in 0..96u32 {
            let want = x
                .checked_sub(24)
                .filter(|x| *x < 48)
                .map_or(0, |x| masked.pixel(x, y).unwrap().alpha());
            let got = exported.pixel(x, y).unwrap().alpha();
            assert!(want.abs_diff(got) <= 1, "{x},{y}: {want} {got}");
        }
    }
}

#[test]
fn a_faded_icon_fades_as_one_shape_and_reaches_svg_and_pdf() {
    let red = Color([255, 0, 0, 128]);
    let page = sheet(
        vec![icon("plus", Rect::new(0.0, 0.0, 24.0, 24.0), red)],
        24.0,
    );
    let png = crate::to_png_within(&page, &options(), 4.0, usize::MAX, &png).unwrap();
    let strongest = pixels(&png.0).pixels().iter().map(|p| p.alpha()).max();
    // Where the two lines cross is no darker than elsewhere.
    assert_eq!(strongest, Some(128));
    let svg = String::from_utf8(crate::to_svg(&page, &options()).unwrap().bytes).unwrap();
    assert!(svg.contains(r#"stroke-linecap="round""#), "{svg}");
    let pdf = crate::to_pdf(std::slice::from_ref(&page), &options()).unwrap();
    let mut document = lopdf::Document::load_mem(&pdf.bytes).unwrap();
    document.decompress();
    let streams: Vec<u8> = document
        .objects
        .values()
        .filter_map(|o| o.as_stream().ok())
        .flat_map(|s| s.content.clone())
        .collect();
    let content = String::from_utf8_lossy(&streams);
    // Round caps and joins.
    assert!(
        content.contains("1 J") && content.contains("1 j"),
        "{content}"
    );
}

#[test]
fn every_icon_of_the_ui_kit_is_one_there_is() {
    use cboard_core::ui_kit::{Shape, KIT};
    let used: Vec<&str> = KIT
        .iter()
        .flat_map(|item| item.parts)
        .filter_map(|part| match part.shape {
            Shape::Icon(name) => Some(name),
            _ => None,
        })
        .collect();
    assert_eq!(used, ["search", "check", "circle-user", "chevron-right"]);
    assert!(used.iter().all(|name| find(name).is_some()));
}

/// The mask shows more than the box, so that a thick line is not cut off at its edge.
#[test]
fn the_mask_of_thick_lines_is_the_exported_drawing_too() {
    for width in [0.5f32, 3.0, 8.0, 64.0] {
        // The box is 48 pixels wide, so a unit is 2.
        let around = margin(width) as f64 * 2.0;
        let side = (48.0 + 2.0 * around) as u32;
        let mut thick = icon(
            "house",
            Rect::new(around, around, 48.0, 48.0),
            Color::rgb(0),
        );
        if let Item::Icon { width: w, .. } = &mut thick {
            *w = f64::from(width);
        }
        let exported = crate::to_png_within(
            &sheet(vec![thick], f64::from(side)),
            &options(),
            1.0,
            usize::MAX,
            &png,
        )
        .unwrap();
        let exported = pixels(&exported.0);
        let svg = mask("house", side, width).unwrap();
        let tree = usvg::Tree::from_str(&svg, &usvg::Options::default()).unwrap();
        let mut masked = resvg::tiny_skia::Pixmap::new(side, side).unwrap();
        resvg::render(&tree, Default::default(), &mut masked.as_mut());
        let (mut edge, mut off) = (0, 0);
        for y in 0..side {
            for x in 0..side {
                let want = masked.pixel(x, y).unwrap().alpha();
                off += u32::from(want.abs_diff(exported.pixel(x, y).unwrap().alpha()) > 2);
                if x == 0 || y == 0 || x == side - 1 || y == side - 1 {
                    edge += u32::from(want);
                }
            }
        }
        assert_eq!(off, 0, "{width}");
        assert_eq!(edge, 0, "{width}: the line is cut off");
    }
}

/// An older cboard knows no `icon` shape and draws any such `VectorPath` as a rectangle.
#[test]
fn what_is_written_for_an_icon_is_a_plain_outlined_box_without_the_name() {
    use crate::canvas::{scene_layers, sheet, Built, Node};
    let drawn = |meta: serde_json::Value| {
        let node = Node {
            id: "i".into(),
            kind: "VectorPath".into(),
            parent: Some("page".into()),
            position: 0,
            title: String::new(),
            text: String::new(),
            meta,
        };
        let layers = scene_layers("page", vec![node], &Default::default());
        sheet("page", layers.iter().map(Built::layer), None)
            .unwrap()
            .items
    };
    let meta = |shape: &str| {
        serde_json::json!({"shape": shape, "icon": "search", "x": 0, "y": 0, "w": 24, "h": 24,
                           "fill": "none", "stroke": "#111827", "stroke_width": 2})
    };
    assert!(matches!(&drawn(meta("icon"))[..], [Item::Icon { name, .. }] if name == "search"));
    assert_eq!(
        drawn(meta("a-shape-nobody-knows")),
        [Item::Rect {
            rect: Rect::new(0.0, 0.0, 24.0, 24.0),
            radius: 0.0,
            fill: None,
            border: Some((2.0, Color::rgb(0x111827))),
        }]
    );
}

/// A plain PNG of straight RGBA pixels.
fn png(rgba: &[u8], w: u32, h: u32) -> Result<Vec<u8>, String> {
    let mut pixmap = resvg::tiny_skia::Pixmap::new(w, h).ok_or("no pixmap")?;
    for (out, p) in pixmap.pixels_mut().iter_mut().zip(rgba.as_chunks::<4>().0) {
        *out = resvg::tiny_skia::ColorU8::from_rgba(p[0], p[1], p[2], p[3]).premultiply();
    }
    pixmap.encode_png().map_err(|e| e.to_string())
}
