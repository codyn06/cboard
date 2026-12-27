//! Painting one frame for Present, with the canvas's own layer painting.

use super::{paint_layer, TextShapeCache};
use crate::{
    scene::{screen_camera, DesignScene, Layer, Shape},
    theme::{palette, AppThemeMode},
};
use cboard_canvas::{Aabb, Camera};
use gpui_kit::{
    bounds, component::theme::Theme, fill, point, px, rgb, size, App, Bounds, ContentMask, Pixels,
    Window,
};
use std::{borrow::Cow, cell::RefCell, rc::Rc};

/// Shaped text kept between paints of the presented frame.
#[derive(Clone, Default)]
pub(crate) struct ScreenPainter(Rc<RefCell<TextShapeCache>>);

fn on_screen(vp: Bounds<Pixels>, camera: Camera, world: Aabb) -> Bounds<Pixels> {
    let at = camera.world_to_screen(world.min);
    let zoom = camera.zoom();
    bounds(
        point(vp.origin.x + px(at.x as f32), vp.origin.y + px(at.y as f32)),
        size(
            px((world.width() * zoom) as f32),
            px((world.height() * zoom) as f32),
        ),
    )
}

impl ScreenPainter {
    /// Paints `screen` and what is in it, scaled to fit `vp` and clipped to the frame, then
    /// outlines the `outlined` boxes. `generation` changes whenever `scene` does.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn paint(
        &self,
        vp: Bounds<Pixels>,
        scene: &DesignScene,
        screen: &str,
        outlined: &[Aabb],
        theme: AppThemeMode,
        generation: u64,
        window: &mut Window,
        cx: &mut App,
    ) {
        window.paint_quad(fill(vp, rgb(0x000b_0b0d)));
        let Some(frame) = scene.get(screen).and_then(|l| l.world) else {
            return;
        };
        let camera = screen_camera(
            frame,
            f32::from(vp.size.width).into(),
            f32::from(vp.size.height).into(),
        );
        let p = palette(theme);
        let font_family = Theme::global(cx).font_family.clone();
        let mut cache = self.0.borrow_mut();
        cache.sync_context(generation, &font_family);
        let clip = on_screen(vp, camera, frame).intersect(&vp);
        let first = scene.layer_index(screen).unwrap_or_default();
        window.with_content_mask(Some(ContentMask { bounds: clip }), |window| {
            window.paint_quad(fill(clip, p.bg_app));
            let mut shape_calls = 0;
            for (i, layer) in scene.subtree(screen).iter().enumerate() {
                let Some(world) = layer.world.filter(|_| !layer.hidden) else {
                    continue;
                };
                // Frames are presented without their titles.
                let layer: Cow<Layer> = if layer.shape == Shape::Frame {
                    let mut untitled = layer.clone();
                    untitled.style.frame_title.clear();
                    Cow::Owned(untitled)
                } else {
                    Cow::Borrowed(layer)
                };
                paint_layer(
                    &layer,
                    (first + i) as u32,
                    &world,
                    None,
                    f32::from(vp.origin.x).into(),
                    f32::from(vp.origin.y).into(),
                    camera,
                    scene.on_a_surface(&layer.node.id),
                    theme.is_dark(),
                    p,
                    generation,
                    false,
                    &font_family,
                    &mut cache,
                    &mut shape_calls,
                    window,
                    cx,
                );
            }
            for world in outlined {
                let mut tint = p.accent;
                tint.a = 0.18;
                let mut quad = fill(on_screen(vp, camera, *world), tint);
                quad.border_widths = px(2.0).into();
                quad.border_color = p.accent;
                window.paint_quad(quad);
            }
        });
    }
}
