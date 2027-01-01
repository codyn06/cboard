//! Presenting one frame at a time, following the links between layers. Nothing here writes.

use super::{render_brand_mark, CboardApp};
use crate::{
    canvas_view::present::ScreenPainter,
    model::{Surface, ToastKind},
    scene::{screen_camera, DesignScene, History, Layer, Link},
    theme::palette,
};
use cboard_canvas::Point;
use gpui_kit::{
    canvas,
    component::{button::Button, Disableable as _, Sizable as _, TitleBar},
    div,
    prelude::FluentBuilder as _,
    px, AnyElement, Bounds, Context, InteractiveElement as _, IntoElement as _, KeyDownEvent,
    MouseButton, MouseDownEvent, MouseMoveEvent, ParentElement as _, Pixels, Styled as _,
    TestSupportExt as _, Window,
};
use std::{cell::Cell, rc::Rc, sync::Arc, time::Duration};

/// How long a click beside the links outlines them.
const FLASH: Duration = Duration::from_millis(700);
const NO_FRAME: &str = "Add a frame first, then present it";
const FRAME_GONE: &str = "The frame you were presenting is gone";
const PAGE_GONE: &str = "The page you were presenting is gone";

/// What is being presented.
pub struct Presented {
    pub frame: String,
    /// The place in the history, counted from 1, and its length.
    pub position: (usize, usize),
    /// Whether the linked layers are outlined.
    pub outlined: bool,
    /// Whether the pointer is over a linked layer.
    pub hand: bool,
}

pub(super) struct Presentation {
    project: Option<String>,
    history: History,
    /// The page as last shown.
    scene: Arc<DesignScene>,
    generation: u64,
    painter: ScreenPainter,
    /// Where the frame is painted, in the window.
    area: Rc<Cell<Option<Bounds<Pixels>>>>,
    pointer: Option<gpui_kit::Point<Pixels>>,
    hand: bool,
    outlined: bool,
    flashes: u64,
}

impl Presentation {
    /// The working or broken link under the window position `at`.
    fn link_at(&self, at: gpui_kit::Point<Pixels>) -> Option<Link> {
        let area = self.area.get()?;
        let screen = self.history.current();
        let camera = screen_camera(
            self.scene.get(screen)?.world?,
            f32::from(area.size.width).into(),
            f32::from(area.size.height).into(),
        );
        let at = at - area.origin;
        let world =
            camera.screen_to_world(Point::new(f32::from(at.x).into(), f32::from(at.y).into()));
        self.scene.link_at(screen, world)
    }

    fn over_link(&self) -> bool {
        matches!(
            self.pointer.and_then(|at| self.link_at(at)),
            Some(Link::To(_))
        )
    }
}

impl CboardApp {
    pub fn presented(&self) -> Option<Presented> {
        self.presenting.as_ref().map(|s| Presented {
            frame: s.history.current().to_owned(),
            position: s.history.position(),
            outlined: s.outlined,
            hand: s.hand,
        })
    }

    /// Starts at the frame of the selection, or the first of the page.
    pub(super) fn present(&mut self, cx: &mut Context<Self>) {
        if self.surface != Surface::Canvas {
            self.toast(ToastKind::Warn, "Open the Canvas to present", cx);
            return;
        }
        let start = self
            .scene
            .as_ref()
            .and_then(|s| s.start_screen(&self.selected_layers));
        let Some(start) = start else {
            self.toast(ToastKind::Warn, NO_FRAME, cx);
            return;
        };
        self.viewport.update(cx, |vp, cx| {
            vp.cancel_drag(cx);
            vp.set_space_held(false, cx);
            vp.set_alt(false, cx);
        });
        self.set_eyedropper(false, cx);
        self.close_color_picker(None, cx);
        self.sidebar_drag = None;
        self.stop_following(cx);
        // What is already typed is saved first: its fields are about to go away.
        self.flush_pending_canvas_edits(cx);
        let Some(scene) = self.scene.clone() else {
            return;
        };
        self.presenting = Some(Presentation {
            project: self.active_project_id.clone(),
            history: History::new(start),
            scene,
            generation: 0,
            painter: ScreenPainter::default(),
            area: Rc::new(Cell::new(None)),
            pointer: None,
            hand: false,
            outlined: false,
            flashes: 0,
        });
        self.pending_root_focus = true;
        cx.notify();
    }

    pub(super) fn end_presenting(&mut self, notice: Option<&str>, cx: &mut Context<Self>) {
        if self.presenting.take().is_none() {
            return;
        }
        self.pending_root_focus = true;
        if let Some(notice) = notice {
            self.toast(ToastKind::Warn, notice, cx);
        }
        cx.notify();
    }

    /// Takes up what changed since the last frame drawn, and leaves when there is nothing left
    /// to show or something else needs the window.
    pub(super) fn sync_presentation(&mut self, cx: &mut Context<Self>) {
        let Some(show) = self.presenting.as_mut() else {
            return;
        };
        let elsewhere = self.surface != Surface::Canvas
            || self.modal.is_some()
            || self.share.is_some()
            || self.active_project_id != show.project;
        if elsewhere {
            self.end_presenting(None, cx);
            return;
        }
        // While a page loads there is no scene: the last one stays up.
        let Some(scene) = self.scene.as_ref() else {
            return;
        };
        if Arc::ptr_eq(scene, &show.scene) {
            return;
        }
        let gone = if scene.root != show.scene.root {
            Some(PAGE_GONE)
        } else if !show.history.retain(|id| scene.is_screen(id)) {
            Some(FRAME_GONE)
        } else {
            None
        };
        if let Some(notice) = gone {
            self.end_presenting(Some(notice), cx);
            return;
        }
        show.scene = Arc::clone(scene);
        show.generation += 1;
        show.hand = show.over_link();
    }

    /// Moves through the history.
    fn step_presentation(&mut self, step: impl FnOnce(&mut History), cx: &mut Context<Self>) {
        if let Some(show) = self.presenting.as_mut() {
            step(&mut show.history);
            show.outlined = false;
            show.hand = show.over_link();
            cx.notify();
        }
    }

    fn click_presentation(&mut self, at: gpui_kit::Point<Pixels>, cx: &mut Context<Self>) {
        let Some(show) = self.presenting.as_mut() else {
            return;
        };
        match show.link_at(at) {
            Some(Link::To(target)) => self.step_presentation(|h| h.open(&target), cx),
            Some(Link::Broken) => {}
            None => {
                show.outlined = true;
                show.flashes += 1;
                let flash = show.flashes;
                cx.notify();
                cx.spawn(async move |this, cx| {
                    cx.background_executor().timer(FLASH).await;
                    let _ = this.update(cx, |app, cx| {
                        if let Some(show) = app.presenting.as_mut().filter(|s| s.flashes == flash) {
                            show.outlined = false;
                            cx.notify();
                        }
                    });
                })
                .detach();
            }
        }
    }

    fn move_over_presentation(&mut self, at: gpui_kit::Point<Pixels>, cx: &mut Context<Self>) {
        if let Some(show) = self.presenting.as_mut() {
            show.pointer = Some(at);
            let hand = show.over_link();
            if hand != show.hand {
                show.hand = hand;
                cx.notify();
            }
        }
    }

    fn present_key(&mut self, ev: &KeyDownEvent, cx: &mut Context<Self>) {
        let m = ev.keystroke.modifiers;
        if m.control || m.alt || m.shift || m.platform {
            return;
        }
        match ev.keystroke.key.as_str() {
            "left" | "backspace" => self.step_presentation(History::back, cx),
            "right" => self.step_presentation(History::forward, cx),
            "home" => self.step_presentation(History::first, cx),
            _ => {}
        }
    }

    /// The whole window while presenting: nothing of the app under it is there to react.
    pub(super) fn render_presentation(
        &self,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let show = self.presenting.as_ref()?;
        let p = palette(self.theme_mode);
        let screen = show.history.current().to_owned();
        let name = show.scene.get(&screen).map(Layer::name).unwrap_or_default();
        let (at, of) = show.history.position();
        let outlined = if show.outlined {
            show.scene.linked_boxes(&screen)
        } else {
            Vec::new()
        };
        let (painter, scene, area) = (
            show.painter.clone(),
            Arc::clone(&show.scene),
            Rc::clone(&show.area),
        );
        let (theme, generation) = (self.theme_mode, show.generation);
        let phone = self.on_phone();
        let insets = self.insets(window).effective();
        let button = |id: &'static str,
                      label: &'static str,
                      enabled: bool,
                      step: fn(&mut History),
                      cx: &mut Context<Self>| {
            Button::new(id)
                .small()
                .map(|b| crate::touch_input::sized(b, phone))
                .label(label)
                .disabled(!enabled)
                .on_click(cx.listener(move |this, _, window: &mut Window, cx| {
                    this.step_presentation(step, cx);
                    this.focus_handle.focus(window, cx);
                }))
        };

        let root = div()
            .id("present-root")
            .track_focus(&self.focus_handle)
            .key_context("Presentation")
            .size_full()
            .flex()
            .flex_col()
            .bg(p.bg_app)
            .text_color(p.text)
            .pt(insets.top)
            .pr(insets.right)
            .pb(insets.bottom)
            .pl(insets.left)
            .on_action(cx.listener(|this, _: &super::CloseOverlay, _, cx| {
                this.end_presenting(None, cx);
            }))
            .on_key_down(cx.listener(|this, ev, _, cx| this.present_key(ev, cx)))
            .child(self.back_swipes(cx))
            .when(crate::device::device().title_bar, |this| {
                this.child(
                    TitleBar::new()
                        .on_close_window(cx.listener(|this, _, window, cx| {
                            if this.request_close(window, cx) {
                                window.remove_window();
                            }
                        }))
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap(px(7.0))
                                .child(render_brand_mark(16.0))
                                .child(
                                    div()
                                        .text_size(px(12.0))
                                        .text_color(p.text_2)
                                        .child("cboard"),
                                ),
                        ),
                )
            })
            .child(
                div()
                    .id("present-stage")
                    .test_support()
                    .flex_1()
                    .min_h_0()
                    .when(show.hand, |this| this.cursor_pointer())
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|this, ev: &MouseDownEvent, _, cx| {
                            this.click_presentation(ev.position, cx);
                        }),
                    )
                    .on_mouse_move(cx.listener(|this, ev: &MouseMoveEvent, _, cx| {
                        this.move_over_presentation(ev.position, cx);
                    }))
                    .child(
                        canvas(
                            move |bounds, _, _| bounds,
                            move |bounds, _, window, cx| {
                                area.set(Some(bounds));
                                painter.paint(
                                    bounds, &scene, &screen, &outlined, theme, generation, window,
                                    cx,
                                );
                            },
                        )
                        .size_full(),
                    ),
            )
            // Under the frame, so it never covers any of it.
            .child(
                div()
                    .id("present-bar")
                    .test_support()
                    .flex_none()
                    .px(px(12.0))
                    .py(px(6.0))
                    .flex()
                    .items_center()
                    .justify_center()
                    .gap(px(10.0))
                    .bg(p.surface)
                    .border_t_1()
                    .border_color(p.border)
                    .child(
                        div()
                            .min_w_0()
                            .when(phone, |this| this.flex_1())
                            .max_w(px(320.0))
                            .truncate()
                            .text_size(px(13.0))
                            .child(name),
                    )
                    .child(
                        div()
                            .text_size(px(12.0))
                            .text_color(p.text_3)
                            .child(format!("{at} of {of}")),
                    )
                    .child(button("present-back", "Back", at > 1, History::back, cx))
                    .child(button(
                        "present-forward",
                        "Forward",
                        at < of,
                        History::forward,
                        cx,
                    ))
                    .child(
                        Button::new("present-exit")
                            .small()
                            .map(|b| crate::touch_input::sized(b, phone))
                            .label(if phone { "Exit" } else { "Exit (Esc)" })
                            .on_click(cx.listener(|this, _, _, cx| this.end_presenting(None, cx))),
                    ),
            );
        Some(root.into_any_element())
    }
}

#[cfg(test)]
mod tests;
