//! Draws a frame's grid over its background and under its contents.

use crate::{
    scene::{grid_color, grid_lines, grid_shown, grid_size, Layer, PaintColor},
    theme::Palette,
};
use cboard_canvas::{Aabb, Camera, Point};
use gpui_kit::{bounds, fill, point, px, size, Bounds, Hsla, Pixels, Window};

#[allow(clippy::too_many_arguments)]
pub(super) fn paint(
    layer: &Layer,
    frame: &Aabb,
    preview: Option<PaintColor>,
    viewport: Bounds<Pixels>,
    camera: Camera,
    palette: Palette,
    window: &mut Window,
) {
    if !grid_shown(&layer.node.meta) {
        return;
    }
    let view = camera.viewport(
        f32::from(viewport.size.width).into(),
        f32::from(viewport.size.height).into(),
    );
    let (xs, ys) = grid_lines(frame, grid_size(&layer.node.meta), &view, camera.zoom());
    let stored = grid_color(&layer.node.meta).map(Hsla::from);
    let mut color = match preview {
        Some(PaintColor::Fixed(c)) => Hsla::from(c),
        _ => stored.unwrap_or_else(|| {
            let mut c = palette.accent;
            c.a = 0.25;
            c
        }),
    };
    color.a *= layer.style.opacity;
    let (ox, oy) = (
        f64::from(f32::from(viewport.origin.x)),
        f64::from(f32::from(viewport.origin.y)),
    );
    let mut line = |from: Point, to: Point| {
        let (a, b) = (camera.world_to_screen(from), camera.world_to_screen(to));
        let at = point(px((ox + a.x) as f32), px((oy + a.y) as f32));
        let extent = size(
            px((b.x - a.x).max(1.0) as f32),
            px((b.y - a.y).max(1.0) as f32),
        );
        window.paint_quad(fill(bounds(at, extent), color));
    };
    for x in xs {
        line(Point::new(x, frame.min.y), Point::new(x, frame.max.y));
    }
    for y in ys {
        line(Point::new(frame.min.x, y), Point::new(frame.max.x, y));
    }
}
