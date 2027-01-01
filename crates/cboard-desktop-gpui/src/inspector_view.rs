//! Cached right-hand `PROPERTIES` inspector for the GPUI Canvas workspace.

mod component;
mod frame;
mod icon;
mod layout;
mod links;
mod styles;

use crate::{
    canvas_view::shape_icon,
    scene::{field_value, parse_css_color, DesignScene, Layer, Shape, StyleAction},
    theme::{palette, AppThemeMode, Palette},
};
use cboard_core::{scene::SceneNodeKind, style::StyleSlot};
use gpui_kit::{
    assets::IconName as AssetIcon,
    component::{
        button::{Button, ButtonVariants as _},
        input::{Input, InputEvent, InputState},
        Icon, Sizable as _,
    },
    div,
    prelude::FluentBuilder as _,
    px, AnyElement, App, AppContext as _, Context, Entity, EventEmitter, Focusable as _, Hsla,
    InteractiveElement as _, IntoElement, MouseButton, ParentElement as _, Render,
    StatefulInteractiveElement as _, Styled as _, Subscription, TestSupportExt as _, Window,
};
use serde_json::Value;
use std::{collections::HashSet, sync::Arc};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum InspectorField {
    X,
    Y,
    W,
    H,
    Radius,
    Opacity,
    StrokeWidth,
    FontSize,
    TextContent,
    GridSize,
    ColumnCount,
    ColumnMargin,
    ColumnGutter,
    LayoutGap,
    LayoutPadding,
}

impl InspectorField {
    pub fn meta_key(self) -> &'static str {
        match self {
            Self::X => "x",
            Self::Y => "y",
            Self::W => "w",
            Self::H => "h",
            Self::Radius => "radius",
            Self::Opacity => "opacity",
            Self::StrokeWidth => "stroke_width",
            Self::FontSize => "font_size",
            Self::TextContent => "text",
            Self::GridSize => crate::scene::GRID_SIZE,
            Self::ColumnCount => crate::scene::COLUMN_COUNT,
            Self::ColumnMargin => crate::scene::COLUMN_MARGIN,
            Self::ColumnGutter => crate::scene::COLUMN_GUTTER,
            Self::LayoutGap => cboard_core::layout::GAP,
            Self::LayoutPadding => cboard_core::layout::PADDING,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ColorTarget {
    Fill,
    Stroke,
    Grid,
}

impl ColorTarget {
    pub fn meta_key(self) -> &'static str {
        match self {
            Self::Fill => "fill",
            Self::Stroke => "stroke",
            Self::Grid => crate::scene::GRID_COLOR,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Fill => "Fill Color",
            Self::Stroke => "Stroke Color",
            Self::Grid => "Grid Color",
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum InspectorEvent {
    CommitField {
        node_id: String,
        field: InspectorField,
        raw: String,
    },
    OpenColorPicker {
        node_id: String,
        target: ColorTarget,
        current: Option<String>,
    },
    ClearColor {
        node_id: String,
        target: ColorTarget,
    },
    DeleteSelection,
    Style {
        node_id: String,
        slot: StyleSlot,
        action: StyleAction,
    },
    CopyCss,
    ToggleColumns {
        node_id: String,
    },
    ToggleGrid {
        node_id: String,
    },
    SetFrameSize {
        node_id: String,
        w: f64,
        h: f64,
    },
    /// Links the layer to the frame `target`, or removes its link.
    SetLink {
        node_id: String,
        target: Option<String>,
    },
    ShowFrame {
        id: String,
    },
    ToggleHidden {
        node_id: String,
    },
    Component(crate::canvas_view::ComponentAction),
    /// A layout setting of a stack or of a layer in one.
    SetLayout {
        node_id: String,
        key: &'static str,
        value: Value,
    },
}

pub struct InspectorView {
    theme_mode: AppThemeMode,
    editable: bool,
    scene: Option<Arc<DesignScene>>,
    selected_layers: Vec<String>,
    active_color_target: Option<ColorTarget>,
    presets_open: bool,
    links_open: bool,
    icons_open: bool,
    icon_search: Option<Entity<InputState>>,
    style_panel: styles::StylePanel,

    x_input: Entity<InputState>,
    y_input: Entity<InputState>,
    w_input: Entity<InputState>,
    h_input: Entity<InputState>,
    radius_input: Entity<InputState>,
    opacity_input: Entity<InputState>,
    stroke_width_input: Entity<InputState>,
    font_size_input: Entity<InputState>,
    text_input: Entity<InputState>,
    grid_size_input: Entity<InputState>,
    /// Count, margin and gutter.
    column_inputs: [Entity<InputState>; 3],
    gap_input: Entity<InputState>,
    padding_input: Entity<InputState>,

    dirty_fields: HashSet<InspectorField>,
    force_sync_field: Option<InspectorField>,
    force_sync_all: bool,
    syncing_inputs: bool,
    pending_input_sync: bool,
    last_synced_node: Option<String>,
    _subscriptions: Vec<Subscription>,
}

impl EventEmitter<InspectorEvent> for InspectorView {}

impl InspectorView {
    pub fn new(theme_mode: AppThemeMode, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let x_input = cx.new(|cx| InputState::new(window, cx));
        let y_input = cx.new(|cx| InputState::new(window, cx));
        let w_input = cx.new(|cx| InputState::new(window, cx));
        let h_input = cx.new(|cx| InputState::new(window, cx));
        let radius_input = cx.new(|cx| InputState::new(window, cx));
        let opacity_input = cx.new(|cx| InputState::new(window, cx));
        let stroke_width_input = cx.new(|cx| InputState::new(window, cx));
        let font_size_input = cx.new(|cx| InputState::new(window, cx));
        let text_input = cx.new(|cx| InputState::new(window, cx).placeholder("Text"));
        let grid_size_input = cx.new(|cx| InputState::new(window, cx));
        let column_inputs = [(); 3].map(|()| cx.new(|cx| InputState::new(window, cx)));
        let gap_input = cx.new(|cx| InputState::new(window, cx));
        let padding_input = cx.new(|cx| InputState::new(window, cx));

        let style_panel = styles::StylePanel::new(window, cx);
        let mut subs = style_panel.observe(cx);
        for (field, entity) in [
            (InspectorField::X, &x_input),
            (InspectorField::Y, &y_input),
            (InspectorField::W, &w_input),
            (InspectorField::H, &h_input),
            (InspectorField::Radius, &radius_input),
            (InspectorField::Opacity, &opacity_input),
            (InspectorField::StrokeWidth, &stroke_width_input),
            (InspectorField::FontSize, &font_size_input),
            (InspectorField::TextContent, &text_input),
            (InspectorField::GridSize, &grid_size_input),
            (InspectorField::ColumnCount, &column_inputs[0]),
            (InspectorField::ColumnMargin, &column_inputs[1]),
            (InspectorField::ColumnGutter, &column_inputs[2]),
            (InspectorField::LayoutGap, &gap_input),
            (InspectorField::LayoutPadding, &padding_input),
        ] {
            let sub = cx.subscribe(entity, move |this, input, ev: &InputEvent, cx| {
                if this.syncing_inputs {
                    return;
                }
                match ev {
                    InputEvent::Change => {
                        this.dirty_fields.insert(field);
                    }
                    InputEvent::PressEnter { .. } => {
                        this.force_sync_field = Some(field);
                        this.commit_field_if_dirty(field, &input, cx);
                    }
                    // A project that takes no edits would drop the value: it stays in the field.
                    InputEvent::Blur if this.editable => {
                        this.commit_field_if_dirty(field, &input, cx);
                    }
                    InputEvent::Blur | InputEvent::Focus => {}
                }
            });
            subs.push(sub);
            subs.push(cx.observe(entity, |_, _, cx| cx.notify()));
        }

        Self {
            theme_mode,
            editable: true,
            scene: None,
            selected_layers: Vec::new(),
            active_color_target: None,
            presets_open: false,
            links_open: false,
            icons_open: false,
            icon_search: None,
            style_panel,
            x_input,
            y_input,
            w_input,
            h_input,
            radius_input,
            opacity_input,
            stroke_width_input,
            font_size_input,
            text_input,
            grid_size_input,
            column_inputs,
            gap_input,
            padding_input,
            dirty_fields: HashSet::new(),
            force_sync_field: None,
            force_sync_all: false,
            syncing_inputs: false,
            pending_input_sync: false,
            last_synced_node: None,
            _subscriptions: subs,
        }
    }

    fn input_entries(&self) -> [(InspectorField, &Entity<InputState>); 15] {
        [
            (InspectorField::X, &self.x_input),
            (InspectorField::Y, &self.y_input),
            (InspectorField::W, &self.w_input),
            (InspectorField::H, &self.h_input),
            (InspectorField::Radius, &self.radius_input),
            (InspectorField::Opacity, &self.opacity_input),
            (InspectorField::StrokeWidth, &self.stroke_width_input),
            (InspectorField::FontSize, &self.font_size_input),
            (InspectorField::TextContent, &self.text_input),
            (InspectorField::GridSize, &self.grid_size_input),
            (InspectorField::ColumnCount, &self.column_inputs[0]),
            (InspectorField::ColumnMargin, &self.column_inputs[1]),
            (InspectorField::ColumnGutter, &self.column_inputs[2]),
            (InspectorField::LayoutGap, &self.gap_input),
            (InspectorField::LayoutPadding, &self.padding_input),
        ]
    }

    fn commit_field_if_dirty(
        &mut self,
        field: InspectorField,
        input: &Entity<InputState>,
        cx: &mut Context<Self>,
    ) {
        if !self.dirty_fields.remove(&field) {
            return;
        }
        let Some(node_id) = self.primary_selected_id().map(str::to_owned) else {
            return;
        };
        let raw = input.read(cx).value().to_string();
        self.pending_input_sync = true;
        cx.emit(InspectorEvent::CommitField {
            node_id,
            field,
            raw,
        });
    }

    fn primary_selected_id(&self) -> Option<&str> {
        (self.selected_layers.len() == 1).then(|| self.selected_layers[0].as_str())
    }

    pub fn set_theme_mode(&mut self, mode: AppThemeMode, cx: &mut Context<Self>) {
        if self.theme_mode != mode {
            self.theme_mode = mode;
            cx.notify();
        }
    }

    pub fn set_editable(&mut self, editable: bool, cx: &mut Context<Self>) {
        if self.editable != editable {
            self.editable = editable;
            cx.notify();
        }
    }

    pub fn set_active_color_target(&mut self, target: Option<ColorTarget>, cx: &mut Context<Self>) {
        if self.active_color_target != target {
            self.active_color_target = target;
            cx.notify();
        }
    }

    /// A field of the selected layer was edited and is not submitted yet.
    pub fn has_unsaved_fields(&self) -> bool {
        !self.dirty_fields.is_empty() && self.primary_selected_id().is_some()
    }

    pub fn take_dirty_fields(
        &mut self,
        cx: &mut Context<Self>,
    ) -> Vec<(String, InspectorField, String)> {
        if self.dirty_fields.is_empty() {
            return Vec::new();
        }
        let Some(node_id) = self.primary_selected_id().map(str::to_owned) else {
            self.dirty_fields.clear();
            return Vec::new();
        };
        let dirty = std::mem::take(&mut self.dirty_fields);
        let mut out = Vec::new();
        for (field, input) in self.input_entries() {
            if dirty.contains(&field) {
                let raw = input.read(cx).value().to_string();
                out.push((node_id.clone(), field, raw));
            }
        }
        if !out.is_empty() {
            self.pending_input_sync = true;
            cx.notify();
        }
        out
    }

    pub fn revert_dirty_and_sync(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.dirty_fields.clear();
        self.force_sync_field = None;
        self.force_sync_all = true;
        self.pending_input_sync = true;
        self.sync_inputs_if_needed(window, cx);
        cx.notify();
    }

    pub fn force_sync_all(&mut self, cx: &mut Context<Self>) {
        self.dirty_fields.clear();
        self.force_sync_field = None;
        self.force_sync_all = true;
        self.pending_input_sync = true;
        cx.notify();
    }

    pub fn set_state(
        &mut self,
        scene: Option<Arc<DesignScene>>,
        selected_layers: Vec<String>,
        cx: &mut Context<Self>,
    ) {
        self.scene = scene;
        self.selected_layers = selected_layers;
        let next_primary = self.primary_selected_id().map(str::to_owned);
        if next_primary != self.last_synced_node {
            self.links_open = false;
            self.icons_open = false;
            self.dirty_fields.clear();
            self.force_sync_field = None;
            self.style_panel.close();
        }
        self.pending_input_sync = true;
        cx.notify();
    }

    pub fn is_any_input_focused(&self, window: &Window, cx: &App) -> bool {
        self.input_entries()
            .into_iter()
            .map(|(_, input)| input)
            .chain(self.style_panel.inputs())
            .chain(self.icon_search.as_ref())
            .any(|input| input.focus_handle(cx).is_focused(window))
    }

    fn sync_inputs_if_needed(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.pending_input_sync {
            return;
        }
        self.pending_input_sync = false;
        let primary_id = self.primary_selected_id().map(str::to_owned);
        let node_changed = primary_id != self.last_synced_node;
        self.last_synced_node = primary_id.clone();

        let Some(layer) = primary_id
            .as_deref()
            .and_then(|id| self.scene.as_ref().and_then(|s| s.get(id)))
            .cloned()
        else {
            self.force_sync_field = None;
            return;
        };

        let forced = self.force_sync_field.take();
        let force_all = std::mem::take(&mut self.force_sync_all);
        self.syncing_inputs = true;
        let updates: Vec<(Entity<InputState>, String)> = self
            .input_entries()
            .into_iter()
            .filter_map(|(field, entity)| {
                let skip = !node_changed
                    && !force_all
                    && forced != Some(field)
                    && (self.dirty_fields.contains(&field)
                        || entity.focus_handle(cx).is_focused(window));
                if skip {
                    return None;
                }
                let val = field_value(&layer, field.meta_key());
                (entity.read(cx).value().as_ref() != val.as_str()).then(|| (entity.clone(), val))
            })
            .collect();
        for (entity, val) in updates {
            entity.update(cx, |state, cx| {
                state.set_value(val, window, cx);
            });
        }
        self.syncing_inputs = false;
    }

    fn render_single_layer(
        &self,
        p: Palette,
        layer: &Layer,
        icon_section: Option<AnyElement>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let node_id = layer.node.id.clone();
        let editable = self.editable;
        let fill_raw = layer
            .node
            .meta
            .get("fill")
            .and_then(Value::as_str)
            .map(str::to_owned);
        let stroke_raw = layer
            .node
            .meta
            .get("stroke")
            .and_then(Value::as_str)
            .map(str::to_owned);
        let fill_disp = field_value(layer, "fill");
        let stroke_disp = field_value(layer, "stroke");
        let fill_swatch = parse_css_color(&fill_disp);
        let stroke_swatch = parse_css_color(&stroke_disp);
        let has_box = layer.local.is_some();
        // A locked layer keeps its place and size.
        let placeable = editable && !layer.locked;
        // A stack says where its children are.
        let stacked = self.scene.as_ref().is_some_and(|s| s.in_stack(&node_id));
        // A group paints nothing of its own.
        let is_group = layer.kind == Some(SceneNodeKind::Group);
        // An icon is lines only.
        let is_icon = layer.shape == Shape::Icon;

        div()
            .id("inspector-fields")
            .p(px(12.0))
            .flex()
            .flex_col()
            .gap(px(10.0))
            .child(
                div()
                    .p(px(10.0))
                    .rounded(px(8.0))
                    .bg(p.surface_2)
                    .border_1()
                    .border_color(p.border)
                    .flex()
                    .items_center()
                    .gap(px(10.0))
                    .child(
                        div()
                            .size(px(28.0))
                            .rounded(px(6.0))
                            .bg(p.surface)
                            .border_1()
                            .border_color(p.border)
                            .flex()
                            .items_center()
                            .justify_center()
                            .flex_none()
                            .child(shape_icon(layer.shape, p.accent_text)),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .gap(px(2.0))
                            .child(
                                div()
                                    .id("inspector-layer-title")
                                    .test_support()
                                    .min_w_0()
                                    .text_size(px(13.0))
                                    .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                                    .text_color(p.text)
                                    .truncate()
                                    .child(layer.label()),
                            )
                            .child(
                                div()
                                    .min_w_0()
                                    .text_size(px(10.5))
                                    .text_color(p.text_3)
                                    .truncate()
                                    .child(format!(
                                        "{} · {}",
                                        if is_group {
                                            "Group"
                                        } else {
                                            shape_display_name(layer.shape)
                                        },
                                        layer.node.id
                                    )),
                            ),
                    ),
            )
            .child(prop_section(
                p,
                "POSITION",
                div()
                    .flex()
                    .gap(px(8.0))
                    .child(labeled_input(
                        p,
                        "inspector-x",
                        "X",
                        &self.x_input,
                        placeable && has_box && !stacked,
                    ))
                    .child(labeled_input(
                        p,
                        "inspector-y",
                        "Y",
                        &self.y_input,
                        placeable && has_box && !stacked,
                    ))
                    .into_any_element(),
            ))
            .child(prop_section(
                p,
                "SIZE",
                div()
                    .flex()
                    .gap(px(8.0))
                    .child(labeled_input(
                        p,
                        "inspector-w",
                        "W",
                        &self.w_input,
                        placeable && has_box,
                    ))
                    .child(labeled_input(
                        p,
                        "inspector-h",
                        "H",
                        &self.h_input,
                        placeable && has_box,
                    ))
                    .into_any_element(),
            ))
            .children(self.layout_sections(p, layer, placeable, cx))
            .when(layer.shape == Shape::Frame, |this| {
                this.children(self.frame_sections(p, layer, placeable, cx))
                    .child(self.grid_section(p, layer, cx))
            })
            .children(self.link_section(p, layer, cx))
            .children(icon_section)
            .when(!is_group, |this| {
                this.child(prop_section(
                    p,
                    "APPEARANCE",
                    div()
                        .flex()
                        .gap(px(8.0))
                        .when(!is_icon, |row| {
                            row.child(labeled_input(
                                p,
                                "inspector-radius",
                                "R",
                                &self.radius_input,
                                editable,
                            ))
                        })
                        .child(labeled_input(
                            p,
                            "inspector-opacity",
                            "Op",
                            &self.opacity_input,
                            editable,
                        ))
                        .into_any_element(),
                ))
                .child(prop_section(
                    p,
                    "FILL & STROKE",
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(7.0))
                        .when(!is_icon, |column| {
                            column
                                .child(self.color_row(
                                    p,
                                    &node_id,
                                    ColorTarget::Fill,
                                    "Fill",
                                    &fill_disp,
                                    fill_raw,
                                    fill_swatch,
                                    cx,
                                ))
                                .child(self.style_row(p, layer, StyleSlot::Fill, cx))
                        })
                        .child(self.color_row(
                            p,
                            &node_id,
                            ColorTarget::Stroke,
                            "Stroke",
                            &stroke_disp,
                            stroke_raw,
                            stroke_swatch,
                            cx,
                        ))
                        .child(self.style_row(p, layer, StyleSlot::Stroke, cx))
                        .child(labeled_input(
                            p,
                            "inspector-stroke-width",
                            "Width",
                            &self.stroke_width_input,
                            editable,
                        ))
                        .into_any_element(),
                ))
            })
            .when(layer.shape == Shape::Text, |this| {
                this.child(prop_section(
                    p,
                    "TEXT",
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(7.0))
                        .child(self.style_row(p, layer, StyleSlot::Text, cx))
                        .child(labeled_input(
                            p,
                            "inspector-font-size",
                            "Size",
                            &self.font_size_input,
                            editable,
                        ))
                        .child(
                            Input::new(&self.text_input)
                                .id("inspector-text-content")
                                .xsmall()
                                .disabled(!editable)
                                .aria_label("Text content"),
                        )
                        .into_any_element(),
                ))
            })
            .child(self.component_section(p, layer, cx))
            .child(
                Button::new("inspector-copy-css")
                    .small()
                    .label("Copy as CSS")
                    .on_click(cx.listener(|_, _, _, cx| {
                        cx.emit(InspectorEvent::CopyCss);
                    })),
            )
            .when(placeable, |this| {
                this.child(
                    div()
                        .pt(px(10.0))
                        .border_t_1()
                        .border_color(p.border)
                        .flex()
                        .flex_col()
                        .child(
                            Button::new("inspector-delete-btn")
                                .danger()
                                .small()
                                .icon(Icon::new(AssetIcon::Trash))
                                .label("Delete Layer")
                                .on_click(cx.listener(|_, _, _, cx| {
                                    cx.emit(InspectorEvent::DeleteSelection);
                                })),
                        ),
                )
            })
            .into_any_element()
    }

    #[allow(clippy::too_many_arguments)]
    fn color_row(
        &self,
        p: Palette,
        node_id: &str,
        target: ColorTarget,
        label: &str,
        display_val: &str,
        raw_val: Option<String>,
        swatch: Option<gpui_kit::Rgba>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let trigger_id = match target {
            ColorTarget::Fill => "inspector-fill-trigger",
            ColorTarget::Stroke => "inspector-stroke-trigger",
            ColorTarget::Grid => "inspector-grid-color-trigger",
        };
        let clear_id = match target {
            ColorTarget::Fill => "inspector-fill-clear",
            ColorTarget::Stroke => "inspector-stroke-clear",
            ColorTarget::Grid => "inspector-grid-color-clear",
        };
        let active = self.active_color_target == Some(target);
        let editable = self.editable;
        let nid_open = node_id.to_owned();
        let nid_clear = node_id.to_owned();
        let has_custom = raw_val.is_some();

        div()
            .flex()
            .items_center()
            .gap(px(4.0))
            .child(
                div()
                    .id(trigger_id)
                    .test_support()
                    .flex_1()
                    .min_w_0()
                    .px(px(8.0))
                    .py(px(5.0))
                    .rounded(px(6.0))
                    .bg(p.surface_2)
                    .border_1()
                    .border_color(if active { p.accent } else { p.border })
                    .when(editable, |this| {
                        this.cursor_pointer()
                            .hover(|st| st.bg(p.surface_3).border_color(p.border_strong))
                            .on_click(cx.listener(move |_, _, _, cx| {
                                cx.emit(InspectorEvent::OpenColorPicker {
                                    node_id: nid_open.clone(),
                                    target,
                                    current: raw_val.clone(),
                                });
                            }))
                    })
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
                                    .size(px(16.0))
                                    .rounded(px(4.0))
                                    .border_1()
                                    .border_color(p.border_strong)
                                    .bg(swatch.map(Hsla::from).unwrap_or(p.surface_3)),
                            )
                            .child(
                                div()
                                    .text_size(px(11.5))
                                    .text_color(p.text_2)
                                    .child(label.to_owned()),
                            ),
                    )
                    .child(
                        div()
                            .min_w_0()
                            .text_size(px(11.5))
                            .text_color(if has_custom { p.text } else { p.text_3 })
                            .truncate()
                            .child(display_val.to_owned()),
                    ),
            )
            .when(editable && has_custom, |this| {
                this.child(
                    div()
                        .id(clear_id)
                        .test_support()
                        .p(px(5.0))
                        .rounded(px(5.0))
                        .cursor_pointer()
                        .bg(p.surface_2)
                        .border_1()
                        .border_color(p.border)
                        .hover(|st| st.bg(p.surface_3))
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .on_click(cx.listener(move |_, _, _, cx| {
                            cx.emit(InspectorEvent::ClearColor {
                                node_id: nid_clear.clone(),
                                target,
                            });
                        }))
                        .child(Icon::new(AssetIcon::X).xsmall().text_color(p.text_3)),
                )
            })
            .into_any_element()
    }
}

impl Render for InspectorView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.sync_inputs_if_needed(window, cx);
        self.sync_style_inputs(window, cx);
        let p = palette(self.theme_mode);
        let sel_count = self.selected_layers.len();
        let single_layer = self
            .primary_selected_id()
            .and_then(|id| self.scene.as_ref().and_then(|s| s.get(id)))
            .cloned();

        div()
            .id("canvas-right-inspector")
            .size_full()
            .bg(p.surface_sidebar)
            .flex()
            .flex_col()
            .overflow_y_scroll()
            .child(
                div()
                    .px(px(12.0))
                    .py(px(9.0))
                    .border_b_1()
                    .border_color(p.border)
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .text_size(px(10.5))
                            .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                            .text_color(p.text_3)
                            .child("PROPERTIES"),
                    )
                    .child(
                        div()
                            .px(px(7.0))
                            .py(px(2.0))
                            .rounded(px(999.0))
                            .bg(if self.editable {
                                p.accent_soft
                            } else {
                                p.surface_2
                            })
                            .border_1()
                            .border_color(if self.editable { p.accent } else { p.border })
                            .text_size(px(10.5))
                            .font_weight(gpui_kit::FontWeight::MEDIUM)
                            .text_color(if self.editable {
                                p.accent_text
                            } else {
                                p.text_3
                            })
                            .child(if self.editable {
                                "Editable"
                            } else {
                                "Read-only"
                            }),
                    ),
            )
            .child(if sel_count > 1 {
                div()
                    .id("inspector-multi")
                    .test_support()
                    .p(px(14.0))
                    .flex()
                    .flex_col()
                    .gap(px(10.0))
                    .child(
                        div()
                            .text_size(px(13.0))
                            .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                            .text_color(p.text)
                            .child(format!("{sel_count} layers selected")),
                    )
                    .child(
                        div()
                            .text_size(px(12.0))
                            .text_color(p.text_3)
                            .child("Drag on canvas or press arrow keys to move all selected layers together."),
                    )
                    .when(self.editable, |this| {
                        this.child(
                            Button::new("inspector-multi-delete-btn")
                                .danger()
                                .small()
                                .icon(Icon::new(AssetIcon::Trash))
                                .label(format!("Delete {sel_count} Layers"))
                                .on_click(cx.listener(|_, _, _, cx| {
                                    cx.emit(InspectorEvent::DeleteSelection);
                                })),
                        )
                    })
                    .into_any_element()
            } else {
                match single_layer {
                    None => div()
                        .id("inspector-empty")
                        .flex_1()
                        .p(px(16.0))
                        .flex()
                        .items_center()
                        .justify_center()
                        .child(
                            div()
                                .w_full()
                                .p(px(16.0))
                                .rounded(px(10.0))
                                .bg(p.surface_2)
                                .border_1()
                                .border_color(p.border)
                                .flex()
                                .flex_col()
                                .items_center()
                                .gap(px(8.0))
                                .child(
                                    div()
                                        .size(px(32.0))
                                        .rounded(px(8.0))
                                        .bg(p.surface)
                                        .border_1()
                                        .border_color(p.border)
                                        .flex()
                                        .items_center()
                                        .justify_center()
                                        .child(
                                            Icon::new(AssetIcon::Layers)
                                                .small()
                                                .text_color(p.text_3),
                                        ),
                                )
                                .child(
                                    div()
                                        .text_size(px(12.5))
                                        .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                                        .text_color(p.text)
                                        .child("No layer selected"),
                                )
                                .child(
                                    div()
                                        .text_size(px(11.5))
                                        .text_color(p.text_3)
                                        .text_center()
                                        .child(
                                            "Select a layer on the canvas or in Layers to inspect and edit its properties.",
                                        ),
                                ),
                        )
                        .into_any_element(),
                    Some(layer) if Self::is_inside_copy(&layer) => {
                        self.render_inner_layer(p, &layer, cx)
                    }
                    Some(layer) if layer.copy.is_some() => self.render_copy(p, &layer, cx),
                    Some(layer) => {
                        let icon = self.icon_section(p, &layer, window, cx);
                        self.render_single_layer(p, &layer, icon, cx)
                    }
                }
            })
            .into_any_element()
    }
}

fn shape_display_name(shape: Shape) -> &'static str {
    match shape {
        Shape::Frame => "Frame",
        Shape::Rect => "Rectangle",
        Shape::Ellipse => "Ellipse",
        Shape::Text => "Text",
        Shape::Icon => "Icon",
        Shape::Other => "Layer",
    }
}

fn prop_section(p: Palette, title: &str, body: AnyElement) -> AnyElement {
    div()
        .pt(px(10.0))
        .border_t_1()
        .border_color(p.border)
        .flex()
        .flex_col()
        .gap(px(7.0))
        .child(
            div()
                .text_size(px(10.0))
                .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                .text_color(p.text_3)
                .child(title.to_owned()),
        )
        .child(body)
        .into_any_element()
}

fn labeled_input(
    p: Palette,
    id: &'static str,
    prefix_label: &'static str,
    state: &Entity<InputState>,
    enabled: bool,
) -> AnyElement {
    let prefix_w = if prefix_label.len() <= 2 {
        px(16.0)
    } else {
        px(36.0)
    };
    div()
        .flex_1()
        .min_w_0()
        .flex()
        .items_center()
        .gap(px(5.0))
        .child(
            div()
                .w(prefix_w)
                .text_size(px(11.0))
                .font_weight(gpui_kit::FontWeight::MEDIUM)
                .text_color(p.text_3)
                .flex_none()
                .child(prefix_label),
        )
        .child(
            div().flex_1().min_w_0().child(
                Input::new(state)
                    .id(id)
                    .xsmall()
                    .disabled(!enabled)
                    .aria_label(prefix_label),
            ),
        )
        .into_any_element()
}
