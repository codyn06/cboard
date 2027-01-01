use crate::{
    cli_tool::keeper as cli_tool,
    device::{device, Device},
    model::SettingsSection,
    prefs::ThemePreference,
    shell_view::phone_dialogs,
    shell_view::CboardApp,
    theme::{live_on, AppThemeMode, Palette},
    update::RELEASE_NOTES_URL,
};
use cboard_core::time::Timestamp;
use gpui_kit::{
    assets::IconName as AssetIcon,
    component::{
        button::{Button, ButtonVariants as _},
        input::{Input, InputState},
        switch::Switch,
        Disableable as _, Icon, IconName, Sizable as _,
    },
    div,
    prelude::FluentBuilder as _,
    px, AnyElement, AppContext as _, ClipboardItem, Context, Div, Entity, InteractiveElement as _,
    IntoElement, ParentElement as _, ScrollHandle, StatefulInteractiveElement as _, Styled as _,
    TestSupportExt as _, Window,
};

mod phone;
pub(crate) use phone::has_page;

pub struct SettingsViewProps<'a> {
    pub palette: Palette,
    pub theme_pref: ThemePreference,
    pub resolved_theme: AppThemeMode,
    pub active_section: SettingsSection,
    pub server_url: &'a str,
    pub embedded_server: bool,
    pub data_dir: Option<&'a str>,
    /// The last database copy and why the last one failed; None without an embedded server.
    pub copies: Option<(Option<Timestamp>, Option<String>)>,
    pub server_healthy: Option<bool>,
    pub session_name: &'a str,
    pub project_role: Option<&'a str>,
    pub active_project_id: Option<&'a str>,
    pub active_project_title: Option<&'a str>,
    /// Whether the open project is shared through a relay; `None` while unknown.
    pub project_synced: Option<bool>,
    pub workspace_root: Option<&'a Option<String>>,
    pub workspace_loading: bool,
    pub workspace_editing: bool,
    pub workspace_error: Option<&'a str>,
    pub workspace_input: &'a Entity<InputState>,
    pub is_loopback: bool,
    pub close_to_tray: bool,
    /// The desktop shows cboard's tray icon.
    pub tray_shown: bool,
    pub mcp_copied: bool,
    /// The installed version and what the last check said.
    pub update_line: String,
    pub update_checking: bool,
    pub check_for_updates: bool,
    /// The `cboard` command; None when the app came without it.
    pub cli_tool: Option<cli_tool::View>,
    pub draw_with_finger: bool,
    pub scroll_handle: &'a ScrollHandle,
    /// The window is a phone's.
    pub phone: bool,
    /// On a phone: the page of `active_section` is open, not the list.
    pub page_open: bool,
}

pub fn new_workspace_input(window: &mut Window, cx: &mut Context<CboardApp>) -> Entity<InputState> {
    cx.new(|cx| InputState::new(window, cx).placeholder("Absolute path to a git checkout…"))
}

/// The parts of Settings that not every device has.
struct Parts {
    tray: bool,
    updates: bool,
    cli_tool: bool,
    /// The buttons that open the folder of the log or of the database copies.
    reveal_in_folder: bool,
    /// The repository binding, which has a section of its own.
    folders: bool,
}

impl Parts {
    fn has_section(&self, section: SettingsSection) -> bool {
        section != SettingsSection::Workspace || self.folders
    }
}

fn parts_for(device: Device, embedded_server: bool) -> Parts {
    Parts {
        // It keeps the embedded server running.
        tray: device.tray && embedded_server,
        updates: device.updates,
        cli_tool: device.cli_tool,
        reveal_in_folder: device.reveal_in_folder,
        folders: device.folders,
    }
}

pub fn render_settings(props: SettingsViewProps<'_>, cx: &mut Context<CboardApp>) -> AnyElement {
    let p = props.palette;
    let parts = parts_for(device(), props.embedded_server);
    if props.phone {
        return phone::render(&props, &parts, cx);
    }

    div()
        .id("settings-surface")
        .flex_1()
        .size_full()
        .bg(p.bg_app)
        .flex()
        .overflow_hidden()
        .child(render_settings_nav(p, props.active_section, &parts, cx))
        .child(
            div()
                .id("settings-body")
                .test_support()
                .flex_1()
                .min_w_0()
                .min_h_0()
                .h_full()
                .overflow_y_scroll()
                .track_scroll(props.scroll_handle)
                .flex()
                .flex_col()
                .child(settings_row(render_settings_header(p, &props), 28.0, 0.0))
                .child(settings_row(
                    render_general_card(p, &props, &parts, cx),
                    18.0,
                    0.0,
                ))
                .when(parts.folders, |this| {
                    this.child(settings_row(
                        render_workspace_card(p, &props, cx),
                        18.0,
                        0.0,
                    ))
                })
                .child(settings_row(
                    render_appearance_card(p, &props, cx),
                    18.0,
                    0.0,
                ))
                .child(settings_row(render_lan_card(p, &props), 18.0, 0.0))
                .child(settings_row(render_relay_card(p, &props, cx), 18.0, 0.0))
                .child(settings_row(render_shortcuts_card(p, &props), 18.0, 0.0))
                .child(settings_row(
                    render_server_mcp_card(p, &props, cx),
                    18.0,
                    28.0,
                )),
        )
        .into_any_element()
}

fn settings_row(child: AnyElement, top_pad: f32, bottom_pad: f32) -> AnyElement {
    div()
        .w_full()
        .flex_none()
        .px(px(28.0))
        .pt(px(top_pad))
        .pb(px(bottom_pad))
        .child(div().w_full().max_w(px(760.0)).mx_auto().child(child))
        .into_any_element()
}

fn render_settings_nav(
    p: Palette,
    active: SettingsSection,
    parts: &Parts,
    cx: &mut Context<CboardApp>,
) -> AnyElement {
    div()
        .w(px(220.0))
        .h_full()
        .flex_none()
        .bg(p.surface_sidebar)
        .border_r_1()
        .border_color(p.border)
        .p(px(14.0))
        .flex()
        .flex_col()
        .gap(px(4.0))
        .child(
            div()
                .px(px(10.0))
                .py(px(6.0))
                .text_size(px(11.0))
                .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                .text_color(p.text_3)
                .child("SETTINGS"),
        )
        .children(
            SettingsSection::ALL
                .into_iter()
                .filter(|(sec, _)| parts.has_section(*sec))
                .map(|(sec, label)| {
                    let is_active = sec == active;
                    div()
                        .id(format!("settings-nav-{label}"))
                        .test_support()
                        .px(px(10.0))
                        .py(px(7.0))
                        .rounded(px(6.0))
                        .cursor_pointer()
                        .bg(if is_active {
                            p.accent_soft
                        } else {
                            p.surface_sidebar
                        })
                        .hover(|st| if is_active { st } else { st.bg(p.surface_2) })
                        .text_size(px(13.0))
                        .font_weight(if is_active {
                            gpui_kit::FontWeight::MEDIUM
                        } else {
                            gpui_kit::FontWeight::NORMAL
                        })
                        .text_color(if is_active { p.accent_text } else { p.text_2 })
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.set_settings_section(sec, cx);
                        }))
                        .child(label)
                }),
        )
        .into_any_element()
}

fn render_settings_header(p: Palette, props: &SettingsViewProps<'_>) -> AnyElement {
    let lead = if props.is_loopback {
        "Local-first: this machine owns the project. No sign-in on 127.0.0.1."
    } else {
        "Connected to a remote cboard server."
    };
    div()
        .flex()
        .flex_col()
        .gap(px(4.0))
        .child(
            div()
                .text_size(px(22.0))
                .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                .text_color(p.text)
                .child("Settings"),
        )
        .child(div().text_size(px(13.0)).text_color(p.text_2).child(lead))
        .into_any_element()
}

fn section_card(
    p: Palette,
    id: &'static str,
    focused: bool,
    title: impl IntoElement,
    body: impl IntoElement,
) -> AnyElement {
    div()
        .id(id)
        .test_support()
        .p(px(18.0))
        .rounded(px(10.0))
        .bg(p.surface)
        .border_1()
        .border_color(if focused { p.accent } else { p.border })
        .flex()
        .flex_col()
        .gap(px(12.0))
        .child(title)
        .child(body)
        .into_any_element()
}

fn card_title(p: Palette, icon: AssetIcon, text: &'static str) -> AnyElement {
    div()
        .flex()
        .items_center()
        .gap(px(8.0))
        .child(Icon::new(icon).small().text_color(p.accent_text))
        .child(
            div()
                .text_size(px(15.0))
                .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                .text_color(p.text)
                .child(text),
        )
        .into_any_element()
}

/// A setting's text with its buttons: beside it, or on a phone under it.
fn setting_line(phone: bool) -> Div {
    div().flex().gap(px(12.0)).map(|this| {
        if phone {
            this.flex_col()
        } else {
            this.items_center().justify_between()
        }
    })
}

/// A setting with a switch. On a phone a finger anywhere on the line turns it.
fn switch_line(
    id: &'static str,
    phone: bool,
    on: bool,
    enabled: bool,
    cx: &mut Context<CboardApp>,
    set: fn(&mut CboardApp, bool, &mut Context<CboardApp>),
) -> impl gpui_kit::ParentElement + IntoElement {
    div()
        .id(id)
        .test_support()
        .flex()
        .items_center()
        .justify_between()
        .gap(px(12.0))
        .when(phone, |this| this.min_h(px(44.0)))
        // The switch's own click asks for the same value.
        .when(phone && enabled, |this| {
            this.on_click(cx.listener(move |this, _, _, cx| set(this, !on, cx)))
        })
}

fn badge(p: Palette, label: impl Into<String>, tone: gpui_kit::Hsla, phone: bool) -> AnyElement {
    div()
        .px(px(8.0))
        .py(px(2.0))
        .rounded(px(999.0))
        .bg(p.surface_2)
        .border_1()
        .border_color(p.border)
        .text_size(phone_dialogs::small_text(phone, 11.0))
        .font_weight(gpui_kit::FontWeight::MEDIUM)
        .text_color(tone)
        .child(label.into())
        .into_any_element()
}

fn render_general_card(
    p: Palette,
    props: &SettingsViewProps<'_>,
    parts: &Parts,
    cx: &mut Context<CboardApp>,
) -> AnyElement {
    let mode_label = if props.embedded_server {
        "Standalone Single-Process (Embedded Server)"
    } else if props.is_loopback {
        "Local Mode (External Loopback Server)"
    } else {
        "Remote Mode"
    };
    let name = if props.session_name.trim().is_empty() {
        "You"
    } else {
        props.session_name
    };
    let role_label = props
        .project_role
        .map(|r| {
            let mut c = r.chars();
            match c.next() {
                Some(first) => format!("{}{}", first.to_uppercase(), c.as_str()),
                None => String::new(),
            }
        })
        .filter(|s| !s.is_empty());

    let phone = props.phone;
    let body = div()
        .flex()
        .flex_col()
        .gap(px(10.0))
        .child(
            setting_line(phone)
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(10.0))
                        .min_w_0()
                        .child(
                            div()
                                .flex_none()
                                .size(px(32.0))
                                .rounded(px(999.0))
                                .bg(p.accent_soft)
                                .flex()
                                .items_center()
                                .justify_center()
                                .text_size(px(13.0))
                                .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                                .text_color(p.accent_text)
                                .child(if props.is_loopback { "L" } else { "R" }),
                        )
                        .child(
                            div()
                                .flex()
                                .flex_col()
                                .min_w_0()
                                .gap(px(2.0))
                                .child(
                                    div()
                                        .text_size(px(13.5))
                                        .font_weight(gpui_kit::FontWeight::MEDIUM)
                                        .text_color(p.text)
                                        .child(format!("{mode_label} · {name}")),
                                )
                                .child(div().text_size(px(12.0)).text_color(p.text_3).child(
                                    if props.is_loopback {
                                        "Signed in automatically on loopback · no login gate"
                                    } else {
                                        "Authenticated session over network"
                                    },
                                )),
                        ),
                )
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(6.0))
                        .when_some(role_label, |this, role| {
                            this.child(badge(p, role, p.text_2, phone))
                        })
                        .child(badge(
                            p,
                            if props.is_loopback {
                                "Loopback"
                            } else {
                                "Network"
                            },
                            live_on(p.live, p.surface_2),
                            phone,
                        )),
                ),
        )
        .when_some(props.data_dir, |this, dir| {
            this.child(
                div()
                    .px(px(10.0))
                    .py(px(7.0))
                    .rounded(px(6.0))
                    .bg(p.surface_2)
                    .border_1()
                    .border_color(p.border)
                    .flex()
                    .items_center()
                    .gap(px(8.0))
                    .child(
                        div()
                            .flex_none()
                            .text_size(phone_dialogs::small_text(phone, 11.5))
                            .text_color(p.text_3)
                            .child("Data dir:"),
                    )
                    .child(
                        div()
                            .min_w_0()
                            .text_size(px(12.0))
                            .text_color(p.text_2)
                            .truncate()
                            .child(dir.to_owned()),
                    ),
            )
        })
        .when(props.data_dir.is_some() && parts.reveal_in_folder, |this| {
            this.child(render_log_row(p, phone, cx))
        })
        .when_some(
            props.copies.as_ref().filter(|_| props.data_dir.is_some()),
            |this, (last, error)| {
                this.child(render_copies_row(
                    p,
                    *last,
                    error.as_deref(),
                    parts,
                    phone,
                    cx,
                ))
            },
        )
        .when(parts.tray, |this| this.child(render_tray_row(p, props, cx)))
        .when(parts.updates, |this| {
            this.child(render_update_row(p, props, cx))
        })
        .when(crate::touch_input::REPORTED, |this| {
            this.child(render_finger_row(p, props, cx))
        })
        .when(parts.updates, |this| {
            this.child(render_auto_update_row(p, props, cx))
        })
        .when_some(
            props.cli_tool.as_ref().filter(|_| parts.cli_tool),
            |this, tool| this.child(render_cli_tool_row(p, tool, phone, cx)),
        );

    section_card(
        p,
        "settings-sec-general",
        props.active_section == SettingsSection::General,
        card_title(p, AssetIcon::Monitor, "General"),
        body,
    )
}

/// When the last database copy was made, or why the last one failed.
pub fn copies_line(last: Option<Timestamp>, error: Option<&str>) -> String {
    match (error, last) {
        (Some(why), _) => format!("The last copy failed: {why}"),
        // `2026-01-10T12:00:00.000Z`, to the minute.
        (None, Some(at)) => {
            let at = at.to_string();
            format!("Last copy: {} {} UTC.", &at[..10], &at[11..16])
        }
        (None, None) => "No copy yet. The first is made a minute after start.".to_owned(),
    }
}

fn render_copies_row(
    p: Palette,
    last: Option<Timestamp>,
    error: Option<&str>,
    parts: &Parts,
    phone: bool,
    cx: &mut Context<CboardApp>,
) -> AnyElement {
    let id = if error.is_some() {
        "settings-copies-error"
    } else {
        "settings-copies-last"
    };
    setting_line(phone)
        .child(
            div()
                .when(!phone, |this| this.flex_1())
                .min_w_0()
                .flex()
                .flex_col()
                .gap(px(2.0))
                .child(
                    div()
                        .text_size(px(13.0))
                        .text_color(p.text)
                        .child("Database copies"),
                )
                .child(
                    div()
                        .id(id)
                        .test_support()
                        .text_size(px(12.0))
                        .text_color(if error.is_some() { p.danger } else { p.text_3 })
                        .child(copies_line(last, error)),
                ),
        )
        .child(
            div()
                .flex_none()
                .flex()
                .flex_col()
                .when(!phone, |this| this.items_end())
                .gap(px(6.0))
                .child(
                    phone_dialogs::button(Button::new("settings-restore-copy"), phone)
                        .secondary()
                        .label("Restore a copy…")
                        .on_click(
                            cx.listener(|this, _, window, cx| this.open_restore_dialog(window, cx)),
                        ),
                )
                .when(parts.reveal_in_folder, |this| {
                    this.child(
                        phone_dialogs::button(Button::new("settings-open-copies"), phone)
                            .secondary()
                            .label("Open copies folder")
                            .on_click(cx.listener(|this, _, _, cx| this.open_copies_folder(cx))),
                    )
                }),
        )
        .into_any_element()
}

fn render_log_row(p: Palette, phone: bool, cx: &mut Context<CboardApp>) -> AnyElement {
    setting_line(phone)
        .child(
            div()
                .when(!phone, |this| this.flex_1())
                .min_w_0()
                .flex()
                .flex_col()
                .gap(px(2.0))
                .child(
                    div()
                        .text_size(px(13.0))
                        .text_color(p.text)
                        .child("Log file"),
                )
                .child(
                    div()
                        .text_size(px(12.0))
                        .text_color(p.text_3)
                        .child("Errors and crashes. It stays on this computer."),
                ),
        )
        .child(
            div().flex_none().child(
                phone_dialogs::button(Button::new("settings-open-logs"), phone)
                    .secondary()
                    .label("Open log folder")
                    .on_click(cx.listener(|this, _, _, cx| this.open_log_folder(cx))),
            ),
        )
        .into_any_element()
}

fn render_workspace_card(
    p: Palette,
    props: &SettingsViewProps<'_>,
    cx: &mut Context<CboardApp>,
) -> AnyElement {
    let body = if props.active_project_id.is_none() {
        div()
            .text_size(px(13.0))
            .text_color(p.text_2)
            .child("Open a project from Home to bind or unbind its workspace git repository.")
            .into_any_element()
    } else {
        let project_name = props
            .active_project_title
            .unwrap_or("Active project")
            .to_owned();
        let bound_root = props.workspace_root.and_then(|opt| opt.as_deref());
        let is_bound = bound_root.is_some();
        let can_mutate = props.is_loopback && !props.workspace_loading;

        let path_display = if props.workspace_loading {
            div()
                .text_size(px(12.5))
                .text_color(p.text_3)
                .child("Reading workspace binding…")
                .into_any_element()
        } else if let Some(root) = bound_root {
            div()
                .px(px(10.0))
                .py(px(6.0))
                .rounded(px(6.0))
                .bg(p.surface_2)
                .border_1()
                .border_color(p.border)
                .text_size(px(12.5))
                .text_color(p.text)
                .truncate()
                .child(root.to_owned())
                .into_any_element()
        } else {
            div()
                .text_size(px(12.5))
                .text_color(p.text_3)
                .child("Not bound")
                .into_any_element()
        };

        div()
            .flex()
            .flex_col()
            .gap(px(10.0))
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(8.0))
                    .child(
                        div()
                            .text_size(px(12.5))
                            .text_color(p.text_2)
                            .child(format!("Project: {project_name}")),
                    )
                    .when(is_bound, |this| {
                        this.child(badge(p, "Bound", live_on(p.live, p.surface_2), false))
                    }),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(8.0))
                    .child(div().flex_1().min_w_0().child(path_display))
                    .child(
                        Button::new("ws-browse-btn")
                            .secondary()
                            .small()
                            .icon(Icon::new(AssetIcon::FolderOpen))
                            .label("Browse…")
                            .disabled(!can_mutate)
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.browse_workspace_folder(window, cx);
                            })),
                    )
                    .child(
                        Button::new("ws-edit-btn")
                            .secondary()
                            .small()
                            .icon(Icon::new(AssetIcon::Pencil))
                            .label("Edit path")
                            .disabled(!can_mutate)
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.begin_workspace_edit(window, cx);
                            })),
                    )
                    .child(
                        Button::new("ws-unbind-btn")
                            .danger()
                            .small()
                            .label("Unbind")
                            .disabled(!can_mutate || !is_bound)
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.unbind_workspace_root(cx);
                            })),
                    ),
            )
            .when(props.workspace_editing, |this| {
                this.child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(8.0))
                        .child(
                            div().flex_1().child(
                                Input::new(props.workspace_input)
                                    .id("ws-path-input")
                                    .aria_label("Workspace repo path"),
                            ),
                        )
                        .child(
                            Button::new("ws-save-btn")
                                .primary()
                                .small()
                                .label("Save")
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.submit_workspace_edit(Some(window), cx);
                                })),
                        )
                        .child(
                            Button::new("ws-cancel-btn")
                                .secondary()
                                .small()
                                .label("Cancel")
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.cancel_workspace_edit(Some(window), cx);
                                })),
                        ),
                )
            })
            .when_some(props.workspace_error, |this, err| {
                this.child(
                    div()
                        .id("ws-error-banner")
                        .px(px(10.0))
                        .py(px(7.0))
                        .rounded(px(6.0))
                        .bg(p.surface_2)
                        .border_1()
                        .border_color(p.danger)
                        .text_size(px(12.0))
                        .text_color(p.danger)
                        .child(err.to_owned()),
                )
            })
            .child(
                div()
                    .text_size(px(11.5))
                    .text_color(p.text_3)
                    .child(if props.is_loopback {
                        "Only this computer can bind or unbind a local git checkout (loopback-only guard)."
                    } else {
                        "Workspace binding can only be changed from the computer running the server."
                    }),
            )
            .into_any_element()
    };

    section_card(
        p,
        "settings-sec-workspace",
        props.active_section == SettingsSection::Workspace,
        card_title(p, AssetIcon::FolderOpen, "Workspace repo path"),
        body,
    )
}

fn render_tray_row(
    p: Palette,
    props: &SettingsViewProps<'_>,
    cx: &mut Context<CboardApp>,
) -> AnyElement {
    let hint = if !props.tray_shown {
        "This desktop shows no tray icons, so closing the window quits cboard."
    } else if props.close_to_tray {
        "Closing the window leaves the server and MCP endpoint on. Quit from the tray menu."
    } else {
        "Closing the window quits cboard and stops the MCP endpoint."
    };
    switch_line(
        "settings-tray-line",
        props.phone,
        props.close_to_tray && props.tray_shown,
        props.tray_shown,
        cx,
        CboardApp::set_close_to_tray,
    )
    .child(
        div()
            .flex()
            .flex_col()
            .min_w_0()
            .gap(px(2.0))
            .child(
                div()
                    .text_size(px(13.5))
                    .font_weight(gpui_kit::FontWeight::MEDIUM)
                    .text_color(p.text)
                    .child("Keep running in the tray"),
            )
            .child(div().text_size(px(12.0)).text_color(p.text_3).child(hint)),
    )
    .child(
        div().id("settings-tray").test_support().flex_none().child(
            Switch::new("settings-tray-switch")
                .accessibility_label("Keep running in the tray")
                .checked(props.close_to_tray && props.tray_shown)
                .disabled(!props.tray_shown)
                .on_change(cx.listener(|this, on: &bool, _, cx| {
                    this.set_close_to_tray(*on, cx);
                })),
        ),
    )
    .into_any_element()
}

fn setting_text(p: Palette, title: &'static str, hint: impl IntoElement) -> Div {
    div()
        .flex()
        .flex_col()
        .min_w_0()
        .gap(px(2.0))
        .child(
            div()
                .text_size(px(13.5))
                .font_weight(gpui_kit::FontWeight::MEDIUM)
                .text_color(p.text)
                .child(title),
        )
        .child(div().text_size(px(12.0)).text_color(p.text_3).child(hint))
}

fn render_update_row(
    p: Palette,
    props: &SettingsViewProps<'_>,
    cx: &mut Context<CboardApp>,
) -> AnyElement {
    let status = div()
        .id("settings-update-status")
        .test_support()
        .aria_label(props.update_line.clone())
        .child(props.update_line.clone());
    let phone = props.phone;
    setting_line(phone)
        .child(setting_text(p, "Updates", status))
        .child(
            div()
                .flex()
                .flex_none()
                .items_center()
                .gap(px(8.0))
                .child(
                    phone_dialogs::button(Button::new("settings-release-notes"), phone)
                        .ghost()
                        .label("Release notes")
                        .on_click(|_, _, cx| cx.open_url(RELEASE_NOTES_URL)),
                )
                .child(
                    phone_dialogs::button(Button::new("settings-check-now"), phone)
                        .secondary()
                        .label("Check now")
                        .disabled(props.update_checking)
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.updater().clone().update(cx, |u, cx| u.check_now(cx));
                        })),
                ),
        )
        .into_any_element()
}

fn render_auto_update_row(
    p: Palette,
    props: &SettingsViewProps<'_>,
    cx: &mut Context<CboardApp>,
) -> AnyElement {
    let hint = if props.check_for_updates {
        "Asks GitHub at start and once a day. Nothing is installed without a click."
    } else {
        "cboard asks only when you press Check now."
    };
    switch_line(
        "settings-updates-line",
        props.phone,
        props.check_for_updates,
        true,
        cx,
        CboardApp::set_check_for_updates,
    )
    .child(setting_text(p, "Check for updates automatically", hint))
    .child(
        div().flex_none().child(
            Switch::new("settings-updates-switch")
                .accessibility_label("Check for updates automatically")
                .checked(props.check_for_updates)
                .on_change(cx.listener(|this, on: &bool, _, cx| {
                    this.set_check_for_updates(*on, cx);
                })),
        ),
    )
    .into_any_element()
}

fn render_cli_tool_row(
    p: Palette,
    tool: &cli_tool::View,
    phone: bool,
    cx: &mut Context<CboardApp>,
) -> AnyElement {
    let title = "Keep the cboard command up to date";
    let status = div()
        .id("settings-cli-status")
        .test_support()
        .aria_label(tool.lines.join(" "))
        .flex()
        .flex_col()
        .gap(px(2.0))
        .children(tool.lines.iter().cloned());
    switch_line(
        "settings-cli-line",
        phone,
        tool.on,
        !tool.disabled,
        cx,
        CboardApp::set_cli_tool,
    )
    .child(setting_text(p, title, status))
    .child(
        div().flex_none().child(
            Switch::new("settings-cli-switch")
                .accessibility_label(title)
                .checked(tool.on)
                .disabled(tool.disabled)
                .on_change(cx.listener(|this, on: &bool, _, cx| this.set_cli_tool(*on, cx))),
        ),
    )
    .into_any_element()
}

fn render_finger_row(
    p: Palette,
    props: &SettingsViewProps<'_>,
    cx: &mut Context<CboardApp>,
) -> AnyElement {
    switch_line(
        "settings-finger-line",
        props.phone,
        props.draw_with_finger,
        true,
        cx,
        CboardApp::set_draw_with_finger,
    )
    .child(setting_text(
        p,
        "Draw with a finger",
        "For people without a pen. Off, a finger moves the page.",
    ))
    .child(
        div().flex_none().child(
            Switch::new("settings-finger-draws-switch")
                .accessibility_label("Draw with a finger")
                .checked(props.draw_with_finger)
                .on_change(cx.listener(|this, on: &bool, _, cx| {
                    this.set_draw_with_finger(*on, cx);
                })),
        ),
    )
    .into_any_element()
}

fn render_appearance_card(
    p: Palette,
    props: &SettingsViewProps<'_>,
    cx: &mut Context<CboardApp>,
) -> AnyElement {
    let phone = props.phone;
    let body = setting_line(phone)
        .child(
            div()
                .flex()
                .flex_col()
                .gap(px(2.0))
                .child(
                    div()
                        .text_size(px(13.5))
                        .font_weight(gpui_kit::FontWeight::MEDIUM)
                        .text_color(p.text)
                        .child("Theme"),
                )
                .child(
                    div()
                        .text_size(px(12.0))
                        .text_color(p.text_3)
                        .child(format!(
                            "Active palette: {} (persisted locally)",
                            props.resolved_theme.label()
                        )),
                ),
        )
        .child(div().flex().items_center().gap(px(6.0)).children(
            ThemePreference::ALL.into_iter().map(|(pref, label)| {
                let active = props.theme_pref == pref;
                let id = match pref {
                    ThemePreference::System => "theme-opt-system",
                    ThemePreference::Light => "theme-opt-light",
                    ThemePreference::Dark => "theme-opt-dark",
                };
                div()
                    .id(id)
                    .test_support()
                    .px(px(12.0))
                    .py(px(6.0))
                    .rounded(px(6.0))
                    .cursor_pointer()
                    .text_size(px(12.5))
                    .when(phone, |this| {
                        this.flex_1()
                            .min_h(px(44.0))
                            .flex()
                            .items_center()
                            .justify_center()
                    })
                    .font_weight(if active {
                        gpui_kit::FontWeight::MEDIUM
                    } else {
                        gpui_kit::FontWeight::NORMAL
                    })
                    .bg(if active { p.accent_soft } else { p.surface_2 })
                    .border_1()
                    .border_color(if active { p.accent } else { p.border })
                    .text_color(if active { p.accent_text } else { p.text_2 })
                    .hover(|st| {
                        if active {
                            st
                        } else {
                            st.bg(p.surface_3).border_color(p.border_strong)
                        }
                    })
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.set_theme_preference(pref, Some(window), cx);
                    }))
                    .child(label)
            }),
        ));

    section_card(
        p,
        "settings-sec-appearance",
        props.active_section == SettingsSection::Appearance,
        card_title(p, IconName::Sun.into(), "Appearance"),
        body,
    )
}

fn render_lan_card(p: Palette, props: &SettingsViewProps<'_>) -> AnyElement {
    let title = div()
        .flex()
        .items_center()
        .justify_between()
        .child(card_title(p, AssetIcon::Wifi, "Mobile / LAN access"))
        .child(badge(p, "Planned", p.warn, false));

    let body = div()
        .flex()
        .flex_col()
        .gap(px(10.0))
        .child(
            div()
                .text_size(px(12.5))
                .text_color(p.text_2)
                .child("Pair a tablet or phone with a single-use token once the server runs with --host on your network. Pairing, QR code, and device revocation are planned for a later milestone."),
        )
        .child(
            div()
                .flex()
                .items_center()
                .gap(px(10.0))
                .child(
                    div()
                        .px(px(10.0))
                        .py(px(6.0))
                        .rounded(px(6.0))
                        .bg(p.surface_2)
                        .border_1()
                        .border_color(p.border)
                        .text_size(px(12.5))
                        .text_color(p.text_3)
                        .child("•••-•••"),
                )
                .child(
                    Button::new("lan-new-token-disabled")
                        .secondary()
                        .small()
                        .label("New token")
                        .disabled(true),
                )
                .child(
                    Button::new("lan-devices-disabled")
                        .secondary()
                        .small()
                        .label("Paired devices (0)")
                        .disabled(true),
                ),
        );

    section_card(
        p,
        "settings-sec-lan",
        props.active_section == SettingsSection::MobileLan,
        title,
        body,
    )
}

fn render_relay_card(
    p: Palette,
    props: &SettingsViewProps<'_>,
    cx: &mut Context<CboardApp>,
) -> AnyElement {
    let open = props.active_project_id.is_some();
    let title = card_title(p, AssetIcon::Cloud, "Remote / Relay server");

    let phone = props.phone;
    let body = setting_line(phone)
        .w_full()
        .child(
            div()
                .when(!phone, |this| this.flex_1())
                .min_w_0()
                .flex()
                .flex_col()
                .gap(px(4.0))
                .text_size(px(12.5))
                .child(
                    div()
                        .text_color(p.text)
                        .child(relay_status(open, props.project_synced)),
                )
                .child(div().text_color(p.text_2).child(
                    "Share a project through a relay to sync with other people. cboard keeps working locally without it.",
                )),
        )
        .child(
            div().flex_none().child(
                phone_dialogs::button(Button::new("settings-relay-share"), phone)
                    .secondary()
                    .label("Share…")
                    .disabled(!open)
                    .on_click(cx.listener(|this, _, _, cx| this.open_share(cx))),
            ),
        );

    section_card(
        p,
        "settings-sec-relay",
        props.active_section == SettingsSection::RemoteRelay,
        title,
        body,
    )
}

/// What the relay card says about the open project.
///
/// INV: `synced` is `None` while the project's state is unknown; nothing is claimed then.
fn relay_status(open: bool, synced: Option<bool>) -> &'static str {
    match (open, synced) {
        (false, _) => "Open a project to share it through a relay.",
        (true, None) => "Checking…",
        (true, Some(false)) => "Not shared through a relay.",
        (true, Some(true)) => "This project is shared through a relay.",
    }
}

/// (keys, what they do), as bound in `register_keybindings` and the views' key handlers.
const SHORTCUTS: &[(&str, &str)] = &[
    ("Ctrl+K", "Open command palette"),
    ("Ctrl+\\", "Toggle left & right sidebars"),
    (
        "Ctrl+1 / 2 / 3 / 4",
        "Canvas, Notebooks, Documents, Graph tab",
    ),
    ("Ctrl+Alt+N", "New notebook"),
    ("Esc", "Close modal, palette, or clear selection"),
    ("Ctrl+Q", "Quit cboard"),
    (
        "V / H / F / R / O / T",
        "Canvas: Select, Hand, Frame, Rect, Ellipse, Text",
    ),
    ("I", "Canvas: eyedropper (one layer selected)"),
    ("Space + Drag", "Pan Canvas or Notebooks temporarily"),
    ("Ctrl+A", "Canvas: select all layers"),
    ("Ctrl+C / Ctrl+V", "Canvas: copy / paste layers"),
    ("Ctrl+D", "Canvas: duplicate selection"),
    ("Ctrl+G / Ctrl+Shift+G", "Canvas: group / ungroup layers"),
    ("Ctrl+Shift+H / Ctrl+Shift+L", "Canvas: hide / lock layers"),
    ("Arrow / Shift+Arrow", "Nudge selection 1px / 10px"),
    ("Delete / Backspace", "Delete selected layers"),
    ("Alt (hold while drag)", "Bypass snapping & smart guides"),
    ("Ctrl+Z / Ctrl+Shift+Z / Ctrl+Y", "Undo / Redo local edits"),
    ("Ctrl++ / Ctrl+-", "Zoom in / out on Canvas or Notebooks"),
    ("Ctrl+0", "Reset Canvas or Notebooks zoom to 100%"),
    ("Shift+1", "Zoom to fit on Canvas or Graph"),
    ("/", "Graph: search"),
    (
        "P / H / E / L / T",
        "Notebooks: Pen, Highlighter, Eraser, Select, Text",
    ),
    ("Ctrl+B / I / U", "Documents: bold, italic, underline"),
    ("Ctrl+Shift+X / Ctrl+E", "Documents: strikethrough, code"),
    ("Ctrl+K (in a block)", "Documents: link"),
    ("Ctrl+\\ (in a block)", "Documents: clear formatting"),
    (
        "Ctrl+Shift+L / E / R / J",
        "Documents: align left, center, right, justify",
    ),
    ("Ctrl+F / Ctrl+H", "Documents: find / replace"),
    ("Ctrl+Shift+C", "Documents: word count and stats"),
];

fn render_shortcuts_card(p: Palette, props: &SettingsViewProps<'_>) -> AnyElement {
    let body = div()
        .flex()
        .flex_col()
        .gap(px(6.0))
        .children(SHORTCUTS.iter().map(|&(keys, desc)| {
            div()
                .flex()
                .items_center()
                .justify_between()
                .py(px(4.0))
                .border_b_1()
                .border_color(p.border)
                .gap(px(10.0))
                .child(
                    div()
                        .min_w(px(0.0))
                        .text_size(px(12.5))
                        .text_color(p.text_2)
                        .child(desc),
                )
                .child(
                    div()
                        .flex_none()
                        .px(px(8.0))
                        .py(px(2.0))
                        .rounded(px(5.0))
                        .bg(p.surface_2)
                        .border_1()
                        .border_color(p.border)
                        .text_size(px(11.5))
                        .font_weight(gpui_kit::FontWeight::MEDIUM)
                        .text_color(p.text)
                        .child(keys),
                )
        }));

    section_card(
        p,
        "settings-sec-keys",
        props.active_section == SettingsSection::Shortcuts,
        card_title(p, AssetIcon::Keyboard, "Keyboard shortcuts"),
        body,
    )
}

fn render_server_mcp_card(
    p: Palette,
    props: &SettingsViewProps<'_>,
    cx: &mut Context<CboardApp>,
) -> AnyElement {
    let mcp_url = crate::lifecycle::mcp_url(props.server_url);
    let (health_label, health_color) = match props.server_healthy {
        Some(true) => ("Healthy", live_on(p.live, p.surface_2)),
        Some(false) => ("Offline", p.danger),
        None => ("Checking…", p.warn),
    };
    let mode_tag = if props.embedded_server {
        "Embedded"
    } else {
        "External"
    };

    let body = div()
        .flex()
        .flex_col()
        .gap(px(10.0))
        .child(
            div()
                .flex()
                .items_center()
                .justify_between()
                .gap(px(10.0))
                .child(
                    div()
                        .w(px(74.0))
                        .text_size(px(12.5))
                        .text_color(p.text_3)
                        .child("Server"),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .px(px(10.0))
                        .py(px(6.0))
                        .rounded(px(6.0))
                        .bg(p.surface_2)
                        .border_1()
                        .border_color(p.border)
                        .text_size(px(12.5))
                        .text_color(p.text)
                        .truncate()
                        .child(props.server_url.to_owned()),
                )
                .child(badge(p, mode_tag, p.text_2, false))
                .child(badge(p, health_label, health_color, false)),
        )
        .child(
            div()
                .flex()
                .items_center()
                .justify_between()
                .gap(px(10.0))
                .child(
                    div()
                        .w(px(74.0))
                        .text_size(px(12.5))
                        .text_color(p.text_3)
                        .child("MCP URL"),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .px(px(10.0))
                        .py(px(6.0))
                        .rounded(px(6.0))
                        .bg(p.surface_2)
                        .border_1()
                        .border_color(p.border)
                        .text_size(px(12.5))
                        .text_color(p.text)
                        .truncate()
                        .child(mcp_url.clone()),
                )
                .child(
                    Button::new("copy-mcp-btn")
                        .secondary()
                        .small()
                        .icon(Icon::new(if props.mcp_copied {
                            AssetIcon::Check
                        } else {
                            AssetIcon::Copy
                        }))
                        .label(if props.mcp_copied { "Copied" } else { "Copy" })
                        .on_click(cx.listener(move |this, _, _, cx| {
                            cx.write_to_clipboard(ClipboardItem::new_string(mcp_url.clone()));
                            this.mark_mcp_copied(cx);
                        })),
                ),
        );

    section_card(
        p,
        "settings-sec-server",
        props.active_section == SettingsSection::ServerMcp,
        card_title(p, AssetIcon::Server, "Server & MCP"),
        body,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_desktop_has_every_part_of_settings() {
        let parts = parts_for(device(), true);
        assert!(parts.tray && parts.updates && parts.cli_tool && parts.folders);
        assert!(parts.reveal_in_folder);
        for (section, _) in SettingsSection::ALL {
            assert!(parts.has_section(section));
        }
        // The tray keeps the embedded server running; without one there is nothing to keep.
        assert!(!parts_for(device(), false).tray);
    }

    #[test]
    fn a_device_without_them_shows_no_such_rows_and_no_repository_binding() {
        let none = Device {
            tray: false,
            title_bar: false,
            updates: false,
            cli_tool: false,
            reveal_in_folder: false,
            folders: false,
        };
        let parts = parts_for(none, true);
        assert!(!parts.tray && !parts.updates && !parts.cli_tool && !parts.folders);
        assert!(!parts.reveal_in_folder);
        for (section, _) in SettingsSection::ALL {
            assert_eq!(
                parts.has_section(section),
                section != SettingsSection::Workspace
            );
        }
    }

    #[test]
    fn relay_status_names_every_state() {
        let line = relay_status;
        assert_eq!(
            line(false, None),
            "Open a project to share it through a relay."
        );
        assert_eq!(line(true, None), "Checking…");
        assert_eq!(line(true, Some(false)), "Not shared through a relay.");
        assert_eq!(
            line(true, Some(true)),
            "This project is shared through a relay."
        );
    }
}
