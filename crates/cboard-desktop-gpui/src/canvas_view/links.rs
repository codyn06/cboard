//! Arrows from linked layers to their frames. Drawn on the canvas only, never exported.

use crate::{
    scene::{DesignScene, Link},
    theme::Palette,
};
use cboard_canvas::{Aabb, Camera, Point};
use gpui_kit::{bounds, fill, point, px, size, PathBuilder, Pixels, Window};
use std::collections::HashMap;

/// Where the line from the middle of `b` to `toward` leaves `b`.
fn edge(b: Aabb, toward: Point) -> Point {
    let (mx, my) = ((b.min.x + b.max.x) * 0.5, (b.min.y + b.max.y) * 0.5);
    let (dx, dy) = (toward.x - mx, toward.y - my);
    let reach = |half: f64, d: f64| if d == 0.0 { f64::MAX } else { half / d.abs() };
    let t = reach(b.width() * 0.5, dx)
        .min(reach(b.height() * 0.5, dy))
        .min(1.0);
    Point::new(mx + dx * t, my + dy * t)
}

fn middle(b: Aabb) -> Point {
    Point::new((b.min.x + b.max.x) * 0.5, (b.min.y + b.max.y) * 0.5)
}

#[allow(clippy::too_many_arguments)]
pub(super) fn paint(
    scene: &DesignScene,
    selected: &[String],
    previews: &HashMap<String, Aabb>,
    ox: f64,
    oy: f64,
    camera: Camera,
    palette: Palette,
    window: &mut Window,
) {
    let world = |id: &str| {
        previews
            .get(id)
            .copied()
            .or_else(|| scene.get(id).and_then(|l| l.world))
    };
    let screen = |p: Point| -> gpui_kit::Point<Pixels> {
        let at = camera.world_to_screen(p);
        point(px((ox + at.x) as f32), px((oy + at.y) as f32))
    };
    for arrow in scene.arrows(selected) {
        let Some(from) = world(&arrow.from) else {
            continue;
        };
        match arrow.link {
            Link::To(target) => {
                if let Some(to) = world(&target) {
                    let start = screen(edge(from, middle(to)));
                    let end = screen(edge(to, middle(from)));
                    paint_arrow(start, end, palette, window);
                }
            }
            Link::Broken => {
                // A badge with a bar on the layer's top right corner.
                let at = screen(Point::new(from.max.x, from.min.y));
                let badge = bounds(at - point(px(7.0), px(7.0)), size(px(14.0), px(14.0)));
                window.paint_quad(fill(badge, palette.danger).corner_radii(px(7.0)));
                let bar = bounds(at - point(px(4.0), px(1.0)), size(px(8.0), px(2.0)));
                window.paint_quad(fill(bar, palette.surface));
            }
        }
    }
}

fn paint_arrow(
    start: gpui_kit::Point<Pixels>,
    end: gpui_kit::Point<Pixels>,
    palette: Palette,
    window: &mut Window,
) {
    let (dx, dy) = (f32::from(end.x - start.x), f32::from(end.y - start.y));
    let length = dx.hypot(dy);
    if length < 1.0 {
        return;
    }
    let (ux, uy) = (dx / length, dy / length);
    let mut line = PathBuilder::stroke(px(1.5));
    line.move_to(start);
    line.line_to(end);
    if let Ok(path) = line.build() {
        window.paint_path(path, palette.accent);
    }
    let back = end - point(px(ux * 9.0), px(uy * 9.0));
    let side = point(px(-uy * 4.5), px(ux * 4.5));
    let mut head = PathBuilder::fill();
    head.move_to(end);
    head.line_to(back + side);
    head.line_to(back - side);
    head.close();
    if let Ok(path) = head.build() {
        window.paint_path(path, palette.accent);
    }
}
