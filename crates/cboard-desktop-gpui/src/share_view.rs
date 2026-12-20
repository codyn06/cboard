//! The Share dialog (design Frame 7): who can open the project, and the local link.
//!
//! Only what the server already offers is wired: the visibility toggle (`POST /visibility`) and
//! the member list (`GET /members`). Invites, roles and the LAN relay are not built yet and are
//! drawn as such.

use crate::{
    api::{Member, SyncInfo},
    shell_view::CboardApp,
    theme::Palette,
};
use gpui_kit::{
    component::{
        button::{Button, ButtonVariants as _},
        Disableable as _, Sizable as _,
    },
    div,
    prelude::FluentBuilder as _,
    px, rgba, AnyElement, Context, InteractiveElement as _, IntoElement, MouseButton,
    ParentElement as _, Styled as _, TestSupportExt as _,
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
    pub copied: bool,
    /// The relay the project is shared through; `None` while it loads.
    pub sync: Option<SyncInfo>,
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
            "Shared through {}",
            relay_url.as_deref().unwrap_or("a relay")
        ),
        Some(_) => "Not shared through a relay.".to_owned(),
    }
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
    cx: &mut Context<CboardApp>,
) -> AnyElement {
    let (headline, detail) = visibility_copy(st.public);
    let next = if st.public { "private" } else { "public" };
    let link_owned = link.to_owned();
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
                .w(px(480.0))
                .max_w_full()
                .p(px(22.0))
                .rounded(px(12.0))
                .bg(p.surface)
                .border_1()
                .border_color(p.border_strong)
                .shadow_lg()
                .flex()
                .flex_col()
                .gap(px(14.0))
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
                                        .label(if st.copied { "Copied" } else { "Copy" })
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
                        .flex()
                        .flex_col()
                        .gap(px(6.0))
                        .child(
                            div()
                                .text_size(px(12.0))
                                .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                                .text_color(p.text_2)
                                .child("Relay"),
                        )
                        .child(
                            div()
                                .id("share-relay")
                                .test_support()
                                .flex()
                                .items_center()
                                .justify_between()
                                .gap(px(8.0))
                                .text_size(px(12.5))
                                .text_color(p.text_2)
                                .child(
                                    div()
                                        .min_w_0()
                                        .truncate()
                                        .child(relay_line(st.sync.as_ref())),
                                )
                                .when_some(
                                    st.sync.as_ref().and_then(|s| s.invite_uri.clone()),
                                    |this, invite| {
                                        this.child(
                                            Button::new("share-copy-invite")
                                                .secondary()
                                                .small()
                                                .label("Copy invite")
                                                .on_click(cx.listener(move |this, _, _, cx| {
                                                    this.copy_share_link(invite.clone(), cx);
                                                })),
                                        )
                                    },
                                ),
                        ),
                )
                .child(
                    div()
                        .id("share-planned")
                        .test_support()
                        .text_size(px(11.5))
                        .text_color(p.text_3)
                        .child("Invites and roles are not available yet."),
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
        };
        assert_eq!(relay_line(Some(&on)), "Shared through wss://r.example");
        assert_eq!(role_label(""), "");
    }
}
