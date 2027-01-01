//! The graph on a phone: the node's details and the filters open in the shell's sheet, and the
//! graph beside them can still be used.

use super::*;
use gpui_kit::Pixels;

/// What the graph asks of the phone's sheet. A wider window ignores it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GraphSheetWanted {
    Node,
    NodeClosed,
    Filters,
    /// Something of the graph's own lies over the page now.
    Close,
}

impl EventEmitter<GraphSheetWanted> for GraphView {}

impl GraphView {
    pub fn set_phone(&mut self, phone: bool, cx: &mut Context<Self>) {
        if self.phone != phone {
            self.phone = phone;
            self.plot.update(cx, |plot, cx| {
                plot.phone = phone;
                cx.notify();
            });
            cx.notify();
        }
    }

    pub fn has_selection(&self) -> bool {
        self.selected.is_some()
    }

    /// Lets go of the node, as closing its sheet does.
    pub fn deselect(&mut self, cx: &mut Context<Self>) {
        if self.selected.is_none() {
            return;
        }
        self.plot.update(cx, |plot, cx| {
            plot.clear_selection();
            cx.notify();
        });
        self.inspect(None, cx);
    }

    /// The selected node's name.
    pub fn sheet_title(&self) -> String {
        let id = self.selected.as_deref().unwrap_or_default();
        let title = self
            .detail
            .as_ref()
            .filter(|d| d.id == id)
            .map(|d| d.title.as_str())
            .or_else(|| {
                let node = self.snapshot.nodes.iter().find(|n| n.id == id);
                node.map(GraphSkeletonNode::display_title)
            })
            .unwrap_or("")
            .trim();
        if title.is_empty() { "Node" } else { title }.to_owned()
    }

    pub fn node_sheet(&self, cx: &mut Context<Self>) -> AnyElement {
        self.inspector(self.plot.read(cx).mode, cx)
    }

    pub fn filters_sheet(&self, cx: &mut Context<Self>) -> AnyElement {
        let mode = self.plot.read(cx).mode;
        self.settings_sections(mode, palette(mode), cx)
            .into_any_element()
    }

    /// A font size that is still readable on a phone.
    pub(super) fn small(&self, size: f32) -> Pixels {
        px(if self.phone { size.max(12.0) } else { size })
    }

    #[cfg(any(test, feature = "test-seams"))]
    pub(crate) fn seed_for_test(
        &mut self,
        nodes: serde_json::Value,
        edges: serde_json::Value,
        cx: &mut Context<Self>,
    ) {
        // Nothing is read from a server from here on.
        self.connect_live = false;
        self.snapshot_job = None;
        self.error = None;
        self.loading = false;
        self.snapshot.nodes = serde_json::from_value(nodes).unwrap_or_default();
        self.snapshot.edges = serde_json::from_value(edges).unwrap_or_default();
        self.loaded = true;
        self.sync(cx);
        cx.notify();
    }

    #[cfg(any(test, feature = "test-seams"))]
    pub(crate) fn seed_detail_for_test(&mut self, node: serde_json::Value, cx: &mut Context<Self>) {
        self.detail_job = None;
        self.detail_error = None;
        self.detail = GraphNodeDetail::parse(&node);
        cx.notify();
    }

    #[cfg(any(test, feature = "test-seams"))]
    pub(crate) fn selection_for_test(&self) -> Option<String> {
        self.selected.clone()
    }

    /// Where a node shows in the window.
    #[cfg(any(test, feature = "test-seams"))]
    pub(crate) fn node_at_for_test(
        &self,
        id: &str,
        cx: &gpui_kit::App,
    ) -> Option<gpui_kit::Point<Pixels>> {
        self.plot.read(cx).node_at(id)
    }

    #[cfg(any(test, feature = "test-seams"))]
    pub(crate) fn camera_for_test(&self, cx: &gpui_kit::App) -> cboard_canvas::Camera {
        self.plot.read(cx).camera
    }
}
