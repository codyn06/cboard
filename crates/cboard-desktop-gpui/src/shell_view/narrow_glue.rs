//! The shell's part of narrow windows (see [`crate::narrow`]).

use super::*;
use crate::narrow::{backdrop, panel, panel_width, SizeClass, NARROW_WIDTH, VERY_NARROW_WIDTH};

impl CboardApp {
    /// Which side panels show now. The saved layout is `sidebar_state`.
    pub(super) fn shown_sidebar(&self) -> SidebarState {
        self.narrow.shown(self.sidebar)
    }

    /// The panels that take part of the page's row: none while narrow.
    pub(super) fn inline_sidebar(&self) -> SidebarState {
        if self.narrow.active() {
            SidebarState {
                left_open: false,
                right_open: false,
                ..self.sidebar
            }
        } else {
            self.sidebar
        }
    }

    pub(super) fn follow_window_size(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let class = SizeClass::of_window(window);
        if class != SizeClass::Phone {
            self.sheet = None;
        }
        // A value typed in the inspector is kept when the new layout does not show it.
        let typing = self.surface == Surface::Canvas
            && self.inspector.read(cx).is_any_input_focused(window, cx);
        if self.narrow.resize(class) {
            self.sidebar_drag = None;
            if typing && !self.shown_sidebar().right_open {
                self.flush_pending_canvas_edits(cx);
                self.focus_handle.focus(window, cx);
            }
            self.sync_sidebar_entities(cx);
        }
        // After `resize`: it asks which class the window has now.
        self.follow_phone(class == SizeClass::Phone, window, cx);
    }

    /// Opens or closes a panel over the page. False in a wide window, where the caller changes
    /// the saved layout instead.
    pub(super) fn toggle_narrow_panel(
        &mut self,
        side: ResizeSide,
        window: Option<&mut Window>,
        cx: &mut Context<Self>,
    ) -> bool {
        if !self.narrow.active() {
            return false;
        }
        // A phone's canvas and graph have sheets instead.
        if self.sheets_for_panels() {
            return true;
        }
        if self.narrow.open() == Some(side) {
            self.close_narrow_panel(window, cx);
        } else {
            if self.narrow.open() == Some(ResizeSide::Right) && self.surface == Surface::Canvas {
                self.flush_pending_canvas_edits(cx);
            }
            self.narrow.toggle(side);
            self.sheet = None;
            self.sync_sidebar_entities(cx);
            cx.notify();
        }
        true
    }

    pub(super) fn toggle_narrow_panels(
        &mut self,
        window: Option<&mut Window>,
        cx: &mut Context<Self>,
    ) -> bool {
        let side = self.narrow.open().unwrap_or(match self.surface {
            Surface::Graph => ResizeSide::Right,
            _ => ResizeSide::Left,
        });
        let has_panels = self.surface.has_left_sidebar() || self.surface.has_right_sidebar();
        self.narrow.active() && has_panels && self.toggle_narrow_panel(side, window, cx)
    }

    pub(super) fn close_narrow_panel(
        &mut self,
        window: Option<&mut Window>,
        cx: &mut Context<Self>,
    ) -> bool {
        let side = self.narrow.open();
        if !self.narrow.close() {
            return false;
        }
        if side == Some(ResizeSide::Right) && self.surface == Surface::Canvas {
            self.flush_pending_canvas_edits(cx);
        }
        match window {
            Some(window) => self.focus_handle.focus(window, cx),
            None => self.pending_root_focus = true,
        }
        self.sync_sidebar_entities(cx);
        cx.notify();
        true
    }

    /// Closes whatever lies over the page: the shell's panel, or one a view opened itself.
    pub(super) fn close_narrow_overlay(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.close_narrow_panel(Some(window), cx) {
            return true;
        }
        match self.surface {
            Surface::Notebooks => self
                .notebooks
                .clone()
                .is_some_and(|v| v.update(cx, |v, cx| v.close_narrow_overlay(cx))),
            Surface::Graph => self
                .graph
                .clone()
                .is_some_and(|v| v.update(cx, |v, cx| v.close_narrow_overlay(cx))),
            _ => false,
        }
    }

    /// Shows the graph's node panel for a jump to a node: over the page while narrow, so the
    /// saved layout stays. False in a wide window.
    pub(super) fn reveal_right_panel_if_narrow(&mut self) -> bool {
        if self.narrow.active()
            && !self.sheets_for_panels()
            && self.narrow.open() != Some(ResizeSide::Right)
        {
            self.narrow.toggle(ResizeSide::Right);
        }
        self.narrow.active()
    }

    /// `body` with the open panel over it. The canvas rails are drawn here; the other surfaces
    /// draw their own, and this only shades the page beside it.
    pub(super) fn narrow_body(
        &self,
        body: AnyElement,
        p: crate::theme::Palette,
        viewport_w: f32,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let Some(side) = self.narrow.open() else {
            return body;
        };
        let canvas = self.surface == Surface::Canvas;
        let saved = match side {
            ResizeSide::Left => self.sidebar.left_width,
            ResizeSide::Right => self.sidebar.right_width,
        };
        let width = panel_width(saved, viewport_w);
        let (from_left, from_right) = match side {
            ResizeSide::Left => (width, 0.0),
            ResizeSide::Right => (0.0, width),
        };
        let close = cx.listener(|this, _: &gpui_kit::MouseDownEvent, window, cx| {
            this.close_narrow_panel(Some(window), cx);
        });
        let rail = canvas.then(|| {
            let child = match side {
                ResizeSide::Left => self.left_rail.clone().into_any_element(),
                ResizeSide::Right => self.inspector.clone().into_any_element(),
            };
            panel(side, width, p, child)
        });
        // Opened from the inspector, so it sits beside it and above the shade.
        let picker = (canvas && side == ResizeSide::Right && self.color_picker_target.is_some())
            .then(|| {
                div()
                    .absolute()
                    .top(px(54.0))
                    .right(px(width + 14.0))
                    .child(self.color_picker.clone())
            });
        div()
            .relative()
            .flex_1()
            .min_h_0()
            .w_full()
            .flex()
            .flex_col()
            .child(body)
            .child(backdrop("narrow-backdrop", from_left, from_right, close))
            .children(rail)
            .children(picker)
            .into_any_element()
    }
}

impl CboardApp {
    /// How tight the top bar is: (short labels, icons only). People and the update button take
    /// room, so with them it tightens in wider windows.
    pub(super) fn top_bar_fit(&self, width: f32, cx: &gpui_kit::App) -> (bool, bool) {
        let extras = !self.presence.is_alone() || self.updater.read(cx).offers_update();
        let below = |w: f32| width > 0.0 && width < w;
        (
            below(NARROW_WIDTH) || (extras && below(1280.0)),
            below(VERY_NARROW_WIDTH) || (extras && below(900.0)),
        )
    }
}
