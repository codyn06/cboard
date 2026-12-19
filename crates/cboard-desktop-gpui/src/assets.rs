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
        Code,
        ExternalLink,
        FileText,
        Info,
        Link,
        Minus,
        Network,
        Palette,
        Pipette,
        RefreshCw,
        Search,
        SlidersHorizontal,
        TriangleAlert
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
