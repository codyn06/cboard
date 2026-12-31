mod agent_docs_view;
pub mod api;
pub mod assets;
pub mod canvas_view;
#[cfg(not(any(target_os = "ios", target_os = "android")))]
pub mod cli_tool;
#[cfg(any(target_os = "ios", target_os = "android"))]
/// A phone or tablet has no `cboard` command: these can be named, and none is ever made.
pub mod cli_tool {
    #[derive(Debug, Clone)]
    pub enum Places {}

    pub mod keeper {
        use super::Places;
        use gpui_kit::{App, Context, Entity};
        use std::path::{Path, PathBuf};

        pub struct View {
            pub on: bool,
            pub disabled: bool,
            pub lines: Vec<String>,
        }

        pub enum Keeper {}

        impl Keeper {
            pub fn shared(
                _: Option<Places>,
                _: Option<PathBuf>,
                _: &mut App,
            ) -> Option<Entity<Self>> {
                None
            }

            pub fn kept(&self) -> Option<&Path> {
                match *self {}
            }

            pub fn view(&self) -> View {
                match *self {}
            }

            pub(crate) fn set_on(&mut self, _: bool, _: &mut Context<Self>) {
                match *self {}
            }
        }
    }
}
pub mod color_picker;
pub mod context_menu;
#[cfg(not(any(target_os = "ios", target_os = "android")))]
pub mod desktop;
pub mod device;
pub mod doc_editor;
pub mod doc_text;
pub mod doc_tools;
mod docs_view;
mod export_file;
mod graph_api;
mod graph_view;
pub mod home_view;
pub mod image_cache;
pub mod inspector_view;
#[cfg(not(any(target_os = "ios", target_os = "android")))]
pub mod install;
#[cfg(any(target_os = "ios", target_os = "android"))]
/// A phone or tablet never replaces itself.
pub mod install {
    #[derive(Debug, Clone, PartialEq, Eq)]
    pub struct Target;

    pub(crate) fn read_note(_: &std::path::Path) -> Option<(String, String)> {
        None
    }
}
#[cfg(not(any(target_os = "ios", target_os = "android")))]
pub mod instance;
pub mod lifecycle;
mod markdown;
pub mod modal_view;
pub mod model;
pub mod narrow;
pub mod notebooks_model;
pub mod notebooks_view;
pub mod palette_search;
pub mod palette_view;
pub mod pdf_model;
pub mod prefs;
pub mod presence;
pub mod presence_view;
pub mod repo_md;
pub mod restore;
pub mod runtime;
pub mod scene;
pub mod settings_view;
pub mod share_view;
pub mod sheet;
pub mod shell_view;
#[cfg(not(any(target_os = "ios", target_os = "android")))]
pub mod startup_error;
#[cfg(any(target_os = "ios", target_os = "android"))]
/// A phone or tablet has no system dialog for these: they are only logged.
pub mod startup_error {
    pub fn show(error: &str, _: &std::path::Path) {
        notify(error);
    }

    pub fn notify(text: &str) {
        cboard_core::log_error!("cboard: {text}");
    }
}
pub mod theme;
pub mod touch_input;
#[cfg(not(any(target_os = "ios", target_os = "android")))]
pub mod tray;
pub mod update;
