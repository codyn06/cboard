//! The Notebooks surface (M3b): a left rail of notebooks and their pages, and the open page drawn
//! at its saved size with its ruling, ink strokes and text boxes. Text boxes edit in place and
//! save as scene `EditText` ops through [`ApiClient`]; drawing ink and PDF import stay with the
//! web client for now. The list, page and block rules are `cboard_web::notes` (see
//! [`crate::notebooks_model`]), so both clients read one scene the same way.

use crate::{
    api::{AbortOnDrop, ApiClient},
    notebooks_model::{
        add_page_ops, add_text_box_ops, apply_local, create_notebook_ops, delete_ops,
        edit_block_ops, empty_scene, rename_ops, LoadState, NotebookSelection, NotebookState,
    },
    theme::{hex, palette, AppThemeMode, Palette},
};
use cboard_core::scene::PageTemplate;
use cboard_web::{
    model::SceneResponse,
    notes::{text_of, Page, Stroke, BOX_W},
};
use gpui_kit::{
    assets::IconName as AssetIcon,
    canvas,
    component::{
        input::{Input, InputEvent, InputState},
        theme::Theme,
        Icon, Sizable as _,
    },
    div, point,
    prelude::FluentBuilder as _,
    px, AnyElement, AppContext as _, Context, Entity, EventEmitter, FontWeight, Hsla,
    InteractiveElement as _, IntoElement, MouseButton, MouseDownEvent, ParentElement as _,
    PathBuilder, Render, StatefulInteractiveElement as _, Styled as _, Task, TestSupportExt as _,
    Window,
};
use serde_json::Value;
use std::sync::Arc;

/// The open notebook or page changed; the app keeps it for the next visit.
pub struct NotebookSelectionChanged(pub NotebookSelection);
impl EventEmitter<NotebookSelectionChanged> for NotebooksView {}

pub struct StartNotebooksSidebarResize(pub f32);
impl EventEmitter<StartNotebooksSidebarResize> for NotebooksView {}

const ZOOM_MIN: f32 = 0.5;
const ZOOM_MAX: f32 = 1.5;
const ZOOM_STEP: f32 = 0.1;
const RULE_GAP: f64 = 32.0;

/// What to do once a write has been accepted and its created ids are known.
#[derive(Clone, Copy, PartialEq, Eq)]
enum After {
    Nothing,
    OpenNotebook,
    ShowNewPage,
    EditNewBox,
}

pub struct NotebooksView {
    api: Option<Arc<ApiClient>>,
    project: String,
    state: NotebookState,
    /// The scene held locally when there is no server (tests); `None` when connected.
    local: Option<SceneResponse>,
    local_seq: u64,
    sidebar_open: bool,
    sidebar_width: f32,
    editable: bool,
    zoom: f32,
    error: Option<String>,
    /// The text box being edited, and the input that holds its text.
    editing: Option<String>,
    input: Entity<InputState>,
    pending_edit_text: Option<String>,
    /// The notebook being renamed, and its input.
    renaming: Option<String>,
    rename_input: Entity<InputState>,
    pending_rename_text: Option<String>,
    /// A notebook or page whose delete button was pressed once.
    delete_armed: Option<String>,
    emitted: NotebookSelection,
    select_last_page: bool,
    edit_new_box: Option<String>,
    list_gen: u64,
    pages_gen: u64,
    list_task: Option<Task<()>>,
    pages_task: Option<Task<()>>,
    write_task: Option<Task<()>>,
    refresh_again: bool,
}

impl NotebooksView {
    pub fn new(
        api: Option<Arc<ApiClient>>,
        project: String,
        selection: NotebookSelection,
        seed: Option<SceneResponse>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let input = cx.new(|cx| InputState::new(window, cx).placeholder("Text"));
        cx.subscribe(&input, |view, _, ev: &InputEvent, cx| match ev {
            InputEvent::PressEnter { shift: false, .. } => view.commit_edit(cx),
            InputEvent::Blur => view.commit_edit(cx),
            _ => {}
        })
        .detach();
        let rename_input = cx.new(|cx| InputState::new(window, cx).placeholder("Notebook name"));
        cx.subscribe(&rename_input, |view, _, ev: &InputEvent, cx| match ev {
            InputEvent::PressEnter { .. } | InputEvent::Blur => view.commit_rename(cx),
            _ => {}
        })
        .detach();
        let local = api.is_none().then(|| seed.unwrap_or_else(empty_scene));
        let mut view = Self {
            emitted: selection.clone(),
            state: NotebookState::with_selection(selection),
            api,
            project,
            local,
            local_seq: 0,
            sidebar_open: true,
            sidebar_width: 240.0,
            editable: true,
            zoom: 0.9,
            error: None,
            editing: None,
            input,
            pending_edit_text: None,
            renaming: None,
            rename_input,
            pending_rename_text: None,
            delete_armed: None,
            select_last_page: false,
            edit_new_box: None,
            list_gen: 0,
            pages_gen: 0,
            list_task: None,
            pages_task: None,
            write_task: None,
            refresh_again: false,
        };
        if view.local.is_some() {
            view.reapply_local();
            view.emitted = view.state.selection.clone();
        } else {
            view.refresh(cx);
        }
        view
    }

    pub fn state(&self) -> &NotebookState {
        &self.state
    }

    pub fn zoom(&self) -> f32 {
        self.zoom
    }

    pub fn is_editing_block(&self) -> bool {
        self.editing.is_some()
    }

    pub fn set_sidebar(&mut self, open: bool, width: f32, cx: &mut Context<Self>) {
        let width = if width.is_finite() { width } else { 240.0 };
        if self.sidebar_open != open || (self.sidebar_width - width).abs() > 0.5 {
            self.sidebar_open = open;
            self.sidebar_width = width;
            cx.notify();
        }
    }

    pub fn set_editable(&mut self, editable: bool, cx: &mut Context<Self>) {
        if self.editable != editable {
            self.editable = editable;
            if !editable {
                self.editing = None;
                self.renaming = None;
                self.delete_armed = None;
            }
            cx.notify();
        }
    }

    // ---- Reading ----------------------------------------------------------------------------

    fn reapply_local(&mut self) {
        let Some(local) = self.local.as_ref() else {
            return;
        };
        self.state.apply_list(local);
        if let Some(nb) = self.state.selection.notebook.clone() {
            self.state.apply_pages(&nb, local);
        }
        self.after_pages_applied();
    }

    /// Reads the notebook list, then the open notebook's pages. A request made while one is in
    /// flight runs once more when it ends, so a change is never missed.
    pub fn refresh(&mut self, cx: &mut Context<Self>) {
        let Some(api) = self.api.clone() else {
            return;
        };
        if self.list_task.is_some() {
            self.refresh_again = true;
            return;
        }
        self.list_gen += 1;
        let gen = self.list_gen;
        let project = self.project.clone();
        let api_call = Arc::clone(&api);
        let Some(job) =
            api.spawn_future(async move { api_call.fetch_notes_scene(&project, None).await })
        else {
            return;
        };
        let abort = AbortOnDrop(job.abort_handle());
        self.list_task = Some(cx.spawn(async move |this, cx| {
            let _abort = abort;
            let result = job.await.unwrap_or_else(|e| Err(e.to_string()));
            let _ = this.update(cx, |view, cx| {
                view.list_task = None;
                if gen == view.list_gen {
                    match result {
                        Ok(resp) => {
                            view.state.apply_list(&resp);
                            view.error = None;
                            view.emit_selection(cx);
                            view.fetch_pages(cx);
                        }
                        Err(e) => view.state.fail(e),
                    }
                }
                if std::mem::take(&mut view.refresh_again) {
                    view.refresh(cx);
                }
                cx.notify();
            });
        }));
    }

    fn fetch_pages(&mut self, cx: &mut Context<Self>) {
        let (Some(api), Some(notebook)) = (self.api.clone(), self.state.selection.notebook.clone())
        else {
            return;
        };
        self.pages_gen += 1;
        let gen = self.pages_gen;
        let project = self.project.clone();
        let api_call = Arc::clone(&api);
        let nb = notebook.clone();
        let Some(job) =
            api.spawn_future(async move { api_call.fetch_notes_scene(&project, Some(&nb)).await })
        else {
            return;
        };
        let abort = AbortOnDrop(job.abort_handle());
        self.pages_task = Some(cx.spawn(async move |this, cx| {
            let _abort = abort;
            let result = job.await.unwrap_or_else(|e| Err(e.to_string()));
            let _ = this.update(cx, |view, cx| {
                if gen == view.pages_gen {
                    view.pages_task = None;
                    match result {
                        Ok(resp) => {
                            if view.state.apply_pages(&notebook, &resp) {
                                view.after_pages_applied();
                                view.emit_selection(cx);
                            }
                        }
                        Err(e) => view.error = Some(format!("Could not load pages: {e}")),
                    }
                    cx.notify();
                }
            });
        }));
    }

    /// Follows up a write that created a page or a text box, once the read shows it.
    fn after_pages_applied(&mut self) {
        if std::mem::take(&mut self.select_last_page) {
            if let Some(id) = self.state.pages.last().map(|p| p.id.clone()) {
                self.state.select_page(&id);
            }
        }
        if let Some(id) = self.edit_new_box.take() {
            if let Some(text) = self.state.block(&id).map(|b| text_of(&b.spans)) {
                self.editing = Some(id);
                self.pending_edit_text = Some(text);
            }
        }
        if let Some(id) = &self.editing {
            if self.state.block(id).is_none() {
                self.editing = None;
            }
        }
    }

    fn emit_selection(&mut self, cx: &mut Context<Self>) {
        if self.emitted != self.state.selection {
            self.emitted = self.state.selection.clone();
            cx.emit(NotebookSelectionChanged(self.emitted.clone()));
        }
    }

    // ---- Writing ----------------------------------------------------------------------------

    fn write(&mut self, ops: Value, after: After, cx: &mut Context<Self>) {
        if !self.editable {
            self.error = Some("This project is read only.".to_owned());
            cx.notify();
            return;
        }
        if let Some(local) = self.local.as_mut() {
            match apply_local(local, &ops, &mut self.local_seq) {
                Ok(named) => {
                    self.reapply_local_after(after, |c| named.get(c).cloned());
                    self.emit_selection(cx);
                }
                Err(e) => self.error = Some(e),
            }
            cx.notify();
            return;
        }
        let Some(api) = self.api.clone() else {
            return;
        };
        let project = self.project.clone();
        let api_call = Arc::clone(&api);
        let Some(job) =
            api.spawn_future(async move { api_call.write_scene_ops(&project, ops).await })
        else {
            return;
        };
        // The write itself is not aborted when the view goes away: it only stops waiting for it.
        self.write_task = Some(cx.spawn(async move |this, cx| {
            let result = job.await.unwrap_or_else(|e| Err(e.to_string()));
            let _ = this.update(cx, |view, cx| {
                match result {
                    Ok(reply) => {
                        let created = |client: &str| {
                            reply
                                .created
                                .iter()
                                .find(|c| c.client_id.as_deref() == Some(client))
                                .map(|c| c.node_id.clone())
                        };
                        match after {
                            After::OpenNotebook => {
                                if let Some(id) = created("nb") {
                                    view.state.open_created(id);
                                }
                            }
                            After::ShowNewPage => view.select_last_page = true,
                            After::EditNewBox => view.edit_new_box = created("b"),
                            After::Nothing => {}
                        }
                        view.emit_selection(cx);
                    }
                    Err(e) => view.error = Some(format!("Could not save: {e}")),
                }
                // Read back either way: after a failure this replaces the optimistic text.
                view.refresh(cx);
                cx.notify();
            });
        }));
    }

    fn reapply_local_after(&mut self, after: After, created: impl Fn(&str) -> Option<String>) {
        match after {
            After::OpenNotebook => {
                if let Some(id) = created("nb") {
                    self.state.open_created(id);
                }
            }
            After::ShowNewPage => self.select_last_page = true,
            After::EditNewBox => self.edit_new_box = created("b"),
            After::Nothing => {}
        }
        self.reapply_local();
    }

    // ---- Actions ----------------------------------------------------------------------------

    pub fn create_notebook(&mut self, cx: &mut Context<Self>) {
        let title = self.state.next_notebook_title();
        self.write(create_notebook_ops(&title), After::OpenNotebook, cx);
    }

    pub fn select_notebook(&mut self, id: &str, cx: &mut Context<Self>) {
        self.commit_edit(cx);
        self.delete_armed = None;
        if self.state.select_notebook(id) {
            if self.local.is_some() {
                self.reapply_local();
            } else {
                self.fetch_pages(cx);
            }
            self.emit_selection(cx);
        }
        cx.notify();
    }

    pub fn select_page(&mut self, id: &str, cx: &mut Context<Self>) {
        self.commit_edit(cx);
        if self.state.select_page(id) {
            self.emit_selection(cx);
        }
        cx.notify();
    }

    fn step_page(&mut self, delta: isize, cx: &mut Context<Self>) {
        let Some(i) = self.state.selected_page_index() else {
            return;
        };
        let next = i as isize + delta;
        if let Some(id) = usize::try_from(next)
            .ok()
            .and_then(|n| self.state.pages.get(n))
            .map(|p| p.id.clone())
        {
            self.select_page(&id, cx);
        }
    }

    pub fn add_page(&mut self, cx: &mut Context<Self>) {
        if let Some(nb) = self.state.selection.notebook.clone() {
            self.write(add_page_ops(&nb), After::ShowNewPage, cx);
        }
    }

    pub fn add_text_box(&mut self, cx: &mut Context<Self>) {
        self.commit_edit(cx);
        if let Some(ops) = self.state.selected_page().map(add_text_box_ops) {
            self.write(ops, After::EditNewBox, cx);
        }
    }

    fn set_zoom(&mut self, zoom: f32, cx: &mut Context<Self>) {
        self.zoom = zoom.clamp(ZOOM_MIN, ZOOM_MAX);
        cx.notify();
    }

    fn begin_edit(&mut self, id: &str, cx: &mut Context<Self>) {
        if !self.editable || self.editing.as_deref() == Some(id) {
            return;
        }
        self.commit_edit(cx);
        if let Some(text) = self.state.block(id).map(|b| text_of(&b.spans)) {
            self.editing = Some(id.to_owned());
            self.pending_edit_text = Some(text);
            cx.notify();
        }
    }

    fn commit_edit(&mut self, cx: &mut Context<Self>) {
        if self.pending_edit_text.is_some() {
            return; // the input is still being filled; a blur now is not a commit
        }
        let Some(id) = self.editing.take() else {
            return;
        };
        let text = self.input.read(cx).value().to_string();
        let ops = self
            .state
            .block(&id)
            .and_then(|block| edit_block_ops(block, &text));
        if let Some(ops) = ops {
            self.state.set_block_text(&id, &text);
            self.write(ops, After::Nothing, cx);
        }
        cx.notify();
    }

    fn cancel_edit(&mut self, cx: &mut Context<Self>) {
        self.pending_edit_text = None;
        if self.editing.take().is_some() {
            cx.notify();
        }
    }

    fn begin_rename(&mut self, id: &str, cx: &mut Context<Self>) {
        if !self.editable {
            return;
        }
        if let Some(title) = self
            .state
            .list
            .iter()
            .find(|n| n.id == id)
            .map(|n| n.title.clone())
        {
            self.renaming = Some(id.to_owned());
            self.pending_rename_text = Some(title);
            cx.notify();
        }
    }

    fn commit_rename(&mut self, cx: &mut Context<Self>) {
        if self.pending_rename_text.is_some() {
            return;
        }
        let Some(id) = self.renaming.take() else {
            return;
        };
        let title = self.rename_input.read(cx).value().to_string();
        let current = self
            .state
            .list
            .iter()
            .find(|n| n.id == id)
            .map(|n| n.title.clone())
            .unwrap_or_default();
        if let Some(ops) = rename_ops(&id, &current, &title) {
            self.state.set_title(&id, &title);
            self.write(ops, After::Nothing, cx);
        }
        cx.notify();
    }

    /// The first press arms the button, the second deletes: a notebook or page is not recoverable.
    fn press_delete(&mut self, id: &str, cx: &mut Context<Self>) {
        if self.delete_armed.as_deref() == Some(id) {
            self.delete_armed = None;
            self.write(delete_ops(id), After::Nothing, cx);
        } else {
            self.delete_armed = Some(id.to_owned());
        }
        cx.notify();
    }
}

fn color(code: &str) -> Hsla {
    code.strip_prefix('#')
        .and_then(|h| u32::from_str_radix(h, 16).ok())
        .filter(|_| code.len() == 7)
        .map_or_else(|| hex(0x1f2328), hex)
}

fn template_label(t: PageTemplate) -> &'static str {
    match t {
        PageTemplate::Blank => "Blank",
        PageTemplate::Ruled => "Ruled",
        PageTemplate::Grid => "Grid",
        PageTemplate::Doc => "Document",
    }
}

/// Paints the page's ruling and saved ink. Everything is page-local world px times `zoom`.
fn paint_page(
    bounds: gpui_kit::Bounds<gpui_kit::Pixels>,
    window: &mut Window,
    template: PageTemplate,
    (w, h): (f64, f64),
    strokes: &[Stroke],
    zoom: f32,
    rule: Hsla,
) {
    let at = |x: f64, y: f64| bounds.origin + point(px(x as f32 * zoom), px(y as f32 * zoom));
    let lines = |horizontal: bool, vertical: bool| {
        let mut b = PathBuilder::stroke(px(1.0));
        let mut any = false;
        if horizontal {
            let mut y = RULE_GAP * 2.0;
            while y < h {
                b.move_to(at(0.0, y));
                b.line_to(at(w, y));
                any = true;
                y += RULE_GAP;
            }
        }
        if vertical {
            let mut x = RULE_GAP;
            while x < w {
                b.move_to(at(x, 0.0));
                b.line_to(at(x, h));
                any = true;
                x += RULE_GAP;
            }
        }
        any.then(|| b.build().ok()).flatten()
    };
    let ruling = match template {
        PageTemplate::Ruled => lines(true, false),
        PageTemplate::Grid => lines(true, true),
        PageTemplate::Blank | PageTemplate::Doc => None,
    };
    if let Some(path) = ruling {
        window.paint_path(path, rule);
    }
    for s in strokes {
        let pts = s.placed(s.origin(None));
        let Some(first) = pts.first() else {
            continue;
        };
        let mut b = PathBuilder::stroke(px((s.stroke_width as f32 * zoom).max(1.0)));
        b.move_to(at(first.x, first.y));
        // A tap is one sample: draw it as a dot-length line.
        let mut drew = false;
        for p in pts.iter().skip(1) {
            b.line_to(at(p.x, p.y));
            drew = true;
        }
        if !drew {
            b.line_to(at(first.x + 0.5, first.y));
        }
        if let Ok(path) = b.build() {
            let c = color(&s.color);
            window.paint_path(path, if s.highlighter { c.opacity(0.35) } else { c });
        }
    }
}

impl Render for NotebooksView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let mode = if Theme::global(cx).is_dark() {
            AppThemeMode::AshDark
        } else {
            AppThemeMode::Light
        };
        let p = palette(mode);
        if let Some(text) = self.pending_edit_text.take() {
            self.input.update(cx, |input, cx| {
                input.set_value(text, window, cx);
                input.focus(window, cx);
            });
        }
        if let Some(text) = self.pending_rename_text.take() {
            self.rename_input.update(cx, |input, cx| {
                input.set_value(text, window, cx);
                input.focus(window, cx);
            });
        }
        let sidebar = self.render_sidebar(p, cx);
        let main = self.render_main(p, mode, cx);
        div()
            .id("notebooks-surface")
            .test_support()
            .size_full()
            .flex()
            .overflow_hidden()
            .text_sm()
            .text_color(p.text)
            .bg(p.bg_app)
            .when(self.sidebar_open, |this| {
                this.child(sidebar).child(
                    div()
                        .id("resize-notebooks-rail")
                        .test_support()
                        .w(px(5.0))
                        .h_full()
                        .flex_none()
                        .cursor_col_resize()
                        .bg(p.border)
                        .hover(|st| st.bg(p.accent))
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(|_, ev: &MouseDownEvent, _, cx| {
                                cx.emit(StartNotebooksSidebarResize(ev.position.x.into()));
                            }),
                        ),
                )
            })
            .child(main)
    }
}

impl NotebooksView {
    fn icon_button(
        &self,
        id: impl Into<gpui_kit::ElementId>,
        icon: AssetIcon,
        p: Palette,
        active: bool,
    ) -> impl gpui_kit::StatefulInteractiveElement + IntoElement {
        div()
            .id(id)
            .test_support()
            .size(px(22.0))
            .flex_none()
            .rounded(px(5.0))
            .cursor_pointer()
            .flex()
            .items_center()
            .justify_center()
            .when(active, |this| this.bg(p.accent_soft))
            .hover(|st| st.bg(p.surface_3))
            .child(Icon::new(icon).xsmall().text_color(if active {
                p.accent_text
            } else {
                p.text_2
            }))
    }

    fn render_sidebar(&self, p: Palette, cx: &mut Context<Self>) -> AnyElement {
        let mut list = div()
            .id("nb-list")
            .test_support()
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .p_2()
            .flex()
            .flex_col()
            .gap(px(2.0));
        for nb in &self.state.list {
            let active = self.state.selection.notebook.as_deref() == Some(nb.id.as_str());
            let renaming = self.renaming.as_deref() == Some(nb.id.as_str());
            let armed = self.delete_armed.as_deref() == Some(nb.id.as_str());
            let (open_id, rename_id, delete_id) = (nb.id.clone(), nb.id.clone(), nb.id.clone());
            let row = div()
                .id(format!("nb-row-{}", nb.id))
                .test_support()
                .flex()
                .items_center()
                .gap(px(4.0))
                .px(px(6.0))
                .h(px(28.0))
                .rounded(px(6.0))
                .bg(if active {
                    p.accent_soft
                } else {
                    p.surface_sidebar
                })
                .hover(|st| st.bg(if active { p.accent_soft } else { p.surface_2 }))
                .child(
                    Icon::new(AssetIcon::NotebookPen)
                        .xsmall()
                        .text_color(if active { p.accent_text } else { p.notebooks }),
                )
                .child(if renaming {
                    div()
                        .flex_1()
                        .min_w_0()
                        .on_key_down(cx.listener(|view, ev: &gpui_kit::KeyDownEvent, _, cx| {
                            if ev.keystroke.key == "escape" {
                                view.renaming = None;
                                view.pending_rename_text = None;
                                cx.notify();
                            }
                        }))
                        .child(Input::new(&self.rename_input).id("nb-rename-input"))
                        .into_any_element()
                } else {
                    div()
                        .id(format!("nb-open-{}", nb.id))
                        .test_support()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .cursor_pointer()
                        .text_color(if active { p.accent_text } else { p.text })
                        .font_weight(if active {
                            FontWeight::MEDIUM
                        } else {
                            FontWeight::NORMAL
                        })
                        .on_click(cx.listener(move |view, _, _, cx| {
                            view.select_notebook(&open_id, cx);
                        }))
                        .child(nb.title.clone())
                        .into_any_element()
                })
                .when(active && !renaming && self.editable, |this| {
                    this.child(
                        self.icon_button(
                            format!("nb-rename-{}", nb.id),
                            AssetIcon::Pencil,
                            p,
                            false,
                        )
                        .on_click(cx.listener(move |view, _, _, cx| {
                            view.begin_rename(&rename_id, cx);
                        })),
                    )
                    .child(
                        self.icon_button(
                            format!("nb-delete-{}", nb.id),
                            AssetIcon::Trash,
                            p,
                            armed,
                        )
                        .on_click(cx.listener(move |view, _, _, cx| {
                            view.press_delete(&delete_id, cx);
                        })),
                    )
                });
            list = list.child(row);
            if armed {
                list = list.child(
                    div()
                        .id(format!("nb-delete-hint-{}", nb.id))
                        .test_support()
                        .px(px(8.0))
                        .text_size(px(11.0))
                        .text_color(p.danger)
                        .child("Press delete again to remove this notebook and its pages."),
                );
            }
            if active {
                for (i, page) in self.state.pages.iter().enumerate() {
                    let page_active =
                        self.state.selection.page.as_deref() == Some(page.id.as_str());
                    let page_armed = self.delete_armed.as_deref() == Some(page.id.as_str());
                    let (open_page, delete_page) = (page.id.clone(), page.id.clone());
                    list = list.child(
                        div()
                            .id(format!("nb-page-row-{}", page.id))
                            .test_support()
                            .flex()
                            .items_center()
                            .gap(px(4.0))
                            .ml(px(14.0))
                            .px(px(6.0))
                            .h(px(26.0))
                            .rounded(px(6.0))
                            .bg(if page_active {
                                p.surface_3
                            } else {
                                p.surface_sidebar
                            })
                            .hover(|st| st.bg(p.surface_2))
                            .child(
                                div()
                                    .id(format!("nb-page-open-{}", page.id))
                                    .test_support()
                                    .flex_1()
                                    .min_w_0()
                                    .truncate()
                                    .cursor_pointer()
                                    .text_color(if page_active { p.text } else { p.text_2 })
                                    .on_click(cx.listener(move |view, _, _, cx| {
                                        view.select_page(&open_page, cx);
                                    }))
                                    .child(format!(
                                        "Page {} · {}",
                                        i + 1,
                                        template_label(page.template)
                                    )),
                            )
                            .when(page_active && self.editable, |this| {
                                this.child(
                                    self.icon_button(
                                        format!("nb-page-delete-{}", page.id),
                                        AssetIcon::Trash,
                                        p,
                                        page_armed,
                                    )
                                    .on_click(cx.listener(
                                        move |view, _, _, cx| {
                                            view.press_delete(&delete_page, cx);
                                        },
                                    )),
                                )
                            }),
                    );
                    if page_armed {
                        list = list.child(
                            div()
                                .id(format!("nb-page-delete-hint-{}", page.id))
                                .test_support()
                                .ml(px(14.0))
                                .px(px(8.0))
                                .text_size(px(11.0))
                                .text_color(p.danger)
                                .child("Press delete again to remove this page."),
                        );
                    }
                }
                if self.editable {
                    list = list.child(
                        div()
                            .id("nb-add-page")
                            .test_support()
                            .ml(px(14.0))
                            .px(px(6.0))
                            .h(px(26.0))
                            .rounded(px(6.0))
                            .cursor_pointer()
                            .flex()
                            .items_center()
                            .gap(px(6.0))
                            .text_color(p.text_3)
                            .hover(|st| st.bg(p.surface_2).text_color(p.text_2))
                            .on_click(cx.listener(|view, _, _, cx| view.add_page(cx)))
                            .child(Icon::new(AssetIcon::Plus).xsmall())
                            .child("Add page"),
                    );
                }
            }
        }
        div()
            .flex()
            .flex_col()
            .flex_none()
            .w(px(self.sidebar_width))
            .max_w_full()
            .h_full()
            .bg(p.surface_sidebar)
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .p_3()
                    .child(
                        div()
                            .text_size(px(13.0))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(p.text)
                            .child("Notebooks"),
                    )
                    .when(self.editable, |this| {
                        this.child(
                            div()
                                .id("nb-new")
                                .test_support()
                                .size(px(26.0))
                                .rounded(px(6.0))
                                .bg(p.surface_2)
                                .border_1()
                                .border_color(p.border)
                                .cursor_pointer()
                                .hover(|st| st.bg(p.surface_3).border_color(p.border_strong))
                                .flex()
                                .items_center()
                                .justify_center()
                                .on_click(cx.listener(|view, _, _, cx| view.create_notebook(cx)))
                                .child(Icon::new(AssetIcon::Plus).xsmall().text_color(p.text_2)),
                        )
                    }),
            )
            .child(list)
            .into_any_element()
    }

    fn pill_button(
        &self,
        id: &'static str,
        label: &'static str,
        p: Palette,
    ) -> impl gpui_kit::StatefulInteractiveElement + IntoElement {
        div()
            .id(id)
            .test_support()
            .h(px(26.0))
            .px(px(10.0))
            .rounded(px(6.0))
            .bg(p.surface_2)
            .border_1()
            .border_color(p.border)
            .cursor_pointer()
            .hover(|st| st.bg(p.surface_3).border_color(p.border_strong))
            .flex()
            .items_center()
            .text_size(px(12.0))
            .text_color(p.text)
            .child(label)
    }

    fn centered(&self, id: &'static str, p: Palette, body: impl IntoElement) -> AnyElement {
        div()
            .id(id)
            .test_support()
            .flex_1()
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .gap(px(10.0))
            .text_color(p.text_2)
            .child(body)
            .into_any_element()
    }

    fn render_main(&self, p: Palette, mode: AppThemeMode, cx: &mut Context<Self>) -> AnyElement {
        let body: AnyElement = match &self.state.load {
            LoadState::Loading => self.centered("nb-loading", p, "Loading notebooks…"),
            LoadState::Failed(e) => self.centered(
                "nb-error",
                p,
                div()
                    .flex()
                    .flex_col()
                    .items_center()
                    .gap(px(10.0))
                    .child(
                        div()
                            .text_color(p.danger)
                            .child(format!("Could not load notebooks: {e}")),
                    )
                    .child(
                        self.pill_button("nb-retry", "Retry", p)
                            .on_click(cx.listener(|view, _, _, cx| {
                                view.state.load = LoadState::Loading;
                                view.refresh(cx);
                                cx.notify();
                            })),
                    ),
            ),
            LoadState::Ready if self.state.list.is_empty() => self.centered(
                "nb-empty",
                p,
                div()
                    .flex()
                    .flex_col()
                    .items_center()
                    .gap(px(10.0))
                    .child(
                        Icon::new(AssetIcon::NotebookPen)
                            .large()
                            .text_color(p.notebooks),
                    )
                    .child(div().text_color(p.text).child("No notebooks yet"))
                    .when(self.editable, |this| {
                        this.child(
                            self.pill_button("nb-empty-create", "Create notebook", p)
                                .on_click(cx.listener(|view, _, _, cx| view.create_notebook(cx))),
                        )
                    }),
            ),
            LoadState::Ready => match self.state.selected_page() {
                None => self.centered(
                    "nb-no-pages",
                    p,
                    div()
                        .flex()
                        .flex_col()
                        .items_center()
                        .gap(px(10.0))
                        .child("This notebook has no pages")
                        .when(self.editable, |this| {
                            this.child(
                                self.pill_button("nb-empty-add-page", "Add page", p)
                                    .on_click(cx.listener(|view, _, _, cx| view.add_page(cx))),
                            )
                        }),
                ),
                Some(page) => self.render_page_area(p, mode, page, cx),
            },
        };
        let title = self
            .state
            .selected_notebook()
            .map_or("Notebooks".to_owned(), |n| n.title.clone());
        let page_count = self.state.pages.len();
        let page_no = self.state.selected_page_index().map_or(0, |i| i + 1);
        div()
            .flex_1()
            .min_w_0()
            .h_full()
            .flex()
            .flex_col()
            .bg(p.surface)
            .child(
                div()
                    .id("nb-header")
                    .test_support()
                    .h(px(40.0))
                    .flex_none()
                    .flex()
                    .items_center()
                    .gap(px(8.0))
                    .px(px(12.0))
                    .border_b_1()
                    .border_color(p.border)
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(title),
                    )
                    .when(!self.editable, |this| {
                        this.child(div().text_color(p.warn).child("Read only"))
                    })
                    .when(page_count > 0, |this| {
                        this.child(
                            self.icon_button("nb-prev-page", AssetIcon::ChevronLeft, p, false)
                                .on_click(cx.listener(|view, _, _, cx| view.step_page(-1, cx))),
                        )
                        .child(
                            div()
                                .id("nb-page-counter")
                                .text_color(p.text_2)
                                .child(format!("Page {page_no} of {page_count}")),
                        )
                        .child(
                            self.icon_button("nb-next-page", AssetIcon::ChevronRight, p, false)
                                .on_click(cx.listener(|view, _, _, cx| view.step_page(1, cx))),
                        )
                        .when(self.editable, |this| {
                            this.child(
                                self.pill_button("nb-add-text", "Add text", p)
                                    .on_click(cx.listener(|view, _, _, cx| view.add_text_box(cx))),
                            )
                        })
                        .child(
                            self.icon_button("nb-zoom-out", AssetIcon::Minus, p, false)
                                .on_click(cx.listener(|view, _, _, cx| {
                                    view.set_zoom(view.zoom - ZOOM_STEP, cx)
                                })),
                        )
                        .child(
                            div()
                                .id("nb-zoom-label")
                                .w(px(38.0))
                                .text_center()
                                .text_color(p.text_2)
                                .child(format!("{}%", (self.zoom * 100.0).round() as u32)),
                        )
                        .child(
                            self.icon_button("nb-zoom-in", AssetIcon::Plus, p, false)
                                .on_click(cx.listener(|view, _, _, cx| {
                                    view.set_zoom(view.zoom + ZOOM_STEP, cx)
                                })),
                        )
                    }),
            )
            .when_some(self.error.clone(), |this, msg| {
                this.child(
                    div()
                        .id("nb-notice")
                        .test_support()
                        .px(px(12.0))
                        .py(px(6.0))
                        .bg(p.surface_2)
                        .text_color(p.warn)
                        .cursor_pointer()
                        .on_click(cx.listener(|view, _, _, cx| {
                            view.error = None;
                            cx.notify();
                        }))
                        .child(format!("{msg} (click to dismiss)")),
                )
            })
            .child(body)
            .into_any_element()
    }

    fn render_page_area(
        &self,
        p: Palette,
        mode: AppThemeMode,
        page: &Page,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let zoom = self.zoom;
        // Paper stays light in both themes so saved dark ink reads; dark mode only softens it.
        let paper = if mode.is_dark() {
            hex(0xdcdcd8)
        } else {
            hex(0xffffff)
        };
        let ink = hex(0x1f2328);
        let rule = if mode.is_dark() {
            hex(0xb9bcc2)
        } else {
            hex(0xd5d9e0)
        };
        let (w, h) = (page.w, page.h);
        let (template, strokes) = (page.template, page.strokes.clone());
        let mut card = div()
            .id(format!("nb-page-{}", page.id))
            .test_support()
            .relative()
            .flex_none()
            .w(px(w as f32 * zoom))
            .h(px(h as f32 * zoom))
            .bg(paper)
            .border_1()
            .border_color(p.border_strong)
            .rounded(px(3.0))
            .overflow_hidden()
            .child(
                canvas(
                    |_, _, _| (),
                    move |bounds, _, window, _| {
                        paint_page(bounds, window, template, (w, h), &strokes, zoom, rule);
                    },
                )
                .absolute()
                .size_full(),
            );
        for (i, block) in page.blocks.iter().enumerate() {
            let text = text_of(&block.spans);
            let editing = self.editing.as_deref() == Some(block.id.as_str());
            let x = block.x.unwrap_or(48.0);
            let y = block.y.unwrap_or(48.0 + 40.0 * i as f64);
            let width = block.w.unwrap_or(BOX_W);
            let size = match (block.kind, block.level) {
                (cboard_core::scene::RichBlockKind::Heading, 1) => 22.0,
                (cboard_core::scene::RichBlockKind::Heading, 2) => 19.0,
                (cboard_core::scene::RichBlockKind::Heading, _) => 17.0,
                _ => 15.0,
            };
            let id = block.id.clone();
            let heading = block.kind == cboard_core::scene::RichBlockKind::Heading;
            card = card.child(
                div()
                    .id(format!("nb-block-{}", block.id))
                    .test_support()
                    .absolute()
                    .left(px(x as f32 * zoom))
                    .top(px(y as f32 * zoom))
                    .w(px(width as f32 * zoom))
                    .min_h(px(22.0 * zoom))
                    .px(px(4.0))
                    .rounded(px(3.0))
                    .border_1()
                    .border_color(if editing { p.accent } else { hex(0x00000000) })
                    .text_size(px(size * zoom))
                    .text_color(ink)
                    .when(heading, |this| this.font_weight(FontWeight::BOLD))
                    .when(self.editable && !editing, |this| {
                        this.cursor_text()
                            .hover(|st| st.border_color(p.border_strong))
                            .on_click(cx.listener(move |view, _, _, cx| view.begin_edit(&id, cx)))
                    })
                    .child(if editing {
                        div()
                            .on_key_down(cx.listener(|view, ev: &gpui_kit::KeyDownEvent, _, cx| {
                                if ev.keystroke.key == "escape" {
                                    view.cancel_edit(cx);
                                }
                            }))
                            .child(Input::new(&self.input).id("nb-block-input"))
                            .into_any_element()
                    } else if text.is_empty() {
                        div()
                            .text_color(hex(0x8a8f98))
                            .child("Empty text box")
                            .into_any_element()
                    } else {
                        div().child(text).into_any_element()
                    }),
            );
        }
        div()
            .id("nb-page-scroll")
            .test_support()
            .flex_1()
            .min_h_0()
            .overflow_scroll()
            .bg(p.bg_app)
            .p(px(24.0))
            .child(div().flex().justify_center().child(card))
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{notebooks_model::LoadState, runtime::EmbeddedServer};
    use gpui_kit::{base::Root, size, test::TestWindowExt, TestAppContext};

    fn mount(
        cx: &mut TestAppContext,
        api: Option<Arc<ApiClient>>,
    ) -> (gpui_kit::WindowHandle<Root>, Entity<NotebooksView>) {
        cx.update(gpui_kit::init);
        let mut view = None;
        let window = cx.open_window(size(px(960.), px(640.)), |window, cx| {
            let v = cx.new(|cx| {
                NotebooksView::new(
                    api,
                    "p".into(),
                    NotebookSelection::default(),
                    None,
                    window,
                    cx,
                )
            });
            view = Some(v.clone());
            Root::new(v, window, cx)
        });
        (window, view.expect("view built"))
    }

    #[gpui_kit::test]
    fn empty_loading_and_error_states_render_and_recover(cx: &mut TestAppContext) {
        // Offline copy: an empty scene is the empty state, and its button creates a notebook.
        let (window, view) = mount(cx, None);
        cx.update_window(window.into(), |_, window, cx| {
            window.render_frame(cx);
            assert!(window.try_find("nb-empty").is_some());
            assert!(window.try_find("nb-loading").is_none());
            window.click("nb-empty-create", cx);
            window.render_frame(cx);
            assert!(window.try_find("nb-empty").is_none());
            let titles: Vec<_> = view
                .read(cx)
                .state()
                .list
                .iter()
                .map(|n| n.title.clone())
                .collect();
            assert_eq!(titles, ["Notebook 1"]);
            // One ruled page, selected, with its page row in the rail.
            let state = view.read(cx).state();
            assert_eq!(state.pages.len(), 1);
            let page = state.selection.page.clone().expect("first page selected");
            assert!(window.try_find(format!("nb-page-row-{page}")).is_some());
        })
        .unwrap();

        // Connected, before the first read ends: Loading, then a failed read shows Retry.
        let api = Arc::new(ApiClient::new("http://127.0.0.1:1").unwrap());
        let (window, view) = mount(cx, Some(api));
        cx.update_window(window.into(), |_, window, cx| {
            window.render_frame(cx);
            assert_eq!(view.read(cx).state().load, LoadState::Loading);
            assert!(window.try_find("nb-loading").is_some());
            view.update(cx, |v, cx| {
                v.state.fail("connection refused".into());
                cx.notify();
            });
            window.render_frame(cx);
            assert!(window.try_find("nb-error").is_some());
            assert!(window.try_find("nb-loading").is_none());
            window.click("nb-retry", cx);
            window.render_frame(cx);
            assert!(window.try_find("nb-loading").is_some());
        })
        .unwrap();
    }

    async fn load_pages(api: &ApiClient, project: &str, nb: &str, st: &mut NotebookState) {
        let root = api.fetch_notes_scene(project, Some(nb)).await.unwrap();
        st.apply_pages(nb, &root);
    }

    #[test]
    fn notebook_round_trip_on_the_embedded_server() {
        let data = tempfile::tempdir().unwrap();
        let mut server = EmbeddedServer::start(data.path(), Some(0)).unwrap();
        let api = ApiClient::new(server.base_url.clone()).unwrap();
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        rt.block_on(async {
            let project = api.create_project("Notes", "private").await.unwrap().id;
            let created = |r: &crate::scene::SceneOpsReply, client: &str| {
                r.created
                    .iter()
                    .find(|c| c.client_id.as_deref() == Some(client))
                    .map(|c| c.node_id.clone())
                    .expect("created id")
            };
            let reply = api
                .write_scene_ops(&project, create_notebook_ops("Round trip"))
                .await
                .unwrap();
            let nb = created(&reply, "nb");

            let mut st = NotebookState::default();
            st.apply_list(&api.fetch_notes_scene(&project, None).await.unwrap());
            assert_eq!(st.selection.notebook.as_deref(), Some(nb.as_str()));
            assert_eq!(st.list[0].title, "Round trip");
            load_pages(&api, &project, &nb, &mut st).await;
            assert_eq!(st.pages.len(), 1);

            let reply = api
                .write_scene_ops(&project, add_text_box_ops(&st.pages[0].clone()))
                .await
                .unwrap();
            let block = created(&reply, "b");
            load_pages(&api, &project, &nb, &mut st).await;
            assert_eq!(text_of(&st.block(&block).unwrap().spans), "");

            // Typing, then deleting a multibyte character mid-text: positions are scalars.
            for (from, to) in [("", "héllo wörld"), ("héllo wörld", "hllo wörld!")] {
                let b = st.block(&block).unwrap().clone();
                assert_eq!(text_of(&b.spans), from);
                let ops = edit_block_ops(&b, to).unwrap();
                api.write_scene_ops(&project, ops).await.unwrap();
                load_pages(&api, &project, &nb, &mut st).await;
                assert_eq!(text_of(&st.block(&block).unwrap().spans), to);
            }

            api.write_scene_ops(&project, add_page_ops(&nb))
                .await
                .unwrap();
            load_pages(&api, &project, &nb, &mut st).await;
            assert_eq!(st.pages.len(), 2);

            let ops = rename_ops(&nb, "Round trip", "Renamed").unwrap();
            api.write_scene_ops(&project, ops).await.unwrap();
            st.apply_list(&api.fetch_notes_scene(&project, None).await.unwrap());
            assert_eq!(st.list[0].title, "Renamed");

            api.write_scene_ops(&project, delete_ops(&nb))
                .await
                .unwrap();
            st.apply_list(&api.fetch_notes_scene(&project, None).await.unwrap());
            assert!(st.list.is_empty());
        });
        drop(api);
        server.shutdown();
    }
}
