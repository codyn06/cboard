//! The device sizes offered while the frame tool is chosen.

use super::{CanvasViewportEvent, CanvasViewportView};
use crate::{
    scene::{fit_camera, CanvasTool, DevicePreset, DEVICE_PRESETS, FIT_PAD},
    theme::Palette,
};
use cboard_canvas::{Aabb, Point};
use gpui_kit::{
    div, px, AnyElement, App, ClickEvent, Context, InteractiveElement as _, IntoElement as _,
    MouseButton, ParentElement as _, StatefulInteractiveElement as _, Styled as _,
    TestSupportExt as _, Window,
};

pub(super) fn render(p: Palette, cx: &mut Context<CanvasViewportView>) -> AnyElement {
    div()
        .id("device-presets")
        .test_support()
        .absolute()
        .top(px(10.0))
        .left(px(10.0))
        .max_h_full()
        .overflow_y_scroll()
        .p(px(4.0))
        .rounded(px(9.0))
        .bg(p.surface)
        .border_1()
        .border_color(p.border)
        .shadow_md()
        .flex()
        .flex_col()
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .on_scroll(|_, _, cx| cx.stop_propagation())
        .children(DEVICE_PRESETS.iter().map(|preset| {
            let pick = cx.listener(move |this, _, _, cx| this.place_preset(preset, cx));
            row(p, format!("preset-{}", preset.id), preset, pick)
        }))
        .into_any_element()
}

/// One line of a preset list: the name and the size.
pub(crate) fn row(
    p: Palette,
    id: String,
    preset: &DevicePreset,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> AnyElement {
    div()
        .id(id)
        .px(px(8.0))
        .py(px(3.0))
        .rounded(px(5.0))
        .cursor_pointer()
        .hover(|st| st.bg(p.surface_2))
        .flex()
        .justify_between()
        .gap(px(14.0))
        .text_size(px(11.5))
        .child(div().text_color(p.text).child(preset.name))
        .child(
            div()
                .text_color(p.text_3)
                .child(format!("{} × {}", preset.w, preset.h)),
        )
        .on_click(on_click)
        .test_support()
        .into_any_element()
}

impl CanvasViewportView {
    /// Asks for a frame of `preset` in the middle of the view, zooming out if it does not fit.
    fn place_preset(&mut self, preset: &'static DevicePreset, cx: &mut Context<Self>) {
        let (vw, vh) = self.viewport_size();
        let camera = self.camera.get();
        let center = camera.screen_to_world(Point::new(vw * 0.5, vh * 0.5));
        let frame = Aabb::from_xywh(
            center.x - preset.w * 0.5,
            center.y - preset.h * 0.5,
            preset.w,
            preset.h,
        );
        let room = camera.viewport(vw, vh).inflate(-FIT_PAD / camera.zoom());
        if !room.covers(&frame) {
            self.zoom_anim_gen = self.zoom_anim_gen.wrapping_add(1);
            self.camera.set(fit_camera(Some(frame), vw, vh, FIT_PAD));
        }
        self.set_tool(CanvasTool::Select, cx);
        cx.emit(CanvasViewportEvent::CommitPreset { preset, center });
    }
}
