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
        Move,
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
        Ellipsis,
        Component,
        Diamond,
        LockOpen,
        Crosshair,
        Download,
        Shapes,
        Share2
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

    fn sources(dir: &std::path::Path, out: &mut Vec<String>) {
        for entry in std::fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                sources(&path, out);
            } else if path.extension().is_some_and(|e| e == "rs") {
                out.push(std::fs::read_to_string(&path).unwrap());
            }
        }
    }

    /// Every icon a view names must be in the bundle: a missing icon draws nothing, which hid the
    /// Pages strip's collapse toggle and the marks of components.
    #[test]
    fn every_icon_the_views_name_is_bundled() {
        let mut all = Vec::new();
        sources(
            &std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src"),
            &mut all,
        );
        assert!(all.len() > 40, "the sources are read");
        let mut missing = Vec::new();
        for src in &all {
            let named = ["AssetIcon::", "ExtraIcon::", "IconName::"]
                .into_iter()
                .flat_map(|prefix| src.match_indices(prefix));
            for (at, prefix) in named {
                let name: String = src[at + prefix.len()..]
                    .chars()
                    .take_while(|c| c.is_ascii_alphanumeric())
                    .collect();
                if !name.starts_with(|c: char| c.is_ascii_uppercase()) {
                    continue;
                }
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
