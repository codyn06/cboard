//! What presence looks like: the people in the top bar, and the cursors, selections and follow
//! notice drawn over the canvas. The overlay is its own view, so a moving cursor does not paint
//! the scene again.

use crate::canvas_view::CanvasViewportView;
use crate::presence::{Identity, COLORS};
use crate::theme::{hex, AppThemeMode};
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    div, px, Context, Entity, EventEmitter, Hsla, InteractiveElement as _, IntoElement,
    ParentElement as _, Render, StatefulInteractiveElement as _, Styled as _, Task, TestSupportExt,
    Window,
};
use std::collections::HashMap;
use std::time::{Duration, Instant};

/// How long a cursor takes to reach where it was last reported. A little over the send interval.
const GLIDE: Duration = Duration::from_millis(80);
const FRAME: Duration = Duration::from_millis(16);
/// Selection boxes drawn for one person.
const MAX_BOXES: usize = 64;

/// The fill and text colour for [`Identity::color`].
pub fn colors(identity: &Identity, mode: AppThemeMode) -> (Hsla, Hsla) {
    let (light, dark) = COLORS[identity.color % COLORS.len()];
    if mode.is_dark() {
        (hex(dark), hex(0x111114))
    } else {
        (hex(light), hex(0xffffff))
    }
}

/// A coloured dot with two letters; the full name is on hover.
pub fn person_chip(
    id: String,
    identity: &Identity,
    mode: AppThemeMode,
    followed: bool,
) -> gpui_kit::Stateful<gpui_kit::Div> {
    let (fill, text) = colors(identity, mode);
    let tip = if followed {
        format!("{}. Following; click to stop.", identity.name)
    } else {
        format!("{}. Click to follow.", identity.name)
    };
    div()
        .id(id)
        .flex_none()
        .size(px(26.0))
        .rounded(px(13.0))
        .bg(fill)
        .border_2()
        .border_color(if followed { text } else { fill })
        .flex()
        .items_center()
        .justify_center()
        .cursor_pointer()
        .text_size(px(10.5))
        .font_weight(gpui_kit::FontWeight::SEMIBOLD)
        .text_color(text)
        .tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx))
        .child(identity.initials.clone())
}

/// Someone on the page this app has open.
#[derive(Debug, Clone, PartialEq)]
pub struct Remote {
    pub peer: u64,
    pub identity: Identity,
    /// Scene coordinates.
    pub cursor: Option<(f32, f32)>,
    pub selection: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct OverlayState {
    pub remotes: Vec<Remote>,
    pub following: Option<Identity>,
}

pub struct StopFollowing;

struct Glide {
    from: (f32, f32),
    to: (f32, f32),
    start: Instant,
}

impl Glide {
    fn at(&self, now: Instant) -> (f32, f32) {
        let t = (now.saturating_duration_since(self.start).as_secs_f32() / GLIDE.as_secs_f32())
            .min(1.0);
        (
            self.from.0 + (self.to.0 - self.from.0) * t,
            self.from.1 + (self.to.1 - self.from.1) * t,
        )
    }
}

pub struct PresenceOverlay {
    viewport: Entity<CanvasViewportView>,
    mode: AppThemeMode,
    state: OverlayState,
    glides: HashMap<u64, Glide>,
    frame: Option<Task<()>>,
}

impl EventEmitter<StopFollowing> for PresenceOverlay {}

impl PresenceOverlay {
    pub fn new(viewport: Entity<CanvasViewportView>, mode: AppThemeMode) -> Self {
        Self {
            viewport,
            mode,
            state: OverlayState::default(),
            glides: HashMap::new(),
            frame: None,
        }
    }

    pub fn set(&mut self, state: OverlayState, mode: AppThemeMode, cx: &mut Context<Self>) {
        if self.state == state && self.mode == mode {
            return;
        }
        let now = cx.background_executor().now();
        let mut glides = HashMap::new();
        for remote in &state.remotes {
            let Some(to) = remote.cursor else {
                continue;
            };
            let glide = match self.glides.remove(&remote.peer) {
                Some(g) if g.to == to => g,
                Some(g) => Glide {
                    from: g.at(now),
                    to,
                    start: now,
                },
                None => Glide {
                    from: to,
                    to,
                    start: now,
                },
            };
            glides.insert(remote.peer, glide);
        }
        self.glides = glides;
        self.state = state;
        self.mode = mode;
        cx.notify();
    }

    /// Draws again shortly, while a cursor is still on its way.
    fn keep_gliding(&mut self, now: Instant, cx: &mut Context<Self>) {
        let moving = self
            .glides
            .values()
            .any(|g| g.from != g.to && now.saturating_duration_since(g.start) < GLIDE);
        if moving && self.frame.is_none() {
            self.frame = Some(cx.spawn(async move |this, cx| {
                cx.background_executor().timer(FRAME).await;
                let _ = this.update(cx, |this, cx| {
                    this.frame = None;
                    cx.notify();
                });
            }));
        }
    }
}

fn name_tag(identity: &Identity, mode: AppThemeMode) -> gpui_kit::Div {
    let (fill, text) = colors(identity, mode);
    div()
        .absolute()
        .px(px(5.0))
        .rounded(px(4.0))
        .bg(fill)
        .text_size(px(11.0))
        .text_color(text)
        .whitespace_nowrap()
        .child(identity.name.clone())
}

impl Render for PresenceOverlay {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let now = cx.background_executor().now();
        self.keep_gliding(now, cx);
        let mode = self.mode;
        let viewport = self.viewport.read(cx);
        let camera = viewport.camera();
        let scene = viewport.scene();
        let screen = |x: f64, y: f64| {
            let p = camera.world_to_screen(cboard_canvas::Point::new(x, y));
            (px(p.x as f32), px(p.y as f32))
        };
        let mut root = div()
            .absolute()
            .top_0()
            .left_0()
            .size_full()
            .overflow_hidden();
        for remote in &self.state.remotes {
            let (fill, _) = colors(&remote.identity, mode);
            let boxes = remote
                .selection
                .iter()
                .filter_map(|id| scene?.get(id)?.world)
                .take(MAX_BOXES);
            for (i, b) in boxes.enumerate() {
                let (left, top) = screen(b.min.x, b.min.y);
                root = root.child(
                    div()
                        .absolute()
                        .left(left)
                        .top(top)
                        .w(px((b.width() * camera.zoom()) as f32))
                        .h(px((b.height() * camera.zoom()) as f32))
                        .border_2()
                        .border_color(fill),
                );
                if i == 0 {
                    root = root.child(
                        name_tag(&remote.identity, mode)
                            .id(format!("presence-selection-{}", remote.peer))
                            .test_support()
                            .left(left)
                            .top(top - px(18.0)),
                    );
                }
            }
        }
        for remote in &self.state.remotes {
            let Some(glide) = self.glides.get(&remote.peer) else {
                continue;
            };
            let (x, y) = glide.at(now);
            let (left, top) = screen(f64::from(x), f64::from(y));
            let (fill, _) = colors(&remote.identity, mode);
            // The dot's corner is the pointer's tip.
            root = root.child(
                div()
                    .id(format!("presence-cursor-{}", remote.peer))
                    .test_support()
                    .absolute()
                    .left(left)
                    .top(top)
                    .child(
                        div()
                            .size(px(10.0))
                            .rounded_tr(px(5.0))
                            .rounded_br(px(5.0))
                            .rounded_bl(px(5.0))
                            .bg(fill),
                    )
                    .child(
                        name_tag(&remote.identity, mode)
                            .left(px(10.0))
                            .top(px(10.0)),
                    ),
            );
        }
        root.when_some(self.state.following.clone(), |root, who| {
            let (fill, text) = colors(&who, mode);
            root.child(
                div()
                    .absolute()
                    .top_0()
                    .left_0()
                    .size_full()
                    .border_2()
                    .border_color(fill),
            )
            .child(
                div()
                    .absolute()
                    .top(px(8.0))
                    .left_0()
                    .right_0()
                    .flex()
                    .justify_center()
                    .child(
                        div()
                            .id("presence-following")
                            .test_support()
                            .occlude()
                            .flex()
                            .items_center()
                            .gap(px(8.0))
                            .px(px(10.0))
                            .py(px(4.0))
                            .rounded(px(8.0))
                            .bg(fill)
                            .text_size(px(12.0))
                            .text_color(text)
                            .child(format!("Following {}", who.name))
                            .child(
                                div()
                                    .id("presence-stop-follow")
                                    .test_support()
                                    .px(px(6.0))
                                    .rounded(px(4.0))
                                    .border_1()
                                    .border_color(text)
                                    .cursor_pointer()
                                    .on_click(cx.listener(|_, _, _, cx| cx.emit(StopFollowing)))
                                    .child("Stop (Esc)"),
                            ),
                    ),
            )
        })
    }
}
