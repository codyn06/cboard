//! A project as one `.cboard` file: "Export project…" in the project's settings and "Import
//! project…" on Home.

use super::{CboardApp, ToastKind};
use crate::{
    export_file::{create_file, replace_file, target_path},
    theme::Palette,
};
use gpui_kit::{
    component::{
        button::{Button, ButtonVariants as _},
        Disableable as _, Sizable as _,
    },
    div, px, AnyElement, AppContext as _, Context, FontWeight, IntoElement, ParentElement as _,
    PathPromptOptions, Styled as _,
};
use std::{io, path::PathBuf, sync::Arc};

const EXTENSION: &str = "cboard";

/// The export row of the project settings.
pub(crate) fn export_row(
    p: Palette,
    id: String,
    title: String,
    phone: bool,
    cx: &mut Context<CboardApp>,
) -> AnyElement {
    div()
        .p(px(12.0))
        .rounded(px(8.0))
        .bg(p.surface_2)
        .border_1()
        .border_color(p.border)
        .flex()
        .items_center()
        .justify_between()
        .gap(px(12.0))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .flex_col()
                .gap(px(2.0))
                .child(
                    div()
                        .text_size(px(12.5))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(p.text)
                        .child("Export project"),
                )
                .child(
                    div()
                        .text_size(super::phone_dialogs::small_text(phone, 11.5))
                        .text_color(p.text_3)
                        .child("Everything in one file. The file is not encrypted."),
                ),
        )
        .child(
            super::phone_dialogs::button(Button::new("project-settings-export-btn"), phone)
                .secondary()
                .label("Export…")
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.close_modal(Some(window), cx);
                    this.export_project(id.clone(), &title, cx);
                })),
        )
        .into_any_element()
}

/// The import button of Home.
pub(crate) fn import_button(busy: bool, cx: &mut Context<CboardApp>) -> impl IntoElement {
    Button::new("import-project-btn")
        .secondary()
        .small()
        .label(if busy {
            "Importing…"
        } else {
            "Import project…"
        })
        .disabled(busy)
        .on_click(cx.listener(|this, _, _, cx| this.import_project(cx)))
}

/// A file name for a project's title.
fn file_name(title: &str) -> String {
    let name: String = title
        .chars()
        .map(|c| match c {
            '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*' => '-',
            c if c.is_control() => '-',
            c => c,
        })
        .take(80)
        .collect();
    let name = name.trim_matches(['.', ' ']);
    let name = if name.is_empty() { "project" } else { name };
    format!("{name}.{EXTENSION}")
}

impl CboardApp {
    /// Asks where to save, then writes the project there.
    pub fn export_project(&mut self, id: String, title: &str, cx: &mut Context<Self>) {
        let Some(api) = self.api.clone() else {
            self.toast(ToastKind::Error, "Cannot export while offline.", cx);
            return;
        };
        let start = std::env::home_dir().unwrap_or_default();
        let chosen = cx.prompt_for_new_path(&start, Some(&file_name(title)));
        cx.spawn(async move |this, cx| {
            let result = match chosen.await {
                Ok(Ok(Some(chosen))) => {
                    let _ = this.update(cx, |app, cx| {
                        app.toast(ToastKind::Info, "Exporting the project…", cx)
                    });
                    cx.background_spawn(async move { save(&api, &id, chosen) })
                        .await
                }
                Ok(Err(e)) => Err(format!("the save dialog did not open: {e}")),
                // Cancelled.
                Ok(Ok(None)) | Err(_) => return,
            };
            let _ = this.update(cx, |app, cx| match result {
                Ok(name) => app.toast(
                    ToastKind::Success,
                    format!("Exported to {name}. The file is not encrypted."),
                    cx,
                ),
                Err(e) => app.toast(ToastKind::Error, format!("Could not export: {e}"), cx),
            });
        })
        .detach();
    }

    /// Asks for a `.cboard` file, imports it and opens the new project.
    pub fn import_project(&mut self, cx: &mut Context<Self>) {
        if self.importing {
            return;
        }
        let Some(api) = self.api.clone() else {
            self.toast(ToastKind::Error, "Cannot import while offline.", cx);
            return;
        };
        let answer = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some("Import project".into()),
        });
        cx.spawn(async move |this, cx| {
            let file = match answer.await {
                Ok(Ok(Some(paths))) => paths.into_iter().next(),
                Ok(Err(e)) => {
                    let _ = this.update(cx, |app, cx| {
                        app.toast(
                            ToastKind::Error,
                            format!("File picker unavailable: {e}"),
                            cx,
                        )
                    });
                    None
                }
                _ => None,
            };
            let Some(file) = file else { return };
            // A second picker may have been answered first.
            let started = this.update(cx, |app, cx| {
                cx.notify();
                !std::mem::replace(&mut app.importing, true)
            });
            if !matches!(started, Ok(true)) {
                return;
            }
            let api = Arc::clone(&api);
            let result = cx
                .background_spawn(async move { api.import_project_blocking(&file) })
                .await;
            let _ = this.update(cx, |app, cx| {
                app.importing = false;
                match result {
                    Ok((id, title)) => {
                        app.toast(ToastKind::Success, format!("Imported \"{title}\""), cx);
                        app.refresh_projects(cx);
                        // Someone who went elsewhere meanwhile is left there.
                        if app.surface == crate::model::Surface::Home && app.modal.is_none() {
                            app.pending_root_focus = true;
                            app.open_project(id, None, cx);
                        }
                    }
                    Err(e) => app.toast(ToastKind::Error, format!("Could not import: {e}"), cx),
                }
                cx.notify();
            });
        })
        .detach();
    }
}

/// Writes the export to `chosen`. A name typed without the extension never replaces a file.
fn save(api: &crate::api::ApiClient, id: &str, chosen: PathBuf) -> Result<String, String> {
    let (path, asked) = target_path(&chosen, EXTENSION);
    let name = path.file_name().unwrap_or(path.as_os_str());
    let name = name.to_string_lossy().into_owned();
    let taken = || format!("{name} already exists; type its full name to replace it");
    if !asked && path.symlink_metadata().is_ok() {
        return Err(taken());
    }
    let write = |file: &mut std::fs::File| {
        api.export_project_blocking(id, file)
            .map_err(io::Error::other)
    };
    let written = if asked {
        replace_file(&path, write)
    } else {
        create_file(&path, write)
    };
    written.map_err(|e| match e.kind() {
        io::ErrorKind::AlreadyExists if !asked => taken(),
        _ => e.to_string(),
    })?;
    Ok(name)
}
