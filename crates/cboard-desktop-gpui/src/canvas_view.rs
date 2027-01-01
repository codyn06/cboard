mod columns;
mod components;
pub use components::{ComponentAction, ComponentDrag};
pub(crate) mod export;
mod grid;
pub(crate) mod icons;
mod layer_flags;
mod links;
mod measure;
mod phone;
pub(crate) mod present;
mod presets;
mod spacing;
pub(crate) use presets::row as preset_row;
mod touch;

use crate::context_menu::PendingPress;
use crate::presence_view::PresenceOverlay;
use crate::{
    color_picker::{rgba_to_hex, ColorPickerView},
    inspector_view::{ColorTarget, InspectorView},
    model::SidebarState,
    scene::{
        aabb_union, fit_camera, fit_layer_camera, zoom_percent, CanvasTool, DesignPage,
        DesignScene, Layer, PaintColor, Shape, DEFAULT_SIZE, DEFAULT_TEXT_SIZE, FIT_PAD, MIN_SIZE,
        ZOOM_STEP, ZOOM_TO_FRAME_PAD,
    },
    shell_view::{CboardApp, ResizeSide},
    theme::{hex, palette, AppThemeMode, Palette},
};
use cboard_canvas::design::{handle_at, handle_point, resize, to_local, Handle, HANDLES};
use cboard_canvas::snap::GapGuide;
use cboard_canvas::snap::{
    snap_move_spaced, snap_resize_spaced, snap_scope, visible_targets, Axis, SnapConfig, SnapGuide,
    SnapKind, SnapResult, DEFAULT_SCREEN_THRESHOLD,
};
use cboard_canvas::{Aabb, Camera, Point};
use cboard_core::scene::SceneOp;
pub(crate) use cboard_export::canvas::{
    quantize_font_px, should_cull_tiny_shape, should_use_ellipse_path, FRAME_TITLE_MIN_WIDTH_PX,
    TEXT_LOD_MIN_PX,
};
use gpui_kit::TestSupportExt as _;
use gpui_kit::{
    anchored,
    assets::IconName as ExtraIcon,
    bounds, canvas,
    component::{
        button::{Button, ButtonVariants as _},
        input::{Input, InputEvent, InputState},
        theme::Theme,
        Disableable as _, Icon, IconName, IconNamed as _, Sizable as _,
    },
    deferred, div, fill, font, point,
    prelude::FluentBuilder as _,
    px, relative, rgba, size, svg, uniform_list, AnyElement, AnyView, AppContext as _, Bounds,
    ContentMask, Context, Entity, EventEmitter, FocusHandle, Hsla, InteractiveElement as _,
    IntoElement, Modifiers, ModifiersChangedEvent, MouseButton, MouseDownEvent, MouseMoveEvent,
    MouseUpEvent, ParentElement as _, PathBuilder, PinchEvent, Pixels, Render, Rgba, ScrollDelta,
    ScrollEvent, ScrollStrategy, ShapedLine, SharedString, StatefulInteractiveElement as _,
    StyleRefinement, Styled as _, Subscription, TextAlign, TextRun, UniformListScrollHandle,
    WeakEntity, Window,
};
use std::{
    cell::{Cell, RefCell},
    collections::{HashMap, HashSet},
    rc::Rc,
    sync::Arc,
};

const TEXT_BAR_MIN_DIM_PX: f32 = 2.0;
const TEXT_CACHE_MAX_ENTRIES: usize = 4096;
const MAX_DOT_GRID_COUNT: i64 = 1_200;
const EYEDROPPER_CHIP_W: f32 = 96.0;
const EYEDROPPER_CHIP_H: f32 = 28.0;

/// Compute camera zoom factor from a mouse-wheel/trackpad scroll delta.
///
/// On Windows GPUI, positive `dy` corresponds to scrolling wheel UP (away from user) -> zoom IN (`> 1.0`),
/// and negative `dy` corresponds to scrolling wheel DOWN (toward user) -> zoom OUT (`< 1.0`).
pub fn wheel_zoom_factor(delta: ScrollDelta) -> Option<f64> {
    let dy = match delta {
        ScrollDelta::Pixels(p) => f64::from(f32::from(p.y)),
        ScrollDelta::Lines(l) => f64::from(l.y) * 24.0,
    };
    if !dy.is_finite() || dy == 0.0 {
        return None;
    }
    Some((dy * 0.0015).clamp(-4.0, 4.0).exp())
}

/// Zoom factor of one trackpad pinch (magnify) event, whose `delta` is the fractional change
/// (0.1 is 10% larger). A step is capped so one bad event cannot fling the camera.
pub fn pinch_zoom_factor(delta: f32) -> Option<f64> {
    let d = f64::from(delta);
    if !d.is_finite() || d == 0.0 {
        return None;
    }
    Some((1.0 + d).clamp(0.5, 2.0))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum TextLod {
    Skip,
    PlaceholderBar,
    Shaped { quantized_half_px: u16 },
}

pub(crate) fn classify_text_lod(raw_font_px: f32, box_w: f32, box_h: f32) -> TextLod {
    if !raw_font_px.is_finite() || raw_font_px < TEXT_LOD_MIN_PX {
        if box_w >= TEXT_BAR_MIN_DIM_PX && box_h >= TEXT_BAR_MIN_DIM_PX {
            TextLod::PlaceholderBar
        } else {
            TextLod::Skip
        }
    } else {
        let q = quantize_font_px(raw_font_px);
        TextLod::Shaped {
            quantized_half_px: (q * 2.0).round() as u16,
        }
    }
}

pub(crate) fn dot_grid_world_step(zoom: f64) -> Option<f64> {
    if !zoom.is_finite() || zoom < 0.25 {
        return None;
    }
    let mut step = 40.0;
    while step * zoom < 28.0 && step < 4096.0 {
        step *= 2.0;
    }
    Some(step)
}

#[derive(Clone, Copy, Hash, PartialEq, Eq)]
struct ShapedLineKey {
    scene_gen: u64,
    layer_idx: u32,
    line_idx: u16,
    font_half_px: u16,
    color_rgba: u32,
}

#[derive(Default)]
struct TextShapeCache {
    scene_gen: u64,
    font_family: SharedString,
    map: HashMap<ShapedLineKey, ShapedLine>,
}

impl TextShapeCache {
    fn sync_context(&mut self, scene_gen: u64, font_family: &SharedString) {
        if self.scene_gen != scene_gen || self.font_family != *font_family {
            self.map.clear();
            self.scene_gen = scene_gen;
            self.font_family = font_family.clone();
        }
    }

    fn get_or_shape<F>(
        &mut self,
        key: ShapedLineKey,
        shape_calls: &mut usize,
        shape_fn: F,
    ) -> ShapedLine
    where
        F: FnOnce() -> ShapedLine,
    {
        if let Some(hit) = self.map.get(&key) {
            return hit.clone();
        }
        *shape_calls += 1;
        let shaped = shape_fn();
        if self.map.len() >= TEXT_CACHE_MAX_ENTRIES {
            self.map.retain(|k, _| k.font_half_px == key.font_half_px);
            if self.map.len() >= TEXT_CACHE_MAX_ENTRIES {
                self.map.clear();
            }
        }
        self.map.insert(key, shaped.clone());
        shaped
    }
}

fn hsla_to_rgba_u32(c: Hsla) -> u32 {
    let rgba: gpui_kit::Rgba = c.into();
    let r = (rgba.r.clamp(0.0, 1.0) * 255.0).round() as u32;
    let g = (rgba.g.clamp(0.0, 1.0) * 255.0).round() as u32;
    let b = (rgba.b.clamp(0.0, 1.0) * 255.0).round() as u32;
    let a = (rgba.a.clamp(0.0, 1.0) * 255.0).round() as u32;
    (r << 24) | (g << 16) | (b << 8) | a
}

#[derive(Debug, Clone)]
pub enum LeftRailEvent {
    SelectLayers(Vec<String>),
    ZoomToLayer(String),
    SwitchPage(String),
    CreatePage,
    RenamePage(DesignPage),
    DeletePage(DesignPage),
    RenameLayer {
        id: String,
        current_name: String,
    },
    DeleteLayer(String),
    ToggleFlag {
        ids: Vec<String>,
        flag: crate::scene::Flag,
    },
    Component(ComponentAction),
}

impl EventEmitter<LeftRailEvent> for LeftRailView {}

#[derive(Clone, Debug)]
enum RailContextTarget {
    Page(DesignPage),
    Layer { id: String, current_name: String },
}

#[derive(Clone, Debug)]
struct RailContextMenu {
    target: RailContextTarget,
    position: gpui_kit::Point<Pixels>,
}

/// Cached sibling entity for the left Pages + virtualized `LAYERS` rail so pan/zoom on
/// `CanvasViewportView` skips rebuilding or laying out the sidebar completely.
pub struct LeftRailView {
    theme_mode: AppThemeMode,
    pages: Vec<DesignPage>,
    active_page_id: Option<String>,
    scene: Option<Arc<DesignScene>>,
    layer_rows: Arc<Vec<usize>>,
    layers_scroll: UniformListScrollHandle,
    selected_layers: Vec<String>,
    collapsed_layers: HashSet<String>,
    known_containers: HashSet<String>,
    context_menu: Option<RailContextMenu>,
    /// A press on a page or layer row that becomes the menu if it is held.
    press: Option<PendingPress<RailContextTarget>>,
    /// A long press just opened the menu: the release that ends it is not a click.
    suppress_click: bool,
    frames_only: bool,
    editable: bool,
    renders: Rc<Cell<usize>>,
    components_open: bool,
    licence_open: bool,
    component_search: Option<Entity<InputState>>,
}

impl LeftRailView {
    pub fn new(theme_mode: AppThemeMode, renders: Rc<Cell<usize>>) -> Self {
        Self {
            theme_mode,
            pages: Vec::new(),
            active_page_id: None,
            scene: None,
            layer_rows: Arc::new(Vec::new()),
            layers_scroll: UniformListScrollHandle::new(),
            selected_layers: Vec::new(),
            collapsed_layers: HashSet::new(),
            known_containers: HashSet::new(),
            context_menu: None,
            press: None,
            suppress_click: false,
            frames_only: false,
            editable: true,
            renders,
            components_open: false,
            licence_open: false,
            component_search: None,
        }
    }

    /// A press on a page or layer row: held for half a second it opens the Rename and Delete menu,
    /// as a right-click does.
    fn start_press(
        &mut self,
        target: RailContextTarget,
        at: gpui_kit::Point<Pixels>,
        cx: &mut Context<Self>,
    ) {
        if !self.editable || self.context_menu.is_some() {
            return;
        }
        self.press = Some(PendingPress::start(target, at, cx, |this, cx| {
            let Some(press) = this.press.take() else {
                return;
            };
            if let RailContextTarget::Layer { id, .. } = &press.target {
                if !this.selected_layers.iter().any(|s| s == id) {
                    this.selected_layers = vec![id.clone()];
                    cx.emit(LeftRailEvent::SelectLayers(vec![id.clone()]));
                }
            }
            this.context_menu = Some(RailContextMenu {
                position: press.origin(),
                target: press.target.clone(),
            });
            this.suppress_click = true;
            cx.notify();
        }));
    }

    pub fn close_context_menu(&mut self, cx: &mut Context<Self>) -> bool {
        if self.context_menu.take().is_some() {
            cx.notify();
            true
        } else {
            false
        }
    }

    pub fn set_editable(&mut self, editable: bool, cx: &mut Context<Self>) {
        if self.editable != editable {
            self.editable = editable;
            cx.notify();
        }
    }

    pub fn set_theme_mode(&mut self, mode: AppThemeMode, cx: &mut Context<Self>) {
        if self.theme_mode != mode {
            self.theme_mode = mode;
            cx.notify();
        }
    }

    pub fn set_pages(
        &mut self,
        pages: Vec<DesignPage>,
        active_page: Option<String>,
        cx: &mut Context<Self>,
    ) {
        self.pages = pages;
        self.active_page_id = active_page;
        cx.notify();
    }

    pub fn set_active_page(&mut self, active_page: Option<String>, cx: &mut Context<Self>) {
        self.active_page_id = active_page;
        self.selected_layers.clear();
        self.collapsed_layers.clear();
        self.known_containers.clear();
        self.context_menu = None;
        cx.notify();
    }

    pub fn set_scene(&mut self, scene: Option<Arc<DesignScene>>, cx: &mut Context<Self>) {
        self.scene = scene;
        self.context_menu = None;
        if let Some(s) = self.scene.as_ref() {
            self.selected_layers = s.keep_selection(&self.selected_layers);
            self.collapsed_layers
                .retain(|id| s.get(id).is_some() && s.has_children(id));
            self.known_containers
                .retain(|id| s.get(id).is_some() && s.has_children(id));
            // Fold newly discovered container nodes by default while preserving user expansions.
            for layer in s.layers() {
                let id = &layer.node.id;
                if s.has_children(id) && self.known_containers.insert(id.clone()) {
                    self.collapsed_layers.insert(id.clone());
                }
            }
        } else {
            self.selected_layers.clear();
            self.collapsed_layers.clear();
            self.known_containers.clear();
        }
        self.rebuild_layer_rows();
        cx.notify();
    }

    pub fn set_selected_layers(
        &mut self,
        selected: Vec<String>,
        scroll: bool,
        cx: &mut Context<Self>,
    ) {
        let mut expanded_any = false;
        if scroll {
            if let (Some(id), Some(scene)) = (selected.last(), self.scene.as_ref()) {
                for anc in scene.ancestors(id) {
                    if self.collapsed_layers.remove(&anc) {
                        expanded_any = true;
                    }
                }
                if expanded_any {
                    self.rebuild_layer_rows();
                }
            }
        }
        let changed = self.selected_layers != selected;
        let has_selection = !selected.is_empty();
        self.selected_layers = selected;
        if scroll {
            if let Some(id) = self.selected_layers.last().cloned() {
                self.scroll_layer_into_view(&id);
            }
        }
        if changed || expanded_any || (scroll && has_selection) {
            cx.notify();
        }
    }

    pub fn set_pages_and_clear(&mut self, cx: &mut Context<Self>) {
        self.pages.clear();
        self.active_page_id = None;
        self.collapsed_layers.clear();
        self.known_containers.clear();
        self.context_menu = None;
        self.set_scene(None, cx);
    }

    pub fn toggle_layer_collapsed(&mut self, id: &str, cx: &mut Context<Self>) {
        if !self.collapsed_layers.remove(id) {
            self.collapsed_layers.insert(id.to_owned());
        }
        self.rebuild_layer_rows();
        cx.notify();
    }

    pub fn is_layer_collapsed(&self, id: &str) -> bool {
        self.collapsed_layers.contains(id)
    }

    pub fn visible_row_count(&self) -> usize {
        self.layer_rows.len()
    }

    fn rebuild_layer_rows(&mut self) {
        let rows = self
            .scene
            .as_ref()
            .map(|s| s.row_indices_with_collapsed(self.frames_only, &self.collapsed_layers))
            .unwrap_or_default();
        self.layer_rows = Arc::new(rows);
    }

    fn scroll_layer_into_view(&self, id: &str) {
        let Some(scene) = self.scene.as_ref() else {
            return;
        };
        let Some(idx) = scene.layer_index(id) else {
            return;
        };
        if let Some(row_pos) = self.layer_rows.iter().position(|&li| li == idx) {
            self.layers_scroll
                .scroll_to_item(row_pos, ScrollStrategy::Nearest);
        }
    }

    fn render_rows(
        &self,
        range: std::ops::Range<usize>,
        palette: Palette,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let Some(scene) = self.scene.as_ref() else {
            return Vec::new();
        };
        let layers = scene.layers();
        range
            .filter_map(|row_idx| {
                let &layer_idx = self.layer_rows.get(row_idx)?;
                let layer = layers.get(layer_idx)?;
                let id = layer.node.id.as_str();
                let selected = self.selected_layers.iter().any(|s| s == id);
                let has_children = !self.frames_only && scene.has_children(id);
                let collapsed = self.collapsed_layers.contains(id);
                Some(render_layer_row(
                    layer,
                    self.editable,
                    selected,
                    has_children,
                    collapsed,
                    palette,
                    cx,
                ))
            })
            .collect()
    }
}

impl Render for LeftRailView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.renders.set(self.renders.get() + 1);
        let p = palette(self.theme_mode);
        let row_count = self.layer_rows.len();
        let frames_only = self.frames_only;

        div()
            .id("canvas-left-rail")
            .on_mouse_move(cx.listener(|this, ev: &MouseMoveEvent, _, _| {
                if this.press.as_ref().is_some_and(|p| p.drifted(ev.position)) {
                    this.press = None;
                }
            }))
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|this, _: &MouseUpEvent, _, _| {
                    this.press = None;
                    this.suppress_click = false;
                }),
            )
            .on_mouse_up_out(
                MouseButton::Left,
                cx.listener(|this, _: &MouseUpEvent, _, _| {
                    this.press = None;
                    this.suppress_click = false;
                }),
            )
            .size_full()
            .bg(p.surface_sidebar)
            .flex()
            .flex_col()
            .overflow_hidden()
            .child(
                div()
                    .px(px(12.0))
                    .py(px(8.0))
                    .border_b_1()
                    .border_color(p.border)
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(6.0))
                            .child(
                                div()
                                    .text_size(px(11.0))
                                    .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                                    .text_color(p.text_3)
                                    .child("PAGES"),
                            )
                            .child(
                                div()
                                    .text_size(px(11.0))
                                    .text_color(p.text_3)
                                    .child(format!("{}", self.pages.len())),
                            ),
                    )
                    .when(self.editable, |this| {
                        this.child(
                            div()
                                .id("new-page-btn")
                                .test_support()
                                .px(px(6.0))
                                .py(px(2.0))
                                .rounded(px(4.0))
                                .cursor_pointer()
                                .bg(p.surface_2)
                                .border_1()
                                .border_color(p.border)
                                .hover(|st| st.bg(p.surface_3).border_color(p.border_strong))
                                .flex()
                                .items_center()
                                .gap(px(3.0))
                                .on_click(cx.listener(|_, _, _, cx| {
                                    cx.emit(LeftRailEvent::CreatePage);
                                }))
                                .child(Icon::new(ExtraIcon::Plus).xsmall().text_color(p.text_2)),
                        )
                    }),
            )
            .child(
                div()
                    .id("pages-list")
                    .max_h(px(160.0))
                    .overflow_y_scroll()
                    .p(px(6.0))
                    .border_b_1()
                    .border_color(p.border)
                    .flex()
                    .flex_col()
                    .gap(px(2.0))
                    .children(if self.pages.is_empty() {
                        vec![div()
                            .px(px(8.0))
                            .py(px(6.0))
                            .text_size(px(12.0))
                            .text_color(p.text_3)
                            .child("No design pages.")
                            .into_any_element()]
                    } else {
                        let editable = self.editable;
                        self.pages
                            .iter()
                            .map(|page| {
                                let active =
                                    self.active_page_id.as_deref() == Some(page.id.as_str());
                                let page_id = page.id.clone();
                                let page_for_dbl = page.clone();
                                let page_for_ctx = page.clone();
                                let page_for_press = page.clone();
                                div()
                                    .id(format!("page-{}", page.id))
                                    .test_support()
                                    .px(px(8.0))
                                    .py(px(5.0))
                                    .rounded(px(6.0))
                                    .cursor_pointer()
                                    .bg(if active {
                                        p.accent_soft
                                    } else {
                                        p.surface_sidebar
                                    })
                                    .hover(|st| if active { st } else { st.bg(p.surface_2) })
                                    .flex()
                                    .items_center()
                                    .justify_between()
                                    .gap(px(4.0))
                                    .on_mouse_down(
                                        MouseButton::Left,
                                        cx.listener(move |this, ev: &MouseDownEvent, _, cx| {
                                            this.start_press(
                                                RailContextTarget::Page(page_for_press.clone()),
                                                ev.position,
                                                cx,
                                            );
                                        }),
                                    )
                                    .on_mouse_down(
                                        MouseButton::Right,
                                        cx.listener(move |this, ev: &MouseDownEvent, _, cx| {
                                            if !editable {
                                                return;
                                            }
                                            cx.stop_propagation();
                                            this.context_menu = Some(RailContextMenu {
                                                target: RailContextTarget::Page(
                                                    page_for_ctx.clone(),
                                                ),
                                                position: ev.position,
                                            });
                                            cx.notify();
                                        }),
                                    )
                                    .on_click(cx.listener(
                                        move |this, ev: &gpui_kit::ClickEvent, _, cx| {
                                            if this.suppress_click {
                                                return;
                                            }
                                            this.context_menu = None;
                                            if editable && ev.click_count() >= 2 {
                                                cx.emit(LeftRailEvent::RenamePage(
                                                    page_for_dbl.clone(),
                                                ));
                                                return;
                                            }
                                            cx.emit(LeftRailEvent::SwitchPage(page_id.clone()));
                                        },
                                    ))
                                    .child(
                                        div()
                                            .flex()
                                            .items_center()
                                            .gap(px(6.0))
                                            .min_w_0()
                                            .flex_1()
                                            .child(Icon::new(IconName::File).xsmall().text_color(
                                                if active { p.accent_text } else { p.text_3 },
                                            ))
                                            .child(
                                                div()
                                                    .min_w_0()
                                                    .text_size(px(12.5))
                                                    .text_color(if active {
                                                        p.accent_text
                                                    } else {
                                                        p.text
                                                    })
                                                    .truncate()
                                                    .child(page.display_title().to_owned()),
                                            ),
                                    )
                                    .into_any_element()
                            })
                            .collect()
                    }),
            )
            .child(
                div()
                    .px(px(12.0))
                    .py(px(8.0))
                    .border_b_1()
                    .border_color(p.border)
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .text_size(px(11.0))
                            .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                            .text_color(p.text_3)
                            .child("LAYERS"),
                    )
                    .child(
                        div()
                            .id("frames-only-toggle")
                            .px(px(8.0))
                            .py(px(2.0))
                            .rounded(px(4.0))
                            .cursor_pointer()
                            .text_size(px(11.0))
                            .bg(if frames_only {
                                p.accent_soft
                            } else {
                                p.surface_2
                            })
                            .border_1()
                            .border_color(if frames_only { p.accent } else { p.border })
                            .text_color(if frames_only { p.accent_text } else { p.text_2 })
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.frames_only = !this.frames_only;
                                this.rebuild_layer_rows();
                                cx.notify();
                            }))
                            .child("Frames"),
                    ),
            )
            .child(
                div()
                    .id("layers-container")
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .overflow_hidden()
                    .flex()
                    .flex_col()
                    .child(if row_count == 0 {
                        let msg = if frames_only {
                            "No frames on this page."
                        } else {
                            "No layers yet."
                        };
                        div()
                            .id("layers-empty")
                            .p(px(14.0))
                            .text_size(px(12.0))
                            .text_color(p.text_3)
                            .child(msg)
                            .into_any_element()
                    } else {
                        uniform_list(
                            "layers-list",
                            row_count,
                            cx.processor(
                                move |this, range: std::ops::Range<usize>, _window, cx| {
                                    this.render_rows(range, p, cx)
                                },
                            ),
                        )
                        .track_scroll(&self.layers_scroll)
                        .flex_1()
                        .size_full()
                        .p(px(6.0))
                        .into_any_element()
                    }),
            )
            .child(self.components_section(p, window, cx))
            .when_some(self.context_menu.clone(), |this, menu| {
                this.child(self.render_context_menu(p, menu, cx))
            })
    }
}

impl LeftRailView {
    fn render_context_menu(
        &self,
        p: Palette,
        menu: RailContextMenu,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let flag_items = match &menu.target {
            RailContextTarget::Layer { id, .. } => self
                .scene
                .as_ref()
                .and_then(|s| s.get(id))
                .cloned()
                .map(|layer| layer_flags::menu_items(p, &layer, cx))
                .unwrap_or_default(),
            RailContextTarget::Page(_) => Vec::new(),
        };
        let component_items = match &menu.target {
            RailContextTarget::Layer { id, .. } => self.component_items(p, id, cx),
            RailContextTarget::Page(_) => Vec::new(),
        };
        // A layer inside a copy is its main's: it is not renamed or deleted here.
        let inside_copy = matches!(
            &menu.target,
            RailContextTarget::Layer { id, .. } if cboard_core::component::is_virtual(id)
        );
        let rename_target = menu.target.clone();
        let delete_target = menu.target;
        deferred(
            div()
                .id("rail-context-overlay")
                .absolute()
                .inset_0()
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|this, _, _, cx| {
                        this.close_context_menu(cx);
                    }),
                )
                .on_mouse_down(
                    MouseButton::Right,
                    cx.listener(|this, _, _, cx| {
                        this.close_context_menu(cx);
                    }),
                )
                .child(
                    anchored().position(menu.position).child(
                        div()
                            .id("rail-context-menu")
                            .test_support()
                            .w(px(148.0))
                            .p(px(4.0))
                            .rounded(px(8.0))
                            .bg(p.surface)
                            .border_1()
                            .border_color(p.border_strong)
                            .shadow_lg()
                            .flex()
                            .flex_col()
                            .gap(px(2.0))
                            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                            .on_mouse_down(MouseButton::Right, |_, _, cx| cx.stop_propagation())
                            .children((!inside_copy).then(|| {
                                div()
                                    .id("rail-ctx-rename")
                                    .test_support()
                                    .px(px(8.0))
                                    .py(px(6.0))
                                    .rounded(px(5.0))
                                    .cursor_pointer()
                                    .hover(|st| st.bg(p.surface_2))
                                    .flex()
                                    .items_center()
                                    .gap(px(8.0))
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.context_menu = None;
                                        cx.notify();
                                        match &rename_target {
                                            RailContextTarget::Page(page) => {
                                                cx.emit(LeftRailEvent::RenamePage(page.clone()));
                                            }
                                            RailContextTarget::Layer { id, current_name } => {
                                                cx.emit(LeftRailEvent::RenameLayer {
                                                    id: id.clone(),
                                                    current_name: current_name.clone(),
                                                });
                                            }
                                        }
                                    }))
                                    .child(
                                        Icon::new(ExtraIcon::Pencil).xsmall().text_color(p.text_2),
                                    )
                                    .child(
                                        div()
                                            .text_size(px(12.5))
                                            .text_color(p.text)
                                            .child("Rename"),
                                    )
                            }))
                            .children(flag_items)
                            .children(component_items)
                            .children((!inside_copy).then(|| {
                                div()
                                    .id("rail-ctx-delete")
                                    .test_support()
                                    .px(px(8.0))
                                    .py(px(6.0))
                                    .rounded(px(5.0))
                                    .cursor_pointer()
                                    .hover(|st| st.bg(p.surface_2))
                                    .flex()
                                    .items_center()
                                    .gap(px(8.0))
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.context_menu = None;
                                        cx.notify();
                                        match &delete_target {
                                            RailContextTarget::Page(page) => {
                                                cx.emit(LeftRailEvent::DeletePage(page.clone()));
                                            }
                                            RailContextTarget::Layer { id, .. } => {
                                                cx.emit(LeftRailEvent::DeleteLayer(id.clone()));
                                            }
                                        }
                                    }))
                                    .child(
                                        Icon::new(ExtraIcon::Trash).xsmall().text_color(p.danger),
                                    )
                                    .child(
                                        div()
                                            .text_size(px(12.5))
                                            .text_color(p.danger)
                                            .child("Delete"),
                                    )
                            })),
                    ),
                ),
        )
        .into_any_element()
    }
}

#[derive(Debug, Clone)]
pub enum CanvasViewportEvent {
    SelectionChanged(Vec<String>),
    CommitMove {
        ids: Vec<String>,
        dx: f64,
        dy: f64,
    },
    /// A drag into, out of or along a stack, already worked out.
    CommitStackDrop(Vec<SceneOp>),
    CommitResize {
        id: String,
        new_world: Aabb,
    },
    CommitCreate {
        tool: CanvasTool,
        world_box: Aabb,
    },
    CommitPreset {
        preset: &'static crate::scene::DevicePreset,
        center: Point,
    },
    CommitTextEdit {
        id: String,
        old_text: String,
        new_text: String,
    },
    RestoreRootFocus,
    DragEnded,
    RequestUndo,
    RequestRedo,
    RequestPresent,
    /// Eyedropper click: the visible colour under the pointer as `#rrggbb`.
    EyedropperPick(String),
    /// The user panned or zoomed.
    UserNavigated,
    /// A format chosen under the Export button: the app saves what is typed, then exports.
    RequestExport(cboard_export::Format),
    Component(ComponentAction),
}

impl EventEmitter<CanvasViewportEvent> for CanvasViewportView {}

#[derive(Clone, Debug)]
struct InlineTextSession {
    node_id: String,
    original_text: String,
    world_bounds: Aabb,
}

#[derive(Clone)]
enum CanvasDrag {
    None,
    Pan {
        button: MouseButton,
        last: gpui_kit::Point<Pixels>,
    },
    MovePending {
        hit_id: String,
        was_selected: bool,
        start_px: gpui_kit::Point<Pixels>,
        start_world: Point,
    },
    Move {
        roots: Vec<(String, Aabb)>,
        descendants: Vec<(String, Aabb)>,
        orig_union: Aabb,
        start_world: Point,
        last_world: Point,
        cur_dx: f64,
        cur_dy: f64,
        scope: HashSet<String>,
        parent: Option<String>,
    },
    Resize {
        id: String,
        handle: Handle,
        orig: Aabb,
        cur: Aabb,
        start_world: Point,
        last_world: Point,
        scope: HashSet<String>,
        parent: Option<String>,
    },
    Create {
        tool: CanvasTool,
        start_world: Point,
        cur_world: Point,
    },
    Marquee {
        start_world: Point,
        cur_world: Point,
        additive: bool,
        base_selection: Vec<String>,
    },
}

/// Self-contained GPUI entity for the interactive canvas viewport so pan/zoom only invalidates
/// this view rather than rebuilding `CboardApp`, TopBar, or the virtualized `LAYERS` rail.
pub struct CanvasViewportView {
    app: WeakEntity<CboardApp>,
    focus_handle: FocusHandle,
    theme_mode: AppThemeMode,
    scene: Option<Arc<DesignScene>>,
    scene_gen: u64,
    selected_layers: Vec<String>,
    scene_loading: bool,
    scene_error: Option<String>,
    camera: Rc<Cell<Camera>>,
    pending_fit: Rc<Cell<bool>>,
    tool: CanvasTool,
    editable: bool,
    can_undo: bool,
    can_redo: bool,
    space_held: bool,
    drag: CanvasDrag,
    active_guides: Vec<SnapGuide>,
    stack_line: Option<Aabb>,
    active_gaps: Vec<GapGuide>,
    preview_boxes: HashMap<String, Aabb>,
    preview_color: Option<(String, ColorTarget, PaintColor)>,
    eyedropper: bool,
    /// Pointer (window coordinates) and the colour sampled there while the eyedropper is armed.
    eyedropper_hover: Option<(gpui_kit::Point<Pixels>, Rgba)>,
    inline_text_input: Entity<InputState>,
    editing_text: Option<InlineTextSession>,
    pending_inline_focus: bool,
    pending_inline_node: Option<String>,
    syncing_inline_text: bool,
    zoom_anim_gen: u64,
    export_menu: bool,
    export_notice: Option<String>,
    /// Where the finger that moves the canvas was last.
    finger_at: Option<gpui_kit::Point<Pixels>>,
    /// The window is a phone's, see [`phone`].
    phone: bool,
    move_armed: bool,
    viewport_bounds: Rc<Cell<Option<Bounds<Pixels>>>>,
    text_cache: Rc<RefCell<TextShapeCache>>,
    bench: Option<Rc<RefCell<ZoomBenchState>>>,
    left_rail_renders: Rc<Cell<usize>>,
    paints: Rc<Cell<usize>>,
    /// Where the pointer last was over the canvas, in window coordinates.
    pointer: Option<gpui_kit::Point<Pixels>>,
    measure: measure::Measure,
    _subscriptions: Vec<Subscription>,
}

impl CanvasViewportView {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        app: WeakEntity<CboardApp>,
        focus_handle: FocusHandle,
        theme_mode: AppThemeMode,
        camera: Rc<Cell<Camera>>,
        bench: Option<Rc<RefCell<ZoomBenchState>>>,
        left_rail_renders: Rc<Cell<usize>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let inline_text_input = cx.new(|cx| InputState::new(window, cx).placeholder("Text"));
        let sub_inline = cx.subscribe(&inline_text_input, |this, _, ev: &InputEvent, cx| {
            if this.syncing_inline_text {
                return;
            }
            match ev {
                InputEvent::PressEnter { shift: false, .. } => {
                    this.commit_inline_text_edit(None, true, cx);
                }
                // A project that takes no edits would drop the text: it stays in the box instead.
                InputEvent::Blur
                    if !this.pending_inline_focus
                        && (this.editable || !this.has_unsaved_text(cx)) =>
                {
                    this.commit_inline_text_edit(None, false, cx);
                }
                _ => {}
            }
        });
        Self {
            app,
            focus_handle,
            theme_mode,
            scene: None,
            scene_gen: 0,
            selected_layers: Vec::new(),
            scene_loading: false,
            scene_error: None,
            camera,
            pending_fit: Rc::new(Cell::new(false)),
            tool: CanvasTool::Select,
            editable: true,
            can_undo: false,
            can_redo: false,
            space_held: false,
            drag: CanvasDrag::None,
            active_guides: Vec::new(),
            stack_line: None,
            active_gaps: Vec::new(),
            preview_boxes: HashMap::new(),
            preview_color: None,
            eyedropper: false,
            eyedropper_hover: None,
            inline_text_input,
            editing_text: None,
            pending_inline_focus: false,
            pending_inline_node: None,
            syncing_inline_text: false,
            zoom_anim_gen: 0,
            export_menu: false,
            export_notice: None,
            finger_at: None,
            phone: false,
            move_armed: false,
            viewport_bounds: Rc::new(Cell::new(None)),
            text_cache: Rc::new(RefCell::new(TextShapeCache::default())),
            bench,
            left_rail_renders,
            paints: Rc::new(Cell::new(0)),
            pointer: None,
            measure: Default::default(),
            _subscriptions: vec![sub_inline],
        }
    }

    pub fn set_theme_mode(&mut self, mode: AppThemeMode, cx: &mut Context<Self>) {
        if self.theme_mode != mode {
            self.theme_mode = mode;
            cx.notify();
        }
    }

    pub fn camera(&self) -> Camera {
        self.camera.get()
    }

    pub fn scene(&self) -> Option<&DesignScene> {
        self.scene.as_deref()
    }

    /// The scene point in the middle of the view.
    pub fn center(&self) -> Point {
        self.camera.get().screen_to_world(self.viewport_anchor())
    }

    /// The scene point under the pointer, or where it last was over the canvas.
    pub fn pointer(&self) -> Option<Point> {
        let at = self.local_canvas_point(self.pointer?);
        Some(self.camera.get().screen_to_world(at))
    }

    /// Puts `center` in the middle of the view at `zoom`, as someone being followed sees it.
    /// Waits while the user is dragging. Replaces the fit a newly opened page would get.
    pub fn show_view(&mut self, center: Point, zoom: f64, cx: &mut Context<Self>) {
        if self.is_dragging() {
            return;
        }
        self.pending_fit.set(false);
        let zoom = Camera::new(center, zoom).zoom();
        let anchor = self.viewport_anchor();
        let origin = Point::new(center.x - anchor.x / zoom, center.y - anchor.y / zoom);
        let camera = Camera::new(origin, zoom);
        if self.camera.get() != camera {
            self.zoom_anim_gen = self.zoom_anim_gen.wrapping_add(1);
            self.camera.set(camera);
            cx.notify();
        }
    }

    /// How many times the scene has been painted.
    pub fn paints(&self) -> usize {
        self.paints.get()
    }

    pub fn is_loading(&self) -> bool {
        self.scene_loading
    }

    pub fn set_loading(&mut self, loading: bool, cx: &mut Context<Self>) {
        if self.scene_loading != loading {
            self.scene_loading = loading;
            cx.notify();
        }
    }

    pub fn set_error(&mut self, error: Option<String>, cx: &mut Context<Self>) {
        self.scene_error = error;
        cx.notify();
    }

    pub fn set_editable(&mut self, editable: bool, cx: &mut Context<Self>) {
        if self.editable != editable {
            self.editable = editable;
            if !editable && self.tool.creates() {
                self.tool = CanvasTool::Select;
            }
            cx.notify();
        }
    }

    pub fn set_undo_redo(&mut self, can_undo: bool, can_redo: bool, cx: &mut Context<Self>) {
        if self.can_undo != can_undo || self.can_redo != can_redo {
            self.can_undo = can_undo;
            self.can_redo = can_redo;
            cx.notify();
        }
    }

    pub fn tool(&self) -> CanvasTool {
        self.tool
    }

    pub fn set_tool(&mut self, tool: CanvasTool, cx: &mut Context<Self>) {
        let next = if tool.creates() && !self.editable {
            CanvasTool::Select
        } else {
            tool
        };
        if self.tool != next {
            self.tool = next;
            if self.editing_text.is_some() {
                self.commit_inline_text_edit(None, true, cx);
            }
            cx.notify();
        }
    }

    pub fn set_space_held(&mut self, held: bool, cx: &mut Context<Self>) {
        if self.space_held != held {
            self.space_held = held;
            cx.notify();
        }
    }

    pub fn is_editing_text(&self) -> bool {
        self.editing_text.is_some()
    }

    /// Text was typed in the inline editor and is not submitted yet.
    pub fn has_unsaved_text(&self, cx: &gpui_kit::App) -> bool {
        !self.pending_inline_focus
            && self.editing_text.as_ref().is_some_and(|s| {
                self.inline_text_input.read(cx).value().as_ref() != s.original_text.as_str()
            })
    }

    pub fn active_guides(&self) -> &[SnapGuide] {
        &self.active_guides
    }

    pub fn active_gaps(&self) -> &[GapGuide] {
        &self.active_gaps
    }

    /// The insertion line of a drag over a stack.
    pub fn stack_line(&self) -> Option<Aabb> {
        self.stack_line
    }

    pub fn preview_box(&self, id: &str) -> Option<Aabb> {
        self.preview_boxes.get(id).copied()
    }

    pub fn set_preview_color(
        &mut self,
        preview: Option<(String, ColorTarget, PaintColor)>,
        cx: &mut Context<Self>,
    ) {
        if self.preview_color != preview {
            self.preview_color = preview;
            cx.notify();
        }
    }

    pub fn is_eyedropper_armed(&self) -> bool {
        self.eyedropper
    }

    /// Hex of the colour currently previewed under the pointer, if any.
    pub fn eyedropper_hover_hex(&self) -> Option<String> {
        self.eyedropper_hover.map(|(_, c)| rgba_to_hex(c))
    }

    pub fn set_eyedropper(&mut self, armed: bool, cx: &mut Context<Self>) {
        if self.eyedropper == armed {
            return;
        }
        self.eyedropper = armed;
        self.eyedropper_hover = None;
        if armed && self.is_dragging() {
            self.cancel_drag(cx);
        }
        cx.notify();
    }

    fn sample_color_at(&self, window_pt: gpui_kit::Point<Pixels>) -> Rgba {
        let cam = self.camera.get();
        let world = cam.screen_to_world(self.local_canvas_point(window_pt));
        sample_visible_color(
            self.scene.as_deref(),
            world,
            cam.zoom(),
            self.theme_mode.is_dark(),
            palette(self.theme_mode),
        )
    }

    fn update_eyedropper_hover(&mut self, pos: gpui_kit::Point<Pixels>, cx: &mut Context<Self>) {
        let next = Some((pos, self.sample_color_at(pos)));
        if self.eyedropper_hover != next {
            self.eyedropper_hover = next;
            cx.notify();
        }
    }

    pub fn set_selected_layers(&mut self, selected: Vec<String>, cx: &mut Context<Self>) {
        if self.selected_layers != selected {
            self.selected_layers = selected;
            self.move_armed = false;
            cx.notify();
        }
    }

    pub fn request_inline_text_edit(&mut self, node_id: String, cx: &mut Context<Self>) {
        if let Some(layer) = self.scene.as_ref().and_then(|s| s.get(&node_id)).cloned() {
            if layer.shape == Shape::Text && layer.world.is_some() {
                self.pending_inline_node = None;
                self.begin_inline_text_session(&layer, cx);
                return;
            }
        }
        self.pending_inline_node = Some(node_id);
    }

    pub fn commit_inline_text_edit(
        &mut self,
        window: Option<&mut Window>,
        restore_focus: bool,
        cx: &mut Context<Self>,
    ) {
        for ev in self.finish_inline_text_edit(window, restore_focus, cx) {
            cx.emit(ev);
        }
    }

    pub fn finish_inline_text_edit(
        &mut self,
        window: Option<&mut Window>,
        restore_focus: bool,
        cx: &mut Context<Self>,
    ) -> Vec<CanvasViewportEvent> {
        let mut events = Vec::new();
        let Some(session) = self.editing_text.take() else {
            return events;
        };
        self.pending_inline_focus = false;
        let new_text = self.inline_text_input.read(cx).value().to_string();
        if let Some(w) = window {
            self.focus_handle.focus(w, cx);
        } else if restore_focus {
            events.push(CanvasViewportEvent::RestoreRootFocus);
        }
        if new_text != session.original_text {
            events.push(CanvasViewportEvent::CommitTextEdit {
                id: session.node_id,
                old_text: session.original_text,
                new_text,
            });
        }
        cx.notify();
        events
    }

    fn begin_inline_text_session(&mut self, layer: &Layer, cx: &mut Context<Self>) {
        let Some(world_bounds) = layer.world else {
            return;
        };
        let text = layer.node.text.clone();
        self.editing_text = Some(InlineTextSession {
            node_id: layer.node.id.clone(),
            original_text: text,
            world_bounds,
        });
        // Defer set_value + focus to render() so the overlay InputState mounts
        // cleanly before focus attaches.
        self.pending_inline_focus = true;
        cx.notify();
    }

    pub fn set_scene(
        &mut self,
        scene: Option<Arc<DesignScene>>,
        pending_fit: bool,
        cx: &mut Context<Self>,
    ) {
        let root_changed =
            self.scene.as_ref().map(|s| s.root.as_str()) != scene.as_ref().map(|s| s.root.as_str());
        self.scene_gen = self.scene_gen.wrapping_add(1);
        self.text_cache.borrow_mut().map.clear();
        self.scene = scene;
        self.scene_loading = false;
        self.scene_error = None;
        self.pending_fit.set(pending_fit);
        self.eyedropper_hover = None;
        if root_changed || self.scene.is_none() {
            self.active_guides.clear();
            self.active_gaps.clear();
            self.stack_line = None;
            self.preview_boxes.clear();
            self.preview_color = None;
            self.drag = CanvasDrag::None;
        } else if let Some(scene_ref) = self.scene.as_ref() {
            let missing_drag_target = match &self.drag {
                CanvasDrag::MovePending { hit_id, .. } => !scene_ref.is_pickable(hit_id),
                CanvasDrag::Move { roots, .. } => {
                    roots.iter().any(|(id, _)| !scene_ref.is_pickable(id))
                }
                CanvasDrag::Resize { id, .. } => !scene_ref.is_pickable(id),
                _ => false,
            };
            if missing_drag_target {
                self.cancel_drag(cx);
            }
        }
        if let Some(scene_ref) = self.scene.as_ref() {
            self.selected_layers = scene_ref.keep_selection(&self.selected_layers);
            if let Some(sess) = &mut self.editing_text {
                if let Some(layer) = scene_ref.get(&sess.node_id) {
                    if let Some(wb) = layer.world {
                        sess.world_bounds = wb;
                    }
                    if layer.node.text != sess.original_text {
                        let cur_val = self.inline_text_input.read(cx).value().to_string();
                        if cur_val == sess.original_text {
                            sess.original_text = layer.node.text.clone();
                            self.pending_inline_focus = true;
                        } else {
                            sess.original_text = layer.node.text.clone();
                        }
                    }
                } else {
                    self.editing_text = None;
                    self.pending_inline_focus = false;
                }
            }
            if self.pending_fit.get() {
                if let Some(b) = self.viewport_bounds.get() {
                    let vw = f64::from(f32::from(b.size.width));
                    let vh = f64::from(f32::from(b.size.height));
                    if vw > 0.0 && vh > 0.0 {
                        self.zoom_anim_gen = self.zoom_anim_gen.wrapping_add(1);
                        self.camera
                            .set(fit_camera(scene_ref.bounds(), vw, vh, FIT_PAD));
                        self.pending_fit.set(false);
                    }
                }
            }
            if let Some(pending_id) = self.pending_inline_node.clone() {
                if let Some(layer) = scene_ref.get(&pending_id).cloned() {
                    self.pending_inline_node = None;
                    if layer.shape == Shape::Text && layer.world.is_some() {
                        self.begin_inline_text_session(&layer, cx);
                    }
                }
            }
        } else {
            self.selected_layers.clear();
            self.pending_fit.set(false);
            self.editing_text = None;
            self.pending_inline_node = None;
        }
        cx.notify();
    }

    pub fn clear_scene(&mut self, pending_fit: bool, loading: bool, cx: &mut Context<Self>) {
        self.scene_gen = self.scene_gen.wrapping_add(1);
        self.text_cache.borrow_mut().map.clear();
        self.scene = None;
        self.selected_layers.clear();
        self.scene_error = None;
        self.scene_loading = loading;
        self.pending_fit.set(pending_fit);
        self.drag = CanvasDrag::None;
        self.active_guides.clear();
        self.active_gaps.clear();
        self.stack_line = None;
        self.preview_boxes.clear();
        self.preview_color = None;
        self.eyedropper = false;
        self.eyedropper_hover = None;
        self.editing_text = None;
        self.pending_inline_node = None;
        self.export_menu = false;
        self.export_notice = None;
        self.zoom_anim_gen = self.zoom_anim_gen.wrapping_add(1);
        cx.notify();
    }

    fn viewport_size(&self) -> (f64, f64) {
        if let Some(b) = self.viewport_bounds.get() {
            let w = f64::from(f32::from(b.size.width));
            let h = f64::from(f32::from(b.size.height));
            if w > 0.0 && h > 0.0 {
                return (w, h);
            }
        }
        (780.0, 660.0)
    }

    fn viewport_anchor(&self) -> Point {
        let (w, h) = self.viewport_size();
        Point::new(w * 0.5, h * 0.5)
    }

    fn local_canvas_point(&self, window_pt: gpui_kit::Point<Pixels>) -> Point {
        if let Some(vp) = self.viewport_bounds.get() {
            Point::new(
                f64::from(f32::from(window_pt.x - vp.origin.x)),
                f64::from(f32::from(window_pt.y - vp.origin.y)),
            )
        } else {
            Point::new(
                f64::from(f32::from(window_pt.x)),
                f64::from(f32::from(window_pt.y)),
            )
        }
    }

    pub fn zoom_by_step(&mut self, zoom_in: bool, cx: &mut Context<Self>) {
        self.zoom_anim_gen = self.zoom_anim_gen.wrapping_add(1);
        let anchor = self.viewport_anchor();
        cx.emit(CanvasViewportEvent::UserNavigated);
        let factor = if zoom_in { ZOOM_STEP } else { 1.0 / ZOOM_STEP };
        let mut cam = self.camera.get();
        cam.zoom_at(anchor, factor);
        self.camera.set(cam);
        cx.notify();
    }

    pub fn zoom_reset(&mut self, cx: &mut Context<Self>) {
        cx.emit(CanvasViewportEvent::UserNavigated);
        self.zoom_anim_gen = self.zoom_anim_gen.wrapping_add(1);
        let anchor = self.viewport_anchor();
        let mut cam = self.camera.get();
        let z = cam.zoom();
        if z > 0.0 {
            cam.zoom_at(anchor, 1.0 / z);
            self.camera.set(cam);
        }
        cx.notify();
    }

    pub fn zoom_fit(&mut self, cx: &mut Context<Self>) {
        cx.emit(CanvasViewportEvent::UserNavigated);
        self.zoom_anim_gen = self.zoom_anim_gen.wrapping_add(1);
        let content = self.scene.as_ref().and_then(|s| s.bounds());
        let (vw, vh) = self.viewport_size();
        self.camera.set(fit_camera(content, vw, vh, FIT_PAD));
        cx.notify();
    }

    pub fn zoom_to_bounds(&mut self, target_box: Aabb, animate: bool, cx: &mut Context<Self>) {
        cx.emit(CanvasViewportEvent::UserNavigated);
        let (vw, vh) = self.viewport_size();
        let end_cam = fit_layer_camera(Some(target_box), vw, vh, ZOOM_TO_FRAME_PAD);
        self.zoom_anim_gen = self.zoom_anim_gen.wrapping_add(1);
        if !animate {
            self.camera.set(end_cam);
            cx.notify();
            return;
        }
        let gen = self.zoom_anim_gen;
        let start_cam = self.camera.get();
        let start_center = start_cam.screen_to_world(Point::new(vw * 0.5, vh * 0.5));
        let end_center = end_cam.screen_to_world(Point::new(vw * 0.5, vh * 0.5));
        let start_lz = start_cam.zoom().ln();
        let end_lz = end_cam.zoom().ln();
        cx.spawn(async move |this, cx| {
            const STEPS: usize = 10;
            for step in 1..=STEPS {
                cx.background_executor()
                    .timer(std::time::Duration::from_millis(16))
                    .await;
                let t = step as f64 / STEPS as f64;
                let ease = 1.0 - (1.0 - t).powi(3);
                let z = (start_lz + (end_lz - start_lz) * ease).exp();
                let center = Point::new(
                    start_center.x + (end_center.x - start_center.x) * ease,
                    start_center.y + (end_center.y - start_center.y) * ease,
                );
                let origin = Point::new(center.x - (vw * 0.5) / z, center.y - (vh * 0.5) / z);
                let keep_going = this
                    .update(cx, |vp, cx| {
                        if vp.zoom_anim_gen != gen {
                            return false;
                        }
                        vp.camera.set(Camera::new(origin, z));
                        cx.notify();
                        true
                    })
                    .unwrap_or(false);
                if !keep_going {
                    break;
                }
            }
        })
        .detach();
    }

    pub fn on_wheel(&mut self, ev: &ScrollEvent, cx: &mut Context<Self>) {
        self.zoom_anim_gen = self.zoom_anim_gen.wrapping_add(1);
        let Some(factor) = wheel_zoom_factor(ev.delta) else {
            return;
        };
        cx.emit(CanvasViewportEvent::UserNavigated);
        let anchor = self.local_canvas_point(ev.position);
        let mut cam = self.camera.get();
        cam.zoom_at(anchor, factor);
        self.camera.set(cam);
        // The sample under a stationary pointer is stale after a zoom; the next move refreshes it.
        self.eyedropper_hover = None;
        cx.notify();
    }

    /// A trackpad pinch (macOS magnify) zooms about the pointer. Windows and Linux precision
    /// touchpads send Ctrl + wheel instead, which `on_wheel` handles.
    pub fn on_pinch(&mut self, ev: &PinchEvent, cx: &mut Context<Self>) {
        self.zoom_anim_gen = self.zoom_anim_gen.wrapping_add(1);
        let Some(factor) = pinch_zoom_factor(ev.delta) else {
            return;
        };
        cx.emit(CanvasViewportEvent::UserNavigated);
        let anchor = self.local_canvas_point(ev.position);
        let mut cam = self.camera.get();
        cam.zoom_at(anchor, factor);
        self.camera.set(cam);
        self.eyedropper_hover = None;
        cx.notify();
    }

    pub fn on_mouse_down(
        &mut self,
        button: MouseButton,
        pos: gpui_kit::Point<Pixels>,
        modifiers: Modifiers,
        click_count: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.zoom_anim_gen = self.zoom_anim_gen.wrapping_add(1);
        if self.editing_text.is_some() {
            self.commit_inline_text_edit(Some(window), false, cx);
        }
        self.focus_handle.focus(window, cx);

        // Eyedropper wins over every tool (even Hand), but middle-drag and Space+drag still pan.
        if self.eyedropper && button == MouseButton::Left && !self.space_held {
            let hex = rgba_to_hex(self.sample_color_at(pos));
            cx.emit(CanvasViewportEvent::EyedropperPick(hex));
            return;
        }

        if button == MouseButton::Middle
            || (button == MouseButton::Left && (self.tool == CanvasTool::Hand || self.space_held))
        {
            if self.is_dragging() {
                self.cancel_drag(cx);
            }
            self.drag = CanvasDrag::Pan { button, last: pos };
            return;
        }
        if button != MouseButton::Left {
            if self.cancel_drag(cx) {
                cx.emit(CanvasViewportEvent::DragEnded);
            }
            return;
        }

        let cam = self.camera.get();
        let zoom = cam.zoom();
        let world = cam.screen_to_world(self.local_canvas_point(pos));

        if self.phone && self.begin_armed_move(pos, cx) {
            return;
        }

        if self.tool.creates() && self.editable && !self.phone {
            if self.scene.as_ref().is_some_and(|s| s.can_restructure()) {
                self.drag = CanvasDrag::Create {
                    tool: self.tool,
                    start_world: world,
                    cur_world: world,
                };
                cx.notify();
            }
            return;
        }

        let Some(scene) = self.scene.clone() else {
            return;
        };

        if click_count >= 2 {
            // The first press took the group; this one goes a level in.
            let deeper = scene.pick_at(world).and_then(|hit| {
                let target = scene.selection_target(&hit.node.id, &self.selected_layers);
                scene.enter_group(&target, &hit.node.id)
            });
            if let Some(id) = deeper {
                self.selected_layers = vec![id];
                cx.emit(CanvasViewportEvent::SelectionChanged(
                    self.selected_layers.clone(),
                ));
                cx.notify();
                return;
            }
        }
        // Double-click on a Text node enters inline text editing.
        if click_count >= 2 && self.editable {
            if let Some(hit) = scene.pick_at(world) {
                let target = scene.selection_target(&hit.node.id, &self.selected_layers);
                if hit.shape == Shape::Text && target == hit.node.id {
                    let layer = hit.clone();
                    if self.selected_layers.as_slice() != [layer.node.id.as_str()] {
                        self.selected_layers = vec![layer.node.id.clone()];
                        cx.emit(CanvasViewportEvent::SelectionChanged(
                            self.selected_layers.clone(),
                        ));
                    }
                    self.begin_inline_text_session(&layer, cx);
                    return;
                }
            }
        }

        // Check 8 resize handles on single selected node first.
        if self.editable
            && !self.phone
            && self.selected_layers.len() == 1
            && scene.is_pickable(&self.selected_layers[0])
        {
            let sel_id = self.selected_layers[0].clone();
            if let Some(layer) = scene.get(&sel_id) {
                if let Some(sel_box) = layer.world {
                    if let Some(handle) = handle_at(&sel_box, world, 6.0 / zoom) {
                        if handle != Handle::Body {
                            let local_nodes = scene.local_nodes();
                            let parent = layer.node.parent.as_deref();
                            let mut scope = snap_scope(&[sel_id.as_str()], &local_nodes, parent);
                            // Its box follows this layer, so it is nothing to snap to.
                            scope.retain(|id| !scene.is_group(id) || parent != Some(id));
                            self.drag = CanvasDrag::Resize {
                                id: sel_id,
                                handle,
                                orig: sel_box,
                                cur: sel_box,
                                start_world: world,
                                last_world: world,
                                scope,
                                parent: parent.map(str::to_owned),
                            };
                            cx.notify();
                            return;
                        }
                    }
                }
            }
        }

        // Hit-test topmost layer under pointer.
        if let Some(hit) = scene.pick_at(world) {
            let hit_id = scene.selection_target(&hit.node.id, &self.selected_layers);
            if modifiers.shift {
                if let Some(pos_idx) = self.selected_layers.iter().position(|id| id == &hit_id) {
                    self.selected_layers.remove(pos_idx);
                } else {
                    self.selected_layers.push(hit_id);
                }
                cx.emit(CanvasViewportEvent::SelectionChanged(
                    self.selected_layers.clone(),
                ));
                self.drag = CanvasDrag::None;
                cx.notify();
                return;
            }
            let was_selected = self.selected_layers.iter().any(|id| id == &hit_id);
            if !was_selected {
                self.selected_layers = vec![hit_id.clone()];
                cx.emit(CanvasViewportEvent::SelectionChanged(
                    self.selected_layers.clone(),
                ));
            }
            if self.phone {
                self.drag = CanvasDrag::Pan { button, last: pos };
            } else if self.editable {
                self.drag = CanvasDrag::MovePending {
                    hit_id,
                    was_selected,
                    start_px: pos,
                    start_world: world,
                };
            }
            cx.notify();
            return;
        }

        if self.phone {
            if !self.selected_layers.is_empty() {
                self.selected_layers.clear();
                cx.emit(CanvasViewportEvent::SelectionChanged(Vec::new()));
            }
            self.drag = CanvasDrag::Pan { button, last: pos };
            cx.notify();
            return;
        }

        // Empty canvas click/drag -> marquee selection.
        self.drag = CanvasDrag::Marquee {
            start_world: world,
            cur_world: world,
            additive: modifiers.shift,
            base_selection: self.selected_layers.clone(),
        };
        cx.notify();
    }

    pub fn is_dragging(&self) -> bool {
        !matches!(self.drag, CanvasDrag::None)
    }

    pub fn handle_modifiers_changed(&mut self, ev: &ModifiersChangedEvent, cx: &mut Context<Self>) {
        match &self.drag {
            CanvasDrag::Move { last_world, .. } | CanvasDrag::Resize { last_world, .. } => {
                let w = *last_world;
                self.update_snap_drag(w, ev.modifiers, cx);
            }
            _ => {}
        }
    }

    pub fn handle_mouse_move(&mut self, ev: &MouseMoveEvent, cx: &mut Context<Self>) {
        if self.eyedropper && !self.is_dragging() {
            self.update_eyedropper_hover(ev.position, cx);
            return;
        }
        if let Some(ev) = self.finish_mouse_move(ev, cx) {
            cx.emit(ev);
        }
    }

    pub fn finish_mouse_move(
        &mut self,
        ev: &MouseMoveEvent,
        cx: &mut Context<Self>,
    ) -> Option<CanvasViewportEvent> {
        if !matches!(self.drag, CanvasDrag::None) && ev.pressed_button.is_none() {
            return self
                .cancel_drag(cx)
                .then_some(CanvasViewportEvent::DragEnded);
        }
        let local = self.local_canvas_point(ev.position);
        let world = self.camera.get().screen_to_world(local);

        match &self.drag {
            CanvasDrag::None => return None,
            CanvasDrag::Pan { button, last } => {
                let dx = f64::from(f32::from(ev.position.x - last.x));
                let dy = f64::from(f32::from(ev.position.y - last.y));
                let mut cam = self.camera.get();
                cam.pan_by(dx, dy);
                self.camera.set(cam);
                cx.emit(CanvasViewportEvent::UserNavigated);
                self.drag = CanvasDrag::Pan {
                    button: *button,
                    last: ev.position,
                };
                cx.notify();
                return None;
            }
            CanvasDrag::MovePending {
                start_px,
                start_world,
                ..
            } => {
                let dx = f32::from(ev.position.x - start_px.x);
                let dy = f32::from(ev.position.y - start_px.y);
                if dx.hypot(dy) <= 3.0 {
                    return None;
                }
                let start_w = *start_world;
                self.promote_move_pending(start_w);
            }
            CanvasDrag::Create { .. } => {
                if let CanvasDrag::Create { cur_world, .. } = &mut self.drag {
                    *cur_world = world;
                }
                cx.notify();
                return None;
            }
            CanvasDrag::Marquee { .. } => {
                if let CanvasDrag::Marquee { cur_world, .. } = &mut self.drag {
                    *cur_world = world;
                }
                cx.notify();
                return None;
            }
            CanvasDrag::Move { .. } | CanvasDrag::Resize { .. } => {}
        }

        self.update_snap_drag(world, ev.modifiers, cx);
        None
    }

    fn promote_move_pending(&mut self, start_world: Point) {
        let Some(scene) = self.scene.as_ref() else {
            self.drag = CanvasDrag::None;
            return;
        };
        let root_ids = scene.effective_roots(&scene.pickable(&self.selected_layers));
        let mut roots = Vec::new();
        let mut descendants = Vec::new();
        let mut orig_union: Option<Aabb> = None;
        let mut common_parent: Option<Option<String>> = None;

        for id in &root_ids {
            let Some(layer) = scene.get(id) else { continue };
            let Some(w) = layer.world else { continue };
            roots.push((id.clone(), w));
            orig_union = aabb_union(orig_union.into_iter().chain([w]));
            match &common_parent {
                None => common_parent = Some(layer.node.parent.clone()),
                Some(prev) if *prev != layer.node.parent => {
                    common_parent = Some(Some(scene.root.clone()));
                }
                _ => {}
            }
            for desc_id in scene.descendants(id) {
                if let Some(dw) = scene.get(&desc_id).and_then(|l| l.world) {
                    descendants.push((desc_id, dw));
                }
            }
        }

        let Some(union) = orig_union else {
            self.drag = CanvasDrag::None;
            return;
        };
        let local_nodes = scene.local_nodes();
        let sel_refs: Vec<&str> = root_ids.iter().map(String::as_str).collect();
        let scope_parent = common_parent.flatten();
        let mut scope = snap_scope(&sel_refs, &local_nodes, scope_parent.as_deref());
        scope.retain(|id| !scene.is_group(id) || scope_parent.as_ref() != Some(id));

        self.drag = CanvasDrag::Move {
            roots,
            descendants,
            orig_union: union,
            start_world,
            last_world: start_world,
            cur_dx: 0.0,
            cur_dy: 0.0,
            scope,
            parent: scope_parent,
        };
    }

    fn update_snap_drag(&mut self, world: Point, modifiers: Modifiers, cx: &mut Context<Self>) {
        let Some(scene) = self.scene.as_ref() else {
            return;
        };
        let (vw, vh) = self.viewport_size();
        let cam = self.camera.get();
        let zoom = cam.zoom();
        let view_world = cam.viewport(vw, vh);

        match &mut self.drag {
            CanvasDrag::Move {
                roots,
                descendants,
                orig_union,
                start_world,
                last_world,
                cur_dx,
                cur_dy,
                scope,
                parent,
            } => {
                *last_world = world;
                let raw_dx = world.x - start_world.x;
                let raw_dy = world.y - start_world.y;
                let moving = Aabb::from_xywh(
                    orig_union.min.x + raw_dx,
                    orig_union.min.y + raw_dy,
                    orig_union.width(),
                    orig_union.height(),
                );
                let targets = visible_targets(&scene.index, &view_world, scope);
                let grid = scene.grid_inside(parent.as_deref(), zoom);
                let cfg = SnapConfig {
                    enabled: !modifiers.alt,
                    screen_threshold: DEFAULT_SCREEN_THRESHOLD,
                    zoom,
                    grid: grid.map(|(_, size)| size),
                    grid_origin: grid.map_or(Point::new(0.0, 0.0), |(origin, _)| origin),
                    columns: scene.columns_inside(parent.as_deref(), zoom),
                };
                let neighbours =
                    spacing::neighbours(&targets, spacing::container(scene, parent.as_deref()));
                let ids: Vec<String> = roots.iter().map(|(id, _)| id.clone()).collect();
                // Over a stack the order is what counts, so nothing snaps.
                self.stack_line = scene
                    .stack_drop(&ids, world, raw_dx, raw_dy)
                    .and_then(|drop| drop.line);
                let res = match self.stack_line {
                    Some(line) => SnapResult {
                        rect: moving,
                        dx: 0.0,
                        dy: 0.0,
                        guides: vec![line_guide(line)],
                        gaps: Vec::new(),
                    },
                    None => snap_move_spaced(moving, &targets, &neighbours, &cfg),
                };
                let final_dx = raw_dx + res.dx;
                let final_dy = raw_dy + res.dy;
                *cur_dx = final_dx;
                *cur_dy = final_dy;
                self.active_guides = res.guides;
                self.active_gaps = res.gaps;
                self.preview_boxes.clear();
                for (id, orig) in roots.iter().chain(descendants.iter()) {
                    self.preview_boxes.insert(
                        id.clone(),
                        Aabb::from_xywh(
                            orig.min.x + final_dx,
                            orig.min.y + final_dy,
                            orig.width(),
                            orig.height(),
                        ),
                    );
                }
                cx.notify();
            }
            CanvasDrag::Resize {
                id,
                handle,
                orig,
                cur,
                start_world,
                last_world,
                scope,
                parent,
            } => {
                *last_world = world;
                let keep_aspect = modifiers.shift;
                let raw = resize(
                    *orig,
                    *handle,
                    world.x - start_world.x,
                    world.y - start_world.y,
                    MIN_SIZE,
                    keep_aspect,
                );
                let is_corner = matches!(handle, Handle::NE | Handle::SE | Handle::SW | Handle::NW);
                let targets = visible_targets(&scene.index, &view_world, scope);
                let grid = scene.grid_inside(parent.as_deref(), zoom);
                let cfg = SnapConfig {
                    enabled: !modifiers.alt && !(keep_aspect && is_corner),
                    screen_threshold: DEFAULT_SCREEN_THRESHOLD,
                    zoom,
                    grid: grid.map(|(_, size)| size),
                    grid_origin: grid.map_or(Point::new(0.0, 0.0), |(origin, _)| origin),
                    columns: scene.columns_inside(parent.as_deref(), zoom),
                };
                let neighbours =
                    spacing::neighbours(&targets, spacing::container(scene, parent.as_deref()));
                let res = snap_resize_spaced(raw, *handle, MIN_SIZE, &targets, &neighbours, &cfg);
                *cur = res.rect;
                self.active_guides = res.guides;
                self.active_gaps = res.gaps;
                self.preview_boxes.clear();
                self.preview_boxes.insert(id.clone(), res.rect);
                self.preview_boxes.extend(scene.scaled_copy(id, res.rect));
                if let Some(origin) = scene.parent_origin(id).filter(|_| scene.is_group(id)) {
                    let inside = scene.scaled_group(id, &to_local(res.rect, origin));
                    self.preview_boxes
                        .extend(inside.into_iter().map(|(id, _, world)| (id, world)));
                }
                cx.notify();
            }
            _ => {}
        }
    }

    pub fn cancel_drag(&mut self, cx: &mut Context<Self>) -> bool {
        if matches!(self.drag, CanvasDrag::None) {
            return false;
        }
        self.drag = CanvasDrag::None;
        self.active_guides.clear();
        self.active_gaps.clear();
        self.stack_line = None;
        self.preview_boxes.clear();
        cx.notify();
        true
    }

    pub fn handle_mouse_up(
        &mut self,
        button: MouseButton,
        pos: gpui_kit::Point<Pixels>,
        modifiers: Modifiers,
        cx: &mut Context<Self>,
    ) {
        for ev in self.finish_mouse_up(button, pos, modifiers, cx) {
            cx.emit(ev);
        }
    }

    pub fn finish_mouse_up(
        &mut self,
        button: MouseButton,
        pos: gpui_kit::Point<Pixels>,
        modifiers: Modifiers,
        cx: &mut Context<Self>,
    ) -> Vec<CanvasViewportEvent> {
        let mut events = Vec::new();
        let matches_active = match &self.drag {
            CanvasDrag::None => false,
            CanvasDrag::Pan { button: active, .. } => button == *active,
            CanvasDrag::MovePending { .. }
            | CanvasDrag::Move { .. }
            | CanvasDrag::Resize { .. }
            | CanvasDrag::Create { .. }
            | CanvasDrag::Marquee { .. } => button == MouseButton::Left,
        };
        if !matches_active {
            return events;
        }
        let prev = std::mem::replace(&mut self.drag, CanvasDrag::None);
        self.active_guides.clear();
        self.active_gaps.clear();
        self.stack_line = None;
        self.preview_boxes.clear();

        let zoom = self.camera.get().zoom();
        let slop = 4.0 / zoom;

        match prev {
            CanvasDrag::None | CanvasDrag::Pan { .. } => {}
            CanvasDrag::MovePending {
                hit_id,
                was_selected,
                ..
            } => {
                if was_selected && self.selected_layers.len() > 1 {
                    self.selected_layers = vec![hit_id];
                    events.push(CanvasViewportEvent::SelectionChanged(
                        self.selected_layers.clone(),
                    ));
                }
            }
            CanvasDrag::Move {
                roots,
                last_world,
                cur_dx,
                cur_dy,
                ..
            } => {
                // Move is for one drag.
                self.move_armed = false;
                if cur_dx.abs() > 0.25 || cur_dy.abs() > 0.25 {
                    let ids: Vec<String> = roots.into_iter().map(|(id, _)| id).collect();
                    let stacked = self
                        .scene
                        .as_ref()
                        .and_then(|s| s.stack_drop(&ids, last_world, cur_dx, cur_dy));
                    match stacked {
                        // Dropped where it was: the preview goes and nothing is written.
                        Some(drop) if drop.ops.is_empty() => {}
                        Some(drop) => events.push(CanvasViewportEvent::CommitStackDrop(drop.ops)),
                        None => events.push(CanvasViewportEvent::CommitMove {
                            ids,
                            dx: cur_dx,
                            dy: cur_dy,
                        }),
                    }
                }
            }
            CanvasDrag::Resize { id, orig, cur, .. } => {
                let changed = (cur.min.x - orig.min.x).abs() > 0.25
                    || (cur.min.y - orig.min.y).abs() > 0.25
                    || (cur.max.x - orig.max.x).abs() > 0.25
                    || (cur.max.y - orig.max.y).abs() > 0.25;
                if changed {
                    events.push(CanvasViewportEvent::CommitResize { id, new_world: cur });
                }
            }
            CanvasDrag::Create {
                tool,
                start_world,
                cur_world,
            } => {
                let end_world = self
                    .camera
                    .get()
                    .screen_to_world(self.local_canvas_point(pos));
                let _ = cur_world;
                let world_box = if (end_world.x - start_world.x).abs() < slop
                    && (end_world.y - start_world.y).abs() < slop
                {
                    let (dw, dh) = if tool == CanvasTool::Text {
                        DEFAULT_TEXT_SIZE
                    } else {
                        DEFAULT_SIZE
                    };
                    Aabb::from_xywh(start_world.x, start_world.y, dw, dh)
                } else {
                    let b = Aabb::from_corners(start_world, end_world);
                    Aabb::from_xywh(
                        b.min.x,
                        b.min.y,
                        b.width().max(MIN_SIZE),
                        b.height().max(MIN_SIZE),
                    )
                };
                self.tool = CanvasTool::Select;
                events.push(CanvasViewportEvent::CommitCreate { tool, world_box });
            }
            CanvasDrag::Marquee {
                start_world,
                cur_world,
                additive,
                base_selection,
            } => {
                let end_world = self
                    .camera
                    .get()
                    .screen_to_world(self.local_canvas_point(pos));
                let _ = cur_world;
                let next = if (end_world.x - start_world.x).abs() < slop
                    && (end_world.y - start_world.y).abs() < slop
                {
                    if additive || modifiers.shift {
                        base_selection
                    } else {
                        Vec::new()
                    }
                } else {
                    let rect = Aabb::from_corners(start_world, end_world);
                    let hits = self
                        .scene
                        .as_ref()
                        .map(|s| s.at_selection_level(s.layers_in_rect(&rect), &base_selection))
                        .unwrap_or_default();
                    if additive || modifiers.shift {
                        let mut merged = base_selection;
                        for id in hits {
                            if !merged.contains(&id) {
                                merged.push(id);
                            }
                        }
                        merged
                    } else {
                        hits
                    }
                };
                if self.selected_layers != next {
                    self.selected_layers = next.clone();
                    events.push(CanvasViewportEvent::SelectionChanged(next));
                }
            }
        }
        let emits_write = events.iter().any(|e| {
            matches!(
                e,
                CanvasViewportEvent::CommitMove { .. }
                    | CanvasViewportEvent::CommitStackDrop(_)
                    | CanvasViewportEvent::CommitResize { .. }
                    | CanvasViewportEvent::CommitCreate { .. }
            )
        });
        if !emits_write {
            events.push(CanvasViewportEvent::DragEnded);
        }
        cx.notify();
        events
    }

    fn on_bounds_updated(&mut self, cx: &mut Context<Self>) {
        if self.pending_fit.get() && self.scene.is_some() {
            self.pending_fit.set(false);
            self.zoom_fit(cx);
        } else if self.scene.is_some() {
            cx.notify();
        }
    }

    pub fn tick_zoom_bench(&mut self, cx: &mut Context<Self>) {
        let Some(b_rc) = self.bench.clone() else {
            return;
        };
        if self.pending_fit.get() || self.scene.is_none() {
            return;
        }
        let mut b = b_rc.borrow_mut();
        if !b.started {
            b.started = true;
            b.start_zoom = self.camera.get().zoom();
            b.peak_zoom = b.start_zoom;
            b.end_zoom = b.start_zoom;
            b.layer_count = self.scene.as_ref().map(|s| s.layers().len()).unwrap_or(0);
            b.left_rail_renders_at_start = self.left_rail_renders.get();
        }
        if b.completed_steps >= b.total_steps {
            b.write_summary(self.left_rail_renders.get());
            drop(b);
            cx.quit();
            return;
        }
        if b.step_in_flight {
            return;
        }
        let step_idx = b.completed_steps;
        let half = b.total_steps / 2;
        // Positive lines = wheel scrolled UP = zoom IN; negative lines = wheel scrolled DOWN = zoom OUT.
        let lines = if step_idx < half { 3.0_f32 } else { -3.0_f32 };
        let Some(factor) = wheel_zoom_factor(ScrollDelta::Lines(point(0.0, lines))) else {
            return;
        };
        b.step_in_flight = true;
        b.step_dispatched_at = Some(std::time::Instant::now());
        drop(b);
        let anchor = self.viewport_anchor();
        let mut cam = self.camera.get();
        cam.zoom_at(anchor, factor);
        self.camera.set(cam);
        cx.notify();
    }
}

impl Render for CanvasViewportView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if self.pending_inline_focus {
            self.pending_inline_focus = false;
            if let Some(session) = &self.editing_text {
                let text = session.original_text.clone();
                self.syncing_inline_text = true;
                self.inline_text_input.update(cx, |input, cx| {
                    input.set_value(text, window, cx);
                    input.focus(window, cx);
                });
                self.syncing_inline_text = false;
            }
        }

        let p = palette(self.theme_mode);
        let is_dark = self.theme_mode.is_dark();
        let camera = self.camera.get();
        let pct = zoom_percent(&camera);
        let paint_scene = self.scene.clone();
        let scene_gen = self.scene_gen;
        let paint_selected = self.selected_layers.clone();
        let paint_guides = self.active_guides.clone();
        let paint_gaps = self.active_gaps.clone();
        // Also here, so zooming or another edit under a still pointer is followed.
        self.measure.shown = self.measure_now();
        let paint_measure = self.measure.shown.clone();
        let paint_previews = self.preview_boxes.clone();
        let paint_color_preview = self.preview_color.clone();
        let editing_node_id = self.editing_text.as_ref().map(|s| s.node_id.clone());
        let drag_overlay = match &self.drag {
            CanvasDrag::Create {
                tool,
                start_world,
                cur_world,
            } => Some(DragOverlay::Create(
                *tool,
                Aabb::from_corners(*start_world, *cur_world),
            )),
            CanvasDrag::Marquee {
                start_world,
                cur_world,
                ..
            } => Some(DragOverlay::Marquee(Aabb::from_corners(
                *start_world,
                *cur_world,
            ))),
            _ => None,
        };
        let entity_weak = cx.entity().downgrade();
        let bounds_cell = Rc::clone(&self.viewport_bounds);
        let camera_cell = Rc::clone(&self.camera);
        let pending_fit_cell = Rc::clone(&self.pending_fit);
        let text_cache = Rc::clone(&self.text_cache);
        let bench_paint = self.bench.clone();
        let paints = Rc::clone(&self.paints);
        let editable = self.editable;
        let phone = self.phone;
        let sizes = move |d: Button, cx: &gpui_kit::App| {
            crate::touch_input::sized(d, phone || crate::touch_input::last_input_was_touch(cx))
        };
        let can_undo = self.can_undo;
        let can_redo = self.can_redo;
        let hand_cursor = self.tool == CanvasTool::Hand || self.space_held;
        let create_cursor = self.tool.creates() && self.editable;
        let eyedropper = self.eyedropper;
        let eyedropper_overlay = self.eyedropper_hover.map(|(pos, color)| {
            let (vx, vy) = self.viewport_bounds.get().map_or((0.0, 0.0), |b| {
                (f32::from(b.origin.x), f32::from(b.origin.y))
            });
            let (vw, vh) = self.viewport_size();
            let (lx, ly) = (f32::from(pos.x) - vx, f32::from(pos.y) - vy);
            // Offset from the pointer; flip near the right/bottom edge so it stays visible.
            let x = if f64::from(lx) + 16.0 + EYEDROPPER_CHIP_W as f64 > vw {
                lx - 16.0 - EYEDROPPER_CHIP_W
            } else {
                lx + 16.0
            };
            let y = if f64::from(ly) + 16.0 + EYEDROPPER_CHIP_H as f64 > vh {
                ly - 16.0 - EYEDROPPER_CHIP_H
            } else {
                ly + 16.0
            };
            (x, y, color)
        });

        let inline_rect = self.editing_text.as_ref().map(|session| {
            let z = camera.zoom();
            let sp = camera.world_to_screen(session.world_bounds.min);
            let sw = ((session.world_bounds.width() * z) as f32).max(140.0);
            let sh = ((session.world_bounds.height() * z) as f32).max(28.0);
            (sp.x as f32, sp.y as f32, sw, sh)
        });

        div()
            .id("canvas-viewport")
            .test_support()
            .relative()
            .flex_1()
            .min_w(px(160.0))
            .size_full()
            .overflow_hidden()
            .bg(p.bg_app)
            .when(hand_cursor, |this| this.cursor_grab())
            .when((create_cursor && !hand_cursor) || eyedropper, |this| {
                this.cursor_crosshair()
            })
            .child(crate::touch_input::gestures(cx, Self::finger_gesture))
            .on_scroll(cx.listener(|this, ev: &ScrollEvent, _, cx| {
                this.on_wheel(ev, cx);
            }))
            .on_pinch(cx.listener(|this, ev: &PinchEvent, _, cx| {
                this.on_pinch(ev, cx);
            }))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, ev: &MouseDownEvent, window, cx| {
                    this.on_mouse_down(
                        MouseButton::Left,
                        ev.position,
                        ev.modifiers,
                        ev.click_count,
                        window,
                        cx,
                    );
                }),
            )
            .on_drop(cx.listener(|this, drag: &ComponentDrag, window, cx| {
                this.drop_component(&drag.of, window.mouse_position(), cx);
            }))
            .on_mouse_down(
                MouseButton::Middle,
                cx.listener(|this, ev: &MouseDownEvent, window, cx| {
                    this.on_mouse_down(
                        MouseButton::Middle,
                        ev.position,
                        ev.modifiers,
                        ev.click_count,
                        window,
                        cx,
                    );
                }),
            )
            .on_mouse_move(cx.listener(|this, ev: &MouseMoveEvent, _, cx| {
                // Read at the next presence tick; nothing here needs drawing.
                this.pointer = Some(ev.position);
                this.measure.over = true;
                this.set_alt(ev.modifiers.alt, cx);
                if this.is_dragging() || this.eyedropper {
                    this.handle_mouse_move(ev, cx);
                    // Hover-only moves must keep reaching the shell (sidebar resize drags).
                    if this.is_dragging() {
                        cx.stop_propagation();
                    }
                }
            }))
            .on_hover(cx.listener(|this, hovered: &bool, _, cx| {
                if !*hovered {
                    this.measure.over = false;
                    this.refresh_distances(cx);
                }
                if !*hovered && this.eyedropper_hover.take().is_some() {
                    cx.notify();
                }
            }))
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|this, ev: &MouseUpEvent, _, cx| {
                    if this.is_dragging() {
                        this.handle_mouse_up(MouseButton::Left, ev.position, ev.modifiers, cx);
                        cx.stop_propagation();
                    }
                }),
            )
            .on_mouse_up(
                MouseButton::Middle,
                cx.listener(|this, ev: &MouseUpEvent, _, cx| {
                    if this.is_dragging() {
                        this.handle_mouse_up(MouseButton::Middle, ev.position, ev.modifiers, cx);
                        cx.stop_propagation();
                    }
                }),
            )
            .on_modifiers_changed(cx.listener(|this, ev: &ModifiersChangedEvent, _, cx| {
                if this.is_dragging() {
                    this.handle_modifiers_changed(ev, cx);
                }
            }))
            .child(
                canvas(
                    move |bounds, _, _| bounds,
                    move |bounds, _, window, cx| {
                        let prev = bounds_cell.get();
                        bounds_cell.set(Some(bounds));
                        let mut paint_camera = camera_cell.get();
                        if pending_fit_cell.get()
                            && f32::from(bounds.size.width) > 0.0
                            && f32::from(bounds.size.height) > 0.0
                        {
                            if let Some(scene_ref) = paint_scene.as_deref() {
                                let vw = f64::from(f32::from(bounds.size.width));
                                let vh = f64::from(f32::from(bounds.size.height));
                                paint_camera = fit_camera(scene_ref.bounds(), vw, vh, FIT_PAD);
                                camera_cell.set(paint_camera);
                                pending_fit_cell.set(false);
                            }
                        }
                        if prev != Some(bounds) && f32::from(bounds.size.width) > 0.0 {
                            let weak = entity_weak.clone();
                            cx.defer(move |cx| {
                                let _ = weak.update(cx, |view, cx| {
                                    view.on_bounds_updated(cx);
                                });
                            });
                        }
                        paints.set(paints.get() + 1);
                        let t0 = std::time::Instant::now();
                        let mut shape_calls = 0usize;
                        {
                            let mut cache = text_cache.borrow_mut();
                            paint_scene_canvas(
                                bounds,
                                p,
                                is_dark,
                                paint_scene.as_deref(),
                                scene_gen,
                                paint_selected.as_slice(),
                                &paint_previews,
                                paint_color_preview.as_ref(),
                                &paint_guides,
                                &paint_gaps,
                                &paint_measure,
                                editing_node_id.as_deref(),
                                drag_overlay,
                                !phone,
                                paint_camera,
                                &mut cache,
                                &mut shape_calls,
                                window,
                                cx,
                            );
                        }
                        if let Some(b_rc) = &bench_paint {
                            let paint_ms = t0.elapsed().as_secs_f64() * 1000.0;
                            let weak = entity_weak.clone();
                            let should_tick = {
                                let mut b = b_rc.borrow_mut();
                                if b.started && b.step_in_flight {
                                    b.step_in_flight = false;
                                    b.completed_steps += 1;
                                    b.paint_ms.push(paint_ms);
                                    if let Some(t_disp) = b.step_dispatched_at.take() {
                                        b.e2e_ms.push(t_disp.elapsed().as_secs_f64() * 1000.0);
                                    }
                                    b.total_shape_line_calls += shape_calls;
                                    b.peak_zoom = b.peak_zoom.max(paint_camera.zoom());
                                    b.end_zoom = camera.zoom();
                                }
                                paint_scene.is_some()
                            };
                            if should_tick {
                                cx.defer(move |cx| {
                                    let _ = weak.update(cx, |view, cx| {
                                        view.tick_zoom_bench(cx);
                                    });
                                });
                            }
                        }
                    },
                )
                .size_full(),
            )
            .when_some(eyedropper_overlay, |this, (x, y, color)| {
                let swatch: Hsla = color.into();
                this.child(
                    div()
                        .id("eyedropper-hover-swatch")
                        .test_support()
                        .absolute()
                        .left(px(x))
                        .top(px(y))
                        .w(px(EYEDROPPER_CHIP_W))
                        .h(px(EYEDROPPER_CHIP_H))
                        .px(px(5.0))
                        .rounded(px(14.0))
                        .bg(p.surface)
                        .border_1()
                        .border_color(p.border_strong)
                        .shadow_md()
                        .flex()
                        .items_center()
                        .gap(px(6.0))
                        .child(
                            div()
                                .size(px(18.0))
                                .flex_none()
                                .rounded(px(9.0))
                                .bg(swatch)
                                .border_2()
                                .border_color(p.border_strong)
                                .shadow_sm(),
                        )
                        .child(
                            div()
                                .text_size(px(11.0))
                                .text_color(p.text)
                                .child(rgba_to_hex(color)),
                        ),
                )
            })
            // Floating interactive tool strip + Undo/Redo
            .when(self.scene.is_some() && phone, |this| {
                this.child(self.phone_toolbar(p, cx))
            })
            .when(self.scene.is_some() && !phone, |this| {
                let (vw, _) = self.viewport_size();
                let stack_toolbar = vw > 0.0 && vw < 720.0;
                this.child(
                    div()
                        .absolute()
                        .bottom(px(if stack_toolbar { 58.0 } else { 14.0 }))
                        .left_0()
                        .right_0()
                        .flex()
                        .justify_center()
                        .child(
                            div()
                                .id("canvas-toolbar")
                                .test_support()
                                .p(px(4.0))
                                .rounded(px(9.0))
                                .bg(p.surface)
                                .border_1()
                                .border_color(p.border)
                                .shadow_md()
                                .flex()
                                .items_center()
                                .gap(px(2.0))
                                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                                .on_mouse_down(MouseButton::Middle, |_, _, cx| {
                                    cx.stop_propagation()
                                })
                                .child(self.render_tool_button(
                                    "tool-select",
                                    CanvasTool::Select,
                                    ExtraIcon::MousePointer2.path(),
                                    "Select (V)",
                                    p,
                                    cx,
                                ))
                                .child(self.render_tool_button(
                                    "tool-hand",
                                    CanvasTool::Hand,
                                    ExtraIcon::Hand.path(),
                                    "Hand / Pan (H or Space)",
                                    p,
                                    cx,
                                ))
                                .child(div().w(px(1.0)).h(px(18.0)).mx(px(3.0)).bg(p.border))
                                .child(self.render_tool_button(
                                    "tool-frame",
                                    CanvasTool::Frame,
                                    IconName::Frame.path(),
                                    "Frame (F)",
                                    p,
                                    cx,
                                ))
                                .child(self.render_tool_button(
                                    "tool-rect",
                                    CanvasTool::Rect,
                                    IconName::Square.path(),
                                    "Rectangle (R)",
                                    p,
                                    cx,
                                ))
                                .child(self.render_tool_button(
                                    "tool-ellipse",
                                    CanvasTool::Ellipse,
                                    ExtraIcon::Circle.path(),
                                    "Ellipse (O)",
                                    p,
                                    cx,
                                ))
                                .child(self.render_tool_button(
                                    "tool-text",
                                    CanvasTool::Text,
                                    ExtraIcon::Type.path(),
                                    "Text (T)",
                                    p,
                                    cx,
                                ))
                                .child(div().w(px(1.0)).h(px(18.0)).mx(px(3.0)).bg(p.border))
                                .child(
                                    Button::new("toolbar-undo")
                                        .ghost()
                                        .map(|d| crate::touch_input::target(d, cx))
                                        .small()
                                        .disabled(!editable || !can_undo)
                                        .icon(Icon::new(ExtraIcon::Undo2))
                                        .tooltip("Undo (Ctrl+Z)")
                                        .on_click(cx.listener(|_, _, _, cx| {
                                            cx.emit(CanvasViewportEvent::RequestUndo);
                                        })),
                                )
                                .child(
                                    Button::new("toolbar-redo")
                                        .ghost()
                                        .map(|d| crate::touch_input::target(d, cx))
                                        .small()
                                        .disabled(!editable || !can_redo)
                                        .icon(Icon::new(ExtraIcon::Redo2))
                                        .tooltip("Redo (Ctrl+Shift+Z)")
                                        .on_click(cx.listener(|_, _, _, cx| {
                                            cx.emit(CanvasViewportEvent::RequestRedo);
                                        })),
                                )
                                .child(div().w(px(1.0)).h(px(18.0)).mx(px(3.0)).bg(p.border))
                                .child(self.export_button(p, cx))
                                .child(
                                    div()
                                        .id("toolbar-present")
                                        .test_support()
                                        .h(px(28.0))
                                        .px(px(8.0))
                                        .rounded(px(6.0))
                                        .flex()
                                        .items_center()
                                        .cursor_pointer()
                                        .text_size(px(12.5))
                                        .text_color(p.text_2)
                                        .hover(|st| st.bg(p.surface_2))
                                        .tooltip(|window, cx| {
                                            gpui_kit::component::tooltip::Tooltip::new("Present the frames (Ctrl+Alt+Enter)")
                                                .build(window, cx)
                                        })
                                        .child("Present")
                                        .on_click(cx.listener(|_, _, _, cx| {
                                            cx.emit(CanvasViewportEvent::RequestPresent);
                                        })),
                                ),
                        ),
                )
            })
            .children(self.export_banner(p, cx))
            .when(
                self.tool == CanvasTool::Frame
                    && self.editable
                    && self.scene.as_ref().is_some_and(|s| s.can_restructure()),
                |this| this.child(presets::render(p, cx)),
            )
            // Inline TextNode editor overlay
            .when_some(inline_rect, |this, (ix, iy, iw, ih)| {
                this.child(
                    div()
                        .id("inline-text-overlay")
                        .test_support()
                        .absolute()
                        .map(|this| {
                            if phone {
                                // At the top, where the keyboard never covers it.
                                this.left(px(8.0))
                                    .right(px(8.0))
                                    .top(px(60.0))
                                    .min_h(px(crate::touch_input::TARGET))
                                    .flex()
                                    .flex_col()
                                    .justify_center()
                            } else {
                                this.left(px(ix)).top(px(iy)).w(px(iw)).min_h(px(ih))
                            }
                        })
                        .rounded(px(4.0))
                        .bg(p.surface)
                        .border_1()
                        .border_color(p.accent)
                        .shadow_md()
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .child(
                            Input::new(&self.inline_text_input)
                                .id("inline-text-editor")
                                .small()
                                .aria_label("Edit text"),
                        ),
                )
            })
            .when(
                self.scene.is_none() && !self.scene_loading && self.scene_error.is_none(),
                |this| {
                    let app = self.app.clone();
                    this.child(
                        div()
                            .absolute()
                            .inset_0()
                            .flex()
                            .items_center()
                            .justify_center()
                            .child(
                                div()
                                    .px(px(22.0))
                                    .py(px(18.0))
                                    .rounded(px(10.0))
                                    .bg(p.surface)
                                    .border_1()
                                    .border_color(p.border)
                                    .flex()
                                    .flex_col()
                                    .items_center()
                                    .gap(px(10.0))
                                    .on_mouse_down(MouseButton::Left, |_, _, cx| {
                                        cx.stop_propagation();
                                    })
                                    .child(
                                        div()
                                            .text_size(px(14.0))
                                            .font_weight(gpui_kit::FontWeight::MEDIUM)
                                            .text_color(p.text)
                                            .child("No canvas pages yet"),
                                    )
                                    .when(self.editable && !phone, |this| {
                                        this.child(
                                            Button::new("empty-new-page-btn")
                                                .primary()
                                                .small()
                                                .icon(IconName::Plus)
                                                .label("New Page")
                                                .on_click(move |_, _, cx| {
                                                    let _ = app.update(cx, |app, cx| {
                                                        app.create_canvas_page(cx);
                                                    });
                                                }),
                                        )
                                    }),
                            ),
                    )
                },
            )
            .when(
                self.scene.as_ref().is_some_and(|s| s.is_empty())
                    && !self.scene_loading
                    && self.scene_error.is_none(),
                |this| {
                    this.child(
                        div()
                            .absolute()
                            .inset_0()
                            .flex()
                            .items_center()
                            .justify_center()
                            .child(
                                div()
                                    .id("canvas-empty")
                                    .test_support()
                                    .px(px(22.0))
                                    .py(px(16.0))
                                    .rounded(px(8.0))
                                    .bg(p.surface)
                                    .border_1()
                                    .border_color(p.border)
                                    .flex()
                                    .flex_col()
                                    .items_center()
                                    .gap(px(8.0))
                                    .child(
                                        div()
                                            .text_size(px(14.0))
                                            .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                                            .text_color(p.text)
                                            .child(if phone { "This page is empty" } else { "Start with a frame" }),
                                    )
                                    .child(
                                        div()
                                            .text_size(px(12.5))
                                            .text_color(p.text_2)
                                            .child(if phone {
                                                "Layers are added on a tablet or computer."
                                            } else {
                                                "This page is empty. A frame holds the layers of one screen."
                                            }),
                                    )
                                    .when(self.editable && !phone, |this| {
                                        this.child(
                                            Button::new("canvas-empty-add-frame")
                                                .primary()
                                                .small()
                                                .label("Add frame")
                                                .on_click(cx.listener(|this, _, _, cx| {
                                                    this.set_tool(CanvasTool::Frame, cx);
                                                })),
                                        )
                                    }),
                            ),
                    )
                },
            )
            .when(self.scene_loading, |this| {
                this.child(
                    div()
                        .absolute()
                        .top(px(12.0))
                        .left(px(12.0))
                        .px(px(10.0))
                        .py(px(5.0))
                        .rounded(px(6.0))
                        .bg(p.surface)
                        .border_1()
                        .border_color(p.border)
                        .text_size(px(12.0))
                        .text_color(p.text_2)
                        .child("Syncing scene…"),
                )
            })
            .when_some(self.scene_error.as_deref(), |this, err| {
                this.child(
                    div()
                        .absolute()
                        .top(px(12.0))
                        .left(px(12.0))
                        .px(px(12.0))
                        .py(px(8.0))
                        .rounded(px(8.0))
                        .bg(p.surface)
                        .border_1()
                        .border_color(p.danger)
                        .text_size(px(12.0))
                        .text_color(p.danger)
                        .child(format!("Scene load failed: {err}")),
                )
            })
            .child(
                div()
                    .id("zoom-controls")
                    .test_support()
                    .absolute()
                    .bottom(px(14.0))
                    .right(px(14.0))
                    .p(px(4.0))
                    .rounded(px(8.0))
                    .bg(p.surface)
                    .border_1()
                    .border_color(p.border)
                    .shadow_md()
                    .flex()
                    .items_center()
                    .gap(px(2.0))
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_mouse_down(MouseButton::Middle, |_, _, cx| cx.stop_propagation())
                    .child(
                        Button::new("zoom-out")
                            .ghost()
                            .map(|d| sizes(d, cx))
                            .small()
                            .icon(IconName::Minus)
                            .tooltip("Zoom out")
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.zoom_by_step(false, cx);
                            })),
                    )
                    .child(
                        Button::new("zoom-reset")
                            .ghost()
                            .map(|d| sizes(d, cx))
                            .small()
                            .label(format!("{pct}%"))
                            .tooltip("Reset zoom to 100%")
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.zoom_reset(cx);
                            })),
                    )
                    .child(
                        Button::new("zoom-in")
                            .ghost()
                            .map(|d| sizes(d, cx))
                            .small()
                            .icon(IconName::Plus)
                            .tooltip("Zoom in")
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.zoom_by_step(true, cx);
                            })),
                    )
                    .child(div().w(px(1.0)).h(px(16.0)).mx(px(2.0)).bg(p.border))
                    .child(
                        Button::new("zoom-fit")
                            .ghost()
                            .map(|d| sizes(d, cx))
                            .small()
                            .label("Fit")
                            .tooltip("Zoom to fit")
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.zoom_fit(cx);
                            })),
                    ),
            )
    }
}

#[derive(Debug, Clone)]
pub struct ZoomBenchState {
    pub total_steps: usize,
    pub out_path: Option<std::path::PathBuf>,
    pub started: bool,
    pub completed_steps: usize,
    pub step_in_flight: bool,
    pub step_dispatched_at: Option<std::time::Instant>,
    pub start_zoom: f64,
    pub peak_zoom: f64,
    pub end_zoom: f64,
    pub layer_count: usize,
    pub left_rail_renders_at_start: usize,
    pub total_shape_line_calls: usize,
    pub paint_ms: Vec<f64>,
    pub e2e_ms: Vec<f64>,
}

impl ZoomBenchState {
    pub fn new(total_steps: usize, out_path: Option<std::path::PathBuf>) -> Self {
        Self {
            total_steps,
            out_path,
            started: false,
            completed_steps: 0,
            step_in_flight: false,
            step_dispatched_at: None,
            start_zoom: 1.0,
            peak_zoom: 0.0,
            end_zoom: 1.0,
            layer_count: 0,
            left_rail_renders_at_start: 0,
            total_shape_line_calls: 0,
            paint_ms: Vec::with_capacity(total_steps),
            e2e_ms: Vec::with_capacity(total_steps),
        }
    }

    pub fn write_summary(&self, left_rail_renders_now: usize) {
        let avg = |v: &[f64]| -> f64 { v.iter().sum::<f64>() / v.len().max(1) as f64 };
        let pct = |v: &[f64], p: f64| -> f64 {
            if v.is_empty() {
                return 0.0;
            }
            let mut s = v.to_vec();
            s.sort_by(|a, b| a.total_cmp(b));
            let idx = ((s.len() - 1) as f64 * p).round() as usize;
            s[idx]
        };
        let summary = serde_json::json!({
            "steps": self.completed_steps,
            "layer_count": self.layer_count,
            "start_zoom": self.start_zoom,
            "peak_zoom": self.peak_zoom,
            "end_zoom": self.end_zoom,
            "left_rail_renders": left_rail_renders_now.saturating_sub(self.left_rail_renders_at_start),
            "total_shape_line_calls": self.total_shape_line_calls,
            "avg_paint_ms": avg(&self.paint_ms),
            "p50_paint_ms": pct(&self.paint_ms, 0.50),
            "p95_paint_ms": pct(&self.paint_ms, 0.95),
            "max_paint_ms": pct(&self.paint_ms, 1.0),
            "avg_e2e_ms": avg(&self.e2e_ms),
            "p50_e2e_ms": pct(&self.e2e_ms, 0.50),
            "p95_e2e_ms": pct(&self.e2e_ms, 0.95),
            "max_e2e_ms": pct(&self.e2e_ms, 1.0),
            "paint_ms_samples": self.paint_ms,
        });
        if let Some(path) = &self.out_path {
            if let Ok(text) = serde_json::to_string_pretty(&summary) {
                let _ = std::fs::write(path, text);
            }
        }
    }
}

impl CanvasViewportView {
    fn render_tool_button(
        &self,
        id: &'static str,
        tool: CanvasTool,
        icon_path: SharedString,
        tooltip: &'static str,
        p: Palette,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let can_restructure = self.scene.as_ref().is_some_and(|s| s.can_restructure());
        let enabled = !tool.creates() || (self.editable && can_restructure);
        let active = self.tool == tool;
        let icon_color = if !enabled {
            p.text_3
        } else if active {
            p.accent_text
        } else {
            p.text_2
        };
        div()
            .id(id)
            .test_support()
            .map(|d| crate::touch_input::target(d, cx))
            .h(px(28.0))
            .px(px(7.0))
            .gap(px(4.0))
            .rounded(px(6.0))
            .flex()
            .items_center()
            .justify_center()
            .bg(if active { p.accent_soft } else { p.surface })
            .border_1()
            .border_color(if active { p.accent } else { p.surface })
            .when(!enabled, |this| this.opacity(0.45))
            .when(enabled, |this| {
                this.cursor_pointer()
                    .hover(|st| if active { st } else { st.bg(p.surface_2) })
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.set_tool(tool, cx);
                    }))
            })
            .tooltip(move |window, cx| {
                gpui_kit::component::tooltip::Tooltip::new(tooltip).build(window, cx)
            })
            .child(svg().path(icon_path).size(px(14.0)).text_color(icon_color))
            .child(
                div()
                    .text_size(px(10.5))
                    .font_weight(gpui_kit::FontWeight::MEDIUM)
                    .text_color(if active { p.accent_text } else { p.text_3 })
                    .child(tool.shortcut()),
            )
            .into_any_element()
    }
}

#[allow(clippy::too_many_arguments)]
pub fn render_canvas_surface(
    palette: Palette,
    sidebar: SidebarState,
    viewport_w: f32,
    left_rail: &Entity<LeftRailView>,
    viewport: &Entity<CanvasViewportView>,
    inspector: &Entity<InspectorView>,
    color_picker: Option<&Entity<ColorPickerView>>,
    presence: &Entity<PresenceOverlay>,
    cx: &mut Context<CboardApp>,
) -> AnyElement {
    let handles_w =
        (if sidebar.left_open { 5.0 } else { 0.0 }) + (if sidebar.right_open { 5.0 } else { 0.0 });
    let mut eff_left_w = if sidebar.left_open {
        sidebar.left_width
    } else {
        0.0
    };
    let mut eff_right_w = if sidebar.right_open {
        sidebar.right_width
    } else {
        0.0
    };
    if viewport_w > 0.0 && (eff_left_w + eff_right_w) > 0.0 {
        let budget = (viewport_w - handles_w - 160.0).max(0.0);
        let sum = eff_left_w + eff_right_w;
        if sum > budget {
            let scale = budget / sum;
            eff_left_w = (eff_left_w * scale).floor();
            eff_right_w = (eff_right_w * scale).floor();
        }
    }

    let mut left_style = StyleRefinement::default();
    left_style.size.width = Some(px(eff_left_w).into());
    left_style.size.height = Some(relative(1.0).into());
    left_style.flex_shrink = Some(0.0);

    // Cached, so that other people's cursors moving over the canvas do not paint the scene again.
    let mut canvas_style = StyleRefinement::default();
    canvas_style.size.width = Some(relative(1.0).into());
    canvas_style.size.height = Some(relative(1.0).into());

    let mut right_style = StyleRefinement::default();
    right_style.size.width = Some(px(eff_right_w).into());
    right_style.size.height = Some(relative(1.0).into());
    right_style.flex_shrink = Some(0.0);

    div()
        .id("canvas-workspace")
        .key_context("CanvasWorkspace")
        .relative()
        .flex_1()
        .size_full()
        .flex()
        .overflow_hidden()
        .bg(palette.bg_app)
        .when(sidebar.left_open, |this| {
            this.child(AnyView::from(left_rail.clone()).cached(left_style))
                .child(render_resize_handle(palette, ResizeSide::Left, cx))
        })
        .child(
            div()
                .relative()
                .flex_1()
                .min_w(px(160.0))
                .h_full()
                .child(AnyView::from(viewport.clone()).cached(canvas_style))
                .child(presence.clone()),
        )
        .when(sidebar.right_open, |this| {
            this.child(render_resize_handle(palette, ResizeSide::Right, cx))
                .child(AnyView::from(inspector.clone()).cached(right_style))
        })
        .when_some(color_picker, |this, picker| {
            let right_offset = if sidebar.right_open {
                eff_right_w + 14.0
            } else {
                14.0
            };
            this.child(
                div()
                    .absolute()
                    .top(px(54.0))
                    .right(px(right_offset))
                    .child(picker.clone()),
            )
        })
        .into_any_element()
}

fn render_resize_handle(
    palette: Palette,
    side: ResizeSide,
    cx: &mut Context<CboardApp>,
) -> AnyElement {
    let id = match side {
        ResizeSide::Left => "resize-left-rail",
        ResizeSide::Right => "resize-right-rail",
    };
    div()
        .id(id)
        .test_support()
        .w(px(5.0))
        .h_full()
        .flex_none()
        .cursor_col_resize()
        .bg(palette.border)
        .hover(|st| st.bg(palette.accent))
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(move |this, ev: &gpui_kit::MouseDownEvent, _, cx| {
                this.start_sidebar_resize(side, ev.position.x.into(), cx);
            }),
        )
        .into_any_element()
}

pub fn render_layer_row(
    layer: &Layer,
    editable: bool,
    selected: bool,
    has_children: bool,
    collapsed: bool,
    palette: Palette,
    cx: &mut Context<LeftRailView>,
) -> AnyElement {
    let id = layer.node.id.clone();
    let ctx_id = layer.node.id.clone();
    let ctx_name = layer.name();
    let toggle_id = layer.node.id.clone();
    let indent = 6.0 + (layer.depth.min(6) as f32) * 14.0;
    let icon_color = if selected {
        palette.accent_text
    } else {
        palette.text_3
    };
    let row_group = SharedString::from(format!("layer-group-{}", layer.node.id));
    let buttons = if editable {
        layer_flags::row_buttons(palette, layer, row_group.clone(), cx)
    } else {
        Vec::new()
    };
    div()
        .id(format!("layer-row-{}", layer.node.id))
        .test_support()
        .group(row_group)
        .h(px(28.0))
        .w_full()
        .pl(px(indent))
        .pr(px(8.0))
        .rounded(px(5.0))
        .cursor_pointer()
        .bg(if selected {
            palette.accent_soft
        } else {
            palette.surface_sidebar
        })
        .hover(|st| {
            if selected {
                st
            } else {
                st.bg(palette.surface_2)
            }
        })
        .flex()
        .items_center()
        .gap(px(4.0))
        .on_mouse_down(
            MouseButton::Left,
            cx.listener({
                let (id, name) = (ctx_id.clone(), ctx_name.clone());
                move |this, ev: &MouseDownEvent, _, cx| {
                    this.start_press(
                        RailContextTarget::Layer {
                            id: id.clone(),
                            current_name: name.clone(),
                        },
                        ev.position,
                        cx,
                    );
                }
            }),
        )
        .on_mouse_down(
            MouseButton::Right,
            cx.listener(move |this, ev: &MouseDownEvent, _, cx| {
                if !this.editable {
                    return;
                }
                cx.stop_propagation();
                if !this.selected_layers.iter().any(|s| s == &ctx_id) {
                    this.selected_layers = vec![ctx_id.clone()];
                    cx.emit(LeftRailEvent::SelectLayers(vec![ctx_id.clone()]));
                }
                this.context_menu = Some(RailContextMenu {
                    target: RailContextTarget::Layer {
                        id: ctx_id.clone(),
                        current_name: ctx_name.clone(),
                    },
                    position: ev.position,
                });
                cx.notify();
            }),
        )
        .on_click(cx.listener(move |this, ev: &gpui_kit::ClickEvent, _, cx| {
            if this.suppress_click {
                return;
            }
            this.context_menu = None;
            if ev.click_count() >= 2 {
                this.selected_layers = vec![id.clone()];
                cx.notify();
                cx.emit(LeftRailEvent::ZoomToLayer(id.clone()));
                return;
            }
            if ev.modifiers().shift {
                if let Some(pos) = this.selected_layers.iter().position(|x| x == &id) {
                    this.selected_layers.remove(pos);
                } else {
                    this.selected_layers.push(id.clone());
                }
                let next = this.selected_layers.clone();
                cx.notify();
                cx.emit(LeftRailEvent::SelectLayers(next));
                return;
            }
            this.selected_layers = vec![id.clone()];
            cx.notify();
            cx.emit(LeftRailEvent::SelectLayers(vec![id.clone()]));
        }))
        .child(if has_children {
            let chevron_path = if collapsed {
                ExtraIcon::ChevronRight.path()
            } else {
                ExtraIcon::ChevronDown.path()
            };
            div()
                .id(format!("layer-toggle-{}", layer.node.id))
                .test_support()
                .size(px(16.0))
                .flex_none()
                .rounded(px(3.0))
                .flex()
                .items_center()
                .justify_center()
                .cursor_pointer()
                .hover(|st| st.bg(palette.surface_3))
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_click(cx.listener(move |this, _, _, cx| {
                    cx.stop_propagation();
                    this.toggle_layer_collapsed(&toggle_id, cx);
                }))
                .child(
                    svg()
                        .path(chevron_path)
                        .size(px(12.0))
                        .text_color(icon_color),
                )
                .into_any_element()
        } else {
            div().w(px(16.0)).h(px(16.0)).flex_none().into_any_element()
        })
        .child(
            components::mark(layer, palette.accent)
                .unwrap_or_else(|| shape_icon(layer.shape, icon_color)),
        )
        .child(
            div()
                .flex_1()
                .when(layer.hidden, |this| this.opacity(0.45))
                .min_w_0()
                .text_size(px(12.5))
                .text_color(if selected {
                    palette.accent_text
                } else if layer.world.is_none() {
                    palette.text_3
                } else {
                    palette.text
                })
                .truncate()
                .child(layer.name()),
        )
        .children(buttons)
        .into_any_element()
}

pub(crate) fn shape_icon(shape: Shape, color: Hsla) -> AnyElement {
    let path = match shape {
        Shape::Frame => IconName::Frame.path(),
        Shape::Rect => IconName::Square.path(),
        Shape::Ellipse => gpui_kit::assets::IconName::Circle.path(),
        Shape::Text => gpui_kit::assets::IconName::Type.path(),
        Shape::Icon => gpui_kit::assets::IconName::Shapes.path(),
        Shape::Other => gpui_kit::assets::IconName::Layers.path(),
    };
    svg()
        .path(path)
        .flex_shrink_0()
        .size(px(13.0))
        .text_color(color)
        .into_any_element()
}

#[derive(Clone, Copy)]
enum DragOverlay {
    Create(CanvasTool, Aabb),
    Marquee(Aabb),
}

#[allow(clippy::too_many_arguments)]
fn paint_scene_canvas(
    vp: Bounds<Pixels>,
    palette: Palette,
    is_dark: bool,
    scene: Option<&DesignScene>,
    scene_gen: u64,
    selected_ids: &[String],
    preview_boxes: &HashMap<String, Aabb>,
    preview_color: Option<&(String, ColorTarget, PaintColor)>,
    guides: &[SnapGuide],
    gaps: &[GapGuide],
    distances: &measure::Shown,
    editing_node_id: Option<&str>,
    drag_overlay: Option<DragOverlay>,
    resizable: bool,
    camera: Camera,
    text_cache: &mut TextShapeCache,
    shape_calls: &mut usize,
    window: &mut Window,
    cx: &mut gpui_kit::App,
) {
    let font_family = Theme::global(cx).font_family.clone();
    text_cache.sync_context(scene_gen, &font_family);

    window.with_content_mask(Some(ContentMask { bounds: vp }), |window| {
        window.paint_quad(fill(vp, palette.bg_app));
        paint_dot_grid(vp, camera, palette, window);

        let Some(scene) = scene else {
            return;
        };

        let view_w: f64 = f32::from(vp.size.width).into();
        let view_h: f64 = f32::from(vp.size.height).into();
        let view_world = camera.viewport(view_w, view_h);
        let origin_x: f64 = f32::from(vp.origin.x).into();
        let origin_y: f64 = f32::from(vp.origin.y).into();

        let has_previews = !preview_boxes.is_empty();
        let mut to_paint: Vec<(i64, String, Aabb)> = Vec::new();
        let mut seen_paint: std::collections::HashSet<String> = std::collections::HashSet::new();
        for item in scene.index.visible(&view_world) {
            if seen_paint.insert(item.id.clone()) {
                let world_box = if has_previews {
                    preview_boxes.get(&item.id).copied().unwrap_or(item.bounds)
                } else {
                    item.bounds
                };
                to_paint.push((item.z, item.id.clone(), world_box));
            }
        }
        if has_previews {
            for (id, &pb) in preview_boxes {
                if pb.intersects(&view_world) && seen_paint.insert(id.clone()) {
                    if let Some(z) = scene.layer_index(id) {
                        to_paint.push((z as i64, id.clone(), pb));
                    }
                }
            }
            to_paint.sort_unstable_by_key(|(z, _, _)| *z);
        }
        for (z, id, world_box) in to_paint {
            // A layer being dragged along with its frame is drawn from the previews.
            let Some(layer) = scene.get(&id).filter(|l| !l.hidden) else {
                continue;
            };
            let color_override = preview_color
                .filter(|(nid, _, _)| nid == &id)
                .map(|(_, target, paint)| (*target, *paint));
            let skip_text = editing_node_id == Some(id.as_str());
            paint_layer(
                layer,
                z as u32,
                &world_box,
                color_override,
                origin_x,
                origin_y,
                camera,
                scene.on_a_surface(&layer.node.id),
                is_dark,
                palette,
                scene_gen,
                skip_text,
                &font_family,
                text_cache,
                shape_calls,
                window,
                cx,
            );
            if layer.shape == Shape::Frame {
                let preview = color_override
                    .filter(|(target, _)| *target == ColorTarget::Grid)
                    .map(|(_, paint)| paint);
                columns::paint(layer, &world_box, vp, camera, palette, window);
                grid::paint(layer, &world_box, preview, vp, camera, palette, window);
            }
        }

        let outline = |id: &str| {
            let layer = scene.get(id).filter(|l| !l.hidden)?;
            preview_boxes.get(id).copied().or(layer.world)
        };
        if let [id] = selected_ids {
            if let Some(sel_box) = outline(id) {
                let handles = resizable && scene.is_pickable(id);
                paint_selection_box(
                    sel_box, origin_x, origin_y, camera, palette, handles, window,
                );
            }
        } else if selected_ids.len() > 1 {
            let mut union: Option<Aabb> = None;
            for id in selected_ids {
                if let Some(b) = outline(id) {
                    paint_selection_box(b, origin_x, origin_y, camera, palette, false, window);
                    union = aabb_union(union.into_iter().chain([b]));
                }
            }
            if let Some(ub) = union {
                paint_selection_box(ub, origin_x, origin_y, camera, palette, false, window);
            }
        }

        links::paint(
            scene,
            selected_ids,
            preview_boxes,
            origin_x,
            origin_y,
            camera,
            palette,
            window,
        );

        if let Some(overlay) = drag_overlay {
            paint_drag_overlay(overlay, origin_x, origin_y, camera, palette, window);
        }

        spacing::paint_gaps(gaps, origin_x, origin_y, camera, palette, window);

        if !guides.is_empty() {
            paint_snap_guides(guides, origin_x, origin_y, camera, palette, window);
        }

        measure::paint(distances, origin_x, origin_y, camera, palette, window, cx);
    });
}

/// The insertion line of a stack, drawn as a guide.
fn line_guide(line: Aabb) -> SnapGuide {
    let upright = line.width() <= line.height();
    SnapGuide {
        axis: if upright { Axis::X } else { Axis::Y },
        at: if upright { line.min.x } else { line.min.y },
        start: if upright { line.min.y } else { line.min.x },
        end: if upright { line.max.y } else { line.max.x },
        kind: SnapKind::Edge,
    }
}

fn default_shape_paint(shape: Shape, is_dark: bool) -> (Hsla, Option<Hsla>) {
    match shape {
        Shape::Frame => (
            if is_dark {
                rgba(0x2727_2cff).into()
            } else {
                rgba(0xffff_ffff).into()
            },
            Some(if is_dark {
                rgba(0x5252_5bff).into()
            } else {
                rgba(0x94a3_b8ff).into()
            }),
        ),
        Shape::Rect => (rgba(0xbfdb_feff).into(), None),
        Shape::Ellipse => (rgba(0xbbf7_d0ff).into(), None),
        Shape::Icon | Shape::Text | Shape::Other => (rgba(0x0000_0000).into(), None),
    }
}

/// The colour of an icon's lines; `None` when it draws none.
fn icon_ink(
    layer: &Layer,
    stroke: PaintColor,
    in_frame: bool,
    is_dark: bool,
    palette: Palette,
) -> Option<Rgba> {
    if layer.style.stroke_width <= 0.0 {
        return None;
    }
    match stroke {
        PaintColor::None => None,
        PaintColor::Fixed(c) => Some(c),
        PaintColor::Default => Some(default_text_ink(is_dark, in_frame, palette).into()),
    }
}

fn default_text_ink(is_dark: bool, in_frame: bool, palette: Palette) -> Hsla {
    if is_dark && !in_frame {
        palette.text
    } else if is_dark {
        hex(0xf2f2f5)
    } else {
        hex(0x0f172a)
    }
}

/// Colour a single layer shows at `world` (stroke band, text ink or fill, with layer opacity), or
/// `None` when the point is outside the shape or the layer paints nothing there.
/// Shortcuts: text samples its ink anywhere in its box, and rounded-rect corners count as inside.
fn layer_color_at(
    layer: &Layer,
    world: Point,
    zoom: f64,
    in_frame: bool,
    is_dark: bool,
    palette: Palette,
) -> Option<Rgba> {
    let opacity = layer.style.opacity;
    let bx = layer.world?;
    if opacity <= 0.0 {
        return None;
    }
    let (w, h) = (bx.width(), bx.height());
    // Mirror `paint_layer`: shapes it culls draw nothing, so there is nothing to sample.
    if should_cull_tiny_shape((w * zoom) as f32, (h * zoom) as f32) {
        return None;
    }
    let inside = |inset: f64| -> bool {
        if layer.shape == Shape::Ellipse {
            let (rx, ry) = (w * 0.5 - inset, h * 0.5 - inset);
            if rx <= 0.0 || ry <= 0.0 {
                return false;
            }
            let dx = (world.x - (bx.min.x + w * 0.5)) / rx;
            let dy = (world.y - (bx.min.y + h * 0.5)) / ry;
            dx * dx + dy * dy <= 1.0
        } else {
            world.x >= bx.min.x + inset
                && world.x <= bx.max.x - inset
                && world.y >= bx.min.y + inset
                && world.y <= bx.max.y - inset
        }
    };
    if !inside(0.0) {
        return None;
    }
    let with_opacity = |mut c: Rgba| {
        c.a *= opacity;
        c
    };
    // Like text, an icon gives its ink anywhere in its box.
    if layer.shape == Shape::Icon {
        return icon_ink(layer, layer.style.stroke, in_frame, is_dark, palette).map(with_opacity);
    }
    let (default_fill, default_stroke) = default_shape_paint(layer.shape, is_dark);
    // Strokes paint at least 1 screen px wide.
    let stroke_width = if layer.style.stroke_width > 0.0 {
        (f64::from(layer.style.stroke_width) * zoom).max(1.0) / zoom
    } else {
        0.0
    };
    if stroke_width > 0.0 && !inside(stroke_width) {
        let stroke = match layer.style.stroke {
            PaintColor::Fixed(c) => Some(c),
            PaintColor::None => None,
            PaintColor::Default => default_stroke.map(Rgba::from),
        };
        if let Some(c) = stroke {
            return Some(with_opacity(c));
        }
    }
    if layer.shape == Shape::Text {
        if layer.node.text.is_empty() {
            return None;
        }
        let raw_font_px = layer.style.font_size * zoom as f32;
        match classify_text_lod(
            raw_font_px,
            ((w * zoom) as f32).max(1.0),
            ((h * zoom) as f32).max(1.0),
        ) {
            TextLod::Skip => return None,
            // Glyph widths need shaping, but the line count bounds the ink vertically.
            TextLod::Shaped { .. } => {
                let lines = layer.node.text.split('\n').count() as f64;
                if world.y > bx.min.y + lines * f64::from(layer.style.font_size) * 1.25 {
                    return None;
                }
            }
            TextLod::PlaceholderBar => {}
        }
        let ink = match layer.style.fill {
            PaintColor::Fixed(c) => c,
            PaintColor::None | PaintColor::Default => {
                Rgba::from(default_text_ink(is_dark, in_frame, palette))
            }
        };
        return Some(with_opacity(ink));
    }
    let fill = match layer.style.fill {
        PaintColor::Fixed(c) => c,
        PaintColor::None => return None,
        PaintColor::Default => Rgba::from(default_fill),
    };
    (fill.a > 0.0).then(|| with_opacity(fill))
}

/// Eyedropper sampling: layers under `world` composited front to back over the canvas
/// background, so the result is what the user sees at that point. Opaque when the background is.
pub fn sample_visible_color(
    scene: Option<&DesignScene>,
    world: Point,
    zoom: f64,
    is_dark: bool,
    palette: Palette,
) -> Rgba {
    let bg = Rgba::from(palette.bg_app);
    let Some(scene) = scene else {
        return bg;
    };
    let (mut r, mut g, mut b, mut a) = (0.0f32, 0.0f32, 0.0f32, 0.0f32);
    for layer in scene.hits_at(world) {
        let in_frame = scene.on_a_surface(&layer.node.id);
        let Some(c) = layer_color_at(layer, world, zoom, in_frame, is_dark, palette) else {
            continue;
        };
        let k = c.a * (1.0 - a);
        r += c.r * k;
        g += c.g * k;
        b += c.b * k;
        a += k;
        if a >= 0.9999 {
            break;
        }
    }
    let k = (1.0 - a) * bg.a;
    Rgba {
        r: (r + bg.r * k).clamp(0.0, 1.0),
        g: (g + bg.g * k).clamp(0.0, 1.0),
        b: (b + bg.b * k).clamp(0.0, 1.0),
        a: (a + k).clamp(0.0, 1.0),
    }
}

fn dot_grid_params(camera: Camera, view_w: f64, view_h: f64) -> Option<(f64, i64, i64, i64, i64)> {
    let mut step_world = dot_grid_world_step(camera.zoom())?;
    let world_box = camera.viewport(view_w, view_h);
    loop {
        let x0 = (world_box.min.x / step_world).floor() as i64;
        let x1 = (world_box.max.x / step_world).ceil() as i64;
        let y0 = (world_box.min.y / step_world).floor() as i64;
        let y1 = (world_box.max.y / step_world).ceil() as i64;
        let count = x1
            .saturating_sub(x0)
            .saturating_add(1)
            .saturating_mul(y1.saturating_sub(y0).saturating_add(1));
        if count <= MAX_DOT_GRID_COUNT {
            return Some((step_world, x0, x1, y0, y1));
        }
        if step_world >= 8192.0 {
            return None;
        }
        step_world *= 2.0;
    }
}

fn paint_dot_grid(vp: Bounds<Pixels>, camera: Camera, palette: Palette, window: &mut Window) {
    let view_w: f64 = f32::from(vp.size.width).into();
    let view_h: f64 = f32::from(vp.size.height).into();
    let Some((step_world, x0, x1, y0, y1)) = dot_grid_params(camera, view_w, view_h) else {
        return;
    };

    let ox: f64 = f32::from(vp.origin.x).into();
    let oy: f64 = f32::from(vp.origin.y).into();
    let mut dot_color = palette.border_strong;
    dot_color.a = 0.55;

    for gx in x0..=x1 {
        for gy in y0..=y1 {
            let sp =
                camera.world_to_screen(Point::new(gx as f64 * step_world, gy as f64 * step_world));
            let b = bounds(
                point(px((ox + sp.x) as f32 - 0.75), px((oy + sp.y) as f32 - 0.75)),
                size(px(1.5), px(1.5)),
            );
            window.paint_quad(fill(b, dot_color));
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn paint_layer(
    layer: &Layer,
    layer_idx: u32,
    world_box: &Aabb,
    color_override: Option<(ColorTarget, PaintColor)>,
    ox: f64,
    oy: f64,
    camera: Camera,
    in_frame: bool,
    is_dark: bool,
    palette: Palette,
    scene_gen: u64,
    skip_text: bool,
    font_family: &SharedString,
    text_cache: &mut TextShapeCache,
    shape_calls: &mut usize,
    window: &mut Window,
    cx: &mut gpui_kit::App,
) {
    let opacity = layer.style.opacity;
    if opacity <= 0.0 {
        return;
    }
    let z = camera.zoom();
    let raw_w = (world_box.width() * z) as f32;
    let raw_h = (world_box.height() * z) as f32;
    if should_cull_tiny_shape(raw_w, raw_h) {
        return;
    }

    let sp = camera.world_to_screen(world_box.min);
    let sx = (ox + sp.x) as f32;
    let sy = (oy + sp.y) as f32;
    let sw = raw_w.max(1.0);
    let sh = raw_h.max(1.0);
    let node_bounds = bounds(point(px(sx), px(sy)), size(px(sw), px(sh)));
    let radius = layer.style.radius * (z as f32);

    let effective_fill = match color_override {
        Some((ColorTarget::Fill, p)) => p,
        _ => layer.style.fill,
    };
    let effective_stroke = match color_override {
        Some((ColorTarget::Stroke, p)) => p,
        _ => layer.style.stroke,
    };

    let (default_fill, default_stroke) = default_shape_paint(layer.shape, is_dark);

    let mut fill_color: Hsla = match effective_fill {
        PaintColor::None => rgba(0x0000_0000).into(),
        PaintColor::Fixed(c) => Hsla::from(c),
        PaintColor::Default => default_fill,
    };
    fill_color.a *= opacity;

    let stroke_px = if layer.style.stroke_width > 0.0 {
        (layer.style.stroke_width * z as f32).max(1.0)
    } else {
        0.0
    };
    let stroke_color: Option<Hsla> = if stroke_px <= 0.0 {
        None
    } else {
        match effective_stroke {
            PaintColor::None => None,
            PaintColor::Fixed(c) => {
                let mut hs = Hsla::from(c);
                hs.a *= opacity;
                Some(hs)
            }
            PaintColor::Default => default_stroke.map(|mut c| {
                c.a *= opacity;
                c
            }),
        }
    };

    match layer.shape {
        Shape::Icon => {
            let ink = icon_ink(layer, effective_stroke, in_frame, is_dark, palette);
            if let (Some(name), Some(c)) = (cboard_export::canvas::icon_of(&layer.node.meta), ink) {
                let mut c = Hsla::from(c);
                c.a *= opacity;
                icons::paint(name, node_bounds, c, layer.style.stroke_width, window, cx);
            }
        }
        Shape::Ellipse => {
            if should_use_ellipse_path(sw, sh) {
                paint_ellipse(node_bounds, fill_color, stroke_color, stroke_px, window);
            } else {
                let mut quad = fill(node_bounds, fill_color).corner_radii(px(sw.min(sh) * 0.5));
                if let Some(sc) = stroke_color {
                    quad.border_widths = px(stroke_px).into();
                    quad.border_color = sc;
                }
                window.paint_quad(quad);
            }
        }
        Shape::Text => {
            if let Some(sc) = stroke_color {
                let mut q = fill(node_bounds, rgba(0x0000_0000));
                q.border_widths = px(stroke_px).into();
                q.border_color = sc;
                window.paint_quad(q);
            }
        }
        Shape::Frame | Shape::Rect | Shape::Other => {
            let clamped_r = radius.min(sw * 0.5).min(sh * 0.5);
            let mut quad = fill(node_bounds, fill_color).corner_radii(px(clamped_r));
            if let Some(sc) = stroke_color {
                quad.border_widths = px(stroke_px).into();
                quad.border_color = sc;
            }
            window.paint_quad(quad);
        }
    }

    if layer.shape == Shape::Frame
        && !layer.style.frame_title.is_empty()
        && sw >= FRAME_TITLE_MIN_WIDTH_PX
    {
        let title_color = palette.text_2;
        let font_px = quantize_font_px((12.0 * z as f32).clamp(8.0, 16.0));
        let text_size = px(font_px);
        let line_h = px(font_px * 1.25);
        let key = ShapedLineKey {
            scene_gen,
            layer_idx,
            line_idx: u16::MAX,
            font_half_px: (font_px * 2.0).round() as u16,
            color_rgba: hsla_to_rgba_u32(title_color),
        };
        let shaped = text_cache.get_or_shape(key, shape_calls, || {
            let title = &layer.style.frame_title;
            let run = TextRun {
                len: title.len(),
                font: font(font_family.clone()),
                color: title_color,
                background_color: None,
                underline: None,
                strikethrough: None,
            };
            window.text_system().shape_line(
                SharedString::from(title.clone()),
                text_size,
                &[run],
                None,
            )
        });
        let title_y = sy - f32::from(line_h) - 2.0;
        let clip = bounds(
            point(px(sx), px(title_y - 2.0)),
            size(px(sw.max(24.0)), px(f32::from(line_h) + 4.0)),
        );
        window.with_content_mask(Some(ContentMask { bounds: clip }), |window| {
            let _ = shaped.paint(
                point(px(sx), px(title_y)),
                line_h,
                TextAlign::Left,
                None,
                window,
                cx,
            );
        });
    }

    if let Some(words) = components::broken(layer) {
        let mut quad = fill(node_bounds, palette.surface_2).corner_radii(px(4.0));
        quad.border_widths = px(1.0).into();
        quad.border_color = palette.border_strong;
        window.paint_quad(quad);
        let key = ShapedLineKey {
            scene_gen,
            layer_idx,
            line_idx: u16::MAX - 1,
            font_half_px: 24,
            color_rgba: hsla_to_rgba_u32(palette.text_2),
        };
        let shaped = text_cache.get_or_shape(key, shape_calls, || {
            let run = TextRun {
                len: words.len(),
                font: font(font_family.clone()),
                color: palette.text_2,
                background_color: None,
                underline: None,
                strikethrough: None,
            };
            window
                .text_system()
                .shape_line(words.into(), px(12.0), &[run], None)
        });
        window.with_content_mask(
            Some(ContentMask {
                bounds: node_bounds,
            }),
            |window| {
                let at = point(px(sx + 8.0), px(sy + 8.0));
                let _ = shaped.paint(at, px(15.0), TextAlign::Left, None, window, cx);
            },
        );
    }

    if !skip_text && layer.shape == Shape::Text && !layer.node.text.is_empty() {
        let default_ink = default_text_ink(is_dark, in_frame, palette);
        let mut ink: Hsla = match effective_fill {
            PaintColor::Fixed(c) => Hsla::from(c),
            PaintColor::None | PaintColor::Default => default_ink,
        };
        ink.a *= opacity;

        let raw_font_px = layer.style.font_size * z as f32;
        match classify_text_lod(raw_font_px, sw, sh) {
            TextLod::Skip => {}
            TextLod::PlaceholderBar => {
                let mut bar_color = ink;
                bar_color.a *= 0.35;
                if bar_color.a > 0.01 {
                    let bar_h = raw_font_px.clamp(1.5, 3.0).min(sh);
                    let bar_w = (sw * 0.72).clamp(2.0, sw);
                    let bar_bounds = bounds(
                        point(px(sx), px(sy + (sh - bar_h) * 0.5)),
                        size(px(bar_w), px(bar_h)),
                    );
                    window.paint_quad(fill(bar_bounds, bar_color).corner_radii(px(bar_h * 0.5)));
                }
            }
            TextLod::Shaped { quantized_half_px } => {
                let font_px = f32::from(quantized_half_px) * 0.5;
                let text_size = px(font_px);
                let line_h = px(font_px * 1.25);
                let line_h_f32 = f32::from(line_h);
                let color_rgba = hsla_to_rgba_u32(ink);
                let mut y_cursor = sy;
                let y_limit = sy + sh;
                window.with_content_mask(
                    Some(ContentMask {
                        bounds: node_bounds,
                    }),
                    |window| {
                        for (line_idx, raw_line) in layer.node.text.split('\n').enumerate() {
                            if y_cursor >= y_limit {
                                break;
                            }
                            let line = raw_line.trim_end_matches('\r');
                            if !line.is_empty() {
                                let shaped = if let Ok(line_u16) = u16::try_from(line_idx) {
                                    let key = ShapedLineKey {
                                        scene_gen,
                                        layer_idx,
                                        line_idx: line_u16,
                                        font_half_px: quantized_half_px,
                                        color_rgba,
                                    };
                                    text_cache.get_or_shape(key, shape_calls, || {
                                        let run = TextRun {
                                            len: line.len(),
                                            font: font(font_family.clone()),
                                            color: ink,
                                            background_color: None,
                                            underline: None,
                                            strikethrough: None,
                                        };
                                        window.text_system().shape_line(
                                            SharedString::from(line.to_owned()),
                                            text_size,
                                            &[run],
                                            None,
                                        )
                                    })
                                } else {
                                    *shape_calls += 1;
                                    let run = TextRun {
                                        len: line.len(),
                                        font: font(font_family.clone()),
                                        color: ink,
                                        background_color: None,
                                        underline: None,
                                        strikethrough: None,
                                    };
                                    window.text_system().shape_line(
                                        SharedString::from(line.to_owned()),
                                        text_size,
                                        &[run],
                                        None,
                                    )
                                };
                                let _ = shaped.paint(
                                    point(px(sx), px(y_cursor)),
                                    line_h,
                                    TextAlign::Left,
                                    None,
                                    window,
                                    cx,
                                );
                            }
                            y_cursor += line_h_f32;
                        }
                    },
                );
            }
        }
    }
}

fn paint_ellipse(
    b: Bounds<Pixels>,
    fill_color: Hsla,
    stroke_color: Option<Hsla>,
    stroke_px: f32,
    window: &mut Window,
) {
    let rx = f32::from(b.size.width) * 0.5;
    let ry = f32::from(b.size.height) * 0.5;
    let cx_p = f32::from(b.origin.x) + rx;
    let cy_p = f32::from(b.origin.y) + ry;
    const K: f32 = 0.552_284_8;

    let build_ellipse = |mut pb: PathBuilder| -> Option<gpui_kit::Path> {
        pb.move_to(point(px(cx_p + rx), px(cy_p)));
        pb.cubic_bezier_to(
            point(px(cx_p), px(cy_p + ry)),
            point(px(cx_p + rx), px(cy_p + ry * K)),
            point(px(cx_p + rx * K), px(cy_p + ry)),
        );
        pb.cubic_bezier_to(
            point(px(cx_p - rx), px(cy_p)),
            point(px(cx_p - rx * K), px(cy_p + ry)),
            point(px(cx_p - rx), px(cy_p + ry * K)),
        );
        pb.cubic_bezier_to(
            point(px(cx_p), px(cy_p - ry)),
            point(px(cx_p - rx), px(cy_p - ry * K)),
            point(px(cx_p - rx * K), px(cy_p - ry)),
        );
        pb.cubic_bezier_to(
            point(px(cx_p + rx), px(cy_p)),
            point(px(cx_p + rx * K), px(cy_p - ry)),
            point(px(cx_p + rx), px(cy_p - ry * K)),
        );
        pb.close();
        pb.build().ok()
    };

    if fill_color.a > 0.0 {
        if let Some(path) = build_ellipse(PathBuilder::fill()) {
            window.paint_path(path, fill_color);
        }
    }
    if let Some(sc) = stroke_color {
        if sc.a > 0.0 {
            if let Some(path) = build_ellipse(PathBuilder::stroke(px(stroke_px.max(1.0)))) {
                window.paint_path(path, sc);
            }
        }
    }
}

fn paint_selection_box(
    sel_box: Aabb,
    ox: f64,
    oy: f64,
    camera: Camera,
    palette: Palette,
    show_handles: bool,
    window: &mut Window,
) {
    let z = camera.zoom();
    let p = camera.world_to_screen(sel_box.min);
    let b = bounds(
        point(px((ox + p.x) as f32), px((oy + p.y) as f32)),
        size(
            px((sel_box.width() * z).max(1.0) as f32),
            px((sel_box.height() * z).max(1.0) as f32),
        ),
    );
    let mut outline = fill(b, rgba(0x0000_0000));
    outline.border_widths = px(1.5).into();
    outline.border_color = palette.accent;
    window.paint_quad(outline);

    if !show_handles {
        return;
    }

    let handle_half = 4.0f32;
    let white: Hsla = rgba(0xffff_ffff).into();
    for hd in HANDLES {
        let hp = camera.world_to_screen(handle_point(&sel_box, hd));
        let hx = (ox + hp.x) as f32 - handle_half;
        let hy = (oy + hp.y) as f32 - handle_half;
        let hb = bounds(
            point(px(hx), px(hy)),
            size(px(handle_half * 2.0), px(handle_half * 2.0)),
        );
        let mut hq = fill(hb, white);
        hq.border_widths = px(1.5).into();
        hq.border_color = palette.accent;
        window.paint_quad(hq);
    }
}

fn paint_drag_overlay(
    overlay: DragOverlay,
    ox: f64,
    oy: f64,
    camera: Camera,
    palette: Palette,
    window: &mut Window,
) {
    let z = camera.zoom();
    let rect = match overlay {
        DragOverlay::Create(_, b) | DragOverlay::Marquee(b) => b,
    };
    let sp = camera.world_to_screen(rect.min);
    let sw = (rect.width() * z).max(1.0) as f32;
    let sh = (rect.height() * z).max(1.0) as f32;
    let b = bounds(
        point(px((ox + sp.x) as f32), px((oy + sp.y) as f32)),
        size(px(sw), px(sh)),
    );
    let mut fill_col = palette.accent;
    fill_col.a = 0.14;
    match overlay {
        DragOverlay::Create(CanvasTool::Ellipse, _) => {
            paint_ellipse(b, fill_col, Some(palette.accent), 1.5, window);
        }
        _ => {
            let mut quad = fill(b, fill_col);
            quad.border_widths = px(1.5).into();
            quad.border_color = palette.accent;
            window.paint_quad(quad);
        }
    }
}

fn paint_snap_guides(
    guides: &[SnapGuide],
    ox: f64,
    oy: f64,
    camera: Camera,
    palette: Palette,
    window: &mut Window,
) {
    let mut color = palette.accent;
    color.a = 0.95;
    for g in guides {
        match g.axis {
            Axis::X => {
                let p0 = camera.world_to_screen(Point::new(g.at, g.start));
                let p1 = camera.world_to_screen(Point::new(g.at, g.end));
                let x = (ox + p0.x) as f32;
                let y0 = (oy + p0.y.min(p1.y)) as f32;
                let y1 = (oy + p0.y.max(p1.y)) as f32;
                let line_b = bounds(
                    point(px(x - 0.5), px(y0)),
                    size(px(1.0), px((y1 - y0).max(1.0))),
                );
                window.paint_quad(fill(line_b, color));
                for ty in [y0, y1] {
                    window.paint_quad(fill(
                        bounds(point(px(x - 2.5), px(ty - 0.5)), size(px(5.0), px(1.0))),
                        color,
                    ));
                }
                if g.kind == SnapKind::Center {
                    let mid_y = (y0 + y1) * 0.5;
                    window.paint_quad(fill(
                        bounds(point(px(x - 2.5), px(mid_y - 2.5)), size(px(5.0), px(5.0))),
                        color,
                    ));
                }
            }
            Axis::Y => {
                let p0 = camera.world_to_screen(Point::new(g.start, g.at));
                let p1 = camera.world_to_screen(Point::new(g.end, g.at));
                let y = (oy + p0.y) as f32;
                let x0 = (ox + p0.x.min(p1.x)) as f32;
                let x1 = (ox + p0.x.max(p1.x)) as f32;
                let line_b = bounds(
                    point(px(x0), px(y - 0.5)),
                    size(px((x1 - x0).max(1.0)), px(1.0)),
                );
                window.paint_quad(fill(line_b, color));
                for tx in [x0, x1] {
                    window.paint_quad(fill(
                        bounds(point(px(tx - 0.5), px(y - 2.5)), size(px(1.0), px(5.0))),
                        color,
                    ));
                }
                if g.kind == SnapKind::Center {
                    let mid_x = (x0 + x1) * 0.5;
                    window.paint_quad(fill(
                        bounds(point(px(mid_x - 2.5), px(y - 2.5)), size(px(5.0), px(5.0))),
                        color,
                    ));
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scene::SceneNode;
    use serde_json::json;

    fn node(
        id: &str,
        kind: &str,
        parent: &str,
        position: i64,
        meta: serde_json::Value,
    ) -> SceneNode {
        SceneNode {
            id: id.into(),
            kind: kind.into(),
            parent: Some(parent.into()),
            position,
            title: String::new(),
            text: String::new(),
            meta,
        }
    }

    fn sample(scene: &DesignScene, x: f64, y: f64) -> String {
        let pal = palette(AppThemeMode::AshDark);
        rgba_to_hex(sample_visible_color(
            Some(scene),
            Point::new(x, y),
            1.0,
            true,
            pal,
        ))
    }

    #[test]
    fn eyedropper_samples_topmost_visible_color_with_fallbacks() {
        let nodes = vec![
            node(
                "frame",
                "Frame",
                "page",
                0,
                json!({"x": 0.0, "y": 0.0, "w": 400.0, "h": 300.0}),
            ),
            node(
                "card",
                "VectorPath",
                "frame",
                0,
                json!({"x": 10.0, "y": 10.0, "w": 100.0, "h": 100.0, "fill": "#3b82f6",
                       "stroke": "#ef4444", "stroke_width": 4.0}),
            ),
            node(
                "dot",
                "VectorPath",
                "frame",
                1,
                json!({"shape": "ellipse", "x": 200.0, "y": 10.0, "w": 100.0, "h": 100.0,
                       "fill": "#22c55e"}),
            ),
            node(
                "ghost",
                "VectorPath",
                "frame",
                2,
                json!({"x": 10.0, "y": 150.0, "w": 100.0, "h": 100.0, "fill": "none"}),
            ),
        ];
        let scene = DesignScene::from_nodes("page", false, &nodes);
        let pal = palette(AppThemeMode::AshDark);

        assert_eq!(sample(&scene, 60.0, 60.0), "#3b82f6", "fixed fill is exact");
        assert_eq!(
            sample(&scene, 11.0, 60.0),
            "#ef4444",
            "stroke band wins at the edge"
        );
        assert_eq!(sample(&scene, 250.0, 60.0), "#22c55e");
        // Bounding-box corner of the ellipse is outside it, so the frame's default fill shows.
        let frame_fill = rgba_to_hex(Rgba::from(default_shape_paint(Shape::Frame, true).0));
        assert_eq!(sample(&scene, 201.0, 11.0), frame_fill);
        // A fill:none layer is transparent; the frame beneath is what is visible.
        assert_eq!(sample(&scene, 60.0, 200.0), frame_fill);
        // Outside every layer: canvas background.
        assert_eq!(
            sample(&scene, 900.0, 900.0),
            rgba_to_hex(Rgba::from(pal.bg_app))
        );
        assert_eq!(
            rgba_to_hex(sample_visible_color(
                None,
                Point::new(0.0, 0.0),
                1.0,
                true,
                pal
            )),
            rgba_to_hex(Rgba::from(pal.bg_app))
        );
    }

    #[test]
    fn eyedropper_mirrors_renderer_culling_min_stroke_and_text_extent() {
        let pal = palette(AppThemeMode::AshDark);
        let hex_at = |scene: &DesignScene, x: f64, y: f64, zoom: f64| {
            rgba_to_hex(sample_visible_color(
                Some(scene),
                Point::new(x, y),
                zoom,
                true,
                pal,
            ))
        };
        let bg = rgba_to_hex(Rgba::from(pal.bg_app));

        // Sub-pixel shapes are culled by the painter, so they show the background.
        let tiny = DesignScene::from_nodes(
            "page",
            false,
            &[node(
                "t",
                "VectorPath",
                "page",
                0,
                json!({"x": 0.0, "y": 0.0, "w": 10.0, "h": 10.0, "fill": "#3b82f6"}),
            )],
        );
        assert_eq!(hex_at(&tiny, 5.0, 5.0, 1.0), "#3b82f6");
        assert_eq!(hex_at(&tiny, 5.0, 5.0, 0.05), bg);

        // A 1-unit stroke paints at least 1 screen px: at zoom 0.25 the band is 4 world units.
        let stroked = DesignScene::from_nodes(
            "page",
            false,
            &[node(
                "s",
                "VectorPath",
                "page",
                0,
                json!({"x": 0.0, "y": 0.0, "w": 400.0, "h": 400.0,
                "fill": "#3b82f6", "stroke": "#ef4444", "stroke_width": 1.0}),
            )],
        );
        assert_eq!(hex_at(&stroked, 3.0, 200.0, 1.0), "#3b82f6");
        assert_eq!(hex_at(&stroked, 3.0, 200.0, 0.25), "#ef4444");

        // Text ink stops at the last line of text, not the bottom of a taller box.
        let mut label = node(
            "l",
            "TextNode",
            "page",
            0,
            json!({"x": 0.0, "y": 0.0, "w": 200.0, "h": 200.0, "fill": "#ec4899", "font_size": 20.0}),
        );
        label.text = "one line".into();
        let text = DesignScene::from_nodes("page", false, &[label]);
        assert_eq!(hex_at(&text, 10.0, 10.0, 1.0), "#ec4899");
        assert_eq!(hex_at(&text, 10.0, 150.0, 1.0), bg);
    }

    #[test]
    fn eyedropper_composites_translucent_layers_and_reads_text_ink() {
        let mut label = node(
            "label",
            "TextNode",
            "frame",
            1,
            json!({"x": 10.0, "y": 150.0, "w": 80.0, "h": 20.0, "fill": "#ec4899"}),
        );
        label.text = "Hi".into();
        let nodes = vec![
            node(
                "frame",
                "Frame",
                "page",
                0,
                json!({"x": 0.0, "y": 0.0, "w": 400.0, "h": 300.0, "fill": "#000000"}),
            ),
            node(
                "veil",
                "VectorPath",
                "frame",
                0,
                json!({"x": 10.0, "y": 10.0, "w": 100.0, "h": 100.0, "fill": "#ffffff", "opacity": 0.5}),
            ),
            label,
        ];
        let scene = DesignScene::from_nodes("page", false, &nodes);
        // 50% white over black frame -> mid gray (#808080 after rounding).
        assert_eq!(sample(&scene, 60.0, 60.0), "#808080");
        assert_eq!(
            sample(&scene, 20.0, 160.0),
            "#ec4899",
            "text samples its ink color"
        );
    }

    #[test]
    fn wheel_up_zooms_in_and_wheel_down_zooms_out() {
        let up_lines = wheel_zoom_factor(ScrollDelta::Lines(point(0.0, 3.0))).unwrap();
        assert!(
            up_lines > 1.0,
            "wheel up (positive y on Windows) must zoom IN, got {up_lines}"
        );

        let down_lines = wheel_zoom_factor(ScrollDelta::Lines(point(0.0, -3.0))).unwrap();
        assert!(
            down_lines > 0.0 && down_lines < 1.0,
            "wheel down (negative y on Windows) must zoom OUT, got {down_lines}"
        );

        let up_px = wheel_zoom_factor(ScrollDelta::Pixels(point(px(0.0), px(48.0)))).unwrap();
        let down_px = wheel_zoom_factor(ScrollDelta::Pixels(point(px(0.0), px(-48.0)))).unwrap();
        assert!(up_px > 1.0);
        assert!(down_px < 1.0);

        let mut cam = Camera::default();
        let anchor = Point::new(400.0, 300.0);
        cam.zoom_at(anchor, up_lines);
        assert!(cam.zoom() > 1.0);
        cam.zoom_at(anchor, down_lines);
        assert!((cam.zoom() - 1.0).abs() < 1e-6);

        assert_eq!(wheel_zoom_factor(ScrollDelta::Lines(point(0.0, 0.0))), None);
        assert_eq!(
            wheel_zoom_factor(ScrollDelta::Lines(point(0.0, f32::NAN))),
            None
        );
        assert_eq!(
            wheel_zoom_factor(ScrollDelta::Pixels(point(px(0.0), px(f32::INFINITY)))),
            None
        );
    }

    #[test]
    fn pinch_factor_follows_the_gesture_and_rejects_bad_deltas() {
        assert!((pinch_zoom_factor(0.1).unwrap() - 1.1).abs() < 1e-6);
        assert!((pinch_zoom_factor(-0.1).unwrap() - 0.9).abs() < 1e-6);
        // One step is capped.
        assert_eq!(pinch_zoom_factor(9.0), Some(2.0));
        assert_eq!(pinch_zoom_factor(-9.0), Some(0.5));
        assert_eq!(pinch_zoom_factor(0.0), None);
        assert_eq!(pinch_zoom_factor(f32::NAN), None);
        assert_eq!(pinch_zoom_factor(f32::INFINITY), None);
    }

    #[test]
    fn text_lod_culling_and_font_quantization() {
        assert_eq!(classify_text_lod(2.0, 1.5, 1.5), TextLod::Skip);
        assert_eq!(classify_text_lod(3.0, 20.0, 4.0), TextLod::PlaceholderBar);
        assert_eq!(
            classify_text_lod(5.49, 100.0, 20.0),
            TextLod::PlaceholderBar
        );
        assert_eq!(
            classify_text_lod(5.5, 100.0, 20.0),
            TextLod::Shaped {
                quantized_half_px: 11
            }
        );
        assert_eq!(
            classify_text_lod(11.3, 100.0, 20.0),
            TextLod::Shaped {
                quantized_half_px: 23
            }
        );
        assert_eq!(quantize_font_px(16.4), 16.0);
        assert_eq!(quantize_font_px(16.6), 17.0);
        assert_eq!(quantize_font_px(140.0), 96.0);
    }

    #[test]
    fn tiny_shape_culling_and_ellipse_lod_threshold() {
        assert!(should_cull_tiny_shape(0.5, 0.8));
        assert!(!should_cull_tiny_shape(1.0, 0.5));
        assert!(!should_cull_tiny_shape(0.5, 1.0));
        assert!(!should_use_ellipse_path(23.9, 24.0));
        assert!(should_use_ellipse_path(24.0, 24.0));
    }

    #[test]
    fn dot_grid_step_scales_with_zoom() {
        assert_eq!(dot_grid_world_step(0.24), None);
        let step_low = dot_grid_world_step(0.25).unwrap();
        assert!(step_low * 0.25 >= 28.0);
        assert_eq!(dot_grid_world_step(1.0), Some(40.0));
        // On a 1920x1080 viewport at 0.25 zoom, dot grid coarsens cleanly rather than disappearing.
        let cam = Camera::new(Point::new(0.0, 0.0), 0.25);
        let (step, x0, x1, y0, y1) = dot_grid_params(cam, 1920.0, 1080.0).unwrap();
        let count = (x1 - x0 + 1) * (y1 - y0 + 1);
        assert!(step >= 160.0);
        assert!(count > 0 && count <= MAX_DOT_GRID_COUNT);
    }
}
