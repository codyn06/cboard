use super::*;

const WHITE: Color = Color::rgb(0xffffff);
const RED: Color = Color::rgb(0xff0000);
const BLUE: Color = Color::rgb(0x0000ff);
const BLACK: Color = Color::rgb(0x000000);

fn none(_: &str) -> Option<Vec<u8>> {
    None
}

fn options() -> Options<'static> {
    Options {
        font_family: ".SystemUIFont",
        files: &none,
    }
}

fn sheet(items: Vec<Item>) -> Sheet {
    Sheet {
        view: Rect::new(0.0, 0.0, 200.0, 100.0),
        background: Some(WHITE),
        items,
    }
}

fn rect(x: f64, y: f64, w: f64, h: f64, fill: Color) -> Item {
    Item::Rect {
        rect: Rect::new(x, y, w, h),
        radius: 0.0,
        fill: Some(fill),
        border: None,
    }
}

fn text(x: f64, y: f64, s: &str) -> Text {
    Text {
        x,
        y,
        text: s.to_owned(),
        size: 16.0,
        line_height: 20.0,
        color: BLACK,
        bold: false,
        wrap: None,
        clip: None,
    }
}

fn svg(s: &Sheet) -> String {
    String::from_utf8(to_svg(s, &options()).unwrap().bytes).unwrap()
}

/// The `<text>` elements: x, y and content.
fn texts(svg: &str) -> Vec<(f64, f64, String)> {
    let doc = usvg::roxmltree::Document::parse(svg).expect("well formed");
    doc.descendants()
        .filter(|n| n.has_tag_name("text"))
        .map(|n| {
            let num = |k| n.attribute(k).unwrap().parse().unwrap();
            (num("x"), num("y"), n.text().unwrap_or_default().to_owned())
        })
        .collect()
}

struct Picture(resvg::tiny_skia::Pixmap);

impl Picture {
    fn of(s: &Sheet) -> Self {
        let png = to_png(s, &options()).unwrap().bytes;
        Self(resvg::tiny_skia::Pixmap::decode_png(&png).unwrap())
    }

    /// The colour at page px `(x, y)` of a sheet whose view starts at 0, 0.
    fn at(&self, x: f64, y: f64) -> [u8; 3] {
        let p = self
            .0
            .pixel((x * PNG_SCALE) as u32, (y * PNG_SCALE) as u32)
            .unwrap()
            .demultiply();
        [p.red(), p.green(), p.blue()]
    }

    /// Pixels of `rect` that are not white.
    fn inked(&self, rect: Rect) -> usize {
        let mut n = 0;
        for x in 0..(rect.w * PNG_SCALE) as u32 {
            for y in 0..(rect.h * PNG_SCALE) as u32 {
                let p = self.0.pixel(
                    (rect.x * PNG_SCALE) as u32 + x,
                    (rect.y * PNG_SCALE) as u32 + y,
                );
                n += usize::from(p.is_some_and(|p| p.red() < 200));
            }
        }
        n
    }
}

#[test]
fn shapes_are_drawn_in_order_with_borders_inside_and_opacity() {
    let p = Picture::of(&sheet(vec![
        Item::Rect {
            rect: Rect::new(10.0, 10.0, 60.0, 40.0),
            radius: 0.0,
            fill: Some(RED),
            border: Some((4.0, BLUE)),
        },
        rect(40.0, 10.0, 60.0, 40.0, BLACK.faded(0.5)),
        Item::Ellipse {
            rect: Rect::new(120.0, 10.0, 60.0, 40.0),
            fill: Some(BLUE),
            stroke: None,
        },
    ]));
    assert_eq!((p.0.width(), p.0.height()), (400, 200), "2x");
    assert_eq!(p.at(5.0, 5.0), [255, 255, 255], "background");
    assert_eq!(p.at(11.0, 30.0), [0, 0, 255], "border just inside");
    assert_eq!(p.at(8.0, 30.0), [255, 255, 255], "not outside");
    assert_eq!(p.at(20.0, 30.0), [255, 0, 0]);
    let [r, g, b] = p.at(50.0, 30.0);
    assert!((126..=130).contains(&r) && g == 0 && b == 0, "{r} {g} {b}");
    assert_eq!(p.at(150.0, 30.0), [0, 0, 255]);
    assert_eq!(p.at(122.0, 12.0), [255, 255, 255], "outside the ellipse");
}

#[test]
fn a_line_has_its_width_and_a_single_point_is_a_dot() {
    let p = Picture::of(&sheet(vec![
        Item::Line {
            points: vec![(10.0, 50.0), (100.0, 50.0)],
            width: 10.0,
            color: RED,
        },
        Item::Line {
            points: vec![(150.0, 50.0)],
            width: 10.0,
            color: RED,
        },
    ]));
    assert_eq!(p.at(50.0, 46.0), [255, 0, 0]);
    assert_eq!(p.at(50.0, 43.0), [255, 255, 255]);
    assert_eq!(p.at(150.0, 50.0), [255, 0, 0]);
    assert_eq!(p.at(157.0, 50.0), [255, 255, 255]);
}

#[test]
fn text_is_escaped_and_kept_as_text() {
    let nasty = "a < b && \"c\" </text><script>\u{1}\u{fffe}";
    let out = svg(&sheet(vec![Item::Text(text(10.0, 10.0, nasty))]));
    let t = texts(&out);
    assert_eq!(t.len(), 1);
    assert_eq!(t[0].2, "a < b && \"c\" </text><script>");
    assert!(!out.contains("<script"));
    let hostile = Options {
        font_family: "x\" onload=\"alert(1)",
        files: &none,
    };
    let out = String::from_utf8(
        to_svg(&sheet(vec![Item::Text(text(1.0, 1.0, "a"))]), &hostile)
            .unwrap()
            .bytes,
    )
    .unwrap();
    let doc = usvg::roxmltree::Document::parse(&out).expect("well formed");
    assert!(doc.descendants().all(|n| n.attribute("onload").is_none()));
}

#[test]
fn lines_sit_a_line_height_apart_and_stop_at_the_bottom_of_the_clip() {
    let mut t = text(10.0, 10.0, "one\r\ntwo\n\nfour\nfive");
    t.clip = Some(Rect::new(10.0, 10.0, 100.0, 70.0));
    let t = texts(&svg(&sheet(vec![Item::Text(t)])));
    let got: Vec<&str> = t.iter().map(|l| l.2.as_str()).collect();
    assert_eq!(got, ["one", "two", "four"]);
    let below = |i: usize, by: f64| (t[i].1 - t[0].1 - by).abs() < 1e-6;
    assert!(below(1, 20.0));
    assert!(below(2, 60.0), "the empty line keeps its place");
    assert!(
        t[0].1 > 20.0 && t[0].1 < 30.0,
        "baseline, not top: {}",
        t[0].1
    );
}

#[test]
fn wide_text_wraps_at_the_width_given_and_is_drawn() {
    let mut t = text(10.0, 0.0, "alpha beta gamma delta epsilon zeta");
    t.wrap = Some(80.0);
    let mut s = sheet(vec![Item::Text(t)]);
    // Room for a line per word, which wide fonts need: lines under the page are left out.
    s.view.h = 200.0;
    let lines = texts(&svg(&s));
    assert!(lines.len() >= 3, "{lines:?}");
    let all: Vec<&str> = lines.iter().flat_map(|l| l.2.split_whitespace()).collect();
    assert_eq!(all, ["alpha", "beta", "gamma", "delta", "epsilon", "zeta"]);
    let p = Picture::of(&s);
    assert!(p.inked(Rect::new(10.0, 0.0, 80.0, 60.0)) > 100);
    assert_eq!(
        p.inked(Rect::new(92.0, 0.0, 100.0, 200.0)),
        0,
        "past the width"
    );
}

#[test]
fn text_outside_its_clip_is_cut() {
    let mut t = text(10.0, 10.0, "MMMMMMMMMMMMMMMMMMMM");
    t.clip = Some(Rect::new(10.0, 10.0, 40.0, 20.0));
    let p = Picture::of(&sheet(vec![Item::Text(t)]));
    assert!(p.inked(Rect::new(10.0, 10.0, 40.0, 20.0)) > 50);
    assert_eq!(p.inked(Rect::new(52.0, 0.0, 140.0, 60.0)), 0);
}

#[test]
fn emoji_and_other_scripts_are_not_empty_boxes() {
    let out = to_png(
        &sheet(vec![Item::Text(text(10.0, 10.0, "é Ω ж 漢 😀"))]),
        &options(),
    )
    .unwrap();
    // A Linux machine may lack a CJK or emoji font; then the export must say so.
    if cfg!(any(windows, target_os = "macos")) {
        assert_eq!(out.missing, Vec::<char>::new());
    }
    let out = to_png(
        &sheet(vec![Item::Text(text(10.0, 10.0, "a\u{10fffd}"))]),
        &options(),
    )
    .unwrap();
    assert_eq!(out.missing, ['\u{10fffd}']);
}

#[test]
fn numbers_that_are_not_real_are_left_out() {
    let s = sheet(vec![
        rect(f64::NAN, 0.0, 10.0, 10.0, RED),
        rect(0.0, 0.0, f64::INFINITY, 10.0, RED),
        rect(1e300, 0.0, 10.0, 10.0, RED),
        Item::Line {
            points: vec![(0.0, 0.0), (f64::NAN, 1.0)],
            width: 2.0,
            color: RED,
        },
        rect(20.0, 20.0, 10.0, 10.0, BLUE),
    ]);
    let out = svg(&s);
    assert!(!out.contains("NaN") && !out.contains("inf"), "{out}");
    assert_eq!(content_bounds(&s.items[..3]), None);
    assert_eq!(Picture::of(&s).at(25.0, 25.0), [0, 0, 255]);
}

#[test]
fn content_bounds_cover_strokes_and_clipped_text() {
    let mut t = text(100.0, 100.0, "x");
    t.clip = Some(Rect::new(100.0, 100.0, 50.0, 20.0));
    let items = vec![
        Item::Ellipse {
            rect: Rect::new(0.0, 0.0, 10.0, 10.0),
            fill: None,
            stroke: Some((4.0, RED)),
        },
        Item::Text(t),
    ];
    assert_eq!(
        content_bounds(&items),
        Some(Rect::new(-2.0, -2.0, 152.0, 122.0))
    );
    assert_eq!(content_bounds(&[]), None);
}

#[test]
fn a_page_too_large_for_a_png_says_so() {
    assert_eq!(png_size(816.0, 1056.0), Ok((1632, 2112)));
    assert_eq!(png_size(10.2, 0.1), Ok((21, 1)));
    for (w, h) in [
        (9000.0, 10.0),
        (4000.0, 3000.0),
        (1e7, 1e7),
        (f64::NAN, 1.0),
    ] {
        let e = png_size(w, h).unwrap_err();
        assert!(e.contains("PNG"), "{e}");
    }
    let mut s = sheet(vec![]);
    s.view = Rect::new(0.0, 0.0, 1e6, 1e6);
    assert!(to_png(&s, &options()).unwrap_err().contains("too large"));
    assert!(
        to_svg(&s, &options()).is_ok(),
        "a vector file has no such limit"
    );
}

fn png_of(color: Color) -> Vec<u8> {
    let mut p = resvg::tiny_skia::Pixmap::new(4, 4).unwrap();
    let [r, g, b, a] = color.0;
    p.fill(resvg::tiny_skia::Color::from_rgba8(r, g, b, a));
    p.encode_png().unwrap()
}

#[test]
fn an_image_comes_from_the_caller_and_a_missing_one_is_a_neutral_box() {
    let found = |name: &str| (name == "abc").then(|| png_of(RED));
    let image = |x, asset: &str| Item::Image {
        rect: Rect::new(x, 10.0, 40.0, 40.0),
        radius: 0.0,
        opacity: 1.0,
        asset: asset.to_owned(),
    };
    let s = sheet(vec![image(10.0, "abc"), image(60.0, "file:///etc/passwd")]);
    let o = Options {
        font_family: "Arial",
        files: &found,
    };
    let png = to_png(&s, &o).unwrap().bytes;
    let p = Picture(resvg::tiny_skia::Pixmap::decode_png(&png).unwrap());
    assert_eq!(p.at(30.0, 30.0), [255, 0, 0]);
    let [r, g, b] = p.at(80.0, 30.0);
    assert!(
        r > 180 && r < 250 && g >= r && b >= g,
        "neutral: {r} {g} {b}"
    );
    let out = String::from_utf8(to_svg(&s, &o).unwrap().bytes).unwrap();
    assert!(!out.contains("passwd"));
    assert!(to_pdf(&[s], &o).is_ok());
}

/// Per page: width, height, text and the names of the fonts.
type Pages = Vec<(f32, f32, String, Vec<String>)>;

/// Page sizes, extracted text and the drawing operators of each page.
fn read_pdf(bytes: &[u8]) -> (lopdf::Document, Pages) {
    let doc = lopdf::Document::load_mem(bytes).expect("a PDF");
    let pages = doc
        .get_pages()
        .into_iter()
        .map(|(n, id)| {
            let page = doc.get_dictionary(id).unwrap();
            let media = page.get(b"MediaBox").unwrap().as_array().unwrap();
            let num = |i: usize| media[i].as_float().unwrap();
            let ops = lopdf::content::Content::decode(&doc.get_page_content(id))
                .unwrap()
                .operations
                .into_iter()
                .map(|o| o.operator)
                .collect();
            let text = doc.extract_text(&[n]).unwrap();
            (num(2), num(3), text, ops)
        })
        .collect();
    (doc, pages)
}

#[test]
fn a_pdf_has_its_pages_in_order_with_selectable_text_embedded_fonts_and_paths() {
    let mut second = sheet(vec![Item::Text(text(10.0, 10.0, "Second page"))]);
    second.view = Rect::new(0.0, 0.0, 400.0, 600.0);
    let first = sheet(vec![
        rect(10.0, 40.0, 20.0, 20.0, RED),
        Item::Line {
            points: vec![(0.0, 0.0), (50.0, 50.0)],
            width: 2.0,
            color: BLUE,
        },
        Item::Text(text(10.0, 10.0, "Hello export")),
    ]);
    let bytes = to_pdf(&[first, second], &options()).unwrap().bytes;
    let (doc, pages) = read_pdf(&bytes);
    assert_eq!(pages.len(), 2);
    assert_eq!((pages[0].0, pages[0].1), (150.0, 75.0), "px to points");
    assert_eq!((pages[1].0, pages[1].1), (300.0, 450.0));
    assert!(pages[0].2.contains("Hello export"), "{:?}", pages[0].2);
    assert!(pages[1].2.contains("Second page"), "{:?}", pages[1].2);
    let ops = &pages[0].3;
    assert!(ops.iter().any(|o| o == "f"), "filled paths");
    assert!(ops.iter().any(|o| o == "S"), "stroked paths");
    assert!(!ops.iter().any(|o| o == "Do"), "no pictures of them");
    assert!(
        doc.objects.values().any(|o| o
            .as_dict()
            .is_ok_and(|d| d.has(b"FontFile2") || d.has(b"FontFile3"))),
        "font embedded"
    );
    assert!(bytes.len() < 200_000, "subset: {}", bytes.len());
}

#[test]
fn a_very_large_page_is_scaled_to_what_a_pdf_can_hold() {
    let mut s = sheet(vec![rect(0.0, 0.0, 10.0, 10.0, RED)]);
    s.view = Rect::new(0.0, 0.0, 100_000.0, 50_000.0);
    let (_, pages) = read_pdf(&to_pdf(&[s], &options()).unwrap().bytes);
    assert_eq!((pages[0].0, pages[0].1), (14_400.0, 7_200.0));
    assert!(to_pdf(&[], &options()).is_err());
}

#[test]
fn an_emoji_of_several_code_points_does_not_box_the_rest_of_its_line() {
    let line = "é 漢 😀👍🏽 👨‍👩‍👧 🇯🇵 ok";
    for wrap in [None, Some(400.0)] {
        let mut t = text(10.0, 10.0, line);
        t.wrap = wrap;
        let s = sheet(vec![Item::Text(t)]);
        let out = to_png(&s, &options()).unwrap();
        if cfg!(any(windows, target_os = "macos")) {
            assert_eq!(out.missing, Vec::<char>::new(), "wrap {wrap:?}");
        }
        let runs = texts(&svg(&s));
        let whole: String = runs.iter().map(|r| r.2.as_str()).collect();
        assert_eq!(whole, line);
        assert!(
            runs.windows(2).all(|w| w[0].0 < w[1].0),
            "left to right: {runs:?}"
        );
    }
}

#[test]
fn many_pages_stay_in_order() {
    let pages: Vec<Sheet> = (0..19)
        .map(|n| sheet(vec![Item::Text(text(10.0, 10.0, &format!("sheet{n}x")))]))
        .collect();
    let out = to_pdf(&pages, &options()).unwrap();
    let doc = lopdf::Document::load_mem(&out.bytes).unwrap();
    assert_eq!(doc.get_pages().len(), 19);
    for n in 0..19 {
        let found = doc.extract_text(&[n + 1]).unwrap();
        assert!(
            found.contains(&format!("sheet{n}x")),
            "page {}: {found}",
            n + 1
        );
    }
}

#[test]
fn a_png_that_is_too_big_is_drawn_smaller_until_it_fits() {
    // Small random-coloured squares, which compress badly.
    let items = (0..10_000u32)
        .map(|i| Item::Rect {
            rect: Rect::new(f64::from(i % 100) * 4.0, f64::from(i / 100) * 4.0, 4.0, 4.0),
            radius: 0.0,
            fill: Some(Color::rgb(i.wrapping_mul(2_654_435_761) >> 8)),
            border: None,
        })
        .collect();
    let sheet = Sheet {
        view: Rect::new(0.0, 0.0, 400.0, 400.0),
        background: None,
        items,
    };
    let options = Options {
        font_family: "sans-serif",
        files: &|_| None,
    };
    let (full, w, h) = to_png_within(&sheet, &options, 1.0, usize::MAX, &png).unwrap();
    assert_eq!((w, h), (400, 400));
    let (small, w, h) = to_png_within(&sheet, &options, 1.0, full.len() / 2, &png).unwrap();
    assert!(
        small.len() <= full.len() / 2 && w < 400 && h < 400,
        "{w} {h}"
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
