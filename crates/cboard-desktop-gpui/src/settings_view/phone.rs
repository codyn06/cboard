//! Settings on a phone: a list of rows, each of which opens its own page. The workspace, the
//! keyboard shortcuts, Server & MCP and LAN pairing are left out, as a phone has no use for them.

use super::*;
use gpui_kit::{accesskit::Role, FontWeight, SharedString};

const ROW: f32 = 56.0;

/// The pages a phone has.
pub fn has_page(section: SettingsSection) -> bool {
    matches!(
        section,
        SettingsSection::General | SettingsSection::Appearance | SettingsSection::RemoteRelay
    )
}

pub(super) fn render(
    props: &SettingsViewProps<'_>,
    parts: &Parts,
    cx: &mut Context<CboardApp>,
) -> AnyElement {
    let p = props.palette;
    let section = props.active_section;
    let page = (props.page_open && has_page(section)).then(|| match section {
        SettingsSection::Appearance => render_appearance_card(p, props, cx),
        SettingsSection::RemoteRelay => render_relay_card(p, props, cx),
        _ => render_general_card(p, props, parts, cx),
    });
    // Each page scrolls on its own, from its top.
    let id: SharedString = match page {
        Some(_) => format!("settings-page-{}", section.scroll_index()).into(),
        None => "settings-list".into(),
    };
    div()
        .id(id)
        .test_support()
        .size_full()
        .bg(p.bg_app)
        .overflow_y_scroll()
        .flex()
        .flex_col()
        .map(|this| match page {
            Some(card) => this.child(div().flex_none().w_full().p(px(12.0)).child(card)),
            None => this.children(list(p, props, cx)),
        })
        .into_any_element()
}

fn list(p: Palette, props: &SettingsViewProps<'_>, cx: &mut Context<CboardApp>) -> Vec<AnyElement> {
    let heading = |text: &'static str| {
        div()
            .flex_none()
            .px(px(16.0))
            .pt(px(16.0))
            .pb(px(4.0))
            .text_size(px(12.0))
            .font_weight(FontWeight::SEMIBOLD)
            .text_color(p.text_3)
            .child(text)
            .into_any_element()
    };
    let page = |name: &'static str,
                note: &'static str,
                section: SettingsSection,
                cx: &mut Context<CboardApp>| {
        row(p, name, name, note)
            .on_click(cx.listener(move |this, _, _, cx| this.set_settings_section(section, cx)))
            .into_any_element()
    };
    let relay = match (props.active_project_id, props.project_synced) {
        (None, _) => "No project is open",
        (_, None) => "Checking…",
        (_, Some(false)) => "Not shared",
        (_, Some(true)) => "Shared through a relay",
    };
    vec![
        heading("This device"),
        page(
            "General",
            "Name and database copies",
            SettingsSection::General,
            cx,
        ),
        page(
            "Appearance",
            "Light, dark or system",
            SettingsSection::Appearance,
            cx,
        ),
        heading("Other computers"),
        page("Remote / Relay", relay, SettingsSection::RemoteRelay, cx),
        row(p, "Join", "Join a project", "Open an invite link")
            .on_click(cx.listener(|this, _, window, cx| {
                this.open_join_project_modal(Some(window), cx);
            }))
            .into_any_element(),
    ]
}

fn row(
    p: Palette,
    id: &'static str,
    name: &'static str,
    note: &'static str,
) -> impl gpui_kit::StatefulInteractiveElement + IntoElement {
    div()
        .id(format!("settings-row-{id}"))
        .test_support()
        .role(Role::Button)
        .aria_label(name)
        .flex_none()
        .w_full()
        .min_h(px(ROW))
        .px(px(16.0))
        .py(px(8.0))
        .flex()
        .items_center()
        .gap(px(12.0))
        .cursor_pointer()
        .border_b_1()
        .border_color(p.border)
        .child(
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .flex_col()
                .child(div().text_size(px(16.0)).text_color(p.text).child(name))
                .child(div().text_size(px(12.0)).text_color(p.text_3).child(note)),
        )
        .child(Icon::new(IconName::ChevronRight).text_color(p.text_3))
}
