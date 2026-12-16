use crate::{
    model::SidebarState,
    scene::{field_value, parse_css_color, zoom_percent, DesignPage, DesignScene, Layer, Shape},
    shell_view::{CboardApp, ResizeSide},
    theme::{hex, Palette},
};
use cboard_canvas::design::{handle_point, HANDLES};
use cboard_canvas::{Aabb, Camera, Point};
use gpui_kit::TestSupportExt as _;
use gpui_kit::{
    bounds, canvas,
    component::{
        button::{Button, ButtonVariants as _},
        theme::Theme,
        Icon, IconName, IconNamed as _, Sizable as _,
    },
    div, fill, font, point,
    prelude::FluentBuilder as _,
    px, rgba, size, svg, AnyElement, Bounds, ContentMask, Context, Hsla, InteractiveElement as _,
    IntoElement, MouseButton, ParentElement as _, PathBuilder, Pixels, SharedString,
    StatefulInteractiveElement as _, Styled as _, TextAlign, TextRun, Window,
};
use std::sync::Arc;

#[allow(clippy::too_many_arguments)]
pub fn render_canvas_surface(
    palette: Palette,
    is_dark: bool,
    sidebar: SidebarState,
    pages: &[DesignPage],
    active_page: Option<&str>,
    scene: Option<&Arc<DesignScene>>,
    selected_id: Option<&str>,
    frames_only: bool,
    camera: Camera,
    loading: bool,
    error: Option<&str>,
    cx: &mut Context<CboardApp>,
) -> AnyElement {
    div()
        .id("canvas-workspace")
        .key_context("CanvasWorkspace")
        .flex_1()
        .size_full()
        .flex()
        .overflow_hidden()
        .bg(palette.bg_app)
        .when(sidebar.left_open, |this| {
            this.child(render_left_rail(
                palette,
                sidebar.left_width,
                pages,
                active_page,
                scene.map(Arc::as_ref),
                selected_id,
                frames_only,
                cx,
            ))
            .child(render_resize_handle(palette, ResizeSide::Left, cx))
        })
        .child(render_canvas_center(
            palette,
            is_dark,
            scene.cloned(),
            selected_id.map(str::to_owned),
            camera,
            loading,
            error,
            cx,
        ))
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

#[allow(clippy::too_many_arguments)]
fn render_left_rail(
    palette: Palette,
    width: f32,
    pages: &[DesignPage],
    active_page: Option<&str>,
    scene: Option<&DesignScene>,
    selected_id: Option<&str>,
    frames_only: bool,
    cx: &mut Context<CboardApp>,
) -> AnyElement {
    let rows: Vec<&Layer> = scene
        .map(|s| {
            s.rows()
                .into_iter()
                .filter(|l| !frames_only || l.shape == Shape::Frame)
                .collect()
        })
        .unwrap_or_default();

    div()
        .id("canvas-left-rail")
        .w(px(width))
        .h_full()
        .flex_none()
        .bg(palette.surface_sidebar)
        .flex()
        .flex_col()
        .overflow_hidden()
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
                        .child("PAGES"),
                )
                .child(
                    div()
                        .text_size(px(11.0))
                        .text_color(palette.text_3)
                        .child(format!("{}", pages.len())),
                ),
        )
        .child(
            div()
                .id("pages-list")
                .max_h(px(160.0))
                .overflow_y_scroll()
                .p(px(6.0))
                .border_b_1()
                .border_color(palette.border)
                .flex()
                .flex_col()
                .gap(px(2.0))
                .children(if pages.is_empty() {
                    vec![div()
                        .px(px(8.0))
                        .py(px(6.0))
                        .text_size(px(12.0))
                        .text_color(palette.text_3)
                        .child("No design pages.")
                        .into_any_element()]
                } else {
                    pages
                        .iter()
                        .map(|p| {
                            let active = active_page == Some(p.id.as_str());
                            let page_id = p.id.clone();
                            div()
                                .id(format!("page-{}", p.id))
                                .px(px(8.0))
                                .py(px(6.0))
                                .rounded(px(6.0))
                                .cursor_pointer()
                                .bg(if active {
                                    palette.accent_soft
                                } else {
                                    palette.surface_sidebar
                                })
                                .hover(|st| if active { st } else { st.bg(palette.surface_2) })
                                .flex()
                                .items_center()
                                .gap(px(7.0))
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.switch_page(page_id.clone(), cx);
                                }))
                                .child(Icon::new(IconName::File).xsmall().text_color(if active {
                                    palette.accent_text
                                } else {
                                    palette.text_3
                                }))
                                .child(
                                    div()
                                        .min_w_0()
                                        .text_size(px(12.5))
                                        .text_color(if active {
                                            palette.accent_text
                                        } else {
                                            palette.text
                                        })
                                        .truncate()
                                        .child(p.display_title().to_owned()),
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
                .border_color(palette.border)
                .flex()
                .items_center()
                .justify_between()
                .child(
                    div()
                        .text_size(px(11.0))
                        .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                        .text_color(palette.text_3)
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
                            palette.accent_soft
                        } else {
                            palette.surface_2
                        })
                        .border_1()
                        .border_color(if frames_only {
                            palette.accent
                        } else {
                            palette.border
                        })
                        .text_color(if frames_only {
                            palette.accent_text
                        } else {
                            palette.text_2
                        })
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.toggle_frames_only(cx);
                        }))
                        .child("Frames"),
                ),
        )
        .child(
            div()
                .id("layers-list")
                .flex_1()
                .overflow_y_scroll()
                .p(px(6.0))
                .flex()
                .flex_col()
                .gap(px(2.0))
                .children(if rows.is_empty() {
                    let msg = if frames_only {
                        "No frames on this page."
                    } else {
                        "No layers yet."
                    };
                    vec![div()
                        .px(px(8.0))
                        .py(px(10.0))
                        .text_size(px(12.0))
                        .text_color(palette.text_3)
                        .child(msg)
                        .into_any_element()]
                } else {
                    rows.into_iter()
                        .map(|layer| {
                            let id = layer.node.id.clone();
                            let selected = selected_id == Some(id.as_str());
                            let indent = 8.0 + (layer.depth.min(6) as f32) * 14.0;
                            let icon_color = if selected {
                                palette.accent_text
                            } else {
                                palette.text_3
                            };
                            div()
                                .id(format!("layer-row-{}", layer.node.id))
                                .test_support()
                                .pl(px(indent))
                                .pr(px(8.0))
                                .py(px(5.0))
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
                                    this.select_layer(Some(id.clone()), cx);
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
                        })
                        .collect()
                }),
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
fn render_canvas_center(
    palette: Palette,
    is_dark: bool,
    scene: Option<Arc<DesignScene>>,
    selected_id: Option<String>,
    camera: Camera,
    loading: bool,
    error: Option<&str>,
    cx: &mut Context<CboardApp>,
) -> AnyElement {
    let pct = zoom_percent(&camera);
    let paint_scene = scene.clone();
    let paint_selected = selected_id.clone();
    let entity_for_fit = cx.entity().downgrade();

    div()
        .id("canvas-viewport")
        .relative()
        .flex_1()
        .min_w(px(280.0))
        .size_full()
        .overflow_hidden()
        .bg(palette.bg_app)
        .on_scroll(cx.listener(|this, ev: &gpui_kit::ScrollEvent, _, cx| {
            this.on_canvas_wheel(ev, cx);
        }))
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(|this, ev: &gpui_kit::MouseDownEvent, window, cx| {
                this.on_canvas_mouse_down(MouseButton::Left, ev.position, window, cx);
            }),
        )
        .on_mouse_down(
            MouseButton::Middle,
            cx.listener(|this, ev: &gpui_kit::MouseDownEvent, window, cx| {
                this.on_canvas_mouse_down(MouseButton::Middle, ev.position, window, cx);
            }),
        )
        .child(
            canvas(
                move |bounds, _, _| bounds,
                move |bounds, _, window, cx| {
                    let prev = cx.global::<ViewportBoundsCache>().0;
                    cx.global_mut::<ViewportBoundsCache>().0 = Some(bounds);
                    if prev != Some(bounds) && f32::from(bounds.size.width) > 0.0 {
                        let weak = entity_for_fit.clone();
                        cx.defer(move |cx| {
                            let _ = weak.update(cx, |app, cx| {
                                app.on_viewport_bounds_updated(cx);
                            });
                        });
                    }
                    paint_scene_canvas(
                        bounds,
                        palette,
                        is_dark,
                        paint_scene.as_deref(),
                        paint_selected.as_deref(),
                        camera,
                        window,
                        cx,
                    );
                },
            )
            .size_full(),
        )
        .when(
            scene.as_ref().is_some_and(|s| s.is_empty()) && !loading && error.is_none(),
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
                                .bg(palette.surface)
                                .border_1()
                                .border_color(palette.border)
                                .text_size(px(13.0))
                                .text_color(palette.text_2)
                                .child("This design page is empty."),
                        ),
                )
            },
        )
        .when(loading, |this| {
            this.child(
                div()
                    .absolute()
                    .top(px(12.0))
                    .left(px(12.0))
                    .px(px(10.0))
                    .py(px(5.0))
                    .rounded(px(6.0))
                    .bg(palette.surface)
                    .border_1()
                    .border_color(palette.border)
                    .text_size(px(12.0))
                    .text_color(palette.text_2)
                    .child("Syncing scene…"),
            )
        })
        .when_some(error, |this, err| {
            this.child(
                div()
                    .absolute()
                    .top(px(12.0))
                    .left(px(12.0))
                    .px(px(12.0))
                    .py(px(8.0))
                    .rounded(px(8.0))
                    .bg(palette.surface)
                    .border_1()
                    .border_color(palette.danger)
                    .text_size(px(12.0))
                    .text_color(palette.danger)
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
                .bg(palette.surface)
                .border_1()
                .border_color(palette.border)
                .shadow_md()
                .flex()
                .items_center()
                .gap(px(2.0))
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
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
                .child(div().w(px(1.0)).h(px(16.0)).mx(px(2.0)).bg(palette.border))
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
        .into_any_element()
}

/// Last painted viewport bounds so keyboard zoom (`Ctrl+=`, `Fit`) centers on the real canvas size.
#[derive(Default)]
pub struct ViewportBoundsCache(pub Option<Bounds<Pixels>>);

impl gpui_kit::Global for ViewportBoundsCache {}

#[allow(clippy::too_many_arguments)]
fn paint_scene_canvas(
    vp: Bounds<Pixels>,
    palette: Palette,
    is_dark: bool,
    scene: Option<&DesignScene>,
    selected_id: Option<&str>,
    camera: Camera,
    window: &mut Window,
    cx: &mut gpui_kit::App,
) {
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
                &item.bounds,
                origin_x,
                origin_y,
                camera,
                layer.parent() != scene.root,
                is_dark,
                palette,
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
    if z < 0.25 {
        return;
    }
    let step_world = if z >= 0.6 { 40.0 } else { 80.0 };
    let view_w: f64 = f32::from(vp.size.width).into();
    let view_h: f64 = f32::from(vp.size.height).into();
    let world_box = camera.viewport(view_w, view_h);

    let x0 = (world_box.min.x / step_world).floor() as i64;
    let x1 = (world_box.max.x / step_world).ceil() as i64;
    let y0 = (world_box.min.y / step_world).floor() as i64;
    let y1 = (world_box.max.y / step_world).ceil() as i64;
    if (x1 - x0) * (y1 - y0) > 6_000 {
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
    world_box: &Aabb,
    ox: f64,
    oy: f64,
    camera: Camera,
    in_frame: bool,
    is_dark: bool,
    palette: Palette,
    window: &mut Window,
    cx: &mut gpui_kit::App,
) {
    let z = camera.zoom();
    let sp = camera.world_to_screen(world_box.min);
    let sx = (ox + sp.x) as f32;
    let sy = (oy + sp.y) as f32;
    let sw = (world_box.width() * z).max(1.0) as f32;
    let sh = (world_box.height() * z).max(1.0) as f32;
    let node_bounds = bounds(point(px(sx), px(sy)), size(px(sw), px(sh)));

    let opacity = layer
        .node
        .meta
        .get("opacity")
        .and_then(|v| v.as_f64())
        .filter(|v| v.is_finite())
        .unwrap_or(1.0)
        .clamp(0.0, 1.0) as f32;

    let fill_str = layer.node.meta.get("fill").and_then(|v| v.as_str());
    let stroke_str = layer.node.meta.get("stroke").and_then(|v| v.as_str());
    let radius = layer
        .node
        .meta
        .get("radius")
        .and_then(|v| v.as_f64())
        .filter(|v| v.is_finite())
        .unwrap_or(0.0)
        .max(0.0) as f32
        * (z as f32);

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

    let mut fill_color: Hsla = if fill_str.is_some_and(|s| s.trim().eq_ignore_ascii_case("none")) {
        rgba(0x0000_0000).into()
    } else {
        fill_str
            .and_then(parse_css_color)
            .map(Hsla::from)
            .unwrap_or(default_fill)
    };
    fill_color.a *= opacity;

    let stroke_color: Option<Hsla> =
        if stroke_str.is_some_and(|s| s.trim().eq_ignore_ascii_case("none")) {
            None
        } else {
            stroke_str
                .and_then(parse_css_color)
                .map(Hsla::from)
                .or(default_stroke)
                .map(|mut c| {
                    c.a *= opacity;
                    c
                })
        };

    match layer.shape {
        Shape::Ellipse => {
            paint_ellipse(node_bounds, fill_color, stroke_color, window);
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

    if layer.shape == Shape::Frame {
        let title = layer
            .node
            .meta
            .get("title")
            .and_then(|v| v.as_str())
            .filter(|t| !t.is_empty())
            .unwrap_or(layer.node.title.as_str());
        if !title.is_empty() {
            let title_color = palette.text_2;
            let text_size = px((12.0 * z as f32).clamp(8.0, 16.0));
            let line_h = px(f32::from(text_size) * 1.25);
            let single_line = title.replace(['\r', '\n'], " ");
            let font_family = Theme::global(cx).font_family.clone();
            let run = TextRun {
                len: single_line.len(),
                font: font(font_family),
                color: title_color,
                background_color: None,
                underline: None,
                strikethrough: None,
            };
            let shaped = window.text_system().shape_line(
                SharedString::from(single_line),
                text_size,
                &[run],
                None,
            );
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
    }

    if layer.shape == Shape::Text && !layer.node.text.is_empty() {
        let default_ink: Hsla = if is_dark && !in_frame {
            palette.text
        } else if is_dark {
            hex(0xf2f2f5)
        } else {
            hex(0x0f172a)
        };
        let mut ink: Hsla = fill_str
            .and_then(parse_css_color)
            .map(Hsla::from)
            .unwrap_or(default_ink);
        ink.a *= opacity;

        let font_px = (16.0 * z as f32).clamp(6.0, 96.0);
        let text_size = px(font_px);
        let line_h = px(font_px * 1.25);
        let mut y_cursor = sy;
        let font_family = Theme::global(cx).font_family.clone();
        window.with_content_mask(
            Some(ContentMask {
                bounds: node_bounds,
            }),
            |window| {
                for raw_line in layer.node.text.split('\n') {
                    let line = raw_line.trim_end_matches('\r');
                    if !line.is_empty() {
                        let run = TextRun {
                            len: line.len(),
                            font: font(font_family.clone()),
                            color: ink,
                            background_color: None,
                            underline: None,
                            strikethrough: None,
                        };
                        let shaped = window.text_system().shape_line(
                            SharedString::from(line.to_owned()),
                            text_size,
                            &[run],
                            None,
                        );
                        let _ = shaped.paint(
                            point(px(sx), px(y_cursor)),
                            line_h,
                            TextAlign::Left,
                            None,
                            window,
                            cx,
                        );
                    }
                    y_cursor += f32::from(line_h);
                }
            },
        );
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
