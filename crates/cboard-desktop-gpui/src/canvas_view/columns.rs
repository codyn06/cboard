//! Draws a frame's columns as light bands over its background and under its contents.

use crate::{
    scene::{frame_columns, Layer},
    theme::Palette,
};
use cboard_canvas::{Aabb, Camera, Point};
use gpui_kit::{bounds, fill, point, px, size, Bounds, Pixels, Window};

const BAND_ALPHA: f32 = 0.1;

pub(super) fn paint(
    layer: &Layer,
    frame: &Aabb,
    viewport: Bounds<Pixels>,
    camera: Camera,
    palette: Palette,
    window: &mut Window,
) {
    let Some(columns) = frame_columns(&layer.node.meta, frame, camera.zoom()) else {
        return;
    };
    let mut color = palette.accent;
    color.a = BAND_ALPHA * layer.style.opacity;
    let origin = viewport.origin;
    for (from, to) in columns.bands() {
        let a = camera.world_to_screen(Point::new(from, frame.min.y));
        let b = camera.world_to_screen(Point::new(to, frame.max.y));
        let at = point(origin.x + px(a.x as f32), origin.y + px(a.y as f32));
        let extent = size(px((b.x - a.x) as f32), px((b.y - a.y) as f32));
        window.paint_quad(fill(bounds(at, extent), color));
    }
}
