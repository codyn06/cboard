use gpui_kit::assets::{icon_assets, Assets};
use gpui_kit::{AssetSource, Result, SharedString};
use std::borrow::Cow;

icon_assets!(
    ExtraIcons,
    [
        ArrowDown,
        ArrowUp,
        Circle,
        Type,
        Layers,
        Lock,
        Pencil,
        Highlighter,
        Eraser,
        Archive,
        ArchiveRestore,
        Monitor,
        Server,
        Keyboard,
        Wifi,
        Cloud,
        Trash,
        FolderOpen,
        Settings,
        Plus,
        Copy,
        Check,
        X,
        MousePointer2,
        Hand,
        Undo2,
        Redo2,
        ChevronDown,
        ChevronRight,
        ChevronUp,
        ChevronsLeft,
        ChevronsRight,
        NotebookPen,
        Code,
        ExternalLink,
        FileText,
        Info,
        Link,
        List,
        ListChecks,
        ListOrdered,
        Minus,
        Network,
        Palette,
        Pipette,
        RefreshCw,
        Search,
        SlidersHorizontal,
        TriangleAlert,
        Baseline,
        ListIndentDecrease,
        ListIndentIncrease,
        RemoveFormatting,
        TextAlignCenter,
        TextAlignEnd,
        TextAlignJustify,
        TextAlignStart,
        Ellipsis
    ]
);

/// Combined asset source: GPUI Component's default Lucide subset plus additional
/// Lucide icons used by the Canvas, Settings, and Graph surfaces.
#[derive(Clone, Copy, Debug, Default)]
pub struct AppAssets;

impl AssetSource for AppAssets {
    fn load(&self, path: &str) -> Result<Option<Cow<'static, [u8]>>> {
        if let Ok(Some(bytes)) = ExtraIcons.load(path) {
            return Ok(Some(bytes));
        }
        Assets.load(path)
    }

    fn list(&self, path: &str) -> Result<Vec<SharedString>> {
        let mut items = Assets.list(path)?;
        items.extend(ExtraIcons.list(path)?);
        Ok(items)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Every `AssetIcon::Name` a view draws must be in the bundle: a missing icon draws nothing,
    /// which hid the Pages strip's collapse toggle.
    #[test]
    fn every_icon_the_views_name_is_bundled() {
        let sources = [
            include_str!("notebooks_view.rs"),
            include_str!("share_view.rs"),
            include_str!("home_view.rs"),
            include_str!("shell_view.rs"),
            include_str!("palette_view.rs"),
        ];
        let mut missing = Vec::new();
        for src in sources {
            for (at, _) in src.match_indices("AssetIcon::") {
                let name: String = src[at + "AssetIcon::".len()..]
                    .chars()
                    .take_while(|c| c.is_ascii_alphanumeric())
                    .collect();
                let mut kebab = String::new();
                let mut prev_digit = false;
                for (i, c) in name.chars().enumerate() {
                    let digit = c.is_ascii_digit();
                    if i > 0 && (c.is_ascii_uppercase() || (digit && !prev_digit)) {
                        kebab.push('-');
                    }
                    kebab.push(c.to_ascii_lowercase());
                    prev_digit = digit;
                }
                let path = format!("icons/{kebab}.svg");
                if !matches!(AppAssets.load(&path), Ok(Some(_))) && !missing.contains(&path) {
                    missing.push(path);
                }
            }
        }
        assert!(missing.is_empty(), "icons not bundled: {missing:?}");
    }
}
