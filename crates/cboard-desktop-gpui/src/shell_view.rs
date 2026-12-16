use crate::{
    api::{ApiClient, WsEvent},
    canvas_view::{
        render_canvas_surface, CanvasViewportEvent, CanvasViewportView, LeftRailView,
        ZoomBenchState,
    },
    home_view::{new_search_input, render_home},
    model::{
        build_commands, filter_commands, step_selection, CommandKind, ConnState, ProjectEntry,
        ProjectScope, SidebarState, Surface,
    },
    palette_view::{new_palette_input, render_palette},
    scene::{DesignScene, SceneResponse},
    stubs_view::render_stub_surface,
    theme::{apply_theme, palette, AppThemeMode},
};
use cboard_canvas::Camera;
use gpui_kit::{
    actions,
    component::{
        button::{Button, ButtonVariants as _},
        input::{InputEvent, InputState},
        Icon, IconName, Sizable as _,
    },
    div,
    prelude::FluentBuilder as _,
    px, AnyElement, App, AppContext as _, Context, Entity, FocusHandle, Focusable,
    InteractiveElement as _, IntoElement, KeyBinding, KeyDownEvent, MouseButton, MouseMoveEvent,
    ParentElement as _, Pixels, Render, StatefulInteractiveElement as _, Styled as _, Subscription,
    TestSupportExt as _, Window,
};
use std::{
    cell::{Cell, RefCell},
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
        KeyBinding::new("ctrl--", ZoomOut, Some("CanvasWorkspace")),
        KeyBinding::new("ctrl-0", ZoomReset, Some("CanvasWorkspace")),
        KeyBinding::new("shift-1", ZoomFit, Some("CanvasWorkspace")),
    ]);
}

#[derive(Debug, Clone)]
pub struct LaunchConfig {
    pub server_url: String,
    pub initial_project: Option<String>,
    pub initial_theme: AppThemeMode,
    pub bench_zoom_steps: Option<usize>,
    pub bench_out: Option<std::path::PathBuf>,
}

impl Default for LaunchConfig {
    fn default() -> Self {
        Self {
            server_url: "http://127.0.0.1:3847".to_owned(),
            initial_project: None,
            initial_theme: AppThemeMode::AshDark,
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
}

pub struct CboardApp {
    focus_handle: FocusHandle,
    theme_mode: AppThemeMode,
    surface: Surface,
    server_url: String,
    api: Option<Arc<ApiClient>>,
    event_tx: mpsc::UnboundedSender<AppEvent>,

    projects: Vec<ProjectEntry>,
    projects_loading: bool,
    projects_error: Option<String>,
    project_scope: ProjectScope,
    search_input: Entity<InputState>,
    search_query: String,

    active_project_id: Option<String>,
    active_page_id: Option<String>,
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
        apply_theme(config.initial_theme, Some(window), cx);

        let search_input = new_search_input(window, cx);
        let palette_input = new_palette_input(window, cx);

        let sub_search = cx.subscribe(&search_input, |this, input, event: &InputEvent, cx| {
            if matches!(event, InputEvent::Change) {
                this.search_query = input.read(cx).value().to_string();
                cx.notify();
            }
        });
        let sub_palette = cx.subscribe_in(
            &palette_input,
            window,
            |this, input, event: &InputEvent, window, cx| match event {
                InputEvent::Change => {
                    this.palette_query = input.read(cx).value().to_string();
                    this.palette_index = 0;
                    cx.notify();
                }
                InputEvent::PressEnter { .. } if this.palette_open => {
                    this.activate_selected_palette_command(window, cx);
                }
                _ => {}
            },
        );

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
        let camera = Rc::new(Cell::new(Camera::default()));
        let left_rail_renders = Rc::new(Cell::new(0usize));
        let bench = config
            .bench_zoom_steps
            .map(|n| Rc::new(RefCell::new(ZoomBenchState::new(n, config.bench_out))));
        let rail_theme = config.initial_theme;
        let rail_renders = Rc::clone(&left_rail_renders);
        let app_weak_for_rail = cx.entity().downgrade();
        let left_rail =
            cx.new(move |_| LeftRailView::new(app_weak_for_rail, rail_theme, rail_renders));
        let vp_focus = focus_handle.clone();
        let vp_theme = config.initial_theme;
        let vp_cam = Rc::clone(&camera);
        let vp_bench = bench.clone();
        let vp_renders = Rc::clone(&left_rail_renders);
        let viewport = cx.new(move |_| {
            CanvasViewportView::new(vp_focus, vp_theme, vp_cam, vp_bench, vp_renders)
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

        let mut app = Self {
            focus_handle,
            theme_mode: config.initial_theme,
            surface: if initial_project.is_some() {
                Surface::Canvas
            } else {
                Surface::Home
            },
            server_url: config.server_url,
            api,
            event_tx,
            projects: Vec::new(),
            projects_loading: false,
            projects_error: None,
            project_scope: ProjectScope::All,
            search_input,
            search_query: String::new(),
            active_project_id: initial_project.clone(),
            active_page_id: None,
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
            sidebar: SidebarState::default(),
            sidebar_drag: None,
            palette_open: false,
            palette_input,
            palette_query: String::new(),
            palette_index: 0,
            left_rail_renders,
            _subscriptions: vec![sub_search, sub_palette, sub_viewport],
        };

        if connect_live {
            if app.api.is_none() {
                app.projects_error = Some("Invalid server URL".to_owned());
                app.conn = ConnState::Offline;
            } else {
                app.refresh_projects(cx);
                if let Some(pid) = initial_project {
                    app.open_project(pid, Some(window), cx);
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

    pub fn current_surface(&self) -> Surface {
        self.surface
    }

    pub fn sidebar_state(&self) -> SidebarState {
        self.sidebar
    }

    pub fn is_palette_open(&self) -> bool {
        self.palette_open
    }

    pub fn selected_layer_id(&self) -> Option<&str> {
        self.selected_layer.as_deref()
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
                    }
                    WsEvent::SceneChanged => {
                        if let Some(pid) = self.active_project_id.clone() {
                            let root = self.active_page_id.clone();
                            self.fetch_scene_for(&pid, root, false, cx);
                        }
                    }
                }
            }
        }
        cx.notify();
    }

    fn apply_scene_response(
        &mut self,
        _project_id: &str,
        requested_root: Option<&str>,
        resp: SceneResponse,
        pending_fit: bool,
        cx: &mut Context<Self>,
    ) {
        let root = requested_root
            .map(str::to_owned)
            .or_else(|| {
                self.active_page_id
                    .clone()
                    .filter(|id| resp.designs.contains(id))
            })
            .or_else(|| resp.designs.first().cloned())
            .or_else(|| resp.canvases.first().cloned());

        self.active_page_id = root.clone();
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

    pub fn open_project(
        &mut self,
        project_id: String,
        window: Option<&mut Window>,
        cx: &mut Context<Self>,
    ) {
        if let Some(w) = window {
            self.focus_handle.focus(w, cx);
        }
        self.active_project_id = Some(project_id.clone());
        self.surface = Surface::Canvas;
        self.active_page_id = None;
        self.scene = None;
        self.selected_layer = None;
        self.left_rail.update(cx, |rail, cx| {
            rail.set_pages_and_clear(cx);
        });
        self.viewport.update(cx, |vp, cx| {
            vp.clear_scene(true, false, cx);
        });
        self.conn = ConnState::Connecting;

        if let Some(api) = self.api.clone() {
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
        if surface != Surface::Home && self.active_project_id.is_none() {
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
        cx.notify();
    }

    pub fn set_project_scope(&mut self, scope: ProjectScope, cx: &mut Context<Self>) {
        self.project_scope = scope;
        cx.notify();
    }

    pub fn toggle_theme(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.theme_mode = self.theme_mode.toggle();
        apply_theme(self.theme_mode, Some(window), cx);
        let mode = self.theme_mode;
        self.left_rail
            .update(cx, |rail, cx| rail.set_theme_mode(mode, cx));
        self.viewport
            .update(cx, |vp, cx| vp.set_theme_mode(mode, cx));
        cx.notify();
    }

    pub fn toggle_sidebars(&mut self, cx: &mut Context<Self>) {
        self.sidebar.toggle_both();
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

    fn activate_selected_palette_command(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let all = build_commands(
            &self.projects,
            self.active_project_id.is_some(),
            self.theme_mode.is_dark(),
        );
        let shown = filter_commands(&all, &self.palette_query);
        if let Some(cmd) = shown.get(self.palette_index) {
            let kind = cmd.kind.clone();
            self.execute_command_with_window(kind, Some(window), cx);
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
            CommandKind::ToggleTheme => {
                self.theme_mode = self.theme_mode.toggle();
                apply_theme(self.theme_mode, window_opt.as_deref_mut(), cx);
                let mode = self.theme_mode;
                self.left_rail
                    .update(cx, |rail, cx| rail.set_theme_mode(mode, cx));
                self.viewport
                    .update(cx, |vp, cx| vp.set_theme_mode(mode, cx));
            }
            CommandKind::ToggleSidebars => self.sidebar.toggle_both(),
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
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = palette(self.theme_mode);
        let active_title = self.active_project_title();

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
            Surface::Notebooks | Surface::Documents | Surface::Graph => {
                render_stub_surface(p, self.surface, active_title.as_deref(), cx)
            }
        };

        div()
            .id("cboard-root")
            .track_focus(&self.focus_handle)
            .when(
                self.surface == Surface::Canvas && !self.palette_open,
                |this| this.key_context("CanvasWorkspace"),
            )
            .size_full()
            .relative()
            .flex()
            .flex_col()
            .bg(p.bg_app)
            .text_color(p.text)
            .on_action(cx.listener(|this, _: &TogglePalette, window, cx| {
                if this.palette_open {
                    this.close_palette(window, cx);
                } else {
                    this.open_palette(window, cx);
                }
            }))
            .on_action(cx.listener(|this, _: &ToggleSidebars, _, cx| {
                if this.surface == Surface::Canvas && !this.palette_open {
                    this.toggle_sidebars(cx);
                } else {
                    cx.propagate();
                }
            }))
            .on_action(cx.listener(|this, _: &CloseOverlay, window, cx| {
                if this.palette_open {
                    this.close_palette(window, cx);
                } else if this.selected_layer.is_some() {
                    this.select_layer(None, cx);
                } else {
                    cx.propagate();
                }
            }))
            .on_action(cx.listener(|this, _: &ZoomIn, _, cx| {
                if this.surface == Surface::Canvas && !this.palette_open {
                    this.viewport.update(cx, |vp, cx| vp.zoom_by_step(true, cx));
                } else {
                    cx.propagate();
                }
            }))
            .on_action(cx.listener(|this, _: &ZoomOut, _, cx| {
                if this.surface == Surface::Canvas && !this.palette_open {
                    this.viewport
                        .update(cx, |vp, cx| vp.zoom_by_step(false, cx));
                } else {
                    cx.propagate();
                }
            }))
            .on_action(cx.listener(|this, _: &ZoomReset, _, cx| {
                if this.surface == Surface::Canvas && !this.palette_open {
                    this.viewport.update(cx, |vp, cx| vp.zoom_reset(cx));
                } else {
                    cx.propagate();
                }
            }))
            .on_action(cx.listener(|this, _: &ZoomFit, _, cx| {
                if this.surface == Surface::Canvas && !this.palette_open {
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
            .child(self.render_topbar(p, active_title.as_deref(), cx))
            .child(body)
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

        div()
            .id("topbar")
            .h(px(48.0))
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
                        Surface::Home => IconName::LayoutDashboard,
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
