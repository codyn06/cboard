use crate::{
    api::{is_loopback_base_url, ApiClient, SessionInfo, WsEvent},
    canvas_view::{
        render_canvas_surface, CanvasViewportEvent, CanvasViewportView, LeftRailView,
        ZoomBenchState,
    },
    home_view::{new_search_input, render_home},
    modal_view::{new_modal_input, render_modal, AppModal},
    model::{
        build_commands, filter_commands, step_selection, CommandKind, ConnState, ProjectEntry,
        ProjectScope, SettingsSection, SidebarState, Surface,
    },
    palette_view::{new_palette_input, render_palette},
    prefs::{save_prefs, AppPrefs, ThemePreference},
    scene::{
        create_page_ops, created_page_id, delete_page_ops, next_page_after_delete, next_page_title,
        rename_page_ops, DesignPage, DesignScene, SceneResponse,
    },
    settings_view::{new_workspace_input, render_settings, SettingsViewProps},
    stubs_view::render_stub_surface,
    theme::{apply_theme, palette, AppThemeMode},
};
use cboard_canvas::Camera;
use gpui_kit::{
    actions,
    assets::IconName as AssetIcon,
    base::Selectable as _,
    component::{
        button::{Button, ButtonVariants as _},
        input::{InputEvent, InputState},
        Icon, IconName, Sizable as _, TitleBar,
    },
    div,
    prelude::FluentBuilder as _,
    px, AnyElement, App, AppContext as _, Context, Entity, FocusHandle, Focusable,
    InteractiveElement as _, IntoElement, KeyBinding, KeyDownEvent, MouseButton, MouseMoveEvent,
    ParentElement as _, PathPromptOptions, Pixels, Render, StatefulInteractiveElement as _,
    Styled as _, Subscription, TestSupportExt as _, Window,
};
use std::{
    cell::{Cell, RefCell},
    path::PathBuf,
    rc::Rc,
    sync::Arc,
};
use tokio::sync::mpsc;

actions!(
    cboard_desktop_gpui,
    [
        TogglePalette,
        ToggleSidebars,
        CloseOverlay,
        ZoomIn,
        ZoomOut,
        ZoomReset,
        ZoomFit
    ]
);

pub fn register_keybindings(cx: &mut App) {
    cx.bind_keys([
        KeyBinding::new("ctrl-k", TogglePalette, None),
        KeyBinding::new("cmd-k", TogglePalette, None),
        KeyBinding::new("ctrl-\\", ToggleSidebars, Some("CanvasWorkspace")),
        KeyBinding::new("cmd-\\", ToggleSidebars, Some("CanvasWorkspace")),
        KeyBinding::new("escape", CloseOverlay, None),
        KeyBinding::new("ctrl-=", ZoomIn, Some("CanvasWorkspace")),
        KeyBinding::new("ctrl-+", ZoomIn, Some("CanvasWorkspace")),
        KeyBinding::new("cmd-=", ZoomIn, Some("CanvasWorkspace")),
        KeyBinding::new("cmd-+", ZoomIn, Some("CanvasWorkspace")),
        KeyBinding::new("ctrl--", ZoomOut, Some("CanvasWorkspace")),
        KeyBinding::new("cmd--", ZoomOut, Some("CanvasWorkspace")),
        KeyBinding::new("ctrl-0", ZoomReset, Some("CanvasWorkspace")),
        KeyBinding::new("cmd-0", ZoomReset, Some("CanvasWorkspace")),
        KeyBinding::new("shift-1", ZoomFit, Some("CanvasWorkspace")),
    ]);
}

#[derive(Debug, Clone)]
pub struct LaunchConfig {
    pub server_url: String,
    pub embedded_server: bool,
    pub data_dir: Option<PathBuf>,
    pub prefs_path: Option<PathBuf>,
    pub initial_prefs: AppPrefs,
    pub initial_project: Option<String>,
    pub initial_surface: Option<Surface>,
    pub initial_theme_override: Option<ThemePreference>,
    pub bench_zoom_steps: Option<usize>,
    pub bench_out: Option<PathBuf>,
}

impl Default for LaunchConfig {
    fn default() -> Self {
        Self {
            server_url: "http://127.0.0.1:3847".to_owned(),
            embedded_server: false,
            data_dir: None,
            prefs_path: None,
            initial_prefs: AppPrefs::default(),
            initial_project: None,
            initial_surface: None,
            initial_theme_override: None,
            bench_zoom_steps: None,
            bench_out: None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ResizeSide {
    Left,
    Right,
}

#[derive(Clone, Copy)]
struct SidebarDrag {
    side: ResizeSide,
    start_x: f32,
    start_width: f32,
}

enum AppEvent {
    ProjectsLoaded(Result<Vec<ProjectEntry>, String>),
    SceneLoaded {
        gen: u64,
        project_id: String,
        requested_root: Option<String>,
        result: Result<SceneResponse, String>,
    },
    Ws(u64, WsEvent),
    HealthChecked(Result<bool, String>),
    SessionFetched(Result<SessionInfo, String>),
    ProjectRoleFetched {
        project_id: String,
        result: Result<Option<String>, String>,
    },
    WorkspaceFetched {
        project_id: String,
        result: Result<Option<String>, String>,
    },
    WorkspaceMutated {
        project_id: String,
        result: Result<Option<String>, String>,
    },
    ProjectCreated(Result<ProjectEntry, String>),
    ProjectRenamed {
        id: String,
        result: Result<String, String>,
    },
    ProjectArchived {
        id: String,
        archived: bool,
        result: Result<(), String>,
    },
    ProjectDeleted {
        id: String,
        result: Result<(), String>,
    },
    PageCreated {
        project_id: String,
        result: Result<Option<String>, String>,
    },
    PageMutated {
        project_id: String,
        next_page: Option<String>,
        result: Result<(), String>,
    },
}

pub struct CboardApp {
    focus_handle: FocusHandle,
    prefs: AppPrefs,
    prefs_path: Option<PathBuf>,
    theme_pref: ThemePreference,
    theme_mode: AppThemeMode,
    surface: Surface,
    server_url: String,
    embedded_server: bool,
    data_dir: Option<PathBuf>,
    api: Option<Arc<ApiClient>>,
    event_tx: mpsc::UnboundedSender<AppEvent>,

    projects: Vec<ProjectEntry>,
    projects_loading: bool,
    projects_error: Option<String>,
    project_scope: ProjectScope,
    search_input: Entity<InputState>,
    search_query: String,
    pending_restore_project: Option<String>,

    active_project_id: Option<String>,
    active_page_id: Option<String>,
    pages: Vec<DesignPage>,
    scene: Option<Arc<DesignScene>>,
    selected_layer: Option<String>,
    camera: Rc<Cell<Camera>>,
    left_rail: Entity<LeftRailView>,
    viewport: Entity<CanvasViewportView>,
    conn: ConnState,
    ws_generation: u64,
    scene_generation: u64,

    sidebar: SidebarState,
    sidebar_drag: Option<SidebarDrag>,

    palette_open: bool,
    palette_input: Entity<InputState>,
    palette_query: String,
    palette_index: usize,

    modal: Option<AppModal>,
    modal_input: Entity<InputState>,
    modal_busy: bool,
    modal_error: Option<String>,
    pending_modal_input_init: Option<String>,
    pending_root_focus: bool,

    settings_section: SettingsSection,
    server_healthy: Option<bool>,
    session_name: String,
    project_role: Option<String>,
    workspace_root: Option<Option<String>>,
    workspace_loading: bool,
    workspace_editing: bool,
    workspace_error: Option<String>,
    workspace_input: Entity<InputState>,
    mcp_copied: bool,
    status_notice: Option<String>,

    left_rail_renders: Rc<Cell<usize>>,

    _subscriptions: Vec<Subscription>,
}

impl Focusable for CboardApp {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl CboardApp {
    pub fn new(
        config: LaunchConfig,
        connect_live: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let prefs = config.initial_prefs.clone().sanitized();
        let theme_pref = config.initial_theme_override.unwrap_or(prefs.theme);
        let theme_mode = AppThemeMode::resolve(theme_pref, window.appearance());
        apply_theme(theme_mode, Some(window), cx);

        let search_input = new_search_input(window, cx);
        let palette_input = new_palette_input(window, cx);
        let modal_input = new_modal_input(window, cx);
        let workspace_input = new_workspace_input(window, cx);

        let sub_search = cx.subscribe(&search_input, |this, input, event: &InputEvent, cx| {
            if matches!(event, InputEvent::Change) {
                this.search_query = input.read(cx).value().to_string();
                cx.notify();
            }
        });
        let sub_palette =
            cx.subscribe(
                &palette_input,
                |this, input, event: &InputEvent, cx| match event {
                    InputEvent::Change => {
                        this.palette_query = input.read(cx).value().to_string();
                        this.palette_index = 0;
                        cx.notify();
                    }
                    InputEvent::PressEnter { .. } if this.palette_open => {
                        this.activate_selected_palette_command(cx);
                    }
                    _ => {}
                },
            );
        let sub_modal = cx.subscribe(
            &modal_input,
            |this, input, event: &InputEvent, cx| match event {
                InputEvent::Change => {
                    let _ = input;
                    this.modal_error = None;
                    cx.notify();
                }
                InputEvent::PressEnter { .. } if this.modal.is_some() => {
                    let typed = input.read(cx).value().to_string();
                    if let Some(m) = &this.modal {
                        if m.can_submit(&typed, this.modal_busy) {
                            this.submit_modal(None, cx);
                        }
                    }
                }
                _ => {}
            },
        );
        let sub_ws = cx.subscribe(&workspace_input, |this, _, event: &InputEvent, cx| {
            if matches!(event, InputEvent::PressEnter { .. }) && this.workspace_editing {
                this.submit_workspace_edit(None, cx);
            }
        });

        let sub_appearance = cx.observe_window_appearance(window, |this, window, cx| {
            if this.theme_pref == ThemePreference::System {
                this.apply_resolved_theme(Some(window), cx);
            }
        });

        let sub_bounds = cx.observe_window_bounds(window, |this, window, _cx| {
            let b = window.bounds();
            let w = f32::from(b.size.width);
            let h = f32::from(b.size.height);
            if w.is_finite() && h.is_finite() && w >= 640.0 && h >= 480.0 {
                let changed =
                    this.prefs.window_width != Some(w) || this.prefs.window_height != Some(h);
                if changed {
                    this.prefs.window_width = Some(w);
                    this.prefs.window_height = Some(h);
                    this.persist_prefs();
                }
            }
        });

        let (event_tx, mut event_rx) = mpsc::unbounded_channel();
        let api = if connect_live {
            ApiClient::new(config.server_url.clone()).ok().map(Arc::new)
        } else {
            None
        };

        cx.spawn(async move |this, cx| {
            while let Some(ev) = std::future::poll_fn(|waker_cx| event_rx.poll_recv(waker_cx)).await
            {
                let res = this.update(cx, |app, cx| {
                    app.handle_event(ev, cx);
                });
                if res.is_err() {
                    break;
                }
            }
        })
        .detach();

        let focus_handle = cx.focus_handle();
        focus_handle.focus(window, cx);
        let initial_project = config.initial_project.clone();
        let initial_surface = config
            .initial_surface
            .unwrap_or(if initial_project.is_some() {
                Surface::Canvas
            } else {
                Surface::Home
            });
        let pending_restore_project =
            if connect_live && initial_project.is_none() && config.initial_surface.is_none() {
                prefs.last_active_project.clone()
            } else {
                None
            };

        let camera = Rc::new(Cell::new(Camera::default()));
        let left_rail_renders = Rc::new(Cell::new(0usize));
        let bench = config
            .bench_zoom_steps
            .map(|n| Rc::new(RefCell::new(ZoomBenchState::new(n, config.bench_out))));
        let rail_renders = Rc::clone(&left_rail_renders);
        let app_weak_for_rail = cx.entity().downgrade();
        let left_rail =
            cx.new(move |_| LeftRailView::new(app_weak_for_rail, theme_mode, rail_renders));
        let vp_focus = focus_handle.clone();
        let vp_cam = Rc::clone(&camera);
        let vp_bench = bench.clone();
        let vp_renders = Rc::clone(&left_rail_renders);
        let app_weak_for_vp = cx.entity().downgrade();
        let viewport = cx.new(move |_| {
            CanvasViewportView::new(
                app_weak_for_vp,
                vp_focus,
                theme_mode,
                vp_cam,
                vp_bench,
                vp_renders,
            )
        });
        let sub_viewport = cx.subscribe(
            &viewport,
            |this, _, ev: &CanvasViewportEvent, cx| match ev {
                CanvasViewportEvent::Selected(id) => {
                    this.selected_layer = id.clone();
                    let sel = id.clone();
                    this.left_rail
                        .update(cx, |rail, cx| rail.set_selected_layer(sel, true, cx));
                    cx.notify();
                }
            },
        );

        let sidebar = prefs.sidebar_state();

        let mut app = Self {
            focus_handle,
            prefs,
            prefs_path: config.prefs_path,
            theme_pref,
            theme_mode,
            surface: initial_surface,
            server_url: config.server_url,
            embedded_server: config.embedded_server,
            data_dir: config.data_dir,
            api,
            event_tx,
            projects: Vec::new(),
            projects_loading: false,
            projects_error: None,
            project_scope: ProjectScope::All,
            search_input,
            search_query: String::new(),
            pending_restore_project,
            active_project_id: initial_project.clone(),
            active_page_id: None,
            pages: Vec::new(),
            scene: None,
            selected_layer: None,
            camera,
            left_rail,
            viewport,
            conn: if connect_live {
                ConnState::Connecting
            } else {
                ConnState::Offline
            },
            ws_generation: 0,
            scene_generation: 0,
            sidebar,
            sidebar_drag: None,
            palette_open: false,
            palette_input,
            palette_query: String::new(),
            palette_index: 0,
            modal: None,
            modal_input,
            modal_busy: false,
            modal_error: None,
            pending_modal_input_init: None,
            pending_root_focus: false,
            settings_section: SettingsSection::General,
            server_healthy: None,
            session_name: "You".to_owned(),
            project_role: None,
            workspace_root: None,
            workspace_loading: false,
            workspace_editing: false,
            workspace_error: None,
            workspace_input,
            mcp_copied: false,
            status_notice: None,
            left_rail_renders,
            _subscriptions: vec![
                sub_search,
                sub_palette,
                sub_modal,
                sub_ws,
                sub_appearance,
                sub_bounds,
                sub_viewport,
            ],
        };

        if connect_live {
            if app.api.is_none() {
                app.projects_error = Some("Invalid server URL".to_owned());
                app.conn = ConnState::Offline;
            } else {
                app.refresh_projects(cx);
                app.refresh_session_and_health(cx);
                if let Some(pid) = initial_project {
                    let target_surface = initial_surface;
                    app.open_project(pid, Some(window), cx);
                    app.surface = target_surface;
                }
            }
        }
        app
    }

    /// Seed projects and an optional design scene directly (used by headless GPUI smoke tests).
    pub fn seed_for_test(
        &mut self,
        projects: Vec<ProjectEntry>,
        active_project_id: Option<String>,
        scene_response: Option<SceneResponse>,
        cx: &mut Context<Self>,
    ) {
        self.projects = projects;
        self.projects_loading = false;
        self.projects_error = None;
        self.active_project_id = active_project_id.clone();
        if let (Some(pid), Some(resp)) = (active_project_id, scene_response) {
            self.conn = ConnState::Live;
            self.surface = Surface::Canvas;
            self.apply_scene_response(&pid, None, resp, true, cx);
        }
        cx.notify();
    }

    pub fn camera(&self) -> Camera {
        self.camera.get()
    }

    pub fn viewport(&self) -> &Entity<CanvasViewportView> {
        &self.viewport
    }

    pub fn left_rail_render_count(&self) -> usize {
        self.left_rail_renders.get()
    }

    pub fn theme_mode(&self) -> AppThemeMode {
        self.theme_mode
    }

    pub fn theme_preference(&self) -> ThemePreference {
        self.theme_pref
    }

    pub fn current_surface(&self) -> Surface {
        self.surface
    }

    pub fn sidebar_state(&self) -> SidebarState {
        self.sidebar
    }

    pub fn is_palette_open(&self) -> bool {
        self.palette_open
    }

    pub fn active_modal(&self) -> Option<&AppModal> {
        self.modal.as_ref()
    }

    pub fn selected_layer_id(&self) -> Option<&str> {
        self.selected_layer.as_deref()
    }

    pub fn projects(&self) -> &[ProjectEntry] {
        &self.projects
    }

    pub fn pages(&self) -> &[DesignPage] {
        &self.pages
    }

    pub fn active_page_id(&self) -> Option<&str> {
        self.active_page_id.as_deref()
    }

    pub fn active_project_id(&self) -> Option<&str> {
        self.active_project_id.as_deref()
    }

    pub fn prefs(&self) -> &AppPrefs {
        &self.prefs
    }

    pub fn workspace_editing(&self) -> bool {
        self.workspace_editing
    }

    fn persist_prefs(&self) {
        let Some(path) = &self.prefs_path else {
            return;
        };
        if let Err(e) = save_prefs(path, &self.prefs) {
            eprintln!("cboard-desktop-gpui: failed to save prefs: {e}");
        }
    }

    fn apply_resolved_theme(&mut self, window: Option<&mut Window>, cx: &mut Context<Self>) {
        let appearance = window.as_ref().map(|w| w.appearance()).unwrap_or_default();
        self.theme_mode = AppThemeMode::resolve(self.theme_pref, appearance);
        apply_theme(self.theme_mode, window, cx);
        let mode = self.theme_mode;
        self.left_rail
            .update(cx, |rail, cx| rail.set_theme_mode(mode, cx));
        self.viewport
            .update(cx, |vp, cx| vp.set_theme_mode(mode, cx));
        cx.notify();
    }

    pub fn set_theme_preference(
        &mut self,
        pref: ThemePreference,
        window: Option<&mut Window>,
        cx: &mut Context<Self>,
    ) {
        self.theme_pref = pref;
        self.prefs.theme = pref;
        self.persist_prefs();
        self.apply_resolved_theme(window, cx);
    }

    pub fn toggle_theme(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let next = match self.theme_mode {
            AppThemeMode::AshDark => ThemePreference::Light,
            AppThemeMode::Light => ThemePreference::Dark,
        };
        self.set_theme_preference(next, Some(window), cx);
    }

    pub fn set_settings_section(&mut self, section: SettingsSection, cx: &mut Context<Self>) {
        self.settings_section = section;
        cx.notify();
    }

    pub fn mark_mcp_copied(&mut self, cx: &mut Context<Self>) {
        self.mcp_copied = true;
        cx.notify();
    }

    fn handle_event(&mut self, ev: AppEvent, cx: &mut Context<Self>) {
        match ev {
            AppEvent::ProjectsLoaded(Ok(list)) => {
                self.projects = list;
                self.projects_loading = false;
                self.projects_error = None;
                if self.active_project_id.is_none() {
                    self.conn = ConnState::Live;
                }
                if let Some(restore_id) = self.pending_restore_project.take() {
                    if self
                        .projects
                        .iter()
                        .any(|p| p.id == restore_id && !p.archived)
                    {
                        self.open_project(restore_id, None, cx);
                    } else {
                        self.prefs.last_active_project = None;
                        self.persist_prefs();
                    }
                }
            }
            AppEvent::ProjectsLoaded(Err(err)) => {
                self.projects_loading = false;
                self.projects_error = Some(err);
                if self.active_project_id.is_none() {
                    self.conn = ConnState::Offline;
                }
            }
            AppEvent::SceneLoaded {
                gen,
                project_id,
                requested_root,
                result,
            } => {
                if gen != self.scene_generation
                    || self.active_project_id.as_deref() != Some(project_id.as_str())
                {
                    return;
                }
                let had_scene = self.scene.is_some();
                match result {
                    Ok(resp) => {
                        self.apply_scene_response(
                            &project_id,
                            requested_root.as_deref(),
                            resp,
                            !had_scene,
                            cx,
                        );
                    }
                    Err(err) => {
                        self.viewport.update(cx, |vp, cx| {
                            vp.set_loading(false, cx);
                            vp.set_error(Some(err), cx);
                        });
                    }
                }
            }
            AppEvent::Ws(gen, ws_ev) => {
                if gen != self.ws_generation {
                    return;
                }
                match ws_ev {
                    WsEvent::Conn(state) => {
                        self.conn = state;
                        let editable = !matches!(state, ConnState::ReadOnly | ConnState::Offline);
                        self.left_rail
                            .update(cx, |rail, cx| rail.set_editable(editable, cx));
                    }
                    WsEvent::SceneChanged => {
                        if let Some(pid) = self.active_project_id.clone() {
                            let root = self.active_page_id.clone();
                            self.fetch_scene_for(&pid, root, false, cx);
                        }
                    }
                }
            }
            AppEvent::HealthChecked(res) => {
                self.server_healthy = Some(res.unwrap_or(false));
            }
            AppEvent::SessionFetched(Ok(info)) => {
                if !info.display_name.trim().is_empty() {
                    self.session_name = info.display_name;
                }
            }
            AppEvent::SessionFetched(Err(_)) => {}
            AppEvent::ProjectRoleFetched { project_id, result } => {
                if self.active_project_id.as_deref() == Some(project_id.as_str()) {
                    self.project_role = result.ok().flatten();
                }
            }
            AppEvent::WorkspaceFetched { project_id, result } => {
                if self.active_project_id.as_deref() == Some(project_id.as_str()) {
                    self.workspace_loading = false;
                    match result {
                        Ok(root) => {
                            self.workspace_root = Some(root);
                            self.workspace_error = None;
                        }
                        Err(e) => {
                            self.workspace_root = None;
                            self.workspace_error = Some(e);
                        }
                    }
                }
            }
            AppEvent::WorkspaceMutated { project_id, result } => {
                if self.active_project_id.as_deref() == Some(project_id.as_str()) {
                    self.workspace_loading = false;
                    match result {
                        Ok(root) => {
                            let was_editing = self.workspace_editing;
                            self.workspace_root = Some(root);
                            self.workspace_editing = false;
                            self.workspace_error = None;
                            if was_editing && self.modal.is_none() && !self.palette_open {
                                self.pending_root_focus = true;
                            }
                        }
                        Err(e) => {
                            self.workspace_error = Some(e);
                        }
                    }
                }
            }
            AppEvent::ProjectCreated(res) => {
                self.modal_busy = false;
                match res {
                    Ok(created) => {
                        let new_id = created.id.clone();
                        self.modal = None;
                        self.modal_error = None;
                        self.pending_root_focus = true;
                        self.projects.insert(0, created);
                        self.refresh_projects(cx);
                        self.open_project(new_id, None, cx);
                    }
                    Err(e) => {
                        self.modal_error = Some(e);
                    }
                }
            }
            AppEvent::ProjectRenamed { id, result } => {
                self.modal_busy = false;
                match result {
                    Ok(title) => {
                        if let Some(p) = self.projects.iter_mut().find(|p| p.id == id) {
                            p.title = title;
                        }
                        self.modal = None;
                        self.modal_error = None;
                        self.pending_root_focus = true;
                        self.status_notice = Some("Project renamed".to_owned());
                        self.refresh_projects(cx);
                    }
                    Err(e) => {
                        self.modal_error = Some(e);
                    }
                }
            }
            AppEvent::ProjectArchived {
                id,
                archived,
                result,
            } => {
                if archived {
                    self.modal_busy = false;
                }
                match result {
                    Ok(()) => {
                        if let Some(p) = self.projects.iter_mut().find(|p| p.id == id) {
                            p.archived = archived;
                        }
                        if archived {
                            self.modal = None;
                            self.modal_error = None;
                            self.pending_root_focus = true;
                        }
                        if archived && self.active_project_id.as_deref() == Some(id.as_str()) {
                            self.clear_active_project_state(cx);
                        }
                        self.status_notice = Some(if archived {
                            "Project archived".to_owned()
                        } else {
                            "Project restored".to_owned()
                        });
                        self.refresh_projects(cx);
                    }
                    Err(e) => {
                        if archived && self.modal.is_some() {
                            self.modal_error = Some(e);
                        } else {
                            let verb = if archived { "archive" } else { "restore" };
                            self.status_notice = Some(format!("Project {verb} failed: {e}"));
                        }
                    }
                }
            }
            AppEvent::ProjectDeleted { id, result } => {
                self.modal_busy = false;
                match result {
                    Ok(()) => {
                        self.projects.retain(|p| p.id != id);
                        self.modal = None;
                        self.modal_error = None;
                        self.pending_root_focus = true;
                        if self.active_project_id.as_deref() == Some(id.as_str()) {
                            self.clear_active_project_state(cx);
                        }
                        self.status_notice = Some("Project deleted".to_owned());
                        self.refresh_projects(cx);
                    }
                    Err(e) => {
                        self.modal_error = Some(e);
                    }
                }
            }
            AppEvent::PageCreated { project_id, result } => {
                if self.active_project_id.as_deref() != Some(project_id.as_str()) {
                    return;
                }
                match result {
                    Ok(new_page_id) => {
                        if let Some(id) = new_page_id {
                            self.active_page_id = Some(id.clone());
                            self.selected_layer = None;
                            self.fetch_scene_for(&project_id, Some(id), true, cx);
                        } else {
                            self.fetch_scene_for(
                                &project_id,
                                self.active_page_id.clone(),
                                true,
                                cx,
                            );
                        }
                    }
                    Err(e) => {
                        self.status_notice = Some(format!("Page create failed: {e}"));
                    }
                }
            }
            AppEvent::PageMutated {
                project_id,
                next_page,
                result,
            } => {
                self.modal_busy = false;
                if self.active_project_id.as_deref() != Some(project_id.as_str()) {
                    self.modal = None;
                    self.modal_error = None;
                    self.pending_root_focus = true;
                } else {
                    match result {
                        Ok(()) => {
                            self.modal = None;
                            self.modal_error = None;
                            self.pending_root_focus = true;
                            if let Some(target) = next_page {
                                self.active_page_id = Some(target.clone());
                                self.selected_layer = None;
                                self.fetch_scene_for(&project_id, Some(target), true, cx);
                            } else {
                                self.active_page_id = None;
                                self.selected_layer = None;
                                self.fetch_scene_for(&project_id, None, true, cx);
                            }
                        }
                        Err(e) => {
                            self.modal_error = Some(e);
                        }
                    }
                }
            }
        }
        cx.notify();
    }

    fn clear_active_project_state(&mut self, cx: &mut Context<Self>) {
        if let Some(api) = &self.api {
            api.stop_scene_ws();
            let api_call = Arc::clone(api);
            api.spawn_future(async move {
                let _ = api_call.set_active_project(None).await;
            });
        }
        self.ws_generation = self.ws_generation.wrapping_add(1);
        self.scene_generation = self.scene_generation.wrapping_add(1);
        self.active_project_id = None;
        self.active_page_id = None;
        self.pages.clear();
        self.scene = None;
        self.selected_layer = None;
        self.project_role = None;
        self.workspace_root = None;
        self.workspace_error = None;
        self.workspace_editing = false;
        self.prefs.last_active_project = None;
        self.persist_prefs();
        self.left_rail
            .update(cx, |rail, cx| rail.set_pages_and_clear(cx));
        self.viewport
            .update(cx, |vp, cx| vp.clear_scene(false, false, cx));
        if self.surface != Surface::Settings {
            self.surface = Surface::Home;
        }
    }

    fn apply_scene_response(
        &mut self,
        project_id: &str,
        requested_root: Option<&str>,
        resp: SceneResponse,
        pending_fit: bool,
        cx: &mut Context<Self>,
    ) {
        let root = requested_root
            .filter(|id| {
                resp.designs.iter().any(|d| d == *id) || resp.canvases.iter().any(|c| c == *id)
            })
            .map(str::to_owned)
            .or_else(|| {
                self.active_page_id
                    .clone()
                    .filter(|id| resp.designs.contains(id))
            })
            .or_else(|| resp.designs.first().cloned())
            .or_else(|| resp.canvases.first().cloned());

        self.pages = resp.design_pages.clone();
        self.active_page_id = root.clone();
        if let Some(fallback_id) = root.as_ref() {
            // Re-fetch scoped to the resolved page when the response was for another root, or
            // was a truncated whole-project read that may have cut this page's deeper nodes.
            let mismatched = requested_root.is_some_and(|req| req != fallback_id.as_str());
            let truncated_unscoped = requested_root.is_none() && resp.truncated;
            if (mismatched || truncated_unscoped) && self.api.is_some() {
                let active_page = self.active_page_id.clone();
                self.selected_layer = None;
                self.left_rail.update(cx, |rail, cx| {
                    rail.set_pages(resp.design_pages, active_page, cx);
                });
                self.fetch_scene_for(project_id, Some(fallback_id.clone()), true, cx);
                return;
            }
        }
        let active_page = self.active_page_id.clone();
        if let Some(root_id) = root {
            let built = DesignScene::new(&resp, &root_id);
            self.selected_layer = built.keep(self.selected_layer.take());
            let scene_arc = Arc::new(built);
            self.scene = Some(Arc::clone(&scene_arc));
            self.left_rail.update(cx, |rail, cx| {
                rail.set_pages(resp.design_pages, active_page, cx);
                rail.set_scene(Some(Arc::clone(&scene_arc)), cx);
            });
            self.viewport.update(cx, |vp, cx| {
                vp.set_scene(Some(scene_arc), pending_fit, cx);
            });
        } else {
            self.scene = None;
            self.selected_layer = None;
            self.left_rail.update(cx, |rail, cx| {
                rail.set_pages(resp.design_pages, active_page, cx);
                rail.set_scene(None, cx);
            });
            self.viewport.update(cx, |vp, cx| {
                vp.clear_scene(false, false, cx);
            });
        }
    }

    pub fn refresh_projects(&mut self, cx: &mut Context<Self>) {
        let Some(api) = self.api.clone() else {
            return;
        };
        self.projects_loading = true;
        self.projects_error = None;
        let tx = self.event_tx.clone();
        let api_call = Arc::clone(&api);
        api.spawn_future(async move {
            let res = api_call.fetch_projects().await;
            let _ = tx.send(AppEvent::ProjectsLoaded(res));
        });
        cx.notify();
    }

    pub fn refresh_session_and_health(&mut self, cx: &mut Context<Self>) {
        let Some(api) = self.api.clone() else {
            return;
        };
        let tx = self.event_tx.clone();
        let api_call = Arc::clone(&api);
        api.spawn_future(async move {
            let h = api_call.fetch_health().await;
            let _ = tx.send(AppEvent::HealthChecked(h));
            let s = api_call.fetch_session().await;
            let _ = tx.send(AppEvent::SessionFetched(s));
        });
        if let Some(pid) = self.active_project_id.clone() {
            self.refresh_workspace_and_role(&pid, cx);
        }
    }

    fn refresh_workspace_and_role(&mut self, project_id: &str, cx: &mut Context<Self>) {
        let Some(api) = self.api.clone() else {
            return;
        };
        self.workspace_loading = true;
        self.workspace_error = None;
        let tx = self.event_tx.clone();
        let pid = project_id.to_owned();
        let api_call = Arc::clone(&api);
        api.spawn_future(async move {
            let role = api_call.fetch_project_role(&pid).await;
            let _ = tx.send(AppEvent::ProjectRoleFetched {
                project_id: pid.clone(),
                result: role,
            });
            let ws = api_call.fetch_workspace_root(&pid).await;
            let _ = tx.send(AppEvent::WorkspaceFetched {
                project_id: pid,
                result: ws,
            });
        });
        cx.notify();
    }

    pub fn open_project(
        &mut self,
        project_id: String,
        window: Option<&mut Window>,
        cx: &mut Context<Self>,
    ) {
        if let Some(w) = window {
            self.focus_handle.focus(w, cx);
        } else if self.modal.is_none() && !self.palette_open {
            self.pending_root_focus = true;
        }
        self.pending_restore_project = None;
        self.active_project_id = Some(project_id.clone());
        self.prefs.last_active_project = Some(project_id.clone());
        self.persist_prefs();
        self.surface = Surface::Canvas;
        self.active_page_id = None;
        self.pages.clear();
        self.scene = None;
        self.selected_layer = None;
        self.project_role = None;
        self.workspace_root = None;
        self.workspace_error = None;
        self.workspace_editing = false;
        self.left_rail.update(cx, |rail, cx| {
            rail.set_pages_and_clear(cx);
        });
        self.viewport.update(cx, |vp, cx| {
            vp.clear_scene(true, false, cx);
        });
        self.conn = ConnState::Connecting;

        if let Some(api) = self.api.clone() {
            let pid_sync = project_id.clone();
            let api_sync = Arc::clone(&api);
            api.spawn_future(async move {
                let _ = api_sync.set_active_project(Some(&pid_sync)).await;
            });

            self.ws_generation = self.ws_generation.wrapping_add(1);
            let gen = self.ws_generation;
            let mut ws_rx = api.subscribe_scene_ws(&project_id);
            let tx_ws = self.event_tx.clone();
            api.spawn_future(async move {
                while let Some(ev) = ws_rx.recv().await {
                    if tx_ws.send(AppEvent::Ws(gen, ev)).is_err() {
                        break;
                    }
                }
            });
            self.fetch_scene_for(&project_id, None, true, cx);
            self.refresh_workspace_and_role(&project_id, cx);
        }
        cx.notify();
    }

    fn fetch_scene_for(
        &mut self,
        project_id: &str,
        root: Option<String>,
        show_loading: bool,
        cx: &mut Context<Self>,
    ) {
        let Some(api) = self.api.clone() else {
            return;
        };
        if show_loading {
            self.viewport.update(cx, |vp, cx| vp.set_loading(true, cx));
        }
        self.scene_generation = self.scene_generation.wrapping_add(1);
        let gen = self.scene_generation;
        let pid = project_id.to_owned();
        let req_root = root.clone();
        let tx = self.event_tx.clone();
        let api_call = Arc::clone(&api);
        api.spawn_future(async move {
            let res = api_call.fetch_scene(&pid, req_root.as_deref()).await;
            let _ = tx.send(AppEvent::SceneLoaded {
                gen,
                project_id: pid,
                requested_root: req_root,
                result: res,
            });
        });
    }

    pub fn switch_page_from_rail(&mut self, page_id: String, cx: &mut Context<Self>) {
        if self.active_page_id.as_deref() == Some(page_id.as_str()) {
            return;
        }
        self.active_page_id = Some(page_id.clone());
        self.selected_layer = None;
        let next_active = Some(page_id.clone());
        self.left_rail
            .update(cx, |rail, cx| rail.set_active_page(next_active, cx));
        self.viewport.update(cx, |vp, cx| {
            vp.set_selected_layer(None, cx);
        });
        if let Some(pid) = self.active_project_id.clone() {
            self.fetch_scene_for(&pid, Some(page_id), true, cx);
        }
        cx.notify();
    }

    pub fn switch_surface(
        &mut self,
        surface: Surface,
        window: Option<&mut Window>,
        cx: &mut Context<Self>,
    ) {
        if !matches!(surface, Surface::Home | Surface::Settings) && self.active_project_id.is_none()
        {
            if let Some(first) = self.projects.iter().find(|p| !p.archived) {
                let id = first.id.clone();
                self.open_project(id, window, cx);
                self.surface = surface;
                cx.notify();
                return;
            }
        }
        if let Some(w) = window {
            self.focus_handle.focus(w, cx);
        }
        self.surface = surface;
        if surface == Surface::Settings {
            self.mcp_copied = false;
            self.refresh_session_and_health(cx);
        } else {
            self.workspace_editing = false;
            self.workspace_error = None;
        }
        cx.notify();
    }

    pub fn set_project_scope(&mut self, scope: ProjectScope, cx: &mut Context<Self>) {
        self.project_scope = scope;
        cx.notify();
    }

    pub fn toggle_sidebars(&mut self, cx: &mut Context<Self>) {
        self.sidebar.toggle_both();
        self.prefs.apply_sidebar(self.sidebar);
        self.persist_prefs();
        cx.notify();
    }

    pub fn select_layer(&mut self, id: Option<String>, cx: &mut Context<Self>) {
        self.left_rail.update(cx, |rail, cx| {
            rail.set_selected_layer(id.clone(), false, cx);
        });
        self.select_layer_from_rail(id, cx);
    }

    pub fn select_layer_from_rail(&mut self, id: Option<String>, cx: &mut Context<Self>) {
        self.selected_layer = id.clone();
        self.viewport.update(cx, |vp, cx| {
            vp.set_selected_layer(id, cx);
        });
        cx.notify();
    }

    // ---- Settings Workspace Actions ------------------------------------------------------------

    pub fn browse_workspace_folder(&mut self, _window: &mut Window, cx: &mut Context<Self>) {
        let Some(pid) = self.active_project_id.clone() else {
            return;
        };
        let rx = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some("Select Workspace Git Repository".into()),
        });
        cx.spawn(async move |this, cx| match rx.await {
            Ok(Ok(Some(paths))) => {
                if let Some(path) = paths.into_iter().next() {
                    let raw = path.to_string_lossy().into_owned();
                    let _ = this.update(cx, |app, cx| {
                        if app.active_project_id.as_deref() == Some(pid.as_str()) {
                            app.bind_workspace_root(pid, raw, cx);
                        }
                    });
                }
            }
            Ok(Ok(None)) => {}
            Ok(Err(err)) => {
                let _ = this.update(cx, |app, cx| {
                    if app.active_project_id.as_deref() == Some(pid.as_str()) {
                        app.workspace_error = Some(format!("Folder picker unavailable: {err}"));
                        app.workspace_editing = true;
                        cx.notify();
                    }
                });
            }
            Err(_) => {}
        })
        .detach();
    }

    pub fn begin_workspace_edit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.workspace_editing = true;
        self.workspace_error = None;
        let current = self
            .workspace_root
            .as_ref()
            .and_then(|opt| opt.as_deref())
            .unwrap_or("")
            .to_owned();
        self.workspace_input.update(cx, |input, cx| {
            input.set_value(current, window, cx);
            input.focus(window, cx);
        });
        cx.notify();
    }

    pub fn cancel_workspace_edit(&mut self, window: Option<&mut Window>, cx: &mut Context<Self>) {
        self.workspace_editing = false;
        self.workspace_error = None;
        if let Some(w) = window {
            self.focus_handle.focus(w, cx);
        } else {
            self.pending_root_focus = true;
        }
        cx.notify();
    }

    pub fn submit_workspace_edit(&mut self, window: Option<&mut Window>, cx: &mut Context<Self>) {
        let Some(pid) = self.active_project_id.clone() else {
            return;
        };
        let raw = self.workspace_input.read(cx).value().trim().to_owned();
        if raw.is_empty() {
            self.workspace_error = Some("Enter an absolute path to a git checkout.".to_owned());
            cx.notify();
            return;
        }
        if let Some(w) = window {
            self.focus_handle.focus(w, cx);
        }
        self.bind_workspace_root(pid, raw, cx);
    }

    pub fn bind_workspace_root(
        &mut self,
        project_id: String,
        root: String,
        cx: &mut Context<Self>,
    ) {
        self.workspace_error = None;
        if let Some(api) = self.api.clone() {
            self.workspace_loading = true;
            let tx = self.event_tx.clone();
            let api_call = Arc::clone(&api);
            api.spawn_future(async move {
                let res = api_call
                    .set_workspace_root(&project_id, &root)
                    .await
                    .map(Some);
                let _ = tx.send(AppEvent::WorkspaceMutated {
                    project_id,
                    result: res,
                });
            });
        } else {
            let was_editing = self.workspace_editing;
            self.workspace_root = Some(Some(root));
            self.workspace_editing = false;
            if was_editing && self.modal.is_none() && !self.palette_open {
                self.pending_root_focus = true;
            }
        }
        cx.notify();
    }

    pub fn unbind_workspace_root(&mut self, cx: &mut Context<Self>) {
        let Some(pid) = self.active_project_id.clone() else {
            return;
        };
        self.workspace_error = None;
        if let Some(api) = self.api.clone() {
            self.workspace_loading = true;
            let tx = self.event_tx.clone();
            let project_id = pid;
            let api_call = Arc::clone(&api);
            api.spawn_future(async move {
                let res = api_call
                    .clear_workspace_root(&project_id)
                    .await
                    .map(|()| None);
                let _ = tx.send(AppEvent::WorkspaceMutated {
                    project_id,
                    result: res,
                });
            });
        } else {
            self.workspace_root = Some(None);
            self.workspace_editing = false;
        }
        cx.notify();
    }

    // ---- Modal Lifecycle (Project + Canvas Page) -----------------------------------------------

    fn open_modal_with_value(
        &mut self,
        modal: AppModal,
        initial_value: String,
        window: Option<&mut Window>,
        cx: &mut Context<Self>,
    ) {
        self.palette_open = false;
        self.modal_busy = false;
        self.modal_error = None;
        self.pending_root_focus = false;
        let has_input = modal.has_input();
        self.modal = Some(modal);
        if let Some(w) = window {
            self.pending_modal_input_init = None;
            if has_input {
                self.modal_input.update(cx, |input, cx| {
                    input.set_value(initial_value, w, cx);
                    input.focus(w, cx);
                });
            } else {
                self.focus_handle.focus(w, cx);
            }
        } else if has_input {
            self.pending_modal_input_init = Some(initial_value);
        } else {
            self.pending_modal_input_init = None;
            self.pending_root_focus = true;
        }
        cx.notify();
    }

    pub fn close_modal(&mut self, window: Option<&mut Window>, cx: &mut Context<Self>) {
        if self.modal.is_some() && !self.modal_busy {
            self.modal = None;
            self.modal_error = None;
            self.pending_modal_input_init = None;
            if let Some(w) = window {
                self.focus_handle.focus(w, cx);
            } else {
                self.pending_root_focus = true;
            }
            cx.notify();
        }
    }

    pub fn open_new_project_modal(&mut self, window: Option<&mut Window>, cx: &mut Context<Self>) {
        self.open_modal_with_value(
            AppModal::NewProject { public: false },
            String::new(),
            window,
            cx,
        );
    }

    pub fn toggle_new_project_visibility(&mut self, cx: &mut Context<Self>) {
        if let Some(AppModal::NewProject { public }) = &mut self.modal {
            *public = !*public;
            cx.notify();
        }
    }

    pub fn open_rename_project_modal(
        &mut self,
        id: String,
        current_title: String,
        window: Option<&mut Window>,
        cx: &mut Context<Self>,
    ) {
        self.open_modal_with_value(
            AppModal::RenameProject {
                id,
                current_title: current_title.clone(),
            },
            current_title,
            window,
            cx,
        );
    }

    pub fn open_archive_project_modal(
        &mut self,
        id: String,
        title: String,
        window: Option<&mut Window>,
        cx: &mut Context<Self>,
    ) {
        self.open_modal_with_value(
            AppModal::ArchiveProjectConfirm { id, title },
            String::new(),
            window,
            cx,
        );
    }

    pub fn open_delete_project_modal(
        &mut self,
        id: String,
        title: String,
        window: Option<&mut Window>,
        cx: &mut Context<Self>,
    ) {
        self.open_modal_with_value(
            AppModal::DeleteProjectConfirm { id, title },
            String::new(),
            window,
            cx,
        );
    }

    pub fn restore_project(&mut self, id: String, cx: &mut Context<Self>) {
        if let Some(api) = self.api.clone() {
            let tx = self.event_tx.clone();
            let api_call = Arc::clone(&api);
            api.spawn_future(async move {
                let res = api_call.restore_project(&id).await;
                let _ = tx.send(AppEvent::ProjectArchived {
                    id,
                    archived: false,
                    result: res,
                });
            });
        } else if let Some(p) = self.projects.iter_mut().find(|p| p.id == id) {
            p.archived = false;
        }
        cx.notify();
    }

    pub fn create_canvas_page(&mut self, cx: &mut Context<Self>) {
        let Some(pid) = self.active_project_id.clone() else {
            return;
        };
        let title = next_page_title(&self.pages);
        if let Some(api) = self.api.clone() {
            let ops = create_page_ops(&title);
            let tx = self.event_tx.clone();
            let api_call = Arc::clone(&api);
            api.spawn_future(async move {
                let res = api_call
                    .write_scene_ops(&pid, ops)
                    .await
                    .map(|reply| created_page_id(&reply));
                let _ = tx.send(AppEvent::PageCreated {
                    project_id: pid,
                    result: res,
                });
            });
        } else {
            let id = format!("page-local-{}", self.pages.len() + 1);
            let page = DesignPage {
                id: id.clone(),
                title,
            };
            self.pages.push(page);
            let pages = self.pages.clone();
            let resp = SceneResponse {
                nodes: Vec::new(),
                truncated: false,
                canvases: pages.iter().map(|p| p.id.clone()).collect(),
                designs: pages.iter().map(|p| p.id.clone()).collect(),
                design_pages: pages,
            };
            self.apply_scene_response(&pid, Some(&id), resp, false, cx);
        }
        cx.notify();
    }

    pub fn open_rename_page_modal(
        &mut self,
        page: DesignPage,
        window: Option<&mut Window>,
        cx: &mut Context<Self>,
    ) {
        let current = page.display_title().to_owned();
        let page_id = page.id;
        self.open_modal_with_value(
            AppModal::RenamePage {
                id: page_id,
                current_title: current.clone(),
            },
            current,
            window,
            cx,
        );
    }

    pub fn open_delete_page_modal(
        &mut self,
        page: DesignPage,
        window: Option<&mut Window>,
        cx: &mut Context<Self>,
    ) {
        let is_last_page = self.pages.len() <= 1;
        let title = page.display_title().to_owned();
        let page_id = page.id;
        self.open_modal_with_value(
            AppModal::DeletePageConfirm {
                id: page_id,
                title,
                is_last_page,
            },
            String::new(),
            window,
            cx,
        );
    }

    pub fn submit_modal(&mut self, window: Option<&mut Window>, cx: &mut Context<Self>) {
        let Some(modal) = self.modal.clone() else {
            return;
        };
        let typed = self.modal_input.read(cx).value().to_string();
        if !modal.can_submit(&typed, self.modal_busy) {
            return;
        }
        match modal {
            AppModal::NewProject { public } => {
                let title = typed.trim().to_owned();
                let vis = if public { "public" } else { "private" };
                if let Some(api) = self.api.clone() {
                    self.modal_busy = true;
                    let tx = self.event_tx.clone();
                    let api_call = Arc::clone(&api);
                    api.spawn_future(async move {
                        let res = api_call.create_project(&title, vis).await;
                        let _ = tx.send(AppEvent::ProjectCreated(res));
                    });
                } else {
                    let id = format!("019a4000-0000-7000-8000-{:012}", self.projects.len() + 1);
                    let entry = ProjectEntry {
                        id: id.clone(),
                        title,
                        visibility: vis.to_owned(),
                        owner_id: "u-local".to_owned(),
                        archived: false,
                    };
                    self.projects.insert(0, entry);
                    self.modal = None;
                    self.open_project(id, window, cx);
                    return;
                }
            }
            AppModal::RenameProject { id, .. } => {
                let title = typed.trim().to_owned();
                if let Some(api) = self.api.clone() {
                    self.modal_busy = true;
                    let tx = self.event_tx.clone();
                    let api_call = Arc::clone(&api);
                    api.spawn_future(async move {
                        let res = api_call.rename_project(&id, &title).await;
                        let _ = tx.send(AppEvent::ProjectRenamed { id, result: res });
                    });
                } else {
                    if let Some(p) = self.projects.iter_mut().find(|p| p.id == id) {
                        p.title = title;
                    }
                    self.modal = None;
                }
            }
            AppModal::ArchiveProjectConfirm { id, .. } => {
                if let Some(api) = self.api.clone() {
                    self.modal_busy = true;
                    let tx = self.event_tx.clone();
                    let api_call = Arc::clone(&api);
                    api.spawn_future(async move {
                        let res = api_call.archive_project(&id).await;
                        let _ = tx.send(AppEvent::ProjectArchived {
                            id,
                            archived: true,
                            result: res,
                        });
                    });
                } else {
                    if let Some(p) = self.projects.iter_mut().find(|p| p.id == id) {
                        p.archived = true;
                    }
                    self.modal = None;
                    if self.active_project_id.as_deref() == Some(id.as_str()) {
                        self.clear_active_project_state(cx);
                    }
                }
            }
            AppModal::DeleteProjectConfirm { id, .. } => {
                if let Some(api) = self.api.clone() {
                    self.modal_busy = true;
                    let tx = self.event_tx.clone();
                    let api_call = Arc::clone(&api);
                    api.spawn_future(async move {
                        let res = api_call.delete_project(&id, &typed).await;
                        let _ = tx.send(AppEvent::ProjectDeleted { id, result: res });
                    });
                } else {
                    self.projects.retain(|p| p.id != id);
                    self.modal = None;
                    if self.active_project_id.as_deref() == Some(id.as_str()) {
                        self.clear_active_project_state(cx);
                    }
                }
            }
            AppModal::RenamePage { id, .. } => {
                let Some(pid) = self.active_project_id.clone() else {
                    return;
                };
                let page = self
                    .pages
                    .iter()
                    .find(|p| p.id == id)
                    .cloned()
                    .unwrap_or(DesignPage {
                        id: id.clone(),
                        title: String::new(),
                    });
                let Some(ops) = rename_page_ops(&page, &typed) else {
                    self.close_modal(window, cx);
                    return;
                };
                if let Some(api) = self.api.clone() {
                    self.modal_busy = true;
                    let next_page = self.active_page_id.clone();
                    let tx = self.event_tx.clone();
                    let api_call = Arc::clone(&api);
                    api.spawn_future(async move {
                        let res = api_call.write_scene_ops(&pid, ops).await.map(|_| ());
                        let _ = tx.send(AppEvent::PageMutated {
                            project_id: pid,
                            next_page,
                            result: res,
                        });
                    });
                } else {
                    if let Some(p) = self.pages.iter_mut().find(|p| p.id == id) {
                        p.title = typed.trim().to_owned();
                    }
                    let pages = self.pages.clone();
                    let active = self.active_page_id.clone();
                    self.left_rail
                        .update(cx, |rail, cx| rail.set_pages(pages, active, cx));
                    self.modal = None;
                }
            }
            AppModal::DeletePageConfirm { id, .. } => {
                let Some(pid) = self.active_project_id.clone() else {
                    return;
                };
                let next_page =
                    next_page_after_delete(&self.pages, &id, self.active_page_id.as_deref());
                if let Some(api) = self.api.clone() {
                    self.modal_busy = true;
                    let ops = delete_page_ops(&id);
                    let tx = self.event_tx.clone();
                    let api_call = Arc::clone(&api);
                    api.spawn_future(async move {
                        let res = api_call.write_scene_ops(&pid, ops).await.map(|_| ());
                        let _ = tx.send(AppEvent::PageMutated {
                            project_id: pid,
                            next_page,
                            result: res,
                        });
                    });
                } else {
                    self.pages.retain(|p| p.id != id);
                    let pages = self.pages.clone();
                    let resp = SceneResponse {
                        nodes: Vec::new(),
                        truncated: false,
                        canvases: pages.iter().map(|p| p.id.clone()).collect(),
                        designs: pages.iter().map(|p| p.id.clone()).collect(),
                        design_pages: pages,
                    };
                    self.modal = None;
                    self.apply_scene_response(&pid, next_page.as_deref(), resp, false, cx);
                }
            }
        }
        if self.modal.is_none() {
            if let Some(w) = window {
                self.focus_handle.focus(w, cx);
            } else {
                self.pending_root_focus = true;
            }
        }
        cx.notify();
    }

    // ---- Command Palette -----------------------------------------------------------------------

    pub fn open_palette(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.palette_open = true;
        self.palette_query.clear();
        self.palette_index = 0;
        self.palette_input.update(cx, |state, cx| {
            state.set_value("", window, cx);
            state.focus(window, cx);
        });
        cx.notify();
    }

    pub fn close_palette(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.palette_open {
            self.palette_open = false;
            self.focus_handle.focus(window, cx);
            cx.notify();
        }
    }

    fn activate_selected_palette_command(&mut self, cx: &mut Context<Self>) {
        let all = build_commands(
            &self.projects,
            self.active_project_id.is_some(),
            self.theme_mode.is_dark(),
        );
        let shown = filter_commands(&all, &self.palette_query);
        if let Some(cmd) = shown.get(self.palette_index) {
            let kind = cmd.kind.clone();
            self.execute_command_with_window(kind, None, cx);
        }
    }

    pub fn execute_command(&mut self, kind: CommandKind, cx: &mut Context<Self>) {
        self.execute_command_with_window(kind, None, cx);
    }

    pub fn execute_command_with_window(
        &mut self,
        kind: CommandKind,
        window: Option<&mut Window>,
        cx: &mut Context<Self>,
    ) {
        self.palette_open = false;
        let focus = self.focus_handle.clone();
        let mut window_opt = window;
        match kind {
            CommandKind::OpenProject(id) => self.open_project(id, window_opt.as_deref_mut(), cx),
            CommandKind::GoSurface(s) => self.switch_surface(s, window_opt.as_deref_mut(), cx),
            CommandKind::NewProject => {
                self.open_new_project_modal(window_opt, cx);
                return;
            }
            CommandKind::NewPage => self.create_canvas_page(cx),
            CommandKind::ToggleTheme => {
                let next = match self.theme_mode {
                    AppThemeMode::AshDark => ThemePreference::Light,
                    AppThemeMode::Light => ThemePreference::Dark,
                };
                self.set_theme_preference(next, window_opt.as_deref_mut(), cx);
            }
            CommandKind::ToggleSidebars => self.toggle_sidebars(cx),
            CommandKind::ZoomFit => self.viewport.update(cx, |vp, cx| vp.zoom_fit(cx)),
            CommandKind::ZoomReset => self.viewport.update(cx, |vp, cx| vp.zoom_reset(cx)),
            CommandKind::ZoomIn => self.viewport.update(cx, |vp, cx| vp.zoom_by_step(true, cx)),
            CommandKind::ZoomOut => self
                .viewport
                .update(cx, |vp, cx| vp.zoom_by_step(false, cx)),
            CommandKind::RefreshProjects => self.refresh_projects(cx),
        }
        if let Some(w) = window_opt {
            focus.focus(w, cx);
        } else {
            self.pending_root_focus = true;
        }
        cx.notify();
    }

    pub fn start_sidebar_resize(&mut self, side: ResizeSide, x: f32, cx: &mut Context<Self>) {
        let start_width = match side {
            ResizeSide::Left => self.sidebar.left_width,
            ResizeSide::Right => self.sidebar.right_width,
        };
        self.sidebar_drag = Some(SidebarDrag {
            side,
            start_x: x,
            start_width,
        });
        cx.notify();
    }

    fn on_root_mouse_move(
        &mut self,
        ev: &MouseMoveEvent,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(drag) = self.sidebar_drag {
            if ev.pressed_button.is_none() {
                self.sidebar_drag = None;
                self.prefs.apply_sidebar(self.sidebar);
                self.persist_prefs();
                cx.notify();
                return;
            }
            let cur_x: f32 = ev.position.x.into();
            let delta = cur_x - drag.start_x;
            match drag.side {
                ResizeSide::Left => self.sidebar.set_left_width(drag.start_width + delta),
                ResizeSide::Right => self.sidebar.set_right_width(drag.start_width - delta),
            }
            cx.notify();
            return;
        }
        if self.viewport.read(cx).is_dragging() {
            self.viewport.update(cx, |vp, cx| {
                vp.handle_mouse_move(ev, cx);
            });
        }
    }

    fn on_root_mouse_up(
        &mut self,
        button: MouseButton,
        pos: gpui_kit::Point<Pixels>,
        cx: &mut Context<Self>,
    ) {
        if button == MouseButton::Left && self.sidebar_drag.take().is_some() {
            self.prefs.apply_sidebar(self.sidebar);
            self.persist_prefs();
            cx.notify();
            return;
        }
        if self.viewport.read(cx).is_dragging() {
            self.viewport.update(cx, |vp, cx| {
                vp.handle_mouse_up(button, pos, cx);
            });
        }
    }

    fn active_project_title(&self) -> Option<String> {
        let pid = self.active_project_id.as_deref()?;
        self.projects
            .iter()
            .find(|p| p.id == pid)
            .map(|p| p.name().to_owned())
            .or_else(|| Some(pid.get(..8).unwrap_or(pid).to_owned()))
    }

    fn on_key_down(&mut self, ev: &KeyDownEvent, _window: &mut Window, cx: &mut Context<Self>) {
        if !self.palette_open {
            return;
        }
        let all = build_commands(
            &self.projects,
            self.active_project_id.is_some(),
            self.theme_mode.is_dark(),
        );
        let count = filter_commands(&all, &self.palette_query).len();
        match ev.keystroke.key.as_str() {
            "down" => {
                self.palette_index = step_selection(self.palette_index, count, true);
                cx.notify();
            }
            "up" => {
                self.palette_index = step_selection(self.palette_index, count, false);
                cx.notify();
            }
            _ => {}
        }
    }
}

impl Render for CboardApp {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if let Some(initial_val) = self.pending_modal_input_init.take() {
            self.modal_input.update(cx, |input, cx| {
                input.set_value(initial_val, window, cx);
                input.focus(window, cx);
            });
        } else if self.pending_root_focus {
            self.pending_root_focus = false;
            self.focus_handle.focus(window, cx);
        }
        let modal_input_value = self.modal_input.read(cx).value().to_string();
        let p = palette(self.theme_mode);
        let active_title = self.active_project_title();
        let data_dir_str = self
            .data_dir
            .as_ref()
            .map(|d| d.to_string_lossy().into_owned());
        let is_loopback = is_loopback_base_url(&self.server_url);

        let body: AnyElement = match self.surface {
            Surface::Home => render_home(
                p,
                &self.projects,
                self.projects_loading,
                self.projects_error.as_deref(),
                &self.server_url,
                self.project_scope,
                &self.search_input,
                &self.search_query,
                cx,
            ),
            Surface::Canvas => render_canvas_surface(
                p,
                self.sidebar,
                self.scene.as_ref(),
                self.selected_layer.as_deref(),
                &self.left_rail,
                &self.viewport,
                cx,
            ),
            Surface::Settings => render_settings(
                SettingsViewProps {
                    palette: p,
                    theme_pref: self.theme_pref,
                    resolved_theme: self.theme_mode,
                    active_section: self.settings_section,
                    server_url: &self.server_url,
                    embedded_server: self.embedded_server,
                    data_dir: data_dir_str.as_deref(),
                    server_healthy: self.server_healthy,
                    session_name: &self.session_name,
                    project_role: self.project_role.as_deref(),
                    active_project_id: self.active_project_id.as_deref(),
                    active_project_title: active_title.as_deref(),
                    workspace_root: self.workspace_root.as_ref(),
                    workspace_loading: self.workspace_loading,
                    workspace_editing: self.workspace_editing,
                    workspace_error: self.workspace_error.as_deref(),
                    workspace_input: &self.workspace_input,
                    is_loopback,
                    mcp_copied: self.mcp_copied,
                },
                cx,
            ),
            Surface::Notebooks | Surface::Documents | Surface::Graph => {
                render_stub_surface(p, self.surface, active_title.as_deref(), cx)
            }
        };

        let window_title = match active_title.as_deref() {
            Some(t) => format!("cboard — {t}"),
            None => "cboard".to_owned(),
        };

        let modal_open = self.modal.is_some();

        div()
            .id("cboard-root")
            .track_focus(&self.focus_handle)
            .when(
                self.surface == Surface::Canvas && !self.palette_open && !modal_open,
                |this| this.key_context("CanvasWorkspace"),
            )
            .size_full()
            .relative()
            .flex()
            .flex_col()
            .bg(p.bg_app)
            .text_color(p.text)
            .on_action(cx.listener(|this, _: &TogglePalette, window, cx| {
                if this.modal.is_some() {
                    return;
                }
                if this.palette_open {
                    this.close_palette(window, cx);
                } else {
                    this.open_palette(window, cx);
                }
            }))
            .on_action(cx.listener(|this, _: &ToggleSidebars, _, cx| {
                if this.surface == Surface::Canvas && !this.palette_open && this.modal.is_none() {
                    this.toggle_sidebars(cx);
                } else {
                    cx.propagate();
                }
            }))
            .on_action(cx.listener(|this, _: &CloseOverlay, window, cx| {
                if this.modal.is_some() {
                    this.close_modal(Some(window), cx);
                } else if this.palette_open {
                    this.close_palette(window, cx);
                } else if this.surface == Surface::Settings && this.workspace_editing {
                    this.cancel_workspace_edit(Some(window), cx);
                } else if this.selected_layer.is_some() {
                    this.select_layer(None, cx);
                } else {
                    cx.propagate();
                }
            }))
            .on_action(cx.listener(|this, _: &ZoomIn, _, cx| {
                if this.surface == Surface::Canvas && !this.palette_open && this.modal.is_none() {
                    this.viewport.update(cx, |vp, cx| vp.zoom_by_step(true, cx));
                } else {
                    cx.propagate();
                }
            }))
            .on_action(cx.listener(|this, _: &ZoomOut, _, cx| {
                if this.surface == Surface::Canvas && !this.palette_open && this.modal.is_none() {
                    this.viewport
                        .update(cx, |vp, cx| vp.zoom_by_step(false, cx));
                } else {
                    cx.propagate();
                }
            }))
            .on_action(cx.listener(|this, _: &ZoomReset, _, cx| {
                if this.surface == Surface::Canvas && !this.palette_open && this.modal.is_none() {
                    this.viewport.update(cx, |vp, cx| vp.zoom_reset(cx));
                } else {
                    cx.propagate();
                }
            }))
            .on_action(cx.listener(|this, _: &ZoomFit, _, cx| {
                if this.surface == Surface::Canvas && !this.palette_open && this.modal.is_none() {
                    this.viewport.update(cx, |vp, cx| vp.zoom_fit(cx));
                } else {
                    cx.propagate();
                }
            }))
            .on_key_down(cx.listener(Self::on_key_down))
            .on_mouse_move(cx.listener(Self::on_root_mouse_move))
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|this, ev: &gpui_kit::MouseUpEvent, _, cx| {
                    this.on_root_mouse_up(MouseButton::Left, ev.position, cx);
                }),
            )
            .on_mouse_up(
                MouseButton::Middle,
                cx.listener(|this, ev: &gpui_kit::MouseUpEvent, _, cx| {
                    this.on_root_mouse_up(MouseButton::Middle, ev.position, cx);
                }),
            )
            .child(
                TitleBar::new().child(
                    div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .w_full()
                        .pr(px(12.0))
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap(px(7.0))
                                .child(
                                    Icon::new(IconName::LayoutDashboard)
                                        .xsmall()
                                        .text_color(p.accent_text),
                                )
                                .child(
                                    div()
                                        .text_size(px(12.0))
                                        .font_weight(gpui_kit::FontWeight::MEDIUM)
                                        .text_color(p.text_2)
                                        .child(window_title),
                                ),
                        )
                        .child(div().text_size(px(11.0)).text_color(p.text_3).child(
                            if self.embedded_server {
                                "Standalone"
                            } else {
                                "External Server"
                            },
                        )),
                ),
            )
            .child(self.render_topbar(p, active_title.as_deref(), cx))
            .child(body)
            .when_some(self.status_notice.as_deref(), |this, msg| {
                this.child(
                    div()
                        .id("status-notice")
                        .absolute()
                        .bottom(px(16.0))
                        .left(px(16.0))
                        .px(px(12.0))
                        .py(px(7.0))
                        .rounded(px(8.0))
                        .bg(p.surface)
                        .border_1()
                        .border_color(p.border_strong)
                        .shadow_md()
                        .flex()
                        .items_center()
                        .gap(px(8.0))
                        .child(
                            div()
                                .text_size(px(12.5))
                                .text_color(p.text)
                                .child(msg.to_owned()),
                        )
                        .child(
                            div()
                                .id("status-notice-close")
                                .cursor_pointer()
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.status_notice = None;
                                    cx.notify();
                                }))
                                .child(Icon::new(AssetIcon::X).xsmall().text_color(p.text_3)),
                        ),
                )
            })
            .when(self.palette_open, |this| {
                this.child(render_palette(
                    p,
                    &self.projects,
                    self.active_project_id.is_some(),
                    self.theme_mode.is_dark(),
                    &self.palette_input,
                    &self.palette_query,
                    self.palette_index,
                    cx,
                ))
            })
            .when_some(self.modal.as_ref(), |this, modal| {
                this.child(render_modal(
                    p,
                    modal,
                    &self.modal_input,
                    &modal_input_value,
                    self.modal_busy,
                    self.modal_error.as_deref(),
                    cx,
                ))
            })
    }
}

impl CboardApp {
    fn render_topbar(
        &self,
        p: crate::theme::Palette,
        project_title: Option<&str>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let conn_dot = match self.conn {
            ConnState::Live => p.live,
            ConnState::ReadOnly | ConnState::Connecting | ConnState::Reconnecting => p.warn,
            ConnState::Offline => p.offline,
        };
        let settings_active = self.surface == Surface::Settings;

        div()
            .id("topbar")
            .h(px(44.0))
            .w_full()
            .flex_none()
            .px(px(12.0))
            .bg(p.surface)
            .border_b_1()
            .border_color(p.border)
            .flex()
            .items_center()
            .justify_between()
            .gap(px(12.0))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.0))
                    .min_w_0()
                    .child(
                        div()
                            .id("brand-home-btn")
                            .test_support()
                            .px(px(8.0))
                            .py(px(5.0))
                            .rounded(px(6.0))
                            .cursor_pointer()
                            .hover(|st| st.bg(p.surface_2))
                            .flex()
                            .items_center()
                            .gap(px(8.0))
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.switch_surface(Surface::Home, Some(window), cx);
                            }))
                            .child(
                                div()
                                    .size(px(22.0))
                                    .rounded(px(5.0))
                                    .bg(p.accent)
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .child(
                                        Icon::new(IconName::LayoutDashboard)
                                            .xsmall()
                                            .text_color(p.on_accent),
                                    ),
                            )
                            .child(
                                div()
                                    .text_size(px(14.0))
                                    .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                                    .text_color(p.text)
                                    .child("cboard"),
                            ),
                    )
                    .when_some(project_title, |this, title| {
                        this.child(
                            Icon::new(IconName::ChevronRight)
                                .xsmall()
                                .text_color(p.text_3),
                        )
                        .child(
                            div()
                                .id("active-project-crumb")
                                .max_w(px(240.0))
                                .text_size(px(13.5))
                                .font_weight(gpui_kit::FontWeight::MEDIUM)
                                .text_color(p.text)
                                .truncate()
                                .child(title.to_owned()),
                        )
                    }),
            )
            .child(div().flex().items_center().gap(px(4.0)).children(
                Surface::PROJECT_TABS.into_iter().map(|(s, label)| {
                    let active = self.surface == s;
                    let icon = match s {
                        Surface::Canvas => IconName::Frame,
                        Surface::Notebooks => IconName::BookOpen,
                        Surface::Documents => IconName::FileText,
                        Surface::Graph => IconName::Network,
                        Surface::Home | Surface::Settings => IconName::LayoutDashboard,
                    };
                    div()
                        .id(format!("nav-tab-{}", label))
                        .test_support()
                        .px(px(10.0))
                        .py(px(5.0))
                        .rounded(px(6.0))
                        .cursor_pointer()
                        .bg(if active { p.accent_soft } else { p.surface })
                        .hover(|st| if active { st } else { st.bg(p.surface_2) })
                        .flex()
                        .items_center()
                        .gap(px(6.0))
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.switch_surface(s, Some(window), cx);
                        }))
                        .child(Icon::new(icon).xsmall().text_color(if active {
                            p.accent_text
                        } else {
                            p.text_2
                        }))
                        .child(
                            div()
                                .text_size(px(13.0))
                                .font_weight(if active {
                                    gpui_kit::FontWeight::MEDIUM
                                } else {
                                    gpui_kit::FontWeight::NORMAL
                                })
                                .text_color(if active { p.accent_text } else { p.text_2 })
                                .child(label),
                        )
                }),
            ))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(6.0))
                    .when(self.surface == Surface::Canvas, |this| {
                        this.child(
                            Button::new("toggle-sidebars-btn")
                                .ghost()
                                .small()
                                .icon(IconName::PanelLeft)
                                .tooltip("Toggle sidebars (Ctrl+\\)")
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.toggle_sidebars(cx);
                                })),
                        )
                    })
                    .child(
                        Button::new("palette-trigger")
                            .secondary()
                            .small()
                            .icon(IconName::Search)
                            .label("Ctrl+K")
                            .tooltip("Open command palette")
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.open_palette(window, cx);
                            })),
                    )
                    .child(
                        div()
                            .id("live-status-pill")
                            .px(px(9.0))
                            .py(px(4.0))
                            .rounded(px(999.0))
                            .bg(p.surface_2)
                            .border_1()
                            .border_color(p.border)
                            .flex()
                            .items_center()
                            .gap(px(6.0))
                            .child(div().size(px(7.0)).rounded(px(999.0)).bg(conn_dot))
                            .child(
                                div()
                                    .text_size(px(11.5))
                                    .font_weight(gpui_kit::FontWeight::MEDIUM)
                                    .text_color(p.text_2)
                                    .child(self.conn.label()),
                            ),
                    )
                    .child(
                        Button::new("settings-btn")
                            .ghost()
                            .small()
                            .selected(settings_active)
                            .icon(Icon::new(AssetIcon::Settings))
                            .tooltip("Settings")
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.switch_surface(Surface::Settings, Some(window), cx);
                            })),
                    )
                    .child(
                        Button::new("theme-toggle-btn")
                            .ghost()
                            .small()
                            .icon(if self.theme_mode.is_dark() {
                                IconName::Sun
                            } else {
                                IconName::Moon
                            })
                            .tooltip(self.theme_mode.label())
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.toggle_theme(window, cx);
                            })),
                    ),
            )
            .into_any_element()
    }
}
