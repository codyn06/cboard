use gpui_kit::assets::{icon_assets, Assets};
use gpui_kit::{AssetSource, Result, SharedString};
use std::borrow::Cow;

icon_assets!(
    ExtraIcons,
    [
        Circle,
        Type,
        Layers,
        Lock,
        Pencil,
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
        Palette,
        Pipette
    ]
);

/// Combined asset source: GPUI Component's default Lucide subset plus the four
/// additional Lucide icons used by the Canvas layers/header (`Circle`, `Type`, `Layers`, `Lock`).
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
