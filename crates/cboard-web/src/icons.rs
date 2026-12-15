//! Unified inline SVG icon set (#330) and brand mark for the `/next` shell.
//!
//! All UI icons share a single `18×18` grid with `1.5px` round strokes and `currentColor` so
//! active, hover, and disabled states inherit from CSS cleanly without external fonts or JS.

/// Semantic UI icons rendered as inline `<svg>` across Canvas, Notebooks, Documents, Home,
/// Settings, and overlays.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Icon {
    // Navigation & surfaces
    Home,
    Clock,
    Archive,
    Settings,
    Canvas,
    Notebooks,
    Documents,
    Graph,
    ChevronRight,
    Search,
    Share,
    PanelLeft,
    PanelRight,
    ChevronsLeft,
    ChevronsRight,

    // Canvas tools & shapes (#330)
    Select,
    Hand,
    Frame,
    Rect,
    Ellipse,
    Type,
    NodeDot,
    Page,
    Plus,
    Minus,
    ChevronUp,
    ChevronDown,

    // Canvas alignment (#330)
    AlignLeft,
    AlignHCenter,
    AlignRight,
    AlignTop,
    AlignVCenter,
    AlignBottom,

    // Notebooks & Documents tools
    Pen,
    Highlighter,
    Eraser,
    Lasso,
    Trash,
    Upload,
    Bold,
    Italic,
    Underline,
    Strikethrough,
    Code,
    Link,
    List,
    Quote,
    Eye,
    EyeOff,

    // Controls, layout & feedback
    LayoutGrid,
    LayoutList,
    MoreHorizontal,
    Close,
    Theme,
    Check,
    AlertTriangle,
    Info,
    WifiOff,
    Lock,
    FileQuestion,
    Sliders,
    ExternalLink,
    Copy,
    Refresh,
    Folder,
    Focus,
}

impl Icon {
    /// Inner SVG primitives on an `18×18` coordinate grid.
    pub const fn body(self) -> &'static str {
        match self {
            // Navigation & surfaces
            Icon::Home => {
                r#"<path d="M2.5 8.5 9 3l6.5 5.5"/><path d="M4.5 7.5V15h3.2v-4h2.6v4h3.2V7.5"/>"#
            }
            Icon::Clock => r#"<circle cx="9" cy="9" r="6.5"/><path d="M9 5.5V9l2.5 1.5"/>"#,
            Icon::Archive => {
                r#"<rect x="2" y="3" width="14" height="3.5" rx="1"/><path d="M3.5 6.5V14a1 1 0 0 0 1 1h9a1 1 0 0 0 1-1V6.5"/><path d="M7.2 10h3.6"/>"#
            }
            Icon::Settings => {
                r#"<circle cx="9" cy="9" r="2.5"/><path d="M9 2v2M9 14v2M2 9h2M14 9h2M4.1 4.1l1.4 1.4M12.5 12.5l1.4 1.4M4.1 13.9l1.4-1.4M12.5 5.5l1.4-1.4"/>"#
            }
            Icon::Canvas => {
                r#"<rect x="2.5" y="2.5" width="5.5" height="5.5" rx="1"/><rect x="10" y="2.5" width="5.5" height="5.5" rx="1"/><rect x="2.5" y="10" width="5.5" height="5.5" rx="1"/><rect x="10" y="10" width="5.5" height="5.5" rx="1"/>"#
            }
            Icon::Notebooks => {
                r#"<rect x="3.5" y="2" width="11" height="14" rx="1.5"/><path d="M6.5 2v14M9 6h3.5M9 9h3.5"/>"#
            }
            Icon::Documents => {
                r#"<rect x="3.5" y="2" width="11" height="14" rx="1.5"/><path d="M6.5 6.5h5M6.5 9.5h5M6.5 12.5h3"/>"#
            }
            Icon::Graph => {
                r#"<path d="M4.5 5 13.5 8.5 6 13.5Z"/><circle cx="4.5" cy="5" r="1.6" fill="currentColor"/><circle cx="13.5" cy="8.5" r="1.6" fill="currentColor"/><circle cx="6" cy="13.5" r="1.6" fill="currentColor"/>"#
            }
            Icon::ChevronRight => r#"<path d="m7 4.5 4.5 4.5L7 13.5"/>"#,
            Icon::Search => r#"<circle cx="8" cy="8" r="5"/><path d="m12 12 3.5 3.5"/>"#,
            Icon::Share => {
                r#"<path d="M9 11V2.5M5.5 6 9 2.5 12.5 6"/><path d="M3.5 9.5V15h11V9.5"/>"#
            }
            Icon::PanelLeft => {
                r#"<rect x="2.5" y="3" width="13" height="12" rx="1.5"/><path d="M6.5 3v12"/>"#
            }
            Icon::PanelRight => {
                r#"<rect x="2.5" y="3" width="13" height="12" rx="1.5"/><path d="M11.5 3v12"/>"#
            }
            Icon::ChevronsLeft => r#"<path d="m8.5 5-4 4 4 4M13.5 5l-4 4 4 4"/>"#,
            Icon::ChevronsRight => r#"<path d="m4.5 5 4 4-4 4M9.5 5l4 4-4 4"/>"#,

            // Canvas tools & shapes (#330)
            Icon::Select => r#"<path d="M4 3l4.5 12 1.8-4.5L15 8.8 4 3Z"/>"#,
            Icon::Hand => {
                r#"<path d="M6.5 9.5V4.5a1 1 0 0 1 2 0V8m0-4.5a1 1 0 0 1 2 0V8m0-3.5a1 1 0 0 1 2 0V9m0-2.5a1 1 0 0 1 2 0v4.2a4.5 4.5 0 0 1-4.5 4.5H9a4 4 0 0 1-3.3-1.8L3.8 10.2a1 1 0 0 1 1.6-1.2l1.1 1.2"/>"#
            }
            Icon::Frame => r#"<path d="M5.5 2.5v13M12.5 2.5v13M2.5 5.5h13M2.5 12.5h13"/>"#,
            Icon::Rect => r#"<rect x="2.5" y="4" width="13" height="10" rx="1.5"/>"#,
            Icon::Ellipse => r#"<circle cx="9" cy="9" r="6"/>"#,
            Icon::Type => r#"<path d="M4 4.5V3.5h10v1M9 3.5v11M6.5 14.5h5"/>"#,
            Icon::NodeDot => r#"<circle cx="9" cy="9" r="2.5"/>"#,
            Icon::Page => r#"<path d="M4.5 2.5h6l3 3v10h-9z"/><path d="M10.5 2.5v3h3"/>"#,
            Icon::Plus => r#"<path d="M9 3.5v11M3.5 9h11"/>"#,
            Icon::Minus => r#"<path d="M4 9h10"/>"#,
            Icon::ChevronUp => r#"<path d="m4.5 11 4.5-4.5 4.5 4.5"/>"#,
            Icon::ChevronDown => r#"<path d="m4.5 7 4.5 4.5 4.5-4.5"/>"#,

            // Canvas alignment (#330)
            Icon::AlignLeft => {
                r#"<path d="M3 2.5v13"/><rect x="5.5" y="4.5" width="9" height="3.2" rx="0.8"/><rect x="5.5" y="10.3" width="6" height="3.2" rx="0.8"/>"#
            }
            Icon::AlignHCenter => {
                r#"<path d="M9 2.5v13"/><rect x="4" y="4.5" width="10" height="3.2" rx="0.8"/><rect x="5.5" y="10.3" width="7" height="3.2" rx="0.8"/>"#
            }
            Icon::AlignRight => {
                r#"<path d="M15 2.5v13"/><rect x="3.5" y="4.5" width="9" height="3.2" rx="0.8"/><rect x="6.5" y="10.3" width="6" height="3.2" rx="0.8"/>"#
            }
            Icon::AlignTop => {
                r#"<path d="M2.5 3h13"/><rect x="4.5" y="5.5" width="3.2" height="9" rx="0.8"/><rect x="10.3" y="5.5" width="3.2" height="6" rx="0.8"/>"#
            }
            Icon::AlignVCenter => {
                r#"<path d="M2.5 9h13"/><rect x="4.5" y="4" width="3.2" height="10" rx="0.8"/><rect x="10.3" y="5.5" width="3.2" height="7" rx="0.8"/>"#
            }
            Icon::AlignBottom => {
                r#"<path d="M2.5 15h13"/><rect x="4.5" y="3.5" width="3.2" height="9" rx="0.8"/><rect x="10.3" y="6.5" width="3.2" height="6" rx="0.8"/>"#
            }

            // Notebooks & Documents tools
            Icon::Pen => {
                r#"<path d="m3 15 1-3.8 8.3-8.3a1.9 1.9 0 0 1 2.8 2.8L6.8 14Z"/><path d="m11 4.2 2.8 2.8"/>"#
            }
            Icon::Highlighter => {
                r#"<path d="m6.5 11.5-2.5 3h4.5l1.5-1.5"/><path d="m12 2.8 3.2 3.2-6.2 6.2-3.2-3.2Z"/>"#
            }
            Icon::Eraser => {
                r#"<path d="m5 14.5-2.2-2.2a1.6 1.6 0 0 1 0-2.3l6.4-6.4a1.6 1.6 0 0 1 2.3 0l3.7 3.7a1.6 1.6 0 0 1 0 2.3l-4.9 4.9H5Z"/><path d="M10.5 14.5h5"/>"#
            }
            Icon::Lasso => {
                r#"<ellipse cx="9" cy="8" rx="6" ry="4.5"/><path d="M6 12.1c-.4 1.6.5 2.9 2 2.9 1.1 0 1.8-.6 1.8-1.4 0-.9-.7-1.4-1.6-1.4"/>"#
            }
            Icon::Trash => {
                r#"<path d="M3.5 5h11M7 5V3.5h4V5M5 5l.7 9.5a1 1 0 0 0 1 1h4.6a1 1 0 0 0 1-1L13 5"/>"#
            }
            Icon::Upload => {
                r#"<path d="M9 12V3M5.5 6.5 9 3l3.5 3.5"/><path d="M3 12.5V15h12v-2.5"/>"#
            }
            Icon::Bold => {
                r#"<path d="M5.5 3.5h4.2a2.5 2.5 0 0 1 0 5H5.5Z"/><path d="M5.5 8.5h5a2.8 2.8 0 0 1 0 5.5h-5Z"/>"#
            }
            Icon::Italic => r#"<path d="M7.5 3.5h5.5M5 14.5h5.5M10.5 3.5 7.5 14.5"/>"#,
            Icon::Underline => r#"<path d="M5 3.5v5a4 4 0 0 0 8 0v-5M4 14.5h10"/>"#,
            Icon::Strikethrough => {
                r#"<path d="M3 9h12"/><path d="M12.2 5.5c0-1.3-1.4-2.2-3.2-2.2s-3.2.8-3.2 2c0 1.2 1.2 1.8 3.2 2.2"/><path d="M5.8 12.3c0 1.3 1.4 2.2 3.2 2.2s3.2-.8 3.2-2c0-.9-.6-1.5-1.6-1.9"/>"#
            }
            Icon::Code => r#"<path d="m6 5.5-3.5 3.5L6 12.5M12 5.5l3.5 3.5-3.5 3.5M10 4l-2 10"/>"#,
            Icon::Link => {
                r#"<path d="M7.5 10.5 10.5 7.5"/><path d="M10 5.5 11.5 4a2.8 2.8 0 0 1 4 4L14 9.5M8 12.5 6.5 14a2.8 2.8 0 0 1-4-4L4 8.5"/>"#
            }
            Icon::List => {
                r#"<path d="M6.5 4.5h8.5M6.5 9h8.5M6.5 13.5h8.5"/><circle cx="3.5" cy="4.5" r="0.8" fill="currentColor"/><circle cx="3.5" cy="9" r="0.8" fill="currentColor"/><circle cx="3.5" cy="13.5" r="0.8" fill="currentColor"/>"#
            }
            Icon::Quote => {
                r#"<path d="M3.5 10h3.5v3.5H3.5V9.5c0-2.5 1.3-4.3 3.5-5M11 10h3.5v3.5H11V9.5c0-2.5 1.3-4.3 3.5-5"/>"#
            }
            Icon::Eye => {
                r#"<path d="M2 9s2.7-4.5 7-4.5S16 9 16 9s-2.7 4.5-7 4.5S2 9 2 9Z"/><circle cx="9" cy="9" r="2"/>"#
            }
            Icon::EyeOff => {
                r#"<path d="M2.5 2.5 15.5 15.5"/><path d="M7.5 4.7A6.8 6.8 0 0 1 9 4.5c4.3 0 7 4.5 7 4.5a11.7 11.7 0 0 1-2.5 2.9"/><path d="M10.7 13.3A6.8 6.8 0 0 1 9 13.5c-4.3 0-7-4.5-7-4.5a12.3 12.3 0 0 1 3-3.2"/>"#
            }

            // Controls, layout & feedback
            Icon::LayoutGrid => {
                r#"<rect x="2.5" y="2.5" width="5.2" height="5.2" rx="1"/><rect x="10.3" y="2.5" width="5.2" height="5.2" rx="1"/><rect x="2.5" y="10.3" width="5.2" height="5.2" rx="1"/><rect x="10.3" y="10.3" width="5.2" height="5.2" rx="1"/>"#
            }
            Icon::LayoutList => {
                r#"<path d="M6.5 4.5h8.5M6.5 9h8.5M6.5 13.5h8.5M3 4.5h1M3 9h1M3 13.5h1"/>"#
            }
            Icon::MoreHorizontal => {
                r#"<circle cx="4.5" cy="9" r="1" fill="currentColor"/><circle cx="9" cy="9" r="1" fill="currentColor"/><circle cx="13.5" cy="9" r="1" fill="currentColor"/>"#
            }
            Icon::Close => r#"<path d="m4.5 4.5 9 9M13.5 4.5l-9 9"/>"#,
            Icon::Theme => {
                r#"<circle cx="9" cy="9" r="6"/><path d="M9 3a6 6 0 0 1 0 12Z" fill="currentColor" stroke="none"/>"#
            }
            Icon::Check => r#"<path d="m3.5 9.5 3.5 3.5 7.5-8"/>"#,
            Icon::AlertTriangle => {
                r#"<path d="M9 2.8 15.8 14.5a1 1 0 0 1-.9 1.5H3.1a1 1 0 0 1-.9-1.5Z"/><path d="M9 7.2v3.3"/><circle cx="9" cy="13" r="0.6" fill="currentColor"/>"#
            }
            Icon::Info => {
                r#"<circle cx="9" cy="9" r="6.5"/><path d="M9 8.5v4"/><circle cx="9" cy="6" r="0.6" fill="currentColor"/>"#
            }
            Icon::WifiOff => {
                r#"<path d="M2.5 2.5 15.5 15.5M5.5 10.5a5 5 0 0 1 4.2-1.2M3.2 7.5a8.5 8.5 0 0 1 8.5-1.3"/><circle cx="9" cy="13.5" r="0.8" fill="currentColor"/>"#
            }
            Icon::Lock => {
                r#"<rect x="3.5" y="8" width="11" height="7.5" rx="1.5"/><path d="M6 8V5.8a3 3 0 0 1 6 0V8"/>"#
            }
            Icon::FileQuestion => {
                r#"<path d="M4.5 2.5h6l3 3v10h-9z"/><path d="M10.5 2.5v3h3"/><path d="M7.6 8.3a1.6 1.6 0 0 1 2.8 1c0 1-1.4 1.3-1.4 2.1"/><circle cx="9" cy="13.4" r="0.5" fill="currentColor"/>"#
            }
            Icon::Sliders => {
                r#"<path d="M3 5h12M3 9h12M3 13h12"/><circle cx="6.5" cy="5" r="1.5" fill="currentColor"/><circle cx="11.5" cy="9" r="1.5" fill="currentColor"/><circle cx="7.5" cy="13" r="1.5" fill="currentColor"/>"#
            }
            Icon::ExternalLink => {
                r#"<path d="M10.5 3.5h4v4M14.5 3.5 8.5 9.5"/><path d="M13.5 10.5v3.5a1 1 0 0 1-1 1H4.5a1 1 0 0 1-1-1V5.5a1 1 0 0 1 1-1H8"/>"#
            }
            Icon::Copy => {
                r#"<rect x="6" y="6" width="9" height="9" rx="1.5"/><path d="M4.5 12H4a1.5 1.5 0 0 1-1.5-1.5V4A1.5 1.5 0 0 1 4 2.5h6.5A1.5 1.5 0 0 1 12 4v.5"/>"#
            }
            Icon::Refresh => {
                r#"<path d="M14.5 8.5a5.5 5.5 0 0 1-9.6 3.7M3.5 9.5a5.5 5.5 0 0 1 9.6-3.7"/><path d="M11.5 5.8h2.6V3.2M6.5 12.2H3.9v2.6"/>"#
            }
            Icon::Folder => {
                r#"<path d="M2.5 5a1.5 1.5 0 0 1 1.5-1.5h3.2l1.6 1.8H14A1.5 1.5 0 0 1 15.5 6.8V13a1.5 1.5 0 0 1-1.5 1.5H4A1.5 1.5 0 0 1 2.5 13Z"/>"#
            }
            Icon::Focus => {
                r#"<circle cx="9" cy="9" r="2.2"/><path d="M9 2.5v2.5M9 13v2.5M2.5 9H5M13 9h2.5"/>"#
            }
        }
    }

    /// Renders this icon as an inline `<svg>` of `size × size` px (`16` inline, `18` toolbar).
    pub fn svg(self, size: u8) -> String {
        format!(
            "<svg class=\"ic-svg\" width=\"{size}\" height=\"{size}\" viewBox=\"0 0 18 18\" fill=\"none\" stroke=\"currentColor\" stroke-width=\"1.5\" stroke-linecap=\"round\" stroke-linejoin=\"round\" aria-hidden=\"true\" focusable=\"false\">{}</svg>",
            self.body()
        )
    }
}

/// The `cboard` desktop app mark (vector reproduction of `crates/cboard-desktop/icons/128x128@2x.png`:
/// `#1d4ed8` rounded square, `#93c5fd` connectors, `#ffffff` three-node graph).
pub fn brand_svg(size: u8) -> String {
    format!(
        "<svg class=\"brand-mark\" width=\"{size}\" height=\"{size}\" viewBox=\"18 18 220 220\" fill=\"none\" aria-hidden=\"true\" focusable=\"false\">\
         <rect x=\"18\" y=\"18\" width=\"220\" height=\"220\" rx=\"40\" fill=\"#1d4ed8\"/>\
         <path d=\"M86.5 127.5 163.5 84M86.5 127.5 163.5 171\" stroke=\"#93c5fd\" stroke-width=\"18\" stroke-linecap=\"round\"/>\
         <circle cx=\"86.5\" cy=\"127.5\" r=\"20\" fill=\"#fff\"/>\
         <circle cx=\"163.5\" cy=\"84\" r=\"18\" fill=\"#fff\"/>\
         <circle cx=\"163.5\" cy=\"171\" r=\"18\" fill=\"#fff\"/></svg>"
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    const ALL: &[Icon] = &[
        Icon::Home,
        Icon::Clock,
        Icon::Archive,
        Icon::Settings,
        Icon::Canvas,
        Icon::Notebooks,
        Icon::Documents,
        Icon::Graph,
        Icon::ChevronRight,
        Icon::Search,
        Icon::Share,
        Icon::PanelLeft,
        Icon::PanelRight,
        Icon::ChevronsLeft,
        Icon::ChevronsRight,
        Icon::Select,
        Icon::Hand,
        Icon::Frame,
        Icon::Rect,
        Icon::Ellipse,
        Icon::Type,
        Icon::NodeDot,
        Icon::Page,
        Icon::Plus,
        Icon::Minus,
        Icon::ChevronUp,
        Icon::ChevronDown,
        Icon::AlignLeft,
        Icon::AlignHCenter,
        Icon::AlignRight,
        Icon::AlignTop,
        Icon::AlignVCenter,
        Icon::AlignBottom,
        Icon::Pen,
        Icon::Highlighter,
        Icon::Eraser,
        Icon::Lasso,
        Icon::Trash,
        Icon::Upload,
        Icon::Bold,
        Icon::Italic,
        Icon::Underline,
        Icon::Strikethrough,
        Icon::Code,
        Icon::Link,
        Icon::List,
        Icon::Quote,
        Icon::Eye,
        Icon::EyeOff,
        Icon::LayoutGrid,
        Icon::LayoutList,
        Icon::MoreHorizontal,
        Icon::Close,
        Icon::Theme,
        Icon::Check,
        Icon::AlertTriangle,
        Icon::Info,
        Icon::WifiOff,
        Icon::Lock,
        Icon::FileQuestion,
        Icon::Sliders,
        Icon::ExternalLink,
        Icon::Copy,
        Icon::Refresh,
        Icon::Folder,
        Icon::Focus,
    ];

    #[test]
    fn every_icon_renders_accessible_current_color_svg() {
        for &ic in ALL {
            let s = ic.svg(16);
            assert!(s.starts_with("<svg "), "{ic:?}");
            assert!(s.ends_with("</svg>"), "{ic:?}");
            assert!(s.contains(r#"aria-hidden="true""#), "{ic:?}");
            assert!(s.contains(r#"stroke="currentColor""#), "{ic:?}");
            assert!(s.contains(r#"stroke-width="1.5""#), "{ic:?}");
            assert!(s.is_ascii(), "{ic:?} must contain pure ASCII SVG markup");
        }
    }

    #[test]
    fn brand_mark_matches_desktop_app_colors() {
        let s = brand_svg(20);
        assert!(s.contains(r##"fill="#1d4ed8""##));
        assert!(s.contains(r##"stroke="#93c5fd""##));
        assert!(s.contains(r#"width="20""#));
        assert!(s.contains(r#"aria-hidden="true""#));
    }
}
