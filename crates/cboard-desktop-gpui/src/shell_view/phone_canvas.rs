//! The canvas and the graph on a phone: the bar of light edits, the message after a delete, and
//! what the sheets hold.

use super::*;
use crate::{
    color_picker::{parse_hex_color, CURATED_SWATCHES},
    graph_view::GraphSheetWanted,
    narrow::SizeClass,
    touch_input::TARGET,
};
use gpui_kit::{accesskit::Role, uniform_list, ClickEvent, SharedString, UniformListScrollHandle};

use super::phone::{PhoneSheet, Tabs};

const EDIT_BAR: f32 = 56.0;
const ROW: f32 = 52.0;

#[derive(Default)]
pub(super) struct PhoneCanvas {
    /// The sheet shows the pages, not the layers.
    pages: bool,
    /// The page a layer was just deleted on, while Undo is offered.
    deleted: Option<String>,
    messages: u64,
    scroll: UniformListScrollHandle,
}

impl PhoneCanvas {
    pub(super) fn forget_deleted(&mut self) {
        self.deleted = None;
    }
}

impl CboardApp {
    /// A phone's canvas and graph have sheets in the place of side panels.
    pub(super) fn sheets_for_panels(&self) -> bool {
        self.on_phone() && matches!(self.surface, Surface::Canvas | Surface::Graph)
    }

    /// Called as the window draws.
    pub(super) fn follow_phone(
        &mut self,
        phone: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.viewport.update(cx, |vp, cx| vp.set_phone(phone, cx));
        if !self.sheets_for_panels() {
            return;
        }
        // What the wider layout left open has no place here.
        self.close_narrow_panel(Some(window), cx);
        if self.surface == Surface::Canvas {
            self.close_color_picker(Some(window), cx);
        }
    }

    fn edits_offered(&self) -> bool {
        self.on_phone()
            && self.surface == Surface::Canvas
            && self.scene.is_some()
            && !self.selected_layers.is_empty()
    }

    pub(super) fn edit_bar_height(&self) -> f32 {
        if self.edits_offered() {
            EDIT_BAR
        } else {
            0.0
        }
    }

    /// The one selected layer.
    fn phone_layer(&self) -> Option<&crate::scene::Layer> {
        let [id] = self.selected_layers.as_slice() else {
            return None;
        };
        self.scene.as_ref()?.get(id)
    }

    /// `body`, on the canvas with the chip over it and the edit bar under it.
    pub(super) fn phone_body(
        &self,
        p: crate::theme::Palette,
        body: AnyElement,
        tabs: Option<Tabs>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        if self.surface != Surface::Canvas {
            return body;
        }
        let chip = (tabs != Some(Tabs::Left))
            .then(|| self.layers_chip(p, cx))
            .flatten()
            .map(|chip| div().absolute().bottom(px(14.0)).left(px(8.0)).child(chip));
        let undo = self
            .phone_canvas
            .deleted
            .as_ref()
            .filter(|page| Some(*page) == self.active_page_id.as_ref())
            .map(|_| self.undo_message(p, cx));
        div()
            .size_full()
            .flex()
            .flex_col()
            .child(
                div()
                    .relative()
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .flex()
                    .flex_col()
                    .child(body)
                    .children(chip)
                    .children(undo),
            )
            .when(self.edits_offered(), |this| {
                this.child(self.edit_bar(p, cx))
            })
            .into_any_element()
    }

    /// Opens the layers and pages.
    pub(super) fn layers_chip(
        &self,
        p: crate::theme::Palette,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        (self.surface == Surface::Canvas && self.scene.is_some()).then(|| {
            div()
                .id("phone-layers-chip")
                .test_support()
                .role(Role::Button)
                .aria_label("Layers")
                .flex_none()
                .h(px(TARGET))
                .px(px(12.0))
                .rounded(px(999.0))
                .bg(p.surface)
                .border_1()
                .border_color(p.border_strong)
                .shadow_md()
                .occlude()
                .flex()
                .items_center()
                .gap(px(6.0))
                .cursor_pointer()
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_click(cx.listener(|this, _, window, cx| {
                    this.phone_canvas.pages = false;
                    this.open_phone_sheet(PhoneSheet::Layers, window, cx);
                }))
                .child(Icon::new(AssetIcon::Layers).small().text_color(p.text_2))
                .child(div().text_size(px(13.0)).child("Layers"))
                .into_any_element()
        })
    }

    fn edit_bar(&self, p: crate::theme::Palette, cx: &mut Context<Self>) -> AnyElement {
        let editable = self.is_canvas_editable();
        let layer = self.phone_layer();
        let pickable = self
            .scene
            .as_ref()
            .is_some_and(|s| !s.pickable(&self.selected_layers).is_empty());
        let typing = self.viewport.read(cx).is_editing_text();
        let armed = self.viewport.read(cx).move_armed();
        let words = layer.is_some_and(|l| l.shape == crate::scene::Shape::Text);
        let colour = layer.is_some_and(|l| colour_of(l).is_some());
        let button =
            |id: &'static str, label: &'static str, icon: AssetIcon, enabled: bool, on: bool| {
                div()
                    .id(id)
                    .test_support()
                    .role(Role::Button)
                    .aria_label(label)
                    .flex_1()
                    .min_w_0()
                    .h_full()
                    .flex()
                    .flex_col()
                    .items_center()
                    .justify_center()
                    .gap(px(2.0))
                    .when(on, |this| this.bg(p.accent_soft))
                    .when(enabled, |this| this.cursor_pointer())
                    .when(!enabled, |this| this.opacity(0.4))
                    .child(Icon::new(icon).text_color(if on { p.accent_text } else { p.text_2 }))
                    .child(div().text_size(px(12.0)).text_color(p.text_2).child(label))
            };
        let movable = editable && pickable;
        let can_type = editable && pickable && words;
        let can_colour = editable && pickable && colour;
        let deletable = editable && !self.selected_layers.is_empty();
        div()
            .id("phone-edit-bar")
            .test_support()
            .flex_none()
            .w_full()
            .h(px(EDIT_BAR))
            .flex()
            .bg(p.surface)
            .border_t_1()
            .border_color(p.border)
            .child(
                button("phone-move", "Move", AssetIcon::Move, movable, armed).when(
                    movable,
                    |this| {
                        this.on_click(cx.listener(|this, _, _, cx| {
                            this.viewport.update(cx, |vp, cx| vp.toggle_move(cx));
                            cx.notify();
                        }))
                    },
                ),
            )
            .child(
                button(
                    "phone-edit-text",
                    if typing { "Done" } else { "Edit text" },
                    AssetIcon::Type,
                    can_type,
                    typing,
                )
                .when(can_type, |this| {
                    this.on_click(cx.listener(|this, _, window, cx| {
                        this.phone_edit_text(window, cx);
                    }))
                }),
            )
            .child(
                button(
                    "phone-colour",
                    "Colour",
                    AssetIcon::Palette,
                    can_colour,
                    false,
                )
                .when(can_colour, |this| {
                    this.on_click(cx.listener(|this, _, window, cx| {
                        this.open_phone_sheet(PhoneSheet::Colour, window, cx);
                    }))
                }),
            )
            .child(
                button("phone-delete", "Delete", AssetIcon::Trash, deletable, false).when(
                    deletable,
                    |this| {
                        this.on_click(cx.listener(|this, _, _, cx| {
                            this.phone_delete(cx);
                        }))
                    },
                ),
            )
            .into_any_element()
    }

    /// Opens the selected text, or finishes it.
    fn phone_edit_text(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.viewport.read(cx).is_editing_text() {
            let events = self.viewport.update(cx, |vp, cx| {
                vp.finish_inline_text_edit(Some(window), false, cx)
            });
            for ev in events {
                self.handle_viewport_event(ev, cx);
            }
        } else if let Some(id) = self.phone_layer().map(|l| l.node.id.clone()) {
            self.viewport
                .update(cx, |vp, cx| vp.request_inline_text_edit(id, cx));
        }
        cx.notify();
    }

    fn phone_delete(&mut self, cx: &mut Context<Self>) {
        let going = self.selected_layers.clone();
        self.delete_selected_layers(cx);
        // A delete that was refused leaves them on the page.
        let scene = self.scene.as_ref();
        if scene.is_none_or(|s| going.iter().any(|id| s.get(id).is_some())) {
            return;
        }
        // The inspector, the layer list and the canvas hear of it.
        self.select_layers(Vec::new(), false, cx);
        self.phone_canvas.deleted = self.active_page_id.clone();
        self.phone_canvas.messages += 1;
        let message = self.phone_canvas.messages;
        let executor = cx.background_executor().clone();
        cx.spawn(async move |this, cx| {
            executor
                .timer(std::time::Duration::from_secs(TOAST_SECS))
                .await;
            let _ = this.update(cx, |app, cx| {
                if app.phone_canvas.messages == message {
                    app.phone_canvas.deleted = None;
                    cx.notify();
                }
            });
        })
        .detach();
        cx.notify();
    }

    fn undo_message(&self, p: crate::theme::Palette, cx: &mut Context<Self>) -> AnyElement {
        div()
            .absolute()
            // Above the chip and the zoom buttons.
            .bottom(px(70.0))
            .left_0()
            .right_0()
            .flex()
            .justify_center()
            .child(
                div()
                    .id("phone-deleted")
                    .test_support()
                    .pl(px(14.0))
                    .pr(px(2.0))
                    .rounded(px(10.0))
                    .bg(p.surface)
                    .border_1()
                    .border_color(p.border_strong)
                    .shadow_md()
                    .occlude()
                    .flex()
                    .items_center()
                    .gap(px(8.0))
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .child(div().text_size(px(14.0)).child("Deleted"))
                    .child(
                        div()
                            .id("phone-undo")
                            .test_support()
                            .role(Role::Button)
                            .aria_label("Undo")
                            .size(px(TARGET))
                            .px(px(8.0))
                            .flex()
                            .items_center()
                            .justify_center()
                            .cursor_pointer()
                            .text_size(px(14.0))
                            .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                            .text_color(p.accent_text)
                            .child("Undo")
                            .on_click(cx.listener(|this, _, _, cx| {
                                // Kept while a write is still on its way.
                                this.trigger_undo(cx);
                                cx.notify();
                            })),
                    ),
            )
            .into_any_element()
    }

    /// The title and body of a sheet of the canvas or the graph.
    pub(super) fn phone_sheet_content(
        &self,
        kind: PhoneSheet,
        p: crate::theme::Palette,
        cx: &mut Context<Self>,
    ) -> Option<(SharedString, AnyElement)> {
        match kind {
            PhoneSheet::Menu => None,
            PhoneSheet::Layers => {
                let page = self
                    .pages
                    .iter()
                    .find(|page| Some(&page.id) == self.active_page_id.as_ref())
                    .map_or_else(|| "Canvas".to_owned(), |page| page.title.clone());
                Some((page.into(), self.layers_and_pages(p, cx)))
            }
            PhoneSheet::Colour => Some(("Colour".into(), self.swatches(p, cx))),
            PhoneSheet::Node => {
                let graph = self.graph.clone().filter(|g| g.read(cx).has_selection())?;
                let title = graph.read(cx).sheet_title();
                let body = graph.update(cx, |g, cx| g.node_sheet(cx));
                Some((title.into(), body))
            }
            PhoneSheet::Filters => {
                let graph = self.graph.clone()?;
                let body = graph.update(cx, |g, cx| g.filters_sheet(cx));
                Some(("Graph settings".into(), body))
            }
        }
    }

    fn layers_and_pages(&self, p: crate::theme::Palette, cx: &mut Context<Self>) -> AnyElement {
        let pages = self.phone_canvas.pages;
        let tab = |id: &'static str, label: &'static str, on: bool| {
            div()
                .id(id)
                .test_support()
                .role(Role::RadioButton)
                .aria_label(label)
                .flex_1()
                .h(px(TARGET))
                .rounded(px(8.0))
                .flex()
                .items_center()
                .justify_center()
                .cursor_pointer()
                .border_1()
                .border_color(if on { p.accent } else { p.surface_2 })
                .when(on, |this| this.bg(p.surface))
                .text_size(px(14.0))
                .child(label)
        };
        let switch = div()
            .flex_none()
            .flex()
            .gap(px(4.0))
            .p(px(4.0))
            .rounded(px(10.0))
            .bg(p.surface_2)
            .child(
                tab("sheet-tab-layers", "Layers", !pages).on_click(cx.listener(
                    |this, _, _, cx| {
                        this.phone_canvas.pages = false;
                        cx.notify();
                    },
                )),
            )
            .child(tab("sheet-tab-pages", "Pages", pages).on_click(cx.listener(
                |this, _, _, cx| {
                    this.phone_canvas.pages = true;
                    cx.notify();
                },
            )));
        let rows: Vec<usize> = match &self.scene {
            Some(scene) if !pages => scene.row_indices_with_collapsed(false, &Default::default()),
            _ => Vec::new(),
        };
        let count = if pages { self.pages.len() } else { rows.len() };
        let list = if count == 0 {
            div()
                .py(px(16.0))
                .text_size(px(14.0))
                .text_color(p.text_3)
                .child(if pages {
                    "No pages yet"
                } else {
                    "No layers on this page"
                })
                .into_any_element()
        } else {
            uniform_list(
                "phone-rows",
                count,
                cx.processor(move |this, range: std::ops::Range<usize>, _, cx| {
                    range
                        .filter_map(|i| {
                            if this.phone_canvas.pages {
                                this.page_row(i, p, cx)
                            } else {
                                this.layer_row(*rows.get(i)?, p, cx)
                            }
                        })
                        .collect::<Vec<_>>()
                }),
            )
            .track_scroll(&self.phone_canvas.scroll)
            .flex_1()
            .w_full()
            .into_any_element()
        };
        div()
            .size_full()
            .flex()
            .flex_col()
            .child(switch)
            .child(list)
            .into_any_element()
    }

    fn page_row(
        &self,
        i: usize,
        p: crate::theme::Palette,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let page = self.pages.get(i)?;
        let on = Some(&page.id) == self.active_page_id.as_ref();
        let id = page.id.clone();
        let open = cx.listener(move |this, _: &ClickEvent, _, cx| {
            this.close_phone_sheet(cx);
            this.switch_page_from_rail(id.clone(), cx);
        });
        let name = page.title.clone();
        Some(row(
            p,
            format!("phone-page-{}", page.id),
            on,
            0,
            name,
            "",
            open,
        ))
    }

    fn layer_row(
        &self,
        index: usize,
        p: crate::theme::Palette,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let layer = self.scene.as_ref()?.layers().get(index)?;
        let id = layer.node.id.clone();
        let on = self.selected_layers.contains(&id);
        let note = if layer.hidden {
            "Hidden"
        } else if layer.locked {
            "Locked"
        } else {
            ""
        };
        let element = format!("phone-layer-{id}");
        let pick = cx.listener(move |this, _: &ClickEvent, _, cx| {
            this.close_phone_sheet(cx);
            this.select_layer(Some(id.clone()), cx);
        });
        Some(row(p, element, on, layer.depth, layer.name(), note, pick))
    }

    fn swatches(&self, p: crate::theme::Palette, cx: &mut Context<Self>) -> AnyElement {
        let swatch = |id: String, label: &'static str| {
            div()
                .id(id)
                .test_support()
                .role(Role::Button)
                .aria_label(label)
                .h(px(TARGET))
                .min_w(px(TARGET))
                .rounded(px(10.0))
                .border_1()
                .border_color(p.border_strong)
                .cursor_pointer()
        };
        div()
            .flex()
            .flex_wrap()
            .gap(px(10.0))
            .py(px(8.0))
            .children(CURATED_SWATCHES.iter().enumerate().map(|(i, &hex)| {
                let colour = parse_hex_color(hex).unwrap_or_default();
                swatch(format!("phone-swatch-{i}"), hex)
                    .bg(gpui_kit::Hsla::from(colour))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.phone_colour(json!(hex), cx);
                    }))
            }))
            .child(
                swatch("phone-swatch-none".into(), "None")
                    .px(px(12.0))
                    .flex()
                    .items_center()
                    .justify_center()
                    .text_size(px(14.0))
                    .child("None")
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.phone_colour(json!("none"), cx);
                    })),
            )
            .into_any_element()
    }

    fn phone_colour(&mut self, value: Value, cx: &mut Context<Self>) {
        self.close_phone_sheet(cx);
        let Some((id, target)) = self
            .phone_layer()
            .and_then(|l| Some((l.node.id.clone(), colour_of(l)?)))
        else {
            return;
        };
        let ops = color_meta_ops(&id, target.meta_key(), value);
        self.submit_scene_ops(ops, false, false, false, cx);
    }

    /// What goes with a sheet that closes.
    pub(super) fn phone_sheet_closed(&mut self, kind: PhoneSheet, cx: &mut Context<Self>) {
        if kind == PhoneSheet::Node {
            if let Some(graph) = &self.graph {
                graph.update(cx, |g, cx| g.deselect(cx));
            }
        }
    }

    pub(super) fn follow_graph_sheet(&mut self, wanted: GraphSheetWanted, cx: &mut Context<Self>) {
        if self.size_class() != SizeClass::Phone || self.surface != Surface::Graph {
            return;
        }
        let open = self.sheet.as_ref().map(|s| s.kind);
        let kind = match wanted {
            GraphSheetWanted::Node => PhoneSheet::Node,
            GraphSheetWanted::Filters => PhoneSheet::Filters,
            GraphSheetWanted::NodeClosed => {
                if open == Some(PhoneSheet::Node) {
                    self.sheet = None;
                    cx.notify();
                }
                return;
            }
            GraphSheetWanted::Close => {
                if open.is_some() {
                    self.close_phone_sheet(cx);
                }
                return;
            }
        };
        self.show_phone_sheet(kind, cx);
    }

    /// A node that was selected in a wider window, or before another tab was open, has its sheet.
    pub(super) fn keep_node_sheet(&mut self, cx: &mut Context<Self>) {
        let selected = |g: &Entity<GraphView>| g.read(cx).has_selection();
        if self.on_phone() && self.sheet.is_none() && self.graph.as_ref().is_some_and(selected) {
            self.show_phone_sheet(PhoneSheet::Node, cx);
        }
    }

    /// The Graph tab must show, with a client.
    #[cfg(any(test, feature = "test-seams"))]
    pub fn seed_graph_for_test(&mut self, nodes: Value, edges: Value, cx: &mut Context<Self>) {
        if let Some(graph) = &self.graph {
            graph.update(cx, |g, cx| g.seed_for_test(nodes, edges, cx));
        }
    }

    #[cfg(any(test, feature = "test-seams"))]
    pub fn seed_graph_detail_for_test(&mut self, node: Value, cx: &mut Context<Self>) {
        if let Some(graph) = &self.graph {
            graph.update(cx, |g, cx| g.seed_detail_for_test(node, cx));
        }
    }

    #[cfg(any(test, feature = "test-seams"))]
    pub fn graph_selection_for_test(&self, cx: &gpui_kit::App) -> Option<String> {
        self.graph.as_ref()?.read(cx).selection_for_test()
    }

    #[cfg(any(test, feature = "test-seams"))]
    pub fn graph_node_at_for_test(
        &self,
        id: &str,
        cx: &gpui_kit::App,
    ) -> Option<gpui_kit::Point<Pixels>> {
        self.graph.as_ref()?.read(cx).node_at_for_test(id, cx)
    }

    #[cfg(any(test, feature = "test-seams"))]
    pub fn graph_camera_for_test(&self, cx: &gpui_kit::App) -> Option<cboard_canvas::Camera> {
        Some(self.graph.as_ref()?.read(cx).camera_for_test(cx))
    }
}

/// Which colour of a layer is changed. A group paints nothing, and a copy follows its component.
fn colour_of(layer: &crate::scene::Layer) -> Option<ColorTarget> {
    use cboard_core::scene::SceneNodeKind;
    if layer.copy.is_some() || layer.kind == Some(SceneNodeKind::Group) {
        None
    } else if layer.shape == crate::scene::Shape::Icon {
        Some(ColorTarget::Stroke)
    } else {
        Some(ColorTarget::Fill)
    }
}

fn row(
    p: crate::theme::Palette,
    id: String,
    on: bool,
    depth: usize,
    name: String,
    note: &'static str,
    open: impl Fn(&ClickEvent, &mut Window, &mut gpui_kit::App) + 'static,
) -> AnyElement {
    div()
        .id(id)
        .test_support()
        .role(Role::Button)
        .aria_label(name.clone())
        .w_full()
        .h(px(ROW))
        .pl(px(8.0 + 12.0 * depth.min(6) as f32))
        .pr(px(8.0))
        .rounded(px(8.0))
        .flex()
        .items_center()
        .gap(px(8.0))
        .cursor_pointer()
        .when(on, |this| this.bg(p.accent_soft))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .truncate()
                .text_size(px(16.0))
                .child(name),
        )
        .child(div().text_size(px(12.0)).text_color(p.text_3).child(note))
        .on_click(open)
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scene::{DesignPage, SceneNode, SceneResponse};
    use gpui_kit::{base::Root, size, test::TestWindowExt as _, TestAppContext};

    /// A phone's canvas with `boxes` layers, all of them selected.
    fn app(cx: &mut TestAppContext, boxes: usize) -> Entity<CboardApp> {
        cx.update(|cx| {
            gpui_kit::init(cx);
            register_keybindings(cx);
        });
        let mut app = None;
        let window = cx.open_window(size(px(390.0), px(844.0)), |window, cx| {
            let config = LaunchConfig {
                server_url: "http://127.0.0.1:1".into(),
                ..LaunchConfig::default()
            };
            let view = cx.new(|cx| CboardApp::new(config, false, window, cx));
            app = Some(view.clone());
            Root::new(view, window, cx)
        });
        let app = app.unwrap();
        let ids: Vec<String> = (0..boxes).map(|i| format!("box-{i}")).collect();
        let node = |(i, id): (usize, &String)| SceneNode {
            id: id.clone(),
            kind: "Frame".into(),
            parent: Some("page-1".into()),
            position: i as i64,
            title: id.clone(),
            text: String::new(),
            meta: json!({"x": 0.0, "y": 0.0, "w": 20.0, "h": 20.0}),
        };
        let scene = SceneResponse {
            styles: Default::default(),
            nodes: ids.iter().enumerate().map(node).collect(),
            truncated: false,
            canvases: vec!["page-1".into()],
            designs: vec!["page-1".into()],
            design_pages: vec![DesignPage {
                id: "page-1".into(),
                title: "One".into(),
            }],
            revision: None,
        };
        let project = ProjectEntry {
            id: "p1".into(),
            title: "P".into(),
            visibility: "private".into(),
            owner_id: "u-local".into(),
            ..ProjectEntry::default()
        };
        app.update(cx, |a, cx| {
            a.seed_for_test(vec![project], Some("p1".into()), Some(scene), cx);
        });
        cx.update_window(window.into(), |_, window, cx| window.render_frame(cx))
            .unwrap();
        app.update(cx, |a, cx| a.select_layers(ids, false, cx));
        app
    }

    /// The end of write 99, which has nothing for the history.
    fn written(result: Result<SceneOpsReply, String>) -> AppEvent {
        AppEvent::SceneOpsCompleted {
            write_id: 99,
            project_id: "p1".into(),
            page_id: "page-1".into(),
            ops: Vec::new(),
            kind: WriteKind::Normal {
                pending: None,
                nudge_group: None,
                enter_inline_text: false,
                select_created: false,
            },
            optimistically_applied: false,
            result,
        }
    }

    /// Its Undo would take back an edit made before.
    #[gpui_kit::test]
    fn a_delete_that_failed_later_offers_no_undo(cx: &mut TestAppContext) {
        let app = app(cx, 1);
        app.update(cx, |a, cx| {
            a.phone_delete(cx);
            assert!(a.phone_canvas.deleted.is_some());
            a.in_flight_write = Some(99);
            a.handle_event(written(Err("lost".into())), cx);
            assert!(a.phone_canvas.deleted.is_none());
        });
    }

    /// So it is for a page left before its write began, and for one the history cannot hold.
    #[gpui_kit::test]
    fn a_delete_the_history_does_not_hold_offers_no_undo(cx: &mut TestAppContext) {
        let app = app(cx, 1);
        app.update(cx, |a, cx| {
            a.phone_delete(cx);
            a.in_flight_write = Some(99);
            a.handle_event(written(Ok(Default::default())), cx);
            assert!(a.phone_canvas.deleted.is_none());
        });
    }

    #[gpui_kit::test]
    fn a_delete_too_large_for_one_write_offers_no_undo(cx: &mut TestAppContext) {
        let app = app(cx, MAX_OPS_PER_CALL + 1);
        app.update(cx, |a, cx| {
            a.phone_delete(cx);
            assert!(a.scene.as_ref().unwrap().get("box-0").is_some());
            assert!(a.phone_canvas.deleted.is_none());
        });
    }
}
