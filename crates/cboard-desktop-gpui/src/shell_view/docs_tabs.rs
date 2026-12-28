//! The three lists of the Documents tab, and the reader of the agent-written one.

use super::{CboardApp, Destination, ResizeSide};
use crate::{
    agent_docs_view::{AgentDocsView, OpenPlace},
    docs_view::StartDocsSidebarResize,
    model::Surface,
    theme::Palette,
};
use gpui_kit::{
    div, px, AnyElement, AppContext as _, Context, Entity, InteractiveElement as _, IntoElement,
    ParentElement as _, StatefulInteractiveElement as _, Styled as _, TestSupportExt as _,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum DocsTab {
    /// The repository's files.
    Workspace,
    /// The user's own typed documents.
    Mine,
    /// The pages agents write into the graph.
    Agents,
}

impl CboardApp {
    pub fn agent_docs_view(&self) -> Option<&Entity<AgentDocsView>> {
        self.agent_docs.as_ref()
    }

    /// Makes the reader on first use, and tells it whether it is on screen.
    pub(super) fn sync_agent_docs(&mut self, cx: &mut Context<Self>) {
        let shown = self.surface == Surface::Documents && self.docs_tab == DocsTab::Agents;
        if shown && self.agent_docs.is_none() {
            if let (Some(api), Some(project)) = (self.api.clone(), self.active_project_id.clone()) {
                let view = cx.new(|cx| AgentDocsView::new(api, project, cx));
                cx.subscribe(&view, |this, _, ev: &OpenPlace, cx| {
                    let place: Destination = ev.0.clone();
                    this.open_destination(place, cx);
                })
                .detach();
                cx.subscribe(&view, |this, _, ev: &StartDocsSidebarResize, cx| {
                    this.start_sidebar_resize(ResizeSide::Left, ev.0, cx);
                })
                .detach();
                self.agent_docs = Some(view);
            }
        }
        let sidebar = self.shown_sidebar();
        if let Some(view) = &self.agent_docs {
            view.update(cx, |v, cx| {
                v.set_sidebar(sidebar.left_open, sidebar.left_width, cx);
                v.set_shown(shown, cx);
            });
        }
    }

    pub(super) fn render_docs_tabs(&self, p: Palette, cx: &mut Context<Self>) -> AnyElement {
        div()
            .id("docs-tabs")
            .test_support()
            .h(px(36.0))
            .flex_none()
            .px(px(12.0))
            .flex()
            .items_center()
            .gap(px(6.0))
            .bg(p.surface)
            .border_b_1()
            .border_color(p.border)
            .children(
                [
                    (DocsTab::Workspace, "Workspace", "docs-tab-workspace"),
                    (DocsTab::Mine, "My documents", "docs-tab-mine"),
                    (DocsTab::Agents, "From agents", "docs-tab-agents"),
                ]
                .map(|(tab, label, id)| {
                    let active = self.docs_tab == tab;
                    div()
                        .id(id)
                        .test_support()
                        .px(px(10.0))
                        .py(px(4.0))
                        .rounded(px(6.0))
                        .cursor_pointer()
                        .text_size(px(12.5))
                        .font_weight(if active {
                            gpui_kit::FontWeight::MEDIUM
                        } else {
                            gpui_kit::FontWeight::NORMAL
                        })
                        .text_color(if active { p.accent_text } else { p.text_2 })
                        .bg(if active { p.accent_soft } else { p.surface })
                        .hover(|st| if active { st } else { st.bg(p.surface_2) })
                        .on_click(cx.listener(move |this, _, _, cx| {
                            if this.docs_tab != tab {
                                this.docs_tab = tab;
                                cx.notify();
                            }
                        }))
                        .child(label)
                }),
            )
            .into_any_element()
    }
}
