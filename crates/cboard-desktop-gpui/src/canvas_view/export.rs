//! Exporting the open canvas page, or the selected frame.

use super::CanvasViewportView;
use crate::{
    export_file::{no_files, save_export, Exported, Progress, FAILED},
    scene::{text_edit_ops, DesignScene, Layer, PaintColor, Shape},
    theme::Palette,
};
use cboard_export::{
    canvas::{self, Nothing, Paint},
    Color, Format, Options, Sheet,
};
use cboard_notes::export::file_name;
use gpui_kit::{
    component::theme::Theme, div, prelude::FluentBuilder as _, px, AnyElement, Context,
    InteractiveElement as _, IntoElement as _, MouseButton, ParentElement as _, Rgba,
    StatefulInteractiveElement as _, Styled as _, TestSupportExt as _,
};
use std::sync::Arc;

type Make = Box<dyn FnOnce() -> Result<Exported, String> + Send>;

impl CanvasViewportView {
    /// Asks where to save, then writes the open page, or the one selected frame, as it is now.
    /// Reading is all it does, so a read-only project can export too.
    pub(crate) fn export(&mut self, format: Format, page_title: &str, cx: &mut Context<Self>) {
        self.export_menu = false;
        cx.notify();
        match self.export_job(format, page_title, cx) {
            Ok((name, make)) => {
                save_export(&name, format.extension(), make, Self::export_progress, cx);
            }
            Err(e) => self.export_notice = Some(format!("{FAILED}: {e}")),
        }
    }

    /// The one selected layer, when it is a frame: then the frame is what is exported.
    fn export_frame(&self) -> Option<&Layer> {
        let [id] = &self.selected_layers[..] else {
            return None;
        };
        let layer = self.scene.as_ref()?.get(id)?;
        (layer.shape == Shape::Frame).then_some(layer)
    }

    /// The scene with the text still in the editor, which a read-only project has not taken.
    fn scene_as_typed(&self, cx: &gpui_kit::App) -> Option<Arc<DesignScene>> {
        let scene = self.scene.as_ref()?;
        let typed = self
            .editing_text
            .as_ref()
            .filter(|_| !self.pending_inline_focus)
            .and_then(|session| {
                let value = self.inline_text_input.read(cx).value().to_string();
                let layer = scene.get(&session.node_id)?;
                (value != session.original_text)
                    .then(|| text_edit_ops(&session.node_id, &layer.node.text, &value))?
            });
        Some(typed.map_or_else(
            || Arc::clone(scene),
            |ops| Arc::new(scene.apply_ops(&ops, &[])),
        ))
    }

    fn export_job(
        &self,
        format: Format,
        page_title: &str,
        cx: &gpui_kit::App,
    ) -> Result<(String, Make), String> {
        let scene = self.scene_as_typed(cx).ok_or("there is no open page")?;
        let frame = self.export_frame();
        let sheet = canvas_sheet(&scene, frame.map(|f| f.node.id.as_str()))?;
        if format == Format::Png {
            cboard_export::png_size(sheet.view.w, sheet.view.h)?;
        }
        let title = frame.map_or_else(|| page_title.to_owned(), Layer::name);
        let family = Theme::global(cx).font_family.to_string();
        let make: Make = Box::new(move || {
            let options = Options {
                font_family: &family,
                files: &no_files,
            };
            match format {
                Format::Svg => cboard_export::to_svg(&sheet, &options),
                Format::Png => cboard_export::to_png(&sheet, &options),
                Format::Pdf => cboard_export::to_pdf(std::slice::from_ref(&sheet), &options),
            }
            .map(Exported::from)
        });
        Ok((file_name(&title, format.extension()), make))
    }

    fn export_progress(&mut self, progress: Progress, cx: &mut Context<Self>) {
        self.export_notice = match progress {
            Progress::Writing => Some("Exporting\u{2026}".to_owned()),
            Progress::Failed(e) => Some(e),
            Progress::Done(note) => note,
        };
        cx.notify();
    }

    /// The Export button of the toolbar, with its formats under it while it is open.
    pub(super) fn export_button(&self, p: Palette, cx: &mut Context<Self>) -> AnyElement {
        let what = if self.export_frame().is_some() {
            "frame"
        } else {
            "page"
        };
        let phone = self.phone;
        let choice = move |id: &'static str| {
            div()
                .id(id)
                .test_support()
                .h(px(if phone {
                    crate::touch_input::TARGET
                } else {
                    28.0
                }))
                .px(px(8.0))
                .rounded(px(6.0))
                .flex()
                .items_center()
                .whitespace_nowrap()
                .cursor_pointer()
                .text_size(px(12.5))
                .text_color(p.text)
                .hover(|st| st.bg(p.surface_2))
        };
        let formats = [
            ("canvas-export-svg", Format::Svg, "SVG"),
            ("canvas-export-png", Format::Png, "PNG"),
            ("canvas-export-pdf", Format::Pdf, "PDF"),
        ];
        let menu = self.export_menu.then(|| {
            let mut menu = div()
                .id("canvas-export-menu")
                // It lies outside the toolbar, so a press on it would reach the canvas and drop
                // the selection that says what to export.
                .occlude()
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .absolute()
                // The toolbar is at the foot of the canvas, and at its head on a phone.
                .map(|this| {
                    if phone {
                        this.top(px(48.0)).left_0()
                    } else {
                        this.bottom(px(38.0)).right_0()
                    }
                })
                .p(px(6.0))
                .rounded(px(8.0))
                .bg(p.surface)
                .border_1()
                .border_color(p.border_strong)
                .shadow_lg()
                .flex()
                .flex_col();
            for (id, format, name) in formats {
                let label = format!("Export {what} as {name}");
                menu = menu.child(choice(id).child(label).on_click(cx.listener(
                    move |view, _, _, cx| {
                        view.export_menu = false;
                        cx.emit(super::CanvasViewportEvent::RequestExport(format));
                        cx.notify();
                    },
                )));
            }
            menu
        });
        let mut button = div().relative().child(
            choice("canvas-export")
                .text_color(p.text_2)
                .child("Export")
                .on_click(cx.listener(|view, _, _, cx| {
                    view.export_menu = !view.export_menu;
                    // The last export's message would lie over the formats.
                    view.export_notice = None;
                    cx.notify();
                })),
        );
        if let Some(menu) = menu {
            button = button.child(menu);
        }
        button.into_any_element()
    }

    /// What the last export has to say, until it is clicked away.
    pub(super) fn export_banner(&self, p: Palette, cx: &mut Context<Self>) -> Option<AnyElement> {
        let message = self.export_notice.clone()?;
        Some(
            div()
                .absolute()
                .bottom(px(if self.phone { 120.0 } else { 56.0 }))
                .left_0()
                .right_0()
                .flex()
                .justify_center()
                .child(
                    div()
                        .id("canvas-notice")
                        .test_support()
                        .max_w(px(560.0))
                        .px(px(12.0))
                        .py(px(6.0))
                        .rounded(px(8.0))
                        .bg(p.surface_2)
                        .border_1()
                        .border_color(p.border_strong)
                        .text_color(p.warn)
                        .cursor_pointer()
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .on_click(cx.listener(|view, _, _, cx| {
                            view.export_notice = None;
                            cx.notify();
                        }))
                        .child(format!("{message} (click to dismiss)")),
                )
                .into_any_element(),
        )
    }
}

pub(crate) fn color(c: impl Into<Rgba>) -> Color {
    let c: Rgba = c.into();
    let byte = |v: f32| (v.clamp(0.0, 1.0) * 255.0).round() as u8;
    Color([byte(c.r), byte(c.g), byte(c.b), byte(c.a)])
}

/// What the screen shows of `scene`, or of one `frame` of it, in the light theme: the layers
/// only, without selection, handles, guides or grid. The painter is the one the server draws
/// agents' pictures with.
pub(crate) fn canvas_sheet(scene: &DesignScene, frame: Option<&str>) -> Result<Sheet, String> {
    if scene.truncated {
        return Err("the page is too large to load in full".to_owned());
    }
    let paint = |p: PaintColor| match p {
        PaintColor::Default => Paint::Default,
        PaintColor::None => Paint::None,
        PaintColor::Fixed(c) => Paint::Fixed(color(c)),
    };
    let layers = scene.layers().iter().map(|layer| {
        let style = &layer.style;
        canvas::Layer {
            id: &layer.node.id,
            parent: layer.parent(),
            kind: layer.kind,
            shape: layer.shape,
            hidden: layer.hidden,
            local: layer.local,
            style: canvas::Style {
                opacity: style.opacity,
                radius: style.radius,
                fill: paint(style.fill),
                stroke: paint(style.stroke),
                stroke_width: style.stroke_width,
                font_size: style.font_size,
                frame_title: style.frame_title.clone(),
            },
            meta: &layer.node.meta,
            text: &layer.node.text,
            copy: layer.copy.as_ref().map(|c| c.state),
        }
    });
    canvas::sheet(&scene.root, layers, frame).map_err(|why| {
        match why {
            Nothing::Hidden => "the frame is hidden",
            Nothing::Gone => "the frame is no longer there",
            Nothing::Empty => "the page is empty",
        }
        .to_owned()
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scene::SceneNode;
    use cboard_export::{Color, Item, Rect};
    use serde_json::{json, Value};

    fn node(id: &str, kind: &str, parent: &str, position: i64, meta: Value) -> SceneNode {
        SceneNode {
            id: id.into(),
            kind: kind.into(),
            parent: Some(parent.into()),
            position,
            title: String::new(),
            text: String::new(),
            meta,
        }
    }

    fn at(x: f64, y: f64, w: f64, h: f64) -> Value {
        json!({"x": x, "y": y, "w": w, "h": h})
    }

    fn with(mut meta: Value, more: Value) -> Value {
        meta.as_object_mut()
            .unwrap()
            .extend(more.as_object().unwrap().clone());
        meta
    }

    fn scene(nodes: &[SceneNode]) -> DesignScene {
        DesignScene::from_nodes("root", false, nodes)
    }

    /// A titled frame holding a rectangle and a text, and an ellipse beside it.
    fn page() -> Vec<SceneNode> {
        let mut text = node("t", "TextNode", "f", 1, at(10.0, 60.0, 100.0, 40.0));
        text.text = "Hi\nthere".into();
        vec![
            node(
                "f",
                "Frame",
                "root",
                0,
                with(at(100.0, 100.0, 200.0, 150.0), json!({"title": "Card"})),
            ),
            node(
                "r",
                "VectorPath",
                "f",
                0,
                with(
                    at(10.0, 10.0, 50.0, 30.0),
                    json!({"fill": "#ff0000", "radius": 8, "stroke": "blue", "stroke_width": 2,
                           "opacity": 0.5}),
                ),
            ),
            text,
            node(
                "e",
                "VectorPath",
                "root",
                1,
                with(at(400.0, 100.0, 60.0, 60.0), json!({"shape": "ellipse"})),
            ),
        ]
    }

    fn rects(items: &[Item]) -> Vec<(Rect, Option<Color>)> {
        items
            .iter()
            .filter_map(|i| match i {
                Item::Rect { rect, fill, .. } => Some((*rect, *fill)),
                _ => None,
            })
            .collect()
    }

    fn texts(items: &[Item]) -> Vec<&cboard_export::Text> {
        items
            .iter()
            .filter_map(|i| match i {
                Item::Text(t) => Some(t),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn a_page_is_its_layers_as_the_light_theme_paints_them() {
        let sheet = canvas_sheet(&scene(&page()), None).unwrap();
        assert_eq!(sheet.background, Some(Color::rgb(0xf1f5f9)));
        // Frame, its rectangle, its title, its text, the ellipse.
        assert_eq!(sheet.items.len(), 5, "{:#?}", sheet.items);
        let Item::Rect {
            rect, fill, border, ..
        } = &sheet.items[0]
        else {
            panic!("frame first");
        };
        assert_eq!(*rect, Rect::new(100.0, 100.0, 200.0, 150.0));
        assert_eq!(*fill, Some(Color::rgb(0xffffff)));
        assert_eq!(*border, Some((1.0, Color::rgb(0x94a3b8))));
        let title = texts(&sheet.items)[0];
        assert_eq!((title.text.as_str(), title.size), ("Card", 12.0));
        assert_eq!((title.x, title.y), (100.0, 83.0), "above the frame");
        assert_eq!(
            sheet.items[2],
            Item::Rect {
                rect: Rect::new(110.0, 110.0, 50.0, 30.0),
                radius: 8.0,
                fill: Some(Color([255, 0, 0, 128])),
                border: Some((2.0, Color([0x3b, 0x82, 0xf6, 128]))),
            }
        );
        let body = texts(&sheet.items)[1];
        assert_eq!(
            (body.text.as_str(), body.size, body.line_height),
            ("Hi\nthere", 16.0, 20.0)
        );
        assert_eq!(body.clip, Some(Rect::new(110.0, 160.0, 100.0, 40.0)));
        assert_eq!(body.wrap, None, "the canvas does not wrap");
        assert_eq!(body.color, Color::rgb(0x0f172a));
        assert!(
            matches!(&sheet.items[4], Item::Ellipse { fill: Some(f), stroke: None, .. }
            if *f == Color::rgb(0xbbf7d0))
        );
        // Cropped to the content, with a margin: the title reaches up to y 81.
        assert_eq!(sheet.view, Rect::new(76.0, 57.0, 408.0, 217.0));
    }

    #[test]
    fn a_frame_is_exactly_its_box_with_only_what_is_in_it() {
        let sheet = canvas_sheet(&scene(&page()), Some("f")).unwrap();
        assert_eq!(sheet.view, Rect::new(100.0, 100.0, 200.0, 150.0));
        assert_eq!(sheet.background, None);
        assert_eq!(
            sheet.items.len(),
            3,
            "no title, no ellipse: {:#?}",
            sheet.items
        );
    }

    #[test]
    fn a_group_draws_nothing_and_places_its_children() {
        let nodes = [
            node("f", "Frame", "root", 0, at(100.0, 100.0, 200.0, 200.0)),
            node("g", "Group", "f", 0, json!({"x": 20, "y": 30})),
            node("h", "Group", "g", 0, json!({})),
            node("r", "VectorPath", "h", 0, at(1.0, 2.0, 10.0, 10.0)),
        ];
        let sheet = canvas_sheet(&scene(&nodes), None).unwrap();
        let got: Vec<Rect> = rects(&sheet.items).iter().map(|r| r.0).collect();
        assert_eq!(
            got,
            [
                Rect::new(100.0, 100.0, 200.0, 200.0),
                Rect::new(121.0, 132.0, 10.0, 10.0)
            ]
        );
    }

    #[test]
    fn an_image_is_asked_for_by_its_hash() {
        let nodes = [node(
            "i",
            "ImageNode",
            "root",
            0,
            with(
                at(0.0, 0.0, 40.0, 30.0),
                json!({"asset": "abc123", "radius": 4}),
            ),
        )];
        let sheet = canvas_sheet(&scene(&nodes), None).unwrap();
        assert!(sheet.items.contains(&Item::Image {
            rect: Rect::new(0.0, 0.0, 40.0, 30.0),
            radius: 4.0,
            opacity: 1.0,
            asset: "abc123".into(),
        }));
    }

    #[test]
    fn hidden_and_unplaced_layers_are_left_out_and_an_empty_page_says_so() {
        let nodes = [
            node(
                "a",
                "VectorPath",
                "root",
                0,
                with(at(0.0, 0.0, 9.0, 9.0), json!({"opacity": 0})),
            ),
            node("b", "VectorPath", "root", 1, json!({"x": 1})),
            node("c", "VectorPath", "root", 2, at(0.0, 0.0, 0.5, 0.5)),
        ];
        assert_eq!(
            canvas_sheet(&scene(&nodes), None).unwrap_err(),
            "the page is empty"
        );
        assert_eq!(
            canvas_sheet(&scene(&[]), None).unwrap_err(),
            "the page is empty"
        );
    }

    #[test]
    fn a_layer_the_canvas_hides_is_not_exported_nor_is_anything_in_it() {
        let nodes = [
            node(
                "g",
                "Group",
                "root",
                0,
                json!({"x": 0, "y": 0, "hidden": true}),
            ),
            node("in", "VectorPath", "g", 0, at(0.0, 0.0, 10.0, 10.0)),
            node(
                "f",
                "Frame",
                "root",
                1,
                with(at(50.0, 0.0, 20.0, 20.0), json!({"locked": true})),
            ),
            node(
                "h",
                "VectorPath",
                "f",
                0,
                with(at(1.0, 1.0, 5.0, 5.0), json!({"hidden": true})),
            ),
        ];
        let page = scene(&nodes);
        for frame in [None, Some("f")] {
            let sheet = canvas_sheet(&page, frame).unwrap();
            let got: Vec<Rect> = rects(&sheet.items).iter().map(|r| r.0).collect();
            assert_eq!(got, [Rect::new(50.0, 0.0, 20.0, 20.0)], "{frame:?}");
        }
        let mut gone = nodes.to_vec();
        gone[2].meta["hidden"] = json!(true);
        assert_eq!(
            canvas_sheet(&scene(&gone), Some("f")).unwrap_err(),
            "the frame is hidden"
        );
    }

    #[test]
    fn a_page_that_did_not_load_in_full_is_not_exported_in_part() {
        let cut = DesignScene::from_nodes("root", true, &page());
        assert_eq!(
            canvas_sheet(&cut, None).unwrap_err(),
            "the page is too large to load in full"
        );
    }

    /// The server draws agents' pictures from stored nodes. They must come out as the export.
    #[test]
    fn the_servers_layers_paint_as_the_exported_page_does() {
        let text = |mut n: SceneNode| {
            n.text = "Hello <&>\nsecond".into();
            n
        };
        let mut nodes = vec![
            node(
                "f",
                "Frame",
                "root",
                0,
                with(at(10.5, 20.25, 700.0, 500.0), json!({"title": "A\nB"})),
            ),
            node("g", "Group", "f", 0, json!({"x": 5, "y": 6})),
            text(node(
                "t",
                "TextNode",
                "g",
                0,
                with(
                    at(1.0, 2.0, 200.0, 50.0),
                    json!({"font_size": 13.3, "opacity": 0.4}),
                ),
            )),
            node(
                "i",
                "ImageNode",
                "f",
                1,
                with(
                    at(30.0, 40.0, 40.0, 30.0),
                    json!({"asset": "abc", "radius": 4}),
                ),
            ),
            node(
                "e",
                "VectorPath",
                "f",
                2,
                with(
                    at(3.0, 3.0, 3.0, 90.0),
                    json!({"shape": "ellipse", "stroke": "red"}),
                ),
            ),
            node(
                "h",
                "VectorPath",
                "f",
                3,
                with(at(3.0, 3.0, 9.0, 9.0), json!({"hidden": true})),
            ),
            node(
                "m",
                "ComponentMaster",
                "root",
                1,
                with(
                    at(0.0, 500.0, 100.0, 60.0),
                    json!({"title": "Main", "fill": "#eeeeee",
                           "fill_style": {"name": "brand", "value": "#eeeeee"}}),
                ),
            ),
            node(
                "mr",
                "VectorPath",
                "m",
                0,
                with(at(2.0, 2.0, 40.0, 20.0), json!({"fill": "#00ff00"})),
            ),
            node(
                "c",
                "ComponentInstance",
                "f",
                4,
                json!({"component": "m", "x": 300, "y": 300, "w": 200, "h": 120,
                       "override:mr:fill": "#0000ff"}),
            ),
            node(
                "gone",
                "ComponentInstance",
                "f",
                5,
                json!({"component": "nothing", "x": 500, "y": 10}),
            ),
        ];
        let paints = [
            "none",
            "transparent",
            "white",
            "slate",
            "grey",
            "#abc",
            "#abcd",
            "#12345678",
            "ff0000",
            "#zz",
            "rgb(1,2,3)",
            "rgba(1,2,3,0.3)",
            " RGB( 300 , -4, 7.6 ) ",
            "",
        ];
        for (i, paint) in paints.iter().enumerate() {
            nodes.push(node(
                &format!("p{i}"),
                "VectorPath",
                "f",
                10 + i as i64,
                with(
                    at(i as f64 * 20.0, 200.0, 18.0, 18.0),
                    json!({"fill": paint, "stroke": paint, "stroke_width": 0.5, "radius": 9999}),
                ),
            ));
        }
        let styles: cboard_core::style::Styles =
            serde_json::from_value(json!({"brand": "#ff00ff"})).unwrap();
        let app = DesignScene::new(
            &crate::scene::SceneResponse {
                nodes: nodes.clone(),
                styles: styles.clone(),
                ..Default::default()
            },
            "root",
        );
        let stored = nodes
            .into_iter()
            .map(|n| canvas::Node {
                id: n.id,
                kind: n.kind,
                parent: n.parent,
                position: n.position,
                title: n.title,
                text: n.text,
                meta: n.meta,
            })
            .collect();
        let server = canvas::scene_layers("root", stored, &styles);
        for frame in [None, Some("f"), Some("c")] {
            let drawn = canvas::sheet("root", server.iter().map(canvas::Built::layer), frame);
            assert_eq!(
                drawn.unwrap(),
                canvas_sheet(&app, frame).unwrap(),
                "{frame:?}"
            );
        }
    }
}
