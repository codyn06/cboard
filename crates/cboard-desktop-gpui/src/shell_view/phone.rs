//! The shell on a phone: a short top bar, the project's four tabs at the bottom, and a menu sheet
//! for the rest. On its side, the tabs are at the left. The drawings are in
//! `docs/design/phone-layout.html`.

use super::*;
use crate::{
    narrow::{is_low, SizeClass},
    settings_view::has_page,
    sheet::Sheet,
    touch_input::{gestures, Gesture, TARGET},
};
use gpui_kit::{accesskit::Role, BackGestureEvent, BackGesturePhase, DispatchPhase, WindowInsets};

const TOP_BAR: f32 = 56.0;
const TAB_BAR: f32 = 56.0;
const TAB_RAIL: f32 = 84.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum PhoneSheet {
    Menu,
    /// The page's layers, or the project's pages.
    Layers,
    Colour,
    /// The graph's selected node.
    Node,
    Filters,
}

/// Where the tabs are.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Tabs {
    Bottom,
    Left,
}

impl CboardApp {
    pub fn size_class(&self) -> SizeClass {
        self.narrow.class()
    }

    pub(super) fn on_phone(&self) -> bool {
        self.size_class() == SizeClass::Phone
    }

    pub(super) fn insets(&self, window: &Window) -> WindowInsets {
        #[cfg(any(test, feature = "test-seams"))]
        if let Some(insets) = &self.insets_for_test {
            return insets.clone();
        }
        window.insets()
    }

    /// Stands in for the notch and the on-screen keyboard, which gpui's test window cannot report.
    #[cfg(any(test, feature = "test-seams"))]
    pub fn set_insets_for_test(&mut self, insets: WindowInsets, cx: &mut Context<Self>) {
        self.insets_for_test = Some(insets);
        cx.notify();
    }

    /// No tabs without a project. At the bottom they make room for the on-screen keyboard.
    pub(super) fn tabs(&self, window: &Window) -> Option<Tabs> {
        if !self.on_phone() || self.active_project_id.is_none() {
            return None;
        }
        let size = window.viewport_size();
        if is_low(window) && size.width > size.height {
            return Some(Tabs::Left);
        }
        (self.insets(window).ime.bottom <= px(0.0)).then_some(Tabs::Bottom)
    }

    /// The width a surface has: the window without what the system and the tabs cover.
    pub(super) fn page_width(&self, window: &Window) -> f32 {
        let insets = self.insets(window).effective();
        let rail = match self.tabs(window) {
            Some(Tabs::Left) => TAB_RAIL,
            _ => 0.0,
        };
        f32::from(window.viewport_size().width - insets.left - insets.right) - rail
    }

    /// How far messages stay above the lower edge.
    pub(super) fn below_toasts(&self, window: &Window) -> f32 {
        let tabs = match self.tabs(window) {
            Some(Tabs::Bottom) => TAB_BAR,
            _ => 0.0,
        };
        16.0 + tabs + self.edit_bar_height()
    }

    /// The top bar, `body` and the tabs, with the open sheet over the lower two.
    pub(super) fn phone_page(
        &self,
        p: crate::theme::Palette,
        title: Option<&str>,
        banner: Option<AnyElement>,
        body: AnyElement,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let tabs = self.tabs(window);
        let body = self.phone_body(p, body, tabs, cx);
        let page = div()
            .relative()
            .flex_1()
            .min_h_0()
            .w_full()
            .flex()
            .flex_col()
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .flex()
                    .flex_col()
                    .child(body),
            )
            .when(tabs == Some(Tabs::Bottom), |this| {
                this.child(self.phone_tabs(p, Tabs::Bottom, cx))
            })
            .children(self.phone_sheet(p, is_low(window), cx));
        div()
            .flex_1()
            .min_h_0()
            .w_full()
            .flex()
            .when(tabs == Some(Tabs::Left), |this| {
                this.child(self.phone_tabs(p, Tabs::Left, cx))
            })
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .h_full()
                    .flex()
                    .flex_col()
                    .child(self.phone_top_bar(p, title, tabs, cx))
                    .children(banner)
                    .child(page),
            )
            .into_any_element()
    }

    /// Whether the menu offers a new version. A phone or tablet does not update itself.
    fn menu_has_update(&self, cx: &Context<Self>) -> bool {
        device().updates && self.updater.read(cx).offers_update()
    }

    fn phone_top_bar(
        &self,
        p: crate::theme::Palette,
        title: Option<&str>,
        tabs: Option<Tabs>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let place = match self.surface {
            Surface::Home => "Projects".to_owned(),
            Surface::Canvas => self
                .pages
                .iter()
                .find(|page| Some(&page.id) == self.active_page_id.as_ref())
                .map_or_else(|| "Canvas".to_owned(), |page| page.title.clone()),
            Surface::Graph => "Knowledge graph".to_owned(),
            Surface::Settings if self.settings_page_open => SettingsSection::ALL
                .iter()
                .find(|(section, _)| *section == self.settings_section && has_page(*section))
                .map_or("Settings", |(_, label)| label)
                .to_owned(),
            other => other.label().to_owned(),
        };
        let shown = self.shown_sidebar();
        let update = self.menu_has_update(cx);
        let menu = if update {
            "Menu, a new version is available"
        } else {
            "Menu"
        };
        let button = |id: &'static str, label: &'static str, icon: Icon, on: bool| {
            div()
                .id(id)
                .test_support()
                .role(Role::Button)
                .aria_label(label)
                .flex_none()
                .size(px(TARGET))
                .rounded(px(10.0))
                .flex()
                .items_center()
                .justify_center()
                .cursor_pointer()
                .when(on, |this| this.bg(p.accent_soft))
                .child(icon.text_color(if on { p.accent_text } else { p.text_2 }))
        };
        div()
            .id("topbar")
            .test_support()
            .flex_none()
            .w_full()
            .h(px(TOP_BAR))
            .px(px(8.0))
            .flex()
            .items_center()
            .gap(px(4.0))
            .bg(p.surface)
            .border_b_1()
            .border_color(p.border)
            .when(self.surface == Surface::Settings, |this| {
                this.child(
                    button("phone-back", "Back", Icon::new(IconName::ArrowLeft), false)
                        .on_click(cx.listener(|this, _, window, cx| this.go_back(window, cx))),
                )
            })
            .child(
                div()
                    .id("phone-title")
                    .test_support()
                    .flex_1()
                    .min_w_0()
                    .px(px(8.0))
                    .flex()
                    .flex_col()
                    .child(
                        div()
                            .truncate()
                            .text_size(px(16.0))
                            .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                            .child(title.unwrap_or("cboard").to_owned()),
                    )
                    .child(
                        div()
                            .truncate()
                            .text_size(px(12.0))
                            .text_color(p.text_3)
                            .child(place),
                    ),
            )
            .when(
                self.surface.has_left_sidebar() && !self.sheets_for_panels(),
                |this| {
                    this.child(
                        button(
                            "toggle-left-sidebar-btn",
                            "List",
                            Icon::new(IconName::PanelLeft),
                            shown.left_open,
                        )
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.toggle_left_sidebar(Some(window), cx);
                        })),
                    )
                },
            )
            .when(
                self.surface.has_right_sidebar() && !self.sheets_for_panels(),
                |this| {
                    this.child(
                        button(
                            "toggle-right-sidebar-btn",
                            "Details",
                            Icon::new(IconName::PanelRight),
                            shown.right_open,
                        )
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.toggle_right_sidebar(Some(window), cx);
                        })),
                    )
                },
            )
            // On its side, a phone has no height to spare over the canvas.
            .children(
                (tabs == Some(Tabs::Left))
                    .then(|| self.layers_chip(p, cx))
                    .flatten(),
            )
            .child(
                button("phone-menu", menu, Icon::new(IconName::Menu), false)
                    .relative()
                    .when(update, |this| {
                        this.child(
                            div()
                                .id("phone-menu-mark")
                                .test_support()
                                .absolute()
                                .top(px(8.0))
                                .right(px(8.0))
                                .size(px(10.0))
                                .rounded(px(999.0))
                                .border_2()
                                .border_color(p.surface)
                                .bg(p.accent),
                        )
                    })
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.open_phone_sheet(PhoneSheet::Menu, window, cx);
                    })),
            )
            .into_any_element()
    }

    fn phone_tabs(&self, p: crate::theme::Palette, at: Tabs, cx: &mut Context<Self>) -> AnyElement {
        div()
            .id("phone-tabs")
            .test_support()
            .role(Role::TabList)
            .flex_none()
            .flex()
            .bg(p.surface)
            .border_color(p.border)
            .map(|this| match at {
                Tabs::Bottom => this.w_full().h(px(TAB_BAR)).border_t_1(),
                Tabs::Left => this.w(px(TAB_RAIL)).h_full().flex_col().border_r_1(),
            })
            .children(Surface::PROJECT_TABS.into_iter().map(|(surface, label)| {
                let active = self.surface == surface;
                let color = if active { p.accent_text } else { p.text_2 };
                div()
                    .id(format!("nav-tab-{label}"))
                    .test_support()
                    .role(Role::Tab)
                    .aria_label(label)
                    .flex_1()
                    .min_w_0()
                    .min_h(px(TARGET))
                    .flex()
                    .flex_col()
                    .items_center()
                    .justify_center()
                    .gap(px(2.0))
                    .cursor_pointer()
                    .map(|this| match at {
                        Tabs::Bottom => this.border_t_2(),
                        Tabs::Left => this.border_l_2(),
                    })
                    .border_color(if active { p.accent } else { p.surface })
                    .when(active, |this| this.bg(p.accent_soft))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.switch_surface(surface, Some(window), cx);
                    }))
                    .child(Icon::new(tab_icon(surface)).text_color(color))
                    .child(div().text_size(px(12.0)).text_color(color).child(label))
            }))
            .into_any_element()
    }

    pub(super) fn open_phone_sheet(
        &mut self,
        kind: PhoneSheet,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.close_narrow_overlay(window, cx);
        // Also sends the on-screen keyboard away.
        self.focus_handle.focus(window, cx);
        self.show_phone_sheet(kind, cx);
    }

    /// Puts a sheet in the place of the one that is open. One of the same kind keeps its height.
    pub(super) fn show_phone_sheet(&mut self, kind: PhoneSheet, cx: &mut Context<Self>) {
        let open = self.sheet.as_ref().map(|s| s.kind);
        if open != Some(kind) {
            self.close_phone_sheet(cx);
            self.sheet = Some(match kind {
                PhoneSheet::Node | PhoneSheet::Filters => Sheet::new(kind).without_shade(),
                _ => Sheet::new(kind),
            });
        }
        cx.notify();
    }

    /// True when a sheet was open.
    pub(super) fn close_phone_sheet(&mut self, cx: &mut Context<Self>) -> bool {
        let Some(sheet) = self.sheet.take() else {
            return false;
        };
        self.phone_sheet_closed(sheet.kind, cx);
        cx.notify();
        true
    }

    fn phone_sheet(
        &self,
        p: crate::theme::Palette,
        low: bool,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let sheet = self.sheet.as_ref()?;
        let (title, body) = match sheet.kind {
            PhoneSheet::Menu => ("Menu".into(), self.phone_menu(p, cx)),
            kind => self.phone_sheet_content(kind, p, cx)?,
        };
        let finger = gestures(cx, |this, gesture, _, cx| {
            let Some(sheet) = &mut this.sheet else {
                return false;
            };
            match *gesture {
                Gesture::DragStart { from, at } => {
                    sheet.grab(from.y);
                    sheet.pull_to(at.y);
                }
                Gesture::DragMove(at) => sheet.pull_to(at.y),
                Gesture::DragCancel => sheet.cancel(),
                Gesture::DragEnd(_) => {
                    if !sheet.release() {
                        this.close_phone_sheet(cx);
                    }
                }
                _ => return false,
            }
            cx.notify();
            true
        });
        let app = cx.entity();
        // A node's sheet leaves the graph in view beside it, also in a low window.
        Some(sheet.render(
            low && sheet.kind != PhoneSheet::Node,
            p,
            title,
            finger,
            cx.listener(|this, _, _, cx| {
                if let Some(sheet) = &mut this.sheet {
                    sheet.toggle_height();
                    cx.notify();
                }
            }),
            move |_, cx| {
                app.update(cx, |this, cx| {
                    this.close_phone_sheet(cx);
                })
            },
            body,
        ))
    }

    /// What the wide top bar shows beside the tabs.
    fn phone_menu(&self, p: crate::theme::Palette, cx: &mut Context<Self>) -> AnyElement {
        let project = self.active_project_id.is_some();
        let shared = self
            .projects
            .iter()
            .any(|e| Some(&e.id) == self.active_project_id.as_ref() && e.synced);
        let row = |id: &'static str, icon: Icon, label: &'static str, note: &'static str| {
            menu_row(p, icon.into_any_element(), label, note)
                .id(id)
                .test_support()
                .role(Role::Button)
                .aria_label(label)
                .cursor_pointer()
        };
        let (status, tone) = self.status(p);
        let update = self
            .menu_has_update(cx)
            .then(|| self.updater.read(cx).button(false, false))
            .flatten();
        div()
            .flex()
            .flex_col()
            .child(
                row(
                    "phone-menu-search",
                    Icon::new(IconName::Search),
                    "Search",
                    "",
                )
                .on_click(cx.listener(|this, _, window, cx| {
                    this.close_phone_sheet(cx);
                    this.open_palette(window, cx);
                })),
            )
            .children(update.map(|button| {
                let icon = Icon::new(AssetIcon::RefreshCw).into_any_element();
                menu_row(p, icon, "New version", "").child(div().flex_none().child(button))
            }))
            .when(project, |this| {
                this.child(
                    row(
                        "phone-menu-projects",
                        Icon::new(IconName::LayoutDashboard),
                        "All projects",
                        "",
                    )
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.close_phone_sheet(cx);
                        this.switch_surface(Surface::Home, Some(window), cx);
                    })),
                )
                .child(
                    row(
                        "phone-menu-share",
                        Icon::new(AssetIcon::Share2),
                        "Share",
                        if shared {
                            "Shared through a relay"
                        } else {
                            "Not shared"
                        },
                    )
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.close_phone_sheet(cx);
                        this.open_share(cx);
                    })),
                )
            })
            .child(
                row(
                    "phone-menu-settings",
                    Icon::new(AssetIcon::Settings),
                    "Settings",
                    "",
                )
                .on_click(cx.listener(|this, _, window, cx| {
                    this.close_phone_sheet(cx);
                    this.switch_surface(Surface::Settings, Some(window), cx);
                })),
            )
            .child(menu_row(
                p,
                Icon::new(AssetIcon::Palette).into_any_element(),
                "Theme",
                "",
            ))
            .child(
                div()
                    .flex()
                    .gap(px(4.0))
                    .p(px(4.0))
                    .rounded(px(10.0))
                    .bg(p.surface_2)
                    .children(
                        [
                            (ThemePreference::Light, "Light"),
                            (ThemePreference::Dark, "Dark"),
                            (ThemePreference::System, "System"),
                        ]
                        .map(|(pref, label)| {
                            let on = self.theme_pref == pref;
                            div()
                                .id(format!("phone-theme-{label}"))
                                .test_support()
                                .role(Role::RadioButton)
                                .aria_label(label)
                                .flex_1()
                                .min_h(px(TARGET))
                                .rounded(px(8.0))
                                .flex()
                                .items_center()
                                .justify_center()
                                .cursor_pointer()
                                .border_1()
                                .border_color(if on { p.accent } else { p.surface_2 })
                                .when(on, |this| this.bg(p.surface))
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    this.set_theme_preference(pref, Some(window), cx);
                                }))
                                .child(label)
                        }),
                    ),
            )
            .children(self.render_presence_bar(p, 0.0, cx))
            .child(
                menu_row(
                    p,
                    div()
                        .size(px(12.0))
                        .mx(px(2.0))
                        .rounded(px(999.0))
                        .bg(tone)
                        .into_any_element(),
                    status,
                    "",
                )
                .id("phone-menu-status")
                .test_support(),
            )
            .into_any_element()
    }

    /// Ends a presentation or closes what lies over the page, or else leaves the page: Settings for where it was opened
    /// from, and a project for the list of projects.
    pub(super) fn go_back(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.presenting.is_some() {
            self.end_presenting(None, cx);
        } else if self.share.is_some() {
            self.close_share(cx);
        } else if self.modal.is_some() {
            self.close_modal(Some(window), cx);
        } else if self.restore_dialog.is_some() {
            self.close_restore_dialog(window, cx);
        } else if self.palette_open {
            self.close_palette(window, cx);
        } else if self.close_phone_sheet(cx) {
        } else if self.color_picker_target.is_some() {
            self.close_color_picker(Some(window), cx);
        } else if self.close_narrow_overlay(window, cx) || self.close_settings_page(cx) {
        } else if self.surface == Surface::Settings {
            let to = match (&self.active_project_id, self.before_settings) {
                (None, _) => Surface::Home,
                (Some(_), Surface::Home) => Surface::Canvas,
                (Some(_), before) => before,
            };
            self.switch_surface(to, Some(window), cx);
        } else if self.surface != Surface::Home {
            self.switch_surface(Surface::Home, Some(window), cx);
        }
    }

    /// A phone's page of Settings goes back to the list of them. True when one was open.
    fn close_settings_page(&mut self, cx: &mut Context<Self>) -> bool {
        let open = self.surface == Surface::Settings && self.on_phone() && self.settings_page_open;
        if open {
            self.settings_page_open = false;
            cx.notify();
        }
        open
    }

    /// False on the list of projects with nothing over it: the system then has the swipe.
    pub(super) fn can_go_back(&self) -> bool {
        self.surface != Surface::Home
            || self.share.is_some()
            || self.modal.is_some()
            || self.restore_dialog.is_some()
            || self.palette_open
            || self.sheet.is_some()
    }

    /// Hears the system's back swipe anywhere in the window. gpui's own listener hears it only
    /// where nothing covers its element, and a sheet or a dialog covers the root.
    pub(super) fn back_swipes(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let app = cx.entity();
        canvas(
            |_, _, _| (),
            move |_, _, window, _| {
                window.on_mouse_event(move |ev: &BackGestureEvent, phase, window, cx| {
                    if phase != DispatchPhase::Bubble {
                        return;
                    }
                    window.prevent_default();
                    cx.stop_propagation();
                    if ev.phase == BackGesturePhase::Committed {
                        app.update(cx, |this, cx| this.go_back(window, cx));
                    }
                });
            },
        )
        .absolute()
        .size_0()
    }
}

fn menu_row(
    p: crate::theme::Palette,
    icon: AnyElement,
    label: impl Into<gpui_kit::SharedString>,
    note: &'static str,
) -> gpui_kit::Div {
    div()
        .w_full()
        .min_h(px(TAB_BAR))
        .flex()
        .items_center()
        .gap(px(12.0))
        .text_color(p.text)
        .child(icon)
        .child(
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .flex_col()
                .child(div().text_size(px(16.0)).child(label.into()))
                .when(!note.is_empty(), |this| {
                    this.child(div().text_size(px(12.0)).text_color(p.text_3).child(note))
                }),
        )
}
