use crate::{
    model::SidebarState,
    scene::{
        field_value, fit_camera, parse_css_color, zoom_percent, DesignPage, DesignScene, Layer,
        PaintColor, Shape, FIT_PAD, ZOOM_STEP,
    },
    shell_view::{CboardApp, ResizeSide},
    theme::{hex, palette, AppThemeMode, Palette},
};
use cboard_canvas::design::{handle_point, HANDLES};
use cboard_canvas::{Aabb, Camera, Point};
use gpui_kit::TestSupportExt as _;
use gpui_kit::{
    assets::IconName as AssetIcon,
    bounds, canvas,
    component::{
        button::{Button, ButtonVariants as _},
        theme::Theme,
        Icon, IconName, IconNamed as _, Sizable as _,
    },
    div, fill, font, point,
    prelude::FluentBuilder as _,
    px, relative, rgba, size, svg, uniform_list, AnyElement, AnyView, Bounds, ContentMask, Context,
    Entity, EventEmitter, FocusHandle, Hsla, InteractiveElement as _, IntoElement, MouseButton,
    MouseMoveEvent, ParentElement as _, PathBuilder, Pixels, Render, ScrollDelta, ScrollEvent,
    ScrollStrategy, ShapedLine, SharedString, StatefulInteractiveElement as _, StyleRefinement,
    Styled as _, TextAlign, TextRun, UniformListScrollHandle, WeakEntity, Window,
};
use std::{
    cell::{Cell, RefCell},
    collections::HashMap,
    rc::Rc,
    sync::Arc,
};

const TEXT_LOD_MIN_PX: f32 = 5.5;
const TEXT_BAR_MIN_DIM_PX: f32 = 2.0;
const FRAME_TITLE_MIN_WIDTH_PX: f32 = 28.0;
const ELLIPSE_PATH_MIN_PX: f32 = 24.0;
const TEXT_CACHE_MAX_ENTRIES: usize = 4096;
const MAX_DOT_GRID_COUNT: i64 = 1_200;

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

pub(crate) fn quantize_font_px(raw_px: f32) -> f32 {
    let clamped = raw_px.clamp(TEXT_LOD_MIN_PX, 96.0);
    if clamped < 16.0 {
        (clamped * 2.0).round() * 0.5
    } else {
        clamped.round()
    }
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

pub(crate) fn should_cull_tiny_shape(raw_w: f32, raw_h: f32) -> bool {
    raw_w < 1.0 && raw_h < 1.0
}

pub(crate) fn should_use_ellipse_path(sw: f32, sh: f32) -> bool {
    sw >= ELLIPSE_PATH_MIN_PX && sh >= ELLIPSE_PATH_MIN_PX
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

/// Cached sibling entity for the left Pages + virtualized `LAYERS` rail so pan/zoom on
/// `CanvasViewportView` skips rebuilding or laying out the sidebar completely.
pub struct LeftRailView {
    app: WeakEntity<CboardApp>,
    theme_mode: AppThemeMode,
    pages: Vec<DesignPage>,
    active_page_id: Option<String>,
    scene: Option<Arc<DesignScene>>,
    layer_rows: Arc<Vec<usize>>,
    layers_scroll: UniformListScrollHandle,
    selected_layer: Option<String>,
    frames_only: bool,
    editable: bool,
    renders: Rc<Cell<usize>>,
}

impl LeftRailView {
    pub fn new(
        app: WeakEntity<CboardApp>,
        theme_mode: AppThemeMode,
        renders: Rc<Cell<usize>>,
    ) -> Self {
        Self {
            app,
            theme_mode,
            pages: Vec::new(),
            active_page_id: None,
            scene: None,
            layer_rows: Arc::new(Vec::new()),
            layers_scroll: UniformListScrollHandle::new(),
            selected_layer: None,
            frames_only: false,
            editable: true,
            renders,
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
        self.selected_layer = None;
        cx.notify();
    }

    pub fn set_scene(&mut self, scene: Option<Arc<DesignScene>>, cx: &mut Context<Self>) {
        self.scene = scene;
        self.selected_layer = self
            .scene
            .as_ref()
            .and_then(|s| s.keep(self.selected_layer.take()));
        self.rebuild_layer_rows();
        cx.notify();
    }

    pub fn set_selected_layer(
        &mut self,
        selected: Option<String>,
        scroll: bool,
        cx: &mut Context<Self>,
    ) {
        let changed = self.selected_layer != selected;
        let has_selection = selected.is_some();
        self.selected_layer = selected.clone();
        if scroll {
            if let Some(id) = selected.as_deref() {
                self.scroll_layer_into_view(id);
            }
        }
        if changed || (scroll && has_selection) {
            cx.notify();
        }
    }

    pub fn set_pages_and_clear(&mut self, cx: &mut Context<Self>) {
        self.pages.clear();
        self.active_page_id = None;
        self.set_scene(None, cx);
    }

    fn rebuild_layer_rows(&mut self) {
        let rows = self
            .scene
            .as_ref()
            .map(|s| s.row_indices(self.frames_only))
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
        let selected_id = self.selected_layer.as_deref();
        range
            .filter_map(|row_idx| {
                let &layer_idx = self.layer_rows.get(row_idx)?;
                let layer = layers.get(layer_idx)?;
                let selected = selected_id == Some(layer.node.id.as_str());
                Some(render_layer_row(layer, selected, palette, cx))
            })
            .collect()
    }
}

impl Render for LeftRailView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.renders.set(self.renders.get() + 1);
        let p = palette(self.theme_mode);
        let row_count = self.layer_rows.len();
        let frames_only = self.frames_only;

        div()
            .id("canvas-left-rail")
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
                        let app = self.app.clone();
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
                                .on_click(move |_, _, cx| {
                                    let _ = app.update(cx, |app, cx| {
                                        app.create_canvas_page(cx);
                                    });
                                })
                                .child(Icon::new(AssetIcon::Plus).xsmall().text_color(p.text_2)),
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
                                let page_for_rename = page.clone();
                                let page_for_delete = page.clone();
                                let app_row = self.app.clone();
                                let app_rename = self.app.clone();
                                let app_delete = self.app.clone();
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
                                    .on_click(move |ev, window, cx| {
                                        if editable && ev.click_count() >= 2 {
                                            let pg = page_for_dbl.clone();
                                            let _ = app_row.update(cx, |app, cx| {
                                                app.open_rename_page_modal(pg, Some(window), cx);
                                            });
                                            return;
                                        }
                                        let pid = page_id.clone();
                                        let _ = app_row.update(cx, |app, cx| {
                                            app.switch_page_from_rail(pid, cx);
                                        });
                                    })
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
                                    .when(editable, |row| {
                                        let rid = page_for_rename.id.clone();
                                        let did = page_for_delete.id.clone();
                                        row.child(
                                            div()
                                                .flex()
                                                .items_center()
                                                .gap(px(2.0))
                                                .flex_none()
                                                .on_mouse_down(MouseButton::Left, |_, _, cx| {
                                                    cx.stop_propagation();
                                                })
                                                .child(
                                                    div()
                                                        .id(format!("page-rename-{rid}"))
                                                        .test_support()
                                                        .p(px(3.0))
                                                        .rounded(px(4.0))
                                                        .cursor_pointer()
                                                        .hover(|st| st.bg(p.surface_3))
                                                        .on_click(move |_, window, cx| {
                                                            cx.stop_propagation();
                                                            let pg = page_for_rename.clone();
                                                            let _ =
                                                                app_rename.update(cx, |app, cx| {
                                                                    app.open_rename_page_modal(
                                                                        pg,
                                                                        Some(window),
                                                                        cx,
                                                                    );
                                                                });
                                                        })
                                                        .child(
                                                            Icon::new(AssetIcon::Pencil)
                                                                .xsmall()
                                                                .text_color(p.text_3),
                                                        ),
                                                )
                                                .child(
                                                    div()
                                                        .id(format!("page-delete-{did}"))
                                                        .test_support()
                                                        .p(px(3.0))
                                                        .rounded(px(4.0))
                                                        .cursor_pointer()
                                                        .hover(|st| st.bg(p.surface_3))
                                                        .on_click(move |_, window, cx| {
                                                            cx.stop_propagation();
                                                            let pg = page_for_delete.clone();
                                                            let _ =
                                                                app_delete.update(cx, |app, cx| {
                                                                    app.open_delete_page_modal(
                                                                        pg,
                                                                        Some(window),
                                                                        cx,
                                                                    );
                                                                });
                                                        })
                                                        .child(
                                                            Icon::new(AssetIcon::Trash)
                                                                .xsmall()
                                                                .text_color(p.danger),
                                                        ),
                                                ),
                                        )
                                    })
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
    }
}

pub enum CanvasViewportEvent {
    Selected(Option<String>),
}

impl EventEmitter<CanvasViewportEvent> for CanvasViewportView {}

#[derive(Clone, Copy)]
enum CanvasDrag {
    None,
    Pending {
        start: gpui_kit::Point<Pixels>,
        last: gpui_kit::Point<Pixels>,
    },
    Pan {
        button: MouseButton,
        last: gpui_kit::Point<Pixels>,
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
    selected_layer: Option<String>,
    scene_loading: bool,
    scene_error: Option<String>,
    camera: Rc<Cell<Camera>>,
    pending_fit: bool,
    drag: CanvasDrag,
    viewport_bounds: Rc<Cell<Option<Bounds<Pixels>>>>,
    text_cache: Rc<RefCell<TextShapeCache>>,
    bench: Option<Rc<RefCell<ZoomBenchState>>>,
    left_rail_renders: Rc<Cell<usize>>,
}

impl CanvasViewportView {
    pub fn new(
        app: WeakEntity<CboardApp>,
        focus_handle: FocusHandle,
        theme_mode: AppThemeMode,
        camera: Rc<Cell<Camera>>,
        bench: Option<Rc<RefCell<ZoomBenchState>>>,
        left_rail_renders: Rc<Cell<usize>>,
    ) -> Self {
        Self {
            app,
            focus_handle,
            theme_mode,
            scene: None,
            scene_gen: 0,
            selected_layer: None,
            scene_loading: false,
            scene_error: None,
            camera,
            pending_fit: false,
            drag: CanvasDrag::None,
            viewport_bounds: Rc::new(Cell::new(None)),
            text_cache: Rc::new(RefCell::new(TextShapeCache::default())),
            bench,
            left_rail_renders,
        }
    }

    pub fn set_theme_mode(&mut self, mode: AppThemeMode, cx: &mut Context<Self>) {
        if self.theme_mode != mode {
            self.theme_mode = mode;
            cx.notify();
        }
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

    pub fn set_selected_layer(&mut self, selected: Option<String>, cx: &mut Context<Self>) {
        if self.selected_layer != selected {
            self.selected_layer = selected;
            cx.notify();
        }
    }

    pub fn set_scene(
        &mut self,
        scene: Option<Arc<DesignScene>>,
        pending_fit: bool,
        cx: &mut Context<Self>,
    ) {
        self.scene_gen = self.scene_gen.wrapping_add(1);
        self.text_cache.borrow_mut().map.clear();
        self.scene = scene;
        self.scene_loading = false;
        self.scene_error = None;
        self.pending_fit = pending_fit;
        if let Some(scene_ref) = self.scene.as_ref() {
            self.selected_layer = scene_ref.keep(self.selected_layer.take());
            if self.pending_fit {
                if let Some(b) = self.viewport_bounds.get() {
                    let vw = f64::from(f32::from(b.size.width));
                    let vh = f64::from(f32::from(b.size.height));
                    if vw > 0.0 && vh > 0.0 {
                        self.camera
                            .set(fit_camera(scene_ref.bounds(), vw, vh, FIT_PAD));
                        self.pending_fit = false;
                    }
                }
            }
        } else {
            self.selected_layer = None;
            self.pending_fit = false;
        }
        cx.notify();
    }

    pub fn clear_scene(&mut self, pending_fit: bool, loading: bool, cx: &mut Context<Self>) {
        self.scene_gen = self.scene_gen.wrapping_add(1);
        self.text_cache.borrow_mut().map.clear();
        self.scene = None;
        self.selected_layer = None;
        self.scene_error = None;
        self.scene_loading = loading;
        self.pending_fit = pending_fit;
        cx.notify();
    }

    fn viewport_anchor(&self) -> Point {
        if let Some(b) = self.viewport_bounds.get() {
            Point::new(
                f64::from(f32::from(b.size.width)) * 0.5,
                f64::from(f32::from(b.size.height)) * 0.5,
            )
        } else {
            Point::new(390.0, 330.0)
        }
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
        let anchor = self.viewport_anchor();
        let factor = if zoom_in { ZOOM_STEP } else { 1.0 / ZOOM_STEP };
        let mut cam = self.camera.get();
        cam.zoom_at(anchor, factor);
        self.camera.set(cam);
        cx.notify();
    }

    pub fn zoom_reset(&mut self, cx: &mut Context<Self>) {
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
        let content = self.scene.as_ref().and_then(|s| s.bounds());
        let (vw, vh) = if let Some(b) = self.viewport_bounds.get() {
            (
                f64::from(f32::from(b.size.width)),
                f64::from(f32::from(b.size.height)),
            )
        } else {
            (780.0, 660.0)
        };
        self.camera.set(fit_camera(content, vw, vh, FIT_PAD));
        cx.notify();
    }

    pub fn on_wheel(&mut self, ev: &ScrollEvent, cx: &mut Context<Self>) {
        let Some(factor) = wheel_zoom_factor(ev.delta) else {
            return;
        };
        let anchor = self.local_canvas_point(ev.position);
        let mut cam = self.camera.get();
        cam.zoom_at(anchor, factor);
        self.camera.set(cam);
        cx.notify();
    }

    pub fn on_mouse_down(
        &mut self,
        button: MouseButton,
        pos: gpui_kit::Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.focus_handle.focus(window, cx);
        self.drag = match button {
            MouseButton::Middle => CanvasDrag::Pan {
                button: MouseButton::Middle,
                last: pos,
            },
            MouseButton::Left => CanvasDrag::Pending {
                start: pos,
                last: pos,
            },
            _ => CanvasDrag::None,
        };
    }

    pub fn is_dragging(&self) -> bool {
        !matches!(self.drag, CanvasDrag::None)
    }

    pub fn handle_mouse_move(&mut self, ev: &MouseMoveEvent, cx: &mut Context<Self>) {
        if !matches!(self.drag, CanvasDrag::None) && ev.pressed_button.is_none() {
            self.drag = CanvasDrag::None;
            cx.notify();
            return;
        }
        match self.drag {
            CanvasDrag::None => {}
            CanvasDrag::Pending { start, last } => {
                let dx = f32::from(ev.position.x - start.x);
                let dy = f32::from(ev.position.y - start.y);
                if dx.hypot(dy) > 4.0 {
                    let step_dx = f64::from(f32::from(ev.position.x - last.x));
                    let step_dy = f64::from(f32::from(ev.position.y - last.y));
                    let mut cam = self.camera.get();
                    cam.pan_by(step_dx, step_dy);
                    self.camera.set(cam);
                    self.drag = CanvasDrag::Pan {
                        button: MouseButton::Left,
                        last: ev.position,
                    };
                    cx.notify();
                }
            }
            CanvasDrag::Pan { button, last } => {
                let dx = f64::from(f32::from(ev.position.x - last.x));
                let dy = f64::from(f32::from(ev.position.y - last.y));
                let mut cam = self.camera.get();
                cam.pan_by(dx, dy);
                self.camera.set(cam);
                self.drag = CanvasDrag::Pan {
                    button,
                    last: ev.position,
                };
                cx.notify();
            }
        }
    }

    pub fn handle_mouse_up(
        &mut self,
        button: MouseButton,
        pos: gpui_kit::Point<Pixels>,
        cx: &mut Context<Self>,
    ) {
        let matches_active = match self.drag {
            CanvasDrag::None => false,
            CanvasDrag::Pending { .. } => button == MouseButton::Left,
            CanvasDrag::Pan { button: active, .. } => button == active,
        };
        if !matches_active {
            return;
        }
        let prev = std::mem::replace(&mut self.drag, CanvasDrag::None);
        if let CanvasDrag::Pending { .. } = prev {
            let local = self.local_canvas_point(pos);
            let world = self.camera.get().screen_to_world(local);
            let hit = self
                .scene
                .as_ref()
                .and_then(|s| s.hit_test(world))
                .map(|l| l.node.id.clone());
            self.selected_layer = hit.clone();
            cx.emit(CanvasViewportEvent::Selected(hit));
            cx.notify();
        }
    }

    fn on_bounds_updated(&mut self, cx: &mut Context<Self>) {
        if self.pending_fit && self.scene.is_some() {
            self.pending_fit = false;
            self.zoom_fit(cx);
        }
    }

    pub fn tick_zoom_bench(&mut self, cx: &mut Context<Self>) {
        let Some(b_rc) = self.bench.clone() else {
            return;
        };
        if self.pending_fit || self.scene.is_none() {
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
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = palette(self.theme_mode);
        let is_dark = self.theme_mode.is_dark();
        let camera = self.camera.get();
        let pct = zoom_percent(&camera);
        let paint_scene = self.scene.clone();
        let scene_gen = self.scene_gen;
        let paint_selected = self.selected_layer.clone();
        let entity_weak = cx.entity().downgrade();
        let bounds_cell = Rc::clone(&self.viewport_bounds);
        let text_cache = Rc::clone(&self.text_cache);
        let bench_paint = self.bench.clone();

        div()
            .id("canvas-viewport")
            .relative()
            .flex_1()
            .min_w(px(280.0))
            .size_full()
            .overflow_hidden()
            .bg(p.bg_app)
            .on_scroll(cx.listener(|this, ev: &ScrollEvent, _, cx| {
                this.on_wheel(ev, cx);
            }))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, ev: &gpui_kit::MouseDownEvent, window, cx| {
                    this.on_mouse_down(MouseButton::Left, ev.position, window, cx);
                }),
            )
            .on_mouse_down(
                MouseButton::Middle,
                cx.listener(|this, ev: &gpui_kit::MouseDownEvent, window, cx| {
                    this.on_mouse_down(MouseButton::Middle, ev.position, window, cx);
                }),
            )
            .on_mouse_move(cx.listener(|this, ev: &MouseMoveEvent, _, cx| {
                if this.is_dragging() {
                    this.handle_mouse_move(ev, cx);
                    cx.stop_propagation();
                }
            }))
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|this, ev: &gpui_kit::MouseUpEvent, _, cx| {
                    if this.is_dragging() {
                        this.handle_mouse_up(MouseButton::Left, ev.position, cx);
                        cx.stop_propagation();
                    }
                }),
            )
            .on_mouse_up(
                MouseButton::Middle,
                cx.listener(|this, ev: &gpui_kit::MouseUpEvent, _, cx| {
                    if this.is_dragging() {
                        this.handle_mouse_up(MouseButton::Middle, ev.position, cx);
                        cx.stop_propagation();
                    }
                }),
            )
            .child(
                canvas(
                    move |bounds, _, _| bounds,
                    move |bounds, _, window, cx| {
                        let prev = bounds_cell.get();
                        bounds_cell.set(Some(bounds));
                        if prev != Some(bounds) && f32::from(bounds.size.width) > 0.0 {
                            let weak = entity_weak.clone();
                            cx.defer(move |cx| {
                                let _ = weak.update(cx, |view, cx| {
                                    view.on_bounds_updated(cx);
                                });
                            });
                        }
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
                                paint_selected.as_deref(),
                                camera,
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
                                    b.peak_zoom = b.peak_zoom.max(camera.zoom());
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
                                    .child(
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
                                    ),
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
                                    .px(px(18.0))
                                    .py(px(12.0))
                                    .rounded(px(8.0))
                                    .bg(p.surface)
                                    .border_1()
                                    .border_color(p.border)
                                    .text_size(px(13.0))
                                    .text_color(p.text_2)
                                    .child("This design page is empty."),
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

#[allow(clippy::too_many_arguments)]
pub fn render_canvas_surface(
    palette: Palette,
    sidebar: SidebarState,
    scene: Option<&Arc<DesignScene>>,
    selected_id: Option<&str>,
    left_rail: &Entity<LeftRailView>,
    viewport: &Entity<CanvasViewportView>,
    cx: &mut Context<CboardApp>,
) -> AnyElement {
    let mut rail_style = StyleRefinement::default();
    rail_style.size.width = Some(px(sidebar.left_width).into());
    rail_style.size.height = Some(relative(1.0).into());
    rail_style.flex_shrink = Some(0.0);

    div()
        .id("canvas-workspace")
        .key_context("CanvasWorkspace")
        .flex_1()
        .size_full()
        .flex()
        .overflow_hidden()
        .bg(palette.bg_app)
        .when(sidebar.left_open, |this| {
            this.child(AnyView::from(left_rail.clone()).cached(rail_style))
                .child(render_resize_handle(palette, ResizeSide::Left, cx))
        })
        .child(viewport.clone())
        .when(sidebar.right_open, |this| {
            this.child(render_resize_handle(palette, ResizeSide::Right, cx))
                .child(render_right_inspector(
                    palette,
                    sidebar.right_width,
                    scene.map(Arc::as_ref),
                    selected_id,
                ))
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
    selected: bool,
    palette: Palette,
    cx: &mut Context<LeftRailView>,
) -> AnyElement {
    let id = layer.node.id.clone();
    let indent = 8.0 + (layer.depth.min(6) as f32) * 14.0;
    let icon_color = if selected {
        palette.accent_text
    } else {
        palette.text_3
    };
    div()
        .id(format!("layer-row-{}", layer.node.id))
        .test_support()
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
        .gap(px(6.0))
        .on_click(cx.listener(move |this, _, _, cx| {
            this.selected_layer = Some(id.clone());
            let app = this.app.clone();
            let sel = Some(id.clone());
            cx.notify();
            let _ = app.update(cx, |app, cx| {
                app.select_layer_from_rail(sel, cx);
            });
        }))
        .child(shape_icon(layer.shape, icon_color))
        .child(
            div()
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
        .into_any_element()
}

fn shape_icon(shape: Shape, color: Hsla) -> AnyElement {
    let path = match shape {
        Shape::Frame => IconName::Frame.path(),
        Shape::Rect => IconName::Square.path(),
        Shape::Ellipse => gpui_kit::assets::IconName::Circle.path(),
        Shape::Text => gpui_kit::assets::IconName::Type.path(),
        Shape::Other => gpui_kit::assets::IconName::Layers.path(),
    };
    svg()
        .path(path)
        .flex_shrink_0()
        .size(px(13.0))
        .text_color(color)
        .into_any_element()
}

fn render_right_inspector(
    palette: Palette,
    width: f32,
    scene: Option<&DesignScene>,
    selected_id: Option<&str>,
) -> AnyElement {
    let layer = selected_id.and_then(|id| scene.and_then(|s| s.get(id)));

    div()
        .id("canvas-right-inspector")
        .w(px(width))
        .h_full()
        .flex_none()
        .bg(palette.surface_sidebar)
        .flex()
        .flex_col()
        .overflow_y_scroll()
        .child(
            div()
                .px(px(12.0))
                .py(px(10.0))
                .border_b_1()
                .border_color(palette.border)
                .flex()
                .items_center()
                .justify_between()
                .child(
                    div()
                        .text_size(px(11.0))
                        .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                        .text_color(palette.text_3)
                        .child("PROPERTIES"),
                )
                .child(
                    div()
                        .text_size(px(11.0))
                        .text_color(palette.text_3)
                        .child("Read-only"),
                ),
        )
        .child(match layer {
            None => div()
                .id("inspector-empty")
                .p(px(16.0))
                .text_size(px(12.5))
                .text_color(palette.text_3)
                .child("Select a layer on the canvas or in Layers to inspect its properties.")
                .into_any_element(),
            Some(l) => render_layer_properties(palette, l),
        })
        .into_any_element()
}

fn render_layer_properties(palette: Palette, layer: &Layer) -> AnyElement {
    let fill_val = field_value(layer, "fill");
    let stroke_val = field_value(layer, "stroke");
    let fill_swatch = parse_css_color(&fill_val);
    let stroke_swatch = parse_css_color(&stroke_val);

    div()
        .id("inspector-fields")
        .p(px(12.0))
        .flex()
        .flex_col()
        .gap(px(14.0))
        .child(
            div()
                .pb(px(10.0))
                .border_b_1()
                .border_color(palette.border)
                .flex()
                .items_center()
                .gap(px(8.0))
                .child(shape_icon(layer.shape, palette.accent_text))
                .child(
                    div()
                        .id("inspector-layer-title")
                        .test_support()
                        .min_w_0()
                        .text_size(px(13.5))
                        .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                        .text_color(palette.text)
                        .truncate()
                        .child(layer.label()),
                ),
        )
        .child(prop_section(
            palette,
            "Position",
            prop_pair(
                palette,
                ("X", &field_value(layer, "x")),
                ("Y", &field_value(layer, "y")),
            ),
        ))
        .child(prop_section(
            palette,
            "Size",
            prop_pair(
                palette,
                ("W", &field_value(layer, "w")),
                ("H", &field_value(layer, "h")),
            ),
        ))
        .child(prop_section(
            palette,
            "Appearance",
            prop_pair(
                palette,
                ("Radius", &field_value(layer, "radius")),
                ("Opacity", &field_value(layer, "opacity")),
            ),
        ))
        .child(prop_section(
            palette,
            "Fill & Stroke",
            div()
                .flex()
                .flex_col()
                .gap(px(6.0))
                .child(swatch_row(palette, "Fill", &fill_val, fill_swatch))
                .child(swatch_row(palette, "Stroke", &stroke_val, stroke_swatch))
                .into_any_element(),
        ))
        .when(
            layer.shape == Shape::Text && !layer.node.text.is_empty(),
            |this| {
                this.child(prop_section(
                    palette,
                    "Text",
                    div()
                        .p(px(8.0))
                        .rounded(px(6.0))
                        .bg(palette.surface_2)
                        .border_1()
                        .border_color(palette.border)
                        .text_size(px(12.0))
                        .text_color(palette.text)
                        .child(layer.node.text.clone())
                        .into_any_element(),
                ))
            },
        )
        .child(
            div()
                .pt(px(4.0))
                .min_w_0()
                .text_size(px(11.0))
                .text_color(palette.text_3)
                .truncate()
                .child(format!("Node ID: {}", layer.node.id)),
        )
        .into_any_element()
}

fn prop_section(palette: Palette, title: &str, body: AnyElement) -> AnyElement {
    div()
        .flex()
        .flex_col()
        .gap(px(6.0))
        .child(
            div()
                .text_size(px(11.0))
                .font_weight(gpui_kit::FontWeight::MEDIUM)
                .text_color(palette.text_2)
                .child(title.to_owned()),
        )
        .child(body)
        .into_any_element()
}

fn prop_pair(palette: Palette, a: (&str, &str), b: (&str, &str)) -> AnyElement {
    div()
        .flex()
        .gap(px(6.0))
        .child(prop_chip(palette, a.0, a.1))
        .child(prop_chip(palette, b.0, b.1))
        .into_any_element()
}

fn prop_chip(palette: Palette, label: &str, val: &str) -> AnyElement {
    div()
        .flex_1()
        .px(px(8.0))
        .py(px(6.0))
        .rounded(px(6.0))
        .bg(palette.surface_2)
        .border_1()
        .border_color(palette.border)
        .flex()
        .items_center()
        .justify_between()
        .gap(px(6.0))
        .child(
            div()
                .text_size(px(11.0))
                .text_color(palette.text_3)
                .child(label.to_owned()),
        )
        .child(
            div()
                .text_size(px(12.0))
                .text_color(palette.text)
                .child(val.to_owned()),
        )
        .into_any_element()
}

fn swatch_row(
    palette: Palette,
    label: &str,
    val: &str,
    swatch: Option<gpui_kit::Rgba>,
) -> AnyElement {
    div()
        .px(px(8.0))
        .py(px(6.0))
        .rounded(px(6.0))
        .bg(palette.surface_2)
        .border_1()
        .border_color(palette.border)
        .flex()
        .items_center()
        .justify_between()
        .gap(px(8.0))
        .child(
            div()
                .flex()
                .items_center()
                .gap(px(7.0))
                .child(
                    div()
                        .size(px(14.0))
                        .rounded(px(3.0))
                        .border_1()
                        .border_color(palette.border_strong)
                        .bg(swatch.map(Hsla::from).unwrap_or(palette.surface_3)),
                )
                .child(
                    div()
                        .text_size(px(11.5))
                        .text_color(palette.text_2)
                        .child(label.to_owned()),
                ),
        )
        .child(
            div()
                .min_w_0()
                .text_size(px(12.0))
                .text_color(palette.text)
                .truncate()
                .child(val.to_owned()),
        )
        .into_any_element()
}

#[allow(clippy::too_many_arguments)]
fn paint_scene_canvas(
    vp: Bounds<Pixels>,
    palette: Palette,
    is_dark: bool,
    scene: Option<&DesignScene>,
    scene_gen: u64,
    selected_id: Option<&str>,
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

        for item in scene.index.visible(&view_world) {
            let Some(layer) = scene.get(&item.id) else {
                continue;
            };
            paint_layer(
                layer,
                item.z as u32,
                &item.bounds,
                origin_x,
                origin_y,
                camera,
                layer.parent() != scene.root,
                is_dark,
                palette,
                scene_gen,
                &font_family,
                text_cache,
                shape_calls,
                window,
                cx,
            );
        }

        if let Some(sel_box) = selected_id
            .and_then(|id| scene.get(id))
            .and_then(|l| l.world)
        {
            paint_selection_box(sel_box, origin_x, origin_y, camera, palette, window);
        }
    });
}

fn paint_dot_grid(vp: Bounds<Pixels>, camera: Camera, palette: Palette, window: &mut Window) {
    let z = camera.zoom();
    let Some(step_world) = dot_grid_world_step(z) else {
        return;
    };
    let view_w: f64 = f32::from(vp.size.width).into();
    let view_h: f64 = f32::from(vp.size.height).into();
    let world_box = camera.viewport(view_w, view_h);

    let x0 = (world_box.min.x / step_world).floor() as i64;
    let x1 = (world_box.max.x / step_world).ceil() as i64;
    let y0 = (world_box.min.y / step_world).floor() as i64;
    let y1 = (world_box.max.y / step_world).ceil() as i64;
    let count = x1
        .saturating_sub(x0)
        .saturating_add(1)
        .saturating_mul(y1.saturating_sub(y0).saturating_add(1));
    if count > MAX_DOT_GRID_COUNT {
        return;
    }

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
    ox: f64,
    oy: f64,
    camera: Camera,
    in_frame: bool,
    is_dark: bool,
    palette: Palette,
    scene_gen: u64,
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

    let (default_fill, default_stroke): (Hsla, Option<Hsla>) = match layer.shape {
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
        Shape::Text | Shape::Other => (rgba(0x0000_0000).into(), None),
    };

    let mut fill_color: Hsla = match layer.style.fill {
        PaintColor::None => rgba(0x0000_0000).into(),
        PaintColor::Fixed(c) => Hsla::from(c),
        PaintColor::Default => default_fill,
    };
    fill_color.a *= opacity;

    let stroke_color: Option<Hsla> = match layer.style.stroke {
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
    };

    match layer.shape {
        Shape::Ellipse => {
            if should_use_ellipse_path(sw, sh) {
                paint_ellipse(node_bounds, fill_color, stroke_color, window);
            } else {
                let mut quad = fill(node_bounds, fill_color).corner_radii(px(sw.min(sh) * 0.5));
                if let Some(sc) = stroke_color {
                    quad.border_widths = px(1.0).into();
                    quad.border_color = sc;
                }
                window.paint_quad(quad);
            }
        }
        Shape::Text => {
            if let Some(sc) = stroke_color {
                let mut q = fill(node_bounds, rgba(0x0000_0000));
                q.border_widths = px(1.0).into();
                q.border_color = sc;
                window.paint_quad(q);
            }
        }
        Shape::Frame | Shape::Rect | Shape::Other => {
            let clamped_r = radius.min(sw * 0.5).min(sh * 0.5);
            let mut quad = fill(node_bounds, fill_color).corner_radii(px(clamped_r));
            if let Some(sc) = stroke_color {
                quad.border_widths = px(1.0).into();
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

    if layer.shape == Shape::Text && !layer.node.text.is_empty() {
        let default_ink: Hsla = if is_dark && !in_frame {
            palette.text
        } else if is_dark {
            hex(0xf2f2f5)
        } else {
            hex(0x0f172a)
        };
        let mut ink: Hsla = match layer.style.fill {
            PaintColor::Fixed(c) => Hsla::from(c),
            PaintColor::None | PaintColor::Default => default_ink,
        };
        ink.a *= opacity;

        let raw_font_px = 16.0 * z as f32;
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
            if let Some(path) = build_ellipse(PathBuilder::stroke(px(1.5))) {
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

#[cfg(test)]
mod tests {
    use super::*;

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
    }
}
