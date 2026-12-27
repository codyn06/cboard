//! Ties [`crate::presence`] to the app: what comes in, what goes out, and following.

use super::*;
use crate::presence::{Applied, Identity, Local, Outbox, Roster, TAG_EPHEMERAL, TICK};
use crate::presence_view::{person_chip, OverlayState, PresenceOverlay, Remote, StopFollowing};
use cboard_core::presence::{Ephemeral, ViewState};
use gpui_kit::Task;
use std::hash::{BuildHasher as _, Hasher as _, RandomState};

/// People shown in the top bar before the rest become a count, by the window's width.
const MAX_CHIPS: usize = 8;
const MAX_CHIPS_NARROW: usize = 3;
const MAX_CHIPS_TIGHT: usize = 1;

struct Following {
    peer: u64,
    /// The page this app is on while it follows. Any other means the user changed it.
    page: Option<String>,
}

pub(super) struct PresenceState {
    roster: Roster,
    outbox: Outbox,
    /// The project presence is on for: shared, and its socket open.
    project: Option<String>,
    following: Option<Following>,
    ticker: Option<Task<()>>,
    pub(super) overlay: Entity<PresenceOverlay>,
    #[cfg(feature = "test-seams")]
    sent: Vec<Ephemeral>,
}

impl PresenceState {
    pub(super) fn is_alone(&self) -> bool {
        self.roster.peers().is_empty()
    }

    pub(super) fn new(
        viewport: &Entity<CanvasViewportView>,
        theme_mode: AppThemeMode,
        cx: &mut Context<CboardApp>,
    ) -> Self {
        // Random for each run, so it says nothing about the person or the computer.
        let mut id = [0u8; 8];
        if getrandom::fill(&mut id).is_err() {
            id = RandomState::new().build_hasher().finish().to_le_bytes();
        }
        // 0 means nobody in a message.
        let me = u64::from_le_bytes(id).max(1);
        let viewport = viewport.clone();
        let overlay = cx.new(|_| PresenceOverlay::new(viewport, theme_mode));
        cx.subscribe(&overlay, |this, _, _: &StopFollowing, cx| {
            this.stop_following(cx)
        })
        .detach();
        Self {
            roster: Roster::new(me),
            outbox: Outbox::default(),
            project: None,
            following: None,
            ticker: None,
            overlay,
            #[cfg(feature = "test-seams")]
            sent: Vec::new(),
        }
    }
}

impl CboardApp {
    /// Turns presence on or off to match the open project and its connection.
    pub(super) fn update_presence(&mut self, cx: &mut Context<Self>) {
        let wanted = self
            .active_project_id
            .as_ref()
            .filter(|id| {
                matches!(self.conn, ConnState::Live | ConnState::ReadOnly)
                    && self.projects.iter().any(|p| p.id == **id && p.synced)
            })
            .cloned();
        if wanted == self.presence.project {
            return;
        }
        self.presence.roster.clear();
        self.presence.outbox = Outbox::default();
        self.presence.following = None;
        self.presence.ticker = wanted.is_some().then(|| {
            cx.spawn(async move |this, cx| loop {
                cx.background_executor().timer(TICK).await;
                if this.update(cx, |app, cx| app.tick_presence(cx)).is_err() {
                    break;
                }
            })
        });
        self.presence.project = wanted;
        self.refresh_presence_overlay(cx);
        cx.notify();
    }

    fn tick_presence(&mut self, cx: &mut Context<Self>) {
        let now = cx.background_executor().now();
        if self.presence.roster.expire(now) {
            cx.notify();
        }
        self.follow_view(cx);
        let local = self.presence_local(cx);
        let me = self.presence.roster.me();
        for msg in self.presence.outbox.due(me, &local, now) {
            self.send_presence(msg);
        }
        self.refresh_presence_overlay(cx);
    }

    fn presence_local(&self, cx: &Context<Self>) -> Local {
        let following = self.presence.following.as_ref().map_or(0, |f| f.peer);
        if self.surface != Surface::Canvas {
            return Local {
                zoom: 1.0,
                ..Local::default()
            };
        }
        let viewport = self.viewport.read(cx);
        let camera = viewport.camera();
        let middle = viewport.center();
        Local {
            page_id: self.active_page_id.clone().unwrap_or_default(),
            center: (middle.x as f32, middle.y as f32),
            zoom: camera.zoom() as f32,
            cursor: viewport.pointer().map(|p| (p.x as f32, p.y as f32)),
            // Others are shown the copy, not a layer inside it.
            selection: self
                .selected_layers
                .iter()
                .map(|id| id.split('/').next().unwrap_or(id).to_owned())
                .collect(),
            following,
        }
    }

    fn send_presence(&mut self, msg: Ephemeral) {
        let Ok(payload) = msg.encode() else {
            return;
        };
        if let Some(api) = &self.api {
            let mut frame = vec![TAG_EPHEMERAL];
            frame.extend(payload);
            api.send_scene_frame(frame);
        }
        #[cfg(feature = "test-seams")]
        self.presence.sent.push(msg);
    }

    /// A presence message from someone else in the open project.
    pub fn receive_presence(&mut self, msg: Ephemeral, cx: &mut Context<Self>) {
        self.update_presence(cx);
        if self.presence.project.is_none() {
            return;
        }
        let now = cx.background_executor().now();
        let whom = |app: &Self, peer: u64| {
            let view = app.presence.roster.peers().get(&peer)?.view.as_ref()?;
            Some(view.following)
        };
        let (peer, before) = match &msg {
            Ephemeral::View(v) => (v.peer, whom(self, v.peer)),
            _ => (0, None),
        };
        match self.presence.roster.apply(msg, now) {
            Applied::Ignored | Applied::Same => return,
            Applied::Joined => {
                self.presence.outbox.resend();
                cx.notify();
            }
            Applied::Changed => {}
        }
        // Whoever starts to follow last goes on; the others in the circle stop.
        if whom(self, peer) != before && self.follows_in_a_circle() {
            self.stop_following(cx);
        }
        self.follow_view(cx);
        self.refresh_presence_overlay(cx);
    }

    /// Hands the overlay what to draw. It redraws only when that changed.
    fn refresh_presence_overlay(&mut self, cx: &mut Context<Self>) {
        let identities = self.presence.roster.identities();
        let page = self.active_page_id.as_deref();
        let remotes = self
            .presence
            .roster
            .peers()
            .iter()
            .filter(|(_, p)| {
                p.view
                    .as_ref()
                    .is_some_and(|v| Some(v.page_id.as_str()) == page)
            })
            .filter_map(|(&peer, p)| {
                Some(Remote {
                    peer,
                    identity: identities.get(&peer)?.clone(),
                    cursor: p.cursor,
                    selection: p.selection.clone(),
                })
            })
            .collect();
        let state = OverlayState {
            remotes,
            following: self
                .presence
                .following
                .as_ref()
                .and_then(|f| identities.get(&f.peer).cloned()),
        };
        let mode = self.theme_mode;
        self.presence
            .overlay
            .update(cx, |overlay, cx| overlay.set(state, mode, cx));
    }

    /// Follows `peer`, or stops when it is the one already followed.
    fn toggle_following(&mut self, peer: u64, window: &mut Window, cx: &mut Context<Self>) {
        if self
            .presence
            .following
            .as_ref()
            .is_some_and(|f| f.peer == peer)
        {
            self.stop_following(cx);
            return;
        }
        self.presence.following = None;
        if self.surface != Surface::Canvas {
            self.switch_surface(Surface::Canvas, Some(window), cx);
        }
        if self.surface != Surface::Canvas {
            return;
        }
        self.presence.following = Some(Following {
            peer,
            page: self.active_page_id.clone(),
        });
        self.follow_view(cx);
        self.refresh_presence_overlay(cx);
        cx.notify();
    }

    fn follows_in_a_circle(&self) -> bool {
        let following = self.presence.following.as_ref();
        following.is_some_and(|f| self.presence.roster.leads_back(f.peer))
    }

    pub(super) fn is_following(&self) -> bool {
        self.presence.following.is_some()
    }

    pub(super) fn stop_following(&mut self, cx: &mut Context<Self>) {
        if self.presence.following.take().is_some() {
            self.refresh_presence_overlay(cx);
            cx.notify();
        }
    }

    /// Moves this app to where the followed person is looking.
    fn follow_view(&mut self, cx: &mut Context<Self>) {
        let Some(following) = &self.presence.following else {
            return;
        };
        let peer = self.presence.roster.peers().get(&following.peer);
        if peer.is_none()
            || self.surface != Surface::Canvas
            || following.page != self.active_page_id
        {
            self.stop_following(cx);
            return;
        }
        let Some(view) = peer.and_then(|p| p.view.clone()) else {
            return;
        };
        let ViewState { page_id, .. } = &view;
        if page_id.is_empty() {
            return;
        }
        if Some(page_id) != self.active_page_id.as_ref() {
            // A page this app has not heard of yet is taken once it has.
            if self.pages.iter().any(|p| p.id == *page_id) {
                self.follow_to_page(page_id.clone(), cx);
            }
            return;
        }
        self.viewport.update(cx, |vp, cx| {
            vp.show_view(
                cboard_canvas::Point::new(f64::from(view.x), f64::from(view.y)),
                f64::from(view.zoom),
                cx,
            )
        });
    }

    fn follow_to_page(&mut self, page: String, cx: &mut Context<Self>) {
        // Like a change of view, it waits for a drag to end: their app repeats where it is.
        if self.viewport.read(cx).is_dragging() {
            return;
        }
        // Following never asks to throw anything away.
        if self.canvas_edits_refused(cx) {
            self.stop_following(cx);
            return;
        }
        self.switch_page_from_rail(page, cx);
        if let Some(f) = &mut self.presence.following {
            f.page = self.active_page_id.clone();
        }
    }

    /// The others in the open project, in the order they are shown.
    pub fn presence_people(&self) -> Vec<(u64, Identity)> {
        let identities = self.presence.roster.identities();
        self.presence
            .roster
            .peers()
            .keys()
            .filter_map(|&peer| Some((peer, identities.get(&peer)?.clone())))
            .collect()
    }

    /// The name of the person whose view is being followed.
    pub fn presence_following(&self) -> Option<String> {
        let peer = self.presence.following.as_ref()?.peer;
        Some(self.presence.roster.identities().remove(&peer)?.name)
    }

    /// The row of people in the top bar. Nothing when this app is alone.
    pub(super) fn render_presence_bar(
        &self,
        p: crate::theme::Palette,
        viewport_w: f32,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        if self.presence.roster.peers().is_empty() {
            return None;
        }
        let identities = self.presence.roster.identities();
        let followed = self.presence.following.as_ref().map(|f| f.peer);
        let max = match viewport_w {
            w if w >= 1280.0 || w <= 0.0 => MAX_CHIPS,
            w if w >= crate::narrow::VERY_NARROW_WIDTH => MAX_CHIPS_NARROW,
            _ => MAX_CHIPS_TIGHT,
        };
        let rest = self.presence.roster.peers().len().saturating_sub(max);
        let mode = self.theme_mode;
        Some(
            div()
                .id("presence-bar")
                .test_support()
                .flex_none()
                .flex()
                .items_center()
                .gap(px(3.0))
                .children(
                    self.presence
                        .roster
                        .peers()
                        .keys()
                        .take(max)
                        .filter_map(|&peer| {
                            let identity = identities.get(&peer)?;
                            Some(
                                person_chip(
                                    format!("presence-person-{peer}"),
                                    identity,
                                    mode,
                                    followed == Some(peer),
                                )
                                .test_support()
                                .map(|d| crate::touch_input::target(d, cx))
                                .on_click(cx.listener(
                                    move |this, _, window, cx| {
                                        this.toggle_following(peer, window, cx)
                                    },
                                )),
                            )
                        }),
                )
                .when(rest > 0, |this| {
                    this.child(
                        div()
                            .text_size(px(11.0))
                            .text_color(p.text_2)
                            .child(format!("+{rest}")),
                    )
                })
                .into_any_element(),
        )
    }

    /// Where `peer`'s cursor is on this app's page.
    #[cfg(feature = "test-seams")]
    pub fn presence_cursor_for_test(&self, peer: u64) -> Option<(f32, f32)> {
        let p = self.presence.roster.peers().get(&peer)?;
        let page = &p.view.as_ref()?.page_id;
        p.cursor
            .filter(|_| Some(page) == self.active_page_id.as_ref())
    }

    /// What was sent since the last call.
    #[cfg(feature = "test-seams")]
    pub fn presence_sent_for_test(&mut self) -> Vec<Ephemeral> {
        std::mem::take(&mut self.presence.sent)
    }
}
