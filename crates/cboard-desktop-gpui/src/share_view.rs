//! The Share dialog (design Frame 7): who can open the project, local link, and relay sync.

use crate::{
    api::{Member, SyncInfo},
    model::format_activity_label,
    shell_view::CboardApp,
    theme::Palette,
};
use gpui_kit::{
    component::{
        button::{Button, ButtonVariants as _},
        input::{Input, InputState},
        Disableable as _, Sizable as _,
    },
    div,
    prelude::FluentBuilder as _,
    px, rgba, AnyElement, AppContext as _, Context, Entity, InteractiveElement as _, IntoElement,
    MouseButton, ParentElement as _, StatefulInteractiveElement as _, Styled as _,
    TestSupportExt as _, Window,
};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ShareState {
    pub project_id: String,
    pub title: String,
    pub public: bool,
    /// `None` while the member list loads.
    pub members: Option<Vec<Member>>,
    pub can_change: bool,
    pub busy: bool,
    pub error: Option<String>,
    pub local_copied: bool,
    pub invite_copied: bool,
    pub relay_busy: bool,
    pub relay_error: Option<String>,
    pub relay_warning: Option<String>,
    /// The relay the project is shared through; `None` while it loads.
    pub sync: Option<SyncInfo>,
}

pub fn new_share_relay_url_input(
    window: &mut Window,
    cx: &mut Context<CboardApp>,
) -> Entity<InputState> {
    cx.new(|cx| InputState::new(window, cx).placeholder("https://relay.example.com"))
}

pub fn new_share_relay_admin_input(
    window: &mut Window,
    cx: &mut Context<CboardApp>,
) -> Entity<InputState> {
    cx.new(|cx| {
        InputState::new(window, cx)
            .placeholder("Admin key (optional)")
            .masked(true)
    })
}

/// What the visibility switch says and does for the owner.
pub fn visibility_copy(public: bool) -> (&'static str, &'static str) {
    if public {
        (
            "Anyone with the link can read",
            "Visitors can look but not edit. Switch back to keep it to the people below.",
        )
    } else {
        (
            "Only people with access",
            "Nobody else can open this project until you make it public or add them.",
        )
    }
}

/// What the relay row says about the project's sync state.
pub fn relay_line(sync: Option<&SyncInfo>) -> String {
    match sync {
        None => "Checking…".to_owned(),
        Some(SyncInfo {
            synced: true,
            relay_url,
            ..
        }) => format!(
            "Relay active · {}",
            relay_url.as_deref().unwrap_or("a relay")
        ),
        Some(_) => "Not shared through a relay.".to_owned(),
    }
}

pub fn short_room_id(room_id: Option<&str>) -> Option<String> {
    let trimmed = room_id?.trim();
    if trimmed.is_empty() {
        return None;
    }
    Some(trimmed.chars().take(8).collect())
}

pub fn format_sync_updated_at(raw: Option<&str>) -> Option<String> {
    format_activity_label(raw)
}

pub fn validate_relay_url(raw: &str) -> Result<String, String> {
    let trimmed = raw.trim().trim_end_matches('/');
    if trimmed.is_empty() {
        return Err("Enter a relay URL (http:// or https://).".to_owned());
    }
    if trimmed.chars().any(char::is_whitespace) {
        return Err("Relay URL must not contain whitespace.".to_owned());
    }
    let parsed = reqwest::Url::parse(trimmed)
        .map_err(|_| "Relay URL must be a valid http:// or https:// URL.".to_owned())?;
    if !matches!(parsed.scheme(), "http" | "https") {
        return Err("Relay URL must start with http:// or https://.".to_owned());
    }
    if parsed.host_str().is_none_or(str::is_empty) {
        return Err("Relay URL must include a hostname.".to_owned());
    }
    if parsed.query().is_some() || parsed.fragment().is_some() {
        return Err("Relay URL must not include a query string or fragment.".to_owned());
    }
    Ok(trimmed.to_owned())
}

fn role_label(role: &str) -> String {
    let mut c = role.chars();
    match c.next() {
        Some(first) => first.to_uppercase().chain(c).collect(),
        None => String::new(),
    }
}

pub fn render_share(
    p: Palette,
    st: &ShareState,
    link: &str,
    relay_url_input: &Entity<InputState>,
    relay_admin_input: &Entity<InputState>,
    cx: &mut Context<CboardApp>,
) -> AnyElement {
    let (headline, detail) = visibility_copy(st.public);
    let next = if st.public { "private" } else { "public" };
    let link_owned = link.to_owned();
    let sync_active = st.sync.as_ref().is_some_and(|s| s.synced);
    let room_short = st
        .sync
        .as_ref()
        .and_then(|s| short_room_id(s.room_id.as_deref()));
    let sync_updated = st
        .sync
        .as_ref()
        .and_then(|s| format_sync_updated_at(s.updated_at.as_deref()));
    div()
        .id("share-backdrop")
        .test_support()
        .absolute()
        .inset_0()
        .bg(rgba(0x0000_0088))
        .flex()
        .items_center()
        .justify_center()
        .p(px(24.0))
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(|this, _, _, cx| this.close_share(cx)),
        )
        .child(
            div()
                .id("share-dialog")
                .test_support()
                .w(px(500.0))
                .max_w_full()
                .max_h(px(760.0))
                .overflow_y_scroll()
                .p(px(20.0))
                .rounded(px(12.0))
                .bg(p.surface)
                .border_1()
                .border_color(p.border_strong)
                .shadow_lg()
                .flex()
                .flex_col()
                .gap(px(12.0))
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .child(
                    div()
                        .text_size(px(17.0))
                        .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                        .text_color(p.text)
                        .child(format!("Share \"{}\"", st.title)),
                )
                .child(
                    div()
                        .p(px(12.0))
                        .rounded(px(8.0))
                        .bg(p.surface_2)
                        .border_1()
                        .border_color(p.border)
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap(px(12.0))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .flex()
                                .flex_col()
                                .gap(px(2.0))
                                .child(
                                    div()
                                        .id("share-visibility-label")
                                        .test_support()
                                        .text_size(px(13.0))
                                        .font_weight(gpui_kit::FontWeight::MEDIUM)
                                        .text_color(p.text)
                                        .child(headline),
                                )
                                .child(div().text_size(px(11.5)).text_color(p.text_3).child(
                                    if st.can_change {
                                        detail
                                    } else {
                                        "Only the owner can change this."
                                    },
                                )),
                        )
                        .child(
                            Button::new("share-visibility-toggle")
                                .secondary()
                                .small()
                                .label(if st.public {
                                    "Make private"
                                } else {
                                    "Make public"
                                })
                                .disabled(!st.can_change || st.busy)
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.set_share_visibility(next, cx);
                                })),
                        ),
                )
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(6.0))
                        .child(
                            div()
                                .text_size(px(12.0))
                                .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                                .text_color(p.text_2)
                                .child("People with access"),
                        )
                        .child(match &st.members {
                            None => div()
                                .id("share-members-loading")
                                .test_support()
                                .text_size(px(12.5))
                                .text_color(p.text_3)
                                .child("Loading…")
                                .into_any_element(),
                            Some(list) if list.is_empty() => div()
                                .text_size(px(12.5))
                                .text_color(p.text_3)
                                .child("Only you.")
                                .into_any_element(),
                            Some(list) => div()
                                .id("share-members")
                                .test_support()
                                .flex()
                                .flex_col()
                                .gap(px(4.0))
                                .children(list.iter().map(|m| {
                                    div()
                                        .id(format!("share-member-{}", m.user_id))
                                        .test_support()
                                        .flex()
                                        .items_center()
                                        .justify_between()
                                        .text_size(px(12.5))
                                        .child(
                                            div()
                                                .text_color(p.text)
                                                .truncate()
                                                .child(m.label().to_owned()),
                                        )
                                        .child(
                                            div().text_color(p.text_3).child(role_label(&m.role)),
                                        )
                                }))
                                .into_any_element(),
                        }),
                )
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(6.0))
                        .child(
                            div()
                                .text_size(px(12.0))
                                .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                                .text_color(p.text_2)
                                .child("Local link"),
                        )
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap(px(8.0))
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
                                        .text_color(p.text_2)
                                        .truncate()
                                        .child(link.to_owned()),
                                )
                                .child(
                                    Button::new("share-copy-link")
                                        .secondary()
                                        .small()
                                        .label(if st.local_copied { "Copied" } else { "Copy" })
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            this.copy_share_link(link_owned.clone(), cx);
                                        })),
                                ),
                        )
                        .child(
                            div()
                                .text_size(px(11.5))
                                .text_color(p.text_3)
                                .child("Works for people on this machine or reaching this server."),
                        ),
                )
                .child(
                    div()
                        .p(px(12.0))
                        .rounded(px(8.0))
                        .bg(p.surface_2)
                        .border_1()
                        .border_color(p.border)
                        .flex()
                        .flex_col()
                        .gap(px(8.0))
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .justify_between()
                                .gap(px(8.0))
                                .child(
                                    div()
                                        .text_size(px(12.0))
                                        .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                                        .text_color(p.text_2)
                                        .child("Relay sync"),
                                )
                                .when(sync_active, |this| {
                                    this.child(
                                        div()
                                            .px(px(7.0))
                                            .py(px(2.0))
                                            .rounded(px(999.0))
                                            .bg(p.accent_soft)
                                            .border_1()
                                            .border_color(p.accent)
                                            .text_size(px(11.0))
                                            .font_weight(gpui_kit::FontWeight::MEDIUM)
                                            .text_color(p.accent_text)
                                            .child("Collaborative read-write"),
                                    )
                                }),
                        )
                        .child(
                            div()
                                .id("share-relay")
                                .test_support()
                                .text_size(px(12.5))
                                .text_color(p.text)
                                .child(relay_line(st.sync.as_ref())),
                        )
                        .when(
                            sync_active && (room_short.is_some() || sync_updated.is_some()),
                            |this| {
                                let mut meta = Vec::new();
                                if let Some(room) = room_short {
                                    meta.push(format!("Room {room}"));
                                }
                                if let Some(ts) = sync_updated {
                                    meta.push(format!("Updated {ts}"));
                                }
                                this.child(
                                    div()
                                        .text_size(px(11.5))
                                        .text_color(p.text_3)
                                        .child(meta.join(" · ")),
                                )
                            },
                        )
                        .when_some(
                            st.sync.as_ref().and_then(|s| s.invite_uri.clone()),
                            |this, invite| {
                                let invite_btn = invite.clone();
                                this.child(
                                    div()
                                        .flex()
                                        .items_center()
                                        .gap(px(8.0))
                                        .child(
                                            div()
                                                .flex_1()
                                                .min_w_0()
                                                .px(px(10.0))
                                                .py(px(6.0))
                                                .rounded(px(6.0))
                                                .bg(p.surface)
                                                .border_1()
                                                .border_color(p.border)
                                                .text_size(px(12.0))
                                                .text_color(p.text_2)
                                                .truncate()
                                                .child(invite),
                                        )
                                        .child(
                                            Button::new("share-copy-invite")
                                                .secondary()
                                                .small()
                                                .label(if st.invite_copied {
                                                    "Copied"
                                                } else {
                                                    "Copy invite"
                                                })
                                                .on_click(cx.listener(move |this, _, _, cx| {
                                                    this.copy_share_invite(invite_btn.clone(), cx);
                                                })),
                                        ),
                                )
                            },
                        )
                        .child(
                            div()
                                .flex()
                                .flex_col()
                                .gap(px(6.0))
                                .child(
                                    Input::new(relay_url_input)
                                        .id("share-relay-url")
                                        .aria_label("Relay URL"),
                                )
                                .child(
                                    Input::new(relay_admin_input)
                                        .id("share-relay-admin-key")
                                        .aria_label("Relay admin key (optional)"),
                                ),
                        )
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .flex_wrap()
                                .gap(px(8.0))
                                .when(!sync_active, |row| {
                                    row.child(
                                        Button::new("share-relay-create")
                                            .primary()
                                            .small()
                                            .label(if st.relay_busy {
                                                "Creating…"
                                            } else {
                                                "Create share link"
                                            })
                                            .disabled(
                                                !st.can_change
                                                    || st.relay_busy
                                                    || st.sync.is_none(),
                                            )
                                            .on_click(cx.listener(|this, _, _, cx| {
                                                this.create_share_relay(cx);
                                            })),
                                    )
                                })
                                .when(sync_active, |row| {
                                    row.child(
                                        Button::new("share-relay-regenerate")
                                            .secondary()
                                            .small()
                                            .label(if st.relay_busy {
                                                "Rotating…"
                                            } else {
                                                "Regenerate link"
                                            })
                                            .disabled(!st.can_change || st.relay_busy)
                                            .on_click(cx.listener(|this, _, _, cx| {
                                                this.regenerate_share_relay(cx);
                                            })),
                                    )
                                    .child(
                                        Button::new("share-relay-revoke")
                                            .danger()
                                            .small()
                                            .label(if st.relay_busy {
                                                "Revoking…"
                                            } else {
                                                "Revoke link"
                                            })
                                            .disabled(!st.can_change || st.relay_busy)
                                            .on_click(cx.listener(|this, _, _, cx| {
                                                this.revoke_share_relay(cx);
                                            })),
                                    )
                                }),
                        )
                        .when_some(st.relay_warning.as_deref(), |this, warn| {
                            this.child(
                                div()
                                    .id("share-relay-warning")
                                    .test_support()
                                    .px(px(10.0))
                                    .py(px(7.0))
                                    .rounded(px(6.0))
                                    .bg(p.surface)
                                    .border_1()
                                    .border_color(p.warn)
                                    .text_size(px(12.0))
                                    .text_color(p.warn)
                                    .child(warn.to_owned()),
                            )
                        })
                        .when_some(st.relay_error.as_deref(), |this, err| {
                            this.child(
                                div()
                                    .id("share-relay-error")
                                    .test_support()
                                    .px(px(10.0))
                                    .py(px(7.0))
                                    .rounded(px(6.0))
                                    .bg(p.surface)
                                    .border_1()
                                    .border_color(p.danger)
                                    .text_size(px(12.0))
                                    .text_color(p.danger)
                                    .child(err.to_owned()),
                            )
                        }),
                )
                .child(
                    div()
                        .id("share-planned")
                        .test_support()
                        .text_size(px(11.5))
                        .text_color(p.text_3)
                        .child("Email invites and per-member roles are planned for hosted sync."),
                )
                .when_some(st.error.as_deref(), |this, err| {
                    this.child(
                        div()
                            .id("share-error")
                            .test_support()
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
                    div().pt(px(4.0)).flex().justify_end().child(
                        Button::new("share-close")
                            .secondary()
                            .small()
                            .label("Done")
                            .on_click(cx.listener(|this, _, _, cx| this.close_share(cx))),
                    ),
                ),
        )
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn visibility_copy_names_each_state_and_roles_are_capitalised() {
        assert!(visibility_copy(true).0.contains("Anyone"));
        assert!(visibility_copy(false).0.contains("Only people"));
        assert_eq!(role_label("owner"), "Owner");
        assert_eq!(relay_line(None), "Checking…");
        assert_eq!(
            relay_line(Some(&SyncInfo::default())),
            "Not shared through a relay."
        );
        let on = SyncInfo {
            synced: true,
            relay_url: Some("wss://r.example".into()),
            invite_uri: None,
            room_id: Some("0123456789abcdef0123456789abcdef".into()),
            updated_at: Some("2026-04-15T09:30:45.123Z".into()),
            warning: None,
        };
        let line = relay_line(Some(&on));
        assert!(line.contains("Relay active"), "got {line:?}");
        assert!(line.contains("wss://r.example"), "got {line:?}");
        assert_eq!(role_label(""), "");
    }

    #[test]
    fn copy_flags_are_independent_and_relay_helpers_validate_and_format() {
        let mut st = ShareState {
            project_id: "p1".into(),
            title: "Spec".into(),
            public: false,
            members: None,
            can_change: true,
            busy: false,
            error: None,
            local_copied: false,
            invite_copied: false,
            relay_busy: false,
            relay_error: None,
            relay_warning: None,
            sync: None,
        };
        st.local_copied = true;
        assert!(st.local_copied && !st.invite_copied);
        st.local_copied = false;
        st.invite_copied = true;
        assert!(!st.local_copied && st.invite_copied);

        assert_eq!(short_room_id(None), None);
        assert_eq!(short_room_id(Some("   ")), None);
        assert_eq!(
            short_room_id(Some("  abcdef0123456789  ")).as_deref(),
            Some("abcdef01")
        );
        assert_eq!(short_room_id(Some("abc")).as_deref(), Some("abc"));

        assert_eq!(format_sync_updated_at(None), None);
        assert_eq!(format_sync_updated_at(Some("  ")), None);
        let ts = format_sync_updated_at(Some("2026-04-15T09:30:45.123Z"))
            .expect("valid sync updated_at");
        assert!(ts.contains("2026-04-15"), "got {ts:?}");
        assert!(!ts.contains(".123Z"), "got raw millis: {ts:?}");

        assert!(validate_relay_url("").is_err());
        assert!(validate_relay_url("   ").is_err());
        assert!(validate_relay_url("ftp://relay.example").is_err());
        assert!(validate_relay_url("http://").is_err());
        assert!(validate_relay_url("https://?foo").is_err());
        assert!(validate_relay_url("https://#bar").is_err());
        assert!(validate_relay_url("https://relay.example/?foo").is_err());
        assert!(validate_relay_url("https://relay.example#bar").is_err());
        assert!(validate_relay_url("https://relay.example with space").is_err());
        assert_eq!(
            validate_relay_url("  https://relay.example/  ").unwrap(),
            "https://relay.example"
        );
        assert_eq!(
            validate_relay_url("http://127.0.0.1:8080/").unwrap(),
            "http://127.0.0.1:8080"
        );
    }
}
