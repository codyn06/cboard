use gpui_kit::{
    component::text::TextView, AnyElement, App, ElementId, ImageSource, IntoElement, SharedString,
    Window,
};
use std::sync::Arc;

/// Use the active component theme for GFM tables, headings, lists, code and links.
pub fn markdown(source: &str, _cx: &App) -> AnyElement {
    TextView::markdown("cboard-markdown", source.to_owned())
        .selectable(true)
        .scrollable(false)
        // Repo and graph content must not load arbitrary local or remote images.
        .image_source(|_| ImageSource::Custom(Arc::new(|_, _| None)))
        .link(|link, _| {
            matches!(reqwest::Url::parse(&link.url), Ok(url) if matches!(url.scheme(), "http" | "https"))
                .then(|| link.clone())
        })
        .into_any_element()
}

/// Whether a link is drawn as a link: a web address, a heading anchor or a relative path. Other
/// schemes (file:, javascript:, …) stay plain text.
fn linkable(url: &str) -> bool {
    match reqwest::Url::parse(url) {
        Ok(u) => matches!(u.scheme(), "http" | "https"),
        // Not absolute: a path or #fragment, unless it starts like a scheme-less host or has a
        // scheme the parser rejected.
        Err(_) => {
            !url.starts_with("//")
                && url
                    .split_once(':')
                    .is_none_or(|(head, _)| head.contains(['/', '?', '#']))
        }
    }
}

/// [markdown] for a workspace doc: relative and `#heading` links are drawn as links too, and a
/// click on any link goes to `on_link` (the app opens web addresses and follows the others).
/// `id` tells sections of one file apart.
pub fn markdown_linked(
    id: impl Into<ElementId>,
    source: &str,
    on_link: impl Fn(&str, &mut Window, &mut App) + Send + Sync + 'static,
) -> AnyElement {
    TextView::markdown(id, source.to_owned())
        .selectable(true)
        .scrollable(false)
        .image_source(|_| ImageSource::Custom(Arc::new(|_, _| None)))
        .link(|link, _| linkable(&link.url).then(|| link.clone()))
        .on_link_click(move |url: &SharedString, _, window, cx| on_link(url, window, cx))
        .into_any_element()
}
