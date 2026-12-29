//! Icons on the canvas (#420): painting one, and the grid that picks one.

use crate::theme::Palette;
use cboard_export::icons;
use gpui_kit::{
    bounds, canvas, div, point, px, size, AnyElement, App, Bounds, Div, Hsla,
    InteractiveElement as _, IntoElement as _, ParentElement as _, Pixels, SharedString, Size,
    Stateful, StatefulInteractiveElement as _, Styled as _, TestSupportExt as _,
    TransformationMatrix, Window,
};
use std::{cell::RefCell, collections::HashMap, rc::Rc};

/// Largest side of the picture of an icon, in logical pixels; a larger one is stretched.
const MAX_RASTER: f32 = 512.0;

type Mask = (SharedString, Rc<str>);

thread_local! {
    /// The pictures' sources by line width and name, not written again for every frame.
    static MASKS: RefCell<HashMap<u32, HashMap<String, Mask>>> = RefCell::default();
}

/// Line widths kept at once.
const MAX_WIDTHS: usize = 64;

fn mask(name: &str, width: f32) -> Option<Mask> {
    MASKS.with_borrow_mut(|masks| {
        if let Some(found) = masks.get(&width.to_bits()).and_then(|m| m.get(name)) {
            return Some(found.clone());
        }
        let made: Mask = (
            format!("cboard-icon/{name}/{width}").into(),
            icons::mask(name, 24, width)?.into(),
        );
        if masks.len() >= MAX_WIDTHS {
            masks.clear();
        }
        let same_width = masks.entry(width.to_bits()).or_default();
        same_width.insert(name.to_owned(), made.clone());
        Some(made)
    })
}

/// Draws `name` in the middle of `area`, its shape square. The picture is kept by size, so sizes
/// are taken in steps: zooming does not make a new one for every frame.
pub(crate) fn paint(
    name: &str,
    area: Bounds<Pixels>,
    color: Hsla,
    width: f32,
    window: &mut Window,
    cx: &App,
) {
    let side = f32::from(area.size.width).min(f32::from(area.size.height));
    if side < 1.0 || width <= 0.0 {
        return;
    }
    let side = side * (24.0 + 2.0 * icons::margin(width)) / 24.0;
    let raster = if side <= 64.0 {
        (side / 2.0).ceil() * 2.0
    } else {
        (64.0 * 1.25f32.powf((side / 64.0).log(1.25).ceil())).min(MAX_RASTER)
    }
    .ceil();
    let Some((key, svg)) = mask(name, width) else {
        return;
    };
    let center = area.center();
    let drawn = bounds(
        point(center.x - px(raster / 2.0), center.y - px(raster / 2.0)),
        size(px(raster), px(raster)),
    );
    let by = side / raster;
    let factor = window.scale_factor();
    let transform = TransformationMatrix::unit()
        .translate(center.scale(factor))
        .scale(Size {
            width: by,
            height: by,
        })
        .translate(point(-center.x, -center.y).scale(factor));
    // A picture that cannot be drawn leaves its place empty.
    let _ = window.paint_svg(drawn, key, Some(svg.as_bytes()), transform, color, cx);
}

/// A square that shows `name`.
fn glyph(name: &'static str, side: f32, color: Hsla) -> AnyElement {
    canvas(
        |_, _, _| (),
        move |area, (), window, cx| {
            paint(name, area, color, icons::STROKE_WIDTH, window, cx);
        },
    )
    .size(px(side))
    .into_any_element()
}

/// The names as a grid of buttons with ids `<id>-<name>`. `pick` adds what a press does.
pub(crate) fn grid(
    id: &str,
    names: &[&'static str],
    p: Palette,
    mut pick: impl FnMut(&'static str, Stateful<Div>) -> Stateful<Div>,
) -> AnyElement {
    div()
        .flex()
        .flex_wrap()
        .gap(px(2.0))
        .children(names.iter().map(|&name| {
            let cell = div()
                .id(SharedString::from(format!("{id}-{name}")))
                .flex_none()
                .size(px(28.0))
                .rounded(px(5.0))
                .flex()
                .items_center()
                .justify_center()
                .tooltip(move |window, cx| {
                    gpui_kit::component::tooltip::Tooltip::new(name).build(window, cx)
                })
                .hover(|st| st.bg(p.surface_2))
                .child(glyph(name, 18.0, p.text));
            pick(name, cell).test_support()
        }))
        .into_any_element()
}
