//! Reusable visual color picker popover (#340): HSV saturation/value square, hue slider,
//! opacity slider, validated hex input, "None" transparent toggle, and curated preset swatches.
//!
//! Intentionally decoupled from `DesignScene` and `CboardApp` so Canvas, Notebooks, and future
//! surfaces can reuse it directly.

use crate::theme::{palette, AppThemeMode};
use gpui_kit::{
    assets::IconName as AssetIcon,
    bounds, canvas,
    component::{
        button::{Button, ButtonVariants as _},
        input::{Input, InputEvent, InputState},
        Icon, Sizable as _,
    },
    div, fill, linear_color_stop, linear_gradient, point,
    prelude::FluentBuilder as _,
    px, rgba, size, AppContext as _, Bounds, Context, Entity, EventEmitter, FocusHandle,
    Focusable as _, Hsla, InteractiveElement as _, IntoElement, MouseButton, MouseMoveEvent,
    ParentElement as _, Pixels, Render, Rgba, SharedString, StatefulInteractiveElement as _,
    Styled as _, Subscription, TestSupportExt as _, Window,
};
use std::{cell::Cell, rc::Rc};

pub const CURATED_SWATCHES: [&str; 16] = [
    "#ffffff", "#d4d4d8", "#52525b", "#18181b", "#ef4444", "#f97316", "#f59e0b", "#eab308",
    "#22c55e", "#14b8a6", "#06b6d4", "#3b82f6", "#6366f1", "#8b5cf6", "#ec4899", "#f43f5e",
];

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Hsva {
    /// Hue in degrees `[0.0, 360.0)`.
    pub h: f32,
    /// Saturation in `[0.0, 1.0]`.
    pub s: f32,
    /// Value/brightness in `[0.0, 1.0]`.
    pub v: f32,
    /// Alpha in `[0.0, 1.0]`.
    pub a: f32,
}

impl Default for Hsva {
    fn default() -> Self {
        Self {
            h: 217.0,
            s: 0.76,
            v: 0.96,
            a: 1.0,
        }
    }
}

pub fn hsva_to_rgba(hsva: Hsva) -> Rgba {
    let h = hsva.h.rem_euclid(360.0);
    let s = hsva.s.clamp(0.0, 1.0);
    let v = hsva.v.clamp(0.0, 1.0);
    let a = hsva.a.clamp(0.0, 1.0);

    let c = v * s;
    let x = c * (1.0 - ((h / 60.0) % 2.0 - 1.0).abs());
    let m = v - c;

    let (r1, g1, b1) = match h {
        h if h < 60.0 => (c, x, 0.0),
        h if h < 120.0 => (x, c, 0.0),
        h if h < 180.0 => (0.0, c, x),
        h if h < 240.0 => (0.0, x, c),
        h if h < 300.0 => (x, 0.0, c),
        _ => (c, 0.0, x),
    };

    Rgba {
        r: (r1 + m).clamp(0.0, 1.0),
        g: (g1 + m).clamp(0.0, 1.0),
        b: (b1 + m).clamp(0.0, 1.0),
        a,
    }
}

pub fn rgba_to_hsva(c: Rgba) -> Hsva {
    let r = c.r.clamp(0.0, 1.0);
    let g = c.g.clamp(0.0, 1.0);
    let b = c.b.clamp(0.0, 1.0);
    let a = c.a.clamp(0.0, 1.0);

    let max = r.max(g).max(b);
    let min = r.min(g).min(b);
    let delta = max - min;

    let h = if delta <= 1e-6 {
        0.0
    } else if (max - r).abs() <= 1e-6 {
        60.0 * (((g - b) / delta).rem_euclid(6.0))
    } else if (max - g).abs() <= 1e-6 {
        60.0 * (((b - r) / delta) + 2.0)
    } else {
        60.0 * (((r - g) / delta) + 4.0)
    };

    let s = if max <= 1e-6 { 0.0 } else { delta / max };
    Hsva {
        h: h.rem_euclid(360.0),
        s,
        v: max,
        a,
    }
}

pub fn rgba_to_hex(c: Rgba) -> String {
    let r = (c.r.clamp(0.0, 1.0) * 255.0).round() as u8;
    let g = (c.g.clamp(0.0, 1.0) * 255.0).round() as u8;
    let b = (c.b.clamp(0.0, 1.0) * 255.0).round() as u8;
    let a = (c.a.clamp(0.0, 1.0) * 255.0).round() as u8;
    if a == 255 {
        format!("#{r:02x}{g:02x}{b:02x}")
    } else {
        format!("#{r:02x}{g:02x}{b:02x}{a:02x}")
    }
}

pub fn parse_hex_color(raw: &str) -> Option<Rgba> {
    let trimmed = raw.trim();
    let hex_str = trimmed.strip_prefix('#').unwrap_or(trimmed);
    if !hex_str.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    let bytes = hex_str.as_bytes();
    let expand = |b: u8| -> Option<u8> {
        let n = (b as char).to_digit(16)? as u8;
        Some(n * 17)
    };
    let (r, g, b, a) = match bytes.len() {
        3 => (expand(bytes[0])?, expand(bytes[1])?, expand(bytes[2])?, 255),
        4 => (
            expand(bytes[0])?,
            expand(bytes[1])?,
            expand(bytes[2])?,
            expand(bytes[3])?,
        ),
        6 => (
            u8::from_str_radix(&hex_str[0..2], 16).ok()?,
            u8::from_str_radix(&hex_str[2..4], 16).ok()?,
            u8::from_str_radix(&hex_str[4..6], 16).ok()?,
            255,
        ),
        8 => (
            u8::from_str_radix(&hex_str[0..2], 16).ok()?,
            u8::from_str_radix(&hex_str[2..4], 16).ok()?,
            u8::from_str_radix(&hex_str[4..6], 16).ok()?,
            u8::from_str_radix(&hex_str[6..8], 16).ok()?,
        ),
        _ => return None,
    };
    let packed = ((r as u32) << 24) | ((g as u32) << 16) | ((b as u32) << 8) | (a as u32);
    Some(rgba(packed))
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum ParsedCssColor {
    None,
    Rgba(Rgba),
}

pub fn parse_css_color(raw: &str) -> Option<Rgba> {
    match parse_css_color_or_none(raw)? {
        ParsedCssColor::None => None,
        ParsedCssColor::Rgba(c) => Some(c),
    }
}

pub fn parse_css_color_or_none(raw: &str) -> Option<ParsedCssColor> {
    let s = raw.trim().to_ascii_lowercase();
    if s.is_empty() {
        return None;
    }
    if s == "none" {
        return Some(ParsedCssColor::None);
    }
    if s == "transparent" {
        return Some(ParsedCssColor::Rgba(rgba(0x0000_0000)));
    }
    match s.as_str() {
        "white" => return Some(ParsedCssColor::Rgba(rgba(0xffff_ffff))),
        "black" => return Some(ParsedCssColor::Rgba(rgba(0x0000_00ff))),
        "red" => return Some(ParsedCssColor::Rgba(rgba(0xef44_44ff))),
        "blue" => return Some(ParsedCssColor::Rgba(rgba(0x3b82_f6ff))),
        "green" => return Some(ParsedCssColor::Rgba(rgba(0x22c5_5eff))),
        "yellow" => return Some(ParsedCssColor::Rgba(rgba(0xeab3_08ff))),
        "orange" => return Some(ParsedCssColor::Rgba(rgba(0xf973_16ff))),
        "purple" => return Some(ParsedCssColor::Rgba(rgba(0xa855_f7ff))),
        "gray" | "grey" => return Some(ParsedCssColor::Rgba(rgba(0x9ca3_afff))),
        "slate" => return Some(ParsedCssColor::Rgba(rgba(0x6474_8bff))),
        _ => {}
    }

    if s.starts_with('#') {
        return parse_hex_color(&s).map(ParsedCssColor::Rgba);
    }

    if let Some(inner) = s
        .strip_prefix("rgba(")
        .and_then(|rest| rest.strip_suffix(')'))
    {
        let parts: Vec<&str> = inner.split(',').map(str::trim).collect();
        if parts.len() == 4 {
            let r = parse_channel(parts[0])?;
            let g = parse_channel(parts[1])?;
            let b = parse_channel(parts[2])?;
            let a_f: f32 = parts[3].parse().ok()?;
            if !a_f.is_finite() {
                return None;
            }
            let a = (a_f.clamp(0.0, 1.0) * 255.0).round() as u8;
            return Some(ParsedCssColor::Rgba(rgba(
                ((r as u32) << 24) | ((g as u32) << 16) | ((b as u32) << 8) | (a as u32),
            )));
        }
    }

    if let Some(inner) = s
        .strip_prefix("rgb(")
        .and_then(|rest| rest.strip_suffix(')'))
    {
        let parts: Vec<&str> = inner.split(',').map(str::trim).collect();
        if parts.len() == 3 {
            let r = parse_channel(parts[0])?;
            let g = parse_channel(parts[1])?;
            let b = parse_channel(parts[2])?;
            return Some(ParsedCssColor::Rgba(rgba(
                ((r as u32) << 24) | ((g as u32) << 16) | ((b as u32) << 8) | 255,
            )));
        }
    }

    None
}

fn parse_channel(raw: &str) -> Option<u8> {
    let f: f32 = raw.parse().ok()?;
    if !f.is_finite() {
        return None;
    }
    Some(f.clamp(0.0, 255.0).round() as u8)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ColorPickerEvent {
    Preview(String),
    Commit(String),
    /// The eyedropper button was pressed; the host owns the sampling mode.
    ToggleEyedropper,
    Close,
}

fn paint_gradient(window: &mut Window, b: Bounds<Pixels>, angle: f32, from: Hsla, to: Hsla) {
    window.paint_quad(fill(
        b,
        linear_gradient(
            angle,
            linear_color_stop(from, 0.0),
            linear_color_stop(to, 1.0),
        ),
    ));
}

fn pure_hue(degrees: f32) -> Hsla {
    Hsla::from(hsva_to_rgba(Hsva {
        h: degrees,
        s: 1.0,
        v: 1.0,
        a: 1.0,
    }))
}

/// Red -> Yellow -> Green -> Cyan -> Blue -> Magenta -> Red as six adjacent 2-stop gradients.
/// Between neighbouring primaries sRGB interpolation equals the HSV hue ramp, so it is exact.
fn paint_hue_spectrum(window: &mut Window, b: Bounds<Pixels>) {
    let (ox, oy) = (f32::from(b.origin.x), f32::from(b.origin.y));
    let (w, h) = (f32::from(b.size.width), f32::from(b.size.height));
    for i in 0..6 {
        let x0 = ox + w * i as f32 / 6.0;
        let x1 = ox + w * (i + 1) as f32 / 6.0;
        // Each segment runs 1px under its right neighbour so a fractional-pixel edge can't leave a
        // seam; the end stop moves back to `x1` so colours stay aligned.
        let x_end = if i == 5 { x1 } else { (x1 + 1.0).min(ox + w) };
        let end_stop = (x1 - x0) / (x_end - x0);
        window.paint_quad(fill(
            bounds(point(px(x0), px(oy)), size(px(x_end - x0), px(h))),
            linear_gradient(
                90.0,
                linear_color_stop(pure_hue(i as f32 * 60.0), 0.0),
                linear_color_stop(pure_hue((i + 1) as f32 * 60.0), end_stop),
            ),
        ));
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PickerDrag {
    Sv,
    Hue,
    Alpha,
}

pub struct ColorPickerView {
    title: SharedString,
    focus_handle: FocusHandle,
    theme_mode: AppThemeMode,
    hsva: Hsva,
    is_none: bool,
    allow_alpha: bool,
    allow_none: bool,
    hex_input: Entity<InputState>,
    syncing_hex: bool,
    pending_hex_sync: bool,
    hex_dirty: bool,
    drag: Option<PickerDrag>,
    eyedropper_active: bool,
    eyedropper_hidden: bool,
    sv_bounds: Rc<Cell<Option<Bounds<Pixels>>>>,
    hue_bounds: Rc<Cell<Option<Bounds<Pixels>>>>,
    alpha_bounds: Rc<Cell<Option<Bounds<Pixels>>>>,
    _sub: Subscription,
}

impl EventEmitter<ColorPickerEvent> for ColorPickerView {}

impl ColorPickerView {
    pub fn new(theme_mode: AppThemeMode, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let focus_handle = cx.focus_handle();
        let hex_input = cx.new(|cx| InputState::new(window, cx).placeholder("#3b82f6"));
        let sub = cx.subscribe(&hex_input, |this, input, ev: &InputEvent, cx| {
            if this.syncing_hex {
                return;
            }
            match ev {
                InputEvent::Change => {
                    this.hex_dirty = true;
                }
                InputEvent::PressEnter { .. } | InputEvent::Blur if this.hex_dirty => {
                    let raw = input.read(cx).value().to_string();
                    this.apply_hex_text(&raw, cx);
                }
                _ => {}
            }
        });
        let mut view = Self {
            title: "Color".into(),
            focus_handle,
            theme_mode,
            hsva: Hsva::default(),
            is_none: false,
            allow_alpha: true,
            allow_none: true,
            hex_input,
            syncing_hex: false,
            pending_hex_sync: true,
            hex_dirty: false,
            drag: None,
            eyedropper_active: false,
            eyedropper_hidden: false,
            sv_bounds: Rc::new(Cell::new(None)),
            hue_bounds: Rc::new(Cell::new(None)),
            alpha_bounds: Rc::new(Cell::new(None)),
            _sub: sub,
        };
        view.sync_hex_field(Some(window), cx);
        view
    }

    pub fn set_theme_mode(&mut self, mode: AppThemeMode, cx: &mut Context<Self>) {
        if self.theme_mode != mode {
            self.theme_mode = mode;
            cx.notify();
        }
    }

    pub fn set_title(&mut self, title: impl Into<SharedString>, cx: &mut Context<Self>) {
        self.title = title.into();
        cx.notify();
    }

    pub fn set_color(
        &mut self,
        raw: Option<&str>,
        allow_alpha: bool,
        allow_none: bool,
        window: Option<&mut Window>,
        cx: &mut Context<Self>,
    ) {
        self.allow_alpha = allow_alpha;
        self.allow_none = allow_none;
        let trimmed = raw.map(str::trim).unwrap_or("");
        match parse_css_color_or_none(trimmed) {
            Some(ParsedCssColor::None) => {
                self.is_none = true;
                self.hsva.a = 0.0;
            }
            Some(ParsedCssColor::Rgba(parsed)) => {
                self.is_none = false;
                self.hsva = rgba_to_hsva(parsed);
                if !allow_alpha {
                    self.hsva.a = 1.0;
                }
            }
            None => {
                self.is_none = false;
                self.hsva = Hsva::default();
            }
        }
        self.drag = None;
        self.hex_dirty = false;
        self.sync_hex_field(window, cx);
        cx.notify();
    }

    /// For a host that has nothing to sample from.
    pub fn hide_eyedropper(&mut self) {
        self.eyedropper_hidden = true;
    }

    pub fn set_eyedropper_active(&mut self, active: bool, cx: &mut Context<Self>) {
        if self.eyedropper_active != active {
            self.eyedropper_active = active;
            cx.notify();
        }
    }

    pub fn cancel_drag(&mut self, cx: &mut Context<Self>) {
        if self.drag.take().is_some() {
            cx.notify();
        }
    }

    pub fn current_value(&self) -> String {
        if self.is_none {
            "none".to_owned()
        } else {
            rgba_to_hex(hsva_to_rgba(self.hsva))
        }
    }

    pub fn is_dragging(&self) -> bool {
        self.drag.is_some()
    }

    pub fn is_hex_focused(&self, window: &Window, cx: &gpui_kit::App) -> bool {
        self.hex_input.focus_handle(cx).is_focused(window)
    }

    pub fn select_swatch(
        &mut self,
        swatch: &str,
        window: Option<&mut Window>,
        cx: &mut Context<Self>,
    ) {
        if let Some(c) = parse_hex_color(swatch) {
            self.is_none = false;
            let mut next = rgba_to_hsva(c);
            if !self.allow_alpha {
                next.a = 1.0;
            }
            self.hsva = next;
            self.hex_dirty = false;
            self.sync_hex_field(window, cx);
            let out = self.current_value();
            cx.emit(ColorPickerEvent::Commit(out));
            cx.notify();
        }
    }

    pub fn select_none(&mut self, window: Option<&mut Window>, cx: &mut Context<Self>) {
        if !self.allow_none {
            return;
        }
        self.is_none = true;
        self.hex_dirty = false;
        self.sync_hex_field(window, cx);
        cx.emit(ColorPickerEvent::Commit("none".to_owned()));
        cx.notify();
    }

    fn apply_hex_text(&mut self, raw: &str, cx: &mut Context<Self>) {
        self.hex_dirty = false;
        let t = raw.trim();
        if t.eq_ignore_ascii_case("none") && self.allow_none {
            self.is_none = true;
            self.pending_hex_sync = true;
            cx.emit(ColorPickerEvent::Commit("none".to_owned()));
            cx.notify();
            return;
        }
        if let Some(c) = parse_css_color(t) {
            self.is_none = false;
            self.hsva = rgba_to_hsva(c);
            if !self.allow_alpha {
                self.hsva.a = 1.0;
            }
            self.pending_hex_sync = true;
            let val = self.current_value();
            cx.emit(ColorPickerEvent::Commit(val));
        } else {
            self.pending_hex_sync = true;
        }
        cx.notify();
    }

    fn sync_hex_field(&mut self, window: Option<&mut Window>, cx: &mut Context<Self>) {
        let display = self.current_value();
        if let Some(w) = window {
            self.syncing_hex = true;
            self.hex_input.update(cx, |input, cx| {
                input.set_value(display, w, cx);
            });
            self.syncing_hex = false;
            self.pending_hex_sync = false;
        } else {
            self.pending_hex_sync = true;
        }
    }

    fn update_from_pointer(
        &mut self,
        drag: PickerDrag,
        pos: gpui_kit::Point<Pixels>,
        emit: bool,
        cx: &mut Context<Self>,
    ) -> ColorPickerEvent {
        self.hex_dirty = false;
        let norm_xy = |b: Bounds<Pixels>| -> (f32, f32) {
            let w = f32::from(b.size.width).max(1.0);
            let h = f32::from(b.size.height).max(1.0);
            let nx = (f32::from(pos.x - b.origin.x) / w).clamp(0.0, 1.0);
            let ny = (f32::from(pos.y - b.origin.y) / h).clamp(0.0, 1.0);
            (nx, ny)
        };
        match drag {
            PickerDrag::Sv => {
                if let Some(b) = self.sv_bounds.get() {
                    let (nx, ny) = norm_xy(b);
                    self.is_none = false;
                    self.hsva.s = nx;
                    self.hsva.v = 1.0 - ny;
                    if self.hsva.a <= 0.0 {
                        self.hsva.a = 1.0;
                    }
                }
            }
            PickerDrag::Hue => {
                if let Some(b) = self.hue_bounds.get() {
                    let (nx, _) = norm_xy(b);
                    self.is_none = false;
                    self.hsva.h = (nx * 359.99).clamp(0.0, 359.99);
                    if self.hsva.a <= 0.0 {
                        self.hsva.a = 1.0;
                    }
                }
            }
            PickerDrag::Alpha => {
                if let Some(b) = self.alpha_bounds.get() {
                    let (nx, _) = norm_xy(b);
                    self.is_none = false;
                    self.hsva.a = nx;
                }
            }
        }
        self.pending_hex_sync = true;
        let ev = ColorPickerEvent::Preview(self.current_value());
        if emit {
            cx.emit(ev.clone());
        }
        cx.notify();
        ev
    }

    pub fn finish_mouse_move(
        &mut self,
        ev: &MouseMoveEvent,
        cx: &mut Context<Self>,
    ) -> Option<ColorPickerEvent> {
        let drag = self.drag?;
        if ev.pressed_button.is_none() {
            return Some(self.finish_drag(cx));
        }
        Some(self.update_from_pointer(drag, ev.position, false, cx))
    }

    pub fn finish_mouse_up(
        &mut self,
        button: MouseButton,
        cx: &mut Context<Self>,
    ) -> Option<ColorPickerEvent> {
        if button == MouseButton::Left && self.drag.is_some() {
            Some(self.finish_drag(cx))
        } else {
            None
        }
    }

    fn finish_drag(&mut self, cx: &mut Context<Self>) -> ColorPickerEvent {
        self.drag = None;
        let ev = ColorPickerEvent::Commit(self.current_value());
        cx.notify();
        ev
    }
}

impl Render for ColorPickerView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if self.pending_hex_sync && (!self.is_hex_focused(window, cx) || !self.hex_dirty) {
            self.sync_hex_field(Some(window), cx);
        }
        let p = palette(self.theme_mode);
        let hsva = self.hsva;
        let is_none = self.is_none;
        let current_rgba = hsva_to_rgba(hsva);
        let current_hex = self.current_value();
        let alpha_pct = if is_none {
            0
        } else {
            (hsva.a.clamp(0.0, 1.0) * 100.0).round() as u32
        };

        let sv_bounds = Rc::clone(&self.sv_bounds);
        let hue_bounds = Rc::clone(&self.hue_bounds);
        let alpha_bounds = Rc::clone(&self.alpha_bounds);
        let hue_for_sv = hsva.h;
        let sat_for_sv = hsva.s;
        let val_for_sv = hsva.v;
        let hue_for_bar = hsva.h;
        let alpha_for_bar = hsva.a;
        let rgb_for_alpha = Hsva { a: 1.0, ..hsva };
        let eyedropper_active = self.eyedropper_active;

        div()
            .id("color-picker-popover")
            .test_support()
            .track_focus(&self.focus_handle)
            .w(px(252.0))
            .p(px(12.0))
            .rounded(px(10.0))
            .bg(p.surface)
            .border_1()
            .border_color(p.border_strong)
            .shadow_lg()
            .flex()
            .flex_col()
            .gap(px(10.0))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(6.0))
                            .child(
                                Icon::new(AssetIcon::Palette)
                                    .xsmall()
                                    .text_color(p.accent_text),
                            )
                            .child(
                                div()
                                    .text_size(px(12.0))
                                    .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                                    .text_color(p.text)
                                    .child(self.title.clone()),
                            ),
                    )
                    .child(
                        Button::new("color-picker-close")
                            .ghost()
                            .xsmall()
                            .icon(Icon::new(AssetIcon::X))
                            .on_click(cx.listener(|_, _, _, cx| {
                                cx.emit(ColorPickerEvent::Close);
                            })),
                    ),
            )
            // Saturation / Value 2D square
            .child(
                div()
                    .id("color-picker-sv")
                    .test_support()
                    .w(px(226.0))
                    .h(px(132.0))
                    .rounded(px(6.0))
                    .overflow_hidden()
                    .border_1()
                    .border_color(p.border_strong)
                    .cursor_crosshair()
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|this, ev: &gpui_kit::MouseDownEvent, window, cx| {
                            this.hex_dirty = false;
                            this.focus_handle.focus(window, cx);
                            this.drag = Some(PickerDrag::Sv);
                            this.update_from_pointer(PickerDrag::Sv, ev.position, true, cx);
                            cx.stop_propagation();
                        }),
                    )
                    .child(
                        canvas(
                            move |b, _, _| b,
                            move |b, _, window, _| {
                                sv_bounds.set(Some(b));
                                let w = f32::from(b.size.width);
                                let h = f32::from(b.size.height);
                                let ox = f32::from(b.origin.x);
                                let oy = f32::from(b.origin.y);
                                // Two stacked gradients: white -> pure hue (left to right), then
                                // transparent black -> black (top to bottom). Exactly the HSV model.
                                paint_gradient(
                                    window,
                                    b,
                                    90.0,
                                    rgba(0xffff_ffff).into(),
                                    pure_hue(hue_for_sv),
                                );
                                paint_gradient(
                                    window,
                                    b,
                                    180.0,
                                    rgba(0x0000_0000).into(),
                                    rgba(0x0000_00ff).into(),
                                );
                                let tx = ox + sat_for_sv.clamp(0.0, 1.0) * w;
                                let ty = oy + (1.0 - val_for_sv.clamp(0.0, 1.0)) * h;
                                let outer = bounds(
                                    point(px(tx - 6.0), px(ty - 6.0)),
                                    size(px(12.0), px(12.0)),
                                );
                                let mut ring = fill(outer, rgba(0x0000_0000)).corner_radii(px(6.0));
                                ring.border_widths = px(2.0).into();
                                ring.border_color = rgba(0xffff_ffff).into();
                                window.paint_quad(ring);
                                let inner = bounds(
                                    point(px(tx - 4.0), px(ty - 4.0)),
                                    size(px(8.0), px(8.0)),
                                );
                                let mut inner_ring =
                                    fill(inner, rgba(0x0000_0000)).corner_radii(px(4.0));
                                inner_ring.border_widths = px(1.0).into();
                                inner_ring.border_color = rgba(0x1818_1bff).into();
                                window.paint_quad(inner_ring);
                            },
                        )
                        .size_full(),
                    ),
            )
            // Hue slider
            .child(
                div()
                    .id("color-picker-hue")
                    .test_support()
                    .w(px(226.0))
                    .h(px(14.0))
                    .rounded(px(7.0))
                    .overflow_hidden()
                    .border_1()
                    .border_color(p.border_strong)
                    .cursor_pointer()
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|this, ev: &gpui_kit::MouseDownEvent, window, cx| {
                            this.hex_dirty = false;
                            this.focus_handle.focus(window, cx);
                            this.drag = Some(PickerDrag::Hue);
                            this.update_from_pointer(PickerDrag::Hue, ev.position, true, cx);
                            cx.stop_propagation();
                        }),
                    )
                    .child(
                        canvas(
                            move |b, _, _| b,
                            move |b, _, window, _| {
                                hue_bounds.set(Some(b));
                                let w = f32::from(b.size.width);
                                let h = f32::from(b.size.height);
                                let ox = f32::from(b.origin.x);
                                let oy = f32::from(b.origin.y);
                                paint_hue_spectrum(window, b);
                                let tx = ox + (hue_for_bar / 360.0).clamp(0.0, 1.0) * w;
                                let thumb = bounds(
                                    point(px((tx - 3.0).clamp(ox, ox + w - 6.0)), px(oy + 1.0)),
                                    size(px(6.0), px(h - 2.0)),
                                );
                                let mut tq = fill(thumb, rgba(0xffff_ffff)).corner_radii(px(3.0));
                                tq.border_widths = px(1.0).into();
                                tq.border_color = rgba(0x1818_1bff).into();
                                window.paint_quad(tq);
                            },
                        )
                        .size_full(),
                    ),
            )
            // Alpha slider
            .when(self.allow_alpha, |this| {
                this.child(
                    div()
                        .id("color-picker-alpha")
                        .test_support()
                        .w(px(226.0))
                        .h(px(14.0))
                        .rounded(px(7.0))
                        .overflow_hidden()
                        .border_1()
                        .border_color(p.border_strong)
                        .cursor_pointer()
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(|this, ev: &gpui_kit::MouseDownEvent, window, cx| {
                                this.hex_dirty = false;
                                this.focus_handle.focus(window, cx);
                                this.drag = Some(PickerDrag::Alpha);
                                this.update_from_pointer(PickerDrag::Alpha, ev.position, true, cx);
                                cx.stop_propagation();
                            }),
                        )
                        .child(
                            canvas(
                                move |b, _, _| b,
                                move |b, _, window, _| {
                                    alpha_bounds.set(Some(b));
                                    let w = f32::from(b.size.width);
                                    let h = f32::from(b.size.height);
                                    let ox = f32::from(b.origin.x);
                                    let oy = f32::from(b.origin.y);
                                    let check = 7.0f32;
                                    let cols = (w / check).ceil() as usize;
                                    for r in 0..2usize {
                                        for c in 0..cols {
                                            let light = (r + c) % 2 == 0;
                                            let q = bounds(
                                                point(
                                                    px(ox + c as f32 * check),
                                                    px(oy + r as f32 * check),
                                                ),
                                                size(px(check), px(check)),
                                            );
                                            window.paint_quad(fill(
                                                q,
                                                if light {
                                                    rgba(0xe4e4_e7ff)
                                                } else {
                                                    rgba(0xa1a1_aaff)
                                                },
                                            ));
                                        }
                                    }
                                    let from = Hsla::from(Rgba {
                                        a: 0.0,
                                        ..hsva_to_rgba(rgb_for_alpha)
                                    });
                                    let to = Hsla::from(hsva_to_rgba(rgb_for_alpha));
                                    paint_gradient(window, b, 90.0, from, to);
                                    let tx = ox + alpha_for_bar.clamp(0.0, 1.0) * w;
                                    let thumb = bounds(
                                        point(px((tx - 3.0).clamp(ox, ox + w - 6.0)), px(oy + 1.0)),
                                        size(px(6.0), px(h - 2.0)),
                                    );
                                    let mut tq =
                                        fill(thumb, rgba(0xffff_ffff)).corner_radii(px(3.0));
                                    tq.border_widths = px(1.0).into();
                                    tq.border_color = rgba(0x1818_1bff).into();
                                    window.paint_quad(tq);
                                },
                            )
                            .size_full(),
                        ),
                )
            })
            // Hex input + swatch + None button
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(6.0))
                    .when(!self.eyedropper_hidden, |this| {
                        this.child(
                            div()
                                .id("color-picker-eyedropper")
                                .test_support()
                                .size(px(24.0))
                                .flex_none()
                                .flex()
                                .items_center()
                                .justify_center()
                                .rounded(px(5.0))
                                .border_1()
                                .border_color(if eyedropper_active {
                                    p.accent
                                } else {
                                    p.border_strong
                                })
                                .when(eyedropper_active, |this| this.bg(p.accent_soft))
                                .cursor_pointer()
                                .hover(|st| st.bg(p.surface_3))
                                .child(Icon::new(AssetIcon::Pipette).xsmall().text_color(
                                    if eyedropper_active {
                                        p.accent_text
                                    } else {
                                        p.text_2
                                    },
                                ))
                                .on_click(cx.listener(|_, _, _, cx| {
                                    cx.emit(ColorPickerEvent::ToggleEyedropper);
                                })),
                        )
                    })
                    .child(
                        div()
                            .size(px(24.0))
                            .flex_none()
                            .rounded(px(5.0))
                            .border_1()
                            .border_color(p.border_strong)
                            .bg(if is_none {
                                p.surface_2
                            } else {
                                Hsla::from(current_rgba)
                            }),
                    )
                    .child(
                        div().flex_1().min_w_0().child(
                            Input::new(&self.hex_input)
                                .id("color-picker-hex")
                                .xsmall()
                                .aria_label("Hex color"),
                        ),
                    )
                    .child(
                        div()
                            .w(px(34.0))
                            .text_size(px(11.0))
                            .text_color(p.text_3)
                            .child(format!("{alpha_pct}%")),
                    )
                    .when(self.allow_none, |this| {
                        this.child(
                            Button::new("color-picker-none")
                                .ghost()
                                .xsmall()
                                .label("None")
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.select_none(Some(window), cx);
                                })),
                        )
                    }),
            )
            // Curated swatches
            .child(div().flex().flex_wrap().gap(px(6.0)).children(
                CURATED_SWATCHES.iter().enumerate().map(|(idx, &hex_val)| {
                    let sw_rgba = parse_hex_color(hex_val).unwrap_or(rgba(0xffff_ffff));
                    let active = !is_none && current_hex.eq_ignore_ascii_case(hex_val);
                    div()
                        .id(format!("color-swatch-{idx}"))
                        .test_support()
                        .size(px(22.0))
                        .rounded(px(5.0))
                        .cursor_pointer()
                        .bg(Hsla::from(sw_rgba))
                        .border_1()
                        .border_color(if active { p.accent } else { p.border_strong })
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.select_swatch(hex_val, Some(window), cx);
                        }))
                }),
            ))
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hsva_rgba_round_trip_and_hex_conversion() {
        let samples = [
            rgba(0x3b82_f6ff),
            rgba(0xef44_44ff),
            rgba(0x22c5_5eff),
            rgba(0xffff_ffff),
            rgba(0x0000_00ff),
            rgba(0x6366_f180),
        ];
        for c in samples {
            let hsv = rgba_to_hsva(c);
            let back = hsva_to_rgba(hsv);
            assert!((c.r - back.r).abs() < 0.015, "r mismatch for {c:?}");
            assert!((c.g - back.g).abs() < 0.015, "g mismatch for {c:?}");
            assert!((c.b - back.b).abs() < 0.015, "b mismatch for {c:?}");
            assert!((c.a - back.a).abs() < 0.015, "a mismatch for {c:?}");
        }

        assert_eq!(rgba_to_hex(rgba(0x3b82_f6ff)), "#3b82f6");
        assert_eq!(rgba_to_hex(rgba(0x3b82_f680)), "#3b82f680");
    }

    #[test]
    fn hex_parser_accepts_variants_and_rejects_invalid() {
        assert_eq!(parse_hex_color("#fff"), Some(rgba(0xffff_ffff)));
        assert_eq!(parse_hex_color("3b82f6"), Some(rgba(0x3b82_f6ff)));
        assert_eq!(parse_hex_color("#3B82F680"), Some(rgba(0x3b82_f680)));
        assert_eq!(parse_hex_color("#f0a8"), Some(rgba(0xff00_aa88)));
        assert_eq!(parse_hex_color("#+f+f+f"), None);
        assert_eq!(parse_hex_color("#12"), None);
        assert_eq!(parse_hex_color("#zzzzzz"), None);
        assert_eq!(parse_hex_color(""), None);
        assert_eq!(parse_css_color_or_none("NONE"), Some(ParsedCssColor::None));
        assert_eq!(parse_css_color("none"), None);
    }

    #[test]
    fn hue_spectrum_segments_share_endpoints_and_wrap_to_red() {
        let seg_end = |i: usize| pure_hue((i + 1) as f32 * 60.0);
        let seg_start = |i: usize| pure_hue(i as f32 * 60.0);
        for i in 0..5 {
            assert_eq!(seg_end(i), seg_start(i + 1), "seam at segment {i}");
        }
        assert_eq!(seg_end(5), seg_start(0), "spectrum wraps back to red");
        let hex = |h: Hsla| rgba_to_hex(Rgba::from(h));
        let expected = [
            "#ff0000", "#ffff00", "#00ff00", "#00ffff", "#0000ff", "#ff00ff",
        ];
        for (i, want) in expected.iter().enumerate() {
            assert_eq!(hex(seg_start(i)), *want);
        }
    }

    #[test]
    fn curated_swatches_are_all_valid_hex() {
        assert_eq!(CURATED_SWATCHES.len(), 16);
        for sw in CURATED_SWATCHES {
            assert!(parse_hex_color(sw).is_some(), "invalid swatch {sw}");
        }
    }
}
