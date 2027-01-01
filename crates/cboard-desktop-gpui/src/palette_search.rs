//! What the palette finds in the open project (#431): the request, its hits and their rows.

use crate::{
    api::ApiClient,
    shell_view::Destination,
    shell_view::{phone_dialogs::small_text, CboardApp},
    theme::Palette,
};
use gpui_kit::{
    div, px, AnyElement, Context, FontWeight, HighlightStyle, InteractiveElement as _,
    IntoElement as _, ParentElement as _, StatefulInteractiveElement as _, Styled as _, StyledText,
    TestSupportExt as _,
};
use serde::Deserialize;

/// Shorter text only filters the commands.
pub const MIN_CHARS: usize = 2;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum HitGroup {
    Notebooks,
    Documents,
    Canvas,
    Graph,
}

impl HitGroup {
    fn label(self) -> &'static str {
        match self {
            Self::Notebooks => "Notebooks",
            Self::Documents => "Documents",
            Self::Canvas => "Canvas",
            Self::Graph => "Graph",
        }
    }
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct Snippet {
    pub before: String,
    pub mark: String,
    pub after: String,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SearchHit {
    pub group: HitGroup,
    pub id: String,
    pub title: String,
    #[serde(rename = "type")]
    pub node_type: Option<String>,
    pub container: Option<String>,
    pub page: Option<String>,
    pub page_number: Option<u32>,
    pub block: Option<String>,
    pub layer: Option<String>,
    pub snippet: Snippet,
}

impl SearchHit {
    pub fn destination(&self) -> Destination {
        match self.group {
            HitGroup::Graph => Destination::Node(self.id.clone()),
            HitGroup::Canvas => Destination::Canvas {
                page: self.page.clone().unwrap_or_default(),
                layer: self.layer.clone(),
            },
            group => Destination::Notes {
                document: group == HitGroup::Documents,
                id: self.container.clone().unwrap_or_default(),
                page: self.page.clone(),
                block: self.block.clone(),
            },
        }
    }

    /// Where it is, in words.
    fn place(&self) -> String {
        match self.page_number {
            Some(n) if self.group == HitGroup::Notebooks => format!("{} · Page {n}", self.title),
            _ => self.title.clone(),
        }
    }
}

#[derive(Debug, Default)]
pub enum SearchStatus {
    /// Too little text, or no project.
    #[default]
    Off,
    Searching,
    Done(Vec<SearchHit>),
    Failed(String),
}

impl SearchStatus {
    pub fn hits(&self) -> &[SearchHit] {
        match self {
            Self::Done(hits) => hits,
            _ => &[],
        }
    }
}

pub async fn fetch(api: &ApiClient, project: &str, query: &str) -> Result<Vec<SearchHit>, String> {
    #[derive(Deserialize)]
    struct Reply {
        hits: Vec<SearchHit>,
    }
    let query = cboard_notes::notes::query_escape(query);
    let reply: Reply = api
        .send_get(&format!("/v1/projects/{project}/search?q={query}"))
        .await?;
    Ok(reply.hits)
}

/// The list child that holds result `index`, after `before` children: each group has a heading.
pub fn child_index(before: usize, hits: &[SearchHit], index: usize) -> usize {
    let headings = 1 + hits
        .windows(2)
        .take(index)
        .filter(|w| w[0].group != w[1].group)
        .count();
    before + index + headings
}

fn line(palette: Palette, id: &'static str, text: String) -> AnyElement {
    div()
        .id(id)
        .test_support()
        .px(px(10.0))
        .py(px(8.0))
        .flex_shrink_0()
        .text_size(px(12.0))
        .text_color(palette.text_3)
        .child(text)
        .into_any_element()
}

/// The rows below the commands; `selected` counts within the hits.
pub fn render(
    palette: Palette,
    status: &SearchStatus,
    selected: Option<usize>,
    phone: bool,
    cx: &mut Context<CboardApp>,
) -> Vec<AnyElement> {
    match status {
        SearchStatus::Off => Vec::new(),
        SearchStatus::Searching => vec![line(palette, "pal-searching", "Searching…".into())],
        SearchStatus::Failed(e) => vec![line(
            palette,
            "pal-search-error",
            format!("Search failed: {e}"),
        )],
        SearchStatus::Done(hits) if hits.is_empty() => {
            vec![line(palette, "pal-no-results", "No results".into())]
        }
        SearchStatus::Done(hits) => {
            let mut rows = Vec::new();
            for (i, hit) in hits.iter().enumerate() {
                if i == 0 || hits[i - 1].group != hit.group {
                    rows.push(
                        div()
                            .px(px(10.0))
                            .pt(px(8.0))
                            .flex_shrink_0()
                            .text_size(small_text(phone, 11.0))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(palette.text_3)
                            .child(hit.group.label())
                            .into_any_element(),
                    );
                }
                rows.push(row(palette, hit, selected == Some(i), phone, cx));
            }
            rows
        }
    }
}

fn row(
    palette: Palette,
    hit: &SearchHit,
    active: bool,
    phone: bool,
    cx: &mut Context<CboardApp>,
) -> AnyElement {
    let s = &hit.snippet;
    let text = format!("{}{}{}", s.before, s.mark, s.after);
    let mark = s.before.len()..s.before.len() + s.mark.len();
    let emphasis = HighlightStyle {
        font_weight: Some(FontWeight::BOLD),
        color: Some(palette.accent_text),
        ..HighlightStyle::default()
    };
    let destination = hit.destination();
    let group = hit.group.label().to_ascii_lowercase();
    div()
        .id(format!("pal-hit-{group}-{}", hit.id))
        .test_support()
        .px(px(10.0))
        .py(px(6.0))
        .flex_shrink_0()
        .rounded(px(6.0))
        .cursor_pointer()
        .bg(if active {
            palette.accent_soft
        } else {
            palette.surface
        })
        .hover(move |st| if active { st } else { st.bg(palette.surface_2) })
        .flex()
        .flex_col()
        .gap(px(2.0))
        .on_click(cx.listener(move |this, _, window, cx| {
            this.open_search_hit(destination.clone(), Some(window), cx);
        }))
        .child(
            div()
                .flex()
                .justify_between()
                .gap(px(10.0))
                .child(
                    div()
                        .min_w_0()
                        .truncate()
                        .text_size(px(13.0))
                        .text_color(palette.text)
                        .child(hit.place()),
                )
                .child(
                    div()
                        .flex_shrink_0()
                        .text_size(small_text(phone, 11.0))
                        .text_color(palette.text_3)
                        .child(hit.node_type.clone().unwrap_or_default()),
                ),
        )
        .child(div().text_size(px(12.0)).text_color(palette.text_2).child(
            StyledText::new(text).with_highlights((!mark.is_empty()).then_some((mark, emphasis))),
        ))
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hit(group: HitGroup) -> SearchHit {
        SearchHit {
            group,
            id: "n".into(),
            title: "T".into(),
            node_type: None,
            container: None,
            page: None,
            page_number: None,
            block: None,
            layer: None,
            snippet: Snippet::default(),
        }
    }

    #[test]
    fn a_graph_hit_opens_its_node_and_rows_count_the_headings() {
        let hits = [
            hit(HitGroup::Notebooks),
            hit(HitGroup::Notebooks),
            hit(HitGroup::Graph),
        ];
        assert_eq!(hits[2].destination(), Destination::Node("n".into()));
        let children: Vec<usize> = (0..3).map(|i| child_index(4, &hits, i)).collect();
        assert_eq!(children, [5, 6, 8]);
    }
}
