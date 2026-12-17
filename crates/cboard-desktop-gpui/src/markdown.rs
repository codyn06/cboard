use gpui_kit::{component::text::TextView, AnyElement, App, ImageSource, IntoElement};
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
