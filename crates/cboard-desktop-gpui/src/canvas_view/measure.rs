//! Distances from the selection to the layer under the pointer while Alt is held.

use super::{spacing, CanvasDrag, CanvasViewportView};
use crate::theme::Palette;
use cboard_canvas::measure::{between, label, to_edges};
use cboard_canvas::snap::{Axis, GapGuide};
use cboard_canvas::{Aabb, Camera, Point};
use gpui_kit::{
    bounds, fill, point, px, rgb, size, App, Context, Hsla, Pixels, SharedString, TextRun, Window,
};

const FONT_PX: f32 = 11.0;

/// The box pointed at and the lines to it.
#[derive(Clone, Default, PartialEq)]
pub(super) struct Shown {
    other: Option<Aabb>,
    lines: Vec<GapGuide>,
}

#[derive(Default)]
pub(super) struct Measure {
    alt: bool,
    /// The pointer is over the canvas.
    pub(super) over: bool,
    pub(super) shown: Shown,
}

impl CanvasViewportView {
    pub fn distances(&self) -> &[GapGuide] {
        &self.measure.shown.lines
    }

    pub(crate) fn set_alt(&mut self, alt: bool, cx: &mut Context<Self>) {
        self.measure.alt = alt;
        self.refresh_distances(cx);
    }

    /// Redraws only when what is measured changed.
    pub(super) fn refresh_distances(&mut self, cx: &mut Context<Self>) {
        let next = self.measure_now();
        if next != self.measure.shown {
            self.measure.shown = next;
            cx.notify();
        }
    }

    pub(super) fn measure_now(&self) -> Shown {
        self.pointed_distances().unwrap_or_default()
    }

    fn pointed_distances(&self) -> Option<Shown> {
        let idle = matches!(self.drag, CanvasDrag::None)
            && !self.eyedropper
            && self.editing_text.is_none();
        if !(idle && self.measure.alt && self.measure.over) {
            return None;
        }
        let scene = self.scene.as_deref()?;
        let chosen: Vec<(&str, Aabb)> = self
            .selected_layers
            .iter()
            .filter_map(|id| scene.get(id).filter(|l| !l.hidden))
            .filter_map(|l| Some((l.node.id.as_str(), l.world?)))
            .collect();
        let (first, rest) = chosen.split_first()?;
        let outer = rest.iter().fold(first.1, |all, (_, b)| {
            Aabb::from_corners(
                Point::new(all.min.x.min(b.min.x), all.min.y.min(b.min.y)),
                Point::new(all.max.x.max(b.max.x), all.max.y.max(b.max.y)),
            )
        });
        let world = self
            .camera
            .get()
            .screen_to_world(self.local_canvas_point(self.pointer?));
        let hit = scene.hits_at(world).find(|l| !l.hidden)?;
        let target = scene.selection_target(&hit.node.id, &self.selected_layers);
        if chosen.iter().any(|(id, _)| *id == target) {
            return None;
        }
        let other = scene.get(&target)?.world?;
        let holds_all = chosen
            .iter()
            .all(|(id, _)| scene.ancestors(id).contains(&target));
        Some(Shown {
            other: Some(other),
            lines: if holds_all {
                to_edges(&outer, &other)
            } else {
                between(&outer, &other)
            },
        })
    }
}

/// The box pointed at, the lines, then their numbers on top.
pub(super) fn paint(
    shown: &Shown,
    ox: f64,
    oy: f64,
    camera: Camera,
    palette: Palette,
    window: &mut Window,
    cx: &mut App,
) {
    let at = |p: Point| {
        let s = camera.world_to_screen(p);
        point(px((ox + s.x) as f32), px((oy + s.y) as f32))
    };
    if let Some(other) = shown.other {
        let (a, b) = (at(other.min), at(other.max));
        let mut outline = fill(bounds(a, size(b.x - a.x, b.y - a.y)), gpui_kit::rgba(0));
        outline.border_widths = px(1.0).into();
        outline.border_color = palette.danger;
        window.paint_quad(outline);
    }
    spacing::paint_gaps(&shown.lines, ox, oy, camera, palette, window);
    let font = window.text_style().font();
    let ink: Hsla = rgb(0x00ff_ffff).into();
    for line in &shown.lines {
        let text = SharedString::from(label(line));
        let run = TextRun {
            len: text.len(),
            font: font.clone(),
            color: ink,
            background_color: None,
            underline: None,
            strikethrough: None,
        };
        let shaped = window
            .text_system()
            .shape_line(text, px(FONT_PX), &[run], None);
        let middle = (line.from + line.to) / 2.0;
        let (w, h): (Pixels, Pixels) = (shaped.width + px(8.0), px(FONT_PX + 5.0));
        // Above a level line, right of an upright one.
        let origin = match line.axis {
            Axis::X => {
                let p = at(Point::new(middle, line.at));
                point(p.x - w * 0.5, p.y - h - px(3.0))
            }
            Axis::Y => {
                let p = at(Point::new(line.at, middle));
                point(p.x + px(6.0), p.y - h * 0.5)
            }
        };
        let mut pill = fill(bounds(origin, size(w, h)), palette.danger);
        pill.corner_radii = px(3.0).into();
        window.paint_quad(pill);
        let _ = shaped.paint(
            point(origin.x + px(4.0), origin.y),
            h,
            gpui_kit::TextAlign::Left,
            None,
            window,
            cx,
        );
    }
}
