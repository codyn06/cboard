//! Who a drag is spaced against, and the marks on the equal gaps.

use crate::{scene::DesignScene, theme::Palette};
use cboard_canvas::snap::{Axis, GapGuide};
use cboard_canvas::{Aabb, Camera, Point};
use gpui_kit::{bounds, fill, point, px, size, Window};

/// The box of the layer the dragged ones sit in, which is no neighbour of theirs.
pub(super) fn container(scene: &DesignScene, parent: Option<&str>) -> Option<Aabb> {
    parent
        .and_then(|id| scene.get(id))
        .and_then(|layer| layer.world)
}

pub(super) fn neighbours(targets: &[Aabb], container: Option<Aabb>) -> Vec<Aabb> {
    targets
        .iter()
        .filter(|t| Some(**t) != container)
        .copied()
        .collect()
}

/// A line across each gap, with a short bar at both ends.
pub(super) fn paint_gaps(
    gaps: &[GapGuide],
    ox: f64,
    oy: f64,
    camera: Camera,
    palette: Palette,
    window: &mut Window,
) {
    let mut bar = |x: f64, y: f64, w: f64, h: f64| {
        let at = point(px((ox + x) as f32), px((oy + y) as f32));
        let b = bounds(at, size(px(w as f32), px(h as f32)));
        window.paint_quad(fill(b, palette.danger));
    };
    for gap in gaps {
        let (from, to) = match gap.axis {
            Axis::X => (Point::new(gap.from, gap.at), Point::new(gap.to, gap.at)),
            Axis::Y => (Point::new(gap.at, gap.from), Point::new(gap.at, gap.to)),
        };
        let (a, b) = (camera.world_to_screen(from), camera.world_to_screen(to));
        match gap.axis {
            Axis::X => {
                bar(a.x, a.y - 0.5, b.x - a.x, 1.0);
                bar(a.x, a.y - 4.0, 1.0, 8.0);
                bar(b.x - 1.0, b.y - 4.0, 1.0, 8.0);
            }
            Axis::Y => {
                bar(a.x - 0.5, a.y, 1.0, b.y - a.y);
                bar(a.x - 4.0, a.y, 8.0, 1.0);
                bar(b.x - 4.0, b.y - 1.0, 8.0, 1.0);
            }
        }
    }
}
