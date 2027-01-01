mod export;

use crate::runtime::{copies, CopyStatus};
use crate::{
    agent_docs_view::AgentDocsView,
    api::{is_loopback_base_url, ApiClient, SessionInfo, WsEvent},
    canvas_view::{
        render_canvas_surface, CanvasViewportEvent, CanvasViewportView, LeftRailEvent,
        LeftRailView, ZoomBenchState,
    },
    cli_tool::{self, keeper::Keeper},
    color_picker::{ColorPickerEvent, ColorPickerView},
    device::device,
    docs_view::{DocsView, JumpToNode, StartDocsSidebarResize},
    graph_view::{
        GraphDisplayChanged, GraphSeen, GraphSheetWanted, GraphView, OpenBoardElement,
        OpenWorkspaceDoc, SavedGraphState, StartGraphSidebarResize,
    },
    home_view::{new_search_input, render_home},
    inspector_view::{ColorTarget, InspectorEvent, InspectorField, InspectorView},
    lifecycle::{self, Place},
    modal_view::{new_modal_input, render_modal, AppModal},
    model::{
        filter_commands, is_refused_error, push_toast, remaining_spin_duration, status_pill,
        step_selection, CommandKind, ConnState, PillTone, ProjectEntry, ProjectScope,
        SettingsSection, SidebarState, Surface, Toast, ToastKind, REFRESH_SPIN_PERIOD, TOAST_SECS,
    },
    narrow::SizeClass,
    notebooks_model::{InkPresets, NotebookSelection},
    notebooks_view::{
        AlignCenter, AlignJustify, AlignLeft, AlignRight, DocBackspace, DocBottom, DocCopy, DocCut,
        DocDelete, DocDown, DocEnd, DocEnter, DocHome, DocLeft, DocPageDown, DocPageUp, DocPaste,
        DocRedo, DocRight, DocSelectAll, DocSelectBottom, DocSelectDown, DocSelectEnd,
        DocSelectHome, DocSelectLeft, DocSelectPageDown, DocSelectPageUp, DocSelectRight,
        DocSelectTop, DocSelectUp, DocSelectWordLeft, DocSelectWordRight, DocShiftTab, DocTab,
        DocTop, DocUndo, DocUp, DocWordBackspace, DocWordDelete, DocWordLeft, DocWordRight,
        FindInDoc, InkPresetsChanged, InkSession, InkSessionChanged, NotebookSelectionChanged,
        NotebooksView, OpenCiteTarget, ReplaceInDoc, StartNotebooksSidebarResize, ToggleBold,
        ToggleCode, ToggleItalic, ToggleStats, ToggleStrike, ToggleUnderline, DOCS_VIEW_CONTEXT,
        DOC_FIELD_CONTEXT,
    },
    palette_view::{new_palette_input, render_palette},
    prefs::{save_prefs, AppPrefs, ThemePreference},
    scene::{
        color_meta_ops, create_node_ops, create_page_ops, created_nodes_from_reply,
        created_page_id, delete_page_ops, next_page_after_delete, next_page_title, parse_paint_str,
        rename_layer_ops, rename_page_ops, root_created_ids, text_edit_ops, CanvasTool, DesignPage,
        DesignScene, GroupRefusal, SceneClip, SceneOpsReply, SceneResponse,
    },
    settings_view::{new_workspace_input, render_settings, SettingsViewProps},
    share_view::{
        new_share_relay_admin_input, new_share_relay_url_input, render_share, validate_relay_url,
        RelayAction, ShareState,
    },
    theme::{apply_theme, hex, palette, AppThemeMode},
    update::{CheckStatus, SelfUpdate, Updater},
};
use cboard_canvas::design::to_local;
use cboard_canvas::{Aabb, Camera};
use cboard_core::time::Timestamp;
use cboard_core::{
    component::is_virtual,
    scene::{SceneOp, MAX_OPS_PER_CALL},
    undo::{CreatedNode, Pending, Replay, UndoHistory},
};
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
    px, quad, size, AnyElement, AnyWindowHandle, App, AppContext as _, BorderStyle, Bounds,
    Context, Entity, FocusHandle, Focusable, InteractiveElement as _, IntoElement, KeyBinding,
    KeyDownEvent, KeyUpEvent, MouseButton, MouseMoveEvent, ParentElement as _, PathBuilder,
    PathPromptOptions, Pixels, PromptButton, PromptLevel, Render, ScrollHandle,
    StatefulInteractiveElement as _, Styled as _, Subscription, Task, TestSupportExt as _,
    WeakEntity, Window,
};
use gpui_kit::{canvas, fill, point};
use serde_json::{json, Value};
use std::{
    cell::{Cell, RefCell},
    collections::{HashMap, VecDeque},
    path::{Path, PathBuf},
    rc::Rc,
    sync::Arc,
    time::{Duration, Instant},
};
use tokio::sync::mpsc;

mod narrow_glue;
mod phone;
mod phone_canvas;
pub(crate) mod phone_dialogs;
mod presence_glue;

actions!(
    cboard_desktop_gpui,
    [
        TogglePalette,
        ToggleSidebars,
        CloseOverlay,
        ZoomIn,
        ZoomOut,
        ZoomReset,
        ZoomFit,
        PaletteNext,
        PalettePrev,
        Undo,
        Redo,
        DeleteSelection,
        NudgeLeft,
        NudgeRight,
        NudgeUp,
        NudgeDown,
        NudgeLeftBig,
        NudgeRightBig,
        NudgeUpBig,
        NudgeDownBig,
        CanvasSelectAll,
        CanvasCopy,
        CanvasPaste,
        CanvasDuplicate,
        CanvasGroup,
        CanvasUngroup,
        CanvasCreateComponent,
        CanvasWrapStack,
        CanvasToggleHidden,
        CanvasToggleLocked,
        PresentFrames,
        Quit
    ]
);

mod archive;
pub(crate) use archive::{export_row, import_button};
mod canvas_features;
mod components;
mod css;
mod docs_tabs;
use docs_tabs::DocsTab;
mod layout_glue;
mod open;
mod search;
pub use open::Destination;
mod present;
mod restore;
pub use present::Presented;
mod styles;

/// How far each paste or duplicate lands from what it was copied from.
const PASTE_OFFSET: f64 = 16.0;

/// Shapes copied on the canvas. They stay in the app: the system clipboard never sees them.
struct CanvasClipboard {
    project_id: String,
    clip: SceneClip,
    pastes: u32,
}

pub fn register_keybindings(cx: &mut App) {
    cx.on_action(|_: &Quit, cx| cx.defer(lifecycle::quit));
    cx.bind_keys([
        KeyBinding::new("ctrl-q", Quit, None),
        KeyBinding::new("cmd-q", Quit, None),
        KeyBinding::new("ctrl-k", TogglePalette, None),
        KeyBinding::new("cmd-k", TogglePalette, None),
        KeyBinding::new("ctrl-\\", ToggleSidebars, None),
        KeyBinding::new("cmd-\\", ToggleSidebars, None),
        KeyBinding::new("tab", PaletteNext, Some("CommandPalette")),
        KeyBinding::new("shift-tab", PalettePrev, Some("CommandPalette")),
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
        KeyBinding::new("ctrl-z", Undo, Some("CanvasWorkspace")),
        KeyBinding::new("cmd-z", Undo, Some("CanvasWorkspace")),
        KeyBinding::new("ctrl-shift-z", Redo, Some("CanvasWorkspace")),
        KeyBinding::new("cmd-shift-z", Redo, Some("CanvasWorkspace")),
        KeyBinding::new("ctrl-y", Redo, Some("CanvasWorkspace")),
        KeyBinding::new("cmd-y", Redo, Some("CanvasWorkspace")),
        KeyBinding::new("ctrl-z", Undo, Some("NotebooksWorkspace")),
        KeyBinding::new("cmd-z", Undo, Some("NotebooksWorkspace")),
        KeyBinding::new("ctrl-shift-z", Redo, Some("NotebooksWorkspace")),
        KeyBinding::new("cmd-shift-z", Redo, Some("NotebooksWorkspace")),
        KeyBinding::new("ctrl-y", Redo, Some("NotebooksWorkspace")),
        KeyBinding::new("cmd-y", Redo, Some("NotebooksWorkspace")),
        // Marks in a document block (Ctrl+K, Link, is taken by the field itself: see `doc_field`).
        KeyBinding::new("ctrl-b", ToggleBold, Some(DOC_FIELD_CONTEXT)),
        KeyBinding::new("cmd-b", ToggleBold, Some(DOC_FIELD_CONTEXT)),
        KeyBinding::new("ctrl-i", ToggleItalic, Some(DOC_FIELD_CONTEXT)),
        KeyBinding::new("cmd-i", ToggleItalic, Some(DOC_FIELD_CONTEXT)),
        KeyBinding::new("ctrl-u", ToggleUnderline, Some(DOC_FIELD_CONTEXT)),
        KeyBinding::new("cmd-u", ToggleUnderline, Some(DOC_FIELD_CONTEXT)),
        KeyBinding::new("ctrl-shift-x", ToggleStrike, Some(DOC_FIELD_CONTEXT)),
        KeyBinding::new("cmd-shift-x", ToggleStrike, Some(DOC_FIELD_CONTEXT)),
        KeyBinding::new("ctrl-e", ToggleCode, Some(DOC_FIELD_CONTEXT)),
        KeyBinding::new("cmd-e", ToggleCode, Some(DOC_FIELD_CONTEXT)),
        KeyBinding::new("left", DocLeft, Some(DOC_FIELD_CONTEXT)),
        KeyBinding::new("right", DocRight, Some(DOC_FIELD_CONTEXT)),
        KeyBinding::new("up", DocUp, Some(DOC_FIELD_CONTEXT)),
        KeyBinding::new("down", DocDown, Some(DOC_FIELD_CONTEXT)),
        KeyBinding::new("ctrl-left", DocWordLeft, Some(DOC_FIELD_CONTEXT)),
        KeyBinding::new("ctrl-right", DocWordRight, Some(DOC_FIELD_CONTEXT)),
        KeyBinding::new("home", DocHome, Some(DOC_FIELD_CONTEXT)),
        KeyBinding::new("end", DocEnd, Some(DOC_FIELD_CONTEXT)),
        KeyBinding::new("ctrl-home", DocTop, Some(DOC_FIELD_CONTEXT)),
        KeyBinding::new("ctrl-end", DocBottom, Some(DOC_FIELD_CONTEXT)),
        KeyBinding::new("pageup", DocPageUp, Some(DOC_FIELD_CONTEXT)),
        KeyBinding::new("pagedown", DocPageDown, Some(DOC_FIELD_CONTEXT)),
        KeyBinding::new("shift-left", DocSelectLeft, Some(DOC_FIELD_CONTEXT)),
        KeyBinding::new("shift-right", DocSelectRight, Some(DOC_FIELD_CONTEXT)),
        KeyBinding::new("shift-up", DocSelectUp, Some(DOC_FIELD_CONTEXT)),
        KeyBinding::new("shift-down", DocSelectDown, Some(DOC_FIELD_CONTEXT)),
        KeyBinding::new(
            "ctrl-shift-left",
            DocSelectWordLeft,
            Some(DOC_FIELD_CONTEXT),
        ),
        KeyBinding::new(
            "ctrl-shift-right",
            DocSelectWordRight,
            Some(DOC_FIELD_CONTEXT),
        ),
        KeyBinding::new("shift-home", DocSelectHome, Some(DOC_FIELD_CONTEXT)),
        KeyBinding::new("shift-end", DocSelectEnd, Some(DOC_FIELD_CONTEXT)),
        KeyBinding::new("ctrl-shift-home", DocSelectTop, Some(DOC_FIELD_CONTEXT)),
        KeyBinding::new("ctrl-shift-end", DocSelectBottom, Some(DOC_FIELD_CONTEXT)),
        KeyBinding::new("shift-pageup", DocSelectPageUp, Some(DOC_FIELD_CONTEXT)),
        KeyBinding::new("shift-pagedown", DocSelectPageDown, Some(DOC_FIELD_CONTEXT)),
        KeyBinding::new("backspace", DocBackspace, Some(DOC_FIELD_CONTEXT)),
        KeyBinding::new("delete", DocDelete, Some(DOC_FIELD_CONTEXT)),
        KeyBinding::new("ctrl-backspace", DocWordBackspace, Some(DOC_FIELD_CONTEXT)),
        KeyBinding::new("ctrl-delete", DocWordDelete, Some(DOC_FIELD_CONTEXT)),
        KeyBinding::new("enter", DocEnter, Some(DOC_FIELD_CONTEXT)),
        KeyBinding::new("tab", DocTab, Some(DOC_FIELD_CONTEXT)),
        KeyBinding::new("shift-tab", DocShiftTab, Some(DOC_FIELD_CONTEXT)),
        KeyBinding::new("ctrl-c", DocCopy, Some(DOC_FIELD_CONTEXT)),
        KeyBinding::new("ctrl-x", DocCut, Some(DOC_FIELD_CONTEXT)),
        KeyBinding::new("ctrl-v", DocPaste, Some(DOC_FIELD_CONTEXT)),
        KeyBinding::new("cmd-left", DocHome, Some(DOC_FIELD_CONTEXT)),
        KeyBinding::new("cmd-right", DocEnd, Some(DOC_FIELD_CONTEXT)),
        KeyBinding::new("alt-left", DocWordLeft, Some(DOC_FIELD_CONTEXT)),
        KeyBinding::new("alt-right", DocWordRight, Some(DOC_FIELD_CONTEXT)),
        KeyBinding::new("cmd-up", DocTop, Some(DOC_FIELD_CONTEXT)),
        KeyBinding::new("cmd-down", DocBottom, Some(DOC_FIELD_CONTEXT)),
        KeyBinding::new("cmd-shift-left", DocSelectHome, Some(DOC_FIELD_CONTEXT)),
        KeyBinding::new("cmd-shift-right", DocSelectEnd, Some(DOC_FIELD_CONTEXT)),
        KeyBinding::new("alt-shift-left", DocSelectWordLeft, Some(DOC_FIELD_CONTEXT)),
        KeyBinding::new(
            "alt-shift-right",
            DocSelectWordRight,
            Some(DOC_FIELD_CONTEXT),
        ),
        KeyBinding::new("alt-backspace", DocWordBackspace, Some(DOC_FIELD_CONTEXT)),
        KeyBinding::new("cmd-c", DocCopy, Some(DOC_FIELD_CONTEXT)),
        KeyBinding::new("cmd-x", DocCut, Some(DOC_FIELD_CONTEXT)),
        KeyBinding::new("cmd-v", DocPaste, Some(DOC_FIELD_CONTEXT)),
        // The Documents view: shortcuts that need no block open, and the ones the field's own
        // bindings would otherwise take (the field hands those back to the view).
        KeyBinding::new("ctrl-a", DocSelectAll, Some(DOCS_VIEW_CONTEXT)),
        KeyBinding::new("cmd-a", DocSelectAll, Some(DOCS_VIEW_CONTEXT)),
        KeyBinding::new("ctrl-z", DocUndo, Some(DOCS_VIEW_CONTEXT)),
        KeyBinding::new("cmd-z", DocUndo, Some(DOCS_VIEW_CONTEXT)),
        KeyBinding::new("ctrl-y", DocRedo, Some(DOCS_VIEW_CONTEXT)),
        KeyBinding::new("cmd-y", DocRedo, Some(DOCS_VIEW_CONTEXT)),
        KeyBinding::new("ctrl-shift-z", DocRedo, Some(DOCS_VIEW_CONTEXT)),
        KeyBinding::new("cmd-shift-z", DocRedo, Some(DOCS_VIEW_CONTEXT)),
        KeyBinding::new("ctrl-f", FindInDoc, Some(DOCS_VIEW_CONTEXT)),
        KeyBinding::new("cmd-f", FindInDoc, Some(DOCS_VIEW_CONTEXT)),
        KeyBinding::new("ctrl-h", ReplaceInDoc, Some(DOCS_VIEW_CONTEXT)),
        KeyBinding::new("cmd-shift-h", ReplaceInDoc, Some(DOCS_VIEW_CONTEXT)),
        KeyBinding::new("ctrl-shift-c", ToggleStats, Some(DOCS_VIEW_CONTEXT)),
        KeyBinding::new("cmd-shift-c", ToggleStats, Some(DOCS_VIEW_CONTEXT)),
        KeyBinding::new("ctrl-shift-l", AlignLeft, Some(DOCS_VIEW_CONTEXT)),
        KeyBinding::new("cmd-shift-l", AlignLeft, Some(DOCS_VIEW_CONTEXT)),
        KeyBinding::new("ctrl-shift-e", AlignCenter, Some(DOCS_VIEW_CONTEXT)),
        KeyBinding::new("cmd-shift-e", AlignCenter, Some(DOCS_VIEW_CONTEXT)),
        KeyBinding::new("ctrl-shift-r", AlignRight, Some(DOCS_VIEW_CONTEXT)),
        KeyBinding::new("cmd-shift-r", AlignRight, Some(DOCS_VIEW_CONTEXT)),
        KeyBinding::new("ctrl-shift-j", AlignJustify, Some(DOCS_VIEW_CONTEXT)),
        KeyBinding::new("cmd-shift-j", AlignJustify, Some(DOCS_VIEW_CONTEXT)),
        KeyBinding::new("ctrl-a", CanvasSelectAll, Some("CanvasWorkspace")),
        KeyBinding::new("cmd-a", CanvasSelectAll, Some("CanvasWorkspace")),
        KeyBinding::new("ctrl-c", CanvasCopy, Some("CanvasWorkspace")),
        KeyBinding::new("cmd-c", CanvasCopy, Some("CanvasWorkspace")),
        KeyBinding::new("ctrl-v", CanvasPaste, Some("CanvasWorkspace")),
        KeyBinding::new("cmd-v", CanvasPaste, Some("CanvasWorkspace")),
        KeyBinding::new("ctrl-d", CanvasDuplicate, Some("CanvasWorkspace")),
        KeyBinding::new("cmd-d", CanvasDuplicate, Some("CanvasWorkspace")),
        KeyBinding::new("shift-a", CanvasWrapStack, Some("CanvasWorkspace")),
        KeyBinding::new("ctrl-g", CanvasGroup, Some("CanvasWorkspace")),
        KeyBinding::new("cmd-g", CanvasGroup, Some("CanvasWorkspace")),
        KeyBinding::new("ctrl-shift-g", CanvasUngroup, Some("CanvasWorkspace")),
        KeyBinding::new("cmd-shift-g", CanvasUngroup, Some("CanvasWorkspace")),
        KeyBinding::new("ctrl-alt-k", CanvasCreateComponent, Some("CanvasWorkspace")),
        KeyBinding::new("cmd-alt-k", CanvasCreateComponent, Some("CanvasWorkspace")),
        KeyBinding::new("ctrl-shift-h", CanvasToggleHidden, Some("CanvasWorkspace")),
        KeyBinding::new("cmd-shift-h", CanvasToggleHidden, Some("CanvasWorkspace")),
        KeyBinding::new("ctrl-shift-l", CanvasToggleLocked, Some("CanvasWorkspace")),
        KeyBinding::new("cmd-shift-l", CanvasToggleLocked, Some("CanvasWorkspace")),
        KeyBinding::new("ctrl-alt-enter", PresentFrames, Some("CanvasWorkspace")),
        KeyBinding::new("cmd-alt-enter", PresentFrames, Some("CanvasWorkspace")),
        KeyBinding::new("delete", DeleteSelection, Some("CanvasWorkspace")),
        KeyBinding::new("backspace", DeleteSelection, Some("CanvasWorkspace")),
        KeyBinding::new("left", NudgeLeft, Some("CanvasWorkspace")),
        KeyBinding::new("right", NudgeRight, Some("CanvasWorkspace")),
        KeyBinding::new("up", NudgeUp, Some("CanvasWorkspace")),
        KeyBinding::new("down", NudgeDown, Some("CanvasWorkspace")),
        KeyBinding::new("shift-left", NudgeLeftBig, Some("CanvasWorkspace")),
        KeyBinding::new("shift-right", NudgeRightBig, Some("CanvasWorkspace")),
        KeyBinding::new("shift-up", NudgeUpBig, Some("CanvasWorkspace")),
        KeyBinding::new("shift-down", NudgeDownBig, Some("CanvasWorkspace")),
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
    /// The surface to show once the last active project is open again.
    pub restore_surface: Option<Surface>,
    pub initial_theme_override: Option<ThemePreference>,
    pub bench_zoom_steps: Option<usize>,
    pub bench_out: Option<PathBuf>,
    /// Where to ask for the latest release; None never asks.
    pub update_url: Option<String>,
    /// Set when this copy can replace itself; else the Update button opens the download page.
    pub self_update: Option<SelfUpdate>,
    /// The `cboard` command this app came with, and where to install it.
    pub cli_tool: Option<cli_tool::Places>,
    /// How the daily database copy of the embedded server is doing.
    pub copies: Option<CopyStatus>,
    /// Said when the window opens after a copy of the database was restored.
    pub restored: Option<String>,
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
            restore_surface: None,
            initial_theme_override: None,
            bench_zoom_steps: None,
            bench_out: None,
            update_url: None,
            self_update: None,
            cli_tool: None,
            copies: None,
            restored: None,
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
    ShareMembers {
        project_id: String,
        gen: u64,
        result: Result<(Option<String>, Vec<crate::api::Member>), String>,
    },
    ShareVisibility {
        project_id: String,
        gen: u64,
        result: Result<String, String>,
    },
    ShareSync {
        project_id: String,
        gen: u64,
        result: Result<crate::api::SyncInfo, String>,
    },
    ShareRelayUpdated {
        project_id: String,
        gen: u64,
        result: Result<crate::api::SyncInfo, String>,
    },
    ShareRelayRevoked {
        project_id: String,
        gen: u64,
        result: Result<crate::api::RevokeReply, String>,
    },
    ProjectJoined(Result<String, String>),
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
        deleted_page: Option<String>,
        result: Result<(), String>,
    },
    SceneOpsCompleted {
        write_id: u64,
        project_id: String,
        page_id: String,
        ops: Vec<SceneOp>,
        kind: WriteKind,
        optimistically_applied: bool,
        result: Result<SceneOpsReply, String>,
    },
}

enum WriteKind {
    Normal {
        pending: Option<Pending>,
        nudge_group: Option<u64>,
        enter_inline_text: bool,
        select_created: bool,
    },
    Undo {
        replay: Replay,
    },
    Redo {
        replay: Replay,
    },
}

struct QueuedSceneWrite {
    project_id: String,
    page_id: String,
    ops: Vec<SceneOp>,
    kind: WriteKind,
    optimistically_applied: bool,
    built: Option<BuiltScene>,
}

/// An optimistic scene with the one it was built from. When the latter is still the confirmed
/// scene at the reply, the former is the new one: such a write creates nothing.
type BuiltScene = (Arc<DesignScene>, Arc<DesignScene>);

/// How long a closing window waits for its last writes before it asks.
const CLOSE_WAIT: Duration = Duration::from_secs(5);
const COPIES_POLL: Duration = Duration::from_secs(10);
const CLOSE_POLL: Duration = Duration::from_millis(25);
/// How long writes may take when the system ends the app; Windows allows it about five seconds.
const EXIT_WAIT: Duration = Duration::from_secs(1);

/// Where a switch that would drop typed text goes.
enum LeaveTo {
    Project(String),
    Home,
    Page(String),
}

pub struct CboardApp {
    focus_handle: FocusHandle,
    connect_live: bool,
    prefs: AppPrefs,
    /// The custom ink of Notebooks and of Annotate.
    ink_session: InkSession,
    annotate_ink_session: InkSession,
    prefs_path: Option<PathBuf>,
    updater: Entity<Updater>,
    cli_keeper: Option<Entity<Keeper>>,
    theme_pref: ThemePreference,
    theme_mode: AppThemeMode,
    surface: Surface,
    server_url: String,
    embedded_server: bool,
    data_dir: Option<PathBuf>,
    copies: Option<CopyStatus>,
    /// The last copy and error last drawn.
    copies_seen: (Option<Timestamp>, Option<String>),
    api: Option<Arc<ApiClient>>,
    event_tx: mpsc::UnboundedSender<AppEvent>,

    projects: Vec<ProjectEntry>,
    projects_loading: bool,
    projects_spin_started: Option<Instant>,
    projects_spin_gen: u64,
    /// A project file is being imported.
    importing: bool,
    projects_spin_stop_task: Option<Task<()>>,
    projects_error: Option<String>,
    project_scope: ProjectScope,
    graph: Option<Entity<GraphView>>,
    docs: Option<Entity<DocsView>>,
    notebooks: Option<Entity<NotebooksView>>,
    /// The Documents tab's own typed documents ("My documents"), next to the workspace files.
    user_docs: Option<Entity<NotebooksView>>,
    /// Document views that were left with a write still running.
    leaving_docs: Vec<WeakEntity<NotebooksView>>,
    /// The list the Documents tab shows.
    docs_tab: DocsTab,
    agent_docs: Option<Entity<AgentDocsView>>,
    /// A notebook (false) or document (true) to create once its view exists.
    pending_create: Option<bool>,
    /// An export chosen in the palette, for its tab once that can read what is exported.
    pending_export: Option<CommandKind>,
    user_doc_selection: NotebookSelection,
    /// The open notebook and page, kept here so they survive leaving the Notebooks surface.
    notebook_selection: NotebookSelection,
    /// A scene every new Notebooks view starts from when there is no server (tests).
    notebooks_seed: Option<cboard_notes::model::SceneResponse>,
    jump: Option<String>,
    open_doc_path: Option<String>,
    search_input: Entity<InputState>,
    pending_restore_project: Option<String>,
    restore_surface: Option<Surface>,

    active_project_id: Option<String>,
    active_page_id: Option<String>,
    pages: Vec<DesignPage>,
    scene: Option<Arc<DesignScene>>,
    confirmed_scene: Option<Arc<DesignScene>>,
    selected_layers: Vec<String>,
    camera: Rc<Cell<Camera>>,
    left_rail: Entity<LeftRailView>,
    viewport: Entity<CanvasViewportView>,
    inspector: Entity<InspectorView>,
    color_picker: Entity<ColorPickerView>,
    color_picker_target: Option<(String, ColorTarget)>,
    undo_histories: HashMap<String, UndoHistory>,
    nudge_group: Option<(String, Vec<String>, Instant, u64)>,
    open_undo_group: Option<(String, u64)>,
    next_nudge_group_id: u64,
    write_queue: VecDeque<QueuedSceneWrite>,
    in_flight_write: Option<u64>,
    in_flight_write_target: Option<(String, String)>,
    /// Whether the write in flight creates layers. Those are not on the canvas until it is saved.
    in_flight_creates: bool,
    /// Whether it also puts existing layers in a new one, which changes what their x and y mean.
    in_flight_regroups: bool,
    in_flight_built: Option<BuiltScene>,
    next_write_id: u64,
    pending_ws_refetch: bool,
    /// The newest revision a change message named that `seen` may not cover (#453).
    pending_changed: Option<u64>,
    /// The scene's revision that `confirmed_scene` covers, when known.
    seen: Option<u64>,
    /// A main component to select once the page it is on has loaded.
    pending_main: Option<String>,
    /// A page and layer asked for that the scene, not read yet, may bring.
    pending_place: Option<(String, Option<String>)>,
    /// The note to open once its view exists (the next render).
    pending_note: Option<Destination>,
    next_client_seq: u64,
    canvas_clipboard: Option<CanvasClipboard>,
    conn: ConnState,
    ws_generation: u64,
    scene_generation: u64,
    /// Generation of the scene read in flight. A change that arrives during it waits for it.
    scene_read: Option<u64>,
    /// Scene reads started.
    #[cfg(test)]
    scene_reads: usize,

    sidebar: SidebarState,
    sidebar_drag: Option<SidebarDrag>,
    presenting: Option<present::Presentation>,
    narrow: crate::narrow::Panels,
    sheet: Option<crate::sheet::Sheet<phone::PhoneSheet>>,
    phone_canvas: phone_canvas::PhoneCanvas,
    /// Where Settings goes back to.
    before_settings: Surface,
    #[cfg(any(test, feature = "test-seams"))]
    insets_for_test: Option<gpui_kit::WindowInsets>,

    palette_open: bool,
    palette_input: Entity<InputState>,
    palette_scroll: ScrollHandle,
    palette_query: String,
    palette_index: usize,
    palette_search: search::PaletteSearch,
    saved_graph_state: Option<SavedGraphState>,

    modal: Option<AppModal>,
    restore_dialog: Option<restore::RestoreDialog>,
    modal_input: Entity<InputState>,
    modal_busy: bool,
    modal_error: Option<String>,
    pending_modal_input_init: Option<String>,
    pending_root_focus: bool,

    settings_section: SettingsSection,
    /// On a phone: the page of `settings_section` is open, not the list.
    settings_page_open: bool,
    settings_scroll: ScrollHandle,
    server_healthy: Option<bool>,
    session_name: String,
    project_role: Option<String>,
    workspace_root: Option<Option<String>>,
    workspace_loading: bool,
    workspace_editing: bool,
    workspace_error: Option<String>,
    workspace_input: Entity<InputState>,
    mcp_copied: bool,
    toasts: Vec<Toast>,
    share: Option<ShareState>,
    share_gen: u64,
    share_relay_gen: u64,
    share_auto_relay_url: Option<String>,
    share_relay_url_input: Entity<InputState>,
    share_relay_admin_input: Entity<InputState>,
    pending_share_relay_url_init: Option<String>,
    pending_share_relay_admin_clear: bool,
    next_toast_id: u64,
    /// The session's principal id; Home's Owned and Shared filters compare it with project owners.
    session_principal: String,
    /// A scene write was refused (read-only or no permission); cleared by the next accepted write.
    edit_refused: bool,

    left_rail_renders: Rc<Cell<usize>>,

    presence: presence_glue::PresenceState,

    /// The window was asked to close and waits for the last writes, or for the user's answer.
    closing: bool,
    window: AnyWindowHandle,
    /// The user is being asked whether to leave a project that does not take what they typed.
    asking_to_leave: bool,
    /// How many failed writes the UI has dealt with; a closing window asks about any after these.
    failures_seen: usize,

    _subscriptions: Vec<Subscription>,
}

impl Focusable for CboardApp {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

/// Whether a write puts existing layers in one that it creates.
fn regroups(ops: &[SceneOp]) -> bool {
    ops.iter().any(|op| matches!(op, SceneOp::Create { .. }))
        && ops.iter().any(|op| matches!(op, SceneOp::Move { .. }))
}

fn places_layers(op: &SceneOp) -> bool {
    match op {
        SceneOp::Move { .. } => true,
        SceneOp::SetMeta { key, .. } => ["x", "y", "w", "h"].contains(&key.as_str()),
        _ => false,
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
        let share_relay_url_input = new_share_relay_url_input(window, cx);
        let share_relay_admin_input = new_share_relay_admin_input(window, cx);

        let sub_search = cx.subscribe(&search_input, |_, _, event: &InputEvent, cx| {
            if matches!(event, InputEvent::Change) {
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
                        this.palette_scroll.scroll_to_item(0);
                        this.search_palette(cx);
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
        let sub_share_url =
            cx.subscribe(&share_relay_url_input, |this, _, event: &InputEvent, cx| {
                if matches!(event, InputEvent::Change) {
                    if let Some(st) = this.share.as_mut() {
                        if st.relay_error.take().is_some() {
                            cx.notify();
                        }
                    }
                }
            });
        let sub_share_admin = cx.subscribe(
            &share_relay_admin_input,
            |this, _, event: &InputEvent, cx| {
                if matches!(event, InputEvent::Change) {
                    if let Some(st) = this.share.as_mut() {
                        if st.relay_error.take().is_some() {
                            cx.notify();
                        }
                    }
                }
            },
        );

        let sub_appearance = cx.observe_window_appearance(window, |this, window, cx| {
            if this.theme_pref == ThemePreference::System {
                this.apply_resolved_theme(Some(window), cx);
            }
        });

        // Alt let go in another window is never reported here.
        let sub_active = cx.observe_window_activation(window, |this, window, cx| {
            if !window.is_window_active() {
                this.viewport.update(cx, |vp, cx| vp.set_alt(false, cx));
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

        let updater = Updater::shared(
            config.update_url.clone(),
            config.self_update.clone(),
            prefs.check_for_updates,
            cx,
        );
        let sub_updater = cx.observe(&updater, |_, _, cx| cx.notify());

        let cli_keeper = Keeper::shared(config.cli_tool.clone(), prefs.cli_tool.clone(), cx);
        let sub_keeper = cli_keeper.as_ref().map(|keeper| {
            cx.observe(keeper, |this, _, cx| {
                this.remember_cli_tool(cx);
                cx.notify();
            })
        });

        crate::touch_input::set_draw_with_finger(cx, prefs.draw_with_finger);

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
        let left_rail = cx.new(move |_| LeftRailView::new(theme_mode, rail_renders));
        let vp_focus = focus_handle.clone();
        let vp_cam = Rc::clone(&camera);
        let vp_bench = bench.clone();
        let vp_renders = Rc::clone(&left_rail_renders);
        let app_weak_for_vp = cx.entity().downgrade();
        let viewport = cx.new(|cx| {
            CanvasViewportView::new(
                app_weak_for_vp,
                vp_focus,
                theme_mode,
                vp_cam,
                vp_bench,
                vp_renders,
                window,
                cx,
            )
        });
        let inspector = cx.new(|cx| InspectorView::new(theme_mode, window, cx));
        let color_picker = cx.new(|cx| ColorPickerView::new(theme_mode, window, cx));

        let sub_rail = cx.subscribe(&left_rail, |this, _, ev: &LeftRailEvent, cx| {
            this.handle_rail_event(ev.clone(), cx);
        });

        let sub_viewport = cx.subscribe(&viewport, |this, _, ev: &CanvasViewportEvent, cx| {
            this.handle_viewport_event(ev.clone(), cx);
        });

        let sub_inspector = cx.subscribe(&inspector, |this, _, ev: &InspectorEvent, cx| match ev {
            InspectorEvent::CommitField {
                node_id,
                field,
                raw,
            } => {
                this.commit_inspector_field(node_id, *field, raw, cx);
            }
            InspectorEvent::OpenColorPicker {
                node_id,
                target,
                current,
            } => {
                this.open_color_picker(node_id.clone(), *target, current.as_deref(), cx);
            }
            InspectorEvent::ClearColor { node_id, target } => {
                this.clear_layer_color(node_id, *target, cx);
            }
            InspectorEvent::ToggleHidden { node_id } => {
                let ids = [node_id.clone()];
                this.toggle_layer_flag(&ids, crate::scene::Flag::Hidden, cx);
            }
            InspectorEvent::Component(action) => {
                this.run_component_action(action.clone(), cx);
            }
            InspectorEvent::CopyCss => {
                this.copy_layer_css(cx);
            }
            InspectorEvent::ToggleColumns { node_id } => {
                this.toggle_frame_columns(node_id, cx);
            }
            InspectorEvent::ToggleGrid { node_id } => {
                this.toggle_frame_grid(node_id, cx);
            }
            InspectorEvent::SetFrameSize { node_id, w, h } => {
                this.set_frame_size(node_id, *w, *h, cx);
            }
            InspectorEvent::Style {
                node_id,
                slot,
                action,
            } => {
                this.commit_style(node_id, *slot, action, cx);
            }
            InspectorEvent::DeleteSelection => {
                this.delete_selected_layers(cx);
            }
            InspectorEvent::SetLink { node_id, target } => {
                this.set_layer_link(node_id, target.as_deref(), cx);
            }
            InspectorEvent::SetLayout {
                node_id,
                key,
                value,
            } => {
                this.set_layer_layout(node_id, key, value.clone(), cx);
            }
            InspectorEvent::ShowFrame { id } => {
                this.zoom_to_layer_from_rail(id, cx);
            }
        });

        let sub_picker = cx.subscribe(&color_picker, |this, _, ev: &ColorPickerEvent, cx| {
            this.handle_color_picker_event(ev, cx);
        });

        let weak = cx.entity().downgrade();
        window.on_window_should_close(cx, move |window, cx| {
            weak.update(cx, |app, cx| app.request_close(window, cx))
                .unwrap_or(true)
        });

        let sidebar = prefs.sidebar_state();
        let presence = presence_glue::PresenceState::new(&viewport, theme_mode, cx);

        let mut app = Self {
            presence,
            focus_handle,
            connect_live,
            prefs,
            ink_session: InkSession::default(),
            annotate_ink_session: InkSession::default(),
            prefs_path: config.prefs_path,
            updater,
            cli_keeper,
            theme_pref,
            theme_mode,
            surface: initial_surface,
            server_url: config.server_url,
            embedded_server: config.embedded_server,
            data_dir: config.data_dir,
            copies: config.copies,
            copies_seen: (None, None),
            api,
            event_tx,
            projects: Vec::new(),
            projects_loading: false,
            projects_spin_started: None,
            projects_spin_gen: 0,
            importing: false,
            projects_spin_stop_task: None,
            projects_error: None,
            project_scope: ProjectScope::All,
            graph: None,
            docs: None,
            notebooks: None,
            user_docs: None,
            leaving_docs: Vec::new(),
            // Documents opens on the user's own documents; the Workspace tab is one click away.
            docs_tab: DocsTab::Mine,
            agent_docs: None,
            pending_create: None,
            pending_export: None,
            user_doc_selection: NotebookSelection::default(),
            notebook_selection: NotebookSelection::default(),
            notebooks_seed: None,
            jump: None,
            open_doc_path: None,
            search_input,
            pending_restore_project,
            restore_surface: config.restore_surface,
            active_project_id: initial_project.clone(),
            active_page_id: None,
            pages: Vec::new(),
            scene: None,
            confirmed_scene: None,
            selected_layers: Vec::new(),
            camera,
            left_rail,
            viewport,
            inspector,
            color_picker,
            color_picker_target: None,
            undo_histories: HashMap::new(),
            nudge_group: None,
            open_undo_group: None,
            next_nudge_group_id: 0,
            write_queue: VecDeque::new(),
            in_flight_write: None,
            in_flight_write_target: None,
            in_flight_creates: false,
            in_flight_regroups: false,
            in_flight_built: None,
            next_write_id: 0,
            pending_ws_refetch: false,
            pending_changed: None,
            seen: None,
            pending_main: None,
            pending_place: None,
            pending_note: None,
            next_client_seq: 0,
            canvas_clipboard: None,
            conn: if connect_live {
                ConnState::Connecting
            } else {
                ConnState::Offline
            },
            ws_generation: 0,
            scene_generation: 0,
            scene_read: None,
            #[cfg(test)]
            scene_reads: 0,
            sidebar,
            sidebar_drag: None,
            presenting: None,
            narrow: Default::default(),
            phone_canvas: Default::default(),
            sheet: None,
            before_settings: Surface::Home,
            #[cfg(any(test, feature = "test-seams"))]
            insets_for_test: None,
            palette_open: false,
            palette_input,
            palette_scroll: ScrollHandle::new(),
            palette_query: String::new(),
            palette_index: 0,
            palette_search: Default::default(),
            saved_graph_state: None,
            modal: None,
            restore_dialog: None,
            modal_input,
            modal_busy: false,
            modal_error: None,
            pending_modal_input_init: None,
            pending_root_focus: false,
            settings_section: SettingsSection::General,
            settings_page_open: false,
            settings_scroll: ScrollHandle::new(),
            server_healthy: None,
            session_name: "You".to_owned(),
            project_role: None,
            workspace_root: None,
            workspace_loading: false,
            workspace_editing: false,
            workspace_error: None,
            workspace_input,
            mcp_copied: false,
            toasts: Vec::new(),
            share: None,
            share_gen: 0,
            share_relay_gen: 0,
            share_auto_relay_url: None,
            share_relay_url_input,
            share_relay_admin_input,
            pending_share_relay_url_init: None,
            pending_share_relay_admin_clear: false,
            next_toast_id: 0,
            session_principal: String::new(),
            edit_refused: false,
            left_rail_renders,
            closing: false,
            window: window.window_handle(),
            asking_to_leave: false,
            failures_seen: 0,
            _subscriptions: vec![
                sub_search,
                sub_palette,
                sub_modal,
                sub_ws,
                sub_share_url,
                sub_share_admin,
                sub_appearance,
                sub_bounds,
                sub_active,
                sub_rail,
                sub_viewport,
                sub_inspector,
                sub_picker,
                sub_updater,
            ],
        };
        app._subscriptions.extend(sub_keeper);
        // It may have finished while there was no window.
        app.remember_cli_tool(cx);
        app.watch_copies(cx);
        if let Some(message) = config.restored {
            app.toast(ToastKind::Success, message, cx);
        }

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
                    app.maybe_flush_ws_refetch(cx);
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
            self.sync_editable_state(cx);
            self.apply_scene_response(&pid, None, resp, true, cx);
        }
        cx.notify();
    }

    /// Writes what My documents has not saved yet, before its view goes away.
    /// A write still in flight keeps the view alive until it lands, so edits made meanwhile are
    /// sent by its follow-up write.
    fn flush_user_docs(&mut self, cx: &mut Context<Self>) {
        let Some(view) = self.user_docs.clone() else {
            return;
        };
        view.update(cx, |v, cx| v.commit_all(cx));
        if view.read(cx).unsaved() {
            self.leaving_docs.retain(|v| v.upgrade().is_some());
            self.leaving_docs.push(view.downgrade());
            cx.spawn(async move |_, cx| {
                // shortcut: gives up after a minute; a server that never answers loses the edits.
                for _ in 0..300 {
                    cx.background_executor()
                        .timer(std::time::Duration::from_millis(200))
                        .await;
                    if !view.read_with(cx, |v, _| v.unsaved()) {
                        break;
                    }
                }
            })
            .detach();
        }
    }

    /// Whether the window may close now. If something is not saved yet, saves it and closes the
    /// window when that is done; asks the user when a save fails or takes too long.
    pub fn request_close(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if self.closing {
            return false;
        }
        self.note_failures(cx);
        self.commit_unsaved(cx);
        // In this order: a write counts as failed before it stops counting as in flight.
        if !self.unsaved(cx) && !self.lost_work(cx) {
            return true;
        }
        self.closing = true;
        cx.spawn_in(window, async move |this, cx| {
            let mut waited = Duration::ZERO;
            let saved = loop {
                cx.background_executor().timer(CLOSE_POLL).await;
                waited += CLOSE_POLL;
                let Ok((busy, lost)) = this.update(cx, |app, cx| {
                    if !app.unsaved(cx) {
                        // Typed while the earlier edits were being written.
                        app.commit_unsaved(cx);
                    }
                    (app.unsaved(cx), app.lost_work(cx))
                }) else {
                    return;
                };
                if lost || waited >= CLOSE_WAIT {
                    break false;
                }
                if !busy {
                    break true;
                }
            };
            let close = saved || {
                let Ok(answer) = cx.update(|window, cx| {
                    window.prompt(
                        PromptLevel::Warning,
                        "Some changes are not saved",
                        Some("cboard could not save your last changes. If you close now, they may be lost."),
                        &[
                            PromptButton::cancel("Keep open"),
                            PromptButton::new("Close anyway"),
                        ],
                        cx,
                    )
                }) else {
                    return;
                };
                answer.await == Ok(1)
            };
            let _ = this.update_in(cx, |app, window, cx| {
                app.closing = false;
                if close {
                    window.remove_window();
                } else {
                    lifecycle::quit_cancelled(cx);
                }
            });
        })
        .detach();
        false
    }

    /// Sends what is typed and not saved yet, on every surface.
    fn commit_unsaved(&mut self, cx: &mut Context<Self>) {
        for view in [self.notebooks.clone(), self.user_docs.clone()]
            .into_iter()
            .flatten()
        {
            view.update(cx, |v, cx| v.commit_all(cx));
        }
        self.flush_pending_canvas_edits(cx);
    }

    /// The system ends the app now: sends what is typed and gives the server a moment to take it.
    pub fn save_before_exit(&mut self, cx: &mut Context<Self>) {
        self.commit_unsaved(cx);
        for view in self.notes_views().collect::<Vec<_>>() {
            view.update(cx, |v, cx| v.save_before_exit(cx));
        }
        let deadline = Instant::now() + EXIT_WAIT;
        while self.api.as_ref().is_some_and(|a| a.writes_in_flight() > 0)
            && Instant::now() < deadline
        {
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    /// The window was asked to close and is still saving or asking.
    pub fn is_closing(&self) -> bool {
        self.closing
    }

    /// Where a window opened later should start.
    pub fn place(&self) -> Place {
        Place {
            prefs: self.prefs.clone(),
            project: self.active_project_id.clone(),
            surface: self.surface,
        }
    }

    pub(crate) fn set_check_for_updates(&mut self, on: bool, cx: &mut Context<Self>) {
        self.prefs.check_for_updates = on;
        self.persist_prefs();
        self.updater.update(cx, |u, cx| u.set_auto(on, cx));
        cx.notify();
    }

    /// Saves which `cboard` command to keep up to date, as the keeper has it.
    fn remember_cli_tool(&mut self, cx: &App) {
        if let Some(keeper) = &self.cli_keeper {
            let kept = keeper.read(cx).kept();
            if self.prefs.cli_tool.as_deref() != kept {
                self.prefs.cli_tool = kept.map(Path::to_owned);
                self.persist_prefs();
            }
        }
    }

    pub(crate) fn set_cli_tool(&mut self, on: bool, cx: &mut Context<Self>) {
        if let Some(keeper) = &self.cli_keeper {
            keeper.update(cx, |k, cx| k.set_on(on, cx));
            self.remember_cli_tool(cx);
        }
    }

    pub fn set_draw_with_finger(&mut self, on: bool, cx: &mut Context<Self>) {
        self.prefs.draw_with_finger = on;
        crate::touch_input::set_draw_with_finger(cx, on);
        self.persist_prefs();
        cx.notify();
    }

    pub fn set_close_to_tray(&mut self, on: bool, cx: &mut Context<Self>) {
        self.prefs.close_to_tray = on;
        self.persist_prefs();
        cx.notify();
    }

    /// Stops a switch that would drop text the project does not take now, and asks the user about
    /// it. The switch happens after that if they want it.
    fn ask_before_leaving(&mut self, refused: bool, to: LeaveTo, cx: &mut Context<Self>) -> bool {
        if !refused || self.active_project_id.is_none() {
            return false;
        }
        if self.asking_to_leave {
            return true;
        }
        self.asking_to_leave = true;
        let window = self.window;
        cx.spawn(async move |this, cx| {
            let answer = window.update(cx, |_, window, cx| {
                window.prompt(
                    PromptLevel::Warning,
                    "Some changes are not saved",
                    Some("This project takes no changes right now, so cboard cannot save what you typed. If you switch, it will be lost."),
                    &[
                        PromptButton::cancel("Stay"),
                        PromptButton::new("Switch anyway"),
                    ],
                    cx,
                )
            });
            let leave = match answer {
                Ok(answer) => answer.await == Ok(1),
                Err(_) => false,
            };
            let _ = this.update(cx, |app, cx| {
                app.asking_to_leave = false;
                if leave {
                    match to {
                        LeaveTo::Project(id) => app.open_project_now(id, None, cx),
                        LeaveTo::Home => app.switch_surface_now(Surface::Home, None, cx),
                        LeaveTo::Page(id) => app.switch_page_now(id, cx),
                    }
                } else {
                    app.pending_main = None;
                }
            });
        })
        .detach();
        true
    }

    /// Typed on the canvas or in the inspector, in a project that does not take edits now.
    fn canvas_edits_refused(&self, cx: &App) -> bool {
        !self.is_canvas_editable()
            && (self.viewport.read(cx).has_unsaved_text(cx)
                || self.inspector.read(cx).has_unsaved_fields())
    }

    /// The same, on any surface.
    fn edits_refused(&self, cx: &App) -> bool {
        self.canvas_edits_refused(cx) || self.notes_views().any(|v| v.read(cx).edits_refused(cx))
    }

    /// Notebooks, My documents, and documents left while a write was on its way.
    fn notes_views(&self) -> impl Iterator<Item = Entity<NotebooksView>> + '_ {
        [&self.notebooks, &self.user_docs]
            .into_iter()
            .flatten()
            .cloned()
            .chain(self.leaving_docs.iter().filter_map(|v| v.upgrade()))
    }

    /// Something will not be saved by waiting for it.
    fn lost_work(&self, cx: &App) -> bool {
        self.failed_writes() != self.failures_seen || self.edits_refused(cx)
    }

    /// With nothing pending, every failure so far has reached the UI. While something is, the
    /// newest one may not have: the network thread counts it first.
    fn note_failures(&mut self, cx: &App) {
        if !self.closing && !self.unsaved(cx) {
            self.failures_seen = self.failed_writes();
        }
    }

    fn unsaved(&self, cx: &App) -> bool {
        self.is_write_pending()
            || self.edits_refused(cx)
            || self.api.as_ref().is_some_and(|a| a.writes_in_flight() > 0)
            || self.notes_views().any(|v| v.read(cx).unsaved())
    }

    fn failed_writes(&self) -> usize {
        self.api.as_ref().map_or(0, |a| a.failed_writes())
    }

    /// Starts the next Notebooks view from `scene` instead of a server read (tests).
    pub fn seed_notebooks_for_test(
        &mut self,
        scene: cboard_notes::model::SceneResponse,
        cx: &mut Context<Self>,
    ) {
        self.notebooks = None;
        self.notebooks_seed = Some(scene);
        cx.notify();
    }

    /// Puts the Workspace reader on `open` with a body and pointer counts, without a server
    /// read (tests).
    #[doc(hidden)]
    pub fn seed_docs_for_test(
        &mut self,
        docs: &[(&str, &str)],
        open: &str,
        body: &str,
        pointers: &[(&str, usize)],
        cx: &mut Context<Self>,
    ) {
        // The app has no server in tests, so the reader is built here instead of in render.
        let view = self.docs.get_or_insert_with(|| {
            cx.new(|_| {
                let api = Arc::new(ApiClient::new("http://127.0.0.1:1").expect("client"));
                DocsView::new_unloaded(api, "test".into())
            })
        });
        let view = view.clone();
        view.update(cx, |d, cx| d.seed_for_test(docs, open, body, pointers, cx));
    }

    /// The inbound pointer count of the file open in the Workspace reader (tests).
    #[doc(hidden)]
    pub fn docs_pointer_count_for_test(&self, cx: &gpui_kit::App) -> Option<usize> {
        self.docs.as_ref().and_then(|d| d.read(cx).pointer_count())
    }

    /// The file open in the Workspace reader (tests).
    #[doc(hidden)]
    pub fn docs_open_path_for_test(&self, cx: &gpui_kit::App) -> Option<String> {
        self.docs
            .as_ref()
            .and_then(|d| d.read(cx).selected_for_test().map(str::to_owned))
    }

    pub fn notebook_selection(&self) -> &NotebookSelection {
        &self.notebook_selection
    }

    pub fn notebooks_view(&self) -> Option<&Entity<NotebooksView>> {
        self.notebooks.as_ref()
    }

    /// The Documents tab's own list of typed documents, once "My documents" is showing.
    /// Whether the Documents tab shows the user's own documents (the default) and not the
    /// workspace files.
    pub fn docs_mine(&self) -> bool {
        self.docs_tab == DocsTab::Mine
    }

    pub fn user_docs_view(&self) -> Option<&Entity<NotebooksView>> {
        self.user_docs.as_ref()
    }

    pub fn camera(&self) -> Camera {
        self.camera.get()
    }

    pub fn viewport(&self) -> &Entity<CanvasViewportView> {
        &self.viewport
    }

    pub fn left_rail(&self) -> &Entity<LeftRailView> {
        &self.left_rail
    }

    pub fn inspector(&self) -> &Entity<InspectorView> {
        &self.inspector
    }

    pub fn color_picker(&self) -> &Entity<ColorPickerView> {
        &self.color_picker
    }

    pub fn is_color_picker_open(&self) -> bool {
        self.color_picker_target.is_some()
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
        self.selected_layers.last().map(String::as_str)
    }

    pub fn selected_layer_ids(&self) -> &[String] {
        &self.selected_layers
    }

    pub fn scene(&self) -> Option<&Arc<DesignScene>> {
        self.scene.as_ref()
    }

    pub fn can_undo(&self) -> bool {
        self.active_page_id
            .as_deref()
            .and_then(|pid| self.undo_histories.get(pid))
            .is_some_and(UndoHistory::can_undo)
    }

    pub fn can_redo(&self) -> bool {
        self.active_page_id
            .as_deref()
            .and_then(|pid| self.undo_histories.get(pid))
            .is_some_and(UndoHistory::can_redo)
    }

    pub fn is_canvas_editable(&self) -> bool {
        !matches!(self.conn, ConnState::ReadOnly | ConnState::Offline)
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

    /// Gives a new notebooks view the saved ink sizes and saves the ones changed in it. Once per
    /// view: on every render it would overwrite a slider being dragged.
    /// `sizes` picks the prefs this view owns: Notebooks and Annotate each have their own.
    fn give_ink_presets(
        &mut self,
        view: &Entity<NotebooksView>,
        sizes: fn(&mut AppPrefs) -> &mut InkPresets,
        session: fn(&mut Self) -> &mut InkSession,
        cx: &mut Context<Self>,
    ) {
        let left = session(self).clone();
        view.update(cx, |v, cx| v.set_ink_session(left, cx));
        cx.subscribe(view, move |this, _, ev: &InkSessionChanged, _| {
            *session(this) = ev.0.clone();
        })
        .detach();
        let saved = *sizes(&mut self.prefs);
        view.update(cx, |v, cx| v.set_ink_presets(saved, cx));
        cx.subscribe(view, move |this, _, ev: &InkPresetsChanged, _| {
            *sizes(&mut this.prefs) = ev.0;
            this.persist_prefs();
        })
        .detach();
    }

    pub fn updater(&self) -> &Entity<Updater> {
        &self.updater
    }

    fn persist_prefs(&self) {
        let Some(path) = &self.prefs_path else {
            return;
        };
        if let Err(e) = save_prefs(path, &self.prefs) {
            cboard_core::log_error!("cboard-desktop-gpui: failed to save prefs: {e}");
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
        self.inspector
            .update(cx, |insp, cx| insp.set_theme_mode(mode, cx));
        self.color_picker
            .update(cx, |cp, cx| cp.set_theme_mode(mode, cx));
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
        self.settings_page_open = true;
        self.settings_scroll
            .scroll_to_top_of_item(section.scroll_index());
        cx.notify();
    }

    pub fn settings_scroll_offset_y(&self) -> Pixels {
        self.settings_scroll.offset().y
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
                self.finish_projects_refresh_spin(cx);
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
                        if let Some(surface) = self.restore_surface.take() {
                            self.switch_surface(surface, None, cx);
                        }
                    } else {
                        self.prefs.last_active_project = None;
                        self.persist_prefs();
                    }
                }
            }
            AppEvent::ProjectsLoaded(Err(err)) => {
                self.projects_loading = false;
                self.finish_projects_refresh_spin(cx);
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
                if self.scene_read == Some(gen) {
                    self.scene_read = None;
                }
                if gen != self.scene_generation
                    || self.active_project_id.as_deref() != Some(project_id.as_str())
                {
                    self.maybe_flush_ws_refetch(cx);
                    return;
                }
                let had_scene = self.scene.is_some();
                let pending_for_target = self.has_pending_write_for(
                    &project_id,
                    requested_root.as_deref().or(self.active_page_id.as_deref()),
                );
                if (had_scene && (self.is_write_pending() || self.viewport.read(cx).is_dragging()))
                    || pending_for_target
                {
                    self.pending_ws_refetch = true;
                    return;
                }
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
                        self.pending_main = None;
                        self.pending_place = None;
                        self.viewport.update(cx, |vp, cx| {
                            vp.set_loading(false, cx);
                            vp.set_error(Some(err), cx);
                        });
                    }
                }
                self.maybe_flush_ws_refetch(cx);
                // It parks itself again if its target is still unknown and a read is coming.
                if let Some((page, layer)) = self.pending_place.take() {
                    self.open_canvas_place(page, layer, cx);
                }
            }
            AppEvent::Ws(gen, ws_ev) => {
                if gen != self.ws_generation {
                    return;
                }
                match ws_ev {
                    WsEvent::Conn(state) => {
                        let prev = self.conn;
                        self.conn = state;
                        self.sync_editable_state(cx);
                        if prev == ConnState::Reconnecting
                            && matches!(state, ConnState::Live | ConnState::ReadOnly)
                        {
                            if let Some(graph) = &self.graph {
                                graph.update(cx, |g, cx| g.refresh(cx));
                            }
                            if let Some(notebooks) = &self.notebooks {
                                notebooks.update(cx, |n, cx| n.reconnected(cx));
                            }
                            // The server may have started again.
                            self.seen = None;
                            self.pending_ws_refetch = true;
                            self.maybe_flush_ws_refetch(cx);
                        }
                    }
                    // Cursors move often: only what they change is drawn again.
                    WsEvent::Presence(msg) => {
                        self.receive_presence(msg, cx);
                        return;
                    }
                    WsEvent::GraphChanged => {
                        if let Some(graph) = &self.graph {
                            graph.update(cx, |g, cx| g.refresh(cx));
                        }
                    }
                    WsEvent::SceneChanged(revision) => {
                        if let Some(notebooks) = &self.notebooks {
                            notebooks.update(cx, |n, cx| n.changed(revision, cx));
                        }
                        match revision {
                            Some(r) => self.pending_changed = self.pending_changed.max(Some(r)),
                            None => self.pending_ws_refetch = true,
                        }
                        self.maybe_flush_ws_refetch(cx);
                    }
                }
            }
            AppEvent::HealthChecked(res) => {
                self.server_healthy = Some(res.unwrap_or(false));
            }
            AppEvent::SessionFetched(Ok(info)) => {
                self.session_principal = info.principal_id.clone();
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
            AppEvent::ProjectJoined(res) => {
                self.modal_busy = false;
                match res {
                    Ok(pid) => {
                        self.modal = None;
                        self.modal_error = None;
                        self.pending_root_focus = true;
                        self.refresh_projects(cx);
                        self.open_project(pid, None, cx);
                    }
                    Err(e) => {
                        self.modal_error = Some(e);
                    }
                }
            }
            AppEvent::ShareMembers {
                project_id,
                gen,
                result,
            } => {
                if gen != self.share_gen {
                    return;
                }
                if let Some(st) = self.share.as_mut().filter(|st| st.project_id == project_id) {
                    match result {
                        Ok((role, members)) => {
                            st.can_change = role.as_deref() == Some("owner");
                            st.members = Some(members);
                        }
                        Err(e) => {
                            st.members = Some(Vec::new());
                            st.error = Some(e);
                        }
                    }
                    cx.notify();
                }
            }
            AppEvent::ShareSync {
                project_id,
                gen,
                result,
            } => {
                if gen != self.share_relay_gen {
                    return;
                }
                match result {
                    Ok(sync_info) => {
                        if let Some(p) = self.projects.iter_mut().find(|p| p.id == project_id) {
                            p.synced = sync_info.synced;
                        }
                        let current_input = self.share_relay_url_input.read(cx).value().to_string();
                        let untouched = self.pending_share_relay_url_init.is_some()
                            || self.share_auto_relay_url.as_deref() == Some(current_input.as_str());
                        if let Some(st) =
                            self.share.as_mut().filter(|st| st.project_id == project_id)
                        {
                            if sync_info.synced {
                                if let Some(url) = sync_info
                                    .relay_url
                                    .as_ref()
                                    .filter(|u| !u.trim().is_empty())
                                {
                                    if untouched {
                                        self.share_auto_relay_url = Some(url.clone());
                                        self.pending_share_relay_url_init = Some(url.clone());
                                    }
                                }
                            }
                            st.sync = Some(sync_info);
                            cx.notify();
                        }
                    }
                    Err(_) => {
                        if let Some(st) =
                            self.share.as_mut().filter(|st| st.project_id == project_id)
                        {
                            // A failed initial read says nothing is shared rather than leaving
                            // "Checking…", but a failed refresh must not clear an already-known
                            // synced state.
                            if st.sync.is_none() {
                                st.sync = Some(crate::api::SyncInfo::default());
                                cx.notify();
                            }
                        }
                    }
                }
            }
            AppEvent::ShareRelayUpdated {
                project_id,
                gen,
                result,
            } => {
                match result {
                    Ok(sync_info) => {
                        let relay_url = sync_info
                            .relay_url
                            .as_ref()
                            .filter(|u| !u.trim().is_empty())
                            .cloned();
                        if let Some(url) = &relay_url {
                            self.prefs.default_relay_url = Some(url.clone());
                            self.persist_prefs();
                        }
                        if let Some(p) = self.projects.iter_mut().find(|p| p.id == project_id) {
                            p.synced = sync_info.synced;
                        }
                        if gen == self.share_relay_gen {
                            if let Some(st) =
                                self.share.as_mut().filter(|st| st.project_id == project_id)
                            {
                                if st.relay_busy {
                                    if let Some(url) = relay_url {
                                        self.share_auto_relay_url = Some(url.clone());
                                        self.pending_share_relay_url_init = Some(url);
                                    }
                                }
                                st.relay_busy = false;
                                st.relay_error = None;
                                st.relay_warning = sync_info.warning.clone();
                                st.invite_copied = false;
                                st.sync = Some(sync_info);
                            }
                        }
                        self.refresh_projects(cx);
                    }
                    Err(e) => {
                        if gen == self.share_relay_gen {
                            if let Some(st) =
                                self.share.as_mut().filter(|st| st.project_id == project_id)
                            {
                                st.relay_busy = false;
                                st.relay_error = Some(e);
                            }
                            if let Some(api) = self.api.clone() {
                                let tx = self.event_tx.clone();
                                let refresh_gen = self.share_relay_gen;
                                api.clone().spawn_future(async move {
                                    let result = api.fetch_sync_status(&project_id).await;
                                    let _ = tx.send(AppEvent::ShareSync {
                                        project_id,
                                        gen: refresh_gen,
                                        result,
                                    });
                                });
                            }
                        }
                    }
                }
                cx.notify();
            }
            AppEvent::ShareRelayRevoked {
                project_id,
                gen,
                result,
            } => {
                match result {
                    Ok(reply) => {
                        if let Some(p) = self.projects.iter_mut().find(|p| p.id == project_id) {
                            p.synced = false;
                        }
                        if gen == self.share_relay_gen {
                            if let Some(st) =
                                self.share.as_mut().filter(|st| st.project_id == project_id)
                            {
                                st.relay_busy = false;
                                st.relay_error = None;
                                st.relay_warning = reply.warning;
                                st.invite_copied = false;
                                st.sync = Some(crate::api::SyncInfo::default());
                            }
                        }
                        self.refresh_projects(cx);
                    }
                    Err(e) => {
                        if gen == self.share_relay_gen {
                            if let Some(st) =
                                self.share.as_mut().filter(|st| st.project_id == project_id)
                            {
                                st.relay_busy = false;
                                st.relay_error = Some(e);
                            }
                            if let Some(api) = self.api.clone() {
                                let tx = self.event_tx.clone();
                                let refresh_gen = self.share_relay_gen;
                                api.clone().spawn_future(async move {
                                    let result = api.fetch_sync_status(&project_id).await;
                                    let _ = tx.send(AppEvent::ShareSync {
                                        project_id,
                                        gen: refresh_gen,
                                        result,
                                    });
                                });
                            }
                        }
                    }
                }
                cx.notify();
            }
            AppEvent::ShareVisibility {
                project_id,
                gen,
                result,
            } => {
                if let Ok(v) = &result {
                    if let Some(p) = self.projects.iter_mut().find(|p| p.id == project_id) {
                        p.visibility = v.clone();
                    }
                }
                if gen == self.share_gen {
                    if let Some(st) = self.share.as_mut().filter(|st| st.project_id == project_id) {
                        st.busy = false;
                        match result {
                            Ok(v) => {
                                st.public = v == "public";
                                st.error = None;
                            }
                            Err(e) => st.error = Some(e),
                        }
                    }
                }
                cx.notify();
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
                        self.toast(ToastKind::Success, "Project renamed", cx);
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
                let closes_modal = archived
                    || matches!(
                        &self.modal,
                        Some(
                            AppModal::ProjectSettings { id: mid, .. }
                                | AppModal::ArchiveProjectConfirm { id: mid, .. }
                        ) if mid == &id
                    );
                if closes_modal {
                    self.modal_busy = false;
                }
                match result {
                    Ok(()) => {
                        if let Some(p) = self.projects.iter_mut().find(|p| p.id == id) {
                            p.archived = archived;
                        }
                        if closes_modal {
                            self.modal = None;
                            self.modal_error = None;
                            self.pending_root_focus = true;
                        }
                        if archived {
                            if self.prefs.last_active_project.as_deref() == Some(id.as_str()) {
                                self.prefs.last_active_project = None;
                                self.persist_prefs();
                            }
                            if self.active_project_id.as_deref() == Some(id.as_str()) {
                                self.clear_active_project_state(cx);
                            }
                        }
                        self.toast(
                            ToastKind::Success,
                            if archived {
                                "Project archived"
                            } else {
                                "Project restored"
                            },
                            cx,
                        );
                        self.refresh_projects(cx);
                    }
                    Err(e) => {
                        if closes_modal && self.modal.is_some() {
                            self.modal_error = Some(e);
                        } else {
                            let verb = if archived { "archive" } else { "restore" };
                            self.toast(ToastKind::Error, format!("Project {verb} failed: {e}"), cx);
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
                        if self.prefs.last_active_project.as_deref() == Some(id.as_str()) {
                            self.prefs.last_active_project = None;
                            self.persist_prefs();
                        }
                        if self.active_project_id.as_deref() == Some(id.as_str()) {
                            self.clear_active_project_state(cx);
                        }
                        self.toast(ToastKind::Success, "Project deleted", cx);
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
                            self.reset_active_page_for_fetch(Some(id.clone()), cx);
                            self.fetch_scene_for(&project_id, Some(id), true, cx);
                        } else {
                            self.close_nudge_group();
                            self.close_color_picker(None, cx);
                            self.fetch_scene_for(
                                &project_id,
                                self.active_page_id.clone(),
                                true,
                                cx,
                            );
                        }
                    }
                    Err(e) => {
                        self.toast(ToastKind::Error, format!("Page create failed: {e}"), cx);
                    }
                }
            }
            AppEvent::PageMutated {
                project_id,
                next_page,
                deleted_page,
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
                            if let Some(del_id) = deleted_page {
                                self.undo_histories.remove(&del_id);
                            }
                            self.modal = None;
                            self.modal_error = None;
                            self.pending_root_focus = true;
                            self.reset_active_page_for_fetch(next_page.clone(), cx);
                            self.fetch_scene_for(&project_id, next_page, true, cx);
                        }
                        Err(e) => {
                            self.modal_error = Some(e);
                        }
                    }
                }
            }
            AppEvent::SceneOpsCompleted {
                write_id,
                project_id,
                page_id,
                ops,
                kind,
                optimistically_applied,
                result,
            } => {
                if self.in_flight_write != Some(write_id) {
                    return;
                }
                self.in_flight_write = None;
                self.in_flight_write_target = None;
                let ready = self.in_flight_built.take();
                let same_context = self.active_project_id.as_deref() == Some(project_id.as_str())
                    && self.active_page_id.as_deref() == Some(page_id.as_str());
                // Nobody else wrote since what is shown, and the server did no more with these
                // ops than `apply_ops` does: this write's revision is then seen too.
                let built = result.as_ref().ok().and_then(|reply| {
                    let proven = same_context
                        && reply.previous_revision.is_some()
                        && reply.previous_revision == self.seen
                        && self
                            .confirmed_scene
                            .as_ref()
                            .is_some_and(|c| !c.needs_read_back(&ops));
                    reply.revision.filter(|_| proven)
                });
                if built.is_some() {
                    self.seen = built;
                }
                // A read started before this write was answered may not have it: read again.
                if same_context && self.scene_read.take().is_some() {
                    self.scene_generation = self.scene_generation.wrapping_add(1);
                    self.pending_ws_refetch = true;
                }
                match result {
                    Ok(reply) => {
                        let created = created_nodes_from_reply(&reply);
                        if same_context {
                            if let Some(conf) = self.confirmed_scene.clone() {
                                let ready = ready.filter(|(base, _)| Arc::ptr_eq(base, &conf));
                                self.confirmed_scene = Some(match ready {
                                    Some((_, built)) => built,
                                    None => Arc::new(conf.apply_ops(&ops, &created)),
                                });
                            }
                        }
                        self.handle_write_success(
                            same_context,
                            &page_id,
                            &ops,
                            kind,
                            optimistically_applied,
                            &created,
                            cx,
                        );
                    }
                    Err(err) => {
                        self.handle_write_error(
                            same_context,
                            &page_id,
                            kind,
                            optimistically_applied,
                            &err,
                            cx,
                        );
                    }
                }
                self.pump_write_queue(cx);
                if !self.is_write_pending() {
                    if self.nudge_group.is_none() {
                        self.close_open_undo_group();
                    }
                    self.maybe_flush_ws_refetch(cx);
                }
            }
        }
        self.update_presence(cx);
        cx.notify();
    }

    fn reset_project_workspace_state(&mut self, cx: &mut Context<Self>) {
        if let Some(view) = self.notebooks.clone() {
            view.update(cx, |v, cx| v.commit_all(cx));
        }
        self.flush_user_docs(cx);
        self.edit_refused = false;
        self.flush_pending_canvas_edits(cx);
        self.pending_create = None;
        self.pending_export = None;
        self.pending_main = None;
        self.pending_place = None;
        self.pending_note = None;
        self.graph = None;
        self.saved_graph_state = None;
        self.docs = None;
        self.notebooks = None;
        self.user_docs = None;
        self.agent_docs = None;
        self.user_doc_selection = NotebookSelection::default();
        self.notebook_selection = NotebookSelection::default();
        self.notebooks_seed = None;
        self.jump = None;
        self.open_doc_path = None;
        self.close_nudge_group();
        self.close_open_undo_group();
        self.undo_histories.clear();
        if self.api.is_none() {
            self.write_queue.clear();
            self.in_flight_write = None;
            self.in_flight_write_target = None;
        }
        self.pending_ws_refetch = false;
        self.pending_changed = None;
        self.seen = None;
        self.scene_read = None;
        self.color_picker_target = None;
        self.active_page_id = None;
        self.pages.clear();
        self.scene = None;
        self.confirmed_scene = None;
        self.selected_layers.clear();
        self.project_role = None;
        self.workspace_root = None;
        self.workspace_error = None;
        self.workspace_editing = false;
        self.share_gen = self.share_gen.wrapping_add(1);
        self.share_relay_gen = self.share_relay_gen.wrapping_add(1);
        self.share_auto_relay_url = None;
    }

    fn leave_active_project(&mut self, clear_last_active: bool, cx: &mut Context<Self>) {
        if let Some(api) = &self.api {
            api.stop_scene_ws();
            let api_call = Arc::clone(api);
            api.spawn_future(async move {
                let _ = api_call.set_active_project(None).await;
            });
        }
        self.reset_project_workspace_state(cx);
        self.share = None;
        self.pending_share_relay_url_init = None;
        self.pending_share_relay_admin_clear = false;
        self.ws_generation = self.ws_generation.wrapping_add(1);
        self.scene_generation = self.scene_generation.wrapping_add(1);
        self.active_project_id = None;
        if clear_last_active {
            self.prefs.last_active_project = None;
            self.persist_prefs();
        }
        self.clear_workspace_panes(true, false, false, None, None, cx);
        self.update_presence(cx);
        self.conn = if self.api.is_none()
            || self.projects_error.is_some()
            || self.server_healthy == Some(false)
        {
            ConnState::Offline
        } else {
            ConnState::Live
        };
        if self.surface != Surface::Settings {
            self.surface = Surface::Home;
        }
    }

    fn clear_active_project_state(&mut self, cx: &mut Context<Self>) {
        self.leave_active_project(true, cx);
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
            let mismatched = requested_root.is_some_and(|req| req != fallback_id.as_str());
            let truncated_unscoped = requested_root.is_none() && resp.truncated;
            if (mismatched || truncated_unscoped) && self.api.is_some() {
                let active_page = self.active_page_id.clone();
                self.selected_layers.clear();
                self.left_rail.update(cx, |rail, cx| {
                    rail.set_pages(resp.design_pages, active_page, cx);
                });
                self.fetch_scene_for(project_id, Some(fallback_id.clone()), true, cx);
                return;
            }
        }
        let active_page = self.active_page_id.clone();
        self.seen = resp.revision;
        if let Some(root_id) = root {
            let scene_arc = Arc::new(DesignScene::new(&resp, &root_id));
            self.confirmed_scene = Some(Arc::clone(&scene_arc));
            self.left_rail.update(cx, |rail, cx| {
                rail.set_pages(resp.design_pages, active_page, cx);
            });
            self.apply_scene_arc(Arc::clone(&scene_arc), pending_fit, cx);
            if let Some(main) = self.pending_main.take() {
                if scene_arc.get(&main).is_some() {
                    self.select_layers(vec![main.clone()], true, cx);
                    self.zoom_to_layer_from_rail(&main, cx);
                } else {
                    self.toast(ToastKind::Info, open::LAYER_GONE, cx);
                }
            }
        } else {
            self.scene = None;
            self.confirmed_scene = None;
            self.selected_layers.clear();
            self.color_picker_target = None;
            self.clear_workspace_panes(
                false,
                false,
                false,
                active_page,
                Some(resp.design_pages),
                cx,
            );
        }
    }

    /// Shows a bottom-right toast that fades after `TOAST_SECS`.
    pub fn toast(&mut self, kind: ToastKind, message: impl Into<String>, cx: &mut Context<Self>) {
        self.next_toast_id += 1;
        let id = self.next_toast_id;
        push_toast(
            &mut self.toasts,
            Toast {
                id,
                kind,
                message: message.into(),
            },
        );
        let executor = cx.background_executor().clone();
        cx.spawn(async move |this, cx| {
            executor
                .timer(std::time::Duration::from_secs(TOAST_SECS))
                .await;
            let _ = this.update(cx, |app, cx| app.dismiss_toast(id, cx));
        })
        .detach();
        cx.notify();
    }

    pub fn dismiss_toast(&mut self, id: u64, cx: &mut Context<Self>) {
        let before = self.toasts.len();
        self.toasts.retain(|t| t.id != id);
        if self.toasts.len() != before {
            cx.notify();
        }
    }

    /// The top-bar pill's text.
    pub fn status_pill_label(&self) -> String {
        status_pill(
            self.conn,
            self.active_project_id.is_some(),
            self.write_queue.len() + usize::from(self.in_flight_write.is_some()),
            self.edit_refused,
        )
        .0
    }

    /// Stands in for the session fetch in headless tests.
    pub fn set_session_principal_for_test(&mut self, principal: &str) {
        self.session_principal = principal.to_owned();
    }

    pub fn conn_state(&self) -> ConnState {
        self.conn
    }

    pub fn share_state(&self) -> Option<&ShareState> {
        self.share.as_ref()
    }

    pub fn share_gen_for_test(&self) -> u64 {
        self.share_gen
    }

    pub fn share_relay_gen_for_test(&self) -> u64 {
        self.share_relay_gen
    }

    pub fn share_relay_url_value_for_test(&self, cx: &gpui_kit::App) -> String {
        self.share_relay_url_input.read(cx).value().to_string()
    }

    pub fn send_share_sync_for_test(
        &self,
        project_id: String,
        gen: u64,
        result: Result<crate::api::SyncInfo, String>,
    ) {
        let _ = self.event_tx.send(AppEvent::ShareSync {
            project_id,
            gen,
            result,
        });
    }

    pub fn send_share_members_for_test(
        &self,
        project_id: String,
        gen: u64,
        result: Result<(Option<String>, Vec<crate::api::Member>), String>,
    ) {
        let _ = self.event_tx.send(AppEvent::ShareMembers {
            project_id,
            gen,
            result,
        });
    }

    pub fn send_share_visibility_for_test(
        &self,
        project_id: String,
        gen: u64,
        result: Result<String, String>,
    ) {
        let _ = self.event_tx.send(AppEvent::ShareVisibility {
            project_id,
            gen,
            result,
        });
    }

    /// Draws what the daily database copy reports, and tells of a failure with one toast.
    fn watch_copies(&mut self, cx: &mut Context<Self>) {
        if self.copies.is_none() {
            return;
        }
        cx.spawn(async move |this, cx| loop {
            cx.background_executor().timer(COPIES_POLL).await;
            if this.update(cx, |app, cx| app.check_copies(cx)).is_err() {
                break;
            }
        })
        .detach();
    }

    fn check_copies(&mut self, cx: &mut Context<Self>) {
        let Some(copies) = self.copies.clone() else {
            return;
        };
        if let Some(why) = copies.take_new_failure() {
            let message = format!("The database copy failed: {why}");
            self.toast(ToastKind::Error, message, cx);
        }
        let seen = (copies.last_copy(), copies.error());
        if seen != self.copies_seen {
            self.copies_seen = seen;
            cx.notify();
        }
    }

    /// Creates the folder first: nothing may have been logged yet.
    pub fn open_log_folder(&mut self, cx: &mut Context<Self>) {
        self.open_data_folder("logs", "Could not open the log folder.", cx);
    }

    pub fn open_copies_folder(&mut self, cx: &mut Context<Self>) {
        let failure = "Could not open the folder of the copies.";
        self.open_data_folder(copies::DIR_NAME, failure, cx);
    }

    fn open_data_folder(&mut self, name: &str, failure: &'static str, cx: &mut Context<Self>) {
        let Some(dir) = self.data_dir.as_ref().map(|d| d.join(name)) else {
            return;
        };
        let url = std::fs::create_dir_all(&dir)
            .and_then(|()| std::path::absolute(&dir))
            .ok()
            .and_then(|dir| reqwest::Url::from_directory_path(dir).ok());
        match url {
            Some(url) => cx.open_url(url.as_str()),
            None => self.toast(ToastKind::Error, failure, cx),
        }
    }

    /// Opens the Share dialog for the open project and loads who has access.
    pub fn open_share(&mut self, cx: &mut Context<Self>) {
        let Some(pid) = self.active_project_id.clone() else {
            return;
        };
        self.share_gen = self.share_gen.wrapping_add(1);
        self.share_relay_gen = self.share_relay_gen.wrapping_add(1);
        let open_gen = self.share_gen;
        let open_relay_gen = self.share_relay_gen;
        let (title, public) = self
            .projects
            .iter()
            .find(|p| p.id == pid)
            .map(|p| (p.name().to_owned(), p.is_public()))
            .unwrap_or_else(|| (pid.clone(), false));
        let owner = self.project_role.as_deref() == Some("owner")
            || self.projects.iter().any(|p| {
                p.id == pid
                    && !self.session_principal.is_empty()
                    && p.owner_id == self.session_principal
            });
        self.share = Some(ShareState {
            project_id: pid.clone(),
            title,
            public,
            members: None,
            can_change: owner,
            busy: false,
            error: None,
            invite_copied: false,
            relay_busy: false,
            relay_confirm: None,
            relay_error: None,
            relay_warning: None,
            sync: None,
        });
        let init = self.prefs.default_relay_url.clone().unwrap_or_default();
        self.share_auto_relay_url = Some(init.clone());
        self.pending_share_relay_url_init = Some(init);
        self.pending_share_relay_admin_clear = true;
        if let Some(api) = self.api.clone() {
            let tx = self.event_tx.clone();
            api.clone().spawn_future(async move {
                let (members_res, sync_res) =
                    tokio::join!(api.fetch_members(&pid), api.fetch_sync_status(&pid));
                let _ = tx.send(AppEvent::ShareMembers {
                    project_id: pid.clone(),
                    gen: open_gen,
                    result: members_res,
                });
                let _ = tx.send(AppEvent::ShareSync {
                    project_id: pid,
                    gen: open_relay_gen,
                    result: sync_res,
                });
            });
        } else if let Some(st) = self.share.as_mut() {
            st.sync = Some(Default::default());
        }
        cx.notify();
    }

    pub fn close_share(&mut self, cx: &mut Context<Self>) {
        if self.share.take().is_some() {
            self.share_gen = self.share_gen.wrapping_add(1);
            self.share_relay_gen = self.share_relay_gen.wrapping_add(1);
            self.share_auto_relay_url = None;
            self.pending_share_relay_url_init = None;
            self.pending_share_relay_admin_clear = false;
            self.pending_root_focus = true;
            cx.notify();
        }
    }

    pub fn set_share_visibility(&mut self, visibility: &'static str, cx: &mut Context<Self>) {
        let Some(st) = self.share.as_mut().filter(|st| st.can_change && !st.busy) else {
            return;
        };
        let pid = st.project_id.clone();
        let vis_gen = self.share_gen;
        if let Some(api) = self.api.clone() {
            st.busy = true;
            st.error = None;
            let tx = self.event_tx.clone();
            api.clone().spawn_future(async move {
                let result = api.set_project_visibility(&pid, visibility).await;
                let _ = tx.send(AppEvent::ShareVisibility {
                    project_id: pid,
                    gen: vis_gen,
                    result,
                });
            });
        } else {
            st.public = visibility == "public";
            if let Some(p) = self.projects.iter_mut().find(|p| p.id == pid) {
                p.visibility = visibility.to_owned();
            }
        }
        cx.notify();
    }

    pub fn copy_share_invite(&mut self, invite: String, cx: &mut Context<Self>) {
        cx.write_to_clipboard(gpui_kit::ClipboardItem::new_string(invite));
        if let Some(st) = self.share.as_mut() {
            st.invite_copied = true;
        }
        cx.notify();
    }

    pub fn create_share_relay(&mut self, cx: &mut Context<Self>) {
        let raw_url = self.share_relay_url_input.read(cx).value().to_string();
        let raw_admin = self.share_relay_admin_input.read(cx).value().to_string();
        let Some(st) = self
            .share
            .as_mut()
            .filter(|st| st.can_change && !st.relay_busy)
        else {
            return;
        };
        let clean_url = match validate_relay_url(&raw_url) {
            Ok(u) => u,
            Err(err) => {
                st.relay_error = Some(err);
                cx.notify();
                return;
            }
        };
        let pid = st.project_id.clone();
        st.relay_error = None;
        st.relay_warning = None;
        if let Some(api) = self.api.clone() {
            st.relay_busy = true;
            self.share_relay_gen = self.share_relay_gen.wrapping_add(1);
            let op_gen = self.share_relay_gen;
            let tx = self.event_tx.clone();
            let admin_opt = (!raw_admin.trim().is_empty()).then(|| raw_admin.trim().to_owned());
            api.clone().spawn_future(async move {
                let result = api
                    .share_project_relay(&pid, &clean_url, admin_opt.as_deref())
                    .await;
                let _ = tx.send(AppEvent::ShareRelayUpdated {
                    project_id: pid,
                    gen: op_gen,
                    result,
                });
            });
        } else {
            st.relay_error = Some("Relay sharing requires a live server connection.".to_owned());
        }
        cx.notify();
    }

    /// Asks before replacing or revoking the relay link; `None` takes the question back.
    pub fn ask_share_relay(&mut self, action: Option<RelayAction>, cx: &mut Context<Self>) {
        if let Some(st) = self.share.as_mut().filter(|st| !st.relay_busy) {
            st.relay_confirm = action.filter(|_| st.can_change);
            cx.notify();
        }
    }

    /// The yes to [`Self::ask_share_relay`].
    pub fn confirm_share_relay(&mut self, cx: &mut Context<Self>) {
        match self.share.as_mut().and_then(|st| st.relay_confirm.take()) {
            Some(RelayAction::Regenerate) => self.regenerate_share_relay(cx),
            Some(RelayAction::Revoke) => self.revoke_share_relay(cx),
            None => {}
        }
    }

    fn regenerate_share_relay(&mut self, cx: &mut Context<Self>) {
        let raw_url = self.share_relay_url_input.read(cx).value().to_string();
        let raw_admin = self.share_relay_admin_input.read(cx).value().to_string();
        let Some(st) = self
            .share
            .as_mut()
            .filter(|st| st.can_change && !st.relay_busy)
        else {
            return;
        };
        let url_opt = if raw_url.trim().is_empty() {
            None
        } else {
            match validate_relay_url(&raw_url) {
                Ok(u) => Some(u),
                Err(err) => {
                    st.relay_error = Some(err);
                    cx.notify();
                    return;
                }
            }
        };
        let pid = st.project_id.clone();
        st.relay_error = None;
        st.relay_warning = None;
        if let Some(api) = self.api.clone() {
            st.relay_busy = true;
            self.share_relay_gen = self.share_relay_gen.wrapping_add(1);
            let op_gen = self.share_relay_gen;
            let tx = self.event_tx.clone();
            let admin_opt = (!raw_admin.trim().is_empty()).then(|| raw_admin.trim().to_owned());
            api.clone().spawn_future(async move {
                let result = api
                    .regenerate_project_relay(&pid, url_opt.as_deref(), admin_opt.as_deref())
                    .await;
                let _ = tx.send(AppEvent::ShareRelayUpdated {
                    project_id: pid,
                    gen: op_gen,
                    result,
                });
            });
        } else {
            st.relay_error = Some("Relay sharing requires a live server connection.".to_owned());
        }
        cx.notify();
    }

    fn revoke_share_relay(&mut self, cx: &mut Context<Self>) {
        let Some(st) = self
            .share
            .as_mut()
            .filter(|st| st.can_change && !st.relay_busy)
        else {
            return;
        };
        let pid = st.project_id.clone();
        st.relay_error = None;
        st.relay_warning = None;
        if let Some(api) = self.api.clone() {
            st.relay_busy = true;
            self.share_relay_gen = self.share_relay_gen.wrapping_add(1);
            let op_gen = self.share_relay_gen;
            let tx = self.event_tx.clone();
            api.clone().spawn_future(async move {
                let result = api.revoke_project_relay(&pid).await;
                let _ = tx.send(AppEvent::ShareRelayRevoked {
                    project_id: pid,
                    gen: op_gen,
                    result,
                });
            });
        } else {
            st.relay_error = Some("Relay sharing requires a live server connection.".to_owned());
        }
        cx.notify();
    }

    pub fn toasts(&self) -> &[Toast] {
        &self.toasts
    }

    pub fn is_projects_refresh_spinning(&self) -> bool {
        self.projects_loading || self.projects_spin_started.is_some()
    }

    fn start_projects_refresh_spin(&mut self, cx: &mut Context<Self>) {
        if self.projects_spin_started.is_none() {
            self.projects_spin_gen = self.projects_spin_gen.wrapping_add(1);
            self.projects_spin_started = Some(Instant::now());
        }
        self.projects_spin_stop_task = None;
        cx.notify();
    }

    fn finish_projects_refresh_spin(&mut self, cx: &mut Context<Self>) {
        let Some(started) = self.projects_spin_started else {
            return;
        };
        let rem = remaining_spin_duration(started.elapsed(), REFRESH_SPIN_PERIOD);
        if rem.is_zero() {
            self.projects_spin_started = None;
            self.projects_spin_stop_task = None;
            return;
        }
        let expected_gen = self.projects_spin_gen;
        let executor = cx.background_executor().clone();
        self.projects_spin_stop_task = Some(cx.spawn(async move |this, cx| {
            executor.timer(rem).await;
            let _ = this.update(cx, |app, cx| {
                if app.projects_spin_gen == expected_gen && !app.projects_loading {
                    app.projects_spin_started = None;
                    app.projects_spin_stop_task = None;
                    cx.notify();
                }
            });
        }));
    }

    pub fn refresh_projects(&mut self, cx: &mut Context<Self>) {
        self.start_projects_refresh_spin(cx);
        let Some(api) = self.api.clone() else {
            self.finish_projects_refresh_spin(cx);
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
        let refused = self.edits_refused(cx);
        if !self.ask_before_leaving(refused, LeaveTo::Project(project_id.clone()), cx) {
            self.open_project_now(project_id, window, cx);
        }
    }

    fn open_project_now(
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
        self.reset_project_workspace_state(cx);
        self.pending_restore_project = None;
        self.project_scope = ProjectScope::All;
        self.active_project_id = Some(project_id.clone());
        self.prefs.last_active_project = Some(project_id.clone());
        self.persist_prefs();
        self.surface = Surface::Canvas;
        let show_loading = self.api.is_some();
        self.clear_workspace_panes(true, true, show_loading, None, None, cx);
        self.conn = ConnState::Connecting;
        self.sync_editable_state(cx);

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
        self.scene_read = Some(gen);
        #[cfg(test)]
        {
            self.scene_reads += 1;
        }
        let pid = project_id.to_owned();
        let wanted = self.active_page_id.clone();
        let tx = self.event_tx.clone();
        let api_call = Arc::clone(&api);
        api.spawn_future(async move {
            // Only the shown page is read. The event names the root that was loaded, so no
            // page is built from a reply that did not read its rows.
            let res = match &root {
                Some(id) => api_call
                    .fetch_scene(&pid, Some(id))
                    .await
                    .map(|resp| (root.clone(), resp)),
                None => api_call.fetch_open_scene(&pid, wanted.as_deref()).await,
            };
            let (requested_root, result) = match res {
                Ok((loaded, resp)) => (loaded, Ok(resp)),
                Err(err) => (root, Err(err)),
            };
            let _ = tx.send(AppEvent::SceneLoaded {
                gen,
                project_id: pid,
                requested_root,
                result,
            });
        });
    }

    /// Whether a newer scene than the one held is coming.
    fn awaits_scene(&self) -> bool {
        self.scene_read.is_some() || self.read_wanted()
    }

    /// Whether something was stored that what is shown may not have.
    fn read_wanted(&self) -> bool {
        self.pending_ws_refetch
            || self
                .pending_changed
                .is_some_and(|r| self.seen.is_none_or(|seen| r > seen))
    }

    /// Reads the scene a change asked for, once the canvas is shown and nothing holds it up.
    ///
    /// INV: a visible canvas ends up showing the newest stored scene. Whatever postpones the read
    /// (hidden canvas, write, drag, read in flight) calls this again when it ends.
    fn maybe_flush_ws_refetch(&mut self, cx: &mut Context<Self>) {
        if self.read_wanted()
            && self.surface == Surface::Canvas
            && self.scene_read.is_none()
            && !self.is_write_pending()
            && !self.viewport.read(cx).is_dragging()
        {
            self.pending_ws_refetch = false;
            self.pending_changed = None;
            if let Some(pid) = self.active_project_id.clone() {
                let root = self.active_page_id.clone();
                self.fetch_scene_for(&pid, root, false, cx);
            }
        }
    }

    fn clear_workspace_panes(
        &mut self,
        clear_pages: bool,
        pending_fit: bool,
        show_loading: bool,
        active_page: Option<String>,
        pages: Option<Vec<DesignPage>>,
        cx: &mut Context<Self>,
    ) {
        let (cu, cr) = if clear_pages {
            (false, false)
        } else {
            self.undo_redo_flags()
        };
        self.left_rail.update(cx, |rail, cx| {
            if clear_pages {
                rail.set_pages_and_clear(cx);
            } else if let Some(pages) = pages {
                rail.set_pages(pages, active_page, cx);
                rail.set_scene(None, cx);
            } else {
                rail.set_active_page(active_page, cx);
                rail.set_scene(None, cx);
            }
        });
        self.viewport.update(cx, |vp, cx| {
            vp.set_preview_color(None, cx);
            vp.clear_scene(pending_fit, show_loading, cx);
            vp.set_undo_redo(cu, cr, cx);
        });
        self.color_picker.update(cx, |cp, cx| cp.cancel_drag(cx));
        self.color_picker
            .update(cx, |cp, cx| cp.set_eyedropper_active(false, cx));
        self.inspector.update(cx, |insp, cx| {
            if self.color_picker_target.is_none() {
                insp.set_active_color_target(None, cx);
            }
            insp.set_state(None, Vec::new(), cx);
        });
    }

    fn reset_active_page_for_fetch(&mut self, next_page: Option<String>, cx: &mut Context<Self>) {
        self.flush_pending_canvas_edits(cx);
        self.close_nudge_group();
        if !self.is_write_pending() {
            self.close_open_undo_group();
        }
        self.close_color_picker(None, cx);
        self.pending_ws_refetch = false;
        self.pending_changed = None;
        self.seen = None;
        self.scene_read = None;
        self.pending_place = None;
        self.active_page_id = next_page.clone();
        self.scene = None;
        self.confirmed_scene = None;
        self.selected_layers.clear();
        let show_loading = self.api.is_some();
        self.clear_workspace_panes(false, true, show_loading, next_page, None, cx);
    }

    pub fn switch_page_from_rail(&mut self, page_id: String, cx: &mut Context<Self>) {
        self.pending_place = None;
        if self.active_page_id.as_deref() == Some(page_id.as_str()) {
            return;
        }
        // Notebooks and documents stay as they are when the canvas page changes.
        let refused = self.canvas_edits_refused(cx);
        if !self.ask_before_leaving(refused, LeaveTo::Page(page_id.clone()), cx) {
            self.switch_page_now(page_id, cx);
        }
    }

    fn switch_page_now(&mut self, page_id: String, cx: &mut Context<Self>) {
        self.reset_active_page_for_fetch(Some(page_id.clone()), cx);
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
        // Home closes the project; the other surfaces keep it open.
        let refused = surface == Surface::Home && self.edits_refused(cx);
        if !self.ask_before_leaving(refused, LeaveTo::Home, cx) {
            self.switch_surface_now(surface, window, cx);
        }
    }

    fn switch_surface_now(
        &mut self,
        surface: Surface,
        window: Option<&mut Window>,
        cx: &mut Context<Self>,
    ) {
        if surface != self.surface {
            self.narrow.close();
            self.sheet = None;
            if surface == Surface::Settings {
                self.before_settings = self.surface;
            }
        }
        if self.surface == Surface::Canvas && surface != Surface::Canvas {
            self.flush_pending_canvas_edits(cx);
        }
        if surface == Surface::Home {
            if self.active_project_id.is_some() || self.share.is_some() {
                self.leave_active_project(false, cx);
            } else {
                self.conn = if self.api.is_none()
                    || self.projects_error.is_some()
                    || self.server_healthy == Some(false)
                {
                    ConnState::Offline
                } else {
                    ConnState::Live
                };
            }
        } else if !matches!(surface, Surface::Home | Surface::Settings)
            && self.active_project_id.is_none()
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
        } else if self.modal.is_none() && !self.palette_open {
            self.pending_root_focus = true;
        }
        self.surface = surface;
        if surface == Surface::Settings {
            self.settings_page_open = false;
            self.mcp_copied = false;
            self.refresh_session_and_health(cx);
            self.refresh_projects(cx);
        } else {
            self.workspace_editing = false;
            self.workspace_error = None;
        }
        self.maybe_flush_ws_refetch(cx);
        cx.notify();
    }

    /// Opens Notebooks or My documents and creates one once its view exists (the next render).
    pub fn create_notes(
        &mut self,
        document: bool,
        window: Option<&mut Window>,
        cx: &mut Context<Self>,
    ) {
        if self.active_project_id.is_none() {
            return;
        }
        // A new document shows in My documents; a new notebook leaves the Documents tab alone.
        if document {
            self.docs_tab = DocsTab::Mine;
        }
        self.pending_create = Some(document);
        self.switch_surface(
            if document {
                Surface::Documents
            } else {
                Surface::Notebooks
            },
            window,
            cx,
        );
    }

    pub fn set_project_scope(&mut self, scope: ProjectScope, cx: &mut Context<Self>) {
        self.project_scope = scope;
        cx.notify();
    }

    pub fn toggle_sidebars(&mut self, mut window: Option<&mut Window>, cx: &mut Context<Self>) {
        if self.toggle_narrow_panels(window.as_deref_mut(), cx) {
            return;
        }
        match self.surface {
            Surface::Canvas => self.sidebar.toggle_both(),
            Surface::Notebooks | Surface::Documents => self.sidebar.toggle_left(),
            Surface::Graph => self.sidebar.toggle_right(),
            _ => return,
        }
        if !self.sidebar.left_open || !self.sidebar.right_open {
            if self.surface == Surface::Canvas && !self.sidebar.right_open {
                self.flush_pending_canvas_edits(cx);
            }
            if self.modal.is_none() && !self.palette_open {
                if let Some(w) = window {
                    self.focus_handle.focus(w, cx);
                } else {
                    self.pending_root_focus = true;
                }
            }
        }
        self.sync_sidebar_entities(cx);
        self.prefs.apply_sidebar(self.sidebar);
        self.persist_prefs();
        cx.notify();
    }

    pub fn toggle_left_sidebar(&mut self, mut window: Option<&mut Window>, cx: &mut Context<Self>) {
        if self.toggle_narrow_panel(ResizeSide::Left, window.as_deref_mut(), cx) {
            return;
        }
        self.sidebar.toggle_left();
        if !self.sidebar.left_open && self.modal.is_none() && !self.palette_open {
            if let Some(w) = window {
                self.focus_handle.focus(w, cx);
            } else {
                self.pending_root_focus = true;
            }
        }
        self.sync_sidebar_entities(cx);
        self.prefs.apply_sidebar(self.sidebar);
        self.persist_prefs();
        cx.notify();
    }

    pub fn toggle_right_sidebar(
        &mut self,
        mut window: Option<&mut Window>,
        cx: &mut Context<Self>,
    ) {
        if self.toggle_narrow_panel(ResizeSide::Right, window.as_deref_mut(), cx) {
            return;
        }
        self.sidebar.toggle_right();
        if !self.sidebar.right_open {
            if self.surface == Surface::Canvas {
                self.flush_pending_canvas_edits(cx);
            }
            if self.modal.is_none() && !self.palette_open {
                if let Some(w) = window {
                    self.focus_handle.focus(w, cx);
                } else {
                    self.pending_root_focus = true;
                }
            }
        }
        self.sync_sidebar_entities(cx);
        self.prefs.apply_sidebar(self.sidebar);
        self.persist_prefs();
        cx.notify();
    }

    fn sync_sidebar_entities(&self, cx: &mut Context<Self>) {
        let shown = self.shown_sidebar();
        if let Some(notebooks) = &self.notebooks {
            notebooks.update(cx, |n, cx| {
                n.set_sidebar(shown.left_open, shown.left_width, cx);
            });
        }
        if let Some(docs) = &self.docs {
            docs.update(cx, |d, cx| {
                d.set_sidebar(shown.left_open, shown.left_width, cx);
            });
        }
        if let Some(mine) = &self.user_docs {
            mine.update(cx, |n, cx| {
                n.set_sidebar(shown.left_open, shown.left_width, cx);
            });
        }
        if let Some(graph) = &self.graph {
            graph.update(cx, |g, cx| {
                g.set_inspector_sidebar(shown.right_open, shown.right_width, cx);
            });
        }
    }

    pub fn select_layer(&mut self, id: Option<String>, cx: &mut Context<Self>) {
        let next = id.into_iter().collect();
        self.select_layers(next, false, cx);
    }

    fn set_selection(
        &mut self,
        ids: Vec<String>,
        sync_rail: bool,
        scroll_rail: bool,
        sync_viewport: bool,
        cx: &mut Context<Self>,
    ) {
        if self.selected_layers != ids {
            self.flush_pending_canvas_edits(cx);
        }
        self.close_nudge_group();
        if self
            .color_picker_target
            .as_ref()
            .is_some_and(|(nid, _)| ids.as_slice() != [nid.as_str()])
        {
            self.close_color_picker(None, cx);
        }
        self.selected_layers = ids.clone();
        if sync_rail {
            self.left_rail.update(cx, |rail, cx| {
                rail.set_selected_layers(ids.clone(), scroll_rail, cx);
            });
        }
        if sync_viewport {
            self.viewport.update(cx, |vp, cx| {
                vp.set_selected_layers(ids.clone(), cx);
            });
        }
        self.inspector.update(cx, |insp, cx| {
            insp.set_state(self.scene.clone(), ids, cx);
        });
        cx.notify();
    }

    pub fn select_layers(&mut self, ids: Vec<String>, scroll_rail: bool, cx: &mut Context<Self>) {
        self.set_selection(ids, true, scroll_rail, true, cx);
    }

    pub fn zoom_to_layer_from_rail(&mut self, id: &str, cx: &mut Context<Self>) {
        let target_box = self
            .scene
            .as_ref()
            .and_then(|s| s.get(id))
            .and_then(|l| l.world);
        self.set_selection(vec![id.to_owned()], false, false, true, cx);
        if let Some(b) = target_box {
            let animate = self.connect_live;
            self.viewport.update(cx, |vp, cx| {
                vp.zoom_to_bounds(b, animate, cx);
            });
        }
    }

    fn sync_editable_state(&mut self, cx: &mut Context<Self>) {
        let editable = self.is_canvas_editable();
        self.left_rail
            .update(cx, |rail, cx| rail.set_editable(editable, cx));
        self.viewport
            .update(cx, |vp, cx| vp.set_editable(editable, cx));
        self.inspector
            .update(cx, |insp, cx| insp.set_editable(editable, cx));
        for view in [self.notebooks.clone(), self.user_docs.clone()]
            .into_iter()
            .flatten()
        {
            view.update(cx, |v, cx| v.set_editable(editable, cx));
        }
        self.update_presence(cx);
    }

    /// Lets go of the Notebooks view when another surface shows, unless it holds text the project
    /// does not take now. That is saved once the project takes edits again.
    fn leave_notebooks(&mut self, cx: &mut Context<Self>) {
        let Some(view) = self.notebooks.clone() else {
            return;
        };
        view.update(cx, |v, cx| v.commit_all(cx));
        if !view.read(cx).edits_refused(cx) {
            self.notebooks = None;
        }
    }

    /// The same for My documents.
    fn leave_user_docs(&mut self, cx: &mut Context<Self>) {
        let refused = |v: &Entity<NotebooksView>| v.read(cx).edits_refused(cx);
        if self.user_docs.as_ref().is_some_and(refused) {
            return;
        }
        self.flush_user_docs(cx);
        self.user_docs = None;
    }

    fn undo_redo_flags(&self) -> (bool, bool) {
        (self.can_undo(), self.can_redo())
    }

    fn sync_undo_redo_ui(&mut self, cx: &mut Context<Self>) {
        let (cu, cr) = self.undo_redo_flags();
        self.viewport
            .update(cx, |vp, cx| vp.set_undo_redo(cu, cr, cx));
    }

    fn is_write_pending(&self) -> bool {
        self.in_flight_write.is_some() || !self.write_queue.is_empty()
    }

    fn close_open_undo_group(&mut self) {
        if let Some((page_id, _)) = self.open_undo_group.take() {
            if let Some(h) = self.undo_histories.get_mut(&page_id) {
                h.end_group();
            }
        }
    }

    fn close_nudge_group(&mut self) {
        if self.nudge_group.take().is_some() && !self.is_write_pending() {
            self.close_open_undo_group();
        }
    }

    fn next_client_id(&mut self) -> String {
        self.next_client_seq += 1;
        format!("gpui-{}", self.next_client_seq)
    }

    fn commit_canvas_move(&mut self, ids: &[String], dx: f64, dy: f64, cx: &mut Context<Self>) {
        let Some(scene) = self.scene.as_ref() else {
            return;
        };
        let ops = scene.move_selection_ops(&scene.pickable(ids), dx, dy);
        if !ops.is_empty() {
            self.submit_scene_ops(ops, false, false, false, cx);
        }
    }

    fn commit_canvas_resize(&mut self, id: &str, new_world: Aabb, cx: &mut Context<Self>) {
        let Some(scene) = self.scene.as_ref() else {
            return;
        };
        let Some(origin) = scene.parent_origin(id).filter(|_| scene.is_pickable(id)) else {
            return;
        };
        let new_local = to_local(new_world, origin);
        if let Some(ops) = scene.geometry_ops_keeping_children(id, &new_local) {
            self.submit_scene_ops(ops, false, false, false, cx);
        }
    }

    fn commit_canvas_create(&mut self, tool: CanvasTool, world_box: Aabb, cx: &mut Context<Self>) {
        let Some(scene) = self.scene.as_ref() else {
            return;
        };
        if !self.is_canvas_editable() || !scene.can_restructure() {
            return;
        }
        let (parent, origin) = scene.parent_at(world_box.min);
        let local = to_local(world_box, origin);
        let at = scene.insert_index(&parent, world_box.min);
        let cid = self.next_client_id();
        if let Some(mut ops) = create_node_ops(tool, &parent, &local, &cid) {
            if let Some(SceneOp::Create { index, .. }) = ops.first_mut() {
                *index = at;
            }
            let enter_inline = tool == CanvasTool::Text;
            self.submit_scene_ops(ops, false, true, enter_inline, cx);
        }
    }

    fn commit_text_edit(
        &mut self,
        id: &str,
        old_text: &str,
        new_text: &str,
        cx: &mut Context<Self>,
    ) {
        if let Some(ops) = text_edit_ops(id, old_text, new_text) {
            self.submit_scene_ops(ops, false, false, false, cx);
        }
    }

    fn is_create_pending(&self) -> bool {
        (self.in_flight_write.is_some() && self.in_flight_creates)
            || self.write_queue.iter().any(|w| !w.optimistically_applied)
    }

    fn is_regroup_pending(&self) -> bool {
        (self.in_flight_write.is_some() && self.in_flight_regroups)
            || self.write_queue.iter().any(|w| regroups(&w.ops))
    }

    fn has_pending_write_for(&self, project_id: &str, page_id: Option<&str>) -> bool {
        let matches =
            |p: &str, pg: &str| p == project_id && page_id.is_none_or(|target| target == pg);
        if self
            .in_flight_write_target
            .as_ref()
            .is_some_and(|(p, pg)| matches(p, pg))
        {
            return true;
        }
        self.write_queue
            .iter()
            .any(|item| matches(&item.project_id, &item.page_id))
    }

    /// Submits what is typed on the canvas and in the inspector. Text the project does not take
    /// now stays in its field: submitting would drop it.
    fn flush_pending_canvas_edits(&mut self, cx: &mut Context<Self>) {
        if self.canvas_edits_refused(cx) {
            return;
        }
        let events = self.viewport.update(cx, |vp, cx| {
            if vp.is_editing_text() {
                vp.finish_inline_text_edit(None, false, cx)
            } else {
                Vec::new()
            }
        });
        for ev in events {
            self.handle_viewport_event(ev, cx);
        }
        let dirty_fields = self
            .inspector
            .update(cx, |insp, cx| insp.take_dirty_fields(cx));
        for (node_id, field, raw) in dirty_fields {
            self.commit_inspector_field(&node_id, field, &raw, cx);
        }
    }

    fn commit_inspector_field(
        &mut self,
        node_id: &str,
        field: InspectorField,
        raw: &str,
        cx: &mut Context<Self>,
    ) {
        let Some(scene) = self.scene.as_ref() else {
            return;
        };
        let Some(layer) = scene.get(node_id) else {
            return;
        };
        let ops = match field {
            InspectorField::TextContent => text_edit_ops(node_id, &layer.node.text, raw),
            _ => scene.field_ops(layer, field.meta_key(), raw).filter(|ops| {
                !ops.iter().all(|op| match op {
                    SceneOp::SetMeta { key, value, .. } => {
                        inspector_meta_unchanged(layer, key, value)
                    }
                    _ => false,
                })
            }),
        };
        if let Some(ops) = ops {
            self.submit_scene_ops(ops, false, false, false, cx);
        } else {
            // Invalid or no-op input: restore inspector fields from current scene state.
            let sel = self.selected_layers.clone();
            self.inspector.update(cx, |insp, cx| {
                insp.set_state(self.scene.clone(), sel, cx);
            });
        }
    }

    fn open_color_picker(
        &mut self,
        node_id: String,
        target: ColorTarget,
        current: Option<&str>,
        cx: &mut Context<Self>,
    ) {
        if !self.is_canvas_editable() {
            return;
        }
        if self.color_picker_target.as_ref() == Some(&(node_id.clone(), target)) {
            self.close_color_picker(None, cx);
            return;
        }
        self.viewport
            .update(cx, |vp, cx| vp.set_preview_color(None, cx));
        self.color_picker_target = Some((node_id, target));
        let title = target.label();
        let initial = current.map(str::to_owned);
        self.color_picker.update(cx, |cp, cx| {
            cp.set_title(title, cx);
            cp.set_color(initial.as_deref(), true, true, None, cx);
        });
        self.inspector.update(cx, |insp, cx| {
            insp.set_active_color_target(Some(target), cx);
        });
        cx.notify();
    }

    fn preview_color_picker(&mut self, value: &str, cx: &mut Context<Self>) {
        let Some((node_id, target)) = self.color_picker_target.clone() else {
            return;
        };
        let paint = parse_paint_str(value);
        self.viewport.update(cx, |vp, cx| {
            vp.set_preview_color(Some((node_id, target, paint)), cx)
        });
    }

    fn commit_color_picker(&mut self, value: &str, cx: &mut Context<Self>) {
        let Some((node_id, target)) = self.color_picker_target.clone() else {
            return;
        };
        self.viewport
            .update(cx, |vp, cx| vp.set_preview_color(None, cx));
        let ops = color_meta_ops(&node_id, target.meta_key(), json!(value));
        self.submit_scene_ops(ops, false, false, false, cx);
    }

    /// Arms or disarms the eyedropper. It only exists while a picker target is open, so a pick
    /// always lands on that target as a normal undoable `SetMeta`.
    fn set_eyedropper(&mut self, on: bool, cx: &mut Context<Self>) {
        let on = on && self.color_picker_target.is_some() && self.is_canvas_editable();
        self.viewport.update(cx, |vp, cx| vp.set_eyedropper(on, cx));
        self.color_picker
            .update(cx, |cp, cx| cp.set_eyedropper_active(on, cx));
    }

    /// `I` / picker button. With no picker open, a single selected layer opens its Fill picker.
    fn toggle_eyedropper(&mut self, cx: &mut Context<Self>) {
        if self.viewport.read(cx).is_eyedropper_armed() {
            self.set_eyedropper(false, cx);
            return;
        }
        if self.color_picker_target.is_none() {
            let [id] = self.selected_layers.as_slice() else {
                return;
            };
            let current = self
                .scene
                .as_ref()
                .and_then(|s| s.get(id))
                .and_then(|l| l.node.meta.get(ColorTarget::Fill.meta_key()))
                .and_then(Value::as_str)
                .map(str::to_owned);
            self.open_color_picker(id.clone(), ColorTarget::Fill, current.as_deref(), cx);
        }
        self.set_eyedropper(true, cx);
    }

    fn apply_eyedropper_pick(&mut self, hex: &str, cx: &mut Context<Self>) {
        self.set_eyedropper(false, cx);
        if !self.is_canvas_editable() {
            return;
        }
        let Some((node_id, target)) = self.color_picker_target.clone() else {
            return;
        };
        self.color_picker.update(cx, |cp, cx| {
            cp.set_color(Some(hex), true, true, None, cx);
        });
        let unchanged = self
            .scene
            .as_ref()
            .and_then(|s| s.get(&node_id))
            .and_then(|l| l.node.meta.get(target.meta_key()))
            .and_then(Value::as_str)
            .is_some_and(|cur| cur.eq_ignore_ascii_case(hex));
        if !unchanged {
            self.commit_color_picker(hex, cx);
        }
    }

    fn clear_layer_color(&mut self, node_id: &str, target: ColorTarget, cx: &mut Context<Self>) {
        if !self.is_canvas_editable() {
            return;
        }
        self.viewport
            .update(cx, |vp, cx| vp.set_preview_color(None, cx));
        if self
            .color_picker_target
            .as_ref()
            .is_some_and(|(id, t)| id == node_id && *t == target)
        {
            self.color_picker_target = None;
            self.set_eyedropper(false, cx);
            self.inspector.update(cx, |insp, cx| {
                insp.set_active_color_target(None, cx);
            });
        }
        let ops = color_meta_ops(node_id, target.meta_key(), Value::Null);
        self.submit_scene_ops(ops, false, false, false, cx);
    }

    fn close_color_picker(&mut self, window: Option<&mut Window>, cx: &mut Context<Self>) {
        if self.color_picker_target.is_none() {
            return;
        }
        self.viewport
            .update(cx, |vp, cx| vp.set_preview_color(None, cx));
        self.color_picker.update(cx, |cp, cx| cp.cancel_drag(cx));
        self.color_picker_target = None;
        self.set_eyedropper(false, cx);
        self.inspector.update(cx, |insp, cx| {
            insp.set_active_color_target(None, cx);
        });
        if let Some(w) = window {
            self.focus_handle.focus(w, cx);
        } else {
            self.pending_root_focus = true;
        }
        cx.notify();
    }

    fn delete_selected_layers(&mut self, cx: &mut Context<Self>) {
        if !self.is_canvas_editable() || self.selected_layers.is_empty() {
            return;
        }
        let Some(scene) = self.scene.as_ref() else {
            return;
        };
        let going = scene.pickable(&self.selected_layers);
        let ops = scene.delete_selection_ops(&going);
        if ops.is_empty() {
            let inside_copy = self.selected_layers.iter().all(|id| is_virtual(id));
            self.toast(
                ToastKind::Warn,
                if inside_copy {
                    "Layers inside a copy are not deleted. Hide them or detach the copy."
                } else {
                    "Hidden and locked layers are not deleted here. Use the layer list."
                },
                cx,
            );
            return;
        }
        self.selected_layers.retain(|id| !going.contains(id));
        self.close_color_picker(None, cx);
        self.submit_scene_ops(ops, false, false, false, cx);
    }

    /// Everything a marquee around the whole page would take.
    fn canvas_select_all(&mut self, cx: &mut Context<Self>) {
        let Some(scene) = self.scene.as_ref() else {
            return;
        };
        let ids = scene
            .layers()
            .iter()
            .filter(|l| l.world.is_some() && !l.hidden && !l.locked)
            .map(|l| l.node.id.clone())
            .collect();
        let ids = scene.at_selection_level(ids, &[]);
        self.select_layers(ids, false, cx);
    }

    fn canvas_copy(&mut self, cx: &mut Context<Self>) {
        let (Some(project_id), Some(scene)) = (self.active_project_id.clone(), self.scene.as_ref())
        else {
            return;
        };
        let clip = scene.copy_layers(&self.selected_layers);
        if !clip.is_empty() {
            self.canvas_clipboard = Some(CanvasClipboard {
                project_id,
                clip,
                pastes: 0,
            });
            cx.notify();
        }
    }

    fn canvas_paste(&mut self, cx: &mut Context<Self>) {
        let Some(board) = self.canvas_clipboard.as_ref() else {
            return;
        };
        // Another project may not have what the copies refer to.
        if self.active_project_id.as_deref() != Some(board.project_id.as_str()) {
            return;
        }
        let (clip, nth) = (board.clip.clone(), board.pastes + 1);
        if self.create_copies(&clip, PASTE_OFFSET * f64::from(nth), cx) {
            if let Some(board) = self.canvas_clipboard.as_mut() {
                board.pastes = nth;
            }
        }
    }

    fn canvas_duplicate(&mut self, cx: &mut Context<Self>) {
        // Until the last copies arrive they are not selected, and these would land on them.
        if self.is_create_pending() {
            return;
        }
        let Some(scene) = self.scene.as_ref() else {
            return;
        };
        let clip = scene.copy_layers(&self.selected_layers);
        self.create_copies(&clip, PASTE_OFFSET, cx);
    }

    /// One write, so one undo step. The copies become the selection.
    fn create_copies(&mut self, clip: &SceneClip, offset: f64, cx: &mut Context<Self>) -> bool {
        if clip.is_empty()
            || !self.is_canvas_editable()
            || self.viewport.read(cx).is_dragging()
            || self.active_page_id.is_none()
        {
            return false;
        }
        let Some(scene) = self.scene.clone().filter(|s| s.can_restructure()) else {
            return false;
        };
        if clip.len() > MAX_OPS_PER_CALL {
            self.toast(
                ToastKind::Warn,
                format!("Too many layers to copy at once (limit {MAX_OPS_PER_CALL})"),
                cx,
            );
            return false;
        }
        let ops = scene.paste_ops(clip, offset, || self.next_client_id());
        self.submit_scene_ops(ops, false, true, false, cx);
        true
    }

    /// The page, when it can be regrouped: from another surface the canvas is out of sight, and
    /// until new layers arrive they are not selected.
    fn regroupable_scene(&self, cx: &App) -> Option<Arc<DesignScene>> {
        let ready = self.surface == Surface::Canvas
            && self.is_canvas_editable()
            && !self.is_create_pending()
            && !self.viewport.read(cx).is_dragging();
        self.scene.clone().filter(|s| ready && s.can_restructure())
    }

    fn canvas_group(&mut self, cx: &mut Context<Self>) {
        let Some(scene) = self.regroupable_scene(cx) else {
            return;
        };
        let cid = self.next_client_id();
        match scene.group_ops(&scene.unlocked(&self.selected_layers), &cid) {
            Ok(ops) if ops.len() > MAX_OPS_PER_CALL => self.toast(
                ToastKind::Warn,
                format!("Too many layers to group at once (limit {MAX_OPS_PER_CALL})"),
                cx,
            ),
            Ok(ops) => self.submit_scene_ops(ops, false, true, false, cx),
            Err(GroupRefusal::Placement) => self.toast(
                ToastKind::Warn,
                "Ink, notebook blocks and components cannot go in a group",
                cx,
            ),
            Err(GroupRefusal::Nothing) => {}
        }
    }

    fn canvas_ungroup(&mut self, cx: &mut Context<Self>) {
        let Some(scene) = self.regroupable_scene(cx) else {
            return;
        };
        let (ops, released) = scene.ungroup_ops(&scene.unlocked(&self.selected_layers));
        if ops.len() > MAX_OPS_PER_CALL {
            self.toast(
                ToastKind::Warn,
                format!("Too many layers to ungroup at once (limit {MAX_OPS_PER_CALL})"),
                cx,
            );
        } else if !ops.is_empty() {
            self.submit_scene_ops(ops, false, false, false, cx);
            self.select_layers(released, false, cx);
        }
    }

    fn delete_layer_by_id(&mut self, id: String, cx: &mut Context<Self>) {
        if !self.is_canvas_editable() {
            return;
        }
        let Some(scene) = self.scene.as_ref() else {
            return;
        };
        let target = vec![id.clone()];
        let ops = scene.delete_selection_ops(&target);
        if ops.is_empty() {
            return;
        }
        self.selected_layers.retain(|sel| sel != &id);
        self.close_color_picker(None, cx);
        self.submit_scene_ops(ops, false, false, false, cx);
    }

    fn nudge_selection(&mut self, dx: f64, dy: f64, cx: &mut Context<Self>) {
        if !self.is_canvas_editable() || self.selected_layers.is_empty() {
            return;
        }
        let (Some(page_id), Some(scene)) = (self.active_page_id.clone(), self.scene.as_ref())
        else {
            return;
        };
        let picked = scene.pickable(&self.selected_layers);
        // In a stack an arrow moves a place, not a pixel.
        if let Some(ops) = scene.stack_step_ops(&picked, dx, dy) {
            self.submit_scene_ops(ops, false, false, false, cx);
            return;
        }
        let ops = scene.move_selection_ops(&picked, dx, dy);
        if ops.is_empty() {
            return;
        }
        let now = cx.background_executor().now();
        let reuse = self.nudge_group.as_ref().is_some_and(|(pid, sel, at, _)| {
            pid == &page_id
                && sel == &self.selected_layers
                && now.duration_since(*at) < Duration::from_millis(600)
        });
        if reuse {
            if let Some((_, _, at, _)) = self.nudge_group.as_mut() {
                *at = now;
            }
        } else {
            self.close_nudge_group();
            self.next_nudge_group_id = self.next_nudge_group_id.wrapping_add(1);
            let gid = self.next_nudge_group_id;
            self.nudge_group = Some((page_id, self.selected_layers.clone(), now, gid));
        }
        self.submit_scene_ops(ops, true, false, false, cx);
    }

    fn submit_scene_ops(
        &mut self,
        ops: Vec<SceneOp>,
        is_nudge: bool,
        select_created: bool,
        enter_inline_text: bool,
        cx: &mut Context<Self>,
    ) {
        if ops.is_empty() || !self.is_canvas_editable() {
            return;
        }
        let (Some(project_id), Some(page_id), Some(scene)) = (
            self.active_project_id.clone(),
            self.active_page_id.clone(),
            self.scene.clone(),
        ) else {
            return;
        };
        if self.is_regroup_pending() && ops.iter().any(places_layers) {
            return;
        }
        let ops = scene.with_layout(scene.tidy_groups(scene.component_ops(ops)));
        if ops.is_empty() {
            return;
        }
        // Undo would now take back this, not what a message is about.
        self.phone_canvas.forget_deleted();
        if ops.len() > MAX_OPS_PER_CALL {
            self.toast(
                ToastKind::Warn,
                format!("Too many layers to change at once (limit {MAX_OPS_PER_CALL})"),
                cx,
            );
            return;
        }
        if !is_nudge {
            self.close_nudge_group();
        }
        let nudge_group = if is_nudge {
            self.nudge_group.as_ref().map(|(_, _, _, gid)| *gid)
        } else {
            None
        };

        self.dispatch_scene_write(
            project_id,
            page_id,
            &scene,
            ops,
            WriteKind::Normal {
                pending: None,
                nudge_group,
                enter_inline_text,
                select_created,
            },
            cx,
        );
    }

    pub fn trigger_undo(&mut self, cx: &mut Context<Self>) {
        self.trigger_undo_redo(true, cx);
    }

    pub fn trigger_redo(&mut self, cx: &mut Context<Self>) {
        self.trigger_undo_redo(false, cx);
    }

    fn trigger_undo_redo(&mut self, undoing: bool, cx: &mut Context<Self>) {
        if !self.is_canvas_editable() || self.is_write_pending() {
            return;
        }
        self.phone_canvas.forget_deleted();
        self.flush_pending_canvas_edits(cx);
        self.viewport.update(cx, |vp, cx| {
            vp.cancel_drag(cx);
        });
        let (Some(project_id), Some(page_id)) =
            (self.active_project_id.clone(), self.active_page_id.clone())
        else {
            return;
        };
        self.close_nudge_group();
        self.close_open_undo_group();
        self.close_color_picker(None, cx);
        let Some(scene) = self.confirmed_scene.clone().or_else(|| self.scene.clone()) else {
            return;
        };

        let replay_res = {
            let history = self.undo_histories.entry(page_id.clone()).or_default();
            if undoing {
                history.undo(scene.as_ref())
            } else {
                history.redo(scene.as_ref())
            }
        };
        let replay = match replay_res {
            Ok(Some(r)) => r,
            Ok(None) => {
                self.sync_undo_redo_ui(cx);
                return;
            }
            Err(e) => {
                self.toast(ToastKind::Error, format!("Undo/Redo error: {e}"), cx);
                self.sync_undo_redo_ui(cx);
                return;
            }
        };

        let ops = replay.ops.clone();
        let kind = if undoing {
            WriteKind::Undo { replay }
        } else {
            WriteKind::Redo { replay }
        };
        self.inspector
            .update(cx, |insp, cx| insp.force_sync_all(cx));
        self.dispatch_scene_write(project_id, page_id, &scene, ops, kind, cx);
    }

    fn dispatch_scene_write(
        &mut self,
        project_id: String,
        page_id: String,
        scene: &DesignScene,
        ops: Vec<SceneOp>,
        mut kind: WriteKind,
        cx: &mut Context<Self>,
    ) {
        if self.api.is_none() {
            if let WriteKind::Normal {
                ref mut pending, ..
            } = kind
            {
                let snap = self.confirmed_scene.as_deref().unwrap_or(scene);
                let history = self.undo_histories.entry(page_id.clone()).or_default();
                match history.capture(snap, &ops) {
                    Ok(p) => *pending = Some(p),
                    Err(e) => {
                        self.toast(ToastKind::Warn, format!("Undo capture skipped: {e}"), cx);
                    }
                }
            }
            let created: Vec<CreatedNode> = ops
                .iter()
                .filter_map(|o| match o {
                    SceneOp::Create { client_id, .. } => {
                        self.next_client_seq += 1;
                        Some(CreatedNode {
                            client_id: client_id.clone(),
                            node_id: format!("{}@1", self.next_client_seq + 100),
                        })
                    }
                    _ => None,
                })
                .collect();
            if let Some(conf) = self.confirmed_scene.clone() {
                self.confirmed_scene = Some(Arc::new(conf.apply_ops(&ops, &created)));
            }
            self.handle_write_success(true, &page_id, &ops, kind, false, &created, cx);
            return;
        }

        let has_create = ops.iter().any(|o| matches!(o, SceneOp::Create { .. }));
        let optimistically_applied = !has_create;
        let mut built = None;
        if optimistically_applied {
            let next_scene = Arc::new(scene.apply_ops(&ops, &[]));
            let base = [&self.scene, &self.confirmed_scene]
                .into_iter()
                .flatten()
                .find(|held| std::ptr::eq(held.as_ref(), scene));
            built = base.map(|base| (Arc::clone(base), Arc::clone(&next_scene)));
            self.apply_scene_arc(next_scene, false, cx);
        }

        self.write_queue.push_back(QueuedSceneWrite {
            project_id,
            page_id,
            ops,
            kind,
            optimistically_applied,
            built,
        });
        self.pump_write_queue(cx);
    }

    fn pump_write_queue(&mut self, cx: &mut Context<Self>) {
        if self.in_flight_write.is_some() {
            return;
        }
        let Some(api) = self.api.clone() else {
            return;
        };
        while let Some(mut item) = self.write_queue.pop_front() {
            let same_context = self.active_project_id.as_deref() == Some(item.project_id.as_str())
                && self.active_page_id.as_deref() == Some(item.page_id.as_str());
            if same_context {
                if let WriteKind::Normal {
                    ref mut pending, ..
                } = item.kind
                {
                    if let Some(snap) = self.confirmed_scene.as_ref().or(self.scene.as_ref()) {
                        let history = self.undo_histories.entry(item.page_id.clone()).or_default();
                        match history.capture(snap.as_ref(), &item.ops) {
                            Ok(p) => *pending = Some(p),
                            Err(e) => {
                                self.toast(
                                    ToastKind::Warn,
                                    format!("Undo capture skipped: {e}"),
                                    cx,
                                );
                            }
                        }
                    }
                }
            }
            let payload = match serde_json::to_value(&item.ops) {
                Ok(v) => v,
                Err(e) => {
                    self.handle_write_error(
                        same_context,
                        &item.page_id,
                        item.kind,
                        item.optimistically_applied,
                        &format!("invalid scene op payload: {e}"),
                        cx,
                    );
                    continue;
                }
            };
            self.next_write_id = self.next_write_id.wrapping_add(1);
            let write_id = self.next_write_id;
            self.in_flight_write = Some(write_id);
            self.in_flight_write_target = Some((item.project_id.clone(), item.page_id.clone()));
            self.in_flight_creates = !item.optimistically_applied;
            self.in_flight_regroups = regroups(&item.ops);
            self.in_flight_built = item.built.take();
            let tx = self.event_tx.clone();
            let api_call = Arc::clone(&api);
            api.spawn_write(async move {
                let result = api_call.write_scene_ops(&item.project_id, payload).await;
                let saved = result.as_ref().map(|_| ()).map_err(Clone::clone);
                let _ = tx.send(AppEvent::SceneOpsCompleted {
                    write_id,
                    project_id: item.project_id,
                    page_id: item.page_id,
                    ops: item.ops,
                    kind: item.kind,
                    optimistically_applied: item.optimistically_applied,
                    result,
                });
                saved
            });
            break;
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn handle_write_success(
        &mut self,
        same_context: bool,
        page_id: &str,
        ops: &[SceneOp],
        kind: WriteKind,
        optimistically_applied: bool,
        created: &[CreatedNode],
        cx: &mut Context<Self>,
    ) {
        let mut new_selection: Option<Vec<String>> = None;
        let mut inline_text_id: Option<String> = None;
        self.edit_refused = false;
        if matches!(kind, WriteKind::Normal { pending: None, .. }) {
            // The history does not hold this edit: Undo would take back an older one.
            self.phone_canvas.forget_deleted();
        }

        match kind {
            WriteKind::Normal {
                pending,
                nudge_group,
                enter_inline_text,
                select_created,
            } => {
                if let Some(p) = pending {
                    if let Some(gid) = nudge_group {
                        if self.open_undo_group.as_ref() != Some(&(page_id.to_owned(), gid)) {
                            self.close_open_undo_group();
                            self.undo_histories
                                .entry(page_id.to_owned())
                                .or_default()
                                .begin_group();
                            self.open_undo_group = Some((page_id.to_owned(), gid));
                        }
                    } else {
                        self.close_open_undo_group();
                    }
                    let history = self.undo_histories.entry(page_id.to_owned()).or_default();
                    if let Err(e) = history.record(p, created) {
                        self.phone_canvas.forget_deleted();
                        self.toast(ToastKind::Warn, format!("Undo record failed: {e}"), cx);
                    }
                }
                if select_created || enter_inline_text {
                    let ids = root_created_ids(ops, created);
                    if enter_inline_text && ids.len() == 1 {
                        inline_text_id = Some(ids[0].clone());
                    }
                    if select_created && !ids.is_empty() {
                        new_selection = Some(ids);
                    }
                }
            }
            WriteKind::Undo { replay } | WriteKind::Redo { replay } => {
                if let Some(history) = self.undo_histories.get_mut(page_id) {
                    history.resolve(&replay, created);
                }
                let recreated = root_created_ids(ops, created);
                if !recreated.is_empty() {
                    new_selection = Some(recreated);
                }
            }
        }

        if same_context {
            // A kit item's main is made by the server; read it in place of the stand-in.
            self.pending_ws_refetch |= components::places_kit_item(ops);
            if !optimistically_applied {
                self.rebuild_optimistic_scene(cx);
            }
            if let Some(sel) = new_selection {
                self.select_layers(sel, true, cx);
            }
            if let Some(tid) = inline_text_id {
                self.viewport
                    .update(cx, |vp, cx| vp.request_inline_text_edit(tid, cx));
            }
            self.sync_undo_redo_ui(cx);
            self.maybe_flush_ws_refetch(cx);
        }
    }

    fn handle_write_error(
        &mut self,
        same_context: bool,
        page_id: &str,
        kind: WriteKind,
        optimistically_applied: bool,
        err: &str,
        cx: &mut Context<Self>,
    ) {
        // The delete may be what failed: Undo would then take back an older edit.
        self.phone_canvas.forget_deleted();
        if let Some(history) = self.undo_histories.get_mut(page_id) {
            match kind {
                WriteKind::Normal { .. } => {}
                WriteKind::Undo { .. } => history.cancel_undo(),
                WriteKind::Redo { .. } => history.cancel_redo(),
            }
        }
        if is_refused_error(err) {
            self.edit_refused = true;
            self.toast(
                ToastKind::Warn,
                "Edit refused: this project is read-only for you",
                cx,
            );
        } else {
            self.toast(ToastKind::Error, format!("Scene write failed: {err}"), cx);
        }
        if same_context {
            if optimistically_applied {
                self.rebuild_optimistic_scene(cx);
            }
            self.pending_ws_refetch = true;
            self.sync_undo_redo_ui(cx);
        }
        cx.notify();
    }

    fn rebuild_optimistic_scene(&mut self, cx: &mut Context<Self>) {
        let Some(mut scene_arc) = self.confirmed_scene.clone() else {
            return;
        };
        for queued in &self.write_queue {
            if queued.optimistically_applied
                && self.active_project_id.as_deref() == Some(queued.project_id.as_str())
                && self.active_page_id.as_deref() == Some(queued.page_id.as_str())
            {
                scene_arc = Arc::new(scene_arc.apply_ops(&queued.ops, &[]));
            }
        }
        self.apply_scene_arc(scene_arc, false, cx);
    }

    fn prune_color_picker_for_scene(&mut self, scene: &DesignScene, cx: &mut Context<Self>) {
        if self
            .color_picker_target
            .as_ref()
            .is_some_and(|(nid, _)| scene.get(nid).is_none())
        {
            self.close_color_picker(None, cx);
        }
    }

    fn apply_scene_arc(
        &mut self,
        scene_arc: Arc<DesignScene>,
        pending_fit: bool,
        cx: &mut Context<Self>,
    ) {
        self.prune_color_picker_for_scene(&scene_arc, cx);
        self.selected_layers = scene_arc.keep_selection(&self.selected_layers);
        let sel = self.selected_layers.clone();
        self.scene = Some(Arc::clone(&scene_arc));
        let (cu, cr) = self.undo_redo_flags();
        self.left_rail.update(cx, |rail, cx| {
            rail.set_scene(Some(Arc::clone(&scene_arc)), cx);
            rail.set_selected_layers(sel.clone(), false, cx);
        });
        self.viewport.update(cx, |vp, cx| {
            vp.set_scene(Some(Arc::clone(&scene_arc)), pending_fit, cx);
            vp.set_selected_layers(sel.clone(), cx);
            vp.set_undo_redo(cu, cr, cx);
        });
        self.inspector.update(cx, |insp, cx| {
            insp.set_state(Some(scene_arc), sel, cx);
        });
        cx.notify();
    }

    fn is_text_input_focused(&self, window: &Window, cx: &App) -> bool {
        self.modal.is_some()
            || self.share.is_some()
            || self.palette_open
            || self.workspace_editing
            || self.viewport.read(cx).is_editing_text()
            || self.inspector.read(cx).is_any_input_focused(window, cx)
            || self.left_rail.read(cx).is_search_focused(window, cx)
            || (self.color_picker_target.is_some()
                && self.color_picker.read(cx).is_hex_focused(window, cx))
            || self.search_input.focus_handle(cx).is_focused(window)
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

    pub fn open_join_project_modal(&mut self, window: Option<&mut Window>, cx: &mut Context<Self>) {
        self.open_modal_with_value(AppModal::JoinProject, String::new(), window, cx);
    }

    pub fn toggle_new_project_visibility(&mut self, cx: &mut Context<Self>) {
        if let Some(AppModal::NewProject { public }) = &mut self.modal {
            *public = !*public;
            cx.notify();
        }
    }

    pub fn open_project_settings_modal(
        &mut self,
        id: String,
        title: String,
        archived: bool,
        window: Option<&mut Window>,
        cx: &mut Context<Self>,
    ) {
        self.open_modal_with_value(
            AppModal::ProjectSettings {
                id,
                title: title.clone(),
                archived,
            },
            title,
            window,
            cx,
        );
    }

    pub fn open_rename_layer_modal(
        &mut self,
        id: String,
        current_title: String,
        window: Option<&mut Window>,
        cx: &mut Context<Self>,
    ) {
        self.open_modal_with_value(
            AppModal::RenameLayer {
                id,
                current_title: current_title.clone(),
            },
            current_title,
            window,
            cx,
        );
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
            if matches!(
                &self.modal,
                Some(AppModal::ProjectSettings { id: mid, .. }) if mid == &id
            ) {
                self.modal_busy = true;
            }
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
        } else {
            if let Some(p) = self.projects.iter_mut().find(|p| p.id == id) {
                p.archived = false;
            }
            if matches!(
                &self.modal,
                Some(AppModal::ProjectSettings { id: mid, .. }) if mid == &id
            ) {
                self.modal = None;
                self.modal_error = None;
                self.pending_root_focus = true;
            }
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
                styles: Default::default(),
                revision: None,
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
                        ..ProjectEntry::default()
                    };
                    self.projects.insert(0, entry);
                    self.modal = None;
                    self.open_project(id, window, cx);
                    return;
                }
            }
            AppModal::JoinProject => {
                let invite = typed.trim().to_owned();
                if invite.is_empty() {
                    self.modal_error = Some("Enter a cboard://join?... invite link.".to_owned());
                    cx.notify();
                    return;
                }
                if let Some(api) = self.api.clone() {
                    self.modal_busy = true;
                    let tx = self.event_tx.clone();
                    let api_call = Arc::clone(&api);
                    api.spawn_future(async move {
                        let res = api_call.join_project_relay(&invite).await;
                        let _ = tx.send(AppEvent::ProjectJoined(res));
                    });
                } else {
                    self.modal_error = Some("Cannot join an invite while offline.".to_owned());
                    cx.notify();
                    return;
                }
            }
            AppModal::RenameProject { id, .. } | AppModal::ProjectSettings { id, .. } => {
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
                    if self.prefs.last_active_project.as_deref() == Some(id.as_str()) {
                        self.prefs.last_active_project = None;
                        self.persist_prefs();
                    }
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
                    if self.prefs.last_active_project.as_deref() == Some(id.as_str()) {
                        self.prefs.last_active_project = None;
                        self.persist_prefs();
                    }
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
                            deleted_page: None,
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
                    let deleted_id = id.clone();
                    let tx = self.event_tx.clone();
                    let api_call = Arc::clone(&api);
                    api.spawn_future(async move {
                        let res = api_call.write_scene_ops(&pid, ops).await.map(|_| ());
                        let _ = tx.send(AppEvent::PageMutated {
                            project_id: pid,
                            next_page,
                            deleted_page: Some(deleted_id),
                            result: res,
                        });
                    });
                } else {
                    self.undo_histories.remove(&id);
                    self.pages.retain(|p| p.id != id);
                    let pages = self.pages.clone();
                    let resp = SceneResponse {
                        nodes: Vec::new(),
                        truncated: false,
                        canvases: pages.iter().map(|p| p.id.clone()).collect(),
                        designs: pages.iter().map(|p| p.id.clone()).collect(),
                        design_pages: pages,
                        styles: Default::default(),
                        revision: None,
                    };
                    self.modal = None;
                    self.apply_scene_response(&pid, next_page.as_deref(), resp, false, cx);
                }
            }
            AppModal::RenameLayer { id, .. } => {
                if !self.is_canvas_editable() {
                    self.close_modal(window, cx);
                    return;
                }
                let ops = self
                    .scene
                    .as_ref()
                    .and_then(|s| s.get(&id))
                    .and_then(|layer| rename_layer_ops(layer, &typed));
                self.modal = None;
                self.modal_error = None;
                if let Some(ops) = ops {
                    self.submit_scene_ops(ops, false, false, false, cx);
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

    pub fn palette_index_for_test(&self) -> usize {
        self.palette_index
    }

    pub fn open_palette(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.palette_open = true;
        self.palette_query.clear();
        self.palette_index = 0;
        self.reset_palette_search();
        self.palette_scroll.scroll_to_item(0);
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

    fn step_palette_index(&mut self, forward: bool, window: &mut Window, cx: &mut Context<Self>) {
        let count = self.palette_row_count();
        self.palette_index = step_selection(self.palette_index, count, forward);
        self.scroll_to_palette_row();
        self.palette_input.update(cx, |state, cx| {
            state.focus(window, cx);
        });
        cx.notify();
    }

    fn activate_selected_palette_command(&mut self, cx: &mut Context<Self>) {
        let all = self.palette_commands();
        let shown = filter_commands(&all, &self.palette_query);
        match shown.get(self.palette_index) {
            Some(cmd) => {
                let kind = cmd.kind.clone();
                self.execute_command_with_window(kind, None, cx);
            }
            None => self.activate_search_hit(cx),
        }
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
            CommandKind::Share => self.open_share(cx),
            CommandKind::NewNotebook => self.create_notes(false, window_opt.as_deref_mut(), cx),
            CommandKind::NewDocument => self.create_notes(true, window_opt.as_deref_mut(), cx),
            what @ (CommandKind::ExportDocument(_)
            | CommandKind::ExportCanvas(_)
            | CommandKind::ExportNotebook(_)) => {
                self.start_export(what, window_opt.as_deref_mut(), cx)
            }
            CommandKind::ToggleTheme => {
                let next = match self.theme_mode {
                    AppThemeMode::AshDark => ThemePreference::Light,
                    AppThemeMode::Light => ThemePreference::Dark,
                };
                self.set_theme_preference(next, window_opt.as_deref_mut(), cx);
            }
            CommandKind::ToggleSidebars => self.toggle_sidebars(window_opt.as_deref_mut(), cx),
            CommandKind::Present => self.present(cx),
            CommandKind::ZoomFit => self.viewport.update(cx, |vp, cx| vp.zoom_fit(cx)),
            CommandKind::ZoomReset => self.viewport.update(cx, |vp, cx| vp.zoom_reset(cx)),
            CommandKind::ZoomIn => self.viewport.update(cx, |vp, cx| vp.zoom_by_step(true, cx)),
            CommandKind::ZoomOut => self
                .viewport
                .update(cx, |vp, cx| vp.zoom_by_step(false, cx)),
            CommandKind::Undo => self.trigger_undo(cx),
            CommandKind::Group => self.canvas_group(cx),
            CommandKind::WrapStack => self.canvas_wrap_stack(cx),
            CommandKind::CopyCss => self.copy_layer_css(cx),
            CommandKind::Ungroup => self.canvas_ungroup(cx),
            CommandKind::Redo => self.trigger_redo(cx),
            CommandKind::RefreshProjects => self.refresh_projects(cx),
            CommandKind::Quit => cx.defer(lifecycle::quit),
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

    /// Resizes the rail being dragged to the pointer at window x `cur_x`; dragging it under the
    /// collapse threshold closes it and ends the drag, keeping its saved open width.
    fn apply_sidebar_drag(&mut self, drag: SidebarDrag, cur_x: f32, cx: &mut Context<Self>) {
        let delta = cur_x - drag.start_x;
        let collapsed = match drag.side {
            ResizeSide::Left => self.sidebar.drag_left_width(drag.start_width + delta),
            ResizeSide::Right => self.sidebar.drag_right_width(drag.start_width - delta),
        };
        if collapsed {
            match drag.side {
                ResizeSide::Left => self.sidebar.left_width = drag.start_width,
                ResizeSide::Right => self.sidebar.right_width = drag.start_width,
            }
            self.sidebar_drag = None;
            self.prefs.apply_sidebar(self.sidebar);
            self.persist_prefs();
        }
        self.sync_sidebar_entities(cx);
        cx.notify();
    }

    /// Moves a rail drag started by a view's resize handle to window x `x`, as the pointer would.
    /// A view starts its drag by an event that runs when the click's update ends, so tests send
    /// the moves in a later step.
    pub fn drag_sidebar_to_for_test(&mut self, x: f32, cx: &mut Context<Self>) -> bool {
        let Some(drag) = self.sidebar_drag else {
            return false;
        };
        self.apply_sidebar_drag(drag, x, cx);
        true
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
            self.apply_sidebar_drag(drag, ev.position.x.into(), cx);
            return;
        }
        if self.color_picker.read(cx).is_dragging() {
            let emitted = self
                .color_picker
                .update(cx, |cp, cx| cp.finish_mouse_move(ev, cx));
            if let Some(emitted) = emitted {
                self.handle_color_picker_event(&emitted, cx);
            }
            return;
        }
        if self.viewport.read(cx).is_dragging() {
            let emitted = self
                .viewport
                .update(cx, |vp, cx| vp.finish_mouse_move(ev, cx));
            if let Some(emitted) = emitted {
                self.handle_viewport_event(emitted, cx);
            }
        }
    }

    fn handle_rail_event(&mut self, ev: LeftRailEvent, cx: &mut Context<Self>) {
        match ev {
            LeftRailEvent::SelectLayers(ids) => {
                self.set_selection(ids, false, false, true, cx);
            }
            LeftRailEvent::ZoomToLayer(id) => self.zoom_to_layer_from_rail(&id, cx),
            LeftRailEvent::SwitchPage(id) => self.switch_page_from_rail(id, cx),
            LeftRailEvent::CreatePage => self.create_canvas_page(cx),
            LeftRailEvent::RenamePage(page) => self.open_rename_page_modal(page, None, cx),
            LeftRailEvent::DeletePage(page) => self.open_delete_page_modal(page, None, cx),
            LeftRailEvent::RenameLayer { id, current_name } => {
                self.open_rename_layer_modal(id, current_name, None, cx);
            }
            LeftRailEvent::DeleteLayer(id) => self.delete_layer_by_id(id, cx),
            LeftRailEvent::ToggleFlag { ids, flag } => self.toggle_layer_flag(&ids, flag, cx),
            LeftRailEvent::Component(action) => self.run_component_action(action, cx),
        }
    }

    fn handle_viewport_event(&mut self, ev: CanvasViewportEvent, cx: &mut Context<Self>) {
        match ev {
            CanvasViewportEvent::SelectionChanged(ids) => {
                self.set_selection(ids, true, true, false, cx);
            }
            CanvasViewportEvent::CommitMove { ids, dx, dy } => {
                self.commit_canvas_move(&ids, dx, dy, cx);
                self.maybe_flush_ws_refetch(cx);
            }
            CanvasViewportEvent::CommitStackDrop(ops) => {
                self.submit_scene_ops(ops, false, false, false, cx);
                self.maybe_flush_ws_refetch(cx);
            }
            CanvasViewportEvent::CommitResize { id, new_world } => {
                self.commit_canvas_resize(&id, new_world, cx);
                self.maybe_flush_ws_refetch(cx);
            }
            CanvasViewportEvent::CommitCreate { tool, world_box } => {
                self.commit_canvas_create(tool, world_box, cx);
                self.maybe_flush_ws_refetch(cx);
            }
            CanvasViewportEvent::CommitPreset { preset, center } => {
                self.commit_canvas_preset(preset, center, cx);
                self.maybe_flush_ws_refetch(cx);
            }
            CanvasViewportEvent::CommitTextEdit {
                id,
                old_text,
                new_text,
            } => {
                self.commit_text_edit(&id, &old_text, &new_text, cx);
            }
            CanvasViewportEvent::RestoreRootFocus => {
                if self.modal.is_none() && !self.palette_open {
                    self.pending_root_focus = true;
                    cx.notify();
                }
            }
            CanvasViewportEvent::DragEnded => {
                self.maybe_flush_ws_refetch(cx);
            }
            CanvasViewportEvent::UserNavigated => self.stop_following(cx),
            CanvasViewportEvent::RequestExport(format) => self.export_canvas(format, cx),
            CanvasViewportEvent::RequestUndo => {
                self.trigger_undo(cx);
            }
            CanvasViewportEvent::RequestRedo => {
                self.trigger_redo(cx);
            }
            CanvasViewportEvent::RequestPresent => self.present(cx),
            CanvasViewportEvent::EyedropperPick(hex) => {
                self.apply_eyedropper_pick(&hex, cx);
            }
            CanvasViewportEvent::Component(action) => {
                self.run_component_action(action, cx);
                self.maybe_flush_ws_refetch(cx);
            }
        }
    }

    fn handle_color_picker_event(&mut self, ev: &ColorPickerEvent, cx: &mut Context<Self>) {
        match ev {
            ColorPickerEvent::Preview(val) => {
                self.preview_color_picker(val, cx);
            }
            ColorPickerEvent::Commit(val) => {
                self.commit_color_picker(val, cx);
            }
            ColorPickerEvent::ToggleEyedropper => {
                self.toggle_eyedropper(cx);
            }
            ColorPickerEvent::Close => {
                self.close_color_picker(None, cx);
            }
        }
    }

    fn on_root_mouse_up(
        &mut self,
        button: MouseButton,
        pos: gpui_kit::Point<Pixels>,
        modifiers: gpui_kit::Modifiers,
        cx: &mut Context<Self>,
    ) {
        if button == MouseButton::Left && self.sidebar_drag.take().is_some() {
            self.prefs.apply_sidebar(self.sidebar);
            self.persist_prefs();
            cx.notify();
            return;
        }
        if self.color_picker.read(cx).is_dragging() {
            let emitted = self
                .color_picker
                .update(cx, |cp, cx| cp.finish_mouse_up(button, cx));
            if let Some(emitted) = emitted {
                self.handle_color_picker_event(&emitted, cx);
            }
            return;
        }
        if self.viewport.read(cx).is_dragging() {
            let events = self
                .viewport
                .update(cx, |vp, cx| vp.finish_mouse_up(button, pos, modifiers, cx));
            for ev in events {
                self.handle_viewport_event(ev, cx);
            }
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

    fn on_key_down(&mut self, ev: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        if self.palette_open {
            let count = self.palette_row_count();
            match ev.keystroke.key.as_str() {
                "down" => {
                    self.palette_index = step_selection(self.palette_index, count, true);
                    self.scroll_to_palette_row();
                    cx.notify();
                }
                "up" => {
                    self.palette_index = step_selection(self.palette_index, count, false);
                    self.scroll_to_palette_row();
                    cx.notify();
                }
                "tab" => {
                    let forward = !ev.keystroke.modifiers.shift;
                    self.palette_index = step_selection(self.palette_index, count, forward);
                    self.scroll_to_palette_row();
                    self.palette_input.update(cx, |state, cx| {
                        state.focus(window, cx);
                    });
                    cx.stop_propagation();
                    cx.notify();
                }
                _ => {}
            }
            return;
        }
        let m = ev.keystroke.modifiers;
        if self.share.is_some() {
            return;
        }
        if m.control
            && m.alt
            && ev.keystroke.key == "n"
            && self.active_project_id.is_some()
            && self.modal.is_none()
        {
            self.create_notes(false, Some(window), cx);
            return;
        }
        if (m.control || m.platform)
            && !m.alt
            && !m.shift
            && self.active_project_id.is_some()
            && self.modal.is_none()
        {
            let tab = match ev.keystroke.key.as_str() {
                "1" => Some(0),
                "2" => Some(1),
                "3" => Some(2),
                "4" => Some(3),
                _ => None,
            };
            if let Some((surface, _)) = tab.and_then(|i| Surface::PROJECT_TABS.get(i).copied()) {
                self.switch_surface(surface, Some(window), cx);
                return;
            }
        }
        if self.surface == Surface::Graph
            && ev.keystroke.key == "1"
            && m.shift
            && !m.control
            && !m.platform
            && !m.alt
            && !self.is_text_input_focused(window, cx)
        {
            if let Some(graph) = &self.graph {
                graph.update(cx, |g, cx| g.fit(cx));
            }
            return;
        }
        if self.surface == Surface::Graph
            && ev.keystroke.key == "/"
            && !m.control
            && !m.platform
            && !m.alt
            && !self.is_text_input_focused(window, cx)
        {
            if let Some(graph) = &self.graph {
                graph.update(cx, |g, cx| g.focus_search(window, cx));
            }
            return;
        }
        if self.surface != Surface::Canvas
            || self.is_text_input_focused(window, cx)
            || ev.keystroke.modifiers.control
            || ev.keystroke.modifiers.alt
            || ev.keystroke.modifiers.platform
        {
            return;
        }
        let key = ev.keystroke.key.as_str();
        if key == "space" {
            self.viewport
                .update(cx, |vp, cx| vp.set_space_held(true, cx));
            return;
        }
        if key == "i" {
            self.toggle_eyedropper(cx);
            return;
        }
        if let Some(tool) = CanvasTool::for_key(key) {
            self.viewport.update(cx, |vp, cx| vp.set_tool(tool, cx));
        }
    }

    fn on_key_up(&mut self, ev: &KeyUpEvent, _window: &mut Window, cx: &mut Context<Self>) {
        if ev.keystroke.key == "space" {
            self.viewport
                .update(cx, |vp, cx| vp.set_space_held(false, cx));
        }
    }
}

impl Render for CboardApp {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.note_failures(cx);
        self.follow_window_size(window, cx);
        crate::touch_input::follow_last_input(window, cx);
        if let Some(initial_val) = self.pending_modal_input_init.take() {
            self.modal_input.update(cx, |input, cx| {
                input.set_value(initial_val, window, cx);
                input.focus(window, cx);
            });
        } else if self.pending_root_focus {
            self.pending_root_focus = false;
            self.focus_handle.focus(window, cx);
        }
        self.sync_presentation(cx);
        // A presentation that just ended asks for the focus back.
        if std::mem::take(&mut self.pending_root_focus) {
            self.focus_handle.focus(window, cx);
        }
        if let Some(presentation) = self.render_presentation(window, cx) {
            return presentation;
        }
        if let Some(initial_url) = self.pending_share_relay_url_init.take() {
            self.share_relay_url_input.update(cx, |input, cx| {
                input.set_value(initial_url, window, cx);
            });
        }
        if self.pending_share_relay_admin_clear {
            self.pending_share_relay_admin_clear = false;
            self.share_relay_admin_input.update(cx, |input, cx| {
                input.set_value(String::new(), window, cx);
            });
        }
        let modal_input_value = self.modal_input.read(cx).value().to_string();
        let p = palette(self.theme_mode);
        let active_title = self.active_project_title();
        let data_dir_str = self
            .data_dir
            .as_ref()
            .map(|d| d.to_string_lossy().into_owned());
        let is_loopback = is_loopback_base_url(&self.server_url);

        if self.surface != Surface::Graph {
            if let Some(graph) = self.graph.take() {
                self.saved_graph_state = Some(graph.read(cx).save_state(cx));
            }
        }
        if self.surface != Surface::Documents || self.docs_tab == DocsTab::Agents {
            self.docs = None;
            self.leave_user_docs(cx);
        } else if self.docs_mine() {
            self.docs = None;
            if let Some(project) = self.active_project_id.clone() {
                if self.user_docs.is_none() {
                    let api = self.api.clone();
                    let selection = self.user_doc_selection.clone();
                    let seed = self.notebooks_seed.clone();
                    let view = cx.new(|cx| {
                        NotebooksView::new_documents(api, project, selection, seed, window, cx)
                    });
                    self.give_ink_presets(
                        &view,
                        |p| &mut p.annotate_ink_presets,
                        |a| &mut a.annotate_ink_session,
                        cx,
                    );
                    cx.subscribe(&view, |this, _, ev: &NotebookSelectionChanged, _| {
                        this.user_doc_selection = ev.0.clone();
                    })
                    .detach();
                    cx.subscribe(&view, |this, _, ev: &StartNotebooksSidebarResize, cx| {
                        this.start_sidebar_resize(ResizeSide::Left, ev.0, cx);
                    })
                    .detach();
                    // A cite chip: a repo doc opens in Workspace docs, a graph node in the graph.
                    cx.subscribe(&view, |this, _, ev: &OpenCiteTarget, cx| {
                        this.open_cite(&ev.0, cx)
                    })
                    .detach();
                    self.user_docs = Some(view);
                }
                if let Some(mine) = self.user_docs.as_ref() {
                    let editable = self.is_canvas_editable();
                    mine.update(cx, |n, cx| {
                        n.set_sidebar(
                            self.shown_sidebar().left_open,
                            self.shown_sidebar().left_width,
                            cx,
                        );
                        n.set_editable(editable, cx);
                    });
                }
            }
        } else {
            self.leave_user_docs(cx);
        }
        if self.surface != Surface::Notebooks {
            self.leave_notebooks(cx);
        } else if let Some(project) = self.active_project_id.clone() {
            if self.notebooks.is_none() {
                let api = self.api.clone();
                let selection = self.notebook_selection.clone();
                let seed = self.notebooks_seed.clone();
                let view =
                    cx.new(|cx| NotebooksView::new(api, project, selection, seed, window, cx));
                self.give_ink_presets(&view, |p| &mut p.ink_presets, |a| &mut a.ink_session, cx);
                // The view may have picked a notebook before this subscription existed.
                self.notebook_selection = view.read(cx).state().selection.clone();
                cx.subscribe(&view, |this, _, ev: &NotebookSelectionChanged, _| {
                    this.notebook_selection = ev.0.clone();
                })
                .detach();
                cx.subscribe(&view, |this, _, ev: &StartNotebooksSidebarResize, cx| {
                    this.start_sidebar_resize(ResizeSide::Left, ev.0, cx);
                })
                .detach();
                cx.subscribe(&view, |this, _, ev: &OpenCiteTarget, cx| {
                    this.open_cite(&ev.0, cx)
                })
                .detach();
                self.notebooks = Some(view);
            }
            if let Some(notebooks) = self.notebooks.as_ref() {
                let editable = self.is_canvas_editable();
                notebooks.update(cx, |n, cx| {
                    n.set_sidebar(
                        self.shown_sidebar().left_open,
                        self.shown_sidebar().left_width,
                        cx,
                    );
                    n.set_editable(editable, cx);
                });
            }
        }
        if let (Some(api), Some(project)) = (self.api.clone(), self.active_project_id.clone()) {
            match self.surface {
                Surface::Graph => {
                    if self.jump.is_some()
                        && !self.reveal_right_panel_if_narrow()
                        && !self.sidebar.right_open
                    {
                        self.sidebar.right_open = true;
                        self.prefs.apply_sidebar(self.sidebar);
                        self.persist_prefs();
                    }
                    let shown = self.shown_sidebar();
                    let graph = self.graph.get_or_insert_with(|| {
                        let saved = self.saved_graph_state.take();
                        let display = self.prefs.graph_display;
                        let seen = self.prefs.graph_seen(&project);
                        let view = cx.new(|cx| {
                            let mut v = GraphView::new(api, project, self.theme_mode, window, cx);
                            v.set_display(display, window, cx);
                            v.set_seen(seen);
                            if let Some(st) = saved {
                                v.restore_state(st, window, cx);
                            }
                            v
                        });
                        cx.subscribe(&view, |this, _, ev: &GraphDisplayChanged, _| {
                            this.prefs.graph_display = ev.0;
                            this.persist_prefs();
                        })
                        .detach();
                        cx.subscribe(&view, |this, _, ev: &GraphSeen, _| {
                            let ids = this.projects.iter().map(|p| p.id.as_str());
                            this.prefs.see_graph(&ev.project, ev.revision, ids);
                            this.persist_prefs();
                        })
                        .detach();
                        cx.subscribe(&view, |this, _, ev: &OpenWorkspaceDoc, cx| {
                            this.open_destination(Destination::Workspace(ev.0.clone()), cx);
                        })
                        .detach();
                        cx.subscribe(&view, |this, _, ev: &OpenBoardElement, cx| {
                            this.open_board_element(&ev.board_id, &ev.element_id, cx);
                        })
                        .detach();
                        cx.subscribe(&view, |this, _, ev: &StartGraphSidebarResize, cx| {
                            this.start_sidebar_resize(ResizeSide::Right, ev.0, cx);
                        })
                        .detach();
                        cx.subscribe(&view, |this, _, ev: &GraphSheetWanted, cx| {
                            this.follow_graph_sheet(*ev, cx);
                        })
                        .detach();
                        view
                    });
                    let phone = self.narrow.class() == SizeClass::Phone;
                    graph.update(cx, |g, cx| {
                        g.set_mode(self.theme_mode, cx);
                        g.set_phone(phone, cx);
                        g.set_inspector_sidebar(shown.right_open, shown.right_width, cx);
                        if let Some(id) = self.jump.take() {
                            g.jump(id, cx);
                        }
                    });
                    self.keep_node_sheet(cx);
                }
                // Only for the Workspace tab: made while My documents shows, it would be dropped and
                // made again on every frame.
                Surface::Documents if self.docs_tab == DocsTab::Workspace => {
                    if self.docs.is_none() {
                        let docs = cx.new(|cx| DocsView::new(api, project, cx));
                        cx.subscribe(&docs, |this, _, ev: &JumpToNode, cx| {
                            this.open_destination(Destination::Node(ev.0.clone()), cx);
                        })
                        .detach();
                        cx.subscribe(&docs, |this, _, ev: &StartDocsSidebarResize, cx| {
                            this.start_sidebar_resize(ResizeSide::Left, ev.0, cx);
                        })
                        .detach();
                        self.docs = Some(docs);
                    }
                    let shown = self.shown_sidebar();
                    if let Some(docs) = self.docs.as_ref() {
                        docs.update(cx, |d, cx| {
                            d.set_sidebar(shown.left_open, shown.left_width, cx);
                            if let Some(path) = self.open_doc_path.take() {
                                d.open_path(path, cx);
                            }
                        });
                    }
                }
                _ => {}
            }
        }
        if let Some(document) = self.pending_create {
            let target = if document {
                self.user_docs.clone()
            } else {
                self.notebooks.clone()
            };
            if let Some(view) = target {
                self.pending_create = None;
                view.update(cx, |n, cx| n.create_notebook(cx));
            }
        }
        self.sync_agent_docs(cx);
        self.open_pending_note(cx);
        self.run_pending_export(cx);
        let body: AnyElement = match self.surface {
            Surface::Home => render_home(
                p,
                &self.projects,
                self.projects_loading,
                self.is_projects_refresh_spinning(),
                self.projects_spin_gen,
                self.projects_error.as_deref(),
                &self.server_url,
                self.project_scope,
                &self.session_principal,
                self.prefs.last_active_project.as_deref(),
                &self.search_input,
                self.importing,
                cx,
            ),
            Surface::Canvas => render_canvas_surface(
                p,
                self.inline_sidebar(),
                self.page_width(window),
                &self.left_rail,
                &self.viewport,
                &self.inspector,
                (self.color_picker_target.is_some()
                    && self.narrow.open() != Some(ResizeSide::Right))
                .then_some(&self.color_picker),
                &self.presence.overlay,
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
                    copies: self.copies.as_ref().map(|c| (c.last_copy(), c.error())),
                    server_healthy: self.server_healthy,
                    session_name: &self.session_name,
                    project_role: self.project_role.as_deref(),
                    active_project_id: self.active_project_id.as_deref(),
                    active_project_title: active_title.as_deref(),
                    project_synced: self
                        .projects
                        .iter()
                        .find(|p| Some(&p.id) == self.active_project_id.as_ref())
                        .map(|p| p.synced),
                    workspace_root: self.workspace_root.as_ref(),
                    workspace_loading: self.workspace_loading,
                    workspace_editing: self.workspace_editing,
                    workspace_error: self.workspace_error.as_deref(),
                    workspace_input: &self.workspace_input,
                    is_loopback,
                    close_to_tray: self.prefs.close_to_tray,
                    tray_shown: lifecycle::tray_shown(cx),
                    mcp_copied: self.mcp_copied,
                    update_line: self.updater.read(cx).status_line(),
                    update_checking: self.updater.read(cx).status() == CheckStatus::Checking,
                    check_for_updates: self.prefs.check_for_updates,
                    cli_tool: self.cli_keeper.as_ref().map(|k| k.read(cx).view()),
                    draw_with_finger: self.prefs.draw_with_finger,
                    scroll_handle: &self.settings_scroll,
                    phone: self.size_class() == SizeClass::Phone,
                    page_open: self.settings_page_open,
                },
                cx,
            ),
            Surface::Graph => self
                .graph
                .clone()
                .map(|v| v.into_any_element())
                .unwrap_or_else(|| {
                    div()
                        .child("Open a project to explore its graph")
                        .into_any_element()
                }),
            Surface::Documents => {
                let content = match self.docs_tab {
                    DocsTab::Mine => self.user_docs.clone().map(|v| v.into_any_element()),
                    DocsTab::Workspace => self.docs.clone().map(|v| v.into_any_element()),
                    DocsTab::Agents => self.agent_docs.clone().map(|v| v.into_any_element()),
                }
                .unwrap_or_else(|| {
                    div()
                        .child("Open a project to read its documents")
                        .into_any_element()
                });
                div()
                    .size_full()
                    .flex()
                    .flex_col()
                    .child(self.render_docs_tabs(p, cx))
                    .child(div().flex_1().min_h_0().child(content))
                    .into_any_element()
            }
            Surface::Notebooks => self
                .notebooks
                .clone()
                .map(|v| v.into_any_element())
                .unwrap_or_else(|| {
                    div()
                        .child("Open a project to open its notebooks")
                        .into_any_element()
                }),
        };

        let window_title = match active_title.as_deref() {
            Some(t) => format!("cboard — {t}"),
            None => "cboard".to_owned(),
        };

        let modal_open = self.modal.is_some() || self.share.is_some();
        let phone = self.size_class() == SizeClass::Phone;
        let body = self.narrow_body(body, p, self.page_width(window), cx);
        let banner = (self.active_project_id.is_some() && self.conn == ConnState::ReadOnly)
            .then(|| read_only_banner(p));
        let below_toasts = self.below_toasts(window);
        let insets = self.insets(window).effective();

        let root = div()
            .id("cboard-root")
            .track_focus(&self.focus_handle)
            .when(
                matches!(self.surface, Surface::Canvas | Surface::Graph)
                    && !self.palette_open
                    && !modal_open,
                |this| this.key_context("CanvasWorkspace"),
            )
            .when(
                self.surface == Surface::Notebooks && !self.palette_open && !modal_open,
                |this| this.key_context("NotebooksWorkspace"),
            )
            .size_full()
            .relative()
            .flex()
            .flex_col()
            .bg(p.bg_app)
            .text_color(p.text)
            .on_action(cx.listener(|this, _: &TogglePalette, window, cx| {
                if this.modal.is_some() || this.share.is_some() {
                    return;
                }
                // Ctrl+K is Link while a document block is open (a binding without a context
                // outranks one with it, so the redirect lives here). Escape then Ctrl+K opens the palette.
                if this.surface == Surface::Documents && this.docs_mine() && !this.palette_open {
                    if let Some(docs) = this.user_docs.clone() {
                        if docs.read(cx).is_editing_block() || docs.read(cx).doc_all() {
                            docs.update(cx, |n, cx| {
                                n.toggle_mark(crate::doc_text::Mark::Link, window, cx)
                            });
                            return;
                        }
                    }
                }
                if this.palette_open {
                    this.close_palette(window, cx);
                } else {
                    this.open_palette(window, cx);
                }
            }))
            .on_action(cx.listener(|this, _: &ToggleSidebars, window, cx| {
                // Ctrl+\ is Clear formatting while a document block is open (this binding has no
                // context, so it outranks the Documents view's own).
                if this.surface == Surface::Documents
                    && this.docs_mine()
                    && !this.palette_open
                    && this.modal.is_none()
                    && this.share.is_none()
                {
                    if let Some(docs) = this.user_docs.clone() {
                        if docs.read(cx).is_editing_block() {
                            docs.update(cx, |n, cx| n.clear_formatting(window, cx));
                            return;
                        }
                    }
                }
                if (this.surface.has_left_sidebar() || this.surface.has_right_sidebar())
                    && !this.palette_open
                    && this.modal.is_none()
                    && this.share.is_none()
                {
                    this.toggle_sidebars(Some(window), cx);
                } else {
                    cx.propagate();
                }
            }))
            .on_action(cx.listener(|this, _: &PaletteNext, window, cx| {
                if this.palette_open {
                    this.step_palette_index(true, window, cx);
                } else {
                    cx.propagate();
                }
            }))
            .on_action(cx.listener(|this, _: &PalettePrev, window, cx| {
                if this.palette_open {
                    this.step_palette_index(false, window, cx);
                } else {
                    cx.propagate();
                }
            }))
            .on_action(cx.listener(|this, _: &CloseOverlay, window, cx| {
                if this.share.is_some() {
                    this.close_share(cx);
                } else if this.modal.is_some() {
                    this.close_modal(Some(window), cx);
                } else if this.restore_dialog.is_some() {
                    this.close_restore_dialog(window, cx);
                } else if this.palette_open {
                    this.close_palette(window, cx);
                } else if this.close_phone_sheet(cx) {
                    // Closed the sheet over a phone's page.
                } else if this.viewport.read(cx).is_eyedropper_armed() {
                    this.set_eyedropper(false, cx);
                } else if this.color_picker_target.is_some() {
                    this.close_color_picker(Some(window), cx);
                } else if this.viewport.read(cx).is_editing_text() {
                    let events = this.viewport.update(cx, |vp, cx| {
                        vp.finish_inline_text_edit(Some(window), false, cx)
                    });
                    for ev in events {
                        this.handle_viewport_event(ev, cx);
                    }
                } else if this.is_following() {
                    this.stop_following(cx);
                } else if this.surface == Surface::Canvas && this.viewport.read(cx).is_dragging() {
                    if this.viewport.update(cx, |vp, cx| vp.cancel_drag(cx)) {
                        this.maybe_flush_ws_refetch(cx);
                    }
                } else if this.surface == Surface::Canvas
                    && this.inspector.read(cx).is_any_input_focused(window, cx)
                {
                    this.inspector
                        .update(cx, |insp, cx| insp.revert_dirty_and_sync(window, cx));
                    this.focus_handle.focus(window, cx);
                } else if this.surface == Surface::Settings && this.workspace_editing {
                    this.cancel_workspace_edit(Some(window), cx);
                } else if this.surface == Surface::Canvas
                    && this
                        .left_rail
                        .update(cx, |rail, cx| rail.close_context_menu(cx))
                {
                    // Closed left-rail context menu.
                } else if this
                    .notebooks
                    .as_ref()
                    .is_some_and(|n| n.update(cx, |n, cx| n.close_context_menu(cx)))
                    || this
                        .user_docs
                        .as_ref()
                        .is_some_and(|n| n.update(cx, |n, cx| n.close_context_menu(cx)))
                {
                    // Closed a Notebooks or Documents row menu.
                } else if this.close_narrow_overlay(window, cx) {
                    // Closed a panel lying over the page.
                } else if this.surface == Surface::Graph {
                    if let Some(graph) = &this.graph {
                        if !graph.update(cx, |g, cx| g.clear_selection(cx)) {
                            cx.propagate();
                        }
                    } else {
                        cx.propagate();
                    }
                } else if this.surface == Surface::Canvas
                    && this.viewport.read(cx).tool() != CanvasTool::Select
                {
                    this.viewport
                        .update(cx, |vp, cx| vp.set_tool(CanvasTool::Select, cx));
                } else if !this.selected_layers.is_empty() {
                    this.select_layer(None, cx);
                } else {
                    cx.propagate();
                }
            }))
            .on_action(cx.listener(|this, _: &Undo, window, cx| {
                if this.is_text_input_focused(window, cx) {
                    cx.propagate();
                } else if this.surface == Surface::Canvas {
                    this.trigger_undo(cx);
                } else if let (Surface::Notebooks, Some(nb)) = (this.surface, &this.notebooks) {
                    nb.update(cx, |n, cx| n.undo(cx));
                } else if let (Surface::Documents, true, Some(nb)) =
                    (this.surface, this.docs_mine(), &this.user_docs)
                {
                    nb.update(cx, |n, cx| n.undo(cx));
                } else {
                    cx.propagate();
                }
            }))
            .on_action(cx.listener(|this, _: &Redo, window, cx| {
                if this.is_text_input_focused(window, cx) {
                    cx.propagate();
                } else if this.surface == Surface::Canvas {
                    this.trigger_redo(cx);
                } else if let (Surface::Notebooks, Some(nb)) = (this.surface, &this.notebooks) {
                    nb.update(cx, |n, cx| n.redo(cx));
                } else if let (Surface::Documents, true, Some(nb)) =
                    (this.surface, this.docs_mine(), &this.user_docs)
                {
                    nb.update(cx, |n, cx| n.redo(cx));
                } else {
                    cx.propagate();
                }
            }))
            .on_action(cx.listener(|this, _: &PresentFrames, _, cx| {
                if this.surface == Surface::Canvas
                    && !this.palette_open
                    && this.modal.is_none()
                    && this.share.is_none()
                {
                    this.present(cx);
                } else {
                    cx.propagate();
                }
            }))
            .on_action(cx.listener(|this, _: &DeleteSelection, window, cx| {
                if this.surface == Surface::Canvas && !this.is_text_input_focused(window, cx) {
                    this.delete_selected_layers(cx);
                } else {
                    cx.propagate();
                }
            }))
            .on_action(cx.listener(|this, _: &CanvasSelectAll, window, cx| {
                if this.surface == Surface::Canvas && !this.is_text_input_focused(window, cx) {
                    this.canvas_select_all(cx);
                } else {
                    cx.propagate();
                }
            }))
            .on_action(cx.listener(|this, _: &CanvasCopy, window, cx| {
                if this.surface == Surface::Canvas && !this.is_text_input_focused(window, cx) {
                    this.canvas_copy(cx);
                } else {
                    cx.propagate();
                }
            }))
            .on_action(cx.listener(|this, _: &CanvasPaste, window, cx| {
                if this.surface == Surface::Canvas && !this.is_text_input_focused(window, cx) {
                    this.canvas_paste(cx);
                } else {
                    cx.propagate();
                }
            }))
            .on_action(cx.listener(|this, _: &CanvasDuplicate, window, cx| {
                if this.surface == Surface::Canvas && !this.is_text_input_focused(window, cx) {
                    this.canvas_duplicate(cx);
                } else {
                    cx.propagate();
                }
            }))
            .on_action(cx.listener(Self::on_canvas_wrap_stack))
            .on_action(cx.listener(|this, _: &CanvasGroup, window, cx| {
                if this.surface == Surface::Canvas && !this.is_text_input_focused(window, cx) {
                    this.canvas_group(cx);
                } else {
                    cx.propagate();
                }
            }))
            .on_action(cx.listener(|this, _: &CanvasUngroup, window, cx| {
                if this.surface == Surface::Canvas && !this.is_text_input_focused(window, cx) {
                    this.canvas_ungroup(cx);
                } else {
                    cx.propagate();
                }
            }))
            .on_action(cx.listener(|this, _: &CanvasCreateComponent, window, cx| {
                if this.surface == Surface::Canvas && !this.is_text_input_focused(window, cx) {
                    this.create_component(cx);
                } else {
                    cx.propagate();
                }
            }))
            .on_action(cx.listener(|this, _: &CanvasToggleHidden, window, cx| {
                if this.surface == Surface::Canvas && !this.is_text_input_focused(window, cx) {
                    this.toggle_selection_flag(crate::scene::Flag::Hidden, cx);
                } else {
                    cx.propagate();
                }
            }))
            .on_action(cx.listener(|this, _: &CanvasToggleLocked, window, cx| {
                if this.surface == Surface::Canvas && !this.is_text_input_focused(window, cx) {
                    this.toggle_selection_flag(crate::scene::Flag::Locked, cx);
                } else {
                    cx.propagate();
                }
            }))
            .on_action(cx.listener(|this, _: &NudgeLeft, window, cx| {
                if this.surface == Surface::Canvas && !this.is_text_input_focused(window, cx) {
                    this.nudge_selection(-1.0, 0.0, cx);
                } else {
                    cx.propagate();
                }
            }))
            .on_action(cx.listener(|this, _: &NudgeRight, window, cx| {
                if this.surface == Surface::Canvas && !this.is_text_input_focused(window, cx) {
                    this.nudge_selection(1.0, 0.0, cx);
                } else {
                    cx.propagate();
                }
            }))
            .on_action(cx.listener(|this, _: &NudgeUp, window, cx| {
                if this.surface == Surface::Canvas && !this.is_text_input_focused(window, cx) {
                    this.nudge_selection(0.0, -1.0, cx);
                } else {
                    cx.propagate();
                }
            }))
            .on_action(cx.listener(|this, _: &NudgeDown, window, cx| {
                if this.surface == Surface::Canvas && !this.is_text_input_focused(window, cx) {
                    this.nudge_selection(0.0, 1.0, cx);
                } else {
                    cx.propagate();
                }
            }))
            .on_action(cx.listener(|this, _: &NudgeLeftBig, window, cx| {
                if this.surface == Surface::Canvas && !this.is_text_input_focused(window, cx) {
                    this.nudge_selection(-10.0, 0.0, cx);
                } else {
                    cx.propagate();
                }
            }))
            .on_action(cx.listener(|this, _: &NudgeRightBig, window, cx| {
                if this.surface == Surface::Canvas && !this.is_text_input_focused(window, cx) {
                    this.nudge_selection(10.0, 0.0, cx);
                } else {
                    cx.propagate();
                }
            }))
            .on_action(cx.listener(|this, _: &NudgeUpBig, window, cx| {
                if this.surface == Surface::Canvas && !this.is_text_input_focused(window, cx) {
                    this.nudge_selection(0.0, -10.0, cx);
                } else {
                    cx.propagate();
                }
            }))
            .on_action(cx.listener(|this, _: &NudgeDownBig, window, cx| {
                if this.surface == Surface::Canvas && !this.is_text_input_focused(window, cx) {
                    this.nudge_selection(0.0, 10.0, cx);
                } else {
                    cx.propagate();
                }
            }))
            .on_action(cx.listener(|this, _: &ZoomIn, _, cx| {
                if this.surface == Surface::Canvas
                    && !this.palette_open
                    && this.modal.is_none()
                    && this.share.is_none()
                {
                    this.viewport.update(cx, |vp, cx| vp.zoom_by_step(true, cx));
                } else if this.surface == Surface::Graph
                    && !this.palette_open
                    && this.modal.is_none()
                    && this.share.is_none()
                {
                    if let Some(graph) = &this.graph {
                        graph.update(cx, |g, cx| g.zoom_in(cx));
                    }
                } else {
                    cx.propagate();
                }
            }))
            .on_action(cx.listener(|this, _: &ZoomOut, _, cx| {
                if this.surface == Surface::Canvas
                    && !this.palette_open
                    && this.modal.is_none()
                    && this.share.is_none()
                {
                    this.viewport
                        .update(cx, |vp, cx| vp.zoom_by_step(false, cx));
                } else if this.surface == Surface::Graph
                    && !this.palette_open
                    && this.modal.is_none()
                    && this.share.is_none()
                {
                    if let Some(graph) = &this.graph {
                        graph.update(cx, |g, cx| g.zoom_out(cx));
                    }
                } else {
                    cx.propagate();
                }
            }))
            .on_action(cx.listener(|this, _: &ZoomReset, _, cx| {
                if this.surface == Surface::Canvas
                    && !this.palette_open
                    && this.modal.is_none()
                    && this.share.is_none()
                {
                    this.viewport.update(cx, |vp, cx| vp.zoom_reset(cx));
                } else if this.surface == Surface::Graph
                    && !this.palette_open
                    && this.modal.is_none()
                    && this.share.is_none()
                {
                    if let Some(graph) = &this.graph {
                        graph.update(cx, |g, cx| g.zoom_reset(cx));
                    }
                } else {
                    cx.propagate();
                }
            }))
            .on_action(cx.listener(|this, _: &ZoomFit, window, cx| {
                if this.surface == Surface::Canvas
                    && this.share.is_none()
                    && !this.is_text_input_focused(window, cx)
                {
                    this.viewport.update(cx, |vp, cx| vp.zoom_fit(cx));
                } else if this.surface == Surface::Graph
                    && this.share.is_none()
                    && !this.is_text_input_focused(window, cx)
                {
                    if let Some(graph) = &this.graph {
                        graph.update(cx, |g, cx| g.fit(cx));
                    }
                } else {
                    cx.propagate();
                }
            }))
            .on_key_down(cx.listener(Self::on_key_down))
            .on_key_up(cx.listener(Self::on_key_up))
            .on_modifiers_changed(cx.listener(
                |this, ev: &gpui_kit::ModifiersChangedEvent, _, cx| {
                    this.viewport
                        .update(cx, |vp, cx| vp.set_alt(ev.modifiers.alt, cx));
                },
            ))
            .on_mouse_move(cx.listener(Self::on_root_mouse_move))
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|this, ev: &gpui_kit::MouseUpEvent, _, cx| {
                    this.on_root_mouse_up(MouseButton::Left, ev.position, ev.modifiers, cx);
                }),
            )
            .on_mouse_up_out(
                MouseButton::Left,
                cx.listener(|this, ev: &gpui_kit::MouseUpEvent, _, cx| {
                    this.on_root_mouse_up(MouseButton::Left, ev.position, ev.modifiers, cx);
                }),
            )
            .on_mouse_up(
                MouseButton::Middle,
                cx.listener(|this, ev: &gpui_kit::MouseUpEvent, _, cx| {
                    this.on_root_mouse_up(MouseButton::Middle, ev.position, ev.modifiers, cx);
                }),
            )
            .when(device().title_bar, |this| {
                this.child(
                    TitleBar::new()
                        // Linux only; elsewhere the X goes through the should-close handler.
                        .on_close_window(cx.listener(|this, _, window, cx| {
                            if this.request_close(window, cx) {
                                window.remove_window();
                            }
                        }))
                        .child(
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
                                        .child(render_brand_mark(16.0))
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
            })
            .map(|this| {
                if self.size_class() == SizeClass::Phone {
                    return this.child(self.phone_page(
                        p,
                        active_title.as_deref(),
                        banner,
                        body,
                        window,
                        cx,
                    ));
                }
                let width = f32::from(window.viewport_size().width);
                this.child(self.render_topbar(p, active_title.as_deref(), width, cx))
                    .children(banner)
                    .child(body)
            })
            .when_some(self.share.clone(), |this, st| {
                this.child(render_share(
                    p,
                    &st,
                    &self.share_relay_url_input,
                    &self.share_relay_admin_input,
                    phone,
                    cx,
                ))
            })
            .when(!self.toasts.is_empty(), |this| {
                this.child(self.render_toasts(below_toasts, p, cx))
            })
            .when(self.palette_open, |this| {
                this.child(render_palette(
                    p,
                    self.palette_commands(),
                    &self.palette_input,
                    &self.palette_scroll,
                    &self.palette_query,
                    self.palette_index,
                    self.palette_results(),
                    phone,
                    cx,
                ))
            })
            .when_some(self.restore_dialog.as_ref(), |this, dialog| {
                this.child(restore::render(p, dialog, phone, cx))
            })
            .when_some(self.modal.as_ref(), |this, modal| {
                this.child(render_modal(
                    p,
                    modal,
                    &self.modal_input,
                    &modal_input_value,
                    self.modal_busy,
                    self.modal_error.as_deref(),
                    phone,
                    cx,
                ))
            });
        let root = root.when(self.can_go_back(), |this| this.child(self.back_swipes(cx)));
        // The system covers these edges. Outside the root, so that dialogs stay clear of them too.
        div()
            .size_full()
            .bg(p.surface)
            .pt(insets.top)
            .pr(insets.right)
            .pb(insets.bottom)
            .pl(insets.left)
            .child(root)
            .into_any_element()
    }
}

impl CboardApp {
    fn render_toasts(
        &self,
        below: f32,
        p: crate::theme::Palette,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        div()
            .id("toasts")
            .absolute()
            .bottom(px(below))
            .right(px(16.0))
            .flex()
            .flex_col()
            .items_end()
            .gap(px(8.0))
            .children(self.toasts.iter().map(|t| {
                let id = t.id;
                let (bg, fg, edge) = match t.kind {
                    ToastKind::Info => (p.surface, p.text, p.border_strong),
                    ToastKind::Success => (p.surface, p.text, p.live),
                    ToastKind::Warn => (p.warn_soft, p.warn, p.warn),
                    ToastKind::Error => (p.surface, p.danger, p.danger),
                };
                div()
                    .id(format!("toast-{id}"))
                    .test_support()
                    .max_w(px(360.0))
                    .px(px(12.0))
                    .py(px(8.0))
                    .rounded(px(8.0))
                    .bg(bg)
                    .border_1()
                    .border_color(edge)
                    .shadow_md()
                    .flex()
                    .items_center()
                    .gap(px(8.0))
                    .child(
                        div()
                            .min_w_0()
                            .text_size(px(12.5))
                            .text_color(fg)
                            .child(t.message.clone()),
                    )
                    .child(
                        div()
                            .id(format!("toast-close-{id}"))
                            .test_support()
                            .cursor_pointer()
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.dismiss_toast(id, cx);
                            }))
                            .child(Icon::new(AssetIcon::X).xsmall().text_color(p.text_3)),
                    )
            }))
            .into_any_element()
    }

    fn open_board_element(&mut self, board_id: &str, element_id: &str, cx: &mut Context<Self>) {
        self.switch_surface(Surface::Canvas, None, cx);
        self.pending_place = None;
        if self
            .scene
            .as_ref()
            .is_some_and(|s| s.get(element_id).is_some())
        {
            self.zoom_to_layer_from_rail(element_id, cx);
            return;
        }
        let here = board_id.is_empty() || self.active_page_id.as_deref() == Some(board_id);
        if self.awaits_scene() {
            // The read in flight may be older than the element, so it is asked for again after it.
            let page = match &self.active_page_id {
                Some(active) if here => Some(active.clone()),
                _ if here => {
                    self.pending_main = Some(element_id.to_owned());
                    return;
                }
                _ if self.pages.iter().any(|p| p.id == board_id) => None,
                _ => Some(board_id.to_owned()),
            };
            if let Some(page) = page {
                self.pending_place = Some((page, Some(element_id.to_owned())));
                return;
            }
        }
        if !board_id.is_empty()
            && self.active_page_id.as_deref() != Some(board_id)
            && self.pages.iter().any(|p| p.id == board_id)
        {
            self.switch_page_from_rail(board_id.to_owned(), cx);
            self.pending_root_focus = true;
            return;
        }
        self.toast(
            ToastKind::Info,
            format!("Canvas element {element_id} is not on the active page"),
            cx,
        );
    }

    /// The state of the connection in words, and its colour.
    fn status(&self, p: crate::theme::Palette) -> (String, gpui_kit::Hsla) {
        let (label, tone) = status_pill(
            self.conn,
            self.active_project_id.is_some(),
            self.write_queue.len() + usize::from(self.in_flight_write.is_some()),
            self.edit_refused,
        );
        let color = match tone {
            PillTone::Live => p.live,
            PillTone::Warn => p.warn,
            PillTone::Offline => p.offline,
        };
        (label, color)
    }

    fn render_topbar(
        &self,
        p: crate::theme::Palette,
        project_title: Option<&str>,
        viewport_w: f32,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let (narrow, very_narrow) = self.top_bar_fit(viewport_w, cx);
        let (pill_label, conn_dot) = self.status(p);
        let settings_active = self.surface == Surface::Settings;

        div()
            .id("topbar")
            .h(px(44.0))
            .when(crate::touch_input::last_input_was_touch(cx), |d| {
                d.h(px(48.0))
            })
            .w_full()
            .flex_none()
            .overflow_hidden()
            .px(px(12.0))
            .bg(p.surface)
            .border_b_1()
            .border_color(p.border)
            .flex()
            .items_center()
            .gap(px(if narrow { 6.0 } else { 12.0 }))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .items_center()
                    .justify_start()
                    .gap(px(8.0))
                    .child(
                        div()
                            .id("brand-home-btn")
                            .test_support()
                            .map(|d| crate::touch_input::target(d, cx))
                            .flex_none()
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
                            .child(render_brand_mark(22.0))
                            .when(!very_narrow, |this| {
                                this.child(
                                    div()
                                        .text_size(px(14.0))
                                        .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                                        .text_color(p.text)
                                        .child("cboard"),
                                )
                            }),
                    )
                    .when(!very_narrow, |this| {
                        this.when_some(project_title, |this, title| {
                            this.child(
                                Icon::new(IconName::ChevronRight)
                                    .xsmall()
                                    .text_color(p.text_3),
                            )
                            .child(
                                div()
                                    .id("active-project-crumb")
                                    .min_w_0()
                                    .max_w(px(if narrow { 120.0 } else { 240.0 }))
                                    .text_size(px(13.5))
                                    .font_weight(gpui_kit::FontWeight::MEDIUM)
                                    .text_color(p.text)
                                    .truncate()
                                    .child(title.to_owned()),
                            )
                        })
                    })
                    .when(self.surface.has_left_sidebar(), |this| {
                        let open = self.shown_sidebar().left_open;
                        this.child(
                            div()
                                .id("toggle-left-sidebar-btn")
                                .test_support()
                                .map(|d| crate::touch_input::target(d, cx))
                                .flex_none()
                                .size(px(28.0))
                                .rounded(px(6.0))
                                .cursor_pointer()
                                .border_1()
                                .border_color(if open { p.border_strong } else { p.border })
                                .bg(if open {
                                    p.surface_2
                                } else if self.theme_mode.is_dark() {
                                    p.bg_app
                                } else {
                                    p.surface
                                })
                                .hover(|st| st.bg(p.surface_3).border_color(p.border_strong))
                                .flex()
                                .items_center()
                                .justify_center()
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.toggle_left_sidebar(Some(window), cx);
                                }))
                                .child(
                                    Icon::new(if open {
                                        IconName::PanelLeft
                                    } else {
                                        IconName::PanelLeftOpen
                                    })
                                    .xsmall()
                                    .text_color(if open {
                                        p.text
                                    } else {
                                        p.text_3
                                    }),
                                ),
                        )
                    })
                    .when(!self.surface.has_left_sidebar(), |this| {
                        // Keeps the cluster width constant so nothing shifts between surfaces.
                        this.child(div().size(px(28.0)).flex_none())
                    })
                    // Last here: the project name truncates to make room, and the tabs stay put.
                    .children(self.updater.read(cx).button(narrow, very_narrow)),
            )
            .child(
                div()
                    .flex_none()
                    .flex()
                    .items_center()
                    .gap(px(4.0))
                    .children(Surface::PROJECT_TABS.into_iter().map(|(s, label)| {
                        let active = self.surface == s;
                        div()
                            .id(format!("nav-tab-{}", label))
                            .test_support()
                            .map(|d| crate::touch_input::target(d, cx))
                            .flex_none()
                            .px(px(if narrow { 7.0 } else { 10.0 }))
                            .py(px(5.0))
                            .rounded(px(6.0))
                            .cursor_pointer()
                            .bg(if active { p.accent_soft } else { p.surface })
                            .hover(|st| if active { st } else { st.bg(p.surface_2) })
                            .flex()
                            .items_center()
                            .gap(px(if narrow { 4.0 } else { 6.0 }))
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.switch_surface(s, Some(window), cx);
                            }))
                            .child(Icon::new(tab_icon(s)).xsmall().text_color(if active {
                                p.accent_text
                            } else {
                                p.text_2
                            }))
                            .when(!very_narrow || active, |this| {
                                this.child(
                                    div()
                                        .text_size(px(if narrow { 12.0 } else { 13.0 }))
                                        .font_weight(if active {
                                            gpui_kit::FontWeight::MEDIUM
                                        } else {
                                            gpui_kit::FontWeight::NORMAL
                                        })
                                        .text_color(if active { p.accent_text } else { p.text_2 })
                                        .child(label),
                                )
                            })
                    })),
            )
            .child(
                // No `min_w_0`: when room runs out the left side gives way, not these buttons.
                div()
                    .flex_1()
                    .flex()
                    .items_center()
                    .justify_end()
                    .gap(px(if narrow { 4.0 } else { 6.0 }))
                    .when(self.surface.has_right_sidebar(), |this| {
                        let open = self.shown_sidebar().right_open;
                        this.child(
                            div()
                                .id("toggle-right-sidebar-btn")
                                .test_support()
                                .map(|d| crate::touch_input::target(d, cx))
                                .flex_none()
                                .size(px(28.0))
                                .rounded(px(6.0))
                                .cursor_pointer()
                                .border_1()
                                .border_color(if open { p.border_strong } else { p.border })
                                .bg(if open {
                                    p.surface_2
                                } else if self.theme_mode.is_dark() {
                                    p.bg_app
                                } else {
                                    p.surface
                                })
                                .hover(|st| st.bg(p.surface_3).border_color(p.border_strong))
                                .flex()
                                .items_center()
                                .justify_center()
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.toggle_right_sidebar(Some(window), cx);
                                }))
                                .child(
                                    Icon::new(if open {
                                        IconName::PanelRight
                                    } else {
                                        IconName::PanelRightOpen
                                    })
                                    .xsmall()
                                    .text_color(if open {
                                        p.text
                                    } else {
                                        p.text_3
                                    }),
                                ),
                        )
                    })
                    .when(!self.surface.has_right_sidebar(), |this| {
                        // Keeps the cluster width constant so nothing shifts between surfaces.
                        this.child(div().size(px(28.0)).flex_none())
                    })
                    .child(
                        div()
                            .id("palette-trigger")
                            .test_support()
                            .map(|d| crate::touch_input::target(d, cx))
                            .flex_none()
                            .h(px(28.0))
                            .px(px(if narrow { 7.0 } else { 9.0 }))
                            .rounded(px(6.0))
                            .cursor_pointer()
                            .bg(if self.theme_mode.is_dark() {
                                p.bg_app
                            } else {
                                p.surface_2
                            })
                            .border_1()
                            .border_color(p.border)
                            .hover(|st| st.bg(p.surface_2).border_color(p.border_strong))
                            .flex()
                            .items_center()
                            .gap(px(6.0))
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.open_palette(window, cx);
                            }))
                            .child(Icon::new(IconName::Search).xsmall().text_color(p.text_3))
                            .when(!narrow, |this| {
                                this.child(
                                    div()
                                        .text_size(px(11.5))
                                        .font_weight(gpui_kit::FontWeight::MEDIUM)
                                        .text_color(p.text_3)
                                        .child("Ctrl+K"),
                                )
                            }),
                    )
                    .children(self.render_presence_bar(p, viewport_w, cx))
                    .child({
                        // Present on every surface so the bar keeps its width; inert without a project.
                        let can_share = self.active_project_id.is_some();
                        div()
                            .id("share-btn")
                            .test_support()
                            .map(|d| crate::touch_input::target(d, cx))
                            .flex_none()
                            .px(px(if narrow { 7.0 } else { 10.0 }))
                            .py(px(4.0))
                            .rounded(px(6.0))
                            .border_1()
                            .border_color(if can_share { p.accent } else { p.border })
                            .bg(if can_share { p.accent_soft } else { p.surface })
                            .text_size(px(12.5))
                            .font_weight(gpui_kit::FontWeight::MEDIUM)
                            .text_color(if can_share { p.accent_text } else { p.text_3 })
                            .when(can_share, |this| {
                                this.cursor_pointer()
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.open_share(cx);
                                    }))
                            })
                            .child("Share")
                    })
                    .child(
                        div()
                            .id("live-status-pill")
                            .test_support()
                            .flex_none()
                            .when(!narrow, |this| this.w(px(128.0)).justify_center())
                            .px(px(if narrow { 7.0 } else { 9.0 }))
                            .py(px(4.0))
                            .rounded(px(999.0))
                            .bg(p.surface_2)
                            .border_1()
                            .border_color(p.border)
                            .flex()
                            .items_center()
                            .gap(px(6.0))
                            .child(
                                div()
                                    .size(px(7.0))
                                    .flex_none()
                                    .rounded(px(999.0))
                                    .bg(conn_dot),
                            )
                            .when(!narrow, |this| {
                                this.child(
                                    div()
                                        .min_w_0()
                                        .truncate()
                                        .text_size(px(11.5))
                                        .font_weight(gpui_kit::FontWeight::MEDIUM)
                                        .text_color(p.text_2)
                                        .child(pill_label),
                                )
                            }),
                    )
                    .child(
                        Button::new("settings-btn")
                            .ghost()
                            .map(|d| crate::touch_input::target(d, cx))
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
                            .map(|d| crate::touch_input::target(d, cx))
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

fn inspector_meta_unchanged(layer: &crate::scene::Layer, key: &str, value: &Value) -> bool {
    if value.is_null() {
        return layer.node.meta.get(key).is_none_or(Value::is_null);
    }
    let Some(next) = value.as_f64() else {
        return layer.node.meta.get(key) == Some(value);
    };
    let cur = match key {
        "x" => layer.local.map(|b| b.min.x),
        "y" => layer.local.map(|b| b.min.y),
        "w" => layer.local.map(|b| b.width()),
        "h" => layer.local.map(|b| b.height()),
        "radius" => Some(f64::from(layer.style.radius)),
        "opacity" => Some(f64::from(layer.style.opacity)),
        "stroke_width" => Some(f64::from(layer.style.stroke_width)),
        "font_size" => Some(f64::from(layer.style.font_size)),
        _ => None,
    };
    cur.is_some_and(|c| (c - next).abs() < 1e-4)
}

fn tab_icon(surface: Surface) -> IconName {
    match surface {
        Surface::Canvas => IconName::Frame,
        Surface::Notebooks => IconName::BookOpen,
        Surface::Documents => IconName::FileText,
        Surface::Graph => IconName::Network,
        Surface::Home | Surface::Settings => IconName::LayoutDashboard,
    }
}

fn read_only_banner(p: crate::theme::Palette) -> AnyElement {
    div()
        .id("read-only-banner")
        .test_support()
        .w_full()
        .flex_none()
        .px(px(16.0))
        .py(px(6.0))
        .bg(p.warn_soft)
        .border_b_1()
        .border_color(p.border)
        .text_size(px(12.5))
        .text_color(p.warn)
        .child("This project is read-only for you. You can look around but not edit.")
        .into_any_element()
}

/// The brand mark (`#1d4ed8` rounded square,
/// `#93c5fd` connectors, `#ffffff` three-node graph).
fn render_brand_mark(size_px: f32) -> AnyElement {
    canvas(
        |_, _, _| (),
        move |bounds, _, window, _| {
            let s = f32::from(bounds.size.width).min(f32::from(bounds.size.height));
            if s <= 0.0 {
                return;
            }
            let map = |x: f32, y: f32| {
                bounds.origin + point(px((x - 18.0) / 220.0 * s), px((y - 18.0) / 220.0 * s))
            };
            let bg_radius = px(40.0 / 220.0 * s);
            window.paint_quad(
                fill(
                    Bounds::new(bounds.origin, size(px(s), px(s))),
                    hex(0x1d4ed8),
                )
                .corner_radii(bg_radius),
            );

            let mut connectors = PathBuilder::stroke(px((18.0 / 220.0 * s).max(1.2)));
            let root = map(86.5, 127.5);
            let top = map(163.5, 84.0);
            let bot = map(163.5, 171.0);
            connectors.move_to(root);
            connectors.line_to(top);
            connectors.move_to(root);
            connectors.line_to(bot);
            if let Ok(path) = connectors.build() {
                window.paint_path(path, hex(0x93c5fd));
            }

            let white = hex(0xffffff);
            for (at, r_unit) in [(root, 20.0), (top, 18.0), (bot, 18.0)] {
                let r = px(r_unit / 220.0 * s);
                window.paint_quad(quad(
                    Bounds::new(at - point(r, r), size(r * 2.0, r * 2.0)),
                    r,
                    white,
                    px(0.0),
                    white.opacity(0.0),
                    BorderStyle::Solid,
                ));
            }
        },
    )
    .size(px(size_px))
    .flex_none()
    .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::prefs::{load_prefs, GraphDisplay};
    use gpui_kit::{base::Root, size, test::TestWindowExt, TestAppContext};

    /// On macOS Ctrl+A moves to the start of the line.
    const SELECT_ALL: &str = if cfg!(target_os = "macos") {
        "cmd-a"
    } else {
        "ctrl-a"
    };

    fn test_app(cx: &mut TestAppContext) -> (gpui_kit::WindowHandle<Root>, Entity<CboardApp>) {
        cx.update(|cx| {
            gpui_kit::init(cx);
            register_keybindings(cx);
        });
        let mut app_handle = None;
        let window = cx.open_window(size(px(1280.0), px(820.0)), |window, cx| {
            let cfg = LaunchConfig {
                server_url: "http://127.0.0.1:1".into(),
                ..LaunchConfig::default()
            };
            let app = cx.new(|cx| CboardApp::new(cfg, false, window, cx));
            app.update(cx, |a, cx| {
                a.seed_for_test(
                    vec![ProjectEntry {
                        id: "p1".into(),
                        title: "Polish Project".into(),
                        owner_id: String::new(),
                        visibility: "private".into(),
                        archived: false,
                        ..ProjectEntry::default()
                    }],
                    Some("p1".into()),
                    None,
                    cx,
                );
                a.switch_surface(Surface::Canvas, Some(window), cx);
            });
            app_handle = Some(app.clone());
            Root::new(app, window, cx)
        });
        (window, app_handle.unwrap())
    }

    #[gpui_kit::test]
    fn topbar_nav_tabs_do_not_shift_when_status_pill_width_changes(cx: &mut TestAppContext) {
        let (window, app) = test_app(cx);
        cx.update_window(window.into(), |_, window, cx| {
            window.render_frame(cx);
            let nav_ids = [
                "nav-tab-Canvas",
                "nav-tab-Notebooks",
                "nav-tab-Documents",
                "nav-tab-Graph",
            ];
            let before_xs: Vec<_> = nav_ids
                .iter()
                .map(|id| window.find(*id).bounds().origin.x)
                .collect();

            app.update(cx, |a, cx| {
                a.conn = ConnState::Offline;
                a.write_queue.push_back(QueuedSceneWrite {
                    built: None,
                    project_id: "p1".into(),
                    page_id: "page-1".into(),
                    ops: vec![],
                    kind: WriteKind::Normal {
                        pending: None,
                        nudge_group: None,
                        enter_inline_text: false,
                        select_created: false,
                    },
                    optimistically_applied: false,
                });
                cx.notify();
            });
            window.render_frame(cx);
            assert!(app.read(cx).status_pill_label().contains("queued"));
            for (id, x) in nav_ids.iter().zip(&before_xs) {
                assert_eq!(
                    window.find(*id).bounds().origin.x,
                    *x,
                    "{id} shifted when live-status-pill text changed"
                );
            }
        })
        .unwrap();
    }

    #[gpui_kit::test]
    fn live_write_queue_is_not_dropped_on_page_or_project_switch(cx: &mut TestAppContext) {
        let (window, app) = test_app(cx);
        cx.update_window(window.into(), |_, _, cx| {
            app.update(cx, |a, cx| {
                a.active_page_id = Some("page-1".into());
                a.write_queue.push_back(QueuedSceneWrite {
                    built: None,
                    project_id: "p1".into(),
                    page_id: "page-1".into(),
                    ops: vec![SceneOp::SetMeta {
                        node: "n1".into(),
                        key: "x".into(),
                        value: serde_json::json!(42.0),
                    }],
                    kind: WriteKind::Normal {
                        pending: None,
                        nudge_group: None,
                        enter_inline_text: false,
                        select_created: false,
                    },
                    optimistically_applied: true,
                });
                a.reset_active_page_for_fetch(Some("page-2".into()), cx);
                assert!(
                    !a.write_queue.is_empty(),
                    "switching pages must not drop pending queued canvas writes"
                );
            });
        })
        .unwrap();
    }

    #[gpui_kit::test]
    fn cross_surface_switch_without_window_sets_root_focus_and_noop_inspector_skips_undo(
        cx: &mut TestAppContext,
    ) {
        let (window, app) = test_app(cx);
        cx.update_window(window.into(), |_, window, cx| {
            app.update(cx, |a, cx| {
                a.pending_root_focus = false;
                a.switch_surface(Surface::Documents, None, cx);
                assert!(
                    a.pending_root_focus,
                    "switch_surface without window must schedule root focus restore"
                );

                let resp = SceneResponse {
                    nodes: vec![crate::scene::SceneNode {
                        id: "r1".into(),
                        kind: "VectorPath".into(),
                        parent: Some("page-1".into()),
                        position: 0,
                        title: "R".into(),
                        text: String::new(),
                        meta: serde_json::json!({"x": 24.0, "y": 10.0, "w": 100.0, "h": 80.0}),
                    }],
                    truncated: false,
                    canvases: vec!["page-1".into()],
                    designs: vec!["page-1".into()],
                    design_pages: vec![DesignPage {
                        id: "page-1".into(),
                        title: "P1".into(),
                    }],
                    styles: Default::default(),
                    revision: None,
                };
                a.seed_for_test(a.projects.clone(), Some("p1".into()), Some(resp), cx);
                a.commit_inspector_field("r1", InspectorField::X, "24", cx);
                assert!(
                    !a.can_undo(),
                    "equivalent inspector value must not create a no-op undo entry"
                );
            });
            window.render_frame(cx);
        })
        .unwrap();
    }

    fn ask_to_close(cx: &mut TestAppContext, window: gpui_kit::WindowHandle<Root>) -> (bool, bool) {
        let closes = gpui_kit::VisualTestContext::from_window(window.into(), cx).simulate_close();
        for _ in 0..20 {
            cx.executor().advance_clock(CLOSE_POLL);
            cx.run_until_parked();
        }
        (closes, cx.has_pending_prompt())
    }

    #[gpui_kit::test]
    fn an_update_restart_asks_about_unsaved_edits_and_keep_open_cancels_it(
        cx: &mut TestAppContext,
    ) {
        cx.update(|cx| {
            gpui_kit::init(cx);
            register_keybindings(cx);
        });
        let (_requests, rx) = tokio::sync::mpsc::unbounded_channel();
        let config = LaunchConfig {
            embedded_server: true,
            server_url: "http://127.0.0.1:1".into(),
            ..LaunchConfig::default()
        };
        cx.update(|cx| {
            lifecycle::listen(rx, cx);
            lifecycle::start(config, false, || true, cx);
        });
        cx.run_until_parked();
        let window = cx.windows()[0].downcast::<Root>().unwrap();
        let app = window
            .update(cx, |root, _, _| {
                root.view().clone().downcast::<CboardApp>().unwrap()
            })
            .unwrap();
        app.update(cx, |a, cx| {
            let text = crate::scene::SceneNode {
                id: "t1".into(),
                kind: "TextNode".into(),
                parent: Some("page-1".into()),
                position: 0,
                title: String::new(),
                text: "Old".into(),
                meta: serde_json::json!({"x": 24.0, "y": 10.0, "w": 100.0, "h": 80.0}),
            };
            let resp = SceneResponse {
                nodes: vec![text],
                truncated: false,
                canvases: vec!["page-1".into()],
                designs: vec!["page-1".into()],
                design_pages: vec![DesignPage {
                    id: "page-1".into(),
                    title: "P1".into(),
                }],
                styles: Default::default(),
                revision: None,
            };
            a.seed_for_test(a.projects.clone(), Some("p1".into()), Some(resp), cx);
            a.viewport
                .update(cx, |vp, cx| vp.request_inline_text_edit("t1".into(), cx))
        });
        cx.update_window(window.into(), |_, window, cx| {
            window.render_frame(cx);
            window.render_frame(cx);
            window.press(SELECT_ALL, cx);
            window.input("Typed", cx);
        })
        .unwrap();
        app.update(cx, |a, cx| {
            a.handle_event(
                AppEvent::Ws(a.ws_generation, WsEvent::Conn(ConnState::ReadOnly)),
                cx,
            )
        });
        cx.update(crate::update::restart_for_test);
        for _ in 0..20 {
            cx.executor().advance_clock(CLOSE_POLL);
            cx.run_until_parked();
        }
        assert!(cx.has_pending_prompt(), "quitting asks first");
        cx.simulate_prompt_answer("Keep open");
        cx.run_until_parked();
        assert_eq!(cx.windows().len(), 1);
        // Quitting later, for any other reason, installs nothing.
        cx.update(lifecycle::quit);
        for _ in 0..20 {
            cx.executor().advance_clock(CLOSE_POLL);
            cx.run_until_parked();
        }
        cx.simulate_prompt_answer("Close anyway");
        cx.run_until_parked();
        assert!(cx.windows().is_empty());
        assert!(cx.update(crate::update::take_confirmed).is_none());
    }

    #[gpui_kit::test]
    fn closing_asks_about_canvas_edits_the_project_no_longer_takes(cx: &mut TestAppContext) {
        let (window, app) = test_app(cx);
        let node = |id: &str, kind: &str, text: &str| crate::scene::SceneNode {
            id: id.into(),
            kind: kind.into(),
            parent: Some("page-1".into()),
            position: 0,
            title: String::new(),
            text: text.into(),
            meta: serde_json::json!({"x": 24.0, "y": 10.0, "w": 100.0, "h": 80.0}),
        };
        let conn = |cx: &mut TestAppContext, state: ConnState| {
            app.update(cx, |a, cx| {
                a.handle_event(AppEvent::Ws(a.ws_generation, WsEvent::Conn(state)), cx)
            });
        };
        let blur = |cx: &mut TestAppContext| {
            cx.update_window(window.into(), |_, window, cx| {
                window.render_frame(cx);
                app.read(cx).focus_handle.clone().focus(window, cx);
                window.render_frame(cx);
            })
            .unwrap();
            cx.run_until_parked();
        };
        app.update(cx, |a, cx| {
            let resp = SceneResponse {
                nodes: vec![node("t1", "TextNode", "Old"), node("r1", "VectorPath", "")],
                truncated: false,
                canvases: vec!["page-1".into()],
                designs: vec!["page-1".into()],
                design_pages: vec![DesignPage {
                    id: "page-1".into(),
                    title: "P1".into(),
                }],
                styles: Default::default(),
                revision: None,
            };
            a.seed_for_test(a.projects.clone(), Some("p1".into()), Some(resp), cx);
        });

        // Text on the canvas.
        app.update(cx, |a, cx| {
            a.viewport
                .update(cx, |vp, cx| vp.request_inline_text_edit("t1".into(), cx))
        });
        cx.update_window(window.into(), |_, window, cx| {
            window.render_frame(cx);
            window.render_frame(cx);
            window.press(SELECT_ALL, cx);
            window.input("Typed", cx);
        })
        .unwrap();
        conn(cx, ConnState::ReadOnly);
        // Pressing the X can take the focus first.
        blur(cx);
        assert_eq!(ask_to_close(cx, window), (false, true), "canvas text");
        cx.simulate_prompt_answer("Keep open");
        cx.run_until_parked();
        cx.update_window(window.into(), |_, window, cx| {
            window.render_frame(cx);
            assert_eq!(window.find("inline-text-editor").value(), Some("Typed"));
        })
        .unwrap();
        // Once the project takes edits again, closing saves the text without asking.
        conn(cx, ConnState::Live);
        assert_eq!(ask_to_close(cx, window), (true, false));
        app.read_with(cx, |a, _| {
            assert_eq!(a.scene().unwrap().get("t1").unwrap().node.text, "Typed");
        });

        // A field of the inspector.
        app.update(cx, |a, cx| {
            a.set_selection(vec!["r1".into()], true, true, false, cx)
        });
        cx.update_window(window.into(), |_, window, cx| {
            window.render_frame(cx);
            window.render_frame(cx);
            window.click("inspector-x", cx);
            window.press(SELECT_ALL, cx);
            window.input("77", cx);
        })
        .unwrap();
        conn(cx, ConnState::Offline);
        blur(cx);
        assert_eq!(ask_to_close(cx, window), (false, true), "inspector field");
    }

    #[gpui_kit::test]
    fn a_read_only_project_takes_select_all_and_copy_but_no_paste(cx: &mut TestAppContext) {
        let (window, app) = test_app(cx);
        let node = crate::scene::SceneNode {
            id: "1@1".into(),
            kind: "VectorPath".into(),
            parent: Some("page-1".into()),
            position: 0,
            title: String::new(),
            text: String::new(),
            meta: serde_json::json!({"x": 10.0, "y": 10.0, "w": 80.0, "h": 40.0}),
        };
        app.update(cx, |a, cx| {
            let scene = SceneResponse {
                nodes: vec![node],
                canvases: vec!["page-1".into()],
                designs: vec!["page-1".into()],
                ..SceneResponse::default()
            };
            a.seed_for_test(a.projects.clone(), Some("p1".into()), Some(scene), cx);
        });
        set_conn(cx, &app, ConnState::ReadOnly);
        cx.update_window(window.into(), |_, window, cx| {
            window.render_frame(cx);
            app.read(cx).focus_handle.clone().focus(window, cx);
            window.render_frame(cx);
            for key in [
                "ctrl-a",
                "ctrl-c",
                "ctrl-v",
                "ctrl-d",
                "ctrl-g",
                "ctrl-shift-g",
            ] {
                window.press(key, cx);
            }
            let app = app.read(cx);
            assert_eq!(app.selected_layer_ids(), ["1@1"]);
            assert_eq!(app.scene().unwrap().layers().len(), 1);
            assert!(app.canvas_clipboard.is_some());
            assert!(!app.can_undo());
        })
        .unwrap();
    }

    #[gpui_kit::test]
    fn duplicate_waits_only_for_layers_that_are_still_being_created(cx: &mut TestAppContext) {
        let (window, app) = test_app(cx);
        let node = crate::scene::SceneNode {
            id: "1@1".into(),
            kind: "VectorPath".into(),
            parent: Some("page-1".into()),
            position: 0,
            title: String::new(),
            text: String::new(),
            meta: serde_json::json!({"x": 10.0, "y": 10.0, "w": 80.0, "h": 40.0}),
        };
        app.update(cx, |a, cx| {
            let scene = SceneResponse {
                nodes: vec![node],
                canvases: vec!["page-1".into()],
                designs: vec!["page-1".into()],
                ..SceneResponse::default()
            };
            a.seed_for_test(a.projects.clone(), Some("p1".into()), Some(scene), cx);
            a.api = Some(Arc::new(ApiClient::unanswered()));
        });
        set_conn(cx, &app, ConnState::Live);
        cx.update_window(window.into(), |_, window, cx| {
            window.render_frame(cx);
            app.read(cx).focus_handle.clone().focus(window, cx);
            window.render_frame(cx);
            window.press("ctrl-a", cx);
            window.press("right", cx);
            assert!(
                app.read(cx).in_flight_write.is_some(),
                "the nudge is saving"
            );
            window.press("ctrl-d", cx);
            let creates = |app: &CboardApp| {
                let queued = app.write_queue.iter().flat_map(|w| &w.ops);
                queued
                    .filter_map(|op| match op {
                        SceneOp::Create { meta, .. } => meta["x"].as_f64(),
                        _ => None,
                    })
                    .collect::<Vec<_>>()
            };
            assert_eq!(
                creates(app.read(cx)),
                [27.0],
                "copied where the nudge put it"
            );
            // These copies are not here yet, so a second set would land on them.
            window.press("ctrl-d", cx);
            assert_eq!(creates(app.read(cx)), [27.0]);
        })
        .unwrap();
    }

    /// `n` paths under `parent`, 80 by 40.
    fn paths(n: i64, parent: &str) -> Vec<crate::scene::SceneNode> {
        (0..n)
            .map(|i| crate::scene::SceneNode {
                id: format!("{i}@1"),
                kind: "VectorPath".into(),
                parent: Some(parent.into()),
                position: i,
                title: String::new(),
                text: String::new(),
                meta: serde_json::json!({"x": 10 + i, "y": 10 + i, "w": 80.0, "h": 40.0}),
            })
            .collect()
    }

    fn open_scene(
        cx: &mut TestAppContext,
        app: &Entity<CboardApp>,
        nodes: Vec<crate::scene::SceneNode>,
    ) {
        app.update(cx, |a, cx| {
            let scene = SceneResponse {
                nodes,
                canvases: vec!["page-1".into()],
                designs: vec!["page-1".into()],
                ..SceneResponse::default()
            };
            a.seed_for_test(a.projects.clone(), Some("p1".into()), Some(scene), cx);
        });
        set_conn(cx, app, ConnState::Live);
    }

    #[gpui_kit::test]
    fn a_group_too_large_for_one_write_is_not_made_in_part(cx: &mut TestAppContext) {
        let (window, app) = test_app(cx);
        // A create, then a move and two positions each: 601 operations.
        open_scene(cx, &app, paths(200, "page-1"));
        cx.update_window(window.into(), |_, window, cx| {
            window.render_frame(cx);
            app.read(cx).focus_handle.clone().focus(window, cx);
            window.render_frame(cx);
            window.press("ctrl-a", cx);
            window.press("ctrl-g", cx);
            let app = app.read(cx);
            assert_eq!(app.scene().unwrap().layers().len(), 200);
            assert!(!app.can_undo());
            let toast = &app.toasts.last().expect("a warning").message;
            assert!(toast.contains("limit 500"), "{toast}");
        })
        .unwrap();
    }

    #[gpui_kit::test]
    fn a_group_too_large_to_resize_in_one_write_says_so(cx: &mut TestAppContext) {
        let (_window, app) = test_app(cx);
        let mut nodes = paths(200, "g");
        nodes.insert(
            0,
            crate::scene::SceneNode {
                id: "g".into(),
                kind: "Group".into(),
                parent: Some("page-1".into()),
                position: 0,
                title: String::new(),
                text: String::new(),
                meta: serde_json::json!({"x": 0.0, "y": 0.0}),
            },
        );
        open_scene(cx, &app, nodes);
        app.update(cx, |a, cx| {
            let before = a.scene().unwrap().get("0@1").unwrap().world;
            a.commit_canvas_resize("g", Aabb::from_xywh(0.0, 0.0, 900.0, 900.0), cx);
            assert_eq!(a.scene().unwrap().get("0@1").unwrap().world, before);
            assert!(!a.can_undo());
            assert_eq!(a.toasts.len(), 1);
            let toast = &a.toasts[0].message;
            assert!(toast.contains("limit 500"), "{toast}");
        });
    }

    #[gpui_kit::test]
    fn layers_on_their_way_into_a_group_are_not_moved_from_their_old_place(
        cx: &mut TestAppContext,
    ) {
        let (window, app) = test_app(cx);
        open_scene(cx, &app, paths(2, "page-1"));
        app.update(cx, |a, _| {
            a.api = Some(Arc::new(ApiClient::unanswered()));
        });
        cx.update_window(window.into(), |_, window, cx| {
            window.render_frame(cx);
            app.read(cx).focus_handle.clone().focus(window, cx);
            window.render_frame(cx);
            window.press("ctrl-a", cx);
            window.press("ctrl-g", cx);
            assert!(app.read(cx).is_create_pending(), "the group is saving");
            window.press("right", cx);
            app.update(cx, |a, cx| {
                a.commit_canvas_move(&["0@1".to_owned()], 5.0, 5.0, cx);
                assert!(a.write_queue.is_empty());
            });
        })
        .unwrap();
    }

    fn set_conn(cx: &mut TestAppContext, app: &Entity<CboardApp>, state: ConnState) {
        app.update(cx, |a, cx| {
            a.handle_event(AppEvent::Ws(a.ws_generation, WsEvent::Conn(state)), cx)
        });
    }

    /// One frame drawn and its events delivered, before and after `f`.
    fn frame<R>(
        cx: &mut TestAppContext,
        window: gpui_kit::WindowHandle<Root>,
        f: impl FnOnce(&mut Window, &mut App) -> R,
    ) -> R {
        let out = cx
            .update_window(window.into(), |_, window, cx| {
                window.render_frame(cx);
                window.render_frame(cx);
                let out = f(window, cx);
                window.render_frame(cx);
                out
            })
            .unwrap();
        cx.run_until_parked();
        out
    }

    /// Notebooks (or My documents) with two items of its own and no server, the second one open.
    fn open_notes(
        cx: &mut TestAppContext,
        surface: Surface,
    ) -> (gpui_kit::WindowHandle<Root>, Entity<CboardApp>) {
        let (window, app) = test_app(cx);
        set_conn(cx, &app, ConnState::Live);
        app.update(cx, |a, cx| a.switch_surface(surface, None, cx));
        for _ in 0..2 {
            frame(cx, window, |window, cx| window.click("nb-new", cx));
        }
        (window, app)
    }

    fn notes(app: &Entity<CboardApp>, cx: &App) -> Entity<NotebooksView> {
        let a = app.read(cx);
        a.notebooks.clone().or(a.user_docs.clone()).unwrap()
    }

    /// Takes the focus from the field being typed in, as pressing the X can.
    fn blur(
        cx: &mut TestAppContext,
        window: gpui_kit::WindowHandle<Root>,
        app: &Entity<CboardApp>,
    ) {
        frame(cx, window, |window, cx| {
            app.read(cx).focus_handle.clone().focus(window, cx)
        });
    }

    fn type_in_a_new_box(
        cx: &mut TestAppContext,
        window: gpui_kit::WindowHandle<Root>,
        text: &str,
    ) {
        frame(cx, window, |window, cx| window.click("nb-tool-text", cx));
        frame(cx, window, |window, cx| {
            window.click_at("nb-page-scroll", gpui_kit::point(px(300.0), px(200.0)), cx)
        });
        frame(cx, window, |window, cx| window.input(text, cx));
    }

    fn saved_texts(app: &Entity<CboardApp>, cx: &App) -> Vec<String> {
        let scene = notes(app, cx).read(cx).server_scene_for_test();
        scene
            .nodes
            .into_iter()
            .flat_map(|n| [n.text, n.title])
            .collect()
    }

    /// Text typed before the project stopped taking edits stays in its field, closing asks about
    /// it, and it is saved once the project takes edits again.
    fn assert_kept_and_saved_later(
        cx: &mut TestAppContext,
        window: gpui_kit::WindowHandle<Root>,
        app: &Entity<CboardApp>,
        field: &'static str,
        state: ConnState,
    ) {
        set_conn(cx, app, state);
        blur(cx, window, app);
        assert_eq!(ask_to_close(cx, window), (false, true), "{field}");
        cx.simulate_prompt_answer("Keep open");
        cx.run_until_parked();
        frame(cx, window, |window, _| {
            assert_eq!(window.find(field).value(), Some("Typed"));
        });
        cx.read(|cx| assert!(!saved_texts(app, cx).contains(&"Typed".to_owned())));
        set_conn(cx, app, ConnState::Live);
        assert_eq!(ask_to_close(cx, window), (true, false), "{field}");
        cx.read(|cx| assert!(saved_texts(app, cx).contains(&"Typed".to_owned())));
    }

    fn add_project(cx: &mut TestAppContext, app: &Entity<CboardApp>, id: &str) {
        app.update(cx, |a, _| {
            a.projects.push(ProjectEntry {
                id: id.into(),
                title: id.into(),
                ..ProjectEntry::default()
            })
        });
    }

    fn active_project(cx: &TestAppContext, app: &Entity<CboardApp>) -> Option<String> {
        app.read_with(cx, |a, _| a.active_project_id.clone())
    }

    /// Every way out of a project that would drop the text typed in it.
    fn ways_out() -> [(&'static str, CommandKind, Option<String>); 3] {
        let p2 = || Some("p2".to_owned());
        [
            (
                "another project",
                CommandKind::OpenProject("p2".into()),
                p2(),
            ),
            // Opening it again reloads it.
            (
                "the same project",
                CommandKind::OpenProject("p1".into()),
                Some("p1".to_owned()),
            ),
            ("Home", CommandKind::GoSurface(Surface::Home), None),
        ]
    }

    fn go(cx: &mut TestAppContext, app: &Entity<CboardApp>, to: &CommandKind) {
        app.update(cx, |a, cx| {
            a.execute_command_with_window(to.clone(), None, cx)
        });
        cx.run_until_parked();
    }

    #[gpui_kit::test]
    fn the_custom_ink_and_text_size_outlive_the_notebooks_tab(cx: &mut TestAppContext) {
        let (window, app) = open_notes(cx, Surface::Notebooks);
        frame(cx, window, |window, cx| window.click("nb-tool-text", cx));
        frame(cx, window, |window, cx| window.click("nb-size-up", cx));
        frame(cx, window, |window, cx| window.click("nb-color-custom", cx));
        frame(cx, window, |window, cx| window.click("color-picker-sv", cx));
        let left = cx.read(|cx| notes(&app, cx).read(cx).ink_session());
        assert_eq!(left.text_pt, Some(13));
        assert!(left.custom.is_some());

        go(cx, &app, &CommandKind::GoSurface(Surface::Canvas));
        frame(cx, window, |_, _| ());
        app.read_with(cx, |a, _| assert!(a.notebooks.is_none()));
        go(cx, &app, &CommandKind::GoSurface(Surface::Notebooks));
        frame(cx, window, |_, _| ());
        let back = cx.read(|cx| notes(&app, cx).read(cx).ink_session());
        assert_eq!(back, left);
        app.read_with(cx, |a, _| {
            assert_eq!(a.annotate_ink_session, InkSession::default());
        });
    }

    #[gpui_kit::test]
    fn leaving_a_read_only_project_asks_before_it_drops_notebook_text(cx: &mut TestAppContext) {
        for (name, to, lands_on) in ways_out() {
            let (window, app) = open_notes(cx, Surface::Notebooks);
            add_project(cx, &app, "p2");
            type_in_a_new_box(cx, window, "Typed");
            set_conn(cx, &app, ConnState::ReadOnly);

            go(cx, &app, &to);
            assert!(cx.has_pending_prompt(), "{name}");
            // Asking twice shows one question.
            go(cx, &app, &to);
            cx.simulate_prompt_answer("Stay");
            cx.run_until_parked();
            assert!(!cx.has_pending_prompt(), "{name}");
            assert_eq!(active_project(cx, &app).as_deref(), Some("p1"), "{name}");
            frame(cx, window, |window, _| {
                assert_eq!(window.find("nb-block-input").value(), Some("Typed"));
            });

            go(cx, &app, &to);
            cx.simulate_prompt_answer("Switch anyway");
            cx.run_until_parked();
            assert_eq!(active_project(cx, &app), lands_on, "{name}");
            // What was typed is gone, so it cannot end up in a project that takes edits.
            set_conn(cx, &app, ConnState::Live);
            app.read_with(cx, |a, cx| {
                assert!(!a.edits_refused(cx) && !a.unsaved(cx), "{name}")
            });
        }
    }

    #[gpui_kit::test]
    fn leaving_a_project_that_takes_edits_does_not_ask(cx: &mut TestAppContext) {
        for (name, to, lands_on) in ways_out() {
            let (window, app) = open_notes(cx, Surface::Notebooks);
            add_project(cx, &app, "p2");
            type_in_a_new_box(cx, window, "Typed");
            go(cx, &app, &to);
            assert!(!cx.has_pending_prompt(), "{name}");
            assert_eq!(active_project(cx, &app), lands_on, "{name}");
        }
    }

    /// The canvas of p1 with "Typed" in a text layer, in a project that became read-only.
    fn typed_on_a_read_only_canvas(
        cx: &mut TestAppContext,
    ) -> (gpui_kit::WindowHandle<Root>, Entity<CboardApp>) {
        let (window, app) = test_app(cx);
        add_project(cx, &app, "p2");
        app.update(cx, |a, cx| {
            let page = |id: &str| DesignPage {
                id: id.into(),
                title: id.into(),
            };
            let resp = SceneResponse {
                nodes: vec![crate::scene::SceneNode {
                    id: "t1".into(),
                    kind: "TextNode".into(),
                    parent: Some("page-1".into()),
                    position: 0,
                    title: String::new(),
                    text: "Old".into(),
                    meta: serde_json::json!({"x": 24.0, "y": 10.0, "w": 100.0, "h": 80.0}),
                }],
                truncated: false,
                canvases: vec!["page-1".into(), "page-2".into()],
                designs: vec!["page-1".into(), "page-2".into()],
                design_pages: vec![page("page-1"), page("page-2")],
                styles: Default::default(),
                revision: None,
            };
            a.seed_for_test(a.projects.clone(), Some("p1".into()), Some(resp), cx);
            a.viewport
                .update(cx, |vp, cx| vp.request_inline_text_edit("t1".into(), cx));
        });
        frame(cx, window, |window, cx| {
            window.press(SELECT_ALL, cx);
            window.input("Typed", cx);
        });
        set_conn(cx, &app, ConnState::ReadOnly);
        (window, app)
    }

    fn canvas_text_is_kept(cx: &mut TestAppContext, window: gpui_kit::WindowHandle<Root>) {
        frame(cx, window, |window, _| {
            assert_eq!(window.find("inline-text-editor").value(), Some("Typed"));
        });
    }

    #[gpui_kit::test]
    fn leaving_a_read_only_canvas_asks_before_it_drops_text(cx: &mut TestAppContext) {
        let (window, app) = typed_on_a_read_only_canvas(cx);
        go(cx, &app, &CommandKind::OpenProject("p2".into()));
        cx.simulate_prompt_answer("Stay");
        cx.run_until_parked();
        assert_eq!(active_project(cx, &app).as_deref(), Some("p1"));
        canvas_text_is_kept(cx, window);

        app.update(cx, |a, cx| a.switch_page_from_rail("page-2".into(), cx));
        cx.run_until_parked();
        cx.simulate_prompt_answer("Stay");
        cx.run_until_parked();
        app.read_with(cx, |a, _| {
            assert_eq!(a.active_page_id.as_deref(), Some("page-1"))
        });
        canvas_text_is_kept(cx, window);

        app.update(cx, |a, cx| a.switch_page_from_rail("page-2".into(), cx));
        cx.run_until_parked();
        cx.simulate_prompt_answer("Switch anyway");
        cx.run_until_parked();
        app.read_with(cx, |a, cx| {
            assert_eq!(a.active_page_id.as_deref(), Some("page-2"));
            assert!(!a.edits_refused(cx));
        });
    }

    #[gpui_kit::test]
    fn canvas_text_given_up_does_not_reach_the_next_project(cx: &mut TestAppContext) {
        let (window, app) = typed_on_a_read_only_canvas(cx);
        go(cx, &app, &CommandKind::OpenProject("p2".into()));
        cx.simulate_prompt_answer("Switch anyway");
        cx.run_until_parked();
        assert_eq!(active_project(cx, &app).as_deref(), Some("p2"));
        set_conn(cx, &app, ConnState::Live);
        frame(cx, window, |_, _| ());
        app.read_with(cx, |a, cx| {
            assert!(!a.viewport.read(cx).has_unsaved_text(cx));
            assert!(!a.inspector.read(cx).has_unsaved_fields());
        });
        assert_eq!(ask_to_close(cx, window), (true, false));
    }

    #[gpui_kit::test]
    fn another_surface_of_a_read_only_project_keeps_the_canvas_text(cx: &mut TestAppContext) {
        let (window, app) = typed_on_a_read_only_canvas(cx);
        for surface in [Surface::Notebooks, Surface::Canvas] {
            go(cx, &app, &CommandKind::GoSurface(surface));
            assert!(!cx.has_pending_prompt());
            frame(cx, window, |_, _| ());
        }
        canvas_text_is_kept(cx, window);
        // It is saved once the project takes edits again.
        set_conn(cx, &app, ConnState::Live);
        assert_eq!(ask_to_close(cx, window), (true, false));
        app.read_with(cx, |a, _| {
            assert_eq!(a.scene().unwrap().get("t1").unwrap().node.text, "Typed");
        });
    }

    #[gpui_kit::test]
    fn the_settings_switch_turns_closing_to_the_tray_off(cx: &mut TestAppContext) {
        let (window, app) = test_app(cx);
        let (_tx, rx) = mpsc::unbounded_channel();
        // Only for its tray: this test's own window is `window`.
        cx.update(|cx| {
            lifecycle::listen(rx, cx);
            lifecycle::start(LaunchConfig::default(), false, || true, cx);
        });
        app.update(cx, |a, cx| {
            a.embedded_server = true;
            a.switch_surface(Surface::Settings, None, cx);
        });
        assert!(app.read_with(cx, |a, _| a.prefs.close_to_tray));
        frame(cx, window, |window, cx| window.click("settings-tray", cx));
        assert!(!app.read_with(cx, |a, _| a.prefs.close_to_tray));
    }

    #[gpui_kit::test]
    fn a_notebook_text_box_keeps_its_text_when_the_project_becomes_read_only(
        cx: &mut TestAppContext,
    ) {
        let (window, app) = open_notes(cx, Surface::Notebooks);
        type_in_a_new_box(cx, window, "Typed");
        assert_kept_and_saved_later(cx, window, &app, "nb-block-input", ConnState::ReadOnly);
    }

    #[gpui_kit::test]
    fn a_saved_text_box_keeps_its_new_text_when_the_project_goes_offline(cx: &mut TestAppContext) {
        let (window, app) = open_notes(cx, Surface::Notebooks);
        type_in_a_new_box(cx, window, "Old");
        frame(cx, window, |window, cx| window.press("enter", cx));
        let id = cx.read(|cx| {
            let view = notes(&app, cx);
            let page = view.read(cx).state().selected_page().unwrap().clone();
            page.blocks[0].id.clone()
        });
        frame(cx, window, |window, cx| {
            window.click(format!("nb-block-{id}"), cx)
        });
        frame(cx, window, |window, cx| {
            window.press(SELECT_ALL, cx);
            window.input("Typed", cx);
        });
        assert_kept_and_saved_later(cx, window, &app, "nb-block-input", ConnState::Offline);
    }

    #[gpui_kit::test]
    fn a_notebook_name_keeps_its_text_when_the_project_becomes_read_only(cx: &mut TestAppContext) {
        let (window, app) = open_notes(cx, Surface::Notebooks);
        let id = cx.read(|cx| notes(&app, cx).read(cx).state().list[0].id.clone());
        frame(cx, window, |window, cx| {
            window.right_click(format!("nb-row-{id}"), cx)
        });
        frame(cx, window, |window, cx| window.click("nb-ctx-rename", cx));
        frame(cx, window, |window, cx| {
            window.press(SELECT_ALL, cx);
            window.input("Typed", cx);
        });
        assert_kept_and_saved_later(cx, window, &app, "nb-rename-input", ConnState::ReadOnly);
    }

    #[gpui_kit::test]
    fn a_document_title_keeps_its_text_when_the_project_becomes_read_only(cx: &mut TestAppContext) {
        let (window, app) = open_notes(cx, Surface::Documents);
        frame(cx, window, |window, cx| window.click("nb-header-title", cx));
        frame(cx, window, |window, cx| {
            window.press(SELECT_ALL, cx);
            window.input("Typed", cx);
        });
        assert_kept_and_saved_later(cx, window, &app, "nb-header-rename", ConnState::ReadOnly);
    }

    #[gpui_kit::test]
    fn a_field_nothing_was_typed_in_closes_when_the_project_becomes_read_only(
        cx: &mut TestAppContext,
    ) {
        let (window, app) = open_notes(cx, Surface::Notebooks);
        type_in_a_new_box(cx, window, "");
        cx.read(|cx| assert!(notes(&app, cx).read(cx).is_editing_block()));
        set_conn(cx, &app, ConnState::ReadOnly);
        frame(cx, window, |_, _| ());
        cx.read(|cx| assert!(!notes(&app, cx).read(cx).is_editing_block()));
        assert_eq!(ask_to_close(cx, window), (true, false));
    }

    #[gpui_kit::test]
    fn moving_around_a_read_only_project_does_not_drop_typed_text(cx: &mut TestAppContext) {
        let (window, app) = open_notes(cx, Surface::Notebooks);
        type_in_a_new_box(cx, window, "Typed");
        set_conn(cx, &app, ConnState::ReadOnly);
        let (open, other) = cx.read(|cx| {
            let view = notes(&app, cx);
            let st = view.read(cx).state();
            let open = st.selection.notebook.clone().unwrap();
            let other = st.list.iter().find(|n| n.id != open).unwrap().id.clone();
            (open, other)
        });
        // Another notebook: this one stays open, and says why.
        frame(cx, window, |window, cx| {
            window.click(format!("nb-open-{other}"), cx)
        });
        frame(cx, window, |window, cx| {
            let view = notes(&app, cx);
            assert_eq!(
                view.read(cx).state().selection.notebook.as_deref(),
                Some(open.as_str())
            );
            assert!(window.try_find("nb-notice").is_some());
        });
        // Another surface and back.
        app.update(cx, |a, cx| a.switch_surface(Surface::Canvas, None, cx));
        frame(cx, window, |_, _| ());
        assert_eq!(ask_to_close(cx, window), (false, true), "from the canvas");
        cx.simulate_prompt_answer("Keep open");
        cx.run_until_parked();
        app.update(cx, |a, cx| a.switch_surface(Surface::Notebooks, None, cx));
        frame(cx, window, |window, _| {
            assert_eq!(window.find("nb-block-input").value(), Some("Typed"));
        });
        // Escape gives the text up; then nothing holds up closing.
        frame(cx, window, |window, cx| window.click("nb-block-input", cx));
        frame(cx, window, |window, cx| window.press("escape", cx));
        assert_eq!(ask_to_close(cx, window), (true, false));
    }

    #[gpui_kit::test]
    fn a_document_title_survives_a_read_only_visit_to_another_surface(cx: &mut TestAppContext) {
        let (window, app) = open_notes(cx, Surface::Documents);
        frame(cx, window, |window, cx| window.click("nb-header-title", cx));
        frame(cx, window, |window, cx| {
            window.press(SELECT_ALL, cx);
            window.input("Typed", cx);
        });
        set_conn(cx, &app, ConnState::Offline);
        app.update(cx, |a, cx| a.switch_surface(Surface::Canvas, None, cx));
        frame(cx, window, |_, _| ());
        assert_eq!(ask_to_close(cx, window), (false, true));
        cx.simulate_prompt_answer("Keep open");
        cx.run_until_parked();
        app.update(cx, |a, cx| a.switch_surface(Surface::Documents, None, cx));
        frame(cx, window, |window, _| {
            assert_eq!(window.find("nb-header-rename").value(), Some("Typed"));
        });
    }

    #[gpui_kit::test]
    fn a_kept_title_goes_to_its_own_document_once_the_project_takes_edits(cx: &mut TestAppContext) {
        let (window, app) = open_notes(cx, Surface::Documents);
        let title = |cx: &mut TestAppContext, id: &str| {
            cx.read(|cx| {
                let view = notes(&app, cx);
                let list = &view.read(cx).state().list;
                list.iter().find(|n| n.id == id).unwrap().title.clone()
            })
        };
        let (open, other) = cx.read(|cx| {
            let view = notes(&app, cx);
            let st = view.read(cx).state();
            let open = st.selection.notebook.clone().unwrap();
            let other = st.list.iter().find(|n| n.id != open).unwrap().id.clone();
            (open, other)
        });
        let other_title = title(cx, &other);
        frame(cx, window, |window, cx| window.click("nb-header-title", cx));
        frame(cx, window, |window, cx| {
            window.press(SELECT_ALL, cx);
            window.input("Typed", cx);
        });
        set_conn(cx, &app, ConnState::ReadOnly);
        blur(cx, window, &app);
        set_conn(cx, &app, ConnState::Live);
        frame(cx, window, |window, cx| {
            window.click(format!("nb-open-{other}"), cx)
        });
        app.update(cx, |a, cx| a.commit_unsaved(cx));
        assert_eq!(title(cx, &open), "Typed");
        assert_eq!(title(cx, &other), other_title);
    }

    #[gpui_kit::test]
    fn a_field_left_while_read_only_is_saved_when_the_project_takes_edits(cx: &mut TestAppContext) {
        let (window, app) = open_notes(cx, Surface::Notebooks);
        type_in_a_new_box(cx, window, "Typed");
        set_conn(cx, &app, ConnState::Offline);
        blur(cx, window, &app);
        set_conn(cx, &app, ConnState::Live);
        frame(cx, window, |_, _| ());
        cx.read(|cx| {
            assert!(saved_texts(&app, cx).contains(&"Typed".to_owned()));
            assert!(!notes(&app, cx).read(cx).is_editing_block());
        });
    }

    #[gpui_kit::test]
    fn a_short_offline_spell_does_not_close_the_box_being_typed_in(cx: &mut TestAppContext) {
        let (window, app) = open_notes(cx, Surface::Notebooks);
        type_in_a_new_box(cx, window, "Ty");
        set_conn(cx, &app, ConnState::Offline);
        frame(cx, window, |_, _| ());
        set_conn(cx, &app, ConnState::Live);
        frame(cx, window, |window, cx| window.input("ped", cx));
        frame(cx, window, |window, cx| window.press("enter", cx));
        cx.read(|cx| assert!(saved_texts(&app, cx).contains(&"Typed".to_owned())));
    }

    #[gpui_kit::test]
    fn document_text_kept_offline_is_saved_when_the_project_takes_edits(cx: &mut TestAppContext) {
        let (window, app) = open_notes(cx, Surface::Documents);
        frame(cx, window, |window, cx| {
            window.click_at("doc-sheet", point(px(50.0), px(200.0)), cx)
        });
        frame(cx, window, |window, cx| window.input("Typed", cx));
        set_conn(cx, &app, ConnState::Offline);
        cx.executor().advance_clock(Duration::from_secs(5));
        cx.run_until_parked();
        cx.read(|cx| assert!(!saved_texts(&app, cx).contains(&"Typed".to_owned())));
        set_conn(cx, &app, ConnState::Live);
        cx.read(|cx| assert!(saved_texts(&app, cx).contains(&"Typed".to_owned())));
    }

    #[gpui_kit::test]
    fn leaving_notebooks_saves_the_text_box_being_typed_in(cx: &mut TestAppContext) {
        let (window, app) = open_notes(cx, Surface::Notebooks);
        type_in_a_new_box(cx, window, "Typed");
        let view = cx.read(|cx| notes(&app, cx));
        app.update(cx, |a, cx| a.switch_surface(Surface::Canvas, None, cx));
        frame(cx, window, |_, _| ());
        view.read_with(cx, |v, _| {
            let scene = v.server_scene_for_test();
            assert!(scene.nodes.iter().any(|n| n.text == "Typed"));
        });
    }

    #[gpui_kit::test]
    fn text_kept_from_a_read_only_spell_is_saved_from_another_surface(cx: &mut TestAppContext) {
        let (window, app) = open_notes(cx, Surface::Notebooks);
        type_in_a_new_box(cx, window, "Typed");
        set_conn(cx, &app, ConnState::ReadOnly);
        let view = cx.read(|cx| notes(&app, cx));
        app.update(cx, |a, cx| a.switch_surface(Surface::Canvas, None, cx));
        frame(cx, window, |_, _| ());
        set_conn(cx, &app, ConnState::Live);
        frame(cx, window, |_, _| ());
        view.read_with(cx, |v, _| {
            let scene = v.server_scene_for_test();
            assert!(scene.nodes.iter().any(|n| n.text == "Typed"));
        });
        app.read_with(cx, |a, _| assert!(a.notebooks.is_none()));
    }

    #[gpui_kit::test]
    fn closing_asks_about_a_write_that_failed_just_before_the_click(cx: &mut TestAppContext) {
        let (window, app) = test_app(cx);
        let api = Arc::new(ApiClient::new("http://127.0.0.1:1").unwrap());
        app.update(cx, |a, _| {
            a.api = Some(Arc::clone(&api));
            a.in_flight_write = Some(7);
        });
        // The write has failed on the network thread, and the UI has not heard of it.
        drop(api.spawn_write(async { Err::<(), _>("refused".to_owned()) }));
        while api.writes_in_flight() > 0 {
            std::thread::yield_now();
        }
        let closes = gpui_kit::VisualTestContext::from_window(window.into(), cx).simulate_close();
        assert!(!closes);
        app.update(cx, |a, cx| {
            a.handle_event(
                AppEvent::SceneOpsCompleted {
                    write_id: 7,
                    project_id: "p1".into(),
                    page_id: "page-1".into(),
                    ops: Vec::new(),
                    kind: WriteKind::Normal {
                        pending: None,
                        nudge_group: None,
                        enter_inline_text: false,
                        select_created: false,
                    },
                    optimistically_applied: false,
                    result: Err("refused".into()),
                },
                cx,
            );
        });
        cx.executor().advance_clock(CLOSE_POLL);
        cx.run_until_parked();
        assert!(
            cx.has_pending_prompt(),
            "the lost write must be asked about"
        );
        cx.simulate_prompt_answer("Keep open");
        cx.run_until_parked();

        // The user knows of that failure now: it does not hold up the next close.
        cx.update_window(window.into(), |_, window, cx| window.render_frame(cx))
            .unwrap();
        assert_eq!(ask_to_close(cx, window), (true, false));
    }

    #[gpui_kit::test]
    fn graph_display_settings_survive_a_restart_and_project_switches(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(crate::prefs::GPUI_PREFS_FILE);
        let saved = GraphDisplay {
            show_arrows: true,
            label_threshold: 0.25,
            node_size_scale: 1.5,
        };
        let prefs = AppPrefs {
            graph_display: saved,
            ..AppPrefs::default()
        };
        save_prefs(&path, &prefs).unwrap();

        cx.update(|cx| {
            gpui_kit::init(cx);
            register_keybindings(cx);
        });
        let mut app = None;
        let window = cx.open_window(size(px(1280.0), px(820.0)), |window, cx| {
            let cfg = LaunchConfig {
                server_url: "http://127.0.0.1:0".into(),
                prefs_path: Some(path.clone()),
                initial_prefs: load_prefs(&path),
                ..LaunchConfig::default()
            };
            let view = cx.new(|cx| CboardApp::new(cfg, false, window, cx));
            view.update(cx, |a, cx| {
                let project = |id: &str| ProjectEntry {
                    id: id.into(),
                    title: id.into(),
                    ..ProjectEntry::default()
                };
                a.seed_for_test(
                    vec![project("p1"), project("p2")],
                    Some("p1".into()),
                    None,
                    cx,
                );
                a.api = Some(Arc::new(ApiClient::unanswered()));
                a.switch_surface(Surface::Graph, Some(window), cx);
            });
            app = Some(view.clone());
            Root::new(view, window, cx)
        });
        let app = app.unwrap();
        let shown = |cx: &mut TestAppContext| {
            app.read_with(cx, |a, cx| {
                a.graph.as_ref().unwrap().read(cx).display_for_test(cx)
            })
        };
        frame(cx, window, |_, _| {});
        assert_eq!(shown(cx), (saved, saved));

        frame(cx, window, |window, cx| {
            window.click("graph-sec-filters", cx);
            window.click("graph-sec-groups", cx);
            window.click("graph-flag-show-arrows", cx);
        });
        let toggled = GraphDisplay {
            show_arrows: false,
            ..saved
        };
        assert_eq!(load_prefs(&path).graph_display, toggled);

        app.update(cx, |a, cx| a.switch_surface(Surface::Canvas, None, cx));
        frame(cx, window, |_, _| {});
        app.update(cx, |a, cx| a.switch_surface(Surface::Graph, None, cx));
        frame(cx, window, |_, _| {});
        assert_eq!(shown(cx), (toggled, toggled));

        app.update(cx, |a, cx| {
            a.open_project("p2".into(), None, cx);
            a.switch_surface(Surface::Graph, None, cx);
        });
        frame(cx, window, |_, _| {});
        assert_eq!(shown(cx), (toggled, toggled));
    }

    /// My documents with one empty document open, on a server in this process.
    struct ServedDoc {
        window: gpui_kit::WindowHandle<Root>,
        app: Entity<CboardApp>,
        api: Arc<ApiClient>,
        /// A client of its own for the test, so the app's runtime can be held up.
        reader: ApiClient,
        rt: tokio::runtime::Runtime,
        project: String,
        doc: String,
        server: crate::runtime::EmbeddedServer,
        faults: crate::api::faults::Faults,
        _data: tempfile::TempDir,
    }

    impl ServedDoc {
        fn open(cx: &mut TestAppContext) -> Self {
            cx.executor().allow_parking();
            let data = tempfile::tempdir().unwrap();
            let server =
                crate::runtime::EmbeddedServer::start_without_background(data.path(), Some(0))
                    .unwrap();
            let reader = ApiClient::new(server.base_url.clone()).unwrap();
            let rt = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .unwrap();
            let (project, doc) = rt.block_on(async {
                let project = reader.create_project("Docs", "private").await.unwrap().id;
                let ops = crate::notebooks_model::create_document_ops("Doc");
                let reply = reader.write_scene_ops(&project, ops).await.unwrap();
                let made = reply.created.iter();
                let doc = made
                    .filter(|c| c.client_id.as_deref() == Some("nb"))
                    .map(|c| c.node_id.clone())
                    .next();
                (project, doc.unwrap())
            });
            let faults = crate::api::faults::Faults::before(&server.base_url);
            let api = Arc::new(ApiClient::new(faults.base_url.clone()).unwrap());
            let (window, app) = test_app(cx);
            app.update(cx, |a, cx| {
                a.api = Some(Arc::clone(&api));
                a.active_project_id = Some(project.clone());
                a.user_doc_selection.notebook = Some(doc.clone());
                a.switch_surface(Surface::Documents, None, cx);
            });
            set_conn(cx, &app, ConnState::Live);
            let started = Instant::now();
            loop {
                frame(cx, window, |_, _| ());
                if cx.read(|cx| !notes(&app, cx).read(cx).state().pages.is_empty()) {
                    break;
                }
                assert!(started.elapsed() < Duration::from_secs(20), "no document");
                std::thread::sleep(Duration::from_millis(10));
            }
            frame(cx, window, |window, cx| {
                window.click_at("doc-sheet", point(px(50.0), px(200.0)), cx)
            });
            Self {
                window,
                app,
                api,
                reader,
                rt,
                project,
                doc,
                server,
                faults,
                _data: data,
            }
        }

        /// Types lines without letting the view handle any answer of the server.
        fn type_lines(&self, cx: &mut TestAppContext, lines: &[&str]) {
            cx.update_window(self.window.into(), |_, window, cx| {
                for (i, line) in lines.iter().enumerate() {
                    if i > 0 {
                        window.press("enter", cx);
                        window.render_frame(cx);
                    }
                    window.input(line, cx);
                    window.render_frame(cx);
                }
            })
            .unwrap();
        }

        fn start_save(&self, cx: &mut TestAppContext) {
            self.app.update(cx, |a, cx| a.commit_unsaved(cx));
        }

        /// Holds both threads of the app's runtime, so no write is sent until the result is dropped.
        fn hold_network(&self) -> std::sync::mpsc::Sender<()> {
            let held = Arc::new(std::sync::Barrier::new(3));
            let (hold, wait) = std::sync::mpsc::channel();
            let wait = Arc::new(std::sync::Mutex::new(wait));
            for _ in 0..2 {
                let (held, wait) = (Arc::clone(&held), Arc::clone(&wait));
                self.api.spawn_future(async move {
                    held.wait();
                    let _ = wait.lock().unwrap().recv();
                });
            }
            held.wait();
            hold
        }

        fn wait_for_answers(&self) {
            let started = Instant::now();
            while self.api.writes_in_flight() > 0 {
                assert!(started.elapsed() < Duration::from_secs(20), "no answer");
                std::thread::sleep(Duration::from_millis(2));
            }
        }

        /// The text of each block the server holds.
        fn stored(&self) -> Vec<String> {
            let read = self
                .reader
                .fetch_notes_scene(&self.project, Some(&self.doc));
            let scene = self.rt.block_on(read).unwrap();
            let mut st = crate::notebooks_model::NotebookState::for_documents(Default::default());
            st.selection.notebook = Some(self.doc.clone());
            st.apply_pages(&self.doc, &scene);
            let blocks = st.pages[0].blocks.iter();
            blocks.map(crate::doc_editor::text_of).collect()
        }

        /// Exits, then lets the view handle its answers: they must not send anything twice.
        fn exit_and_check(&mut self, cx: &mut TestAppContext, expected: &[&str], failed: usize) {
            self.app.update(cx, |a, cx| a.save_before_exit(cx));
            assert_eq!(self.stored(), expected, "stored when the exit went on");
            assert_eq!(self.api.writes_in_flight(), 0);
            for _ in 0..5 {
                cx.executor().advance_clock(Duration::from_secs(1));
                cx.run_until_parked();
                self.wait_for_answers();
            }
            assert_eq!(self.stored(), expected, "stored after the late answers");
            assert_eq!(self.api.failed_writes(), failed);
            self.server.shutdown();
        }
    }

    fn let_go_soon(hold: std::sync::mpsc::Sender<()>) -> std::thread::JoinHandle<()> {
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(100));
            drop(hold);
        })
    }

    #[gpui_kit::test]
    fn exit_waits_for_the_save_of_a_document(cx: &mut TestAppContext) {
        let mut t = ServedDoc::open(cx);
        t.type_lines(cx, &["One", "Two"]);
        let release = let_go_soon(t.hold_network());
        t.exit_and_check(cx, &["One", "Two"], 0);
        release.join().unwrap();
    }

    #[gpui_kit::test]
    fn exit_sends_document_text_typed_during_an_earlier_save(cx: &mut TestAppContext) {
        let mut t = ServedDoc::open(cx);
        let hold = t.hold_network();
        t.type_lines(cx, &["One", "Two"]);
        t.start_save(cx);
        assert_eq!(t.api.writes_in_flight(), 1, "a document save counts");
        t.type_lines(cx, &[" more", "Three"]);
        let release = let_go_soon(hold);
        t.exit_and_check(cx, &["One", "Two more", "Three"], 0);
        release.join().unwrap();
    }

    #[gpui_kit::test]
    fn exit_sends_document_text_typed_before_an_answer_was_handled(cx: &mut TestAppContext) {
        let mut t = ServedDoc::open(cx);
        t.type_lines(cx, &["One", "Two"]);
        t.start_save(cx);
        let started = Instant::now();
        while t.stored() != ["One", "Two"] {
            assert!(started.elapsed() < Duration::from_secs(20), "not stored");
        }
        t.wait_for_answers();
        assert!(cx.read(|cx| notes(&t.app, cx).read(cx).unsaved()));
        t.type_lines(cx, &[" more", "Three"]);
        t.exit_and_check(cx, &["One", "Two more", "Three"], 0);
    }

    #[gpui_kit::test]
    fn exit_stores_document_text_once_when_an_answer_is_lost(cx: &mut TestAppContext) {
        use crate::api::faults::Fault;
        for fault in [Fault::LoseAnswer, Fault::Break, Fault::Refuse] {
            let mut t = ServedDoc::open(cx);
            t.faults.plan(&[fault]);
            t.type_lines(cx, &["One", "Two"]);
            t.start_save(cx);
            t.type_lines(cx, &[" more", "Three"]);
            t.exit_and_check(cx, &["One", "Two more", "Three"], 1);
            assert!(t.faults.done());
        }
    }

    #[gpui_kit::test]
    fn a_document_save_that_fails_counts_as_failed(cx: &mut TestAppContext) {
        let mut t = ServedDoc::open(cx);
        t.type_lines(cx, &["One"]);
        t.server.shutdown();
        t.start_save(cx);
        let started = Instant::now();
        while t.api.failed_writes() == 0 {
            assert!(started.elapsed() < Duration::from_secs(20), "not counted");
            std::thread::sleep(Duration::from_millis(5));
        }
        assert_eq!((t.api.failed_writes(), t.api.writes_in_flight()), (1, 0));
    }

    /// A live server with one page, and an app reading it with no socket of its own.
    struct CanvasHarness {
        app: Entity<CboardApp>,
        api: Arc<ApiClient>,
        /// The other writer. Its connections live on `rt`, so the app cannot share them.
        writer: ApiClient,
        rt: tokio::runtime::Runtime,
        project: String,
        page: String,
        _server: crate::runtime::EmbeddedServer,
        _data: tempfile::TempDir,
    }

    impl CanvasHarness {
        fn new(cx: &mut TestAppContext) -> Self {
            cx.executor().allow_parking();
            let data = tempfile::tempdir().unwrap();
            let server =
                crate::runtime::EmbeddedServer::start_without_background(data.path(), Some(0))
                    .unwrap();
            let api = Arc::new(ApiClient::new(server.base_url.clone()).unwrap());
            let writer = ApiClient::new(server.base_url.clone()).unwrap();
            let rt = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .unwrap();
            let (project, page) = rt.block_on(async {
                let project = writer.create_project("Canvas", "private").await.unwrap().id;
                let ops = crate::scene::create_page_ops("One");
                let reply = writer.write_scene_ops(&project, ops).await.unwrap();
                let page = crate::scene::created_page_id(&reply).unwrap();
                (project, page)
            });
            let (_, app) = test_app(cx);
            app.update(cx, |a, cx| {
                a.api = Some(Arc::clone(&api));
                a.active_project_id = Some(project.clone());
                // A socket that may edit, without one.
                a.conn = ConnState::Live;
                a.fetch_scene_for(&project, None, true, cx);
            });
            let this = Self {
                app,
                api,
                writer,
                rt,
                project,
                page,
                _server: server,
                _data: data,
            };
            settle(cx, &this.app);
            this.app.update(cx, |a, _| {
                assert_eq!(a.active_page_id.as_ref(), Some(&this.page));
                a.scene_reads = 0;
            });
            this
        }

        /// Another writer adds a frame to `page`.
        fn add_frame(&self, page: &str) -> String {
            let ops = serde_json::json!([{"op": "create", "kind": "Frame", "client_id": "f",
                "parent": page, "meta": {"x": 0, "y": 0, "w": 50, "h": 50}}]);
            let write = self.writer.write_scene_ops(&self.project, ops);
            let reply = self.rt.block_on(write).unwrap();
            reply.created[0].node_id.clone()
        }

        fn show(&self, cx: &mut TestAppContext, surface: Surface) {
            self.app
                .update(cx, |a, cx| a.switch_surface(surface, None, cx));
        }

        /// A write of the shown page is answered.
        fn answer_write(&self, cx: &mut TestAppContext) {
            self.app.update(cx, |a, cx| {
                a.in_flight_write = Some(99);
                let done = AppEvent::SceneOpsCompleted {
                    write_id: 99,
                    project_id: self.project.clone(),
                    page_id: self.page.clone(),
                    ops: Vec::new(),
                    kind: WriteKind::Normal {
                        pending: None,
                        nudge_group: None,
                        enter_inline_text: false,
                        select_created: false,
                    },
                    optimistically_applied: false,
                    result: Err("lost".into()),
                };
                a.handle_event(done, cx);
            });
        }

        fn add_page(&self, title: &str) -> String {
            let ops = crate::scene::create_page_ops(title);
            let write = self.writer.write_scene_ops(&self.project, ops);
            crate::scene::created_page_id(&self.rt.block_on(write).unwrap()).unwrap()
        }

        fn open_link(&self, cx: &mut TestAppContext, page: &str, layer: Option<&str>) {
            let place = Destination::Canvas {
                page: page.to_owned(),
                layer: layer.map(str::to_owned),
            };
            self.app.update(cx, |a, cx| a.open_destination(place, cx));
        }

        fn assert_on(&self, cx: &mut TestAppContext, page: &str) {
            self.app.update(cx, |a, _| {
                assert_eq!(a.active_page_id.as_deref(), Some(page));
            });
        }

        fn changed(&self, cx: &mut TestAppContext) {
            self.app.update(cx, |a, cx| {
                a.handle_event(
                    AppEvent::Ws(a.ws_generation, WsEvent::SceneChanged(None)),
                    cx,
                )
            });
        }

        fn reads(&self, cx: &mut TestAppContext) -> usize {
            self.app.update(cx, |a, _| a.scene_reads)
        }

        fn assert_shows(&self, cx: &mut TestAppContext, id: &str) {
            self.app.update(cx, |a, _| {
                assert!(a.scene.as_ref().is_some_and(|s| s.get(id).is_some()));
            });
        }
    }

    /// Runs until no read or write is under way and no shown canvas waits for one.
    fn settle(cx: &mut TestAppContext, app: &Entity<CboardApp>) {
        let started = Instant::now();
        loop {
            cx.run_until_parked();
            let idle = app.update(cx, |a, _| {
                a.scene_read.is_none()
                    && !(a.read_wanted() && a.surface == Surface::Canvas)
                    && !a.is_write_pending()
            });
            if idle {
                return;
            }
            assert!(started.elapsed() < Duration::from_secs(20), "never idle");
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    impl CanvasHarness {
        /// The app writes `ops` to the shown page.
        fn submit(&self, cx: &mut TestAppContext, ops: serde_json::Value) {
            let ops: Vec<SceneOp> = serde_json::from_value(ops).unwrap();
            self.app.update(cx, |a, cx| {
                a.submit_scene_ops(ops, false, false, false, cx);
                assert!(a.is_write_pending(), "the write went out");
            });
        }

        fn server(&self) -> SceneResponse {
            let read = self.writer.fetch_scene(&self.project, Some(&self.page));
            self.rt.block_on(read).unwrap()
        }

        fn revision(&self) -> u64 {
            self.server().revision.unwrap()
        }

        fn changed_at(&self, cx: &mut TestAppContext, revision: u64) {
            self.app.update(cx, |a, cx| {
                let event = WsEvent::SceneChanged(Some(revision));
                a.handle_event(AppEvent::Ws(a.ws_generation, event), cx)
            });
        }

        /// The write has been stored and its reply is not handled yet.
        fn stored_after(&self, revision: u64) {
            let started = Instant::now();
            while self.revision() == revision {
                assert!(started.elapsed() < Duration::from_secs(20), "never stored");
                std::thread::sleep(Duration::from_millis(5));
            }
        }

        /// A frame that was there before the reads were counted.
        fn frame(&self, cx: &mut TestAppContext) -> String {
            let id = self.add_frame(&self.page);
            self.changed(cx);
            settle(cx, &self.app);
            self.app.update(cx, |a, _| a.scene_reads = 0);
            id
        }

        fn assert_matches_server(&self, cx: &mut TestAppContext) {
            let server = DesignScene::new(&self.server(), &self.page);
            let shown = |s: &DesignScene| {
                let mut out: Vec<String> = s
                    .layers()
                    .iter()
                    .map(|l| {
                        let n = &l.node;
                        let meta: std::collections::BTreeMap<_, _> =
                            n.meta.as_object().into_iter().flatten().collect();
                        format!("{} {:?} {} {:?}", n.id, n.parent, n.position, meta)
                    })
                    .collect();
                out.sort();
                out
            };
            self.app.update(cx, |a, _| {
                assert_eq!(shown(a.scene.as_ref().unwrap()), shown(&server));
                assert_eq!(shown(a.confirmed_scene.as_ref().unwrap()), shown(&server));
            });
        }
    }

    fn set_x(node: &str, x: i64) -> serde_json::Value {
        serde_json::json!([{"op": "set_meta", "node": node, "key": "x", "value": x}])
    }

    #[gpui_kit::test]
    fn an_own_write_is_not_read_back(cx: &mut TestAppContext) {
        let h = CanvasHarness::new(cx);
        let frame = h.frame(cx);
        // The reply, then the change message.
        h.submit(cx, set_x(&frame, 7));
        settle(cx, &h.app);
        h.changed_at(cx, h.revision());
        settle(cx, &h.app);
        assert_eq!(h.reads(cx), 0);
        // The message, then the reply.
        let before = h.revision();
        h.submit(cx, set_x(&frame, 8));
        h.stored_after(before);
        h.changed_at(cx, h.revision());
        settle(cx, &h.app);
        assert_eq!(h.reads(cx), 0);
        // A new layer, whose id comes with the reply.
        h.submit(
            cx,
            serde_json::json!([{"op": "create", "kind": "Frame", "client_id": "m",
                "parent": h.page, "meta": {"x": 9, "y": 9, "w": 5, "h": 5}}]),
        );
        settle(cx, &h.app);
        h.changed_at(cx, h.revision());
        settle(cx, &h.app);
        assert_eq!(h.reads(cx), 0);
        h.assert_matches_server(cx);
    }

    #[gpui_kit::test]
    fn queued_own_writes_are_not_read_back(cx: &mut TestAppContext) {
        let h = CanvasHarness::new(cx);
        let frame = h.frame(cx);
        for x in 1..4 {
            h.submit(cx, set_x(&frame, x));
        }
        settle(cx, &h.app);
        h.changed_at(cx, h.revision());
        settle(cx, &h.app);
        assert_eq!(h.reads(cx), 0);
        h.assert_matches_server(cx);
    }

    #[gpui_kit::test]
    fn another_writer_before_between_or_after_is_read_once(cx: &mut TestAppContext) {
        let h = CanvasHarness::new(cx);
        let frame = h.frame(cx);
        // Before: the app has not heard of it when it writes.
        let theirs = h.add_frame(&h.page);
        h.submit(cx, set_x(&frame, 1));
        settle(cx, &h.app);
        assert_eq!(h.reads(cx), 0, "no message yet");
        h.changed_at(cx, h.revision());
        settle(cx, &h.app);
        assert_eq!(h.reads(cx), 1);
        h.assert_shows(cx, &theirs);
        h.assert_matches_server(cx);
        // Between the write being stored and its reply.
        let before = h.revision();
        h.submit(cx, set_x(&frame, 2));
        h.stored_after(before);
        let theirs = h.add_frame(&h.page);
        h.changed_at(cx, h.revision());
        settle(cx, &h.app);
        assert_eq!(h.reads(cx), 2);
        h.assert_shows(cx, &theirs);
        h.assert_matches_server(cx);
        // After.
        h.submit(cx, set_x(&frame, 3));
        settle(cx, &h.app);
        let theirs = h.add_frame(&h.page);
        h.changed_at(cx, h.revision());
        settle(cx, &h.app);
        assert_eq!(h.reads(cx), 3);
        h.assert_shows(cx, &theirs);
        h.assert_matches_server(cx);
    }

    #[gpui_kit::test]
    fn a_write_answered_after_a_page_switch_leaves_the_new_page_right(cx: &mut TestAppContext) {
        let h = CanvasHarness::new(cx);
        let frame = h.frame(cx);
        let two = h.add_page("Two");
        h.submit(cx, set_x(&frame, 4));
        h.app
            .update(cx, |a, cx| a.switch_page_from_rail(two.clone(), cx));
        settle(cx, &h.app);
        let there = h.add_frame(&two);
        h.changed_at(cx, h.revision());
        settle(cx, &h.app);
        h.assert_shows(cx, &there);
    }

    #[gpui_kit::test]
    fn an_optimistic_write_builds_its_scene_once(cx: &mut TestAppContext) {
        let h = CanvasHarness::new(cx);
        let frame = h.frame(cx);
        let gone = h.frame(cx);
        let builds = || crate::scene::BUILDS.with(std::cell::Cell::get);
        for writes in [1, 3] {
            crate::scene::BUILDS.with(|n| n.set(0));
            for x in 0..writes {
                h.submit(cx, set_x(&frame, 10 * writes + x));
            }
            settle(cx, &h.app);
            assert_eq!(builds(), writes as usize, "{writes} writes");
            h.assert_matches_server(cx);
        }
        // Another writer deletes a layer, so the first write fails and the second builds again.
        let delete = serde_json::json!([{"op": "delete", "node": gone}]);
        h.rt.block_on(h.writer.write_scene_ops(&h.project, delete))
            .unwrap();
        h.submit(cx, set_x(&gone, 1));
        h.submit(cx, set_x(&frame, 99));
        settle(cx, &h.app);
        h.assert_matches_server(cx);
    }

    #[gpui_kit::test]
    fn a_read_in_flight_when_a_write_is_answered_is_repeated(cx: &mut TestAppContext) {
        let h = CanvasHarness::new(cx);
        let frame = h.frame(cx);
        h.changed(cx);
        h.submit(cx, set_x(&frame, 5));
        settle(cx, &h.app);
        h.changed_at(cx, h.revision());
        settle(cx, &h.app);
        assert_eq!(h.reads(cx), 2);
        h.assert_matches_server(cx);
    }

    #[gpui_kit::test]
    fn what_cannot_be_built_locally_is_still_read(cx: &mut TestAppContext) {
        let h = CanvasHarness::new(cx);
        let frame = h.frame(cx);
        let mut reads = 0;
        let ops = [
            // A stack is laid out by the server.
            serde_json::json!([{"op": "set_meta", "node": frame, "key": "layout",
                "value": "row"}]),
            // A kit item's main is made by the server.
            serde_json::json!([{"op": "create", "kind": "ComponentInstance", "client_id": "k",
                "parent": h.page, "meta": {"component": "kit:badge", "x": 0, "y": 0}}]),
            // A write that fails.
            serde_json::json!([{"op": "delete", "node": "9@9"}]),
        ];
        for ops in ops {
            h.submit(cx, ops);
            settle(cx, &h.app);
            h.changed_at(cx, h.revision());
            settle(cx, &h.app);
            assert!(h.reads(cx) > reads);
            reads = h.reads(cx);
            h.assert_matches_server(cx);
        }
    }

    #[gpui_kit::test]
    fn a_missing_revision_or_a_reconnect_reads(cx: &mut TestAppContext) {
        let h = CanvasHarness::new(cx);
        h.frame(cx);
        // An older server sends no number.
        h.changed(cx);
        settle(cx, &h.app);
        assert_eq!(h.reads(cx), 1);
        h.app.update(cx, |a, cx| {
            for state in [ConnState::Reconnecting, ConnState::Live] {
                let event = WsEvent::Conn(state);
                a.handle_event(AppEvent::Ws(a.ws_generation, event), cx);
            }
        });
        settle(cx, &h.app);
        assert_eq!(h.reads(cx), 2);
        // A number the app has read already says nothing new.
        h.changed_at(cx, h.revision());
        settle(cx, &h.app);
        assert_eq!(h.reads(cx), 2);
        // Another page starts over: its number is its read's.
        let two = h.add_page("Two");
        h.app
            .update(cx, |a, cx| a.switch_page_from_rail(two.clone(), cx));
        settle(cx, &h.app);
        h.changed_at(cx, h.revision());
        settle(cx, &h.app);
        assert_eq!(h.reads(cx), 3);
    }

    /// `cargo nextest run --release -p cboard-desktop-gpui one_edit_of_a_large --run-ignored all
    /// --no-capture`: what one property edit costs on 2,500 layers, until the app is idle.
    #[gpui_kit::test]
    #[ignore = "a timing, not a check"]
    fn one_edit_of_a_large_page_timed(cx: &mut TestAppContext) {
        let h = CanvasHarness::new(cx);
        for batch in 0..5 {
            let ops: Vec<_> = (0..500)
                .map(|i| {
                    serde_json::json!({"op": "create", "kind": "Frame", "parent": h.page,
                        "meta": {"x": i * 20, "y": batch * 20, "w": 10, "h": 10}})
                })
                .collect();
            let write = h.writer.write_scene_ops(&h.project, ops.into());
            h.rt.block_on(write).unwrap();
        }
        h.app.update(cx, |a, _| a.conn = ConnState::Live);
        h.changed(cx);
        settle(cx, &h.app);
        let node = h.app.update(cx, |a, _| {
            assert_eq!(a.scene.as_ref().unwrap().layers().len(), 2500);
            a.scene.as_ref().unwrap().layers()[7].node.id.clone()
        });
        let (mut reads, mut builds, mut ms) = (0, 0, Vec::new());
        for x in 0..6 {
            h.app.update(cx, |a, _| a.scene_reads = 0);
            crate::scene::BUILDS.with(|n| n.set(0));
            let mut ui = Duration::ZERO;
            let ops = serde_json::json!([{"op": "set_meta", "node": node, "key": "x",
                "value": x + 1}]);
            let ops: Vec<SceneOp> = serde_json::from_value(ops).unwrap();
            let t = Instant::now();
            h.app
                .update(cx, |a, cx| a.submit_scene_ops(ops, false, false, false, cx));
            ui += t.elapsed();
            let mut told = false;
            loop {
                let t = Instant::now();
                cx.run_until_parked();
                ui += t.elapsed();
                let (writing, idle) = h.app.update(cx, |a, _| {
                    let writing = a.is_write_pending();
                    (writing, !writing && !a.awaits_scene())
                });
                if !writing && !told {
                    // The change message of this write.
                    let revision = h.revision();
                    let t = Instant::now();
                    h.changed_at(cx, revision);
                    ui += t.elapsed();
                    told = true;
                } else if idle && told {
                    break;
                }
                std::thread::sleep(Duration::from_millis(1));
            }
            // The first edit warms up.
            if x > 0 {
                reads += h.reads(cx);
                builds += crate::scene::BUILDS.with(std::cell::Cell::get);
                ms.push(ui.as_secs_f64() * 1e3);
            }
        }
        ms.sort_by(f64::total_cmp);
        eprintln!(
            "TIMING reads {} builds {} ui_ms {:.1}",
            reads / 5,
            builds / 5,
            ms[2]
        );
    }

    #[gpui_kit::test]
    fn a_hidden_canvas_is_read_only_when_it_is_shown(cx: &mut TestAppContext) {
        let h = CanvasHarness::new(cx);
        h.show(cx, Surface::Settings);
        let mut last = String::new();
        for _ in 0..3 {
            last = h.add_frame(&h.page);
            h.changed(cx);
            cx.run_until_parked();
        }
        assert_eq!(h.reads(cx), 0);
        h.show(cx, Surface::Canvas);
        settle(cx, &h.app);
        assert_eq!(h.reads(cx), 1);
        h.assert_shows(cx, &last);
    }

    #[gpui_kit::test]
    fn changes_during_a_read_join_into_one_more_read(cx: &mut TestAppContext) {
        let h = CanvasHarness::new(cx);
        let mut last = String::new();
        for _ in 0..3 {
            last = h.add_frame(&h.page);
            h.changed(cx);
        }
        settle(cx, &h.app);
        assert_eq!(h.reads(cx), 2);
        h.assert_shows(cx, &last);
    }

    #[gpui_kit::test]
    fn a_change_during_a_write_is_read_after_it(cx: &mut TestAppContext) {
        let h = CanvasHarness::new(cx);
        let mine = serde_json::json!([{"op": "create", "kind": "Frame", "client_id": "m",
            "parent": h.page, "meta": {"x": 9, "y": 9, "w": 5, "h": 5}}]);
        h.changed(cx);
        h.app.update(cx, |a, cx| {
            let mine = serde_json::from_value(mine).unwrap();
            a.submit_scene_ops(mine, false, false, false, cx);
        });
        let theirs = h.add_frame(&h.page);
        h.changed(cx);
        settle(cx, &h.app);
        h.assert_shows(cx, &theirs);
        h.app.update(cx, |a, _| {
            assert!(!a.is_write_pending() && !a.pending_ws_refetch);
        });
    }

    #[gpui_kit::test]
    fn a_page_switch_during_a_read_loads_the_new_page(cx: &mut TestAppContext) {
        let h = CanvasHarness::new(cx);
        let write = h
            .writer
            .write_scene_ops(&h.project, crate::scene::create_page_ops("Two"));
        let two = crate::scene::created_page_id(&h.rt.block_on(write).unwrap()).unwrap();
        let there = h.add_frame(&two);
        h.changed(cx);
        h.app
            .update(cx, |a, cx| a.switch_page_from_rail(two.clone(), cx));
        assert_eq!(h.reads(cx), 2, "the new page is asked for at once");
        settle(cx, &h.app);
        h.assert_shows(cx, &there);
        let later = h.add_frame(&two);
        h.changed(cx);
        settle(cx, &h.app);
        h.assert_shows(cx, &later);
    }

    #[gpui_kit::test]
    fn a_failed_read_does_not_block_later_ones(cx: &mut TestAppContext) {
        let h = CanvasHarness::new(cx);
        let dead = Arc::new(ApiClient::new("http://127.0.0.1:1").unwrap());
        h.app.update(cx, |a, _| a.api = Some(dead));
        h.changed(cx);
        h.app.update(cx, |a, _| a.api = Some(Arc::clone(&h.api)));
        let made = h.add_frame(&h.page);
        // Arrives while the failing read is in flight.
        h.changed(cx);
        settle(cx, &h.app);
        h.assert_shows(cx, &made);
        let later = h.add_frame(&h.page);
        h.changed(cx);
        settle(cx, &h.app);
        h.assert_shows(cx, &later);
    }

    #[gpui_kit::test]
    fn a_write_answered_during_a_read_replaces_that_read(cx: &mut TestAppContext) {
        let h = CanvasHarness::new(cx);
        h.changed(cx);
        h.answer_write(cx);
        assert_eq!(h.reads(cx), 2);
        settle(cx, &h.app);
        assert_eq!(h.reads(cx), 2);
    }

    /// The canvas is hidden while another writer works, then a place on it is opened.
    fn open_from_elsewhere(cx: &mut TestAppContext, new_page: bool) {
        let h = CanvasHarness::new(cx);
        h.show(cx, Surface::Settings);
        let page = if new_page {
            let write = h
                .writer
                .write_scene_ops(&h.project, crate::scene::create_page_ops("Two"));
            crate::scene::created_page_id(&h.rt.block_on(write).unwrap()).unwrap()
        } else {
            h.page.clone()
        };
        let layer = h.add_frame(&page);
        h.changed(cx);
        h.app.update(cx, |a, cx| {
            let layer = Some(layer.clone());
            a.open_destination(
                Destination::Canvas {
                    page: page.clone(),
                    layer,
                },
                cx,
            );
        });
        settle(cx, &h.app);
        h.app.update(cx, |a, _| {
            assert_eq!(a.active_page_id.as_ref(), Some(&page));
            assert_eq!(a.selected_layers, vec![layer.clone()]);
        });
    }

    #[gpui_kit::test]
    fn a_layer_made_while_the_canvas_was_hidden_opens(cx: &mut TestAppContext) {
        open_from_elsewhere(cx, false);
    }

    #[gpui_kit::test]
    fn a_page_made_while_the_canvas_was_hidden_opens(cx: &mut TestAppContext) {
        open_from_elsewhere(cx, true);
    }

    #[gpui_kit::test]
    fn a_later_page_switch_gives_up_the_place_waited_for(cx: &mut TestAppContext) {
        let h = CanvasHarness::new(cx);
        let other = h.add_page("Other");
        h.changed(cx);
        settle(cx, &h.app);
        let wanted = h.add_page("Wanted");
        h.changed(cx);
        h.open_link(cx, &wanted, None);
        h.app
            .update(cx, |a, cx| a.switch_page_from_rail(other.clone(), cx));
        settle(cx, &h.app);
        h.assert_on(cx, &other);
    }

    #[gpui_kit::test]
    fn a_place_opens_with_the_first_read_that_lists_it(cx: &mut TestAppContext) {
        let h = CanvasHarness::new(cx);
        let wanted = h.add_page("Wanted");
        h.changed(cx);
        h.open_link(cx, &wanted, None);
        h.changed(cx);
        // Nothing after the first read is answered.
        let silent = Arc::new(ApiClient::unanswered());
        h.app.update(cx, |a, _| a.api = Some(silent));
        let started = Instant::now();
        while h.reads(cx) < 2 {
            assert!(started.elapsed() < Duration::from_secs(20), "no answer");
            std::thread::sleep(Duration::from_millis(5));
            cx.run_until_parked();
        }
        h.assert_on(cx, &wanted);
    }

    #[gpui_kit::test]
    fn a_graph_element_newer_than_the_read_in_flight_is_selected(cx: &mut TestAppContext) {
        let h = CanvasHarness::new(cx);
        h.changed(cx);
        // The read is answered before the element exists; the app has not taken the answer yet.
        std::thread::sleep(Duration::from_millis(500));
        let made = h.add_frame(&h.page);
        h.changed(cx);
        h.app
            .update(cx, |a, cx| a.open_board_element(&h.page, &made, cx));
        settle(cx, &h.app);
        h.app
            .update(cx, |a, _| assert_eq!(a.selected_layers, vec![made.clone()]));
    }

    #[gpui_kit::test]
    fn a_write_answered_during_a_page_load_replaces_that_read(cx: &mut TestAppContext) {
        let h = CanvasHarness::new(cx);
        h.app.update(cx, |a, cx| {
            a.reset_active_page_for_fetch(Some(h.page.clone()), cx);
            a.fetch_scene_for(&h.project, Some(h.page.clone()), true, cx);
        });
        h.answer_write(cx);
        assert_eq!(h.reads(cx), 2);
        settle(cx, &h.app);
        assert_eq!(h.reads(cx), 2);
        h.app.update(cx, |a, cx| {
            assert!(a.scene.is_some() && !a.viewport.read(cx).is_loading());
        });
    }
}
