use crate::prefs::ThemePreference;
use gpui_kit::{
    component::theme::{Theme, ThemeMode},
    rgb, App, Hsla, Window, WindowAppearance,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum AppThemeMode {
    #[default]
    AshDark,
    Light,
}

impl AppThemeMode {
    pub fn toggle(self) -> Self {
        match self {
            Self::AshDark => Self::Light,
            Self::Light => Self::AshDark,
        }
    }

    pub fn resolve(pref: ThemePreference, appearance: WindowAppearance) -> Self {
        match pref {
            ThemePreference::System => match appearance {
                WindowAppearance::Light | WindowAppearance::VibrantLight => Self::Light,
                WindowAppearance::Dark | WindowAppearance::VibrantDark => Self::AshDark,
            },
            ThemePreference::Light => Self::Light,
            ThemePreference::Dark => Self::AshDark,
        }
    }

    pub fn is_dark(self) -> bool {
        matches!(self, Self::AshDark)
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::AshDark => "Ash Dark",
            Self::Light => "Light",
        }
    }

    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "dark" | "ash" | "ash-dark" => Some(Self::AshDark),
            "light" => Some(Self::Light),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy)]
pub struct Palette {
    pub bg_app: Hsla,
    pub surface: Hsla,
    pub surface_sidebar: Hsla,
    pub surface_2: Hsla,
    pub surface_3: Hsla,
    pub border: Hsla,
    pub border_strong: Hsla,
    pub text: Hsla,
    pub text_2: Hsla,
    pub text_3: Hsla,
    pub accent: Hsla,
    pub accent_hover: Hsla,
    pub accent_soft: Hsla,
    pub accent_text: Hsla,
    pub on_accent: Hsla,
    pub live: Hsla,
    pub warn: Hsla,
    pub danger: Hsla,
    pub offline: Hsla,
    pub info: Hsla,
    pub info_soft: Hsla,
    pub warn_soft: Hsla,
    pub focus_ring: Hsla,
    pub canvas: Hsla,
    pub notebooks: Hsla,
    pub documents: Hsla,
    pub graph: Hsla,
}

pub fn hex(v: u32) -> Hsla {
    rgb(v).into()
}

pub fn palette(mode: AppThemeMode) -> Palette {
    match mode {
        // Discord "Ash" neutral charcoal dark theme (strictly neutral, zero navy/blue cast)
        AppThemeMode::AshDark => Palette {
            bg_app: hex(0x1a1a1e),
            surface: hex(0x202024),
            surface_sidebar: hex(0x1c1c20),
            surface_2: hex(0x27272c),
            surface_3: hex(0x313138),
            border: hex(0x2e2e35),
            border_strong: hex(0x3f3f48),
            text: hex(0xf2f2f5),
            text_2: hex(0xb5b5bf),
            text_3: hex(0x9898a6),
            accent: hex(0x60a5fa),
            accent_hover: hex(0x93c5fd),
            accent_soft: hex(0x253247),
            accent_text: hex(0x93c5fd),
            on_accent: hex(0x111114),
            live: hex(0x4ade80),
            warn: hex(0xfbbf24),
            danger: hex(0xf87171),
            offline: hex(0x888894),
            info: hex(0xa5b4fc),
            info_soft: hex(0x2a2d4a),
            warn_soft: hex(0x3a2f12),
            focus_ring: hex(0x3b6fd4),
            canvas: hex(0xa78bfa),
            notebooks: hex(0x22d3ee),
            documents: hex(0x60a5fa),
            graph: hex(0xfb923c),
        },
        AppThemeMode::Light => Palette {
            // The web client's light tokens (index.html :root, design Frame 1). text_3 is the
            // web's muted-heading slate, not the frame's #94a3b8, which is too faint to read.
            bg_app: hex(0xf1f5f9),
            surface: hex(0xffffff),
            surface_sidebar: hex(0xf8fafc),
            surface_2: hex(0xf1f5f9),
            surface_3: hex(0xe2e8f0),
            border: hex(0xe5e7eb),
            border_strong: hex(0xcbd5e1),
            text: hex(0x0f172a),
            text_2: hex(0x475569),
            text_3: hex(0x64748b),
            accent: hex(0x2563eb),
            accent_hover: hex(0x1d4ed8),
            accent_soft: hex(0xdbeafe),
            accent_text: hex(0x1d4ed8),
            on_accent: hex(0xffffff),
            live: hex(0x16a34a),
            warn: hex(0x92400e),
            danger: hex(0xb91c1c),
            offline: hex(0x64748b),
            info: hex(0x3730a3),
            info_soft: hex(0xe0e7ff),
            warn_soft: hex(0xfef3c7),
            focus_ring: hex(0x93c5fd),
            canvas: hex(0x7c3aed),
            notebooks: hex(0x0891b2),
            documents: hex(0x2563eb),
            graph: hex(0xea580c),
        },
    }
}

/// The colour a text selection is painted in. See through: a document block that has marks draws
/// its styled text under a clear-text field, and an opaque highlight would hide that text.
pub fn selection_color(p: &Palette) -> Hsla {
    p.accent.alpha(0.35)
}

/// Darkens `live` green on light surfaces so small badge text meets 4.5:1 contrast.
pub fn live_on(live: Hsla, background: Hsla) -> Hsla {
    if background.l > 0.5 {
        Hsla {
            l: live.l * 0.7,
            ..live
        }
    } else {
        live
    }
}

/// Synchronize `gpui-component`'s global `Theme` with our Ash Dark or Neutral Light palette.
pub fn apply_theme(mode: AppThemeMode, window: Option<&mut Window>, cx: &mut App) {
    let gpui_mode = match mode {
        AppThemeMode::AshDark => ThemeMode::Dark,
        AppThemeMode::Light => ThemeMode::Light,
    };
    Theme::change(gpui_mode, window, cx);
    let p = palette(mode);
    Theme::update(cx, |theme| {
        theme.colors.background = p.surface;
        theme.colors.foreground = p.text;
        theme.colors.border = p.border;
        theme.colors.input = p.border_strong;
        theme.colors.ring = p.focus_ring;
        theme.colors.accent = p.surface_3;
        theme.colors.accent_foreground = p.text;
        theme.colors.primary = p.accent;
        theme.colors.primary_hover = p.accent_hover;
        theme.colors.primary_active = p.accent_hover;
        theme.colors.primary_foreground = p.on_accent;
        theme.colors.secondary = p.surface_2;
        theme.colors.secondary_hover = p.surface_3;
        theme.colors.secondary_active = p.surface_3;
        theme.colors.secondary_foreground = p.text;
        theme.colors.muted = p.surface_2;
        theme.colors.muted_foreground = p.text_2;
        theme.colors.popover = p.surface;
        theme.colors.popover_foreground = p.text;
        theme.colors.list = p.surface;
        theme.colors.list_hover = p.surface_2;
        theme.colors.list_active = p.accent_soft;
        theme.colors.list_active_border = p.accent;
        theme.colors.sidebar = p.surface_sidebar;
        theme.colors.sidebar_border = p.border;
        theme.colors.sidebar_foreground = p.text;
        theme.colors.sidebar_accent = p.surface_3;
        theme.colors.sidebar_accent_foreground = p.text;
        theme.colors.scrollbar = p.surface_sidebar;
        theme.colors.scrollbar_thumb = p.border_strong;
        theme.colors.scrollbar_thumb_hover = p.text_3;
        theme.colors.title_bar = p.surface;
        theme.colors.title_bar_border = p.border;
        theme.colors.caret = p.accent;
        theme.colors.selection = selection_color(&p);
        theme.colors.slider_bar = p.accent;
        theme.colors.slider_thumb = hex(0xffffff);
        theme.tokens.slider_bar = p.accent.into();
        theme.tokens.slider_thumb = hex(0xffffff).into();
        let (switch_off, switch_thumb) = match mode {
            AppThemeMode::AshDark => (hex(0x3a3a42), hex(0xd4d4dc)),
            AppThemeMode::Light => (hex(0xd4d4d8), hex(0xffffff)),
        };
        theme.colors.switch = switch_off;
        theme.colors.switch_thumb = switch_thumb;
        theme.tokens.switch = switch_off.into();
        theme.tokens.switch_thumb = switch_thumb.into();
        theme.colors.button = p.surface_2;
        theme.colors.button_hover = p.surface_3;
        theme.colors.button_active = p.surface_3;
        theme.colors.button_foreground = p.text;
        theme.colors.button_primary = p.accent;
        theme.colors.button_primary_hover = p.accent_hover;
        theme.colors.button_primary_active = p.accent_hover;
        theme.colors.button_primary_foreground = p.on_accent;
        theme.colors.button_secondary = p.surface_2;
        theme.colors.button_secondary_hover = p.surface_3;
        theme.colors.button_secondary_active = p.surface_3;
        theme.colors.button_secondary_foreground = p.text;
        theme.colors.danger = p.danger;
        theme.colors.danger_hover = p.danger;
        theme.colors.danger_active = p.danger;
        theme.colors.danger_foreground = p.on_accent;
        theme.radius = gpui_kit::px(6.0);
        theme.radius_lg = gpui_kit::px(10.0);
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A document block with marks is drawn under its field, so the selection over it must let
    /// the text through, in both themes.
    #[test]
    fn the_selection_is_see_through_in_both_themes() {
        for mode in [AppThemeMode::AshDark, AppThemeMode::Light] {
            let p = palette(mode);
            let sel = selection_color(&p);
            assert!(sel.a > 0.0 && sel.a < 0.6, "{mode:?}: alpha {}", sel.a);
            assert_eq!((sel.h, sel.s, sel.l), (p.accent.h, p.accent.s, p.accent.l));
        }
    }

    /// The value of a CSS custom property in the web client's light token block.
    fn web_token(name: &str) -> u32 {
        const CSS: &str = include_str!("../../cboard-web/index.html");
        let light = CSS
            .split("[data-theme=\"light\"]")
            .nth(1)
            .expect("light block");
        let (_, rest) = light.split_once(&format!("--{name}:")).expect(name);
        let value = rest
            .split(';')
            .next()
            .unwrap()
            .trim()
            .trim_start_matches('#');
        let value = if value.len() == 3 {
            value.chars().flat_map(|c| [c, c]).collect::<String>()
        } else {
            value.to_owned()
        };
        u32::from_str_radix(&value, 16).expect(name)
    }

    #[test]
    fn light_palette_matches_the_web_clients_tokens() {
        let p = palette(AppThemeMode::Light);
        for (name, got) in [
            ("bg-app", p.bg_app),
            ("surface", p.surface),
            ("surface-sidebar", p.surface_sidebar),
            ("surface-2", p.surface_2),
            ("surface-3", p.surface_3),
            ("border", p.border),
            ("border-strong", p.border_strong),
            ("text", p.text),
            ("text-2", p.text_2),
            ("accent", p.accent),
            ("accent-hover", p.accent_hover),
            ("accent-soft", p.accent_soft),
            ("accent-text", p.accent_text),
            ("focus-ring", p.focus_ring),
            ("info", p.info),
            ("info-soft", p.info_soft),
            ("live", p.live),
            ("warn", p.warn),
            ("warn-soft", p.warn_soft),
            ("danger", p.danger),
            ("offline", p.offline),
            ("canvas", p.canvas),
            ("notebooks", p.notebooks),
            ("documents", p.documents),
            ("graph", p.graph),
        ] {
            assert_eq!(got, hex(web_token(name)), "--{name}");
        }
    }

    #[test]
    fn theme_mode_toggles_and_parses() {
        assert_eq!(AppThemeMode::AshDark.toggle(), AppThemeMode::Light);
        assert_eq!(AppThemeMode::Light.toggle(), AppThemeMode::AshDark);
        assert_eq!(AppThemeMode::parse("dark"), Some(AppThemeMode::AshDark));
        assert_eq!(AppThemeMode::parse("ash"), Some(AppThemeMode::AshDark));
        assert_eq!(AppThemeMode::parse("LIGHT"), Some(AppThemeMode::Light));
        assert_eq!(AppThemeMode::parse("unknown"), None);
    }

    #[test]
    fn ash_dark_surfaces_are_neutral_charcoal() {
        let p = palette(AppThemeMode::AshDark);
        for (name, c) in [
            ("bg_app", p.bg_app),
            ("surface", p.surface),
            ("surface_sidebar", p.surface_sidebar),
            ("surface_2", p.surface_2),
            ("surface_3", p.surface_3),
        ] {
            let rgba = c.to_rgb();
            let spread = (rgba.b - rgba.r).abs();
            assert!(
                spread < 0.03,
                "{name} should be neutral charcoal (no navy cast), got rgb=({}, {}, {})",
                rgba.r,
                rgba.g,
                rgba.b
            );
        }
    }

    #[test]
    fn live_on_light_surface_darkens_for_contrast() {
        let light = palette(AppThemeMode::Light);
        let dark = palette(AppThemeMode::AshDark);
        let on_light = live_on(light.live, light.surface_2);
        assert!(on_light.l < light.live.l);
        assert_eq!(live_on(dark.live, dark.surface_2), dark.live);
    }
}
