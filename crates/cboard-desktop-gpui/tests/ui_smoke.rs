use cboard_canvas::{Aabb, Point};
use cboard_core::time::Timestamp;
use cboard_desktop_gpui::{
    modal_view::AppModal,
    model::{ProjectEntry, Surface},
    prefs::{load_prefs, ThemePreference, GPUI_PREFS_FILE},
    runtime::CopyStatus,
    scene::{CanvasTool, DesignPage, SceneNode, SceneResponse},
    settings_view::copies_line,
    shell_view::{register_keybindings, CboardApp, Destination, LaunchConfig},
    theme::AppThemeMode,
};
use gpui_kit::{
    base::Root, component::theme::Theme, point, px, size, test::TestWindowExt, AppContext as _,
    Entity, Modifiers, ModifiersChangedEvent, MouseButton, MouseMoveEvent, TestAppContext,
    WindowHandle,
};
use serde_json::json;

fn mount_test_app_with_config(
    cx: &mut TestAppContext,
    config: LaunchConfig,
) -> (WindowHandle<Root>, Entity<CboardApp>, String) {
    cx.update(|cx| {
        gpui_kit::init(cx);
        register_keybindings(cx);
    });

    let project_id = "019a4000-0000-7000-8000-000000000099".to_owned();
    let mut app_entity = None;
    let window = cx.open_window(size(px(1280.0), px(820.0)), |window, cx| {
        let view = cx.new(|cx| CboardApp::new(config, false, window, cx));
        app_entity = Some(view.clone());
        Root::new(view, window, cx)
    });
    let app = app_entity.expect("app view built");

    let projects = vec![ProjectEntry {
        id: project_id.clone(),
        title: "Native GPUI Demo".into(),
        visibility: "private".into(),
        owner_id: "u-local".into(),
        archived: false,
        ..ProjectEntry::default()
    }];

    cx.update_window(window.into(), |_, _, cx| {
        app.update(cx, |app, cx| {
            app.seed_for_test(projects, None, None, cx);
        });
    })
    .unwrap();

    (window, app, project_id)
}

fn mount_test_app(cx: &mut TestAppContext) -> (WindowHandle<Root>, Entity<CboardApp>, String) {
    mount_test_app_with_config(cx, LaunchConfig::default())
}

fn seed_canvas(
    cx: &mut TestAppContext,
    window: WindowHandle<Root>,
    app: &Entity<CboardApp>,
    project_id: &str,
) {
    let projects = vec![ProjectEntry {
        id: project_id.to_owned(),
        title: "Native GPUI Demo".into(),
        visibility: "private".into(),
        owner_id: "u-local".into(),
        archived: false,
        ..ProjectEntry::default()
    }];
    let scene = SceneResponse {
        nodes: vec![
            SceneNode {
                id: "frame-hero".into(),
                kind: "Frame".into(),
                parent: Some("page-1".into()),
                position: 0,
                title: "Hero Frame".into(),
                text: String::new(),
                meta: json!({"x": 40.0, "y": 40.0, "w": 420.0, "h": 280.0, "title": "Hero Frame"}),
            },
            SceneNode {
                id: "rect-card".into(),
                kind: "VectorPath".into(),
                parent: Some("frame-hero".into()),
                position: 0,
                title: "Card".into(),
                text: String::new(),
                meta: json!({"x": 24.0, "y": 24.0, "w": 180.0, "h": 110.0, "fill": "#3b82f6", "radius": 8.0}),
            },
            SceneNode {
                id: "ellipse-badge".into(),
                kind: "VectorPath".into(),
                parent: Some("frame-hero".into()),
                position: 1,
                title: "Dot".into(),
                text: String::new(),
                meta: json!({"shape": "ellipse", "x": 240.0, "y": 32.0, "w": 80.0, "h": 80.0, "fill": "#22c55e"}),
            },
            SceneNode {
                id: "text-title".into(),
                kind: "TextNode".into(),
                parent: Some("frame-hero".into()),
                position: 2,
                title: String::new(),
                text: "Native GPU\nCanvas".into(),
                meta: json!({"x": 24.0, "y": 160.0, "w": 220.0, "h": 60.0}),
            },
        ],
        truncated: false,
        canvases: vec!["page-1".into(), "page-2".into()],
        designs: vec!["page-1".into(), "page-2".into()],
        design_pages: vec![
            DesignPage {
                id: "page-1".into(),
                title: "Architecture".into(),
            },
            DesignPage {
                id: "page-2".into(),
                title: "Flows".into(),
            },
        ],
        styles: Default::default(),
        revision: None,
    };
    cx.update_window(window.into(), |_, _, cx| {
        app.update(cx, |app, cx| {
            app.seed_for_test(projects, Some(project_id.to_owned()), Some(scene), cx);
        });
    })
    .unwrap();
}

#[gpui_kit::test]
fn shell_navigation_and_theme_toggle(cx: &mut TestAppContext) {
    let (window, app, project_id) = mount_test_app(cx);

    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(app.read(cx).current_surface(), Surface::Home);
        assert_eq!(app.read(cx).theme_mode(), AppThemeMode::AshDark);
        assert!(Theme::global(cx).is_dark());
        assert!(window.try_find("toggle-left-sidebar-btn").is_none());
        assert!(window.try_find("toggle-right-sidebar-btn").is_none());

        // Clicking Projects refresh starts at least a 1-rotation spin even without live API
        window.click("refresh-projects", cx);
        assert!(app.read(cx).is_projects_refresh_spinning());

        // Toggle Ash Dark -> Neutral Light
        window.click("theme-toggle-btn", cx);
        assert_eq!(app.read(cx).theme_mode(), AppThemeMode::Light);
        assert!(!Theme::global(cx).is_dark());

        // Click project card on Home -> navigates to Canvas. The sidebar toggles sit on the inner
        // sides of the top-bar clusters: right of the brand, left of Ctrl+K.
        window.click(format!("project-card-{project_id}"), cx);
        assert_eq!(app.read(cx).current_surface(), Surface::Canvas);
        window.render_frame(cx);
        assert!(
            window.find("toggle-left-sidebar-btn").bounds().left()
                >= window.find("brand-home-btn").bounds().right()
        );
        assert!(
            window.find("toggle-right-sidebar-btn").bounds().right()
                <= window.find("palette-trigger").bounds().left()
        );
        let topbar_ids = [
            "brand-home-btn",
            "nav-tab-Canvas",
            "nav-tab-Notebooks",
            "nav-tab-Documents",
            "nav-tab-Graph",
            "palette-trigger",
            "settings-btn",
            "theme-toggle-btn",
        ];
        let topbar_x: Vec<_> = topbar_ids
            .iter()
            .map(|id| window.find(*id).bounds().origin.x)
            .collect();
        let assert_topbar_stable = |window: &mut gpui_kit::Window| {
            for (id, x) in topbar_ids.iter().zip(&topbar_x) {
                assert_eq!(window.find(*id).bounds().origin.x, *x, "{id} shifted");
            }
        };

        // Switch across Notebooks (left only), Documents (left only), Graph (right only), Settings (none), Home (none)
        window.click("nav-tab-Notebooks", cx);
        assert_eq!(app.read(cx).current_surface(), Surface::Notebooks);
        window.render_frame(cx);
        assert!(window.try_find("toggle-left-sidebar-btn").is_some());
        assert!(window.try_find("toggle-right-sidebar-btn").is_none());
        assert_topbar_stable(window);

        window.click("nav-tab-Documents", cx);
        assert_eq!(app.read(cx).current_surface(), Surface::Documents);
        window.render_frame(cx);
        assert!(window.try_find("toggle-left-sidebar-btn").is_some());
        assert!(window.try_find("toggle-right-sidebar-btn").is_none());
        assert_topbar_stable(window);

        window.click("nav-tab-Graph", cx);
        assert_eq!(app.read(cx).current_surface(), Surface::Graph);
        window.render_frame(cx);
        assert!(window.try_find("toggle-left-sidebar-btn").is_none());
        assert!(window.try_find("toggle-right-sidebar-btn").is_some());
        assert!(window.try_find("nav-tab-graph-readonly").is_none());
        assert!(window.try_find("palette-trigger").is_some());
        assert_topbar_stable(window);

        window.click("settings-btn", cx);
        assert_eq!(app.read(cx).current_surface(), Surface::Settings);
        window.render_frame(cx);

        // Remote/Relay Share button stays aligned inside its section card bounds
        let relay_card = window.find("settings-sec-relay").bounds();
        let relay_btn = window.find("settings-relay-share").bounds();
        assert!(relay_btn.left() >= relay_card.left());
        assert!(relay_btn.right() <= relay_card.right());

        // Clicking Settings nav items scrolls settings-body to that section and back
        window.click("settings-nav-Server & MCP", cx);
        window.render_frame(cx);
        assert!(app.read(cx).settings_scroll_offset_y() < px(0.0));
        window.click("settings-nav-General", cx);
        window.render_frame(cx);
        assert_eq!(app.read(cx).settings_scroll_offset_y(), px(0.0));
        window.render_frame(cx);
        assert!(window.try_find("toggle-left-sidebar-btn").is_none());
        assert!(window.try_find("toggle-right-sidebar-btn").is_none());

        window.click("brand-home-btn", cx);
        assert_eq!(app.read(cx).current_surface(), Surface::Home);
    })
    .unwrap();
}

#[gpui_kit::test]
fn canvas_sidebars_palette_zoom_and_layer_selection(cx: &mut TestAppContext) {
    let (window, app, project_id) = mount_test_app(cx);
    seed_canvas(cx, window, &app, &project_id);

    step(cx, window, |window, cx| {
        window.render_frame(cx);
        assert_eq!(app.read(cx).current_surface(), Surface::Canvas);
        assert!(app.read(cx).sidebar_state().left_open);
        assert!(app.read(cx).sidebar_state().right_open);

        // Collapse and restore left & right sidebars independently via topbar toggles
        window.click("toggle-left-sidebar-btn", cx);
        assert!(!app.read(cx).sidebar_state().left_open);
        assert!(app.read(cx).sidebar_state().right_open);
        window.click("toggle-right-sidebar-btn", cx);
        assert!(!app.read(cx).sidebar_state().left_open);
        assert!(!app.read(cx).sidebar_state().right_open);
        window.click("toggle-left-sidebar-btn", cx);
        window.click("toggle-right-sidebar-btn", cx);
        assert!(app.read(cx).sidebar_state().left_open);
        assert!(app.read(cx).sidebar_state().right_open);

        // Dragging the left resize handle past < 120px collapses it closed while preserving open width
        window.render_frame(cx);
        let saved_left_width = app.read(cx).sidebar_state().left_width;
        let handle = window.find("resize-left-rail").bounds();
        let start = handle.center();
        window.drag(start, point(px(60.0), start.y), cx);
        window.render_frame(cx);
        assert!(!app.read(cx).sidebar_state().left_open);
        assert_eq!(app.read(cx).sidebar_state().left_width, saved_left_width);

        // Toggle reopens left rail at the saved width
        window.click("toggle-left-sidebar-btn", cx);
        window.render_frame(cx);
        assert!(app.read(cx).sidebar_state().left_open);
        assert_eq!(app.read(cx).sidebar_state().left_width, saved_left_width);

        // Select a layer from the left Layers panel (expand frame-hero first, LeftRailEvent flushes on step boundary)
        window.click("layer-toggle-frame-hero", cx);
        window.render_frame(cx);
        window.click("layer-row-rect-card", cx);
    });

    step(cx, window, |window, cx| {
        window.render_frame(cx);
        assert_eq!(app.read(cx).selected_layer_id(), Some("rect-card"));
        assert!(window.find("inspector-layer-title").bounds().size.width > px(0.));

        // Zoom in, reset to 100%, zoom out, fit via zoom controls.
        let z0 = app.read(cx).camera().zoom();
        window.click("zoom-in", cx);
        assert!(app.read(cx).camera().zoom() > z0);
        window.click("zoom-reset", cx);
        assert!((app.read(cx).camera().zoom() - 1.0).abs() < 1e-6);
        window.click("zoom-out", cx);
        assert!(app.read(cx).camera().zoom() < 1.0);
        window.click("zoom-fit", cx);

        // Wheel zoom on CanvasViewportView must zoom up -> in, down -> out without re-rendering LeftRailView.
        window.render_frame(cx);
        let vp = app.read(cx).viewport().clone();
        let rail_renders_before = app.read(cx).left_rail_render_count();
        let z_before = app.read(cx).camera().zoom();
        let wheel_up = gpui_kit::ScrollEvent {
            position: gpui_kit::point(px(640.0), px(410.0)),
            delta: gpui_kit::ScrollDelta::Lines(gpui_kit::point(0.0, 3.0)),
            modifiers: gpui_kit::Modifiers::default(),
            touch_phase: gpui_kit::TouchPhase::Moved,
            source: Default::default(),
        };
        vp.update(cx, |view, cx| view.on_wheel(&wheel_up, cx));
        window.draw(cx).clear(cx);
        assert!(app.read(cx).camera().zoom() > z_before);
        let wheel_down = gpui_kit::ScrollEvent {
            delta: gpui_kit::ScrollDelta::Lines(gpui_kit::point(0.0, -3.0)),
            ..wheel_up
        };
        vp.update(cx, |view, cx| view.on_wheel(&wheel_down, cx));
        window.draw(cx).clear(cx);
        assert!((app.read(cx).camera().zoom() - z_before).abs() < 1e-6);
        assert_eq!(
            app.read(cx).left_rail_render_count(),
            rail_renders_before,
            "wheel zooming must not re-render or relayout the LAYERS sidebar"
        );

        // Command palette open via keyboard shortcut (Ctrl+K) & close via Escape restores focus
        window.press("ctrl-k", cx);
        assert!(app.read(cx).is_palette_open());
        window.press("escape", cx);
        assert!(!app.read(cx).is_palette_open());
        // Keyboard shortcut Ctrl+\ works immediately after palette closes
        window.press("ctrl-\\", cx);
        assert!(!app.read(cx).sidebar_state().left_open);
        window.press("ctrl-\\", cx);
        assert!(app.read(cx).sidebar_state().left_open);
    });
}

#[gpui_kit::test]
fn typing_exclamation_in_home_search_and_navigating_preserves_shortcuts(cx: &mut TestAppContext) {
    let (window, app, _project_id) = mount_test_app(cx);
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(app.read(cx).current_surface(), Surface::Home);
        window.click("home-search", cx);
        window.input("Native!", cx);
        assert_eq!(window.find("home-search").value(), Some("Native!"));

        // Navigating to Canvas while home-search is focused unmounts home-search and restores root
        // focus so shortcuts still fire.
        window.click("nav-tab-Canvas", cx);
        assert_eq!(app.read(cx).current_surface(), Surface::Canvas);
        window.press("ctrl-\\", cx);
        assert!(!app.read(cx).sidebar_state().left_open);
    })
    .unwrap();
}

#[gpui_kit::test]
fn settings_theme_persistence_and_workspace_edit_round_trip(cx: &mut TestAppContext) {
    let temp = tempfile::tempdir().unwrap();
    let prefs_path = temp.path().join(GPUI_PREFS_FILE);
    let cfg = LaunchConfig {
        prefs_path: Some(prefs_path.clone()),
        ..LaunchConfig::default()
    };
    let (window, app, project_id) = mount_test_app_with_config(cx, cfg);

    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        window.click(format!("project-card-{project_id}"), cx);
        assert_eq!(app.read(cx).current_surface(), Surface::Canvas);
        assert_eq!(
            load_prefs(&prefs_path).last_active_project.as_deref(),
            Some(project_id.as_str())
        );

        window.click("settings-btn", cx);
        assert_eq!(app.read(cx).current_surface(), Surface::Settings);
        window.render_frame(cx);

        // Remote/Relay Share button stays aligned inside its section card bounds
        let relay_card = window.find("settings-sec-relay").bounds();
        let relay_btn = window.find("settings-relay-share").bounds();
        assert!(relay_btn.left() >= relay_card.left());
        assert!(relay_btn.right() <= relay_card.right());

        // Clicking Settings nav items scrolls settings-body to that section and back
        window.click("settings-nav-Server & MCP", cx);
        window.render_frame(cx);
        assert!(app.read(cx).settings_scroll_offset_y() < px(0.0));
        window.click("settings-nav-General", cx);
        window.render_frame(cx);
        assert_eq!(app.read(cx).settings_scroll_offset_y(), px(0.0));

        // Switch 3-way theme preferences and confirm persistence on disk
        window.click("theme-opt-light", cx);
        assert_eq!(app.read(cx).theme_preference(), ThemePreference::Light);
        assert_eq!(app.read(cx).theme_mode(), AppThemeMode::Light);
        assert!(!Theme::global(cx).is_dark());
        assert_eq!(load_prefs(&prefs_path).theme, ThemePreference::Light);

        window.click("theme-opt-dark", cx);
        assert_eq!(app.read(cx).theme_preference(), ThemePreference::Dark);
        assert_eq!(app.read(cx).theme_mode(), AppThemeMode::AshDark);
        assert!(Theme::global(cx).is_dark());
        assert_eq!(load_prefs(&prefs_path).theme, ThemePreference::Dark);

        window.click("theme-opt-system", cx);
        assert_eq!(app.read(cx).theme_preference(), ThemePreference::System);
        assert_eq!(load_prefs(&prefs_path).theme, ThemePreference::System);

        // Sidebar toggle persists collapsed state to gpui-prefs.json
        window.click("nav-tab-Canvas", cx);
        window.press("ctrl-\\", cx);
        assert!(!load_prefs(&prefs_path).left_sidebar_open);

        // Manual workspace path edit + save + unbind flow
        window.click("settings-btn", cx);
        window.click("ws-edit-btn", cx);
        assert!(app.read(cx).workspace_editing());
        window.click("ws-path-input", cx);
        window.input("C:\\repos\\cboard", cx);
        window.click("ws-save-btn", cx);
        assert!(!app.read(cx).workspace_editing());
        assert!(window.try_find("ws-unbind-btn").is_some());
        window.click("ws-unbind-btn", cx);
    })
    .unwrap();
}

#[gpui_kit::test]
fn home_project_create_rename_archive_restore_and_safe_delete(cx: &mut TestAppContext) {
    let (window, app, project_id) = mount_test_app(cx);

    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(app.read(cx).projects().len(), 1);

        // Create a new project via modal
        window.click("new-project-btn", cx);
        assert!(matches!(
            app.read(cx).active_modal(),
            Some(AppModal::NewProject { public: false })
        ));
        window.click("modal-visibility-toggle", cx);
        assert!(matches!(
            app.read(cx).active_modal(),
            Some(AppModal::NewProject { public: true })
        ));
        window.click("modal-input", cx);
        window.input("Alpha Spec", cx);
        assert_eq!(window.find("modal-input").value(), Some("Alpha Spec"));
        window.click("modal-confirm-btn", cx);
        assert!(app.read(cx).active_modal().is_none());
        assert_eq!(app.read(cx).projects().len(), 2);
        assert_eq!(app.read(cx).current_surface(), Surface::Canvas);

        let created_id = app
            .read(cx)
            .projects()
            .iter()
            .find(|p| p.title == "Alpha Spec")
            .unwrap()
            .id
            .clone();

        // Back to Home -> click card Settings gear button (must NOT open Canvas)
        window.click("brand-home-btn", cx);
        assert_eq!(app.read(cx).current_surface(), Surface::Home);
        assert!(window
            .try_find(format!("project-rename-{created_id}"))
            .is_none());
        assert!(window
            .try_find(format!("project-archive-{created_id}"))
            .is_none());
        window.click(format!("project-settings-{created_id}"), cx);
        assert_eq!(app.read(cx).current_surface(), Surface::Home);
        assert!(matches!(
            app.read(cx).active_modal(),
            Some(AppModal::ProjectSettings { .. })
        ));
        window.click("modal-input", cx);
        window.press("ctrl-a", cx);
        window.input("Alpha Renamed", cx);
        window.click("project-settings-rename-btn", cx);
        assert!(app.read(cx).active_modal().is_none());
        assert!(app
            .read(cx)
            .projects()
            .iter()
            .any(|p| p.id == created_id && p.title == "Alpha Renamed"));

        // Archive via Project Settings -> confirmation modal, then view Archived tab and Restore
        window.click(format!("project-settings-{created_id}"), cx);
        window.click("project-settings-archive-btn", cx);
        assert!(matches!(
            app.read(cx).active_modal(),
            Some(AppModal::ArchiveProjectConfirm { .. })
        ));
        window.click("modal-confirm-btn", cx);
        assert!(
            app.read(cx)
                .projects()
                .iter()
                .find(|p| p.id == created_id)
                .unwrap()
                .archived
        );

        window.click("scope-Archived", cx);
        window.click(format!("project-settings-{created_id}"), cx);
        window.click("project-settings-restore-btn", cx);
        assert!(app.read(cx).active_modal().is_none());
        assert!(
            !app.read(cx)
                .projects()
                .iter()
                .find(|p| p.id == created_id)
                .unwrap()
                .archived
        );

        // Archive again via Project Settings, then test typed-name guard on Delete modal
        window.click("scope-All", cx);
        window.click(format!("project-settings-{created_id}"), cx);
        window.click("project-settings-archive-btn", cx);
        window.click("modal-confirm-btn", cx);
        window.click("scope-Archived", cx);
        window.click(format!("project-settings-{created_id}"), cx);
        window.click("project-settings-delete-btn", cx);
        assert!(matches!(
            app.read(cx).active_modal(),
            Some(AppModal::DeleteProjectConfirm { .. })
        ));

        // Clicking confirm before typing exact name must leave modal open and project intact
        window.click("modal-confirm-btn", cx);
        assert!(app.read(cx).active_modal().is_some());
        assert_eq!(app.read(cx).projects().len(), 2);

        // Type wrong name -> still blocked
        window.click("modal-input", cx);
        window.input("Wrong", cx);
        window.click("modal-confirm-btn", cx);
        assert!(app.read(cx).active_modal().is_some());

        // Type exact name -> deletes project
        window.press("ctrl-a", cx);
        window.input("Alpha Renamed", cx);
        window.click("modal-confirm-btn", cx);
        assert!(app.read(cx).active_modal().is_none());
        assert_eq!(app.read(cx).projects().len(), 1);
        assert_eq!(app.read(cx).projects()[0].id, project_id);
    })
    .unwrap();
}

#[gpui_kit::test]
fn canvas_page_create_rename_delete_and_last_page_fallback(cx: &mut TestAppContext) {
    let (window, app, project_id) = mount_test_app(cx);
    seed_canvas(cx, window, &app, &project_id);

    step(cx, window, |window, cx| {
        window.render_frame(cx);
        assert_eq!(app.read(cx).pages().len(), 2);
        assert_eq!(app.read(cx).active_page_id(), Some("page-1"));

        // Create page via '+' in LeftRailView
        window.click("new-page-btn", cx);
    });

    let p3_id = step(cx, window, |window, cx| {
        window.render_frame(cx);
        assert_eq!(app.read(cx).pages().len(), 3);
        let p3_id = app.read(cx).active_page_id().unwrap().to_owned();
        assert_ne!(p3_id, "page-1");

        // Double-click page-1 opens rename modal
        window.double_click("page-page-1", cx);
        p3_id
    });

    step(cx, window, |window, cx| {
        window.render_frame(cx);
        assert!(matches!(
            app.read(cx).active_modal(),
            Some(AppModal::RenamePage { .. })
        ));
        window.press("escape", cx);
        assert!(app.read(cx).active_modal().is_none());

        // Inline rename/delete buttons are removed; use right-click context menu instead
        assert!(window.try_find("page-rename-page-1").is_none());
        assert!(window.try_find("page-delete-page-1").is_none());
        window.right_click("page-page-1", cx);
        window.render_frame(cx);
        window.click("rail-ctx-rename", cx);
    });

    step(cx, window, |window, cx| {
        window.render_frame(cx);
        window.click("modal-input", cx);
        window.press("ctrl-a", cx);
        window.input("System Map", cx);
        window.click("modal-confirm-btn", cx);
        assert_eq!(app.read(cx).pages()[0].title, "System Map");

        // Delete active page (p3_id) via right-click -> falls back cleanly to sibling
        window.right_click(format!("page-{p3_id}"), cx);
        window.render_frame(cx);
        window.click("rail-ctx-delete", cx);
    });

    step(cx, window, |window, cx| {
        window.render_frame(cx);
        assert!(matches!(
            app.read(cx).active_modal(),
            Some(AppModal::DeletePageConfirm {
                is_last_page: false,
                ..
            })
        ));
        window.click("modal-confirm-btn", cx);
        assert_eq!(app.read(cx).pages().len(), 2);
        assert!(app.read(cx).active_page_id().is_some());

        // Delete remaining pages down to 0 -> empty canvas state with '+ New Page' CTA
        window.right_click("page-page-2", cx);
        window.render_frame(cx);
        window.click("rail-ctx-delete", cx);
    });

    step(cx, window, |window, cx| {
        window.render_frame(cx);
        window.click("modal-confirm-btn", cx);
        assert_eq!(app.read(cx).pages().len(), 1);

        window.right_click("page-page-1", cx);
        window.render_frame(cx);
        window.click("rail-ctx-delete", cx);
    });

    step(cx, window, |window, cx| {
        window.render_frame(cx);
        assert!(matches!(
            app.read(cx).active_modal(),
            Some(AppModal::DeletePageConfirm {
                is_last_page: true,
                ..
            })
        ));
        window.click("modal-confirm-btn", cx);
        assert!(app.read(cx).pages().is_empty());
        assert!(app.read(cx).active_page_id().is_none());

        // Clicking empty-state '+ New Page' recreates a page cleanly
        window.click("empty-new-page-btn", cx);
        assert_eq!(app.read(cx).pages().len(), 1);
        assert!(app.read(cx).active_page_id().is_some());
    });
}

fn world_to_window_pt(
    window: &gpui_kit::Window,
    app: &Entity<CboardApp>,
    cx: &gpui_kit::App,
    world: Point,
) -> gpui_kit::Point<gpui_kit::Pixels> {
    let vp_bounds = window.find("canvas-viewport").bounds();
    let cam = app.read(cx).camera();
    let sp = cam.world_to_screen(world);
    point(
        vp_bounds.origin.x + px(sp.x as f32),
        vp_bounds.origin.y + px(sp.y as f32),
    )
}

fn step<R>(
    cx: &mut TestAppContext,
    window: WindowHandle<Root>,
    f: impl FnOnce(&mut gpui_kit::Window, &mut gpui_kit::App) -> R,
) -> R {
    cx.update_window(window.into(), |_, window, cx| f(window, cx))
        .unwrap()
}

#[gpui_kit::test]
fn canvas_tool_create_move_resize_nudge_delete_and_inline_text(cx: &mut TestAppContext) {
    let (window, app, project_id) = mount_test_app(cx);
    seed_canvas(cx, window, &app, &project_id);

    let vp = step(cx, window, |window, cx| {
        window.render_frame(cx);
        let vp = app.read(cx).viewport().clone();

        // Tool shortcuts V, H, F, R, O, T
        window.press("r", cx);
        assert_eq!(vp.read(cx).tool(), CanvasTool::Rect);
        window.press("o", cx);
        assert_eq!(vp.read(cx).tool(), CanvasTool::Ellipse);
        window.press("f", cx);
        assert_eq!(vp.read(cx).tool(), CanvasTool::Frame);
        window.press("h", cx);
        assert_eq!(vp.read(cx).tool(), CanvasTool::Hand);
        window.press("v", cx);
        assert_eq!(vp.read(cx).tool(), CanvasTool::Select);

        // Drag-create a Rectangle outside Hero Frame (world 520,60 -> 660,150)
        window.press("r", cx);
        let p0 = world_to_window_pt(window, &app, cx, Point::new(520.0, 60.0));
        let p1 = world_to_window_pt(window, &app, cx, Point::new(660.0, 150.0));
        window.drag(p0, p1, cx);
        vp
    });

    let created_rect_id = step(cx, window, |window, cx| {
        window.render_frame(cx);
        assert_eq!(vp.read(cx).tool(), CanvasTool::Select);
        let id = app.read(cx).selected_layer_id().unwrap().to_owned();
        let rect_world = app
            .read(cx)
            .scene()
            .unwrap()
            .get(&id)
            .unwrap()
            .world
            .unwrap();
        assert_eq!(rect_world, Aabb::from_xywh(520.0, 60.0, 140.0, 90.0));

        // Drag-move the created rectangle by (+30, +20)
        let m0 = world_to_window_pt(window, &app, cx, Point::new(590.0, 105.0));
        let m1 = world_to_window_pt(window, &app, cx, Point::new(620.0, 125.0));
        window.drag(m0, m1, cx);
        id
    });

    let before_nudge = step(cx, window, |window, cx| {
        window.render_frame(cx);
        let moved_world = app
            .read(cx)
            .scene()
            .unwrap()
            .get(&created_rect_id)
            .unwrap()
            .world
            .unwrap();
        assert_eq!(moved_world, Aabb::from_xywh(550.0, 80.0, 140.0, 90.0));

        // 8-handle resize on SE handle + min-size enforcement
        let se0 = world_to_window_pt(window, &app, cx, Point::new(690.0, 170.0));
        let se1 = world_to_window_pt(window, &app, cx, Point::new(500.0, 20.0));
        window.drag(se0, se1, cx);
        moved_world
    });
    let _ = before_nudge;

    let before_nudge = step(cx, window, |window, cx| {
        window.render_frame(cx);
        let resized_world = app
            .read(cx)
            .scene()
            .unwrap()
            .get(&created_rect_id)
            .unwrap()
            .world
            .unwrap();
        assert!(resized_world.width() >= 4.0 && resized_world.height() >= 4.0);

        // Nudge 1px and Shift+Arrow 10px
        window.press("right", cx);
        window.press("shift-down", cx);
        resized_world
    });

    step(cx, window, |window, cx| {
        window.render_frame(cx);
        let after_nudge = app
            .read(cx)
            .scene()
            .unwrap()
            .get(&created_rect_id)
            .unwrap()
            .world
            .unwrap();
        assert_eq!(after_nudge.min.x, before_nudge.min.x + 1.0);
        assert_eq!(after_nudge.min.y, before_nudge.min.y + 10.0);

        // Delete removes layer
        window.press("delete", cx);
    });

    step(cx, window, |window, cx| {
        window.render_frame(cx);
        assert!(app
            .read(cx)
            .scene()
            .unwrap()
            .get(&created_rect_id)
            .is_none());

        // Click to create a Text node -> enters inline text editing
        window.click("zoom-out", cx);
        window.click("tool-text", cx);
        let t_pt = world_to_window_pt(window, &app, cx, Point::new(520.0, 220.0));
        window.drag(t_pt, t_pt, cx);
    });

    let text_id = step(cx, window, |window, cx| {
        window.render_frame(cx);
        assert!(vp.read(cx).is_editing_text());
        let id = app.read(cx).selected_layer_id().unwrap().to_owned();
        let zoom_while_editing = app.read(cx).camera().zoom();
        window.press("shift-1", cx);
        assert!(
            (app.read(cx).camera().zoom() - zoom_while_editing).abs() < 1e-6,
            "Shift+1 (!) must not trigger ZoomFit while inline text editor is focused"
        );
        window.press("ctrl-a", cx);
        window.input("Hello M2!", cx);
        assert_eq!(window.find("inline-text-editor").value(), Some("Hello M2!"));
        id
    });

    step(cx, window, |window, cx| {
        window.press("enter", cx);
    });

    step(cx, window, |window, cx| {
        window.render_frame(cx);
        assert!(!vp.read(cx).is_editing_text());
        assert_eq!(
            app.read(cx)
                .scene()
                .unwrap()
                .get(&text_id)
                .unwrap()
                .node
                .text,
            "Hello M2!"
        );
        // Root keyboard shortcuts must work immediately after Enter commits inline text
        window.press("ctrl-\\", cx);
        assert!(!app.read(cx).sidebar_state().left_open);
        window.press("ctrl-\\", cx);
        assert!(app.read(cx).sidebar_state().left_open);

        // Double-click Text node re-enters inline editing and Escape commits
        let t_hit = world_to_window_pt(window, &app, cx, Point::new(560.0, 236.0));
        gpui_kit::test::TestWindowExt::click_with_options(
            window,
            "canvas-viewport",
            gpui_kit::test::ClickOptions::new()
                .with_offset(point(
                    t_hit.x - window.find("canvas-viewport").bounds().origin.x,
                    t_hit.y - window.find("canvas-viewport").bounds().origin.y,
                ))
                .with_count(2),
            cx,
        );
    });

    step(cx, window, |window, cx| {
        window.render_frame(cx);
        assert!(vp.read(cx).is_editing_text());
        window.press("ctrl-a", cx);
        window.input("Committed on Esc", cx);
    });

    step(cx, window, |window, cx| {
        window.press("escape", cx);
    });

    step(cx, window, |window, cx| {
        window.render_frame(cx);
        assert!(!vp.read(cx).is_editing_text());
        assert_eq!(
            app.read(cx)
                .scene()
                .unwrap()
                .get(&text_id)
                .unwrap()
                .node
                .text,
            "Committed on Esc"
        );
    });
}

#[gpui_kit::test]
fn canvas_snapping_smart_guides_and_alt_bypass(cx: &mut TestAppContext) {
    let (window, app, project_id) = mount_test_app(cx);
    seed_canvas(cx, window, &app, &project_id);

    let (vp, snap_pt) = step(cx, window, |window, cx| {
        window.render_frame(cx);
        // Set zoom = 1.0 so world == screen offset cleanly.
        window.click("zoom-reset", cx);
        window.render_frame(cx);

        let vp = app.read(cx).viewport().clone();
        // rect-card local=(24,24,180,110), world=(64,64,180,110).
        // ellipse-badge local=(240,32,80,80), world=(280,72,80,80).
        // Start dragging rect-card from its center (154,119) toward x+34 so its right edge
        // (244+34=278) is 2px from ellipse-badge's left edge (280) -> snaps to 280 (world x=98+2=100)!
        let start_pt = world_to_window_pt(window, &app, cx, Point::new(154.0, 119.0));
        let snap_pt = world_to_window_pt(window, &app, cx, Point::new(188.0, 119.0));

        vp.update(cx, |view, cx| {
            view.on_mouse_down(
                MouseButton::Left,
                start_pt,
                Modifiers::default(),
                1,
                window,
                cx,
            );
            // Move past slop threshold first, then into snap zone.
            view.handle_mouse_move(
                &MouseMoveEvent {
                    position: world_to_window_pt(window, &app, cx, Point::new(164.0, 119.0)),
                    pressed_button: Some(MouseButton::Left),
                    modifiers: Modifiers::default(),
                },
                cx,
            );
            view.handle_mouse_move(
                &MouseMoveEvent {
                    position: snap_pt,
                    pressed_button: Some(MouseButton::Left),
                    modifiers: Modifiers::default(),
                },
                cx,
            );
        });

        assert!(
            !vp.read(cx).active_guides().is_empty(),
            "snapping near sibling edge must produce visible SnapGuides"
        );
        let snapped_preview = vp.read(cx).preview_box("rect-card").unwrap();
        assert!((snapped_preview.max.x - 280.0).abs() < 1e-6);

        // Holding Alt bypasses snapping and clears guides immediately
        vp.update(cx, |view, cx| {
            view.handle_modifiers_changed(
                &ModifiersChangedEvent {
                    modifiers: Modifiers {
                        alt: true,
                        ..Modifiers::default()
                    },
                    capslock: Default::default(),
                },
                cx,
            );
        });
        assert!(vp.read(cx).active_guides().is_empty());
        let bypassed_preview = vp.read(cx).preview_box("rect-card").unwrap();
        assert!((bypassed_preview.max.x - 278.0).abs() < 1e-6);

        // Mouse-up commits and clears guides
        vp.update(cx, |view, cx| {
            view.handle_mouse_up(
                MouseButton::Left,
                snap_pt,
                Modifiers {
                    alt: true,
                    ..Modifiers::default()
                },
                cx,
            );
        });
        assert!(vp.read(cx).active_guides().is_empty());
        (vp, snap_pt)
    });

    step(cx, window, |window, cx| {
        window.render_frame(cx);
        let committed = app
            .read(cx)
            .scene()
            .unwrap()
            .get("rect-card")
            .unwrap()
            .world
            .unwrap();
        assert!((committed.max.x - 278.0).abs() < 1e-6);

        // Starting another drag and pressing Escape cancels the drag without losing selection
        let again_pt = world_to_window_pt(window, &app, cx, Point::new(208.0, 119.0));
        vp.update(cx, |view, cx| {
            view.on_mouse_down(
                MouseButton::Left,
                snap_pt,
                Modifiers::default(),
                1,
                window,
                cx,
            );
            view.handle_mouse_move(
                &MouseMoveEvent {
                    position: again_pt,
                    pressed_button: Some(MouseButton::Left),
                    modifiers: Modifiers::default(),
                },
                cx,
            );
        });
        assert!(vp.read(cx).is_dragging());
        window.press("escape", cx);
        assert!(!vp.read(cx).is_dragging());
        assert_eq!(app.read(cx).selected_layer_id(), Some("rect-card"));
        let unchanged = app
            .read(cx)
            .scene()
            .unwrap()
            .get("rect-card")
            .unwrap()
            .world
            .unwrap();
        assert!((unchanged.max.x - 278.0).abs() < 1e-6);
    });
}

#[gpui_kit::test]
fn canvas_undo_redo_coalescing_and_delete_remap(cx: &mut TestAppContext) {
    let (window, app, project_id) = mount_test_app(cx);
    seed_canvas(cx, window, &app, &project_id);

    step(cx, window, |window, cx| {
        window.render_frame(cx);
        assert!(!app.read(cx).can_undo());
        assert!(!app.read(cx).can_redo());
        window.click("layer-toggle-frame-hero", cx);
        window.render_frame(cx);
        window.click("layer-row-rect-card", cx);
    });

    step(cx, window, |window, cx| {
        window.render_frame(cx);
        let orig = app
            .read(cx)
            .scene()
            .unwrap()
            .get("rect-card")
            .unwrap()
            .local
            .unwrap();

        // 3 consecutive nudges coalesce into 1 undo step
        window.press("right", cx);
        window.press("right", cx);
        window.press("right", cx);
        assert!(app.read(cx).can_undo());
        assert_eq!(
            app.read(cx)
                .scene()
                .unwrap()
                .get("rect-card")
                .unwrap()
                .local
                .unwrap()
                .min
                .x,
            orig.min.x + 3.0
        );

        // Single Ctrl+Z reverts all 3 nudges
        window.press("ctrl-z", cx);
        assert_eq!(
            app.read(cx)
                .scene()
                .unwrap()
                .get("rect-card")
                .unwrap()
                .local
                .unwrap()
                .min
                .x,
            orig.min.x
        );
        assert!(!app.read(cx).can_undo());
        assert!(app.read(cx).can_redo());

        // Ctrl+Shift+Z redoes
        window.press("ctrl-shift-z", cx);
        assert_eq!(
            app.read(cx)
                .scene()
                .unwrap()
                .get("rect-card")
                .unwrap()
                .local
                .unwrap()
                .min
                .x,
            orig.min.x + 3.0
        );

        // Delete -> Undo recreates node and remaps active selection to new ID
        window.press("delete", cx);
        assert!(app.read(cx).scene().unwrap().get("rect-card").is_none());
        assert_eq!(app.read(cx).selected_layer_id(), None);

        window.press("ctrl-z", cx);
        let remapped_id = app
            .read(cx)
            .selected_layer_id()
            .expect("delete-undo must select recreated node")
            .to_owned();
        assert!(app.read(cx).scene().unwrap().get(&remapped_id).is_some());
    });
}

#[gpui_kit::test]
fn collapsible_layer_tree_and_double_click_zoom_to_frame(cx: &mut TestAppContext) {
    let (window, app, project_id) = mount_test_app(cx);
    seed_canvas(cx, window, &app, &project_id);

    let (rail, z_out) = step(cx, window, |window, cx| {
        window.render_frame(cx);
        let rail = app.read(cx).left_rail().clone();
        // Containers start folded/collapsed by default
        assert!(rail.read(cx).is_layer_collapsed("frame-hero"));
        assert_eq!(rail.read(cx).visible_row_count(), 1);
        assert!(window.try_find("layer-row-rect-card").is_none());

        // Expand frame-hero -> reveals all 4 rows
        window.click("layer-toggle-frame-hero", cx);
        window.render_frame(cx);
        assert!(!rail.read(cx).is_layer_collapsed("frame-hero"));
        assert_eq!(rail.read(cx).visible_row_count(), 4);

        // Collapse frame-hero -> hides 3 children
        window.click("layer-toggle-frame-hero", cx);
        window.render_frame(cx);
        assert!(rail.read(cx).is_layer_collapsed("frame-hero"));
        assert_eq!(rail.read(cx).visible_row_count(), 1);
        assert!(window.try_find("layer-row-rect-card").is_none());

        // Expand back -> restores all 4 rows
        window.click("layer-toggle-frame-hero", cx);
        window.render_frame(cx);
        assert!(!rail.read(cx).is_layer_collapsed("frame-hero"));
        assert_eq!(rail.read(cx).visible_row_count(), 4);

        // Double-click rect-card in LAYERS -> selects and zooms camera to frame rect-card
        window.click("zoom-out", cx);
        let z_out = app.read(cx).camera().zoom();
        window.double_click("layer-row-rect-card", cx);
        (rail, z_out)
    });

    step(cx, window, |window, cx| {
        window.render_frame(cx);
        assert_eq!(app.read(cx).selected_layer_id(), Some("rect-card"));
        assert!(app.read(cx).camera().zoom() > z_out);

        // Wheel zoom preserves 0 left-rail renders
        window.render_frame(cx);
        let vp = app.read(cx).viewport().clone();
        let renders_before = app.read(cx).left_rail_render_count();
        let wheel_up = gpui_kit::ScrollEvent {
            position: point(px(640.0), px(410.0)),
            delta: gpui_kit::ScrollDelta::Lines(point(0.0, 3.0)),
            modifiers: Modifiers::default(),
            touch_phase: gpui_kit::TouchPhase::Moved,
            source: Default::default(),
        };
        vp.update(cx, |view, cx| view.on_wheel(&wheel_up, cx));
        window.draw(cx).clear(cx);
        assert_eq!(app.read(cx).left_rail_render_count(), renders_before);
        let _ = rail;
    });
}

#[gpui_kit::test]
fn editable_inspector_and_reusable_color_picker(cx: &mut TestAppContext) {
    let (window, app, project_id) = mount_test_app(cx);
    seed_canvas(cx, window, &app, &project_id);

    step(cx, window, |window, cx| {
        window.render_frame(cx);
        window.click("layer-toggle-frame-hero", cx);
        window.render_frame(cx);
        window.click("layer-row-rect-card", cx);
    });

    // Click inspector width input after LeftRailEvent selection settles
    step(cx, window, |window, cx| {
        window.render_frame(cx);
        assert_eq!(app.read(cx).selected_layer_id(), Some("rect-card"));
        window.click("inspector-w", cx);
    });
    // Select all & type new width (flushes InputEvent::Focus + InputEvent::Change between turns)
    step(cx, window, |window, cx| {
        window.press("ctrl-a", cx);
        window.input("260", cx);
    });
    // Press Enter to commit
    step(cx, window, |window, cx| {
        window.press("enter", cx);
    });

    step(cx, window, |window, cx| {
        window.render_frame(cx);
        assert_eq!(
            app.read(cx)
                .scene()
                .unwrap()
                .get("rect-card")
                .unwrap()
                .local
                .unwrap()
                .width(),
            260.0
        );

        // Focus empty canvas area (not Hero Frame) and undo inspector width edit
        window.click_at("canvas-viewport", point(px(12.0), px(120.0)), cx);
        window.press("ctrl-z", cx);
    });

    step(cx, window, |window, cx| {
        window.render_frame(cx);
        assert_eq!(
            app.read(cx)
                .scene()
                .unwrap()
                .get("rect-card")
                .unwrap()
                .local
                .unwrap()
                .width(),
            180.0
        );

        // Re-select rect-card via Layers panel
        window.click("layer-row-rect-card", cx);
    });

    // Invalid numeric input restores previous width cleanly ("180")
    step(cx, window, |window, cx| {
        window.render_frame(cx);
        window.click("inspector-w", cx);
    });
    step(cx, window, |window, cx| {
        window.press("ctrl-a", cx);
        window.input("abc", cx);
    });
    step(cx, window, |window, cx| {
        window.press("enter", cx);
    });

    step(cx, window, |window, cx| {
        window.render_frame(cx);
        assert_eq!(window.find("inspector-w").value(), Some("180"));
        assert_eq!(
            app.read(cx)
                .scene()
                .unwrap()
                .get("rect-card")
                .unwrap()
                .local
                .unwrap()
                .width(),
            180.0
        );

        // Open Fill color picker
        window.click("inspector-fill-trigger", cx);
    });

    step(cx, window, |window, cx| {
        window.render_frame(cx);
        assert!(app.read(cx).is_color_picker_open());
        assert!(window.try_find("color-picker-popover").is_some());

        // Pick curated swatch #ef4444 (index 4)
        window.click("color-swatch-4", cx);
    });

    step(cx, window, |window, cx| {
        window.render_frame(cx);
        assert_eq!(
            app.read(cx)
                .scene()
                .unwrap()
                .get("rect-card")
                .unwrap()
                .node
                .meta["fill"]
                .as_str(),
            Some("#ef4444")
        );

        // Focus hex input in color picker
        window.click("color-picker-hex", cx);
    });

    step(cx, window, |window, cx| {
        window.press("ctrl-a", cx);
        window.input("#10b981", cx);
    });

    step(cx, window, |window, cx| {
        window.press("enter", cx);
    });

    step(cx, window, |window, cx| {
        window.render_frame(cx);
        assert_eq!(
            app.read(cx)
                .scene()
                .unwrap()
                .get("rect-card")
                .unwrap()
                .node
                .meta["fill"]
                .as_str(),
            Some("#10b981")
        );

        // Escape closes popover; Ctrl+Z undoes hex edit back to swatch #ef4444
        window.press("escape", cx);
    });

    step(cx, window, |window, cx| {
        window.render_frame(cx);
        assert!(!app.read(cx).is_color_picker_open());
        window.press("ctrl-z", cx);
    });

    step(cx, window, |window, cx| {
        window.render_frame(cx);
        assert_eq!(
            app.read(cx)
                .scene()
                .unwrap()
                .get("rect-card")
                .unwrap()
                .node
                .meta["fill"]
                .as_str(),
            Some("#ef4444")
        );

        // Clear fill via inspector clear button
        window.click("inspector-fill-clear", cx);
    });

    step(cx, window, |window, cx| {
        window.render_frame(cx);
        assert!(app
            .read(cx)
            .scene()
            .unwrap()
            .get("rect-card")
            .unwrap()
            .node
            .meta
            .get("fill")
            .is_none_or(|v| v.is_null()));

        // Edit corner radius & opacity via inspector
        window.click("inspector-radius", cx);
    });
    step(cx, window, |window, cx| {
        window.press("ctrl-a", cx);
        window.input("16", cx);
    });
    step(cx, window, |window, cx| {
        window.press("enter", cx);
    });
    step(cx, window, |window, cx| {
        window.render_frame(cx);
        assert_eq!(
            app.read(cx)
                .scene()
                .unwrap()
                .get("rect-card")
                .unwrap()
                .style
                .radius,
            16.0
        );
        window.click("inspector-opacity", cx);
    });
    step(cx, window, |window, cx| {
        window.press("ctrl-a", cx);
        window.input("50", cx);
    });
    step(cx, window, |window, cx| {
        window.press("enter", cx);
    });
    step(cx, window, |window, cx| {
        window.render_frame(cx);
        assert!(
            (app.read(cx)
                .scene()
                .unwrap()
                .get("rect-card")
                .unwrap()
                .style
                .opacity
                - 0.5)
                .abs()
                < 1e-4
        );

        // Shift+click ellipse-badge -> multi-select inspector view & batch delete
        window.click_with_options(
            "layer-row-ellipse-badge",
            gpui_kit::test::ClickOptions::new().with_modifiers(Modifiers::shift()),
            cx,
        );
    });

    step(cx, window, |window, cx| {
        window.render_frame(cx);
        assert!(window.try_find("inspector-multi").is_some());
        window.click("inspector-multi-delete-btn", cx);
    });

    step(cx, window, |window, cx| {
        window.render_frame(cx);
        assert!(app.read(cx).scene().unwrap().get("rect-card").is_none());
        assert!(app.read(cx).scene().unwrap().get("ellipse-badge").is_none());
    });
}

fn hover_at(
    cx: &mut TestAppContext,
    window: WindowHandle<Root>,
    app: &Entity<CboardApp>,
    world: Point,
) -> Option<String> {
    step(cx, window, |window, cx| {
        let vp = app.read(cx).viewport().clone();
        let pos = world_to_window_pt(window, app, cx, world);
        vp.update(cx, |view, cx| {
            view.handle_mouse_move(
                &MouseMoveEvent {
                    position: pos,
                    pressed_button: None,
                    modifiers: Modifiers::default(),
                },
                cx,
            );
        });
        vp.read(cx).eyedropper_hover_hex()
    })
}

fn fill_of(app: &Entity<CboardApp>, cx: &gpui_kit::App, id: &str) -> Option<String> {
    app.read(cx).scene().unwrap().get(id).unwrap().node.meta["fill"]
        .as_str()
        .map(str::to_owned)
}

#[gpui_kit::test]
fn eyedropper_button_hover_click_applies_undoable_fill(cx: &mut TestAppContext) {
    let (window, app, project_id) = mount_test_app(cx);
    seed_canvas(cx, window, &app, &project_id);

    step(cx, window, |window, cx| {
        window.render_frame(cx);
        window.click("zoom-reset", cx);
        window.render_frame(cx);
        window.click("layer-toggle-frame-hero", cx);
        window.render_frame(cx);
        window.click("layer-row-rect-card", cx);
    });
    step(cx, window, |window, cx| {
        window.render_frame(cx);
        window.click("inspector-fill-trigger", cx);
    });
    step(cx, window, |window, cx| {
        window.render_frame(cx);
        assert!(app.read(cx).is_color_picker_open());
        assert!(window.try_find("color-picker-eyedropper").is_some());
        assert!(!app.read(cx).viewport().read(cx).is_eyedropper_armed());
        // Button arms it, a second press disarms it, a third arms it again.
        window.click("color-picker-eyedropper", cx);
    });
    step(cx, window, |window, cx| {
        window.render_frame(cx);
        assert!(app.read(cx).viewport().read(cx).is_eyedropper_armed());
        window.click("color-picker-eyedropper", cx);
    });
    step(cx, window, |window, cx| {
        window.render_frame(cx);
        assert!(!app.read(cx).viewport().read(cx).is_eyedropper_armed());
        window.click("color-picker-eyedropper", cx);
    });
    step(cx, window, |window, cx| {
        window.render_frame(cx);
        assert!(app.read(cx).viewport().read(cx).is_eyedropper_armed());
    });

    // Live hover sampling: rect-card world (64,64)-(244,174) is #3b82f6, ellipse-badge is #22c55e.
    assert_eq!(
        hover_at(cx, window, &app, Point::new(120.0, 120.0)).as_deref(),
        Some("#3b82f6")
    );
    step(cx, window, |window, cx| {
        window.render_frame(cx);
        assert!(window.try_find("eyedropper-hover-swatch").is_some());
    });
    assert_eq!(
        hover_at(cx, window, &app, Point::new(320.0, 112.0)).as_deref(),
        Some("#22c55e")
    );

    // Click applies the sampled colour to the open Fill target as an undoable SceneOp.
    step(cx, window, |window, cx| {
        let vp = app.read(cx).viewport().clone();
        let pos = world_to_window_pt(window, &app, cx, Point::new(320.0, 112.0));
        vp.update(cx, |view, cx| {
            view.on_mouse_down(MouseButton::Left, pos, Modifiers::default(), 1, window, cx);
        });
    });
    step(cx, window, |window, cx| {
        window.render_frame(cx);
        assert_eq!(fill_of(&app, cx, "rect-card").as_deref(), Some("#22c55e"));
        assert_eq!(
            fill_of(&app, cx, "ellipse-badge").as_deref(),
            Some("#22c55e")
        );
        assert!(!app.read(cx).viewport().read(cx).is_eyedropper_armed());
        assert!(app.read(cx).is_color_picker_open(), "picker stays open");
        assert_eq!(
            app.read(cx).selected_layer_id(),
            Some("rect-card"),
            "picking must not change the selection"
        );
        window.click("toolbar-undo", cx);
    });
    step(cx, window, |window, cx| {
        window.render_frame(cx);
        assert_eq!(fill_of(&app, cx, "rect-card").as_deref(), Some("#3b82f6"));
    });
}

#[gpui_kit::test]
fn eyedropper_i_shortcut_and_escape_cancel(cx: &mut TestAppContext) {
    let (window, app, project_id) = mount_test_app(cx);
    seed_canvas(cx, window, &app, &project_id);

    step(cx, window, |window, cx| {
        window.render_frame(cx);
        window.click("zoom-reset", cx);
        window.render_frame(cx);
        // Nothing selected and no picker: `I` has no target, so it stays off.
        window.press("i", cx);
    });
    step(cx, window, |window, cx| {
        window.render_frame(cx);
        assert!(!app.read(cx).viewport().read(cx).is_eyedropper_armed());
        assert!(!app.read(cx).is_color_picker_open());
        window.click("layer-toggle-frame-hero", cx);
        window.render_frame(cx);
        window.click("layer-row-rect-card", cx);
    });
    step(cx, window, |window, cx| {
        window.render_frame(cx);
        window.press("i", cx);
    });
    step(cx, window, |window, cx| {
        window.render_frame(cx);
        assert!(
            app.read(cx).viewport().read(cx).is_eyedropper_armed(),
            "I arms the eyedropper"
        );
        assert!(
            app.read(cx).is_color_picker_open(),
            "I opens the Fill picker"
        );
        window.press("escape", cx);
    });
    step(cx, window, |window, cx| {
        window.render_frame(cx);
        assert!(!app.read(cx).viewport().read(cx).is_eyedropper_armed());
        assert!(
            app.read(cx).is_color_picker_open(),
            "first Escape only cancels the eyedropper"
        );
        // After cancelling, hover no longer samples and a canvas click is a normal click.
        let vp = app.read(cx).viewport().clone();
        let pos = world_to_window_pt(window, &app, cx, Point::new(320.0, 112.0));
        vp.update(cx, |view, cx| {
            view.handle_mouse_move(
                &MouseMoveEvent {
                    position: pos,
                    pressed_button: None,
                    modifiers: Modifiers::default(),
                },
                cx,
            );
            view.on_mouse_down(MouseButton::Left, pos, Modifiers::default(), 1, window, cx);
        });
        assert_eq!(vp.read(cx).eyedropper_hover_hex(), None);
    });
    step(cx, window, |window, cx| {
        window.render_frame(cx);
        assert_eq!(fill_of(&app, cx, "rect-card").as_deref(), Some("#3b82f6"));
        assert_eq!(
            fill_of(&app, cx, "ellipse-badge").as_deref(),
            Some("#22c55e")
        );
    });
}

#[gpui_kit::test]
fn canvas_layer_right_click_rename_and_delete(cx: &mut TestAppContext) {
    let (window, app, project_id) = mount_test_app(cx);
    seed_canvas(cx, window, &app, &project_id);

    step(cx, window, |window, cx| {
        window.render_frame(cx);
        window.right_click("layer-row-frame-hero", cx);
        window.render_frame(cx);
        window.click("rail-ctx-rename", cx);
    });

    step(cx, window, |window, cx| {
        window.render_frame(cx);
        assert!(matches!(
            app.read(cx).active_modal(),
            Some(AppModal::RenameLayer { .. })
        ));
        window.click("modal-input", cx);
        window.press("ctrl-a", cx);
        window.input("Hero Renamed", cx);
        window.click("modal-confirm-btn", cx);
        window.render_frame(cx);
        assert_eq!(
            app.read(cx)
                .scene()
                .unwrap()
                .get("frame-hero")
                .unwrap()
                .name(),
            "Hero Renamed"
        );

        window.right_click("layer-row-frame-hero", cx);
        window.render_frame(cx);
        window.click("rail-ctx-delete", cx);
    });

    step(cx, window, |window, cx| {
        window.render_frame(cx);
        assert!(app.read(cx).scene().unwrap().get("frame-hero").is_none());
    });
}

fn notebooks_scene() -> cboard_notes::model::SceneResponse {
    serde_json::from_value(json!({"nodes": [
        {"id": "1@1", "kind": "NotebookDoc", "parent": null, "position": 0, "title": "Alpha", "meta": {"title": "Alpha", "format": "notebook"}},
        {"id": "2@1", "kind": "NotebookDoc", "parent": null, "position": 1, "title": "Beta", "meta": {"title": "Beta", "format": "notebook"}},
        {"id": "3@1", "kind": "NotebookDoc", "parent": null, "position": 2, "title": "Typed", "meta": {"title": "Typed", "format": "document"}},
        {"id": "4@1", "kind": "SpatialCanvas", "parent": "1@1", "position": 0, "meta": {"template": "ruled"}},
        {"id": "5@1", "kind": "SpatialCanvas", "parent": "2@1", "position": 0, "meta": {"template": "ruled"}},
        {"id": "6@1", "kind": "SpatialCanvas", "parent": "2@1", "position": 1, "meta": {"template": "grid"}},
        {"id": "7@1", "kind": "RichBlock", "parent": "5@1", "position": 0, "text": "héllo", "meta": {"block": "paragraph", "x": 40, "y": 60, "w": 300}},
        {"id": "8@1", "kind": "InkLayer", "parent": "5@1", "position": 1, "meta": {}},
        {"id": "9@1", "kind": "InkStroke", "parent": "8@1", "position": 0, "meta": {"v": 1, "x": 100, "y": 200, "w": 40, "h": 10, "points": [0, 0, 0.5, 20, 5, 0.5, 40, 10, 0.5], "stroke_width": 2, "color": "#1f2328", "tool": "pen"}}
    ]}))
    .unwrap()
}

fn mount_notebooks(cx: &mut TestAppContext) -> (WindowHandle<Root>, Entity<CboardApp>) {
    mount_notebooks_with(cx, LaunchConfig::default())
}

fn mount_notebooks_with(
    cx: &mut TestAppContext,
    config: LaunchConfig,
) -> (WindowHandle<Root>, Entity<CboardApp>) {
    let (window, app, project_id) = mount_test_app_with_config(cx, config);
    seed_canvas(cx, window, &app, &project_id);
    cx.update_window(window.into(), |_, _, cx| {
        app.update(cx, |app, cx| {
            app.seed_notebooks_for_test(notebooks_scene(), cx)
        });
    })
    .unwrap();
    (window, app)
}

/// Runs the animated scroll to a page to its end.
fn finish_page_scroll(cx: &mut TestAppContext, window: WindowHandle<Root>) {
    cx.executor()
        .advance_clock(std::time::Duration::from_secs(1));
    step(cx, window, |window, cx| {
        window.render_frame(cx);
        window.render_frame(cx);
    });
}

/// The open notebook and page as the view sees them. The app's copy follows by an event that
/// runs when the current update ends, so tests read it in a later step.
fn notebook_state(app: &Entity<CboardApp>, cx: &gpui_kit::App) -> (Option<String>, Option<String>) {
    let s = app.read(cx).notebooks_view().unwrap().read(cx).state();
    (s.selection.notebook.clone(), s.selection.page.clone())
}

fn app_notebook_selection(
    app: &Entity<CboardApp>,
    cx: &gpui_kit::App,
) -> (Option<String>, Option<String>) {
    let s = app.read(cx).notebook_selection();
    (s.notebook.clone(), s.page.clone())
}

fn block_text(app: &Entity<CboardApp>, cx: &gpui_kit::App, id: &str) -> Option<String> {
    let view = app.read(cx).notebooks_view()?.read(cx);
    view.state()
        .block(id)
        .map(|b| cboard_notes::notes::text_of(&b.spans))
}

#[gpui_kit::test]
fn notebooks_select_edit_create_rename_delete_and_keep_selection_across_surfaces(
    cx: &mut TestAppContext,
) {
    let (window, app) = mount_notebooks(cx);

    step(cx, window, |window, cx| {
        window.render_frame(cx);
        window.click("nav-tab-Notebooks", cx);
        window.render_frame(cx);
        assert_eq!(app.read(cx).current_surface(), Surface::Notebooks);
        assert!(window.try_find("notebooks-surface").is_some());
        // Handwritten notebooks only: the typed Document is not listed here.
        assert!(window.try_find("nb-row-1@1").is_some());
        assert!(window.try_find("nb-row-2@1").is_some());
        assert!(window.try_find("nb-row-3@1").is_none());
        assert_eq!(
            notebook_state(&app, cx),
            (Some("1@1".into()), Some("4@1".into()))
        );

        window.click("nb-open-2@1", cx);
        window.render_frame(cx);
        assert_eq!(
            notebook_state(&app, cx),
            (Some("2@1".into()), Some("5@1".into()))
        );
        assert!(window.try_find("nb-page-row-5@1").is_some());
        assert!(window.try_find("nb-page-row-6@1").is_some());
        assert!(window.try_find("nb-page-5@1").is_some());
        assert!(window.try_find("nb-block-7@1").is_some());

        window.click("nb-page-open-6@1", cx);
        window.render_frame(cx);
        assert_eq!(notebook_state(&app, cx).1.as_deref(), Some("6@1"));
        // Every page of the notebook is in the one scrolling column, not only the open one.
        assert!(window.try_find("nb-page-6@1").is_some());
        assert!(window.try_find("nb-page-5@1").is_some());
        window.click("nb-next-page", cx);
        assert_eq!(notebook_state(&app, cx).1.as_deref(), Some("6@1"));
        window.click("nb-prev-page", cx);
        assert_eq!(notebook_state(&app, cx).1.as_deref(), Some("5@1"));
    });

    step(cx, window, |window, cx| {
        // Leaving the surface drops the view; coming back reopens the same notebook and page.
        assert_eq!(
            app_notebook_selection(&app, cx),
            (Some("2@1".into()), Some("5@1".into()))
        );
        window.click("nav-tab-Canvas", cx);
        window.render_frame(cx);
        assert!(window.try_find("notebooks-surface").is_none());
        window.click("nav-tab-Graph", cx);
        window.click("nav-tab-Notebooks", cx);
        window.render_frame(cx);
        assert_eq!(
            notebook_state(&app, cx),
            (Some("2@1".into()), Some("5@1".into()))
        );
        assert!(window.try_find("nb-page-5@1").is_some());
    });

    // Edit an existing text box (multibyte text) and commit with Enter. Key and input events
    // reach the view's subscriptions when their update ends, so each commit gets its own step.
    step(cx, window, |window, cx| {
        // The pen is the default tool and inks over text; Text mode edits and moves boxes.
        window.click("nb-tool-text", cx);
        window.render_frame(cx);
        window.click("nb-block-7@1", cx);
        window.render_frame(cx);
        assert!(app
            .read(cx)
            .notebooks_view()
            .unwrap()
            .read(cx)
            .is_editing_block());
        assert_eq!(window.find("nb-block-input").value(), Some("héllo"));
        window.press("ctrl-a", cx);
        window.input("héllo wörld", cx);
        window.press("enter", cx);
    });
    step(cx, window, |window, cx| {
        window.render_frame(cx);
        assert!(!app
            .read(cx)
            .notebooks_view()
            .unwrap()
            .read(cx)
            .is_editing_block());
        assert_eq!(block_text(&app, cx, "7@1").as_deref(), Some("héllo wörld"));

        // Emptying a text box removes it.
        window.click("nb-block-7@1", cx);
        window.render_frame(cx);
        window.press("ctrl-a", cx);
        window.press("delete", cx);
        window.press("enter", cx);
    });
    step(cx, window, |window, cx| {
        window.render_frame(cx);
        assert!(block_text(&app, cx, "7@1").is_none());
        assert!(window.try_find("nb-block-7@1").is_none());

        // A click on empty paper in Text mode opens a box there; it is saved once it has text.
        window.click_at("nb-page-5@1", point(px(300.0), px(150.0)), cx);
        window.render_frame(cx);
        window.input("New note", cx);
        window.press("enter", cx);
    });
    step(cx, window, |window, cx| {
        window.render_frame(cx);
        let view = app.read(cx).notebooks_view().unwrap().read(cx);
        let blocks = &view.state().selected_page().unwrap().blocks;
        assert_eq!(blocks.len(), 1);
        assert_eq!(cboard_notes::notes::text_of(&blocks[0].spans), "New note");
        // 300 px and 150 px into the card at zoom 0.9 is page (333.3, 166.7): the box starts 5 px
        // left of the pointer, on the ruled row it is in (the rule at 160, plus 2).
        assert_eq!((blocks[0].x, blocks[0].y), (Some(328.0), Some(162.0)));

        // Add a page, then delete it (the second press confirms).
        window.click("nb-add-page", cx);
        window.render_frame(cx);
        let page = notebook_state(&app, cx).1.unwrap();
        assert_ne!(page, "5@1");
        // No inline trash on the thumbnail: the right-click menu offers Delete, which asks first.
        assert!(window.try_find(format!("nb-page-delete-{page}")).is_none());
        window.right_click(format!("nb-page-row-{page}"), cx);
        window.render_frame(cx);
        assert!(
            window.try_find("nb-ctx-rename").is_none(),
            "pages have no name"
        );
        window.click("nb-ctx-delete", cx);
        window.render_frame(cx);
        assert!(window
            .try_find(format!("nb-page-delete-hint-{page}"))
            .is_some());
        assert!(window.try_find(format!("nb-page-row-{page}")).is_some());
        window.click(format!("nb-page-delete-confirm-{page}"), cx);
        window.render_frame(cx);
        assert!(window.try_find(format!("nb-page-row-{page}")).is_none());
        // The deleted page was the last one, so the page before it opens.
        assert_eq!(notebook_state(&app, cx).1.as_deref(), Some("6@1"));
    });

    // Rename, create and delete notebooks.
    step(cx, window, |window, cx| {
        assert!(
            window.try_find("nb-rename-2@1").is_none(),
            "no inline pencil"
        );
        window.right_click("nb-row-2@1", cx);
        window.render_frame(cx);
        window.click("nb-ctx-rename", cx);
        window.render_frame(cx);
        assert_eq!(window.find("nb-rename-input").value(), Some("Beta"));
        window.press("ctrl-a", cx);
        window.input("Gamma", cx);
        window.press("enter", cx);
    });
    step(cx, window, |window, cx| {
        window.render_frame(cx);
        let view = app.read(cx).notebooks_view().unwrap().read(cx);
        assert!(view
            .state()
            .list
            .iter()
            .any(|n| n.id == "2@1" && n.title == "Gamma"));

        window.click("nb-new", cx);
        window.render_frame(cx);
        let (nb, page) = notebook_state(&app, cx);
        let nb = nb.unwrap();
        assert!(page.is_some());
        let view = app.read(cx).notebooks_view().unwrap().read(cx);
        assert_eq!(
            view.state().selected_notebook().unwrap().title,
            "Notebook 3"
        );
        assert_eq!(view.state().pages.len(), 1);

        assert!(
            window.try_find(format!("nb-delete-{nb}")).is_none(),
            "no inline trash"
        );
        window.right_click(format!("nb-row-{nb}"), cx);
        window.render_frame(cx);
        window.click("nb-ctx-delete", cx);
        window.render_frame(cx);
        assert!(window.try_find(format!("nb-delete-hint-{nb}")).is_some());
        window.click(format!("nb-delete-confirm-{nb}"), cx);
        window.render_frame(cx);
        assert!(window.try_find(format!("nb-row-{nb}")).is_none());
        assert_eq!(notebook_state(&app, cx).0.as_deref(), Some("1@1"));

        // Zoom and theme keep the surface standing.
        window.click("nb-zoom-in", cx);
        let zoom = app.read(cx).notebooks_view().unwrap().read(cx).zoom();
        assert!((zoom - 1.0).abs() < 1e-4);
        window.click("theme-toggle-btn", cx);
        window.render_frame(cx);
        assert_eq!(app.read(cx).theme_mode(), AppThemeMode::Light);
        assert!(window.try_find("nb-page-4@1").is_some());
        window.click("theme-toggle-btn", cx);
        window.render_frame(cx);
        assert_eq!(app.read(cx).theme_mode(), AppThemeMode::AshDark);
    });
}

const TOP_BAR_IDS: [&str; 10] = [
    "brand-home-btn",
    "nav-tab-Canvas",
    "nav-tab-Notebooks",
    "nav-tab-Documents",
    "nav-tab-Graph",
    "palette-trigger",
    "share-btn",
    "live-status-pill",
    "settings-btn",
    "theme-toggle-btn",
];

fn top_bar_xs(window: &gpui_kit::Window) -> Vec<gpui_kit::Pixels> {
    TOP_BAR_IDS
        .iter()
        .map(|id| window.find(*id).bounds().origin.x)
        .collect()
}

fn assert_top_bar_at(window: &gpui_kit::Window, xs: &[gpui_kit::Pixels], what: &str) {
    for (id, x) in TOP_BAR_IDS.iter().zip(xs) {
        assert_eq!(
            window.find(*id).bounds().origin.x,
            *x,
            "{id} shifted: {what}"
        );
    }
}

#[gpui_kit::test]
fn notebooks_sidebar_toggle_drag_collapse_and_zero_top_bar_shift(cx: &mut TestAppContext) {
    let (window, app) = mount_notebooks(cx);

    let (xs, width) = step(cx, window, |window, cx| {
        window.render_frame(cx);
        let xs = top_bar_xs(window);

        window.click("nav-tab-Notebooks", cx);
        window.render_frame(cx);
        assert_top_bar_at(window, &xs, "Notebooks");
        assert!(window.try_find("nb-list").is_some());
        assert!(window.try_find("resize-notebooks-rail").is_some());

        // The toggle button and Ctrl+\ both collapse and reopen the rail.
        let width = app.read(cx).sidebar_state().left_width;
        window.click("toggle-left-sidebar-btn", cx);
        window.render_frame(cx);
        assert!(!app.read(cx).sidebar_state().left_open);
        assert!(window.try_find("nb-list").is_none());
        assert!(window.try_find("nb-page-4@1").is_some());
        assert_top_bar_at(window, &xs, "Notebooks rail collapsed");
        window.click("toggle-left-sidebar-btn", cx);
        window.render_frame(cx);
        assert!(app.read(cx).sidebar_state().left_open);
        window.press("ctrl-\\", cx);
        window.render_frame(cx);
        assert!(!app.read(cx).sidebar_state().left_open);
        assert!(window.try_find("nb-list").is_none());
        window.press("ctrl-\\", cx);
        window.render_frame(cx);
        assert!(app.read(cx).sidebar_state().left_open);
        assert!(window.try_find("nb-list").is_some());
        (xs, width)
    });

    // Pressing the handle starts a resize through an event, which runs when its update ends.
    step(cx, window, |window, cx| {
        window.click("resize-notebooks-rail", cx);
    });

    // Dragging under 120 px collapses the rail and keeps its saved width.
    step(cx, window, |window, cx| {
        assert!(app.update(cx, |app, cx| app.drag_sidebar_to_for_test(60.0, cx)));
        window.render_frame(cx);
        assert!(!app.read(cx).sidebar_state().left_open);
        assert_eq!(app.read(cx).sidebar_state().left_width, width);
        assert!(window.try_find("nb-list").is_none());
        assert_top_bar_at(window, &xs, "Notebooks drag-collapsed");
        window.press("ctrl-\\", cx);
        window.render_frame(cx);
        assert!(app.read(cx).sidebar_state().left_open);

        // No shift on any surface.
        for tab in [
            "nav-tab-Documents",
            "nav-tab-Graph",
            "nav-tab-Canvas",
            "nav-tab-Notebooks",
        ] {
            window.click(tab, cx);
            window.render_frame(cx);
            assert_top_bar_at(window, &xs, tab);
        }
    });
}

fn nb<'a>(
    app: &Entity<CboardApp>,
    cx: &'a gpui_kit::App,
) -> &'a cboard_desktop_gpui::notebooks_view::NotebooksView {
    app.read(cx)
        .notebooks_view()
        .expect("notebooks view")
        .read(cx)
}

/// Opens the Notebooks surface on notebook "Beta" (pages 5@1 ruled, 6@1 grid).
fn open_beta(window: &mut gpui_kit::Window, cx: &mut gpui_kit::App) {
    window.render_frame(cx);
    window.click("nav-tab-Notebooks", cx);
    window.render_frame(cx);
    window.click("nb-open-2@1", cx);
    window.render_frame(cx);
}

fn strokes_of(
    app: &Entity<CboardApp>,
    cx: &gpui_kit::App,
    page: &str,
) -> Vec<cboard_notes::notes::Stroke> {
    nb(app, cx)
        .state()
        .pages
        .iter()
        .find(|p| p.id == page)
        .map(|p| p.strokes.clone())
        .unwrap_or_default()
}

#[gpui_kit::test]
fn notebooks_ribbon_switches_tools_swatches_widths_templates_and_zoom(cx: &mut TestAppContext) {
    use cboard_core::scene::PageTemplate;
    use cboard_desktop_gpui::notebooks_model::Tool;
    let (window, app) = mount_notebooks(cx);
    step(cx, window, |window, cx| {
        open_beta(window, cx);
        // The ribbon replaces the bare "Add text" header button.
        assert!(window.try_find("nb-add-text").is_none());
        for id in [
            "nb-ribbon",
            "nb-tool-pen",
            "nb-tool-highlighter",
            "nb-tool-eraser",
            "nb-tool-text",
            "nb-tool-select",
            "nb-color-0",
            "nb-color-4",
            "nb-width-0",
            "nb-width-2",
            "nb-undo",
            "nb-redo",
            "nb-template-blank",
            "nb-template-ruled",
            "nb-template-grid",
            "nb-template-dotted",
            "nb-ribbon-add-page",
            "nb-zoom-out",
            "nb-zoom-in",
        ] {
            assert!(
                window.try_find(id).is_some(),
                "{id} missing from the ribbon"
            );
        }

        // Tool switching.
        assert_eq!(nb(&app, cx).tool(), Tool::Pen);
        for tool in [
            Tool::Highlighter,
            Tool::Eraser,
            Tool::Text,
            Tool::Select,
            Tool::Pen,
        ] {
            window.click(format!("nb-tool-{}", tool.key()), cx);
            window.render_frame(cx);
            assert_eq!(nb(&app, cx).tool(), tool);
            // Ink tools put a drawing layer over each page; text tools do not.
            assert_eq!(
                window.try_find("nb-ink-5@1").is_some(),
                tool.inks(),
                "{tool:?}"
            );
            assert_eq!(
                window.try_find("nb-text-layer-5@1").is_some(),
                tool == Tool::Text,
                "{tool:?}"
            );
        }

        // Swatches and widths.
        window.click("nb-color-2", cx);
        window.click("nb-width-1", cx);
        assert_eq!(nb(&app, cx).nib_choice(), (2, 1));

        // The template switcher changes the open page and nothing else.
        assert_eq!(notebook_state(&app, cx).1.as_deref(), Some("5@1"));
        let template = |cx: &gpui_kit::App, page: &str| {
            nb(&app, cx)
                .state()
                .pages
                .iter()
                .find(|p| p.id == page)
                .map(|p| p.template)
        };
        for (id, want) in [
            ("nb-template-dotted", PageTemplate::Dotted),
            ("nb-template-blank", PageTemplate::Blank),
            ("nb-template-ruled", PageTemplate::Ruled),
        ] {
            window.click(id, cx);
            window.render_frame(cx);
            assert_eq!(template(cx, "5@1"), Some(want), "{id}");
            assert_eq!(template(cx, "6@1"), Some(PageTemplate::Grid));
        }
        // Undo walks the template back, redo forward again.
        window.click("nb-undo", cx);
        window.render_frame(cx);
        assert_eq!(template(cx, "5@1"), Some(PageTemplate::Blank));
        window.click("nb-redo", cx);
        window.render_frame(cx);
        assert_eq!(template(cx, "5@1"), Some(PageTemplate::Ruled));

        // Add page and zoom.
        window.click("nb-ribbon-add-page", cx);
        window.render_frame(cx);
        assert_eq!(nb(&app, cx).state().pages.len(), 3);
        assert_eq!(
            notebook_state(&app, cx).1.as_deref(),
            nb(&app, cx).state().pages.last().map(|p| p.id.as_str())
        );
        // The buttons step through zooms where the ruling lands on whole device pixels.
        let s = f64::from(window.scale_factor());
        let crisp = |z: f32| {
            let v = 8.0 * f64::from(z) * s;
            (v - v.round()).abs() < 1e-3
        };
        window.click("nb-zoom-out", cx);
        let out = nb(&app, cx).zoom();
        assert!(
            out < 0.9 && crisp(out),
            "zoom out stops at a crisp zoom: {out}"
        );
        window.click("nb-zoom-in", cx);
        window.click("nb-zoom-in", cx);
        let up = nb(&app, cx).zoom();
        assert!(up > 0.9 && crisp(up), "zoom in stops at a crisp zoom: {up}");
        window.click("nb-zoom-fit", cx);
        assert!(crisp(nb(&app, cx).zoom()), "fit lands on a crisp zoom");
    });
}

#[gpui_kit::test]
fn notebooks_pen_highlighter_and_eraser_draw_sweep_and_undo(cx: &mut TestAppContext) {
    let (window, app) = mount_notebooks(cx);
    step(cx, window, |window, cx| {
        open_beta(window, cx);
        let seed = strokes_of(&app, cx, "5@1");
        assert_eq!(seed.len(), 1);
        let card = window.find("nb-page-5@1").bounds().origin;
        let at = |x: f32, y: f32| card + point(px(x), px(y));

        // Pen: a drag draws one stroke in the chosen colour and width.
        window.click("nb-color-1", cx);
        window.click("nb-width-1", cx);
        window.drag(at(120.0, 120.0), at(320.0, 220.0), cx);
        window.render_frame(cx);
        let strokes = strokes_of(&app, cx, "5@1");
        assert_eq!(strokes.len(), 2);
        let pen = strokes.iter().find(|s| s.id != seed[0].id).unwrap().clone();
        assert_eq!(
            (pen.color.as_str(), pen.stroke_width, pen.highlighter),
            ("#2563eb", 4.0, false)
        );
        assert!(pen.samples.len() >= 2);
        // The stroke lies where it was drawn: page px are screen px over the 0.9 zoom.
        let (min_x, max_x) = pen
            .samples
            .iter()
            .fold((f64::MAX, f64::MIN), |(lo, hi), s| {
                (lo.min(s.x), hi.max(s.x))
            });
        assert!(
            ((max_x - min_x) - 200.0 / 0.9).abs() < 2.0,
            "{min_x} {max_x}"
        );

        // Highlighter: wider and translucent (flagged), saved beside the pen stroke.
        window.click("nb-tool-highlighter", cx);
        window.click("nb-color-4", cx);
        // Each tool has its own width slot: slot 1 of the highlighter is 24 px.
        window.click("nb-width-1", cx);
        window.drag(at(120.0, 300.0), at(320.0, 300.0), cx);
        window.render_frame(cx);
        let strokes = strokes_of(&app, cx, "5@1");
        assert_eq!(strokes.len(), 3);
        let hl = strokes.last().unwrap();
        assert!(hl.highlighter);
        assert_eq!((hl.color.as_str(), hl.stroke_width), ("#ca8a04", 4.0 * 6.0));

        // Eraser: sweeping across the pen stroke removes only the strokes it touches.
        window.click("nb-tool-eraser", cx);
        window.drag(at(120.0, 120.0), at(320.0, 220.0), cx);
        window.render_frame(cx);
        let left: Vec<_> = strokes_of(&app, cx, "5@1")
            .into_iter()
            .map(|s| s.id)
            .collect();
        assert_eq!(left.len(), 2, "{left:?}");
        assert!(!left.contains(&pen.id));
        assert!(left.contains(&seed[0].id));

        // A click with the eraser removes the stroke under it.
        window.click_at("nb-ink-5@1", point(px(220.0), px(300.0)), cx);
        window.render_frame(cx);
        assert_eq!(strokes_of(&app, cx, "5@1").len(), 1);

        // Undo brings the erased highlighter back, then the erased pen stroke; redo erases again.
        window.click("nb-undo", cx);
        window.render_frame(cx);
        assert_eq!(strokes_of(&app, cx, "5@1").len(), 2);
        window.click("nb-undo", cx);
        window.render_frame(cx);
        let ids: Vec<_> = strokes_of(&app, cx, "5@1")
            .into_iter()
            .map(|s| s.highlighter)
            .collect();
        assert_eq!(ids.len(), 3);
        window.click("nb-redo", cx);
        window.render_frame(cx);
        assert_eq!(strokes_of(&app, cx, "5@1").len(), 2);
        // The keyboard does the same on this surface.
        window.press("ctrl-z", cx);
        window.render_frame(cx);
        assert_eq!(strokes_of(&app, cx, "5@1").len(), 3);
        window.press("ctrl-shift-z", cx);
        window.render_frame(cx);
        assert_eq!(strokes_of(&app, cx, "5@1").len(), 2);

        // Select draws nothing: a lasso over empty paper leaves the ink as it was.
        window.click("nb-tool-select", cx);
        window.drag(at(120.0, 500.0), at(320.0, 560.0), cx);
        window.render_frame(cx);
        assert_eq!(strokes_of(&app, cx, "5@1").len(), 2);
        assert!(!nb(&app, cx).has_selection());
    });
}

fn nb_view(
    app: &Entity<CboardApp>,
    cx: &gpui_kit::App,
) -> Entity<cboard_desktop_gpui::notebooks_view::NotebooksView> {
    app.read(cx)
        .notebooks_view()
        .expect("notebooks view")
        .clone()
}

/// How many strokes of `color` page 5@1 shows.
fn count_of(app: &Entity<CboardApp>, cx: &gpui_kit::App, color: &str) -> usize {
    strokes_of(app, cx, "5@1")
        .iter()
        .filter(|s| s.color == color)
        .count()
}

const BLUE: &str = "#2563eb";
const RED: &str = "#dc2626";

/// Draws one horizontal stroke on page 5@1, `y` screen px under its top edge, in swatch `color`.
fn draw_line(window: &mut gpui_kit::Window, cx: &mut gpui_kit::App, color: usize, y: f32) {
    window.click(format!("nb-color-{color}"), cx);
    window.render_frame(cx);
    let card = window.find("nb-page-5@1").bounds().origin;
    window.drag(
        card + point(px(200.0), px(y)),
        card + point(px(320.0), px(y)),
        cx,
    );
    window.render_frame(cx);
}

/// The ink flicker: a page read that began before the pen went down can land after it went up, while
/// the write is still on its way. The stroke must stay on the page.
#[gpui_kit::test]
fn a_stroke_stays_on_the_page_through_a_read_that_began_before_it(cx: &mut TestAppContext) {
    let (window, app) = mount_notebooks(cx);
    step(cx, window, |window, cx| {
        open_beta(window, cx);
        let view = nb_view(&app, cx);
        assert_eq!(strokes_of(&app, cx, "5@1").len(), 1, "the seeded stroke");
        let (read, before) = view.update(cx, |v, _| {
            v.hold_writes_for_test();
            (v.begin_read_for_test(), v.server_scene_for_test())
        });
        draw_line(window, cx, 1, 300.0);
        assert_eq!(
            count_of(&app, cx, BLUE),
            1,
            "shown as soon as the pen lifts"
        );
        assert_eq!(view.read(cx).held_writes_for_test(), 1, "its write is out");

        view.update(cx, |v, cx| v.deliver_read_for_test(read, before, cx));
        window.render_frame(cx);
        assert_eq!(
            count_of(&app, cx, BLUE),
            1,
            "a read that began before the stroke took it off the page"
        );
    });
}

/// The reply can overtake a read: one that began before the reply may still lack the stroke.
#[gpui_kit::test]
fn a_saved_stroke_stays_until_a_read_that_began_after_the_reply(cx: &mut TestAppContext) {
    let (window, app) = mount_notebooks(cx);
    step(cx, window, |window, cx| {
        open_beta(window, cx);
        let view = nb_view(&app, cx);
        view.update(cx, |v, _| v.hold_writes_for_test());
        draw_line(window, cx, 1, 300.0);
        let (read, before) = view.update(cx, |v, _| {
            (v.begin_read_for_test(), v.server_scene_for_test())
        });
        view.update(cx, |v, cx| v.answer_write_for_test(Ok(()), cx));
        assert_eq!(count_of(&app, cx, BLUE), 1, "after the reply");
        view.update(cx, |v, cx| v.deliver_read_for_test(read, before, cx));
        window.render_frame(cx);
        assert_eq!(count_of(&app, cx, BLUE), 1, "after the older read");
        // A read from now on is the truth, whatever it holds.
        view.update(cx, |v, cx| {
            let read = v.begin_read_for_test();
            let scene = v.server_scene_for_test();
            v.deliver_read_for_test(read, scene, cx);
        });
        window.render_frame(cx);
        let blue: Vec<_> = strokes_of(&app, cx, "5@1")
            .into_iter()
            .filter(|s| s.color == BLUE)
            .collect();
        assert_eq!(blue.len(), 1, "one copy");
        assert!(!blue[0].id.starts_with("pending-"), "the saved one");
    });
}

#[gpui_kit::test]
fn a_stroke_that_was_not_saved_goes_at_once_and_alone(cx: &mut TestAppContext) {
    let (window, app) = mount_notebooks(cx);
    step(cx, window, |window, cx| {
        open_beta(window, cx);
        let view = nb_view(&app, cx);
        view.update(cx, |v, _| v.hold_writes_for_test());
        draw_line(window, cx, 1, 300.0);
        draw_line(window, cx, 2, 340.0);
        assert_eq!((count_of(&app, cx, BLUE), count_of(&app, cx, RED)), (1, 1));
        view.update(cx, |v, cx| {
            v.answer_write_for_test(Err("offline".into()), cx)
        });
        window.render_frame(cx);
        assert_eq!(
            (count_of(&app, cx, BLUE), count_of(&app, cx, RED)),
            (0, 1),
            "the failed stroke goes without a read; the other one is still being saved"
        );
        assert_eq!(
            strokes_of(&app, cx, "5@1").len(),
            2,
            "with the seeded stroke"
        );
        assert!(view
            .read(cx)
            .last_error()
            .is_some_and(|e| e.contains("offline")));
        // A read without either: the failed one is not brought back.
        view.update(cx, |v, cx| {
            let read = v.begin_read_for_test();
            let scene = v.server_scene_for_test();
            v.deliver_read_for_test(read, scene, cx);
        });
        assert_eq!((count_of(&app, cx, BLUE), count_of(&app, cx, RED)), (0, 1));
    });
}

#[gpui_kit::test]
fn drawing_then_undo_and_redo_leaves_one_copy_of_the_stroke(cx: &mut TestAppContext) {
    let (window, app) = mount_notebooks(cx);
    step(cx, window, |window, cx| {
        open_beta(window, cx);
        // With no server every write is applied, and read back, at once.
        draw_line(window, cx, 1, 300.0);
        assert_eq!(count_of(&app, cx, BLUE), 1);
        for _ in 0..2 {
            window.click("nb-undo", cx);
            window.render_frame(cx);
            assert_eq!(count_of(&app, cx, BLUE), 0, "undone");
            window.click("nb-redo", cx);
            window.render_frame(cx);
            assert_eq!(count_of(&app, cx, BLUE), 1, "redone, once");
        }
        // The same with a server: the reply, then the read that follows it, then undo and redo.
        let view = nb_view(&app, cx);
        view.update(cx, |v, _| v.hold_writes_for_test());
        draw_line(window, cx, 2, 340.0);
        let read_now = |cx: &mut gpui_kit::App| {
            view.update(cx, |v, cx| {
                let read = v.begin_read_for_test();
                let scene = v.server_scene_for_test();
                v.deliver_read_for_test(read, scene, cx);
            });
        };
        view.update(cx, |v, cx| v.answer_write_for_test(Ok(()), cx));
        read_now(cx);
        window.render_frame(cx);
        assert_eq!(count_of(&app, cx, RED), 1);
        window.click("nb-undo", cx);
        read_now(cx);
        window.render_frame(cx);
        assert_eq!((count_of(&app, cx, BLUE), count_of(&app, cx, RED)), (1, 0));
        window.click("nb-redo", cx);
        read_now(cx);
        window.render_frame(cx);
        assert_eq!((count_of(&app, cx, BLUE), count_of(&app, cx, RED)), (1, 1));
        assert_eq!(strokes_of(&app, cx, "5@1").len(), 3);
    });
}

/// Undo is captured against the last read, so a stroke no read holds yet must not be erased or
/// picked: its delete could not be taken back.
#[gpui_kit::test]
fn a_new_stroke_is_out_of_reach_until_a_read_holds_it_then_erase_and_undo_work(
    cx: &mut TestAppContext,
) {
    let (window, app) = mount_notebooks(cx);
    step(cx, window, |window, cx| {
        open_beta(window, cx);
        let view = nb_view(&app, cx);
        view.update(cx, |v, _| v.hold_writes_for_test());
        draw_line(window, cx, 1, 300.0);
        view.update(cx, |v, cx| v.answer_write_for_test(Ok(()), cx));

        let card = window.find("nb-page-5@1").bounds().origin;
        let at = |x: f32, y: f32| card + point(px(x), px(y));
        window.click("nb-tool-eraser", cx);
        window.drag(at(260.0, 270.0), at(260.0, 330.0), cx);
        window.render_frame(cx);
        assert_eq!(count_of(&app, cx, BLUE), 1, "the eraser leaves it");
        assert_eq!(view.read(cx).held_writes_for_test(), 0, "no delete is sent");
        window.click("nb-tool-select", cx);
        window.click_at("nb-page-5@1", point(px(260.0), px(300.0)), cx);
        window.render_frame(cx);
        assert!(!view.read(cx).has_selection(), "nor can it be picked");

        view.update(cx, |v, cx| {
            let read = v.begin_read_for_test();
            let scene = v.server_scene_for_test();
            v.deliver_read_for_test(read, scene, cx);
        });
        window.click("nb-tool-eraser", cx);
        window.drag(at(260.0, 270.0), at(260.0, 330.0), cx);
        window.render_frame(cx);
        assert_eq!(
            view.read(cx).held_writes_for_test(),
            1,
            "now the delete is sent"
        );
        view.update(cx, |v, cx| {
            v.answer_write_for_test(Ok(()), cx);
            let read = v.begin_read_for_test();
            let scene = v.server_scene_for_test();
            v.deliver_read_for_test(read, scene, cx);
        });
        window.render_frame(cx);
        assert_eq!(count_of(&app, cx, BLUE), 0, "erased");
        window.click("nb-undo", cx);
        window.render_frame(cx);
        assert_eq!(count_of(&app, cx, BLUE), 1, "undo restores it");
    });
}

#[gpui_kit::test]
fn every_new_stroke_is_saved_with_a_client_key_of_its_own(cx: &mut TestAppContext) {
    let (window, app) = mount_notebooks(cx);
    step(cx, window, |window, cx| {
        open_beta(window, cx);
        draw_line(window, cx, 1, 300.0);
        window.click("nb-tool-highlighter", cx);
        draw_line(window, cx, 1, 340.0);
        let scene = nb(&app, cx).state().scene.as_ref().expect("a read");
        let keys: Vec<&str> = scene
            .nodes
            .iter()
            .filter(|n| n.kind == "InkStroke" && n.meta["color"] == BLUE)
            .map(|n| n.meta["client_key"].as_str().unwrap_or("no client key"))
            .collect();
        assert_eq!(keys.len(), 2);
        assert_ne!(keys[0], keys[1]);
        for key in keys {
            // A version 7 UUID: 8-4-4-4-12, the version first in the third group.
            let groups: Vec<usize> = key.split('-').map(str::len).collect();
            assert_eq!(groups, [8, 4, 4, 4, 12], "{key}");
            assert_eq!(key.as_bytes()[14], b'7', "{key}");
        }
    });
}

#[gpui_kit::test]
fn the_notebook_sheet_is_white_in_both_themes(cx: &mut TestAppContext) {
    use cboard_desktop_gpui::notebooks_view::NotebooksView;
    let (window, app) = mount_notebooks(cx);
    step(cx, window, |window, cx| {
        open_beta(window, cx);
        for mode in [AppThemeMode::AshDark, AppThemeMode::Light] {
            assert_eq!(app.read(cx).theme_mode(), mode);
            assert!(window.try_find("nb-page-5@1").is_some());
            assert!(window.try_find("nb-page-open-6@1").is_some());
            let sheet = NotebooksView::sheet_color_for_test(mode).to_rgb();
            assert_eq!((sheet.r, sheet.g, sheet.b), (1.0, 1.0, 1.0), "{mode:?}");
            window.click("theme-toggle-btn", cx);
            window.render_frame(cx);
        }
    });
}

/// Chooses width dot `i` of the active tool, unless it is chosen already (a click on the chosen dot
/// opens its popover).
fn choose_dot(
    window: &mut gpui_kit::Window,
    cx: &mut gpui_kit::App,
    app: &Entity<CboardApp>,
    i: usize,
) {
    if nb(app, cx).nib_choice().1 != i {
        window.click(format!("nb-width-{i}"), cx);
        window.render_frame(cx);
    }
    assert_eq!(nb(app, cx).nib_choice().1, i, "width dot {i} is chosen");
}

#[gpui_kit::test]
fn a_larger_eraser_slot_erases_a_stroke_the_small_one_misses(cx: &mut TestAppContext) {
    let (window, app) = mount_notebooks(cx);
    step(cx, window, |window, cx| {
        open_beta(window, cx);
        draw_line(window, cx, 1, 300.0);
        window.click("nb-tool-eraser", cx);
        window.render_frame(cx);
        assert_eq!(
            nb(&app, cx).nib_choice().1,
            0,
            "the eraser starts on its first slot"
        );
        // 15 screen px off the line is 16.7 page px at 90%: past 6 px, inside 24 px.
        window.click_at("nb-ink-5@1", point(px(260.0), px(315.0)), cx);
        window.render_frame(cx);
        assert_eq!(count_of(&app, cx, BLUE), 1, "the 6 px eraser misses");
        choose_dot(window, cx, &app, 2);
        window.click_at("nb-ink-5@1", point(px(260.0), px(315.0)), cx);
        window.render_frame(cx);
        assert_eq!(count_of(&app, cx, BLUE), 0, "the 24 px eraser reaches it");
        assert_eq!(strokes_of(&app, cx, "5@1").len(), 1, "and nothing else");
    });
}

#[gpui_kit::test]
fn eraser_and_highlighter_edge_hits_are_the_same_at_two_zoom_levels(cx: &mut TestAppContext) {
    let (window, app) = mount_notebooks(cx);
    step(cx, window, |window, cx| {
        open_beta(window, cx);
        let mut zooms = Vec::new();
        for _ in 0..2 {
            let z = nb(&app, cx).zoom();
            zooms.push(z);
            // (tool, eraser slot, page px off the line that miss, and that hit). A 12 px highlighter
            // paints 6 px each side, a 2 px pen at half pressure 0.625; the radii are 6 and 12.
            for (tool, slot, miss, hit) in [("highlighter", 0, 13.0, 11.0), ("pen", 1, 13.5, 11.5)]
            {
                window.click(format!("nb-tool-{tool}"), cx);
                window.render_frame(cx);
                choose_dot(window, cx, &app, 0);
                draw_line(window, cx, 1, 300.0 * z);
                assert_eq!(count_of(&app, cx, BLUE), 1);
                window.click("nb-tool-eraser", cx);
                window.render_frame(cx);
                choose_dot(window, cx, &app, slot);
                for (off, left) in [(miss, 1), (hit, 0)] {
                    let y = (300.0 + off) * z;
                    window.click_at("nb-ink-5@1", point(px(260.0), px(y)), cx);
                    window.render_frame(cx);
                    assert_eq!(
                        count_of(&app, cx, BLUE),
                        left,
                        "{tool}, {off} px off, zoom {z}"
                    );
                }
            }
            window.click("nb-zoom-in", cx);
            window.render_frame(cx);
        }
        assert!(zooms[1] > zooms[0], "{zooms:?}");
    });
}

fn popover_open(window: &gpui_kit::Window) -> bool {
    window.try_find("nb-width-popover").is_some()
}

/// The painted diameter of width dot `i`.
fn dot_px(window: &gpui_kit::Window, i: usize) -> f32 {
    let dot = window.try_find(format!("nb-width-dot-{i}"));
    let size = dot
        .expect("each width dot has an id, nb-width-dot-N")
        .bounds()
        .size;
    let (w, h): (f32, f32) = (size.width.into(), size.height.into());
    assert!((w - h).abs() <= 1.0, "dot {i} is round: {w} x {h}");
    w
}

#[gpui_kit::test]
fn the_width_popover_opens_both_ways_and_steps_each_tool_on_its_own(cx: &mut TestAppContext) {
    use cboard_desktop_gpui::notebooks_model::Tool;
    let (window, app) = mount_notebooks(cx);
    step(cx, window, |window, cx| {
        open_beta(window, cx);
        assert!(!popover_open(window));
        // A click on the chosen dot opens it; - and + step by 1 px and stop at the range's ends.
        window.click("nb-width-0", cx);
        window.render_frame(cx);
        assert!(
            popover_open(window),
            "a click on the chosen dot opens the popover"
        );
        window.click("nb-width-plus", cx);
        assert_eq!(nb(&app, cx).ink_presets().pen, [3.0, 4.0, 8.0]);
        for _ in 0..4 {
            window.click("nb-width-minus", cx);
        }
        assert_eq!(
            nb(&app, cx).ink_presets().pen,
            [1.0, 4.0, 8.0],
            "1 px is the thinnest"
        );
        window.press("escape", cx);
        window.render_frame(cx);
        assert!(!popover_open(window));

        // A click on another dot only chooses it; a right-click chooses and opens.
        window.click("nb-width-1", cx);
        window.render_frame(cx);
        assert_eq!(nb(&app, cx).nib_choice().1, 1);
        assert!(!popover_open(window), "the first click only chooses");
        window.right_click("nb-width-2", cx);
        window.render_frame(cx);
        assert_eq!(nb(&app, cx).nib_choice().1, 2);
        assert!(popover_open(window), "a right-click opens it");
        window.press("escape", cx);
        window.render_frame(cx);

        // Each tool has its own slot and its own sizes.
        for (tool, start) in [(Tool::Highlighter, 12.0), (Tool::Eraser, 6.0)] {
            window.click(format!("nb-tool-{}", tool.key()), cx);
            window.render_frame(cx);
            assert_eq!(nb(&app, cx).nib_choice().1, 0, "{tool:?} starts on slot 0");
            window.click("nb-width-0", cx);
            window.render_frame(cx);
            window.click("nb-width-plus", cx);
            assert_eq!(nb(&app, cx).ink_presets().get(tool, 0), start + 1.0);
            window.press("escape", cx);
            window.render_frame(cx);
        }
        window.click("nb-tool-pen", cx);
        window.render_frame(cx);
        assert_eq!(nb(&app, cx).nib_choice().1, 2, "the pen kept its slot");
        assert_eq!(
            nb(&app, cx).ink_presets().pen,
            [1.0, 4.0, 8.0],
            "and its sizes"
        );
        // The next stroke takes the size.
        window.click("nb-width-0", cx);
        draw_line(window, cx, 1, 300.0);
        let drawn = strokes_of(&app, cx, "5@1")
            .into_iter()
            .find(|s| s.color == BLUE);
        assert_eq!(drawn.map(|s| s.stroke_width), Some(1.0));
    });
}

#[gpui_kit::test]
fn a_size_is_written_on_release_not_while_the_slider_moves_and_survives_a_surface_switch(
    cx: &mut TestAppContext,
) {
    use gpui_kit::component::slider::{SliderEvent, SliderValue};
    let temp = tempfile::tempdir().unwrap();
    let prefs_path = temp.path().join(GPUI_PREFS_FILE);
    let config = LaunchConfig {
        prefs_path: Some(prefs_path.clone()),
        ..LaunchConfig::default()
    };
    let (window, app) = mount_notebooks_with(cx, config);
    let file = || std::fs::read_to_string(&prefs_path).ok();
    let saved_pen = || load_prefs(&prefs_path).ink_presets.pen;
    step(cx, window, |window, cx| {
        open_beta(window, cx);
        window.click("nb-width-0", cx);
        window.render_frame(cx);
        assert!(popover_open(window));
    });
    let before = file();
    // An event reaches the view when its update ends, so each one gets its own step.
    let slide = |cx: &mut TestAppContext, to: f32, release: bool| {
        step(cx, window, |window, cx| {
            let slider = nb(&app, cx)
                .width_slider_for_test()
                .expect("an open slider");
            slider.update(cx, |s, cx| {
                s.set_value(to, window, cx);
                let v = SliderValue::Single(to);
                cx.emit(if release {
                    SliderEvent::Release(v)
                } else {
                    SliderEvent::Change(v)
                });
            });
        });
        // The frame between two events runs the shell's render, which must not reset the size.
        step(cx, window, |window, cx| {
            window.render_frame(cx);
            assert_eq!(nb(&app, cx).ink_presets().pen[0], f64::from(to));
            dot_px(window, 0)
        })
    };
    // 4 + 14 * sqrt((value - 1) / 23) px.
    for (to, dot) in [(5.0, 9.84), (9.0, 12.26)] {
        let got = slide(cx, to, false);
        assert!(
            (got - dot).abs() <= 0.75,
            "{to} px draws a {got} px dot, not {dot}"
        );
        assert_eq!(file(), before, "nothing is written while the slider moves");
    }
    slide(cx, 9.0, true);
    assert_eq!(saved_pen(), [9.0, 4.0, 8.0], "written on release");

    // The steppers write at once; a slide that never got its release is written on close.
    step(cx, window, |window, cx| window.click("nb-width-plus", cx));
    assert_eq!(saved_pen()[0], 10.0);
    slide(cx, 7.0, false);
    assert_eq!(saved_pen()[0], 10.0);
    step(cx, window, |window, cx| {
        window.press("escape", cx);
        window.render_frame(cx);
        assert!(!popover_open(window));
    });
    assert_eq!(saved_pen()[0], 7.0, "written on close");

    // The view is dropped with its surface and takes the saved sizes when it is made again.
    step(cx, window, |window, cx| {
        window.click("nav-tab-Canvas", cx);
        window.render_frame(cx);
        assert!(app.read(cx).notebooks_view().is_none());
        window.click("nav-tab-Notebooks", cx);
        window.render_frame(cx);
        assert_eq!(nb(&app, cx).ink_presets().pen, [7.0, 4.0, 8.0]);
    });
}

#[gpui_kit::test]
fn a_press_outside_or_escape_closes_the_width_popover_and_does_nothing_else(
    cx: &mut TestAppContext,
) {
    use cboard_desktop_gpui::notebooks_model::Tool;
    use gpui_kit::test::ClickOptions;
    let (window, app) = mount_notebooks(cx);
    step(cx, window, |window, cx| {
        open_beta(window, cx);
        let view = nb_view(&app, cx);
        let open = |window: &mut gpui_kit::Window, cx: &mut gpui_kit::App| {
            window.click("nb-width-0", cx);
            window.render_frame(cx);
            assert!(popover_open(window), "open");
        };
        // Escape right after the click that opened it.
        open(window, cx);
        window.press("escape", cx);
        assert!(!popover_open(window), "Escape closes it");
        // Closing reports whether anything was open, and closing twice is harmless.
        open(window, cx);
        assert!(view.update(cx, |v, cx| v.close_context_menu(cx)));
        assert!(!view.update(cx, |v, cx| v.close_context_menu(cx)));
        window.render_frame(cx);
        assert!(!popover_open(window));

        // A press on the page: the pen does not draw, the eraser does not erase, whatever the button.
        for tool in [Tool::Pen, Tool::Eraser] {
            window.click(format!("nb-tool-{}", tool.key()), cx);
            window.render_frame(cx);
            for button in [MouseButton::Left, MouseButton::Right] {
                open(window, cx);
                // On the seeded stroke, which the eraser would take.
                let on_seed = point(px(108.0), px(184.5));
                let press = ClickOptions::new().with_offset(on_seed).with_button(button);
                window.click_with_options("nb-page-5@1", press, cx);
                window.render_frame(cx);
                assert!(!popover_open(window), "{tool:?} {button:?} closes it");
                assert_eq!(strokes_of(&app, cx, "5@1").len(), 1, "{tool:?} {button:?}");
            }
            open(window, cx);
            let card = window.find("nb-page-5@1").bounds().origin;
            let at = |x: f32, y: f32| card + point(px(x), px(y));
            window.drag(at(90.0, 184.0), at(300.0, 320.0), cx);
            window.render_frame(cx);
            assert!(!popover_open(window), "a drag closes it too");
            assert_eq!(strokes_of(&app, cx, "5@1").len(), 1, "{tool:?} drag");
        }

        // A press on the shell's top bar closes it and still works there.
        open(window, cx);
        let theme = app.read(cx).theme_mode();
        window.click("theme-toggle-btn", cx);
        window.render_frame(cx);
        assert!(!popover_open(window), "the top bar closes it");
        assert_eq!(
            app.read(cx).theme_mode(),
            theme.toggle(),
            "and the button acts"
        );

        // So do another tool and the loss of edit rights.
        open(window, cx);
        view.update(cx, |v, cx| v.set_tool(Tool::Highlighter, cx));
        window.render_frame(cx);
        assert!(!popover_open(window), "another tool closes it");
        open(window, cx);
        view.update(cx, |v, cx| v.set_editable(false, cx));
        window.render_frame(cx);
        assert!(!popover_open(window), "read only closes it");
    });
}

/// Opens the popover of the first width dot, presses the middle of the slider's track with the mouse
/// when `press_track` is set, closes the popover with `close`, then uses the keyboard. The pointer
/// does not move after the close: moving it over a page can take focus back and hide a lost one.
fn keys_after_the_width_popover(
    cx: &mut TestAppContext,
    window: WindowHandle<Root>,
    app: &Entity<CboardApp>,
    press_track: bool,
    close: impl Fn(&mut gpui_kit::Window, &mut gpui_kit::App),
) {
    let slider_id = |cx: &gpui_kit::App| {
        let slider = nb(app, cx).width_slider_for_test();
        ("slider", slider.expect("an open slider").entity_id())
    };
    step(cx, window, |window, cx| {
        window.click("nb-width-0", cx);
        window.render_frame(cx);
        assert!(popover_open(window));
        assert_eq!(nb(app, cx).ink_presets().pen[0], 2.0);
        assert_eq!(window.find(slider_id(cx)).focused(), Some(false));
        if press_track {
            // The thumb is at the left end, so the middle is bare track.
            window.click("slider-bar-container", cx);
        }
    });
    step(cx, window, |window, cx| {
        window.render_frame(cx);
        assert!(popover_open(window));
        let size = nb(app, cx).ink_presets().pen[0];
        assert_eq!(size > 8.0, press_track, "the press set {size} px");
        let focused = window.find(slider_id(cx)).focused();
        assert_eq!(focused, Some(press_track), "the press moved the focus");
        close(window, cx);
    });
    step(cx, window, |window, cx| {
        window.render_frame(cx);
        assert!(!popover_open(window), "closed");
        window.press("ctrl-k", cx);
        assert!(
            app.read(cx).is_palette_open(),
            "Ctrl+K did nothing after the popover closed (slider pressed: {press_track})"
        );
        window.press("escape", cx);
        assert!(!app.read(cx).is_palette_open(), "nor did Escape");
    });
}

#[gpui_kit::test]
fn the_keyboard_still_works_after_escape_closes_a_width_popover_whose_slider_was_pressed(
    cx: &mut TestAppContext,
) {
    let (window, app) = mount_notebooks(cx);
    step(cx, window, open_beta);
    for press_track in [false, true] {
        keys_after_the_width_popover(cx, window, &app, press_track, |window, cx| {
            window.press("escape", cx)
        });
    }
}

#[gpui_kit::test]
fn the_keyboard_still_works_after_a_page_press_closes_a_width_popover_whose_slider_was_pressed(
    cx: &mut TestAppContext,
) {
    let (window, app) = mount_notebooks(cx);
    step(cx, window, open_beta);
    for press_track in [false, true] {
        keys_after_the_width_popover(cx, window, &app, press_track, |window, cx| {
            window.click_at("nb-page-5@1", point(px(300.0), px(400.0)), cx)
        });
    }
}

#[gpui_kit::test]
fn the_ribbon_and_its_dots_stay_put_at_every_size_and_with_the_popover_open(
    cx: &mut TestAppContext,
) {
    use cboard_desktop_gpui::notebooks_model::{InkPresets, Tool};
    let (window, app) = mount_notebooks(cx);
    step(cx, window, |window, cx| {
        open_beta(window, cx);
        let view = nb_view(&app, cx);
        let places = |window: &gpui_kit::Window| {
            [
                "nb-ribbon",
                "nb-width-0",
                "nb-width-1",
                "nb-width-2",
                "nb-undo",
                "nb-page-5@1",
            ]
            .map(|id| window.find(id).bounds())
        };
        for (tool, min, max) in [
            (Tool::Pen, 1.0, 24.0),
            (Tool::Highlighter, 4.0, 64.0),
            (Tool::Eraser, 2.0, 64.0),
        ] {
            window.click(format!("nb-tool-{}", tool.key()), cx);
            window.render_frame(cx);
            let still = places(window);
            assert_eq!(still[1].size.width, px(28.0), "{tool:?}: a fixed button");
            for (value, dot) in [(min, 4.0), (max, 18.0)] {
                let mut presets = InkPresets::default();
                for slot in 0..3 {
                    presets.set(tool, slot, value);
                }
                view.update(cx, |v, cx| v.set_ink_presets(presets, cx));
                window.render_frame(cx);
                assert_eq!(places(window), still, "{tool:?} at {value} px");
                for slot in 0..3 {
                    let got = dot_px(window, slot);
                    assert!((got - dot).abs() <= 0.75, "{tool:?} {value}: {got} px dot");
                }
                window.click("nb-width-0", cx);
                window.render_frame(cx);
                assert!(popover_open(window), "{tool:?}");
                assert_eq!(places(window), still, "{tool:?} with the popover open");
                window.press("escape", cx);
                window.render_frame(cx);
            }
        }
    });
}

/// A weak guard: the Layers rail is drawn by the canvas only, so this catches a shell that is told to
/// render the canvas again, not extra work inside the Notebooks view.
#[gpui_kit::test]
fn strokes_and_size_changes_never_draw_the_layers_rail_again(cx: &mut TestAppContext) {
    let (window, app) = mount_notebooks(cx);
    let before = step(cx, window, |window, cx| {
        open_beta(window, cx);
        app.read(cx).left_rail_render_count()
    });
    step(cx, window, |window, cx| {
        let view = nb_view(&app, cx);
        view.update(cx, |v, _| v.hold_writes_for_test());
        draw_line(window, cx, 1, 300.0);
        draw_line(window, cx, 2, 340.0);
        view.update(cx, |v, cx| {
            v.answer_write_for_test(Ok(()), cx);
            v.answer_write_for_test(Err("offline".into()), cx);
        });
        window.render_frame(cx);
    });
    step(cx, window, |window, cx| {
        window.render_frame(cx);
        assert_eq!(
            app.read(cx).left_rail_render_count(),
            before,
            "commit and rollback"
        );
        window.click("nb-width-0", cx);
        window.render_frame(cx);
        assert!(popover_open(window));
        window.click("nb-width-plus", cx);
    });
    step(cx, window, |window, cx| {
        window.render_frame(cx);
        assert_eq!(nb(&app, cx).ink_presets().pen[0], 3.0);
        assert_eq!(
            app.read(cx).left_rail_render_count(),
            before,
            "a size change"
        );
    });
}

#[gpui_kit::test]
fn notebooks_text_mode_creates_drags_saves_on_blur_and_cancels_on_escape(cx: &mut TestAppContext) {
    let (window, app) = mount_notebooks(cx);
    let block_count = |app: &Entity<CboardApp>, cx: &gpui_kit::App| {
        nb(app, cx)
            .state()
            .pages
            .iter()
            .find(|p| p.id == "6@1")
            .map_or(0, |p| p.blocks.len())
    };
    // Page 6@1 is empty; the second page of the notebook sits below the first, so it is made
    // the open one and scrolled to before pointing at it.
    step(cx, window, |window, cx| {
        open_beta(window, cx);
        window.click("nb-tool-text", cx);
        window.click("nb-page-open-6@1", cx);
        window.render_frame(cx);
    });
    finish_page_scroll(cx, window);
    step(cx, window, |window, cx| {
        window.click_at("nb-page-6@1", point(px(200.0), px(120.0)), cx);
        window.render_frame(cx);
        // Borderless: nothing frames the box except the editing outline.
        assert!(window.try_find("nb-block-draft").is_some());
        assert_eq!(block_count(&app, cx), 0, "not saved before it has text");
        window.input("Draft", cx);
        window.press("enter", cx);
    });
    step(cx, window, |window, cx| {
        window.render_frame(cx);
        assert_eq!(block_count(&app, cx), 1);
        assert!(window.try_find("nb-block-draft").is_none());
        let block = nb(&app, cx).state().pages[1].blocks[0].clone();
        assert_eq!(cboard_notes::notes::text_of(&block.spans), "Draft");
        let before = (block.x.unwrap(), block.y.unwrap());

        // Select mode: dragging the box moves it; a plain click edits it instead.
        window.click("nb-tool-select", cx);
        let id = format!("nb-block-{}", block.id);
        let from = window.find(id.clone()).bounds().center();
        window.drag(from, from + point(px(90.0), px(45.0)), cx);
        window.render_frame(cx);
        let moved = nb(&app, cx).state().block(&block.id).unwrap().clone();
        let (dx, dy) = (moved.x.unwrap() - before.0, moved.y.unwrap() - before.1);
        assert!(
            (dx - 100.0).abs() < 1.5 && (dy - 50.0).abs() < 1.5,
            "moved by {dx},{dy}"
        );
        assert!(!nb(&app, cx).is_editing_block(), "a drag is not an edit");

        // Text mode: a press puts the caret in the box at once. Escape drops the edit.
        window.click("nb-tool-text", cx);
        window.click(id.clone(), cx);
        window.render_frame(cx);
        assert!(nb(&app, cx).is_editing_block());
        window.input(" more", cx);
        window.press("escape", cx);
    });
    step(cx, window, |window, cx| {
        window.render_frame(cx);
        assert!(!nb(&app, cx).is_editing_block());
        let block = nb(&app, cx).state().pages[1].blocks[0].clone();
        assert_eq!(cboard_notes::notes::text_of(&block.spans), "Draft");

        // An empty draft leaves no box, and picking another tool saves a typed one.
        window.click_at("nb-page-6@1", point(px(250.0), px(300.0)), cx);
        window.render_frame(cx);
        window.press("escape", cx);
    });
    step(cx, window, |window, cx| {
        window.render_frame(cx);
        assert_eq!(block_count(&app, cx), 1);
        window.click_at("nb-page-6@1", point(px(250.0), px(300.0)), cx);
        window.render_frame(cx);
        window.input("Saved on tool change", cx);
        window.click("nb-tool-select", cx);
        window.render_frame(cx);
        assert_eq!(block_count(&app, cx), 2);
        // The text box can be undone away and back.
        window.click("nb-undo", cx);
        window.render_frame(cx);
        assert_eq!(block_count(&app, cx), 1);
        window.click("nb-redo", cx);
        window.render_frame(cx);
        assert_eq!(block_count(&app, cx), 2);

        // A coloured box is one undo step too, and keeps its colour.
        window.click("nb-tool-text", cx);
        window.click("nb-color-2", cx);
        window.click_at("nb-page-6@1", point(px(100.0), px(200.0)), cx);
        window.render_frame(cx);
        window.input("Red", cx);
        window.click("nb-tool-select", cx);
        window.render_frame(cx);
        assert_eq!(block_count(&app, cx), 3);
        let red = nb(&app, cx)
            .state()
            .block_colors
            .values()
            .filter(|c| c.as_str() == "#dc2626")
            .count();
        assert_eq!(red, 1);
        window.click("nb-undo", cx);
        window.render_frame(cx);
        assert_eq!(
            block_count(&app, cx),
            2,
            "colour did not make it uncapturable"
        );
    });
}

#[gpui_kit::test]
fn notebooks_select_lassos_clicks_moves_deletes_clears_and_pans(cx: &mut TestAppContext) {
    use gpui_kit::{test::TestEventExt, MouseButton};
    let (window, app) = mount_notebooks(cx);
    step(cx, window, |window, cx| {
        open_beta(window, cx);
        let card = window.find("nb-page-5@1").bounds().origin;
        let at = |x: f32, y: f32| card + point(px(x), px(y));
        // Two pen strokes, A above B, clear of the seeded stroke and text box.
        window.drag(at(300.0, 300.0), at(420.0, 300.0), cx);
        window.drag(at(300.0, 420.0), at(420.0, 420.0), cx);
        let strokes = strokes_of(&app, cx, "5@1");
        assert_eq!(strokes.len(), 3);
        let (a, b) = (strokes[1].clone(), strokes[2].clone());
        window.click("nb-tool-select", cx);
        assert!(!nb(&app, cx).has_selection());

        // A free-hand lasso around A picks it and nothing else.
        window.pointer_down(at(280.0, 270.0), MouseButton::Left, cx);
        for (x, y) in [(440.0, 270.0), (440.0, 330.0), (280.0, 330.0)] {
            window.pointer_move(at(x, y), Some(MouseButton::Left), cx);
        }
        window.pointer_up(at(280.0, 300.0), MouseButton::Left, cx);
        assert_eq!(nb(&app, cx).selected_count(), 1);

        // Dragging inside the frame moves it: 40 screen px is 44.4 page px at 0.9.
        window.pointer_down(at(360.0, 300.0), MouseButton::Left, cx);
        window.pointer_move(at(360.0, 340.0), Some(MouseButton::Left), cx);
        window.pointer_up(at(360.0, 340.0), MouseButton::Left, cx);
        let moved = strokes_of(&app, cx, "5@1");
        let a2 = moved.iter().find(|s| s.id == a.id).unwrap();
        let b2 = moved.iter().find(|s| s.id == b.id).unwrap();
        assert!((a2.y - a.y - 40.0 / 0.9).abs() < 1.0, "{} -> {}", a.y, a2.y);
        assert_eq!((b2.x, b2.y), (b.x, b.y), "B stays where it was");
        // One undo step puts it back, and drops the selection.
        window.click("nb-undo", cx);
        window.render_frame(cx);
        let back = strokes_of(&app, cx, "5@1");
        assert!((back.iter().find(|s| s.id == a.id).unwrap().y - a.y).abs() < 0.2);
        assert!(!nb(&app, cx).has_selection());

        // A click picks the stroke under it; Delete removes it; undo brings it back.
        window.pointer_down(at(360.0, 420.0), MouseButton::Left, cx);
        window.pointer_up(at(360.0, 420.0), MouseButton::Left, cx);
        assert_eq!(nb(&app, cx).selected_count(), 1);
        window.press("delete", cx);
        window.render_frame(cx);
        let left: Vec<_> = strokes_of(&app, cx, "5@1")
            .into_iter()
            .map(|s| s.id)
            .collect();
        assert_eq!(left.len(), 2);
        assert!(!left.contains(&b.id));
        assert!(!nb(&app, cx).has_selection());
        window.click("nb-undo", cx);
        window.render_frame(cx);
        assert_eq!(strokes_of(&app, cx, "5@1").len(), 3);

        // The ribbon's Delete does the same; Escape just clears the selection.
        window.pointer_down(at(360.0, 300.0), MouseButton::Left, cx);
        window.pointer_up(at(360.0, 300.0), MouseButton::Left, cx);
        assert_eq!(nb(&app, cx).selected_count(), 1);
        window.press("escape", cx);
        window.render_frame(cx);
        assert!(!nb(&app, cx).has_selection());
        assert_eq!(strokes_of(&app, cx, "5@1").len(), 3);
        window.pointer_down(at(360.0, 300.0), MouseButton::Left, cx);
        window.pointer_up(at(360.0, 300.0), MouseButton::Left, cx);
        window.click("nb-delete-selection", cx);
        window.render_frame(cx);
        assert_eq!(strokes_of(&app, cx, "5@1").len(), 2);
        window.click("nb-undo", cx);
        window.render_frame(cx);
        assert_eq!(strokes_of(&app, cx, "5@1").len(), 3);

        // Panning is Space + drag or the middle button; neither selects or moves anything.
        assert_eq!(nb(&app, cx).scroll_top(), 0.0);
        window.pointer_move(at(120.0, 300.0), None, cx);
        window.key_down("space", false, cx);
        window.drag(at(120.0, 300.0), at(120.0, 150.0), cx);
        window.key_up("space", cx);
        let panned = nb(&app, cx).scroll_top();
        assert!((panned - 150.0).abs() < 1.0, "space-dragged by {panned}");
        let pos = window.find("nb-page-scroll").bounds().center();
        window.pointer_down(pos, MouseButton::Middle, cx);
        window.pointer_move(
            pos + point(px(0.0), px(100.0)),
            Some(MouseButton::Middle),
            cx,
        );
        window.pointer_up(pos + point(px(0.0), px(100.0)), MouseButton::Middle, cx);
        let back_up = nb(&app, cx).scroll_top();
        assert!((back_up - 50.0).abs() < 1.0, "middle-dragged to {back_up}");
        assert_eq!(strokes_of(&app, cx, "5@1").len(), 3);
        assert!(!nb(&app, cx).has_selection());
    });
}

#[gpui_kit::test]
fn notebooks_text_click_beside_a_box_edits_it_and_elsewhere_starts_a_new_one(
    cx: &mut TestAppContext,
) {
    let (window, app) = mount_notebooks(cx);
    step(cx, window, |window, cx| {
        open_beta(window, cx);
        window.click("nb-tool-text", cx);
        // Choosing Text spawns nothing.
        window.render_frame(cx);
        assert!(window.try_find("nb-block-draft").is_none());
        assert!(!nb(&app, cx).is_editing_block());
        // The seeded box is at page (40, 60), 300 wide: a click 12 page px below its first line
        // (within the 24 px reach) puts the caret in it instead of starting another.
        let card = window.find("nb-page-5@1").bounds().origin;
        let near = card + point(px((40.0 + 100.0) * 0.9), px((60.0 + 32.0 + 12.0) * 0.9));
        window.click_at("nb-page-5@1", near - card, cx);
        window.render_frame(cx);
        assert!(window.try_find("nb-block-draft").is_none());
        assert!(nb(&app, cx).is_editing_block());
        window.press("escape", cx);
    });
    step(cx, window, |window, cx| {
        window.render_frame(cx);
        // Far from every box a click starts a draft.
        window.click_at("nb-page-5@1", point(px(300.0), px(500.0)), cx);
        window.render_frame(cx);
        assert!(window.try_find("nb-block-draft").is_some());
        window.press("escape", cx);
    });
    step(cx, window, |window, cx| {
        window.render_frame(cx);
        assert!(window.try_find("nb-block-draft").is_none());
        assert_eq!(
            nb(&app, cx).state().selected_page().unwrap().blocks.len(),
            1
        );
    });
}

/// Ctrl + wheel (a Windows or Linux precision touchpad's pinch) and a native pinch zoom Canvas
/// and Notebooks about the pointer; a plain wheel still scrolls the Notebooks pages.
#[gpui_kit::test]
fn ctrl_wheel_and_pinch_zoom_canvas_and_notebooks_about_the_pointer(cx: &mut TestAppContext) {
    use gpui_kit::{InputEvent as _, Modifiers, PinchEvent, ScrollDelta, ScrollEvent, TouchPhase};
    let (window, app) = mount_notebooks(cx);
    let ctrl_wheel = |position, dy: f32| {
        ScrollEvent {
            position,
            delta: ScrollDelta::Pixels(point(px(0.0), px(dy))),
            modifiers: Modifiers::control(),
            touch_phase: TouchPhase::Moved,
            source: Default::default(),
        }
        .to_platform_input()
    };
    let pinch = |position, delta: f32| {
        PinchEvent {
            position,
            delta,
            modifiers: Modifiers::default(),
            phase: TouchPhase::Moved,
        }
        .to_platform_input()
    };
    step(cx, window, |window, cx| {
        // Canvas: in with Ctrl + wheel up, back out with Ctrl + wheel down, in with a pinch.
        window.render_frame(cx);
        window.click("nav-tab-Canvas", cx);
        window.render_frame(cx);
        let pos = point(px(700.0), px(450.0));
        let z0 = app.read(cx).camera().zoom();
        window.draw(cx).clear(cx);
        let rail = app.read(cx).left_rail_render_count();
        window.dispatch_event(ctrl_wheel(pos, 120.0), cx);
        window.draw(cx).clear(cx);
        assert!(app.read(cx).camera().zoom() > z0);
        window.dispatch_event(ctrl_wheel(pos, -120.0), cx);
        window.draw(cx).clear(cx);
        assert!((app.read(cx).camera().zoom() - z0).abs() < 1e-6);
        window.dispatch_event(pinch(pos, 0.25), cx);
        window.draw(cx).clear(cx);
        let pinched = app.read(cx).camera().zoom();
        assert!((pinched / z0 - 1.25).abs() < 1e-6, "{pinched} / {z0}");
        window.dispatch_event(pinch(pos, -0.2), cx);
        window.draw(cx).clear(cx);
        assert!(app.read(cx).camera().zoom() < pinched);
        assert_eq!(
            app.read(cx).left_rail_render_count(),
            rail,
            "left rail untouched"
        );

        // Notebooks: zoom follows the pointer, the readout shows it, and the range holds.
        open_beta(window, cx);
        let scroll = window.find("nb-page-scroll").bounds();
        let pointer = scroll.center();
        let z0 = nb(&app, cx).zoom();
        window.dispatch_event(ctrl_wheel(pointer, 120.0), cx);
        window.render_frame(cx);
        let z1 = nb(&app, cx).zoom();
        assert!(z1 > z0, "{z0} -> {z1}");
        // The page point under the pointer stayed under it: from the top of the column the
        // scroll is (pointer y) * (z1 / z0 - 1), apart from the fixed page padding.
        let want = f32::from(pointer.y - scroll.origin.y) * (z1 / z0 - 1.0);
        let got = nb(&app, cx).scroll_top();
        assert!((got - want).abs() < 1.0, "scrolled {got}, wanted {want}");

        // Without Ctrl the wheel only scrolls: the zoom does not move. (Dispatching a Ctrl event
        // leaves Ctrl held in the test window, so release it.)
        gpui_kit::test::TestEventExt::change_modifiers(window, Modifiers::default(), cx);
        let before = nb(&app, cx).scroll_top();
        window.scroll(
            "nb-page-scroll",
            ScrollDelta::Pixels(point(px(0.0), px(-200.0))),
            cx,
        );
        window.render_frame(cx);
        assert_eq!(nb(&app, cx).zoom(), z1);
        assert!(nb(&app, cx).scroll_top() > before + 100.0);
        window.dispatch_event(ctrl_wheel(pointer, -400.0), cx);
        window.render_frame(cx);
        assert!(nb(&app, cx).zoom() < z0);
        window.dispatch_event(pinch(pointer, 0.2), cx);
        window.render_frame(cx);
        assert!(nb(&app, cx).zoom() > 0.0);
        for _ in 0..40 {
            window.dispatch_event(pinch(pointer, 0.5), cx);
        }
        window.render_frame(cx);
        assert!(
            (nb(&app, cx).zoom() - cboard_desktop_gpui::notebooks_model::ZOOM_MAX as f32).abs()
                < 1e-4
        );
        for _ in 0..80 {
            window.dispatch_event(pinch(pointer, -0.5), cx);
        }
        window.render_frame(cx);
        assert!(
            (nb(&app, cx).zoom() - cboard_desktop_gpui::notebooks_model::ZOOM_MIN as f32).abs()
                < 1e-4
        );

        // Fit width sizes the widest page to the pages area.
        window.click("nb-zoom-fit", cx);
        window.render_frame(cx);
        let fit = nb(&app, cx).zoom();
        assert!(
            fit >= cboard_desktop_gpui::notebooks_model::ZOOM_MIN as f32
                && fit <= cboard_desktop_gpui::notebooks_model::ZOOM_MAX as f32
        );
    });
}

#[gpui_kit::test]
fn notebooks_pages_scroll_continuously_and_the_top_bar_never_shifts(cx: &mut TestAppContext) {
    let (window, app) = mount_notebooks(cx);
    let xs = step(cx, window, |window, cx| {
        window.render_frame(cx);
        let xs = top_bar_xs(window);
        open_beta(window, cx);
        assert_top_bar_at(window, &xs, "Notebooks with the ribbon");
        assert!(window.try_find("nb-ribbon").is_some());

        // All pages are in the column, the first one open, the column at its top.
        assert!(window.try_find("nb-page-5@1").is_some());
        assert!(window.try_find("nb-page-6@1").is_some());
        assert_eq!(notebook_state(&app, cx).1.as_deref(), Some("5@1"));
        assert_eq!(nb(&app, cx).scroll_top(), 0.0);

        // The rail scrolls the column to a page, smoothly (over several frames).
        window.click("nb-page-open-6@1", cx);
        assert_eq!(notebook_state(&app, cx).1.as_deref(), Some("6@1"));
        window.render_frame(cx);
        xs
    });
    let mut seen = Vec::new();
    for _ in 0..60 {
        cx.executor()
            .advance_clock(std::time::Duration::from_millis(8));
        seen.push(step(cx, window, |window, cx| {
            window.render_frame(cx);
            nb(&app, cx).scroll_top()
        }));
    }
    step(cx, window, |window, cx| {
        let end = *seen.last().unwrap();
        assert!(end > 100.0, "scrolled to the second page: {seen:?}");
        assert!(
            seen.iter().any(|y| *y > 0.0 && *y < end),
            "it eased in: {seen:?}"
        );
        assert_eq!(notebook_state(&app, cx).1.as_deref(), Some("6@1"));

        // Scrolling by hand moves the open page back as the first page fills the view.
        window.scroll(
            "nb-page-scroll",
            gpui_kit::ScrollDelta::Pixels(point(px(0.0), px(3000.0))),
            cx,
        );
        window.render_frame(cx);
        window.render_frame(cx);
        assert_eq!(nb(&app, cx).scroll_top(), 0.0);
        assert_eq!(notebook_state(&app, cx).1.as_deref(), Some("5@1"));
        window.scroll(
            "nb-page-scroll",
            gpui_kit::ScrollDelta::Pixels(point(px(0.0), px(-3000.0))),
            cx,
        );
        window.render_frame(cx);
        window.render_frame(cx);
        assert!(nb(&app, cx).scroll_top() > 0.0);
        assert_eq!(notebook_state(&app, cx).1.as_deref(), Some("6@1"));

        // Every tool and every surface leaves the top bar where it was.
        for tool in ["highlighter", "eraser", "text", "select", "pen"] {
            window.click(format!("nb-tool-{tool}"), cx);
            window.render_frame(cx);
            assert_top_bar_at(window, &xs, tool);
        }
        for tab in [
            "nav-tab-Documents",
            "nav-tab-Graph",
            "nav-tab-Canvas",
            "nav-tab-Notebooks",
        ] {
            window.click(tab, cx);
            window.render_frame(cx);
            assert_top_bar_at(window, &xs, tab);
        }
    });
}

#[gpui_kit::test]
fn notebooks_page_strip_bottom_bar_and_keyboard_shortcuts(cx: &mut TestAppContext) {
    use cboard_desktop_gpui::notebooks_model::Tool;
    use gpui_kit::{test::TestEventExt, Modifiers};
    let (window, app) = mount_notebooks(cx);
    step(cx, window, |window, cx| {
        open_beta(window, cx);
        let xs = top_bar_xs(window);
        // The strip sits between the notebook list and the pages; collapsing it hides the
        // thumbnails and keeps only its handle, and the top bar stays put.
        let strip = window.find("nb-strip").bounds();
        let pages = window.find("nb-page-scroll").bounds();
        assert!(
            strip.right() <= pages.left() + px(1.0),
            "strip is left of the pages"
        );
        assert!(window.try_find("nb-page-open-5@1").is_some());
        window.click("nb-strip-toggle", cx);
        window.render_frame(cx);
        assert!(window.try_find("nb-page-open-5@1").is_none());
        assert!(window.find("nb-strip").bounds().size.width < strip.size.width);
        assert_top_bar_at(window, &xs, "strip collapsed");
        window.click("nb-strip-toggle", cx);
        window.render_frame(cx);
        assert!(window.try_find("nb-page-open-5@1").is_some());
        window.click("nb-page-open-6@1", cx);
        window.render_frame(cx);
        assert_eq!(notebook_state(&app, cx).1.as_deref(), Some("6@1"));

        // Page X of Y and the zoom bar live in one bar under the pages: the page in the
        // middle, the zoom at the right.
        let bar = window.find("nb-bottom-bar").bounds();
        assert!(
            bar.top() >= pages.bottom() - px(1.0),
            "bar is under the pages"
        );
        let counter = window.find("nb-page-counter").bounds();
        let zoom_in = window.find("nb-zoom-in").bounds();
        let fit = window.find("nb-zoom-fit").bounds();
        assert!(counter.right() < zoom_in.left() && zoom_in.right() <= fit.left() + px(1.0));
        assert!(fit.right() <= bar.right());

        // Tool keys act while the pointer is over the pages, and Ctrl + = / - / 0 zoom.
        window.pointer_move(window.find("nb-page-scroll").bounds().center(), None, cx);
        for (key, tool) in [
            ("l", Tool::Select),
            ("h", Tool::Highlighter),
            ("e", Tool::Eraser),
            ("t", Tool::Text),
            ("p", Tool::Pen),
        ] {
            window.press(key, cx);
            assert_eq!(nb(&app, cx).tool(), tool, "key {key}");
        }
        let z0 = nb(&app, cx).zoom();
        window.press("ctrl-=", cx);
        let z1 = nb(&app, cx).zoom();
        assert!(z1 > z0);
        window.press("ctrl--", cx);
        assert!(nb(&app, cx).zoom() < z1);
        window.press("ctrl-0", cx);
        assert!((nb(&app, cx).zoom() - 1.0).abs() < 1e-6);
        window.change_modifiers(Modifiers::default(), cx);
    });
}

#[gpui_kit::test]
fn backspace_in_another_text_field_never_deletes_the_selected_strokes(cx: &mut TestAppContext) {
    use gpui_kit::{test::TestEventExt, MouseButton};
    let (window, app) = mount_notebooks(cx);
    step(cx, window, |window, cx| {
        open_beta(window, cx);
        let card = window.find("nb-page-5@1").bounds().origin;
        let at = |x: f32, y: f32| card + point(px(x), px(y));
        window.drag(at(300.0, 300.0), at(420.0, 300.0), cx);
        let before = strokes_of(&app, cx, "5@1").len();
        window.click("nb-tool-select", cx);
        window.pointer_down(at(360.0, 300.0), MouseButton::Left, cx);
        window.pointer_up(at(360.0, 300.0), MouseButton::Left, cx);
        assert_eq!(nb(&app, cx).selected_count(), 1);

        // The command palette takes the keyboard. Moving the pointer back over the pages and
        // pressing Backspace edits the palette's text, never the strokes.
        window.press("ctrl-k", cx);
        assert!(app.read(cx).is_palette_open());
        window.pointer_move(at(360.0, 300.0), None, cx);
        window.pointer_move(at(380.0, 320.0), None, cx);
        window.press("backspace", cx);
        window.press("delete", cx);
        window.render_frame(cx);
        assert_eq!(strokes_of(&app, cx, "5@1").len(), before);
        assert_eq!(nb(&app, cx).selected_count(), 1);
        assert!(app.read(cx).is_palette_open());
    });
}

#[gpui_kit::test]
fn ctrl_digits_switch_surfaces_and_toasts_expire_or_close(cx: &mut TestAppContext) {
    use cboard_desktop_gpui::model::ToastKind;
    use gpui_kit::{test::TestEventExt, Modifiers};
    let (window, app) = mount_notebooks(cx);
    step(cx, window, |window, cx| {
        for (key, surface) in [
            ("ctrl-4", Surface::Graph),
            ("ctrl-3", Surface::Documents),
            ("ctrl-2", Surface::Notebooks),
            ("ctrl-1", Surface::Canvas),
        ] {
            window.press(key, cx);
            window.render_frame(cx);
            assert_eq!(app.read(cx).current_surface(), surface, "{key}");
        }
        window.change_modifiers(Modifiers::default(), cx);
        assert_eq!(app.read(cx).status_pill_label(), "Live");

        // Toasts stack bottom-right, close on click and expire on their own.
        app.update(cx, |a, cx| {
            a.toast(ToastKind::Success, "One", cx);
            a.toast(ToastKind::Error, "Two", cx);
        });
        window.render_frame(cx);
        assert_eq!(app.read(cx).toasts().len(), 2);
        let first = app.read(cx).toasts()[0].id;
        window.click(format!("toast-close-{first}"), cx);
        window.render_frame(cx);
        assert_eq!(app.read(cx).toasts().len(), 1);
        assert!(window.try_find(format!("toast-{first}")).is_none());
    });
    cx.executor()
        .advance_clock(std::time::Duration::from_secs(6));
    cx.run_until_parked();
    cx.update_window(window.into(), |_, _, cx| {
        assert!(app.read(cx).toasts().is_empty());
    })
    .unwrap();
}

#[gpui_kit::test]
fn share_dialog_opens_from_the_top_bar_toggles_visibility_and_closes(cx: &mut TestAppContext) {
    let (window, app) = mount_notebooks(cx);
    // The session is the project's owner, as after the session fetch.
    app.update(cx, |a, _| a.set_session_principal_for_test("u-local"));
    step(cx, window, |window, cx| {
        assert!(app.read(cx).share_state().is_none());
        window.click("share-btn", cx);
        window.render_frame(cx);
        let st = app.read(cx).share_state().expect("share open").clone();
        assert!(!st.title.is_empty());
        assert!(st.can_change, "the owner can change visibility");
        assert!(window.try_find("share-dialog").is_some());
        assert!(window.try_find("share-planned").is_some());

        // Without a server the toggle flips the local copy and the project entry together.
        let pid = st.project_id.clone();
        let visibility = |app: &Entity<CboardApp>, cx: &gpui_kit::App| {
            app.read(cx)
                .projects()
                .iter()
                .find(|p| p.id == pid)
                .map(|p| p.visibility.clone())
        };
        let before = visibility(&app, cx);
        window.click("share-visibility-toggle", cx);
        window.render_frame(cx);
        assert_ne!(app.read(cx).share_state().unwrap().public, st.public);
        assert_ne!(visibility(&app, cx), before);

        // Escape closes the dialog.
        window.press("escape", cx);
        window.render_frame(cx);
        assert!(app.read(cx).share_state().is_none());
        window.click("share-btn", cx);
        window.render_frame(cx);
        window.click("share-close", cx);
        window.render_frame(cx);
        assert!(app.read(cx).share_state().is_none());
        assert!(window.try_find("share-dialog").is_none());
    });
}

#[gpui_kit::test]
fn tool_keys_type_into_a_text_box_instead_of_switching_tools(cx: &mut TestAppContext) {
    use cboard_desktop_gpui::notebooks_model::Tool;
    let (window, app) = mount_notebooks(cx);
    step(cx, window, |window, cx| {
        open_beta(window, cx);
        window.click("nb-tool-text", cx);
        window.render_frame(cx);
        window.click("nb-block-7@1", cx);
        window.render_frame(cx);
        assert!(nb(&app, cx).is_editing_block());
        window.press("ctrl-a", cx);
        window.input("p", cx);
        window.press("p", cx);
        window.press("h", cx);
        assert_eq!(nb(&app, cx).tool(), Tool::Text);
    });
}

#[gpui_kit::test]
fn canvas_dock_sits_at_the_bottom_and_escape_returns_to_select(cx: &mut TestAppContext) {
    use cboard_desktop_gpui::scene::CanvasTool;
    let (window, app, project_id) = mount_test_app(cx);
    seed_canvas(cx, window, &app, &project_id);
    step(cx, window, |window, cx| {
        let dock = window.find("canvas-toolbar").bounds();
        let tab = window.find("nav-tab-Canvas").bounds();
        assert!(
            dock.top() > tab.bottom() + px(300.0),
            "the tool dock is at the bottom, not under the top bar"
        );
        window.click("tool-rect", cx);
        window.render_frame(cx);
        assert_eq!(app.read(cx).viewport().read(cx).tool(), CanvasTool::Rect);
        window.press("escape", cx);
        window.render_frame(cx);
        assert_eq!(app.read(cx).viewport().read(cx).tool(), CanvasTool::Select);
    });
}

fn documents_scene() -> cboard_notes::model::SceneResponse {
    serde_json::from_value(json!({"nodes": [
        {"id": "1@1", "kind": "NotebookDoc", "parent": null, "position": 0, "title": "Alpha", "meta": {"title": "Alpha", "format": "notebook"}},
        {"id": "3@1", "kind": "NotebookDoc", "parent": null, "position": 1, "title": "Spec", "meta": {"title": "Spec", "format": "document"}},
        {"id": "4@1", "kind": "SpatialCanvas", "parent": "1@1", "position": 0, "meta": {"template": "ruled"}},
        {"id": "5@1", "kind": "SpatialCanvas", "parent": "3@1", "position": 0, "meta": {"template": "doc", "w": 816, "h": 1056}},
        {"id": "6@1", "kind": "RichBlock", "parent": "5@1", "position": 0, "text": "Goals", "meta": {"block": "heading", "level": 1}},
        {"id": "7@1", "kind": "RichBlock", "parent": "5@1", "position": 1, "text": "Ship it", "meta": {"block": "paragraph"}}
    ]}))
    .unwrap()
}

#[gpui_kit::test]
fn my_documents_list_edit_continue_format_and_leave_notebooks_alone(cx: &mut TestAppContext) {
    use cboard_desktop_gpui::notebooks_model::DocBlock;
    use cboard_notes::notes::text_of;
    let (window, app, project_id) = mount_test_app(cx);
    seed_canvas(cx, window, &app, &project_id);
    cx.update_window(window.into(), |_, _, cx| {
        app.update(cx, |app, cx| {
            app.seed_notebooks_for_test(documents_scene(), cx)
        });
    })
    .unwrap();
    let docs = |app: &Entity<CboardApp>, cx: &gpui_kit::App| {
        app.read(cx).user_docs_view().unwrap().clone()
    };
    step(cx, window, |window, cx| {
        let xs = top_bar_xs(window);
        window.click("nav-tab-Documents", cx);
        window.render_frame(cx);
        window.click("docs-tab-mine", cx);
        window.render_frame(cx);
        window.render_frame(cx);
        assert_top_bar_at(window, &xs, "My documents");

        // Only typed documents are listed, with the sheet, its heading outline and format bar.
        let view = docs(&app, cx);
        let titles: Vec<String> = view
            .read(cx)
            .state()
            .list
            .iter()
            .map(|n| n.title.clone())
            .collect();
        assert_eq!(titles, ["Spec"]);
        assert!(window.try_find("doc-sheet").is_some());
        assert!(window.try_find("doc-outline-6@1").is_some());
        assert!(window.try_find("doc-style").is_some());
        assert!(
            window.try_find("nb-tool-pen").is_none(),
            "no ink tools in a document"
        );

        // Edit the paragraph, then Enter saves it and opens a new paragraph after it.
        window.click("doc-block-7@1", cx);
        window.render_frame(cx);
        assert!(view.read(cx).is_editing_block());
        window.press("home", cx);
        window.press("shift-end", cx);
        window.input("Ship it today", cx);
        window.press("enter", cx);
    });
    step(cx, window, |window, cx| {
        window.render_frame(cx);
        window.render_frame(cx);
        let view = docs(&app, cx);
        let blocks: Vec<String> = view.read(cx).state().pages[0]
            .blocks
            .iter()
            .map(|b| text_of(&b.spans))
            .collect();
        assert_eq!(blocks, ["Goals", "Ship it today", ""]);
        assert!(
            view.read(cx).is_editing_block(),
            "the new paragraph is open"
        );

        // The format bar turns the block being edited into a heading.
        window.click("doc-style", cx);
        window.render_frame(cx);
        window.render_frame(cx);
        window.click("doc-fmt-h2", cx);
        window.render_frame(cx);
        window.render_frame(cx);
        let view = docs(&app, cx);
        let last = view.read(cx).state().pages[0].blocks[2].clone();
        assert_eq!(DocBlock::of(&last), DocBlock::Heading(2));

        // + creates a typed document, and the Notebooks tab still lists only notebooks.
        window.click("nb-new", cx);
        window.render_frame(cx);
        window.render_frame(cx);
        let n = docs(&app, cx).read(cx).state().list.len();
        assert_eq!(n, 2);
        window.click("nav-tab-Notebooks", cx);
        window.render_frame(cx);
        window.render_frame(cx);
        let books = app
            .read(cx)
            .notebooks_view()
            .unwrap()
            .read(cx)
            .state()
            .list
            .len();
        assert_eq!(books, 1);
    });
}

/// Opens the seeded "Spec" document on My documents and returns its view.
fn open_spec_document(
    cx: &mut TestAppContext,
) -> (
    WindowHandle<Root>,
    Entity<CboardApp>,
    Entity<cboard_desktop_gpui::notebooks_view::NotebooksView>,
) {
    open_spec_document_with(cx, LaunchConfig::default())
}

fn open_spec_document_with(
    cx: &mut TestAppContext,
    config: LaunchConfig,
) -> (
    WindowHandle<Root>,
    Entity<CboardApp>,
    Entity<cboard_desktop_gpui::notebooks_view::NotebooksView>,
) {
    let (window, app, project_id) = mount_test_app_with_config(cx, config);
    seed_canvas(cx, window, &app, &project_id);
    cx.update_window(window.into(), |_, _, cx| {
        app.update(cx, |app, cx| {
            app.seed_notebooks_for_test(documents_scene(), cx)
        });
    })
    .unwrap();
    step(cx, window, |window, cx| {
        window.click("nav-tab-Documents", cx);
        window.render_frame(cx);
        window.click("docs-tab-mine", cx);
        window.render_frame(cx);
        window.render_frame(cx);
    });
    let view = cx
        .update_window(window.into(), |_, _, cx| {
            app.read(cx).user_docs_view().unwrap().clone()
        })
        .unwrap();
    (window, app, view)
}

#[gpui_kit::test]
fn document_marks_apply_from_the_bar_and_the_keyboard_and_survive_enter(cx: &mut TestAppContext) {
    use cboard_notes::notes::{has_mark, text_of};
    let (window, _app, view) = open_spec_document(cx);
    step(cx, window, |window, cx| {
        window.click("doc-block-7@1", cx);
        window.render_frame(cx);
        window.press("home", cx);
        window.press("shift-end", cx);
        window.input("Hello brave world", cx);
        window.press("ctrl-a", cx);
        // The bar button marks the whole selection.
        window.click("doc-mark-bold", cx);
        window.render_frame(cx);
        window.render_frame(cx);
        let b = view.read(cx).state().block("7@1").unwrap().clone();
        assert_eq!(text_of(&b.spans), "Hello brave world");
        assert!(has_mark(&b.spans, 0, 17, "bold"), "{:?}", b.spans);
        assert!(
            view.read(cx).is_editing_block(),
            "the bar keeps the block open"
        );
        assert!(window.try_find("doc-mark-bold").is_some());
        assert!(view
            .read(cx)
            .active_doc_marks(cx)
            .contains(&cboard_desktop_gpui::doc_text::Mark::Bold));
        // Ctrl+B takes it off again; Ctrl+I and Ctrl+U add theirs.
        window.press("ctrl-b", cx);
        window.render_frame(cx);
        let b = view.read(cx).state().block("7@1").unwrap().clone();
        assert!(!has_mark(&b.spans, 0, 17, "bold"));
        window.press("ctrl-i", cx);
        window.press("ctrl-u", cx);
        window.press("ctrl-shift-x", cx);
        window.press("ctrl-e", cx);
        window.render_frame(cx);
        let b = view.read(cx).state().block("7@1").unwrap().clone();
        for mark in ["italic", "underline", "strike", "code"] {
            assert!(has_mark(&b.spans, 0, 17, mark), "{mark}: {:?}", b.spans);
        }
    });
    step(cx, window, |window, cx| {
        // Enter in the middle splits the block; the tail keeps its marks.
        window.press("home", cx);
        for _ in 0..5 {
            window.press("right", cx);
        }
        window.press("enter", cx);
    });
    step(cx, window, |window, cx| {
        window.render_frame(cx);
        window.render_frame(cx);
        let blocks = view.read(cx).state().pages[0].blocks.clone();
        assert_eq!(text_of(&blocks[1].spans), "Hello");
        assert_eq!(text_of(&blocks[2].spans), " brave world");
        assert!(
            has_mark(&blocks[2].spans, 1, 12, "italic"),
            "{:?}",
            blocks[2].spans
        );
    });
}

#[gpui_kit::test]
fn a_link_needs_an_address_and_ctrl_k_opens_it_in_the_field_context(cx: &mut TestAppContext) {
    use cboard_notes::notes::has_mark;
    let (window, app, view) = open_spec_document(cx);
    step(cx, window, |window, cx| {
        window.click("doc-block-7@1", cx);
        window.render_frame(cx);
        window.press("ctrl-a", cx);
        // Ctrl+K is Link while a block is open, not the command palette.
        window.press("ctrl-k", cx);
    });
    step(cx, window, |window, cx| {
        window.render_frame(cx);
        window.render_frame(cx);
        assert!(
            !app.read(cx).is_palette_open(),
            "Ctrl+K is not the palette here"
        );
        assert!(view.read(cx).link_open(), "the address field is open");
        assert!(window.try_find("doc-link-entry").is_some());
        window.input("example.com/a", cx);
        window.press("enter", cx);
    });
    step(cx, window, |window, cx| {
        window.render_frame(cx);
        window.render_frame(cx);
        let b = view
            .read(cx)
            .state()
            .block("7@1")
            .unwrap_or_else(|| {
                panic!(
                    "{:?} {:?}",
                    view.read(cx).doc_block_texts(),
                    view.read(cx).doc_sel()
                )
            })
            .clone();
        assert!(has_mark(&b.spans, 0, 7, "link"), "{:?}", b.spans);
        assert!(window.try_find("doc-link-entry").is_none());
        assert!(view.read(cx).is_editing_block());
    });
}

#[gpui_kit::test]
fn clicking_inside_a_block_puts_the_caret_at_that_character(cx: &mut TestAppContext) {
    let (window, _app, view) = open_spec_document(cx);
    step(cx, window, |window, cx| {
        // The block reads "Ship it": a click near its left edge is not a caret at the end.
        window.click_at("doc-text-7@1", point(px(2.0), px(8.0)), cx);
    });
    step(cx, window, |window, cx| {
        window.render_frame(cx);
        window.render_frame(cx);
        assert!(view.read(cx).is_editing_block());
        let at = view.read(cx).doc_sel().head.byte;
        assert!(at < 3, "caret near the start, not the end (7): {at}");
    });
}

#[gpui_kit::test]
fn marks_and_the_caret_stay_right_after_a_cite_chip(cx: &mut TestAppContext) {
    use cboard_notes::notes::{has_mark, text_of};
    let (window, _app, view) = open_spec_document(cx);
    step(cx, window, |window, cx| {
        window.click("doc-block-7@1", cx);
        window.render_frame(cx);
        window.press("home", cx);
        window.press("shift-end", cx);
    });
    paste_text(cx, window, "See [[cite:notebook:3@1]] end");
    step(cx, window, |window, cx| {
        window.press("enter", cx);
    });
    step(cx, window, |window, cx| {
        window.render_frame(cx);
        // The chip shows the document's title, not the token.
        let b = view.read(cx).state().block("7@1").unwrap().clone();
        assert_eq!(text_of(&b.spans), "See [[cite:notebook:3@1]] end");
        window.click("doc-block-7@1", cx);
        window.render_frame(cx);
        window.render_frame(cx);
        // Select the last three letters after the chip and bold them.
        for _ in 0..3 {
            window.press("shift-left", cx);
        }
        window.click("doc-mark-bold", cx);
        window.render_frame(cx);
        window.render_frame(cx);
        let b = view.read(cx).state().block("7@1").unwrap().clone();
        let n = text_of(&b.spans).chars().count();
        assert!(has_mark(&b.spans, n - 3, n, "bold"), "{:?}", b.spans);
        assert!(!has_mark(&b.spans, 0, n - 3, "bold"), "{:?}", b.spans);
    });
}

#[gpui_kit::test]
fn the_format_bar_does_nothing_when_no_block_is_open(cx: &mut TestAppContext) {
    use cboard_notes::notes::has_mark;
    let (window, _app, view) = open_spec_document(cx);
    step(cx, window, |window, cx| {
        window.click("doc-block-7@1", cx);
        window.render_frame(cx);
        window.press("home", cx);
        window.press("shift-end", cx);
        window.input("typed then dropped", cx);
        window.press("escape", cx);
        window.render_frame(cx);
        assert!(!view.read(cx).is_editing_block());
        // The caret is away, so a mark has nothing to mark; the typed text stays as written.
        window.click("doc-mark-bold", cx);
        window.render_frame(cx);
        let b = view.read(cx).state().block("7@1").unwrap().clone();
        assert_eq!(cboard_notes::notes::text_of(&b.spans), "typed then dropped");
        assert!(!has_mark(&b.spans, 0, 7, "bold"));
    });
}

#[gpui_kit::test]
fn enter_on_an_empty_list_item_ends_the_list(cx: &mut TestAppContext) {
    use cboard_desktop_gpui::notebooks_model::DocBlock;
    let (window, _app, view) = open_spec_document(cx);
    step(cx, window, |window, cx| {
        window.click("doc-block-7@1", cx);
        window.render_frame(cx);
        window.click("doc-fmt-numbered", cx);
        window.render_frame(cx);
        window.click("doc-block-7@1", cx);
        window.render_frame(cx);
        window.press("enter", cx);
    });
    step(cx, window, |window, cx| {
        window.render_frame(cx);
        window.render_frame(cx);
        // Enter on "Ship it" adds a second numbered item; Enter on that empty one ends the list.
        let blocks = view.read(cx).state().pages[0].blocks.clone();
        assert_eq!(blocks.len(), 3);
        assert_eq!(DocBlock::of(&blocks[2]), DocBlock::Numbered);
        window.press("enter", cx);
    });
    step(cx, window, |window, cx| {
        window.render_frame(cx);
        window.render_frame(cx);
        let blocks = view.read(cx).state().pages[0].blocks.clone();
        assert_eq!(blocks.len(), 3, "no further item");
        assert_eq!(DocBlock::of(&blocks[2]), DocBlock::Paragraph);
    });
}

#[gpui_kit::test]
fn a_cite_chip_opens_its_graph_node_or_workspace_doc(cx: &mut TestAppContext) {
    use cboard_desktop_gpui::model::Surface;
    for (token, graph) in [
        ("[[cite:019a4000-0000-7000-8000-000000000013]] tail", true),
        ("[[cite:ws:docs/guide.md]] tail", false),
    ] {
        let (window, app, _view) = open_spec_document(cx);
        step(cx, window, |window, cx| {
            window.click("doc-block-7@1", cx);
            window.render_frame(cx);
            window.press("home", cx);
            window.press("shift-end", cx);
        });
        paste_text(cx, window, token);
        step(cx, window, |window, cx| window.press("enter", cx));
        step(cx, window, |window, cx| {
            window.render_frame(cx);
            window.render_frame(cx);
            // The chip is first in the block: a click near its left edge lands on it.
            window.click_at("doc-text-7@1", point(px(2.0), px(8.0)), cx);
        });
        step(cx, window, |window, cx| {
            window.render_frame(cx);
            window.render_frame(cx);
            if graph {
                assert_eq!(app.read(cx).current_surface(), Surface::Graph);
            } else {
                assert_eq!(app.read(cx).current_surface(), Surface::Documents);
                assert!(!app.read(cx).docs_mine(), "a repo doc opens in Workspace");
            }
        });
    }
}

#[gpui_kit::test]
fn workspace_docs_show_how_many_graph_nodes_cite_the_file(cx: &mut TestAppContext) {
    let (window, app, project_id) = mount_test_app(cx);
    seed_canvas(cx, window, &app, &project_id);
    step(cx, window, |window, cx| {
        let xs = top_bar_xs(window);
        window.click("nav-tab-Documents", cx);
        window.render_frame(cx);
        window.click("docs-tab-workspace", cx);
        window.render_frame(cx);
        window.render_frame(cx);
        assert_top_bar_at(window, &xs, "Workspace docs");
        app.update(cx, |a, cx| {
            a.seed_docs_for_test(
                &[("docs/a.md", "A"), ("docs/b.md", "B")],
                "docs/a.md",
                "# Alpha\nSee [B](b.md#deep).\n\n## Deep\ntext\n",
                &[("docs/a.md", 3)],
                cx,
            )
        });
        window.render_frame(cx);
        window.render_frame(cx);
        assert_eq!(app.read(cx).docs_pointer_count_for_test(cx), Some(3));
        for id in ["docs-sha", "docs-copy-path", "docs-reload-file"] {
            assert!(window.try_find(id).is_some(), "{id} in the reader bar");
        }
        assert!(window.try_find("docs-pointers").is_some(), "GRAPH POINTERS");
        assert!(
            window.try_find("docs-inbound").is_some(),
            "N nodes cite this file"
        );
        assert!(
            window.try_find("docs-heading-deep").is_some(),
            "heading ids make an outline"
        );
        assert_top_bar_at(window, &xs, "Workspace docs with pointers");
        // Another file that no node cites: zero is shown once the counts are in.
        app.update(cx, |a, cx| {
            a.seed_docs_for_test(
                &[("docs/a.md", "A"), ("docs/b.md", "B")],
                "docs/b.md",
                "# Bee\n",
                &[],
                cx,
            )
        });
        window.render_frame(cx);
        assert_eq!(
            app.read(cx).docs_open_path_for_test(cx).as_deref(),
            Some("docs/b.md")
        );
        assert!(
            window.try_find("docs-inbound").is_some(),
            "zero is shown too once counted"
        );
    });
}

#[gpui_kit::test]
fn numbered_and_task_blocks_count_and_tick(cx: &mut TestAppContext) {
    use cboard_desktop_gpui::notebooks_model::DocBlock;
    let (window, _app, view) = open_spec_document(cx);
    step(cx, window, |window, cx| {
        window.click("doc-block-7@1", cx);
        window.render_frame(cx);
        window.click("doc-fmt-numbered", cx);
        window.render_frame(cx);
        window.render_frame(cx);
        let b = view.read(cx).state().block("7@1").unwrap().clone();
        assert_eq!(DocBlock::of(&b), DocBlock::Numbered);
        assert!(window.try_find("doc-marker-7@1").is_some(), "the 1. marker");
        window.click("doc-fmt-task", cx);
        window.render_frame(cx);
        window.render_frame(cx);
        let b = view.read(cx).state().block("7@1").unwrap().clone();
        assert_eq!(DocBlock::of(&b), DocBlock::Task);
        assert!(!b.checked);
        // The box ticks on a click, without opening the block for editing.
        window.click("doc-task-7@1", cx);
        window.render_frame(cx);
        window.render_frame(cx);
        let b = view.read(cx).state().block("7@1").unwrap().clone();
        assert!(b.checked, "ticked");
        window.click("doc-task-7@1", cx);
        window.render_frame(cx);
        let b = view.read(cx).state().block("7@1").unwrap().clone();
        assert!(!b.checked, "unticked");
    });
}

#[gpui_kit::test]
fn double_bracket_opens_the_picker_and_picking_inserts_a_cite_chip(cx: &mut TestAppContext) {
    use cboard_notes::notes::text_of;
    let (window, _app, view) = open_spec_document(cx);
    step(cx, window, |window, cx| {
        window.click("doc-block-7@1", cx);
        window.render_frame(cx);
        window.press("home", cx);
        window.press("shift-end", cx);
        window.input("See ", cx);
    });
    step(cx, window, |window, cx| {
        window.input("[[", cx);
    });
    step(cx, window, |window, cx| {
        window.render_frame(cx);
        window.render_frame(cx);
        assert!(view.read(cx).picker_open(), "[[ opens the picker");
        assert!(window.try_find("doc-picker").is_some());
        let rows = view.read(cx).picker_rows();
        assert!(
            rows.iter().any(|r| r.title == "Spec"),
            "user documents are listed: {rows:?}"
        );
        // Filtering keeps the matches.
        window.input("spe", cx);
    });
    step(cx, window, |window, cx| {
        window.render_frame(cx);
        let rows = view.read(cx).picker_rows();
        assert!(
            !rows.is_empty() && rows.iter().all(|r| r.title.to_lowercase().contains("spe")),
            "{rows:?}"
        );
        window.click("doc-picker-row-0", cx);
    });
    step(cx, window, |window, cx| {
        window.render_frame(cx);
        window.render_frame(cx);
        assert!(!view.read(cx).picker_open());
        window.press("enter", cx);
    });
    step(cx, window, |window, cx| {
        window.render_frame(cx);
        window.render_frame(cx);
        let b = view.read(cx).state().block("7@1").unwrap().clone();
        let text = text_of(&b.spans);
        assert_eq!(
            text, "See [[cite:notebook:3@1]]",
            "the two brackets became one token"
        );
    });
}

#[gpui_kit::test]
fn annotate_inks_into_the_margin_and_off_restores_editing(cx: &mut TestAppContext) {
    let (window, _app, view) = open_spec_document(cx);
    step(cx, window, |window, cx| {
        assert!(window.try_find("doc-annotate").is_some());
        assert!(
            window.try_find("doc-ink-pen").is_none(),
            "no ink tools until Annotate is on"
        );
        window.click("doc-annotate", cx);
        window.render_frame(cx);
        window.render_frame(cx);
        assert!(view.read(cx).annotating());
        assert!(window.try_find("doc-ink-pen").is_some());
        // A drag over the sheet's margin draws one stroke anchored to a block.
        let sheet = window.find("doc-sheet").bounds().origin;
        let at = |x: f32, y: f32| sheet + point(px(x), px(y));
        window.drag(at(20.0, 150.0), at(60.0, 260.0), cx);
        window.render_frame(cx);
        window.render_frame(cx);
        let strokes = view.read(cx).state().pages[0].strokes.clone();
        assert_eq!(strokes.len(), 1, "one stroke");
        assert!(
            strokes[0].anchor.is_some(),
            "anchored to a block: {:?}",
            strokes[0]
        );
        // The outline counts it under its section.
        assert!(window.try_find("doc-annotate-count").is_some());
        // Typing is not possible while annotating: a click does not open a block.
        window.click("doc-block-7@1", cx);
        assert!(!view.read(cx).is_editing_block());
        // Off: editing is back at once.
        window.click("doc-annotate", cx);
        window.render_frame(cx);
        assert!(!view.read(cx).annotating());
        window.click("doc-block-7@1", cx);
        window.render_frame(cx);
        assert!(view.read(cx).is_editing_block());
        assert!(window.try_find("doc-ink-pen").is_none());
    });
}

/// Margin ink takes its own saved sizes, not those of Notebooks.
#[gpui_kit::test]
fn margin_ink_on_a_document_takes_the_saved_pen_and_eraser_sizes(cx: &mut TestAppContext) {
    let mut config = LaunchConfig::default();
    config.initial_prefs.annotate_ink_presets.pen[0] = 9.0;
    config.initial_prefs.annotate_ink_presets.eraser[0] = 30.0;
    config.initial_prefs.ink_presets.pen[0] = 3.0;
    config.initial_prefs.ink_presets.eraser[0] = 2.0;
    let (window, _app, view) = open_spec_document_with(cx, config);
    step(cx, window, |window, cx| {
        window.click("doc-annotate", cx);
        window.render_frame(cx);
        window.render_frame(cx);
        let sheet = window.find("doc-sheet").bounds().origin;
        let at = |x: f32, y: f32| sheet + point(px(x), px(y));
        window.drag(at(20.0, 200.0), at(80.0, 200.0), cx);
        window.render_frame(cx);
        let strokes = view.read(cx).state().pages[0].strokes.clone();
        assert_eq!(strokes.len(), 1, "one stroke");
        assert!(strokes[0].anchor.is_some(), "in the margin of a block");
        assert_eq!(strokes[0].stroke_width, 9.0, "the saved pen size");

        // A 9 px pen at half pressure paints 2.8 px each side, so the 30 px eraser reaches 32.8 px
        // from the line; the default 6 px one would stop at 8.8.
        window.click("doc-ink-eraser", cx);
        window.render_frame(cx);
        for (off, left) in [(40.0, 1), (25.0, 0)] {
            window.click_at("doc-sheet", point(px(50.0), px(200.0 + off)), cx);
            window.render_frame(cx);
            let strokes = &view.read(cx).state().pages[0].strokes;
            assert_eq!(strokes.len(), left, "{off} px off the line");
        }
    });
}

/// The two places that ink, each with its own sizes.
#[derive(Debug, Clone, Copy, PartialEq)]
enum InkPlace {
    Notebooks,
    Annotate,
}

impl InkPlace {
    fn other(self) -> Self {
        match self {
            Self::Notebooks => Self::Annotate,
            Self::Annotate => Self::Notebooks,
        }
    }

    /// The id prefix of its size dots; the popover they open has the same ids in both.
    fn dots(self) -> &'static str {
        match self {
            Self::Notebooks => "nb-width",
            Self::Annotate => "doc-width",
        }
    }
}

const SIZED_TOOLS: [cboard_desktop_gpui::notebooks_model::Tool; 3] = [
    cboard_desktop_gpui::notebooks_model::Tool::Pen,
    cboard_desktop_gpui::notebooks_model::Tool::Highlighter,
    cboard_desktop_gpui::notebooks_model::Tool::Eraser,
];

type InkView = Entity<cboard_desktop_gpui::notebooks_view::NotebooksView>;

/// A fresh app on the prefs saved at `path`, as a restart makes it, holding one notebook and one
/// document.
fn launch_with_saved_prefs(
    cx: &mut TestAppContext,
    path: &std::path::Path,
) -> (WindowHandle<Root>, Entity<CboardApp>) {
    let config = LaunchConfig {
        prefs_path: Some(path.to_owned()),
        initial_prefs: load_prefs(path),
        ..LaunchConfig::default()
    };
    let (window, app, project_id) = mount_test_app_with_config(cx, config);
    seed_canvas(cx, window, &app, &project_id);
    step(cx, window, |_, cx| {
        app.update(cx, |app, cx| {
            app.seed_notebooks_for_test(documents_scene(), cx)
        });
    });
    (window, app)
}

/// Switches to the place, ready to ink: the notebook "Alpha", or "Spec" with Annotate on.
fn go_to_ink(
    cx: &mut TestAppContext,
    window: WindowHandle<Root>,
    app: &Entity<CboardApp>,
    place: InkPlace,
) -> InkView {
    step(cx, window, |window, cx| match place {
        InkPlace::Notebooks => {
            window.click("nav-tab-Notebooks", cx);
            window.render_frame(cx);
            window.click("nb-open-1@1", cx);
        }
        InkPlace::Annotate => {
            window.click("nav-tab-Documents", cx);
            window.render_frame(cx);
            window.click("docs-tab-mine", cx);
        }
    });
    settle(cx, window);
    let view = step(cx, window, |window, cx| match place {
        InkPlace::Notebooks => nb_view(app, cx),
        InkPlace::Annotate => {
            let view = doc_view(app, cx);
            if !view.read(cx).annotating() {
                window.click("doc-annotate", cx);
            }
            view
        }
    });
    settle(cx, window);
    view
}

/// Saves `sizes` as a popover does: the view takes them and tells the shell.
fn save_sizes(
    cx: &mut TestAppContext,
    window: WindowHandle<Root>,
    view: &InkView,
    sizes: cboard_desktop_gpui::notebooks_model::InkPresets,
) {
    step(cx, window, |_, cx| {
        view.update(cx, |v, cx| {
            v.set_ink_presets(sizes, cx);
            cx.emit(cboard_desktop_gpui::notebooks_view::InkPresetsChanged(
                sizes,
            ));
        });
    });
    settle(cx, window);
}

/// Saves sizes in `first`, then others in the other place, and reads both again after a surface
/// switch and after a restart.
fn sizes_saved_in_one_place_never_reach_the_other(cx: &mut TestAppContext, first: InkPlace) {
    use cboard_desktop_gpui::notebooks_model::InkPresets;
    let ours = InkPresets {
        pen: [3.0, 5.0, 9.0],
        highlighter: [16.0, 32.0, 40.0],
        eraser: [4.0, 10.0, 30.0],
    };
    let theirs = InkPresets {
        pen: [1.0, 7.0, 24.0],
        highlighter: [4.0, 20.0, 64.0],
        eraser: [2.0, 17.0, 50.0],
    };
    let second = first.other();
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join(GPUI_PREFS_FILE);
    let (window, app) = launch_with_saved_prefs(cx, &path);
    let sizes =
        |cx: &mut TestAppContext, view: &InkView| view.read_with(cx, |v, _| v.ink_presets());

    let view = go_to_ink(cx, window, &app, first);
    assert_eq!(sizes(cx, &view), InkPresets::default());
    save_sizes(cx, window, &view, ours);
    let view = go_to_ink(cx, window, &app, second);
    assert_eq!(
        sizes(cx, &view),
        InkPresets::default(),
        "sizes changed in {first:?} reached {second:?}"
    );
    save_sizes(cx, window, &view, theirs);
    let view = go_to_ink(cx, window, &app, first);
    assert_eq!(sizes(cx, &view), ours, "{first:?} after a surface switch");
    let view = go_to_ink(cx, window, &app, second);
    assert_eq!(
        sizes(cx, &view),
        theirs,
        "{second:?} after a surface switch"
    );

    let (window, app) = launch_with_saved_prefs(cx, &path);
    for (place, want) in [(first, ours), (second, theirs)] {
        let view = go_to_ink(cx, window, &app, place);
        assert_eq!(sizes(cx, &view), want, "{place:?} after a restart");
    }
}

#[gpui_kit::test]
fn sizes_saved_in_notebooks_never_reach_documents_annotate(cx: &mut TestAppContext) {
    sizes_saved_in_one_place_never_reach_the_other(cx, InkPlace::Notebooks);
}

#[gpui_kit::test]
fn sizes_saved_in_documents_annotate_never_reach_notebooks(cx: &mut TestAppContext) {
    sizes_saved_in_one_place_never_reach_the_other(cx, InkPlace::Annotate);
}

/// Chooses dot `slot` of `tool` with the mouse, opens its popover and clicks - or + once.
fn step_a_size_by_hand(
    cx: &mut TestAppContext,
    window: WindowHandle<Root>,
    view: &InkView,
    place: InkPlace,
    (tool, slot, button): (
        cboard_desktop_gpui::notebooks_model::Tool,
        usize,
        &'static str,
    ),
) {
    let dot = format!("{}-{slot}", place.dots());
    step(cx, window, |window, cx| {
        // The bar of a document has no highlighter button.
        view.update(cx, |v, cx| v.set_tool(tool, cx));
        window.render_frame(cx);
        assert!(
            window.try_find(dot.clone()).is_some(),
            "{place:?} has no size dot {dot} for {tool:?}"
        );
        window.click(dot.clone(), cx);
        window.render_frame(cx);
        assert_eq!(view.read(cx).nib_choice().1, slot, "{place:?} {tool:?}");
        assert!(!popover_open(window), "the first click only chooses");
        window.click(dot.clone(), cx);
        window.render_frame(cx);
        assert!(popover_open(window), "{place:?} {tool:?}: the second opens");
        window.click(button, cx);
        window.render_frame(cx);
        window.press("escape", cx);
        window.render_frame(cx);
        assert!(!popover_open(window), "{place:?} {tool:?}: Escape closes");
    });
    settle(cx, window);
}

/// The same by hand: the chosen dot and the popover's steps, for all three tools.
fn dots_and_popover_steps_stay_in_their_place(cx: &mut TestAppContext, first: InkPlace) {
    use cboard_desktop_gpui::notebooks_model::InkPresets;
    let second = first.other();
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join(GPUI_PREFS_FILE);
    let (window, app) = launch_with_saved_prefs(cx, &path);
    let slots = |cx: &mut TestAppContext, view: &InkView| {
        step(cx, window, |_, cx| {
            SIZED_TOOLS.map(|tool| {
                view.update(cx, |v, cx| {
                    v.set_tool(tool, cx);
                    v.nib_choice().1
                })
            })
        })
    };
    // The third dot up by one in the first place, the second dot down by one in the other.
    let ours = InkPresets {
        pen: [2.0, 4.0, 9.0],
        highlighter: [12.0, 24.0, 49.0],
        eraser: [6.0, 12.0, 25.0],
    };
    let theirs = InkPresets {
        pen: [2.0, 3.0, 8.0],
        highlighter: [12.0, 23.0, 48.0],
        eraser: [6.0, 11.0, 24.0],
    };

    let view = go_to_ink(cx, window, &app, first);
    for tool in SIZED_TOOLS {
        step_a_size_by_hand(cx, window, &view, first, (tool, 2, "nb-width-plus"));
    }
    assert_eq!(view.read_with(cx, |v, _| v.ink_presets()), ours);
    assert_eq!(slots(cx, &view), [2; 3], "each tool keeps its chosen dot");

    let view = go_to_ink(cx, window, &app, second);
    assert_eq!(slots(cx, &view), [0; 3], "no dot was chosen in {second:?}");
    let got = view.read_with(cx, |v, _| v.ink_presets());
    assert_eq!(got, InkPresets::default(), "{second:?} was not touched");
    for tool in SIZED_TOOLS {
        step_a_size_by_hand(cx, window, &view, second, (tool, 1, "nb-width-minus"));
    }
    assert_eq!(view.read_with(cx, |v, _| v.ink_presets()), theirs);

    let view = go_to_ink(cx, window, &app, first);
    assert_eq!(view.read_with(cx, |v, _| v.ink_presets()), ours);
    let chosen = slots(cx, &view);
    assert!(
        !chosen.contains(&1),
        "{second:?}'s dot came over: {chosen:?}"
    );

    let (window, app) = launch_with_saved_prefs(cx, &path);
    for (place, want) in [(second, theirs), (first, ours)] {
        let view = go_to_ink(cx, window, &app, place);
        let got = view.read_with(cx, |v, _| v.ink_presets());
        assert_eq!(got, want, "{place:?} after a restart");
    }
}

#[gpui_kit::test]
fn dots_and_popover_steps_in_notebooks_leave_documents_annotate_alone(cx: &mut TestAppContext) {
    dots_and_popover_steps_stay_in_their_place(cx, InkPlace::Notebooks);
}

#[gpui_kit::test]
fn dots_and_popover_steps_in_documents_annotate_leave_notebooks_alone(cx: &mut TestAppContext) {
    dots_and_popover_steps_stay_in_their_place(cx, InkPlace::Annotate);
}

#[gpui_kit::test]
fn annotate_shows_a_size_selector_whose_popover_works_like_the_notebooks_one(
    cx: &mut TestAppContext,
) {
    use cboard_desktop_gpui::notebooks_model::InkPresets;
    let (window, _app, view) = open_spec_document(cx);
    let dots = ["doc-width-0", "doc-width-1", "doc-width-2"];
    step(cx, window, |window, cx| {
        for id in dots {
            assert!(window.try_find(id).is_none(), "{id} before Annotate is on");
        }
        window.click("doc-annotate", cx);
        window.render_frame(cx);
        window.render_frame(cx);
        for (button, tool) in [("doc-ink-pen", "pen"), ("doc-ink-eraser", "eraser")] {
            window.click(button, cx);
            window.render_frame(cx);
            // Three dots, inside the bar, that grow with their size.
            let bar = window.find("doc-bar").bounds();
            let mut widths = Vec::new();
            for (i, id) in dots.into_iter().enumerate() {
                let found = window.try_find(id);
                let b = found
                    .unwrap_or_else(|| panic!("Annotate has no size dot {id} for the {tool}"))
                    .bounds();
                assert!(
                    b.left() >= bar.left() && b.right() <= bar.right(),
                    "{id}: {b:?} in {bar:?}"
                );
                let dot = window.find(format!("doc-width-dot-{i}")).bounds();
                widths.push(f32::from(dot.size.width));
            }
            assert!(
                widths[0] < widths[1] && widths[1] < widths[2],
                "{tool}: {widths:?}"
            );
            // The right button chooses and opens; the popover hangs under its dot.
            window.right_click(dots[1], cx);
            window.render_frame(cx);
            assert!(popover_open(window), "{tool}: a right-click opens it");
            assert_eq!(view.read(cx).nib_choice().1, 1);
            let (dot, pop) = (
                window.find(dots[1]).bounds(),
                window.find("nb-width-popover").bounds(),
            );
            assert!(
                pop.top() >= dot.bottom() && pop.top() <= dot.bottom() + px(12.0),
                "{tool}: {pop:?} under {dot:?}"
            );
            assert!(
                pop.left() <= dot.right() && pop.right() >= dot.left(),
                "{tool}: {pop:?} at {dot:?}"
            );
            window.click("nb-width-plus", cx);
            window.render_frame(cx);
            // A press on the sheet only closes it.
            let before = view.read(cx).state().pages[0].strokes.len();
            window.click_at("doc-sheet", point(px(50.0), px(400.0)), cx);
            window.render_frame(cx);
            assert!(!popover_open(window), "{tool}: a press outside closes it");
            assert_eq!(view.read(cx).state().pages[0].strokes.len(), before);
        }
        assert_eq!(
            view.read(cx).ink_presets(),
            InkPresets {
                pen: [2.0, 5.0, 8.0],
                eraser: [6.0, 13.0, 24.0],
                ..InkPresets::default()
            }
        );
        // The next stroke takes the chosen size.
        window.click("doc-ink-pen", cx);
        window.render_frame(cx);
        let sheet = window.find("doc-sheet").bounds().origin;
        let at = |x: f32, y: f32| sheet + point(px(x), px(y));
        window.drag(at(20.0, 200.0), at(80.0, 200.0), cx);
        window.render_frame(cx);
        assert_eq!(view.read(cx).state().pages[0].strokes[0].stroke_width, 5.0);
        // Off: the dots go with the ink tools.
        window.click("doc-annotate", cx);
        window.render_frame(cx);
        assert!(window.try_find(dots[0]).is_none());
    });
}

/// The ink painted in one frame that starts within 2 px of `from` (a thumbnail of the same stroke
/// starts elsewhere).
fn painted_from(
    window: &mut gpui_kit::Window,
    cx: &mut gpui_kit::App,
    from: gpui_kit::Point<gpui_kit::Pixels>,
) -> Vec<cboard_desktop_gpui::notebooks_view::PaintedInk> {
    use cboard_desktop_gpui::notebooks_view::take_painted_ink_for_test;
    take_painted_ink_for_test();
    window.render_frame(cx);
    let mut painted = take_painted_ink_for_test();
    painted.retain(|s| {
        let d = s.points[0] - from;
        f32::from(d.x).abs() <= 2.0 && f32::from(d.y).abs() <= 2.0
    });
    painted
}

/// Left, top, right and bottom of the centre line.
fn extent(ink: &cboard_desktop_gpui::notebooks_view::PaintedInk) -> [f32; 4] {
    let init = [f32::MAX, f32::MAX, f32::MIN, f32::MIN];
    ink.points.iter().fold(init, |e, p| {
        let (x, y) = (f32::from(p.x), f32::from(p.y));
        [e[0].min(x), e[1].min(y), e[2].max(x), e[3].max(y)]
    })
}

/// Draws on the element `sheet` and compares what is painted while the pointer is down with what is
/// painted once it is up: before the write is answered, and after. `scale` is the zoom of the place.
fn ink_is_painted_the_same_before_and_after_the_pointer_lifts(
    cx: &mut TestAppContext,
    window: WindowHandle<Root>,
    view: &InkView,
    sheet: &'static str,
    scale: f32,
) {
    use cboard_desktop_gpui::notebooks_model::{InkPresets, Tool};
    use gpui_kit::test::TestEventExt;
    // The nib, and the width its saved stroke is painted at: a mouse presses at one half, which is
    // 5/8 of a pen's nib; a highlighter ignores the pressure.
    let nibs = [
        (Tool::Pen, 4.0, 2.5),
        (Tool::Pen, 8.0, 5.0),
        (Tool::Pen, 24.0, 15.0),
        (Tool::Highlighter, 12.0, 12.0),
        (Tool::Highlighter, 48.0, 48.0),
    ];
    let mut wrong = Vec::new();
    step(cx, window, |window, cx| {
        view.update(cx, |v, _| v.hold_writes_for_test());
        for (i, (tool, nib, width)) in nibs.into_iter().enumerate() {
            let mut sizes = InkPresets::default();
            sizes.set(tool, 0, nib);
            view.update(cx, |v, cx| {
                v.set_ink_presets(sizes, cx);
                v.set_tool(tool, cx);
            });
            window.render_frame(cx);
            let from =
                window.find(sheet).bounds().origin + point(px(30.0), px(150.0 + 60.0 * i as f32));
            let ends = [(60.0, 0.0), (90.0, 30.0)].map(|(x, y)| from + point(px(x), px(y)));
            // A line with a bend, then a tap, which is a dot.
            for (what, moves) in [("line", &ends[..]), ("tap", &[])] {
                let from = if what == "tap" {
                    from + point(px(150.0), px(0.0))
                } else {
                    from
                };
                window.pointer_move(from, None, cx);
                window.pointer_down(from, MouseButton::Left, cx);
                for to in moves {
                    window.pointer_move(*to, Some(MouseButton::Left), cx);
                }
                let live = painted_from(window, cx, from);
                window.pointer_up(*moves.last().unwrap_or(&from), MouseButton::Left, cx);
                let lifted = painted_from(window, cx, from);
                view.update(cx, |v, cx| v.answer_write_for_test(Ok(()), cx));
                let saved = painted_from(window, cx, from);

                let name = format!("{tool:?} {nib} px {what}");
                for (when, frame) in [("live", &live), ("lifted", &lifted), ("saved", &saved)] {
                    assert_eq!(frame.len(), 1, "{name}, {when}: painted once: {frame:?}");
                }
                let widths = [live[0].width, lifted[0].width, saved[0].width];
                if widths.iter().any(|w| (w - width * scale).abs() > 0.01) {
                    wrong.push(format!(
                        "{name}: painted {} px wide while the pointer is down, {} px once it is \
                         up, {} px once saved; the ink is {} px",
                        widths[0],
                        widths[1],
                        widths[2],
                        width * scale
                    ));
                }
                let places = [&live, &lifted, &saved].map(|f| extent(&f[0]));
                for place in &places[1..] {
                    if place
                        .iter()
                        .zip(places[0])
                        .any(|(a, b)| (a - b).abs() > 1.0)
                    {
                        wrong.push(format!("{name}: the line moved: {places:?}"));
                    }
                }
            }
        }
    });
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

#[gpui_kit::test]
fn margin_ink_on_a_document_is_painted_the_same_before_and_after_the_pointer_lifts(
    cx: &mut TestAppContext,
) {
    let (window, _app, view) = open_spec_document(cx);
    step(cx, window, |window, cx| {
        window.click("doc-annotate", cx);
        window.render_frame(cx);
        window.render_frame(cx);
    });
    ink_is_painted_the_same_before_and_after_the_pointer_lifts(cx, window, &view, "doc-sheet", 1.0);
}

#[gpui_kit::test]
fn notebook_ink_is_painted_the_same_before_and_after_the_pointer_lifts(cx: &mut TestAppContext) {
    let (window, app) = mount_notebooks(cx);
    let (view, zoom) = step(cx, window, |window, cx| {
        open_beta(window, cx);
        (nb_view(&app, cx), nb(&app, cx).zoom())
    });
    let page = "nb-page-5@1";
    ink_is_painted_the_same_before_and_after_the_pointer_lifts(cx, window, &view, page, zoom);
}

#[gpui_kit::test]
fn palette_creates_notebooks_and_documents_and_share_shows_the_relay(cx: &mut TestAppContext) {
    use cboard_desktop_gpui::model::{build_commands, CommandKind};
    use gpui_kit::{test::TestEventExt, Modifiers};
    let (window, app) = mount_notebooks(cx);
    step(cx, window, |window, cx| {
        // The palette offers both, with the Ctrl+Alt+N hint on the notebook.
        let cmds = build_commands(app.read(cx).projects(), true, true);
        let nb = cmds
            .iter()
            .find(|c| c.kind == CommandKind::NewNotebook)
            .unwrap();
        assert_eq!(nb.hint, "Ctrl+Alt+N");
        assert!(cmds.iter().any(|c| c.kind == CommandKind::NewDocument));

        // New Document opens My documents and adds one.
        app.update(cx, |a, cx| a.create_notes(true, None, cx));
        window.render_frame(cx);
        window.render_frame(cx);
        window.render_frame(cx);
        let docs = app
            .read(cx)
            .user_docs_view()
            .unwrap()
            .read(cx)
            .state()
            .list
            .len();
        assert_eq!(docs, 2, "the seed's one document plus the new one");

        // The user chose Workspace on the Documents tab: a new notebook leaves that alone.
        window.click("nav-tab-Documents", cx);
        window.render_frame(cx);
        window.click("docs-tab-workspace", cx);
        window.render_frame(cx);
        assert!(!app.read(cx).docs_mine());

        // Ctrl+Alt+N adds a notebook from anywhere in the project.
        window.press("ctrl-alt-n", cx);
        window.change_modifiers(Modifiers::default(), cx);
        window.render_frame(cx);
        window.render_frame(cx);
        window.render_frame(cx);
        assert_eq!(app.read(cx).current_surface(), Surface::Notebooks);
        assert!(!app.read(cx).docs_mine(), "still on Workspace");
        let books = app
            .read(cx)
            .notebooks_view()
            .unwrap()
            .read(cx)
            .state()
            .list
            .len();
        assert_eq!(books, 3);

        // Share names the relay state (without a server: not shared).
        window.click("share-btn", cx);
        window.render_frame(cx);
        assert!(window.try_find("share-relay").is_some());
    });
}

#[gpui_kit::test]
fn pages_strip_toggle_is_visible_at_the_header_and_collapses_and_restores(cx: &mut TestAppContext) {
    let (window, _app) = mount_notebooks(cx);
    step(cx, window, |window, cx| {
        open_beta(window, cx);
        // Open: 128 px wide, with the toggle right-aligned in the PAGES header.
        let strip = window.find("nb-strip").bounds();
        assert_eq!(strip.size.width, px(128.0));
        let toggle = window.find("nb-strip-toggle").bounds();
        assert!(toggle.size.width >= px(22.0) && toggle.size.height >= px(22.0));
        assert!(toggle.right() <= strip.right() && toggle.left() > strip.left() + px(64.0));
        assert!(window.try_find("nb-page-open-5@1").is_some());

        // Collapsed: a narrow handle with the expand toggle at the left edge, no thumbnails.
        window.click("nb-strip-toggle", cx);
        window.render_frame(cx);
        let handle = window.find("nb-strip").bounds();
        assert_eq!(handle.size.width, px(28.0));
        assert_eq!(handle.left(), strip.left());
        let expand = window.find("nb-strip-toggle").bounds();
        assert!(expand.left() >= handle.left() && expand.right() <= handle.right());
        assert!(window.try_find("nb-page-open-5@1").is_none());

        // Expanding restores the strip.
        window.click("nb-strip-toggle", cx);
        window.render_frame(cx);
        assert_eq!(window.find("nb-strip").bounds().size.width, px(128.0));
        assert!(window.try_find("nb-page-open-5@1").is_some());
    });
}

#[gpui_kit::test]
fn right_click_and_long_press_menus_on_notebook_rows_pages_and_canvas_rows(
    cx: &mut TestAppContext,
) {
    use gpui_kit::{test::TestEventExt, MouseButton};
    use std::time::Duration;
    let (window, app) = mount_notebooks(cx);
    let hold = |cx: &mut TestAppContext, ms: u64| {
        cx.executor().advance_clock(Duration::from_millis(ms));
        cx.run_until_parked();
    };
    let center = |window: &gpui_kit::Window, id: &str| window.find(id.to_owned()).bounds().center();

    // Notebook row: held 500 ms opens the menu; a short press selects instead.
    step(cx, window, |window, cx| {
        open_beta(window, cx);
        let at = center(window, "nb-row-1@1");
        window.pointer_move(at, None, cx);
        window.pointer_down(at, MouseButton::Left, cx);
    });
    hold(cx, 400);
    step(cx, window, |window, cx| {
        window.render_frame(cx);
        assert!(window.try_find("nb-context-menu").is_none(), "not yet");
    });
    hold(cx, 150);
    step(cx, window, |window, cx| {
        window.render_frame(cx);
        assert!(window.try_find("nb-context-menu").is_some(), "after 500 ms");
        let at = center(window, "nb-row-1@1");
        window.pointer_up(at, MouseButton::Left, cx);
        assert!(
            window.try_find("nb-context-menu").is_some(),
            "release keeps it open"
        );
        assert_eq!(
            notebook_state(&app, cx).0.as_deref(),
            Some("2@1"),
            "the release of a hold is not a click on the row"
        );
        // Delete asks first; Cancel leaves the notebook.
        window.click("nb-ctx-delete", cx);
        window.render_frame(cx);
        assert!(window.try_find("nb-delete-hint-1@1").is_some());
        window.click("nb-delete-cancel-1@1", cx);
        window.render_frame(cx);
        assert!(window.try_find("nb-delete-hint-1@1").is_none());
        assert!(window.try_find("nb-row-1@1").is_some());
    });

    // Moving or releasing early cancels the timer.
    step(cx, window, |window, cx| {
        let at = center(window, "nb-row-2@1");
        window.pointer_move(at, None, cx);
        window.pointer_down(at, MouseButton::Left, cx);
        window.pointer_move(point(at.x + px(40.0), at.y), Some(MouseButton::Left), cx);
    });
    hold(cx, 700);
    step(cx, window, |window, cx| {
        window.render_frame(cx);
        assert!(
            window.try_find("nb-context-menu").is_none(),
            "moved: a drag, not a hold"
        );
        let at = center(window, "nb-row-2@1");
        window.pointer_up(at, MouseButton::Left, cx);
        window.pointer_down(at, MouseButton::Left, cx);
        window.pointer_up(at, MouseButton::Left, cx);
    });
    hold(cx, 700);
    step(cx, window, |window, cx| {
        window.render_frame(cx);
        assert!(
            window.try_find("nb-context-menu").is_none(),
            "released early"
        );
        assert_eq!(
            notebook_state(&app, cx).0.as_deref(),
            Some("2@1"),
            "a short press still selects"
        );

        // A page thumbnail: held, then Delete is offered but not Rename.
        let at = center(window, "nb-page-row-5@1");
        window.pointer_move(at, None, cx);
        window.pointer_down(at, MouseButton::Left, cx);
    });
    hold(cx, 550);
    step(cx, window, |window, cx| {
        window.render_frame(cx);
        assert!(window.try_find("nb-context-menu").is_some());
        assert!(window.try_find("nb-ctx-rename").is_none());
        assert!(window.try_find("nb-ctx-delete").is_some());
        window.pointer_up(center(window, "nb-page-row-5@1"), MouseButton::Left, cx);
        window.press("escape", cx);
        assert!(
            window.try_find("nb-context-menu").is_none(),
            "Escape closes the menu"
        );
    });

    // Canvas rail: a page row held 500 ms opens the same menu as a right-click.
    step(cx, window, |window, cx| {
        window.click("nav-tab-Canvas", cx);
        window.render_frame(cx);
        let at = center(window, "page-page-1");
        window.pointer_move(at, None, cx);
        window.pointer_down(at, MouseButton::Left, cx);
    });
    hold(cx, 550);
    step(cx, window, |window, cx| {
        window.render_frame(cx);
        assert!(
            window.try_find("rail-context-menu").is_some(),
            "page row long-press"
        );
        assert!(window.try_find("rail-ctx-rename").is_some());
        window.pointer_up(center(window, "page-page-1"), MouseButton::Left, cx);
        window.click("rail-ctx-rename", cx);
        window.render_frame(cx);
    });
    step(cx, window, |window, cx| {
        window.render_frame(cx);
        assert!(matches!(
            app.read(cx).active_modal(),
            Some(AppModal::RenamePage { .. })
        ));
        window.press("escape", cx);

        // A layer row held 500 ms selects it and opens the menu, with Delete.
        let at = center(window, "layer-row-frame-hero");
        window.pointer_move(at, None, cx);
        window.pointer_down(at, MouseButton::Left, cx);
    });
    hold(cx, 550);
    step(cx, window, |window, cx| {
        window.render_frame(cx);
        assert!(
            window.try_find("rail-context-menu").is_some(),
            "layer row long-press"
        );
        window.pointer_up(
            center(window, "layer-row-frame-hero"),
            MouseButton::Left,
            cx,
        );
        window.click("rail-ctx-delete", cx);
        window.render_frame(cx);
        assert!(window.try_find("rail-context-menu").is_none());
    });
    step(cx, window, |window, cx| {
        window.render_frame(cx);
        assert!(
            app.read(cx).scene().unwrap().get("frame-hero").is_none(),
            "the held layer was deleted"
        );
    });
}

#[gpui_kit::test]
fn documents_open_on_my_documents_and_rows_use_the_context_menu(cx: &mut TestAppContext) {
    use gpui_kit::{test::TestEventExt, MouseButton};
    use std::time::Duration;
    let (window, app, project_id) = mount_test_app(cx);
    seed_canvas(cx, window, &app, &project_id);
    cx.update_window(window.into(), |_, _, cx| {
        app.update(cx, |app, cx| {
            app.seed_notebooks_for_test(documents_scene(), cx)
        });
    })
    .unwrap();
    step(cx, window, |window, cx| {
        // No tab click: the Documents tab starts on My documents.
        window.click("nav-tab-Documents", cx);
        window.render_frame(cx);
        window.render_frame(cx);
        assert!(app.read(cx).docs_mine());
        assert!(window.try_find("doc-sheet").is_some());
        assert!(window.try_find("nb-row-3@1").is_some());
        // No inline pencil or trash on the document row.
        assert!(window.try_find("nb-rename-3@1").is_none());
        assert!(window.try_find("nb-delete-3@1").is_none());

        // Right-click, Rename.
        window.right_click("nb-row-3@1", cx);
        window.render_frame(cx);
        window.click("nb-ctx-rename", cx);
        window.render_frame(cx);
        assert_eq!(window.find("nb-rename-input").value(), Some("Spec"));
        window.press("home", cx);
        window.press("shift-end", cx);
        window.input("Plan", cx);
        window.press("enter", cx);
    });
    step(cx, window, |window, cx| {
        window.render_frame(cx);
        let titles: Vec<String> = app
            .read(cx)
            .user_docs_view()
            .unwrap()
            .read(cx)
            .state()
            .list
            .iter()
            .map(|n| n.title.clone())
            .collect();
        assert_eq!(titles, ["Plan"]);

        // Long-press opens the menu too; Delete asks, then removes.
        let at = window.find("nb-row-3@1").bounds().center();
        window.pointer_move(at, None, cx);
        window.pointer_down(at, MouseButton::Left, cx);
    });
    cx.executor().advance_clock(Duration::from_millis(550));
    cx.run_until_parked();
    step(cx, window, |window, cx| {
        window.render_frame(cx);
        assert!(window.try_find("nb-context-menu").is_some());
        let at = window.find("nb-row-3@1").bounds().center();
        window.pointer_up(at, MouseButton::Left, cx);
        window.click("nb-ctx-delete", cx);
        window.render_frame(cx);
        assert!(window.try_find("nb-delete-hint-3@1").is_some());
        window.click("nb-delete-confirm-3@1", cx);
        window.render_frame(cx);
        window.render_frame(cx);
        assert!(window.try_find("nb-row-3@1").is_none());

        // The Workspace choice sticks while the session lasts.
        window.click("docs-tab-workspace", cx);
        window.render_frame(cx);
        window.click("nav-tab-Canvas", cx);
        window.render_frame(cx);
        window.click("nav-tab-Documents", cx);
        window.render_frame(cx);
        assert!(!app.read(cx).docs_mine());
    });
}

/// The texts of the open document's blocks, in order.
fn doc_texts(app: &Entity<CboardApp>, cx: &gpui_kit::App) -> Vec<String> {
    app.read(cx)
        .user_docs_view()
        .unwrap()
        .read(cx)
        .state()
        .pages[0]
        .blocks
        .iter()
        .map(|b| cboard_notes::notes::text_of(&b.spans))
        .collect()
}

fn doc_editing(app: &Entity<CboardApp>, cx: &gpui_kit::App) -> Option<String> {
    app.read(cx)
        .user_docs_view()
        .unwrap()
        .read(cx)
        .editing_block()
        .map(str::to_owned)
}

/// Presses a key and lets the events it raised (a split, a join) run before the next step.
fn press_and_settle(cx: &mut TestAppContext, window: WindowHandle<Root>, key: &'static str) {
    step(cx, window, |window, cx| window.press(key, cx));
    step(cx, window, |window, cx| {
        for _ in 0..3 {
            window.render_frame(cx);
        }
    });
}

fn input_and_settle(cx: &mut TestAppContext, window: WindowHandle<Root>, text: &'static str) {
    step(cx, window, |window, cx| window.input(text, cx));
    step(cx, window, |window, cx| {
        for _ in 0..3 {
            window.render_frame(cx);
        }
    });
}

#[gpui_kit::test]
fn a_document_edits_as_one_page_enter_splits_backspace_joins_and_arrows_cross_blocks(
    cx: &mut TestAppContext,
) {
    use cboard_desktop_gpui::notebooks_model::DocBlock;
    let (window, app, project_id) = mount_test_app(cx);
    seed_canvas(cx, window, &app, &project_id);
    cx.update_window(window.into(), |_, _, cx| {
        app.update(cx, |app, cx| {
            app.seed_notebooks_for_test(documents_scene(), cx)
        });
    })
    .unwrap();
    let text_of_block = |app: &Entity<CboardApp>, cx: &gpui_kit::App, id: &str| {
        app.read(cx)
            .user_docs_view()
            .unwrap()
            .read(cx)
            .state()
            .block(id)
            .map(|b| cboard_notes::notes::text_of(&b.spans))
    };
    step(cx, window, |window, cx| {
        window.click("nav-tab-Documents", cx);
        for _ in 0..3 {
            window.render_frame(cx);
        }
        // No block chrome, and the blank page below the text is the click target.
        assert!(window.try_find("doc-append").is_some());
        assert_eq!(doc_texts(&app, cx), ["Goals", "Ship it"]);
        window.click("doc-block-7@1", cx);
        for _ in 0..3 {
            window.render_frame(cx);
        }
        window.press("home", cx);
        window.press("shift-end", cx);
        window.input("Hello world", cx);
        for _ in 0..5 {
            window.press("left", cx);
        }
    });
    // Enter in the middle of a paragraph cuts it there; the tail opens with the caret first.
    press_and_settle(cx, window, "enter");
    step(cx, window, |_, cx| {
        assert_eq!(doc_texts(&app, cx), ["Goals", "Hello ", "world"]);
        assert!(doc_editing(&app, cx).is_some());
    });
    input_and_settle(cx, window, ">");
    press_and_settle(cx, window, "up");
    let above = step(cx, window, |_, cx| {
        // Up on the first line moved into the block above.
        let above = doc_editing(&app, cx).unwrap();
        assert_eq!(text_of_block(&app, cx, &above).as_deref(), Some("Hello "));
        above
    });
    press_and_settle(cx, window, "down");
    press_and_settle(cx, window, "home");
    step(cx, window, |_, cx| {
        // The ">" typed in the tail was saved when the caret left it.
        assert_eq!(doc_texts(&app, cx), ["Goals", "Hello ", ">world"]);
        assert_ne!(doc_editing(&app, cx).unwrap(), above);
        // Down put the caret at the start of the block: Backspace joins it to the one above.
    });
    press_and_settle(cx, window, "backspace");
    step(cx, window, |_, cx| {
        assert_eq!(doc_texts(&app, cx), ["Goals", "Hello >world"]);
        assert_eq!(doc_editing(&app, cx).as_deref(), Some(above.as_str()));
    });
    // The caret is at the join: typing lands there.
    input_and_settle(cx, window, "-");
    press_and_settle(cx, window, "escape");
    step(cx, window, |window, cx| {
        // Escape only puts the caret away: the "-" stays, as written.
        assert_eq!(doc_texts(&app, cx), ["Goals", "Hello ->world"]);
        // Backspace at the start of a heading makes it a paragraph, and keeps the text.
        window.click("doc-block-6@1", cx);
        for _ in 0..3 {
            window.render_frame(cx);
        }
        window.press("home", cx);
    });
    press_and_settle(cx, window, "backspace");
    step(cx, window, |_, cx| {
        let kind = {
            let v = app.read(cx).user_docs_view().unwrap().read(cx);
            DocBlock::of(v.state().block("6@1").unwrap())
        };
        assert_eq!(kind, DocBlock::Paragraph);
        assert_eq!(doc_texts(&app, cx), ["Goals", "Hello ->world"]);
        assert_eq!(doc_editing(&app, cx).as_deref(), Some("6@1"));
    });
    // At the start of the first block there is nothing to join.
    press_and_settle(cx, window, "backspace");
    step(cx, window, |window, cx| {
        assert_eq!(doc_texts(&app, cx), ["Goals", "Hello ->world"]);
        // A click in the blank space under the text continues writing in a new paragraph.
        window.click_at("doc-append", point(px(20.0), px(20.0)), cx);
    });
    step(cx, window, |window, cx| {
        for _ in 0..3 {
            window.render_frame(cx);
        }
        assert_eq!(doc_texts(&app, cx), ["Goals", "Hello ->world", ""]);
        window.input("More", cx);
    });
    press_and_settle(cx, window, "enter");
    step(cx, window, |window, cx| {
        assert_eq!(doc_texts(&app, cx), ["Goals", "Hello ->world", "More", ""]);
        // The last paragraph is empty, so a click below reuses it instead of adding another.
        window.click_at("doc-append", point(px(20.0), px(20.0)), cx);
    });
    step(cx, window, |window, cx| {
        for _ in 0..3 {
            window.render_frame(cx);
        }
        assert_eq!(doc_texts(&app, cx).len(), 4);
    });
    // Enter on an empty paragraph is a new blank paragraph, not a deletion.
    press_and_settle(cx, window, "enter");
    step(cx, window, |window, cx| {
        assert_eq!(doc_texts(&app, cx).len(), 5);
        // An empty quote goes back to a paragraph on Backspace; it is not joined upward.
        window.click("doc-style", cx);
        window.render_frame(cx);
        window.render_frame(cx);
        window.click("doc-fmt-quote", cx);
    });
    step(cx, window, |window, cx| {
        for _ in 0..3 {
            window.render_frame(cx);
        }
        let last = doc_texts(&app, cx).len() - 1;
        let id = app
            .read(cx)
            .user_docs_view()
            .unwrap()
            .read(cx)
            .state()
            .pages[0]
            .blocks[last]
            .id
            .clone();
        let kind = DocBlock::of(
            app.read(cx)
                .user_docs_view()
                .unwrap()
                .read(cx)
                .state()
                .block(&id)
                .unwrap(),
        );
        assert_eq!(kind, DocBlock::Quote);
        window.click(format!("doc-block-{id}"), cx);
    });
    press_and_settle(cx, window, "backspace");
    step(cx, window, |_, cx| {
        assert_eq!(doc_texts(&app, cx).len(), 5, "converted, not joined");
        let v = app.read(cx).user_docs_view().unwrap().read(cx);
        let last = v.state().pages[0].blocks.last().unwrap();
        assert_eq!(DocBlock::of(last), DocBlock::Paragraph);
    });
}

#[gpui_kit::test]
fn a_document_sheet_has_no_title_block_and_is_renamed_from_the_list(cx: &mut TestAppContext) {
    let (window, app, project_id) = mount_test_app(cx);
    seed_canvas(cx, window, &app, &project_id);
    cx.update_window(window.into(), |_, _, cx| {
        app.update(cx, |app, cx| {
            app.seed_notebooks_for_test(documents_scene(), cx)
        });
    })
    .unwrap();
    step(cx, window, |window, cx| {
        window.click("nav-tab-Documents", cx);
        for _ in 0..3 {
            window.render_frame(cx);
        }
        // The title is in the bar above the sheet, not repeated on it: the first block sits right
        // under the sheet's own top padding.
        assert!(window.try_find("doc-title").is_none());
        assert!(window.try_find("doc-title-row").is_none());
        let sheet = window.find("doc-sheet").bounds();
        let first = window.find("doc-block-6@1").bounds();
        let gap = first.top() - sheet.top();
        assert!(
            gap >= px(68.0) && gap < px(110.0),
            "the first block heads the sheet, under its padding and nothing else: {gap:?}"
        );
        window.right_click("nb-row-3@1", cx);
        window.render_frame(cx);
        window.click("nb-ctx-rename", cx);
        window.render_frame(cx);
        assert_eq!(window.find("nb-rename-input").value(), Some("Spec"));
        window.press("home", cx);
        window.press("shift-end", cx);
        window.input("Plan", cx);
        window.press("enter", cx);
    });
    step(cx, window, |window, cx| {
        for _ in 0..3 {
            window.render_frame(cx);
        }
        let v = app.read(cx).user_docs_view().unwrap().read(cx);
        assert_eq!(v.state().selected_notebook().unwrap().title, "Plan");
    });
}

#[gpui_kit::test]
fn the_list_block_buttons_are_icons_not_text_labels(cx: &mut TestAppContext) {
    let (window, app, project_id) = mount_test_app(cx);
    seed_canvas(cx, window, &app, &project_id);
    cx.update_window(window.into(), |_, _, cx| {
        app.update(cx, |app, cx| {
            app.seed_notebooks_for_test(documents_scene(), cx)
        });
    })
    .unwrap();
    step(cx, window, |window, cx| {
        window.click("nav-tab-Documents", cx);
        for _ in 0..3 {
            window.render_frame(cx);
        }
        // "• List", "1. List" and "Tasks" would each be 60 px or wider in the test font; an
        // icon button is as narrow as the mark buttons next to it.
        let mark = window.find("doc-mark-bold").bounds().size.width;
        for id in ["list", "numbered", "task"] {
            let w = window.find(format!("doc-fmt-{id}")).bounds().size.width;
            assert!(
                w <= mark + px(8.0),
                "doc-fmt-{id} is an icon button, not a text label: {w:?} against {mark:?}"
            );
        }
        // The other block types are in the Style menu, which shows the current one by name.
        assert!(window.find("doc-style").bounds().size.width > mark);
    });
}

// ---- Google Docs-style editing (M3c.3) ---------------------------------------------------------

fn doc_view(
    app: &Entity<CboardApp>,
    cx: &gpui_kit::App,
) -> Entity<cboard_desktop_gpui::notebooks_view::NotebooksView> {
    app.read(cx).user_docs_view().unwrap().clone()
}

fn settle(cx: &mut TestAppContext, window: WindowHandle<Root>) {
    step(cx, window, |window, cx| {
        for _ in 0..4 {
            window.render_frame(cx);
        }
    });
}

#[gpui_kit::test]
fn the_format_bar_is_one_row_with_style_and_align_menus_even_in_a_narrow_window(
    cx: &mut TestAppContext,
) {
    let (window, _app, _view) = open_spec_document(cx);
    let wide = step(cx, window, |window, cx| {
        window.render_frame(cx);
        window.render_frame(cx);
        assert!(
            window.try_find("doc-bar-row-2").is_none(),
            "one row, not two"
        );
        // Block types and alignments are menus, not rows of buttons.
        for id in [
            "doc-fmt-h1",
            "doc-fmt-quote",
            "doc-align-left",
            "doc-align-justify",
        ] {
            assert!(window.try_find(id).is_none(), "{id} belongs in a menu");
        }
        for id in [
            "doc-undo",
            "doc-redo",
            "doc-style",
            "doc-font",
            "doc-size-down",
            "doc-size-up",
            "doc-mark-bold",
            "doc-mark-italic",
            "doc-mark-underline",
            "doc-mark-strike",
            "doc-mark-code",
            "doc-mark-link",
            "doc-text-color",
            "doc-highlight",
            "doc-align",
            "doc-fmt-list",
            "doc-fmt-numbered",
            "doc-fmt-task",
            "doc-indent",
            "doc-outdent",
            "doc-divider",
            "doc-find-open",
            "doc-annotate",
        ] {
            assert!(window.try_find(id).is_some(), "{id} is on the bar");
        }
        let row = window.find("doc-bar-row-1").bounds();
        let undo = window.find("doc-undo").bounds();
        let annotate = window.find("doc-annotate").bounds();
        assert_eq!(undo.origin.y, annotate.origin.y, "everything on one line");
        (window.find("doc-bar").bounds().size.height, row.size.height)
    });
    assert!(
        wide.0 <= px(40.0),
        "the bar is one 38 px row and its rule: {:?}",
        wide.0
    );
    // A narrower window keeps the bar one row high: what does not fit moves to the "more" menu.
    assert!(
        window_has(cx, window, "doc-fmt-list"),
        "all of it fits a wide window"
    );
    assert!(!window_has(cx, window, "doc-more"));
    cx.simulate_window_resize(window.into(), gpui_kit::size(px(1100.0), px(700.0)));
    settle(cx, window);
    step(cx, window, |window, cx| {
        assert!(window.try_find("doc-bar-row-2").is_none());
        assert_eq!(
            window.find("doc-bar").bounds().size.height,
            wide.0,
            "the bar grew"
        );
        let undo = window.find("doc-undo").bounds();
        let annotate = window.find("doc-annotate").bounds();
        assert_eq!(
            undo.origin.y, annotate.origin.y,
            "wrapped onto a second line"
        );
        assert!(
            window.try_find("doc-more").is_some(),
            "the overflow has a menu"
        );
        assert!(
            window.try_find("doc-fmt-list").is_none(),
            "the list buttons moved to it"
        );
        window.click("doc-more", cx);
    });
    settle(cx, window);
    step(cx, window, |window, _| {
        for id in [
            "doc-fmt-list",
            "doc-fmt-numbered",
            "doc-fmt-task",
            "doc-indent",
            "doc-outdent",
            "doc-clear-format",
            "doc-divider",
        ] {
            assert!(window.try_find(id).is_some(), "{id} is in the more menu");
        }
        // The menu holds a row of buttons, one line high.
        let a = window.find("doc-fmt-list").bounds().origin.y;
        let b = window.find("doc-divider").bounds().origin.y;
        assert_eq!(a, b);
    });
    click_and_settle(cx, window, "doc-fmt-task");
    cx.simulate_window_resize(window.into(), gpui_kit::size(px(1280.0), px(820.0)));
    settle(cx, window);
    // The style menu names the block and sets it; the align menu does likewise.
    pick_menu(cx, window, "doc-style", "doc-fmt-quote");
    pick_menu(cx, window, "doc-align", "doc-align-center");
}

fn window_has(cx: &mut TestAppContext, window: WindowHandle<Root>, id: &'static str) -> bool {
    step(cx, window, |window, _| window.try_find(id).is_some())
}

fn field_text(
    view: &Entity<cboard_desktop_gpui::notebooks_view::NotebooksView>,
    cx: &mut TestAppContext,
    window: WindowHandle<Root>,
) -> String {
    cx.update_window(window.into(), |_, _, cx| {
        let v = view.read(cx);
        v.doc_block_texts()[v.doc_sel().head.block].clone()
    })
    .unwrap()
}

/// Puts text in the clipboard and pastes it, as typing "[[" would open the picker.
fn paste_text(cx: &mut TestAppContext, window: WindowHandle<Root>, text: &str) {
    cx.update_window(window.into(), |_, _, cx| {
        cx.write_to_clipboard(gpui_kit::ClipboardItem::new_string(text.to_owned()))
    })
    .unwrap();
    step(cx, window, |window, cx| window.press("ctrl-v", cx));
}

fn type_by_character(cx: &mut TestAppContext, window: WindowHandle<Root>, text: &str) {
    for ch in text.chars() {
        step(cx, window, |window, cx| window.input(&ch.to_string(), cx));
    }
}

#[gpui_kit::test]
fn ctrl_z_takes_back_typing_a_word_or_a_pause_at_a_time_not_the_whole_line(
    cx: &mut TestAppContext,
) {
    let (window, _app, view) = open_spec_document(cx);
    step(cx, window, |window, cx| {
        window.click("doc-block-7@1", cx);
        window.render_frame(cx);
        window.press("ctrl-a", cx);
    });
    type_by_character(cx, window, "one two three");
    assert_eq!(field_text(&view, cx, window), "one two three");
    step(cx, window, |window, cx| window.press("ctrl-z", cx));
    settle(cx, window);
    assert_eq!(
        field_text(&view, cx, window),
        "one two ",
        "the last word only"
    );
    step(cx, window, |window, cx| window.press("ctrl-z", cx));
    settle(cx, window);
    assert_eq!(field_text(&view, cx, window), "one ", "then the one before");
    // Redo puts a word back.
    step(cx, window, |window, cx| window.press("ctrl-y", cx));
    settle(cx, window);
    assert_eq!(field_text(&view, cx, window), "one two ");
    // A pause in typing is a step of its own, even inside a word.
    type_by_character(cx, window, "fo");
    cx.executor()
        .advance_clock(cboard_desktop_gpui::doc_editor::UNDO_PAUSE);
    type_by_character(cx, window, "ur");
    step(cx, window, |window, cx| window.press("ctrl-z", cx));
    settle(cx, window);
    assert_eq!(
        field_text(&view, cx, window),
        "one two fo",
        "the typing after the pause"
    );
}

#[gpui_kit::test]
fn ctrl_z_after_enter_takes_the_line_back_then_the_typed_words_one_at_a_time(
    cx: &mut TestAppContext,
) {
    let (window, app, view) = open_spec_document(cx);
    step(cx, window, |window, cx| {
        window.click("doc-block-7@1", cx);
        window.render_frame(cx);
        window.press("end", cx);
    });
    type_by_character(cx, window, " is new here");
    assert_eq!(field_text(&view, cx, window), "Ship it is new here");
    step(cx, window, |window, cx| window.press("enter", cx));
    settle(cx, window);
    let texts = cx
        .update_window(window.into(), |_, _, cx| doc_texts(&app, cx))
        .unwrap();
    assert_eq!(texts, ["Goals", "Ship it is new here", ""]);
    // The new line goes first and the text stays; then the words go from the end, one per press.
    for expect in [
        "Ship it is new here",
        "Ship it is new ",
        "Ship it is ",
        "Ship it",
    ] {
        step(cx, window, |window, cx| window.press("ctrl-z", cx));
        settle(cx, window);
        let texts = cx
            .update_window(window.into(), |_, _, cx| doc_texts(&app, cx))
            .unwrap();
        assert_eq!(texts.get(1).map(String::as_str), Some(expect), "{texts:?}");
    }
}

#[gpui_kit::test]
fn a_selected_document_ignores_keys_meant_for_other_fields_and_ends_with_the_context(
    cx: &mut TestAppContext,
) {
    let (window, app, view) = open_spec_document(cx);
    let is_all = |cx: &mut TestAppContext| {
        cx.update_window(window.into(), |_, _, cx| view.read(cx).doc_all())
            .unwrap()
    };
    let select = |cx: &mut TestAppContext| {
        step(cx, window, |window, cx| {
            window.click("doc-block-7@1", cx);
            window.render_frame(cx);
            window.press("ctrl-a", cx);
            window.press("ctrl-a", cx);
        });
        settle(cx, window);
    };
    // Ctrl+F opens Find and ends the selection: typing there cannot reach the document.
    select(cx);
    assert!(is_all(cx));
    step(cx, window, |window, cx| window.press("ctrl-f", cx));
    settle(cx, window);
    step(cx, window, |window, cx| {
        window.press("s", cx);
        window.press("backspace", cx);
    });
    let texts = cx
        .update_window(window.into(), |_, _, cx| doc_texts(&app, cx))
        .unwrap();
    assert_eq!(
        texts,
        ["Goals", "Ship it"],
        "nothing typed in Find reached the document"
    );
    step(cx, window, |window, cx| window.press("escape", cx));
    // A click on the sheet ends it too, and so does moving to another page or document.
    select(cx);
    step(cx, window, |window, cx| window.click("doc-append", cx));
    settle(cx, window);
    assert!(!is_all(cx), "a click ended the selection");
    let texts = cx
        .update_window(window.into(), |_, _, cx| doc_texts(&app, cx))
        .unwrap();
    // Nothing was deleted or typed over; the click on the empty sheet added a line.
    assert_eq!(texts, ["Goals", "Ship it", ""]);
}

#[gpui_kit::test]
fn ctrl_a_twice_selects_the_document_so_marks_copy_delete_and_typing_apply_to_all_of_it(
    cx: &mut TestAppContext,
) {
    use cboard_notes::notes::has_mark;
    let (window, app, view) = open_spec_document(cx);
    let all_marked = |cx: &mut TestAppContext, key: &'static str| {
        cx.update_window(window.into(), |_, _, cx| {
            view.read(cx).state().pages[0].blocks.iter().all(|b| {
                has_mark(
                    &b.spans,
                    0,
                    cboard_notes::notes::text_of(&b.spans).chars().count(),
                    key,
                )
            })
        })
        .unwrap()
    };
    let is_all = |cx: &mut TestAppContext| {
        cx.update_window(window.into(), |_, _, cx| view.read(cx).doc_all())
            .unwrap()
    };
    step(cx, window, |window, cx| {
        window.click("doc-block-7@1", cx);
        window.render_frame(cx);
        window.press("ctrl-a", cx);
    });
    settle(cx, window);
    assert!(is_all(cx), "the first Ctrl+A selects every block");
    step(cx, window, |window, cx| window.press("ctrl-a", cx));
    settle(cx, window);
    assert!(is_all(cx), "and a second keeps it so");
    // Bold from the keyboard: on for both blocks, then off for both.
    step(cx, window, |window, cx| window.press("ctrl-b", cx));
    settle(cx, window);
    assert!(all_marked(cx, "bold"), "bold on every block");
    step(cx, window, |window, cx| window.press("ctrl-b", cx));
    settle(cx, window);
    assert!(!all_marked(cx, "bold") && !all_marked(cx, "italic"));
    // A colour from the bar, one write.
    click_and_settle(cx, window, "doc-text-color");
    click_and_settle(cx, window, "doc-text-color-2");
    assert!(all_marked(cx, "color"), "the colour is on every block");
    assert!(is_all(cx), "the bar keeps the selection");
    // Copy puts every block on the clipboard, one per line.
    step(cx, window, |window, cx| window.press("ctrl-c", cx));
    let copied = cx
        .update_window(window.into(), |_, _, cx| {
            cx.read_from_clipboard().and_then(|c| c.text())
        })
        .unwrap();
    assert_eq!(copied.as_deref(), Some("Goals\nShip it"));
    // Delete leaves one empty block with the caret in it, and one Ctrl+Z gives it all back.
    step(cx, window, |window, cx| window.press("backspace", cx));
    settle(cx, window);
    let texts = cx
        .update_window(window.into(), |_, _, cx| doc_texts(&app, cx))
        .unwrap();
    assert_eq!(texts, [""], "the whole document is gone");
    assert!(!is_all(cx));
    step(cx, window, |window, cx| window.press("ctrl-z", cx));
    settle(cx, window);
    let texts = cx
        .update_window(window.into(), |_, _, cx| doc_texts(&app, cx))
        .unwrap();
    assert_eq!(
        texts,
        ["Goals", "Ship it"],
        "one step takes the delete back"
    );
    // Typing over a selected document replaces it.
    let second = cx
        .update_window(window.into(), |_, _, cx| {
            view.read(cx).state().pages[0].blocks[1].id.clone()
        })
        .unwrap();
    step(cx, window, |window, cx| {
        window.click(format!("doc-block-{second}"), cx);
        window.render_frame(cx);
        window.press("ctrl-a", cx);
        window.press("ctrl-a", cx);
    });
    settle(cx, window);
    assert!(is_all(cx));
    step(cx, window, |window, cx| window.press("q", cx));
    settle(cx, window);
    let texts = cx
        .update_window(window.into(), |_, _, cx| doc_texts(&app, cx))
        .unwrap();
    assert_eq!(texts, ["q"]);
    // Escape puts the caret away and ends the selection.
    step(cx, window, |window, cx| window.press("ctrl-a", cx));
    settle(cx, window);
    step(cx, window, |window, cx| window.press("escape", cx));
    settle(cx, window);
    assert!(!is_all(cx));
}

/// Opens a menu of the format bar and picks one of its items.
fn pick_menu(
    cx: &mut TestAppContext,
    window: WindowHandle<Root>,
    menu: &'static str,
    item: &'static str,
) {
    click_and_settle(cx, window, menu);
    click_and_settle(cx, window, item);
}

fn click_and_settle(cx: &mut TestAppContext, window: WindowHandle<Root>, id: &'static str) {
    step(cx, window, |window, cx| window.click(id, cx));
    settle(cx, window);
}

#[gpui_kit::test]
fn the_text_stays_where_it_was_drawn_when_the_caret_arrives_and_when_enter_adds_a_line(
    cx: &mut TestAppContext,
) {
    use cboard_desktop_gpui::doc_editor::Pos;
    let (window, _app, view) = open_spec_document(cx);
    let drawn = step(cx, window, |window, cx| {
        window.render_frame(cx);
        let b = window.find("doc-text-7@1").bounds();
        let other = window.find("doc-text-6@1").bounds();
        (b.origin, other.origin)
    });
    step(cx, window, |window, cx| {
        window.click("doc-block-7@1", cx);
        window.render_frame(cx);
    });
    settle(cx, window);
    // The caret is drawn from the text's own layout: the text did not move when it arrived.
    let (now, caret) = step(cx, window, |window, cx| {
        (
            window.find("doc-text-7@1").bounds().origin,
            view.read(cx).doc_caret_point().expect("a caret is drawn"),
        )
    });
    assert_eq!(now, drawn.0, "text moved when the caret arrived");
    assert_eq!(caret.y, drawn.0.y, "caret is on the first line");
    // Typing and Enter leave the next line in the same column as every other line.
    step(cx, window, |window, cx| {
        window.press("home", cx);
        window.press("shift-end", cx);
        window.input("Typed line", cx);
        window.press("enter", cx);
    });
    settle(cx, window);
    let (next, column) = step(cx, window, |window, cx| {
        let v = view.read(cx);
        assert_eq!(v.doc_sel().head, Pos::new(2, 0));
        let next = v.doc_point_of(Pos::new(2, 0)).expect("new line laid out");
        (next, window.find("doc-text-6@1").bounds().origin.x)
    });
    assert_eq!(next.x, column, "the new line is not in the text column");
    assert_eq!(drawn.1.x, column);
}

#[gpui_kit::test]
fn undo_and_redo_take_back_text_splits_formats_alignment_and_indent_step_by_step(
    cx: &mut TestAppContext,
) {
    use cboard_desktop_gpui::notebooks_model::DocBlock;
    use cboard_notes::notes::{text_of, Align};
    let (window, app, _view) = open_spec_document(cx);
    step(cx, window, |window, cx| {
        let v = doc_view(&app, cx);
        assert!(!v.read(cx).can_undo(), "nothing to undo yet");
        assert!(window.try_find("doc-undo").is_some() && window.try_find("doc-redo").is_some());
        window.click("doc-block-7@1", cx);
        window.render_frame(cx);
        window.press("home", cx);
        window.press("shift-end", cx);
    });
    paste_text(cx, window, "Ship it today");
    step(cx, window, |window, cx| window.press("enter", cx));
    settle(cx, window);
    // Each of these is one step: the new paragraph becomes a heading, centred, indented.
    pick_menu(cx, window, "doc-style", "doc-fmt-h2");
    pick_menu(cx, window, "doc-align", "doc-align-center");
    click_and_settle(cx, window, "doc-indent");
    let (v, last) = cx
        .update_window(window.into(), |_, _, cx| {
            let v = doc_view(&app, cx);
            let last = v.read(cx).state().pages[0].blocks[2].clone();
            (v, last)
        })
        .unwrap();
    assert_eq!(DocBlock::of(&last), DocBlock::Heading(2));
    assert_eq!((last.look.align, last.look.indent), (Align::Center, 1));

    let look = |cx: &mut TestAppContext| {
        cx.update_window(window.into(), |_, _, cx| {
            let b = v.read(cx).state().pages[0].blocks.clone();
            let l = b.get(2).cloned();
            (
                b.len(),
                l.map(|l| (DocBlock::of(&l), l.look.align, l.look.indent)),
            )
        })
        .unwrap()
    };
    click_and_settle(cx, window, "doc-undo");
    assert_eq!(
        look(cx).1,
        Some((DocBlock::Heading(2), Align::Center, 0)),
        "indent undone"
    );
    click_and_settle(cx, window, "doc-undo");
    assert_eq!(
        look(cx).1,
        Some((DocBlock::Heading(2), Align::Left, 0)),
        "alignment undone"
    );
    click_and_settle(cx, window, "doc-undo");
    assert_eq!(
        look(cx).1,
        Some((DocBlock::Paragraph, Align::Left, 0)),
        "format undone"
    );
    // The split and the text typed before it are two steps: the line goes first, the text stays.
    click_and_settle(cx, window, "doc-undo");
    let texts = cx
        .update_window(window.into(), |_, _, cx| doc_texts(&app, cx))
        .unwrap();
    assert_eq!(
        texts,
        ["Goals", "Ship it today"],
        "the split is taken back alone"
    );
    click_and_settle(cx, window, "doc-undo");
    let texts = cx
        .update_window(window.into(), |_, _, cx| doc_texts(&app, cx))
        .unwrap();
    assert_eq!(texts, ["Goals", "Ship it"], "then the typing");
    // Redo brings them back in order, from the button and from the keyboard.
    click_and_settle(cx, window, "doc-redo");
    let texts = cx
        .update_window(window.into(), |_, _, cx| doc_texts(&app, cx))
        .unwrap();
    assert_eq!(texts, ["Goals", "Ship it today"]);
    click_and_settle(cx, window, "doc-redo");
    let texts = cx
        .update_window(window.into(), |_, _, cx| doc_texts(&app, cx))
        .unwrap();
    assert_eq!(texts, ["Goals", "Ship it today", ""]);
    step(cx, window, |window, cx| window.press("ctrl-y", cx));
    settle(cx, window);
    assert_eq!(look(cx).1, Some((DocBlock::Heading(2), Align::Left, 0)));
    step(cx, window, |window, cx| window.press("ctrl-z", cx));
    settle(cx, window);
    assert_eq!(look(cx).1, Some((DocBlock::Paragraph, Align::Left, 0)));
    step(cx, window, |window, cx| window.press("ctrl-shift-z", cx));
    settle(cx, window);
    assert_eq!(look(cx).1, Some((DocBlock::Heading(2), Align::Left, 0)));
    let texts = cx
        .update_window(window.into(), |_, _, cx| doc_texts(&app, cx))
        .unwrap();
    assert_eq!(
        text_of(&[cboard_core::notes::Span::plain(&texts[1])]),
        "Ship it today"
    );
}

#[gpui_kit::test]
fn text_and_highlight_colours_apply_to_the_selection_draw_in_place_and_clear(
    cx: &mut TestAppContext,
) {
    use cboard_notes::notes::text_of;
    let (window, _app, view) = open_spec_document(cx);
    step(cx, window, |window, cx| {
        window.click("doc-block-7@1", cx);
        window.render_frame(cx);
        window.press("home", cx);
        window.press("shift-end", cx);
        window.input("Hello brave world", cx);
        window.press("home", cx);
        for _ in 0..6 {
            window.press("right", cx);
        }
        for _ in 0..5 {
            window.press("shift-right", cx);
        }
        // Colours need a selection: the palette opens under its button.
        window.click("doc-text-color", cx);
    });
    settle(cx, window);
    step(cx, window, |window, cx| {
        assert!(window.try_find("doc-text-color-menu").is_some());
        window.click("doc-text-color-2", cx); // #dc2626
    });
    settle(cx, window);
    step(cx, window, |window, cx| {
        let b = view.read(cx).state().block("7@1").unwrap().clone();
        assert_eq!(text_of(&b.spans), "Hello brave world");
        let red: Vec<&str> = b
            .spans
            .iter()
            .filter(|s| s.marks.get("color").and_then(|v| v.as_str()) == Some("#dc2626"))
            .map(|s| s.text.as_str())
            .collect();
        assert_eq!(red, ["brave"], "{:?}", b.spans);
        assert!(
            window.try_find("doc-text-color-menu").is_none(),
            "the palette closes"
        );
        assert!(
            view.read(cx).is_editing_block(),
            "the bar keeps the block open"
        );
        window.click("doc-highlight", cx);
    });
    settle(cx, window);
    step(cx, window, |window, cx| window.click("doc-highlight-0", cx));
    settle(cx, window);
    step(cx, window, |_, cx| {
        let b = view.read(cx).state().block("7@1").unwrap().clone();
        let both = b.spans.iter().find(|s| s.text == "brave").unwrap();
        assert_eq!(
            both.marks.get("highlight").and_then(|v| v.as_str()),
            Some("#fef08a")
        );
        assert_eq!(
            both.marks.get("color").and_then(|v| v.as_str()),
            Some("#dc2626")
        );
        // The swatch under the button shows the colour of the selection.
        assert_eq!(view.read(cx).active_doc_marks(cx).len(), 0);
    });
    // Clear formatting strips both marks from the selection and resets the block.
    click_and_settle(cx, window, "doc-clear-format");
    step(cx, window, |window, cx| {
        let b = view.read(cx).state().block("7@1").unwrap().clone();
        assert!(
            b.spans.iter().all(|s| s.marks.is_empty()),
            "no mark left: {:?}",
            b.spans
        );
        // Unfocused, a coloured block still draws as text with its colours.
        window.press("escape", cx);
    });
    settle(cx, window);
    step(cx, window, |window, _| {
        assert!(window.try_find("doc-text-7@1").is_some());
    });
}

#[gpui_kit::test]
fn alignment_shortcuts_and_buttons_and_tab_nesting_in_lists(cx: &mut TestAppContext) {
    use cboard_desktop_gpui::notebooks_model::DocBlock;
    use cboard_notes::notes::Align;
    let (window, _app, view) = open_spec_document(cx);
    step(cx, window, |window, cx| {
        window.click("doc-block-7@1", cx);
        window.render_frame(cx);
    });
    for (key, want) in [
        ("ctrl-shift-e", Align::Center),
        ("ctrl-shift-r", Align::Right),
        ("ctrl-shift-j", Align::Justify),
        ("ctrl-shift-l", Align::Left),
    ] {
        step(cx, window, |window, cx| window.press(key, cx));
        settle(cx, window);
        let got = cx
            .update_window(window.into(), |_, _, cx| {
                (
                    view.read(cx).state().block("7@1").unwrap().look.align,
                    view.read(cx).is_editing_block(),
                )
            })
            .unwrap();
        assert_eq!(got, (want, true), "{key} keeps the block open");
    }
    pick_menu(cx, window, "doc-align", "doc-align-right");
    let right = cx
        .update_window(window.into(), |_, _, cx| {
            view.read(cx).state().block("7@1").unwrap().look.align
        })
        .unwrap();
    assert_eq!(right, Align::Right);

    // Tab and Shift+Tab indent a paragraph, and nest a numbered list under its parent.
    step(cx, window, |window, cx| window.press("tab", cx));
    settle(cx, window);
    let indent = |cx: &mut TestAppContext| {
        cx.update_window(window.into(), |_, _, cx| {
            view.read(cx).state().block("7@1").unwrap().look.indent
        })
        .unwrap()
    };
    assert_eq!(indent(cx), 1);
    step(cx, window, |window, cx| window.press("tab", cx));
    settle(cx, window);
    assert_eq!(indent(cx), 2);
    step(cx, window, |window, cx| window.press("shift-tab", cx));
    settle(cx, window);
    assert_eq!(indent(cx), 1);
    click_and_settle(cx, window, "doc-outdent");
    assert_eq!(indent(cx), 0);
    click_and_settle(cx, window, "doc-outdent");
    assert_eq!(indent(cx), 0, "never below zero");

    // Two numbered items: the second, tabbed in, counts a, b. under the first.
    click_and_settle(cx, window, "doc-fmt-numbered");
    step(cx, window, |window, cx| {
        window.click("doc-block-7@1", cx);
        window.render_frame(cx);
        window.press("end", cx);
        window.press("enter", cx);
    });
    settle(cx, window);
    step(cx, window, |window, cx| window.input("child", cx));
    step(cx, window, |window, cx| window.press("tab", cx));
    settle(cx, window);
    step(cx, window, |window, cx| {
        let blocks = view.read(cx).state().pages[0].blocks.clone();
        assert_eq!(DocBlock::of(&blocks[2]), DocBlock::Numbered);
        assert_eq!(blocks[2].look.indent, 1);
        let marker = |id: &str, window: &mut gpui_kit::Window| {
            window.try_find(format!("doc-marker-{id}")).is_some()
        };
        assert!(marker("7@1", window) && marker(&blocks[2].id, window));
    });
}

#[gpui_kit::test]
fn find_and_replace_highlights_counts_steps_replaces_one_or_all_and_closes_on_escape(
    cx: &mut TestAppContext,
) {
    let (window, app, view) = open_spec_document(cx);
    // "Ship it ship it" gives two hits of "ship" in one block next to "Goals".
    step(cx, window, |window, cx| {
        window.click("doc-block-7@1", cx);
        window.render_frame(cx);
        window.press("home", cx);
        window.press("shift-end", cx);
        window.input("Ship it, ship it, ship", cx);
        window.press("ctrl-f", cx);
    });
    settle(cx, window);
    step(cx, window, |window, cx| {
        assert!(view.read(cx).find_open(), "Ctrl+F in a block opens Find");
        assert!(window.try_find("doc-find").is_some());
        window.input("ship", cx);
    });
    settle(cx, window);
    step(cx, window, |window, cx| {
        assert_eq!(view.read(cx).find_counts(cx), (3, 0));
        window.press("enter", cx);
    });
    settle(cx, window);
    step(cx, window, |window, cx| {
        assert_eq!(view.read(cx).find_counts(cx), (3, 1), "Enter is next");
        window.press("shift-enter", cx);
        window.press("shift-enter", cx);
    });
    settle(cx, window);
    step(cx, window, |window, cx| {
        assert_eq!(
            view.read(cx).find_counts(cx),
            (3, 2),
            "Shift+Enter is previous, wrapping"
        );
        window.click("doc-find-next", cx);
    });
    settle(cx, window);
    step(cx, window, |window, cx| {
        assert_eq!(view.read(cx).find_counts(cx), (3, 0));
        // Replace the one in view, then the rest at once.
        window.click("doc-replace-input", cx);
        window.input("sail", cx);
        window.click("doc-replace", cx);
    });
    settle(cx, window);
    step(cx, window, |window, cx| {
        assert_eq!(doc_texts(&app, cx)[1], "sail it, ship it, ship");
        assert_eq!(view.read(cx).find_counts(cx).0, 2);
        window.click("doc-replace-all", cx);
    });
    settle(cx, window);
    step(cx, window, |window, cx| {
        assert_eq!(doc_texts(&app, cx)[1], "sail it, sail it, sail");
        assert_eq!(view.read(cx).find_counts(cx).0, 0);
        // All of it is one undo step.
        window.click("doc-undo", cx);
    });
    settle(cx, window);
    step(cx, window, |_, cx| {
        assert_eq!(doc_texts(&app, cx)[1], "sail it, ship it, ship");
    });
    // Escape closes the bar.
    step(cx, window, |window, cx| window.press("escape", cx));
    settle(cx, window);
    step(cx, window, |window, cx| {
        assert!(!view.read(cx).find_open());
        assert!(window.try_find("doc-find").is_none());
    });
    // Ctrl+H opens it on the Replace field.
    step(cx, window, |window, cx| {
        window.click("doc-block-6@1", cx);
        window.render_frame(cx);
        window.press("ctrl-h", cx);
    });
    settle(cx, window);
    step(cx, window, |window, cx| {
        assert!(view.read(cx).find_open());
        assert!(window.try_find("doc-replace-input").is_some());
    });
}

#[gpui_kit::test]
fn markdown_prefixes_and_three_dashes_convert_a_block_as_you_type(cx: &mut TestAppContext) {
    use cboard_desktop_gpui::notebooks_model::DocBlock;
    let (window, _app, view) = open_spec_document(cx);
    step(cx, window, |window, cx| {
        window.click("doc-block-7@1", cx);
        window.render_frame(cx);
        window.press("home", cx);
        window.press("shift-end", cx);
        window.press("backspace", cx);
    });
    settle(cx, window);
    let kind = |cx: &mut TestAppContext| {
        cx.update_window(window.into(), |_, _, cx| {
            let b = view.read(cx).state().block("7@1").unwrap().clone();
            (DocBlock::of(&b), cboard_notes::notes::text_of(&b.spans))
        })
        .unwrap()
    };
    // Each prefix, typed a key at a time, becomes its block and leaves the prefix behind; Enter on
    // the empty item then ends it so the next prefix starts on a paragraph again.
    for (typed, want) in [
        (&["#", " "][..], DocBlock::Heading(1)),
        (&["#", "#", " "][..], DocBlock::Heading(2)),
        (&["#", "#", "#", " "][..], DocBlock::Heading(3)),
        (&["-", " "][..], DocBlock::List),
        (&["*", " "][..], DocBlock::List),
        (&["1", ".", " "][..], DocBlock::Numbered),
        (&["[", "]", " "][..], DocBlock::Task),
        (&[">", " "][..], DocBlock::Quote),
    ] {
        for key in typed {
            let key: &'static str = key;
            input_and_settle(cx, window, key);
        }
        assert_eq!(kind(cx), (want, String::new()), "{typed:?}");
        // Back to a paragraph for the next one.
        pick_menu(cx, window, "doc-style", "doc-fmt-paragraph");
        step(cx, window, |window, cx| {
            window.click("doc-block-7@1", cx);
            window.render_frame(cx);
        });
        settle(cx, window);
    }
    // A prefix with text after it keeps the text; one pasted in a single go is not a shortcut.
    input_and_settle(cx, window, "#");
    input_and_settle(cx, window, " ");
    input_and_settle(cx, window, "Title");
    // Leaving the block saves it: the heading keeps what was typed after the prefix.
    click_and_settle(cx, window, "doc-block-6@1");
    assert_eq!(kind(cx), (DocBlock::Heading(1), "Title".to_owned()));
    step(cx, window, |window, cx| {
        window.click("doc-block-7@1", cx);
        window.render_frame(cx);
    });
    pick_menu(cx, window, "doc-style", "doc-fmt-paragraph");
    step(cx, window, |window, cx| {
        window.click("doc-block-7@1", cx);
        window.render_frame(cx);
        window.press("home", cx);
        window.press("shift-end", cx);
    });
    paste_text(cx, window, "- pasted");
    settle(cx, window);
    click_and_settle(cx, window, "doc-block-6@1");
    assert_eq!(kind(cx), (DocBlock::Paragraph, "- pasted".to_owned()));

    // "---" and Enter is a horizontal rule, and a paragraph opens after it.
    step(cx, window, |window, cx| {
        window.click("doc-block-7@1", cx);
        window.render_frame(cx);
        window.press("home", cx);
        window.press("shift-end", cx);
        window.input("---", cx);
        window.press("enter", cx);
    });
    settle(cx, window);
    step(cx, window, |window, cx| {
        let blocks = view.read(cx).state().pages[0].blocks.clone();
        assert_eq!(blocks.len(), 3, "{blocks:?}");
        assert!(blocks[1].look.divider, "{blocks:?}");
        assert!(
            blocks[1].look.divider && cboard_notes::notes::text_of(&blocks[1].spans).is_empty()
        );
        assert!(!blocks[2].look.divider);
        assert!(
            view.read(cx).is_editing_block(),
            "the new paragraph is open"
        );
        assert!(window.try_find("doc-divider-7@1").is_some());
        // Backspace at the start of the paragraph under a rule removes the rule.
        window.press("backspace", cx);
    });
    settle(cx, window);
    step(cx, window, |_, cx| {
        let blocks = view.read(cx).state().pages[0].blocks.clone();
        assert!(blocks.iter().all(|b| !b.look.divider), "the rule is gone");
    });
    // The bar's divider inserts one after the open block (and a paragraph to carry on in).
    click_and_settle(cx, window, "doc-divider");
    step(cx, window, |_, cx| {
        let blocks = view.read(cx).state().pages[0].blocks.clone();
        assert_eq!(blocks.iter().filter(|b| b.look.divider).count(), 1);
        assert!(
            !blocks.last().unwrap().look.divider,
            "a paragraph follows the rule"
        );
    });
}

#[gpui_kit::test]
fn the_title_in_the_header_renames_in_place_and_the_count_footer_toggles(cx: &mut TestAppContext) {
    let (window, app, view) = open_spec_document(cx);
    step(cx, window, |window, cx| {
        let xs = top_bar_xs(window);
        window.click("nb-header-title", cx);
        window.render_frame(cx);
        window.render_frame(cx);
        assert!(view.read(cx).title_editing());
        assert_eq!(window.find("nb-header-rename").value(), Some("Spec"));
        window.press("home", cx);
        window.press("shift-end", cx);
        window.input("Plan B", cx);
        window.press("enter", cx);
        assert_top_bar_at(window, &xs, "renaming in the header");
    });
    settle(cx, window);
    step(cx, window, |window, cx| {
        assert!(!view.read(cx).title_editing());
        assert_eq!(
            view.read(cx).state().selected_notebook().unwrap().title,
            "Plan B"
        );
        assert!(window.try_find("nb-header-rename").is_none());
        // Escape leaves the old title alone.
        window.click("nb-header-title", cx);
        window.render_frame(cx);
        window.render_frame(cx);
        window.press("home", cx);
        window.press("shift-end", cx);
        window.input("Nope", cx);
        window.press("escape", cx);
    });
    settle(cx, window);
    step(cx, window, |window, cx| {
        assert!(!view.read(cx).title_editing());
        assert_eq!(
            view.read(cx).state().selected_notebook().unwrap().title,
            "Plan B"
        );
        assert!(window.try_find("nb-header-title").is_some());
        let _ = &app;
    });

    // "Goals" and "Ship it": three words and eleven characters.
    step(cx, window, |window, cx| {
        window.click("doc-sheet", cx);
        window.render_frame(cx);
        assert!(window.try_find("doc-stats").is_some());
        assert_eq!(view.read(cx).doc_counts(cx), (3, 12));
        window.press("ctrl-shift-c", cx);
    });
    settle(cx, window);
    step(cx, window, |window, cx| {
        assert!(!view.read(cx).stats_open());
        assert!(window.try_find("doc-stats").is_none());
        window.press("ctrl-shift-c", cx);
    });
    settle(cx, window);
    step(cx, window, |window, cx| {
        assert!(window.try_find("doc-stats").is_some());
        // Typing moves the count.
        window.click("doc-block-7@1", cx);
        window.render_frame(cx);
        window.press("home", cx);
        window.press("shift-end", cx);
        window.input("one two three four", cx);
        window.render_frame(cx);
        assert_eq!(view.read(cx).doc_counts(cx), (5, 23));
    });
}

#[gpui_kit::test]
fn the_font_menu_and_the_size_stepper_change_the_block(cx: &mut TestAppContext) {
    use cboard_notes::notes::DocFont;
    let (window, _app, view) = open_spec_document(cx);
    step(cx, window, |window, cx| {
        window.click("doc-block-7@1", cx);
        window.render_frame(cx);
        window.click("doc-font", cx);
    });
    settle(cx, window);
    step(cx, window, |window, cx| {
        assert!(window.try_find("doc-font-menu").is_some());
        window.click("doc-font-serif", cx);
    });
    settle(cx, window);
    step(cx, window, |window, cx| {
        let b = view.read(cx).state().block("7@1").unwrap().clone();
        assert_eq!(b.look.font, DocFont::Serif);
        assert!(window.try_find("doc-font-menu").is_none());
        assert!(view.read(cx).is_editing_block());
        window.click("doc-size-up", cx);
        window.click("doc-size-up", cx);
    });
    settle(cx, window);
    step(cx, window, |window, cx| {
        let b = view.read(cx).state().block("7@1").unwrap().clone();
        assert_eq!(b.look.size, Some(13), "11 pt paragraph, two steps up");
        window.click("doc-size-down", cx);
        window.click("doc-size-down", cx);
    });
    settle(cx, window);
    step(cx, window, |_, cx| {
        let b = view.read(cx).state().block("7@1").unwrap().clone();
        assert_eq!(b.look.size, None, "back at the block's own size");
    });
}

#[gpui_kit::test]
fn sizes_are_points_eleven_is_body_text_and_twelve_draws_at_sixteen_pixels(
    cx: &mut TestAppContext,
) {
    let (window, _app, view) = open_spec_document(cx);
    // 11 pt is 14.67 px: a one-line block is 22 px high (the line height rounds to whole pixels).
    let line = |cx: &mut TestAppContext| {
        step(cx, window, |window, cx| {
            window.render_frame(cx);
            window.find("doc-text-7@1").bounds().size.height
        })
    };
    assert_eq!(line(cx), px(22.0), "body text is 11 pt");
    step(cx, window, |window, cx| {
        window.click("doc-block-7@1", cx);
        window.render_frame(cx);
        window.click("doc-size-up", cx);
    });
    settle(cx, window);
    step(cx, window, |window, cx| {
        let b = view.read(cx).state().block("7@1").unwrap().clone();
        assert_eq!(b.look.size, Some(12));
        window.press("escape", cx);
    });
    settle(cx, window);
    assert_eq!(line(cx), px(24.0), "12 pt is 16 px, a 24 px line");
}

#[gpui_kit::test]
fn list_buttons_keep_the_open_block_its_selection_and_a_selected_document(cx: &mut TestAppContext) {
    use cboard_desktop_gpui::notebooks_model::DocBlock;
    let (window, _app, view) = open_spec_document(cx);
    step(cx, window, |window, cx| {
        window.click("doc-block-7@1", cx);
        window.render_frame(cx);
        window.press("home", cx);
        window.press("shift-end", cx);
    });
    settle(cx, window);
    let state = |cx: &mut TestAppContext| {
        cx.update_window(window.into(), |_, _, cx| {
            let v = view.read(cx);
            (
                v.editing_block().map(str::to_owned),
                {
                    let s = v.doc_sel();
                    s.start().byte..s.end().byte
                },
                v.state().block("7@1").map(DocBlock::of),
                v.doc_all(),
            )
        })
        .unwrap()
    };
    assert_eq!(state(cx).1, 0..7, "the text of the block is selected");
    for (button, kind) in [
        ("doc-fmt-list", DocBlock::List),
        ("doc-fmt-numbered", DocBlock::Numbered),
        ("doc-fmt-task", DocBlock::Task),
        ("doc-fmt-list", DocBlock::List),
    ] {
        click_and_settle(cx, window, button);
        let (editing, sel, now, _) = state(cx);
        assert_eq!(
            editing.as_deref(),
            Some("7@1"),
            "{button} keeps the block open"
        );
        assert_eq!(sel, 0..7, "{button} keeps the text selected");
        assert_eq!(now, Some(kind), "{button}");
    }
    // The keys still go to the field: typing replaces the selected text, in the list item.
    step(cx, window, |window, cx| window.input("Ok", cx));
    assert_eq!(field_text(&view, cx, window), "Ok");
    // A selected document stays selected, and every block becomes the list.
    step(cx, window, |window, cx| {
        window.press("ctrl-a", cx);
        window.press("ctrl-a", cx);
    });
    settle(cx, window);
    assert!(state(cx).3);
    for (button, kind) in [
        ("doc-fmt-numbered", DocBlock::Numbered),
        ("doc-fmt-list", DocBlock::List),
    ] {
        click_and_settle(cx, window, button);
        let all = cx
            .update_window(window.into(), |_, _, cx| {
                view.read(cx).state().pages[0]
                    .blocks
                    .iter()
                    .map(DocBlock::of)
                    .collect::<Vec<_>>()
            })
            .unwrap();
        assert_eq!(all, [kind, kind], "{button} on every block");
        assert!(state(cx).3, "{button} keeps the document selected");
    }
}

#[gpui_kit::test]
fn a_list_marker_sits_close_to_its_text(cx: &mut TestAppContext) {
    let (window, _app, _view) = open_spec_document(cx);
    for button in ["doc-fmt-list", "doc-fmt-numbered"] {
        click_and_settle(cx, window, "doc-block-7@1");
        click_and_settle(cx, window, button);
        step(cx, window, |window, cx| window.press("escape", cx));
        settle(cx, window);
        step(cx, window, |window, _| {
            let block = window.find("doc-block-7@1").bounds();
            let marker = window.find("doc-marker-7@1").bounds();
            let text = window.find("doc-text-7@1").bounds();
            // The glyph ends at the box's edge, so the box edge is the glyph edge.
            let gap = text.left() - marker.right();
            assert!(
                gap >= px(10.0) && gap <= px(12.0),
                "{button}: the text is {gap:?} from the marker"
            );
            assert!(
                text.left() - block.left() <= px(30.0),
                "{button}: marker and gap take {:?}",
                text.left() - block.left()
            );
        });
    }
}

#[gpui_kit::test]
fn a_mark_or_list_button_after_typing_is_its_own_undo_step_and_typing_stays_by_the_word(
    cx: &mut TestAppContext,
) {
    use cboard_desktop_gpui::notebooks_model::DocBlock;
    let (window, app, view) = open_spec_document(cx);
    step(cx, window, |window, cx| {
        window.click("doc-block-7@1", cx);
        window.render_frame(cx);
        window.press("end", cx);
    });
    type_by_character(cx, window, " is new here");
    click_and_settle(cx, window, "doc-fmt-list");
    let kind = |cx: &mut TestAppContext| {
        cx.update_window(window.into(), |_, _, cx| {
            view.read(cx).state().block("7@1").map(DocBlock::of)
        })
        .unwrap()
    };
    let texts = |cx: &mut TestAppContext| {
        cx.update_window(window.into(), |_, _, cx| doc_texts(&app, cx))
            .unwrap()
    };
    assert_eq!(kind(cx), Some(DocBlock::List));
    assert_eq!(texts(cx), ["Goals", "Ship it is new here"]);
    // Ctrl+Z takes the list back and nothing else.
    step(cx, window, |window, cx| window.press("ctrl-z", cx));
    settle(cx, window);
    assert_eq!(kind(cx), Some(DocBlock::Paragraph));
    assert_eq!(texts(cx), ["Goals", "Ship it is new here"]);
    // Then the words, one at a time, from the end.
    for expect in ["Ship it is new ", "Ship it is ", "Ship it"] {
        step(cx, window, |window, cx| window.press("ctrl-z", cx));
        settle(cx, window);
        assert_eq!(texts(cx)[1], expect);
    }
}

#[gpui_kit::test]
fn mid_line_enter_and_backspace_change_the_blocks_in_the_same_frame_and_the_save_keeps_them(
    cx: &mut TestAppContext,
) {
    use cboard_desktop_gpui::doc_editor::Pos;
    let (window, app, view) = open_spec_document(cx);
    let ids = |cx: &mut TestAppContext| {
        cx.update_window(window.into(), |_, _, cx| {
            view.read(cx).state().pages[0]
                .blocks
                .iter()
                .map(|b| b.id.clone())
                .collect::<Vec<_>>()
        })
        .unwrap()
    };
    step(cx, window, |window, cx| {
        window.click("doc-block-7@1", cx);
        window.render_frame(cx);
        window.press("home", cx);
        for _ in 0..4 {
            window.press("right", cx);
        }
        // Enter: the very next read of the blocks already shows both halves, with no frame between.
        window.press("enter", cx);
        assert_eq!(doc_texts(&app, cx), ["Goals", "Ship", " it"]);
        assert_eq!(view.read(cx).doc_sel().head, Pos::new(2, 0));
        window.render_frame(cx);
        assert!(
            window.try_find("doc-text-7@1").is_some(),
            "the first half stays drawn"
        );
        assert_eq!(doc_texts(&app, cx), ["Goals", "Ship", " it"]);
    });
    let before = ids(cx);
    assert!(
        before[2].starts_with('~'),
        "the new block is named locally first: {before:?}"
    );
    // The save names it for real; nothing is blank or missing on the way, and the caret stays.
    cx.update_window(window.into(), |_, _, cx| {
        view.update(cx, |v, cx| v.ed_flush(cx))
    })
    .unwrap();
    settle(cx, window);
    step(cx, window, |_, cx| {
        assert_eq!(doc_texts(&app, cx), ["Goals", "Ship", " it"]);
        assert_eq!(view.read(cx).doc_sel().head, Pos::new(2, 0));
    });
    let after = ids(cx);
    assert!(!after[2].starts_with('~'), "{after:?}");
    assert_eq!(after[..2], before[..2]);
    // Backspace at the start of the tail joins it back, in the same frame, and the save keeps it.
    step(cx, window, |window, cx| {
        window.press("backspace", cx);
        assert_eq!(doc_texts(&app, cx), ["Goals", "Ship it"]);
        assert_eq!(view.read(cx).doc_sel().head, Pos::new(1, 4));
        window.render_frame(cx);
    });
    cx.update_window(window.into(), |_, _, cx| {
        view.update(cx, |v, cx| v.ed_flush(cx))
    })
    .unwrap();
    settle(cx, window);
    step(cx, window, |_, cx| {
        assert_eq!(doc_texts(&app, cx), ["Goals", "Ship it"]);
    });
    assert_eq!(ids(cx), ["6@1", "7@1"]);
}

#[gpui_kit::test]
fn a_multi_line_paste_splits_into_blocks_and_one_undo_takes_it_back(cx: &mut TestAppContext) {
    let (window, app, _view) = open_spec_document(cx);
    step(cx, window, |window, cx| {
        window.click("doc-block-7@1", cx);
        window.render_frame(cx);
        window.press("end", cx);
    });
    paste_text(cx, window, " one\ntwo\nthree");
    settle(cx, window);
    step(cx, window, |_, cx| {
        assert_eq!(
            doc_texts(&app, cx),
            ["Goals", "Ship it one", "two", "three"]
        );
    });
    step(cx, window, |window, cx| window.press("ctrl-z", cx));
    settle(cx, window);
    step(cx, window, |_, cx| {
        assert_eq!(doc_texts(&app, cx), ["Goals", "Ship it"]);
    });
}

#[gpui_kit::test]
fn the_caret_and_clicks_agree_on_every_character_of_a_line_with_mixed_marks(
    cx: &mut TestAppContext,
) {
    use cboard_desktop_gpui::doc_editor::Pos;
    let (window, _app, view) = open_spec_document(cx);
    let text = "plain bold italic code and a chip [[cite:ws:docs/guide.md]] after";
    step(cx, window, |window, cx| {
        window.click("doc-block-7@1", cx);
        window.render_frame(cx);
        window.press("home", cx);
        window.press("shift-end", cx);
    });
    paste_text(cx, window, text);
    // Bold "bold", italic "italic", code "code", by word selection and the shortcuts.
    step(cx, window, |window, cx| {
        window.press("home", cx);
        window.press("ctrl-right", cx);
        window.press("ctrl-shift-right", cx);
        window.press("ctrl-b", cx);
        window.press("ctrl-right", cx);
        window.press("ctrl-shift-right", cx);
        window.press("ctrl-i", cx);
        window.press("ctrl-right", cx);
        window.press("ctrl-shift-right", cx);
        window.press("ctrl-e", cx);
    });
    settle(cx, window);
    step(cx, window, |window, cx| {
        window.render_frame(cx);
        let v = view.read(cx);
        let mut last = None;
        // Every character boundary outside the chip: the caret is further right than the one before
        // on the same row, and a click at it lands on the same boundary.
        let chip = text.find("[[cite").unwrap()..text.find("]] after").unwrap() + 2;
        for byte in (0..=text.len()).filter(|b| text.is_char_boundary(*b)) {
            if byte > chip.start && byte < chip.end {
                continue;
            }
            let at = v.doc_point_of(Pos::new(1, byte)).expect("laid out");
            if let Some((prev_byte, prev)) = last {
                let prev: gpui_kit::Point<gpui_kit::Pixels> = prev;
                if prev.y == at.y {
                    assert!(
                        at.x > prev.x,
                        "caret {byte} not right of {prev_byte}: {at:?} {prev:?}"
                    );
                }
            }
            let lh = v.doc_line_height_at(1).expect("line height");
            let hit = v.doc_pos_at(at + point(px(0.5), lh / 2.0)).expect("a hit");
            assert_eq!(hit, Pos::new(1, byte), "click at the caret of byte {byte}");
            last = Some((byte, at));
        }
    });
}

#[gpui_kit::test]
fn shift_click_extends_from_the_caret_across_blocks_and_ctrl_a_takes_all_on_the_first_press(
    cx: &mut TestAppContext,
) {
    use cboard_desktop_gpui::doc_editor::Pos;
    let (window, _app, view) = open_spec_document(cx);
    let (a, b) = step(cx, window, |window, cx| {
        window.render_frame(cx);
        let v = view.read(cx);
        (
            v.doc_point_of(Pos::new(0, 1)).unwrap(),
            v.doc_point_of(Pos::new(1, 4)).unwrap(),
        )
    });
    step(cx, window, |window, cx| {
        window.click_at(
            "doc-sheet",
            a + point(px(0.0), px(8.0)) - window.find("doc-sheet").bounds().origin,
            cx,
        );
    });
    step(cx, window, |window, cx| {
        window.press("shift-end", cx);
        window.press("shift-down", cx);
        window.press("shift-left", cx);
    });
    step(cx, window, |_, cx| {
        let v = view.read(cx);
        assert_eq!(v.doc_sel().anchor, Pos::new(0, 1));
        assert_eq!(v.selected_blocks(), ["6@1", "7@1"]);
    });
    let _ = b;
    step(cx, window, |window, cx| {
        window.press("ctrl-a", cx);
    });
    step(cx, window, |_, cx| {
        assert!(
            view.read(cx).doc_all(),
            "one press selects the whole document"
        );
        assert_eq!(view.read(cx).doc_selected_text(), "Goals\nShip it");
    });
}

#[gpui_kit::test]
fn shift_click_below_the_last_block_extends_the_selection_and_adds_no_paragraph(
    cx: &mut TestAppContext,
) {
    use cboard_desktop_gpui::doc_editor::Pos;
    let (window, _app, view) = open_spec_document(cx);
    let a = step(cx, window, |window, cx| {
        window.render_frame(cx);
        view.read(cx).doc_point_of(Pos::new(0, 1)).unwrap()
    });
    let origin = step(cx, window, |window, _| {
        window.find("doc-sheet").bounds().origin
    });
    step(cx, window, |window, cx| {
        window.click_at("doc-sheet", a + point(px(0.0), px(8.0)) - origin, cx);
    });
    step(cx, window, |window, cx| {
        let sheet = window.find("doc-sheet").bounds();
        let below = point(a.x, (sheet.bottom() - px(8.0)).min(px(600.0)));
        gpui_kit::test::TestWindowExt::click_with_options(
            window,
            "doc-sheet",
            gpui_kit::test::ClickOptions::new()
                .with_offset(below - sheet.origin)
                .with_modifiers(Modifiers {
                    shift: true,
                    ..Modifiers::default()
                }),
            cx,
        );
    });
    settle(cx, window);
    step(cx, window, |_, cx| {
        let v = view.read(cx);
        assert_eq!(v.doc_block_texts().len(), 2, "no paragraph was appended");
        assert_eq!(v.doc_sel().anchor, Pos::new(0, 1));
        assert_eq!(v.doc_sel().head.block, 1);
    });
}

#[gpui_kit::test]
fn a_new_empty_document_takes_a_click_and_typing(cx: &mut TestAppContext) {
    let (window, app, project_id) = mount_test_app(cx);
    seed_canvas(cx, window, &app, &project_id);
    cx.update_window(window.into(), |_, _, cx| {
        app.update(cx, |app, cx| {
            app.seed_notebooks_for_test(documents_scene(), cx)
        });
    })
    .unwrap();
    step(cx, window, |window, cx| {
        window.click("nav-tab-Documents", cx);
        window.render_frame(cx);
        window.click("docs-tab-mine", cx);
        window.render_frame(cx);
        window.click("nb-new", cx);
    });
    settle(cx, window);
    step(cx, window, |window, cx| {
        assert!(
            doc_texts(&app, cx).is_empty(),
            "a new document has no block yet"
        );
        window.click("doc-sheet", cx);
        window.render_frame(cx);
        window.input("First", cx);
    });
    settle(cx, window);
    step(cx, window, |_, cx| {
        assert_eq!(doc_texts(&app, cx), ["First"]);
    });
}

#[gpui_kit::test]
fn the_picker_still_finds_its_block_after_a_save_names_it(cx: &mut TestAppContext) {
    let (window, app, view) = open_spec_document(cx);
    step(cx, window, |window, cx| {
        window.click("doc-block-7@1", cx);
        window.render_frame(cx);
        window.press("end", cx);
        window.press("enter", cx);
        window.input("[[", cx);
    });
    settle(cx, window);
    // The save runs between "[[" and the pick: the new block gets its real id.
    cx.update_window(window.into(), |_, _, cx| {
        view.update(cx, |v, cx| v.ed_flush(cx))
    })
    .unwrap();
    settle(cx, window);
    step(cx, window, |window, cx| {
        assert!(view.read(cx).picker_open(), "the picker is open");
        window.press("enter", cx);
    });
    settle(cx, window);
    step(cx, window, |_, cx| {
        let texts = doc_texts(&app, cx);
        assert!(texts[2].contains("[[cite:"), "the pick landed: {texts:?}");
        assert!(view.read(cx).state().pages[0].blocks[2].id.as_str() != "~1");
    });
}

#[gpui_kit::test]
fn arrow_keys_pass_a_rule_and_typing_on_one_opens_a_paragraph_after_it(cx: &mut TestAppContext) {
    use cboard_desktop_gpui::doc_editor::Pos;
    let (window, app, view) = open_spec_document(cx);
    // Goals, Ship it + a rule + "tail": type "---" Enter to make the rule, then a line below it.
    step(cx, window, |window, cx| {
        window.click("doc-block-7@1", cx);
        window.render_frame(cx);
        window.press("end", cx);
        window.press("enter", cx);
        window.input("---", cx);
        window.press("enter", cx);
        window.input("tail", cx);
    });
    settle(cx, window);
    step(cx, window, |_, cx| {
        let v = view.read(cx);
        let blocks = &v.state().pages[0].blocks;
        assert_eq!(blocks.len(), 4, "{:?}", doc_texts(&app, cx));
        assert!(blocks[2].look.divider);
        assert_eq!(v.doc_sel().head, Pos::new(3, 4));
    });
    // Up from the line below the rule lands on the text above it, never on the rule.
    step(cx, window, |window, cx| {
        window.press("home", cx);
        window.press("left", cx);
    });
    step(cx, window, |_, cx| {
        let head = view.read(cx).doc_sel().head;
        assert_eq!(
            head.block, 1,
            "Left from below a rule goes to the text above it"
        );
    });
    step(cx, window, |window, cx| {
        window.press("right", cx);
    });
    step(cx, window, |_, cx| {
        assert_eq!(
            view.read(cx).doc_sel().head,
            Pos::new(3, 0),
            "and Right goes back past it"
        );
    });
}

#[gpui_kit::test]
fn an_input_method_that_cancels_its_text_takes_it_out_of_the_document(cx: &mut TestAppContext) {
    use gpui_kit::EntityInputHandler as _;
    let (window, app, view) = open_spec_document(cx);
    step(cx, window, |window, cx| {
        window.click("doc-block-7@1", cx);
        window.render_frame(cx);
        window.press("end", cx);
    });
    let before = step_texts(cx, window, &app);
    cx.update_window(window.into(), |_, window, cx| {
        view.update(cx, |v, cx| {
            v.replace_and_mark_text_in_range(None, "n", None, window, cx)
        });
    })
    .unwrap();
    step(cx, window, |_, cx| {
        assert_eq!(doc_texts(&app, cx)[1], format!("{}n", before[1]));
    });
    cx.update_window(window.into(), |_, window, cx| {
        view.update(cx, |v, cx| {
            v.replace_and_mark_text_in_range(None, "", None, window, cx)
        });
    })
    .unwrap();
    step(cx, window, |_, cx| {
        assert_eq!(doc_texts(&app, cx), before, "the cancelled text is gone");
    });
}

fn step_texts(
    cx: &mut TestAppContext,
    window: WindowHandle<Root>,
    app: &Entity<CboardApp>,
) -> Vec<String> {
    let mut out = Vec::new();
    step(cx, window, |_, cx| out = doc_texts(app, cx));
    out
}

#[gpui_kit::test]
fn a_new_document_keeps_the_text_typed_a_moment_before(cx: &mut TestAppContext) {
    let (window, app, view) = open_spec_document(cx);
    let old = view.read_with(cx, |v, _| v.state().selection.notebook.clone().unwrap());
    step(cx, window, |window, cx| {
        window.click("doc-block-7@1", cx);
        window.render_frame(cx);
        window.press("end", cx);
        window.input("zz", cx);
        // Before the save delay has passed.
        window.click("nb-new", cx);
    });
    settle(cx, window);
    cx.update_window(window.into(), |_, _, cx| {
        view.update(cx, |v, cx| v.select_notebook(&old, cx))
    })
    .unwrap();
    settle(cx, window);
    step(cx, window, |_, cx| {
        assert!(
            doc_texts(&app, cx)[1].ends_with("zz"),
            "{:?}",
            doc_texts(&app, cx)
        );
    });
}

#[gpui_kit::test]
fn the_picker_opens_when_an_input_method_commits_two_brackets(cx: &mut TestAppContext) {
    use gpui_kit::EntityInputHandler as _;
    let (window, _app, view) = open_spec_document(cx);
    step(cx, window, |window, cx| {
        window.click("doc-block-7@1", cx);
        window.render_frame(cx);
        window.press("end", cx);
    });
    cx.update_window(window.into(), |_, window, cx| {
        view.update(cx, |v, cx| {
            v.replace_and_mark_text_in_range(None, "[[", None, window, cx);
            assert!(!v.picker_open(), "still composing: no picker yet");
            v.replace_text_in_range(None, "[[", window, cx);
        });
    })
    .unwrap();
    step(cx, window, |_, cx| {
        assert!(view.read(cx).picker_open(), "the commit opens the picker");
    });
}

#[gpui_kit::test]
fn a_drag_selects_characters_across_blocks_and_shift_arrows_extend_it(cx: &mut TestAppContext) {
    use cboard_desktop_gpui::doc_editor::Pos;
    let (window, app, view) = open_spec_document(cx);
    let sel = |cx: &mut TestAppContext| {
        cx.update_window(window.into(), |_, _, cx| {
            let v = view.read(cx);
            (v.doc_sel(), v.doc_selected_text(), v.selected_blocks())
        })
        .unwrap()
    };
    // Blocks: "Goals" and "Ship it". Press after "Go", release after "Shi".
    let (from, to) = step(cx, window, |window, cx| {
        window.render_frame(cx);
        let v = view.read(cx);
        (
            v.doc_point_of(Pos::new(0, 2)).expect("laid out"),
            v.doc_point_of(Pos::new(1, 3)).expect("laid out"),
        )
    });
    step(cx, window, |window, cx| {
        let lh = px(8.0);
        window.drag(from + point(px(0.0), lh), to + point(px(0.0), lh), cx);
    });
    settle(cx, window);
    let (s, text, blocks) = sel(cx);
    assert_eq!(
        (s.start(), s.end()),
        (Pos::new(0, 2), Pos::new(1, 3)),
        "{s:?}"
    );
    assert_eq!(text, "als\nShi", "characters, not whole blocks");
    assert_eq!(blocks, ["6@1", "7@1"]);
    // Shift+Right grows it by one character; Shift+Left takes it back, then shrinks past the anchor.
    step(cx, window, |window, cx| window.press("shift-right", cx));
    settle(cx, window);
    assert_eq!(sel(cx).1, "als\nShip");
    step(cx, window, |window, cx| {
        window.press("shift-left", cx);
        window.press("shift-left", cx);
    });
    settle(cx, window);
    assert_eq!(sel(cx).1, "als\nSh");
    // Shift+Down from inside the first block reaches the second.
    step(cx, window, |window, cx| {
        window.press("ctrl-home", cx);
        window.press("shift-down", cx);
    });
    settle(cx, window);
    assert_eq!(sel(cx).2, ["6@1", "7@1"]);
    // Delete over the range joins the blocks.
    step(cx, window, |window, cx| {
        window.press("ctrl-home", cx);
        window.press("right", cx);
        window.press("shift-down", cx);
        window.press("backspace", cx);
    });
    settle(cx, window);
    let texts = cx
        .update_window(window.into(), |_, _, cx| doc_texts(&app, cx))
        .unwrap();
    assert_eq!(texts.len(), 1, "{texts:?}");
    assert!(texts[0].starts_with('G'));
}

#[gpui_kit::test]
fn a_drag_inside_one_block_selects_text_and_below_the_last_block_reaches_its_end(
    cx: &mut TestAppContext,
) {
    use cboard_desktop_gpui::doc_editor::Pos;
    let (window, _app, view) = open_spec_document(cx);
    let sel = |cx: &mut TestAppContext| {
        cx.update_window(window.into(), |_, _, cx| {
            let v = view.read(cx);
            (v.doc_sel(), v.doc_selected_text())
        })
        .unwrap()
    };
    let (a, b) = step(cx, window, |window, cx| {
        window.render_frame(cx);
        let v = view.read(cx);
        (
            v.doc_point_of(Pos::new(1, 1)).expect("laid out"),
            v.doc_point_of(Pos::new(1, 4)).expect("laid out"),
        )
    });
    step(cx, window, |window, cx| {
        let dy = px(8.0);
        window.drag(a + point(px(0.0), dy), b + point(px(0.0), dy), cx);
    });
    settle(cx, window);
    assert_eq!(sel(cx).1, "hip");
    // A drag that ends far below the text selects to the end of the document.
    settle(cx, window);
    step(cx, window, |window, cx| {
        let dy = px(8.0);
        let sheet = window.find("doc-sheet").bounds();
        let below = point(a.x, (sheet.bottom() - px(8.0)).min(px(600.0)));
        window.drag(a + point(px(0.0), dy), below, cx);
    });
    settle(cx, window);
    assert_eq!(sel(cx).1, "hip it", "{:?}", sel(cx).0);
}

#[gpui_kit::test]
fn undo_takes_back_a_colour_and_clear_formatting_and_ctrl_backslash_clears_an_open_block(
    cx: &mut TestAppContext,
) {
    use cboard_notes::notes::has_mark;
    let (window, _app, view) = open_spec_document(cx);
    step(cx, window, |window, cx| {
        window.click("doc-block-7@1", cx);
        window.render_frame(cx);
        window.press("home", cx);
        window.press("shift-end", cx);
        window.input("Hello brave world", cx);
        window.press("ctrl-a", cx);
        window.click("doc-mark-bold", cx);
    });
    settle(cx, window);
    step(cx, window, |window, cx| window.click("doc-text-color", cx));
    settle(cx, window);
    click_and_settle(cx, window, "doc-text-color-2");
    let marked = |cx: &mut TestAppContext, key: &'static str| {
        cx.update_window(window.into(), |_, _, cx| {
            let b = view.read(cx).state().block("7@1").unwrap().clone();
            has_mark(&b.spans, 0, 17, key)
        })
        .unwrap()
    };
    assert!(marked(cx, "color") && marked(cx, "bold"));
    // The colour step is taken back alone; the bold before it stays.
    click_and_settle(cx, window, "doc-undo");
    assert!(
        !marked(cx, "color") && marked(cx, "bold"),
        "colour undone alone"
    );
    click_and_settle(cx, window, "doc-redo");
    assert!(marked(cx, "color"), "colour redone");
    // Ctrl+\ clears the open block's marks (it is also the sidebar toggle, which waits for no
    // block being open), and Undo brings them back.
    step(cx, window, |window, cx| {
        window.click("doc-block-7@1", cx);
        window.render_frame(cx);
        assert!(view.read(cx).is_editing_block());
        window.press("ctrl-a", cx);
        window.press("ctrl-\\", cx);
    });
    settle(cx, window);
    assert!(!marked(cx, "color") && !marked(cx, "bold"), "cleared");
    click_and_settle(cx, window, "doc-undo");
    assert!(
        marked(cx, "color") && marked(cx, "bold"),
        "clear formatting undone"
    );
}

#[gpui_kit::test]
fn replacing_one_hit_with_text_that_holds_the_query_steps_over_the_new_hits(
    cx: &mut TestAppContext,
) {
    let (window, app, view) = open_spec_document(cx);
    step(cx, window, |window, cx| {
        window.click("doc-block-7@1", cx);
        window.render_frame(cx);
        window.press("home", cx);
        window.press("shift-end", cx);
        window.input("xa xa", cx);
        window.press("ctrl-f", cx);
    });
    settle(cx, window);
    step(cx, window, |window, cx| {
        window.input("xa", cx);
    });
    settle(cx, window);
    step(cx, window, |window, cx| {
        assert_eq!(view.read(cx).find_counts(cx), (2, 0));
        window.click("doc-replace-input", cx);
        window.input("xaxa", cx);
        window.click("doc-replace", cx);
    });
    settle(cx, window);
    step(cx, window, |window, cx| {
        assert_eq!(doc_texts(&app, cx)[1], "xaxa xa");
        // The two new hits are behind us: the cursor sits on the original second one.
        assert_eq!(view.read(cx).find_counts(cx), (3, 2));
        window.click("doc-replace", cx);
    });
    settle(cx, window);
    step(cx, window, |_, cx| {
        assert_eq!(doc_texts(&app, cx)[1], "xaxa xaxa");
        assert_eq!(
            view.read(cx).find_counts(cx),
            (4, 0),
            "wraps past the last hit"
        );
    });
}

#[gpui_kit::test]
fn enter_on_an_empty_indented_list_item_steps_out_before_it_ends_the_list(cx: &mut TestAppContext) {
    use cboard_desktop_gpui::notebooks_model::DocBlock;
    let (window, _app, view) = open_spec_document(cx);
    step(cx, window, |window, cx| {
        window.click("doc-block-7@1", cx);
        window.render_frame(cx);
    });
    click_and_settle(cx, window, "doc-fmt-numbered");
    step(cx, window, |window, cx| {
        window.click("doc-block-7@1", cx);
        window.render_frame(cx);
        window.press("tab", cx);
    });
    settle(cx, window);
    step(cx, window, |window, cx| {
        window.press("home", cx);
        window.press("shift-end", cx);
        window.press("backspace", cx);
    });
    settle(cx, window);
    let state = |cx: &mut TestAppContext| {
        cx.update_window(window.into(), |_, _, cx| {
            let b = view.read(cx).state().block("7@1").unwrap().clone();
            (DocBlock::of(&b), b.look.indent)
        })
        .unwrap()
    };
    assert_eq!(state(cx), (DocBlock::Numbered, 1));
    press_and_settle(cx, window, "enter");
    assert_eq!(
        state(cx),
        (DocBlock::Numbered, 0),
        "one level out, still a list"
    );
    press_and_settle(cx, window, "enter");
    assert_eq!(state(cx), (DocBlock::Paragraph, 0), "then the list ends");
}

#[gpui_kit::test]
fn redo_is_not_offered_once_the_block_that_was_undone_in_is_left(cx: &mut TestAppContext) {
    let (window, _app, view) = open_spec_document(cx);
    step(cx, window, |window, cx| {
        window.click("doc-block-7@1", cx);
        window.render_frame(cx);
        window.press("home", cx);
        window.press("shift-end", cx);
        window.input("abc", cx);
        window.press("ctrl-z", cx);
    });
    settle(cx, window);
    step(cx, window, |_, cx| {
        assert!(
            view.read(cx).can_doc_redo(),
            "the field has a redo of its own"
        );
    });
    // One history for the page: moving the caret keeps the redo, a new edit drops it.
    click_and_settle(cx, window, "doc-block-6@1");
    step(cx, window, |_, cx| {
        assert!(view.read(cx).can_doc_redo(), "moving the caret keeps it");
    });
    step(cx, window, |window, cx| window.input("z", cx));
    step(cx, window, |_, cx| {
        assert!(!view.read(cx).can_doc_redo(), "an edit drops it");
    });
}

#[gpui_kit::test]
fn shell_narrow_window_keeps_canvas_inspector_unclipped_and_topbar_clean(cx: &mut TestAppContext) {
    let (window, app, project_id) = mount_test_app(cx);
    seed_canvas(cx, window, &app, &project_id);

    step(cx, window, |window, cx| {
        window.render_frame(cx);
        window.click("layer-toggle-frame-hero", cx);
        window.render_frame(cx);
        window.click("layer-row-rect-card", cx);
    });

    cx.simulate_window_resize(window.into(), size(px(640.0), px(640.0)));
    step(cx, window, |window, cx| {
        window.render_frame(cx);
        // A narrow window keeps the inspector over the page, opened by its button.
        window.click("toggle-right-sidebar-btn", cx);
        window.render_frame(cx);
        let vp_w = window.viewport_size().width;
        let rail_right = window.find("narrow-panel").bounds().right();
        let insp_right = window.find("inspector-w").bounds().right();
        assert!(
            rail_right <= vp_w && insp_right <= vp_w,
            "canvas right inspector clipped past narrow window ({insp_right:?} > {vp_w:?})"
        );
        let theme_right = window.find("theme-toggle-btn").bounds().right();
        assert!(
            theme_right <= vp_w,
            "topbar overflowed narrow window ({theme_right:?} > {vp_w:?})"
        );
    });
}

#[gpui_kit::test]
fn shell_sidebar_collapse_restores_focus_and_share_blocks_shortcuts(cx: &mut TestAppContext) {
    let (window, app, project_id) = mount_test_app(cx);
    seed_canvas(cx, window, &app, &project_id);

    step(cx, window, |window, cx| {
        window.render_frame(cx);
        window.click("layer-toggle-frame-hero", cx);
        window.render_frame(cx);
        window.click("layer-row-rect-card", cx);
    });

    // Focus inspector input, collapse right sidebar via topbar button -> Ctrl+\ must still work.
    step(cx, window, |window, cx| {
        window.render_frame(cx);
        window.click("inspector-w", cx);
    });
    step(cx, window, |window, cx| {
        window.click("toggle-right-sidebar-btn", cx);
        window.render_frame(cx);
        assert!(!app.read(cx).sidebar_state().right_open);
        window.press("ctrl-\\", cx);
        window.render_frame(cx);
        assert!(
            !app.read(cx).sidebar_state().left_open && !app.read(cx).sidebar_state().right_open,
            "Ctrl+\\ must still work after collapsing right sidebar from focused inspector"
        );
        window.press("ctrl-\\", cx);
        window.render_frame(cx);
        assert!(app.read(cx).sidebar_state().left_open && app.read(cx).sidebar_state().right_open);
    });

    // Share modal blocks Ctrl+K and Ctrl+\ until closed with Escape.
    step(cx, window, |window, cx| {
        window.click("share-btn", cx);
        window.render_frame(cx);
        assert!(window.try_find("share-dialog").is_some());
        window.press("ctrl-k", cx);
        assert!(
            !app.read(cx).is_palette_open(),
            "Ctrl+K must be blocked while Share dialog is open"
        );
        let left_before = app.read(cx).sidebar_state().left_open;
        window.press("ctrl-\\", cx);
        assert_eq!(
            app.read(cx).sidebar_state().left_open,
            left_before,
            "Ctrl+\\ must be blocked while Share dialog is open"
        );
        window.press("escape", cx);
        window.render_frame(cx);
        assert!(window.try_find("share-dialog").is_none());
        window.press("ctrl-k", cx);
        assert!(
            app.read(cx).is_palette_open(),
            "Ctrl+K must work immediately after closing Share dialog"
        );
        window.press("escape", cx);
    });
}

#[gpui_kit::test]
fn palette_keyboard_tab_trap_and_overflow_navigation(cx: &mut TestAppContext) {
    let (window, app, project_id) = mount_test_app(cx);
    seed_canvas(cx, window, &app, &project_id);

    step(cx, window, |window, cx| {
        window.render_frame(cx);
        window.press("ctrl-k", cx);
        window.render_frame(cx);
        assert!(app.read(cx).is_palette_open());
        // Down arrow past the visible viewport scrolls the active command into view.
        let list_bounds = window.find("palette-list").bounds();
        for _ in 0..14 {
            window.press("down", cx);
        }
        window.render_frame(cx);
        let active_row = window.find("pal-cmd-edit:undo").bounds();
        assert!(
            active_row.bottom() <= list_bounds.bottom() + px(2.0),
            "overflowed palette item ({:?}) must scroll into palette-list ({:?})",
            active_row,
            list_bounds
        );

        // Tab must keep focus inside the palette input (not escape behind backdrop).
        window.press("ctrl-a", cx);
        window.press("tab", cx);
        window.input("Graph", cx);
        window.render_frame(cx);
        assert_eq!(
            window.find("palette-input").value(),
            Some("Graph"),
            "Tab inside command palette must not steal focus from palette input"
        );
        window.press("escape", cx);
        assert!(
            !app.read(cx).is_palette_open(),
            "Escape after Tab must still close palette"
        );
    });
}

#[gpui_kit::test]
fn canvas_inline_text_and_inspector_edits_persist_across_page_layer_and_escape(
    cx: &mut TestAppContext,
) {
    let (window, app, project_id) = mount_test_app(cx);
    seed_canvas(cx, window, &app, &project_id);

    // 1. Double-click text-title, edit inline text, then switch page WITHOUT pressing Enter.
    step(cx, window, |window, cx| {
        window.render_frame(cx);
        window.click("layer-toggle-frame-hero", cx);
        window.render_frame(cx);
        window.click("layer-row-text-title", cx);
    });
    step(cx, window, |window, cx| {
        window.render_frame(cx);
        let tb = app
            .read(cx)
            .scene()
            .unwrap()
            .get("text-title")
            .unwrap()
            .world
            .unwrap();
        let center = Point::new((tb.min.x + tb.max.x) * 0.5, (tb.min.y + tb.max.y) * 0.5);
        let t_hit = world_to_window_pt(window, &app, cx, center);
        let vp_origin = window.find("canvas-viewport").bounds().origin;
        gpui_kit::test::TestWindowExt::click_with_options(
            window,
            "canvas-viewport",
            gpui_kit::test::ClickOptions::new()
                .with_offset(point(t_hit.x - vp_origin.x, t_hit.y - vp_origin.y))
                .with_count(2),
            cx,
        );
        window.render_frame(cx);
    });
    step(cx, window, |window, cx| {
        window.press("ctrl-a", cx);
        window.input("Saved On Switch", cx);
        window.click("nav-tab-Documents", cx);
        window.render_frame(cx);
    });
    step(cx, window, |window, cx| {
        window.click("nav-tab-Canvas", cx);
        window.render_frame(cx);
        assert_eq!(
            app.read(cx)
                .scene()
                .unwrap()
                .get("text-title")
                .unwrap()
                .node
                .text,
            "Saved On Switch",
            "uncommitted inline text edit must persist on surface switch"
        );
    });

    // 2. Dirty inspector numeric edit persists when switching layers via rail, and Escape reverts without deselecting.
    step(cx, window, |window, cx| {
        window.click("layer-row-rect-card", cx);
    });
    step(cx, window, |window, cx| {
        window.render_frame(cx);
        window.click("inspector-w", cx);
    });
    step(cx, window, |window, cx| {
        window.press("ctrl-a", cx);
        window.input("333", cx);
        window.click("layer-row-ellipse-badge", cx);
    });
    step(cx, window, |window, cx| {
        window.render_frame(cx);
        assert_eq!(
            app.read(cx)
                .scene()
                .unwrap()
                .get("rect-card")
                .unwrap()
                .local
                .unwrap()
                .width(),
            333.0,
            "dirty inspector width must commit when clicking another layer"
        );
        window.click("layer-row-rect-card", cx);
    });
    step(cx, window, |window, cx| {
        window.render_frame(cx);
        window.click("inspector-w", cx);
    });
    step(cx, window, |window, cx| {
        window.press("ctrl-a", cx);
        window.input("999", cx);
        window.press("escape", cx);
        window.render_frame(cx);
        assert_eq!(
            app.read(cx).selected_layer_id(),
            Some("rect-card"),
            "Escape in inspector input must keep layer selected"
        );
        assert_eq!(
            window.find("inspector-w").value(),
            Some("333"),
            "Escape in inspector input must revert to committed width"
        );
    });
}

#[gpui_kit::test]
fn canvas_narrow_viewport_toolbar_does_not_overlap_zoom_controls(cx: &mut TestAppContext) {
    let (window, app, project_id) = mount_test_app(cx);
    seed_canvas(cx, window, &app, &project_id);

    cx.simulate_window_resize(window.into(), size(px(960.0), px(640.0)));
    step(cx, window, |window, cx| {
        window.render_frame(cx);
        let tb = window.find("canvas-toolbar").bounds();
        let zoom_left = window.find("zoom-out").bounds().left() - px(4.0);
        let zoom_top = window.find("zoom-out").bounds().top() - px(4.0);
        assert!(
            tb.right() <= zoom_left || tb.bottom() <= zoom_top,
            "canvas-toolbar ({:?}) overlaps zoom-controls ({:?})",
            tb,
            zoom_left
        );
    });
}

#[gpui_kit::test]
fn canvas_marquee_select_and_undo_cancels_mid_drag(cx: &mut TestAppContext) {
    let (window, app, project_id) = mount_test_app(cx);
    seed_canvas(cx, window, &app, &project_id);

    step(cx, window, |window, cx| {
        window.render_frame(cx);
        let hero_b = app
            .read(cx)
            .scene()
            .unwrap()
            .get("frame-hero")
            .unwrap()
            .world
            .unwrap();
        let p0 = world_to_window_pt(
            window,
            &app,
            cx,
            Point::new(hero_b.min.x - 20.0, hero_b.min.y - 20.0),
        );
        let p1 = world_to_window_pt(
            window,
            &app,
            cx,
            Point::new(hero_b.max.x + 20.0, hero_b.max.y + 20.0),
        );
        window.drag(p0, p1, cx);
    });

    step(cx, window, |window, cx| {
        window.render_frame(cx);
        let sel = app.read(cx).selected_layer_ids();
        assert!(
            sel.contains(&"frame-hero".to_string())
                && sel.contains(&"rect-card".to_string())
                && sel.contains(&"ellipse-badge".to_string()),
            "marquee drag must select frame-hero, rect-card, and ellipse-badge, got {sel:?}"
        );

        // Nudge right once so Undo has an entry, then start a drag on rect-card and trigger Ctrl+Z mid-drag.
        window.press("right", cx);
    });

    step(cx, window, |window, cx| {
        window.render_frame(cx);
        let rect_b = app
            .read(cx)
            .scene()
            .unwrap()
            .get("rect-card")
            .unwrap()
            .world
            .unwrap();
        let start = world_to_window_pt(
            window,
            &app,
            cx,
            Point::new(
                (rect_b.min.x + rect_b.max.x) * 0.5,
                (rect_b.min.y + rect_b.max.y) * 0.5,
            ),
        );
        let moved = point(start.x + px(40.0), start.y + px(25.0));
        let vp = app.read(cx).viewport().clone();
        vp.update(cx, |v, cx| {
            v.on_mouse_down(
                gpui_kit::MouseButton::Left,
                start,
                gpui_kit::Modifiers::default(),
                1,
                window,
                cx,
            );
            v.handle_mouse_move(
                &gpui_kit::MouseMoveEvent {
                    position: moved,
                    pressed_button: Some(gpui_kit::MouseButton::Left),
                    modifiers: gpui_kit::Modifiers::default(),
                },
                cx,
            );
        });
        assert!(vp.read(cx).is_dragging());
        window.press("ctrl-z", cx);
        assert!(
            !vp.read(cx).is_dragging(),
            "Undo mid-drag must cancel active canvas drag so mouse-up does not commit stale delta"
        );
    });
}

fn project_from_json(v: serde_json::Value) -> ProjectEntry {
    serde_json::from_value(v).expect("ProjectEntry json")
}

/// How long a test waits for a real server. Only a failing test waits this long.
const LIVE_WAIT: std::time::Duration = std::time::Duration::from_secs(30);

fn wait_for_ui<F>(cx: &mut TestAppContext, what: &str, mut pred: F)
where
    F: FnMut(&gpui_kit::App) -> bool,
{
    let deadline = std::time::Instant::now() + LIVE_WAIT;
    loop {
        cx.run_until_parked();
        if cx.update(|cx| pred(cx)) {
            return;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "timed out waiting for: {what}"
        );
        std::thread::sleep(std::time::Duration::from_millis(15));
    }
}

struct EphemeralRelay {
    url: String,
    stop: Option<tokio::sync::oneshot::Sender<()>>,
    _thread: Option<std::thread::JoinHandle<()>>,
}

impl EphemeralRelay {
    fn start(dir: &std::path::Path) -> Self {
        let db_path = dir.join("relay.db");
        let app = cboard_relay::build_router(cboard_relay::RelayConfig {
            db_path,
            admin_key: None,
        })
        .unwrap();
        let (addr_tx, addr_rx) = std::sync::mpsc::channel();
        let (stop_tx, stop_rx) = tokio::sync::oneshot::channel::<()>();
        let thread = std::thread::spawn(move || {
            let rt = tokio::runtime::Builder::new_multi_thread()
                .worker_threads(2)
                .enable_all()
                .build()
                .unwrap();
            rt.block_on(async move {
                let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
                let addr = listener.local_addr().unwrap();
                let _ = addr_tx.send(format!("http://{addr}"));
                let _ = cboard_relay::serve(listener, app, async move {
                    let _ = stop_rx.await;
                })
                .await;
            });
        });
        let url = addr_rx.recv().unwrap();
        Self {
            url,
            stop: Some(stop_tx),
            _thread: Some(thread),
        }
    }

    /// Probes the relay over HTTP without touching SQLite: `verify_room_token` returns
    /// 401 when the room exists (wrong bearer token) and 404 when it has been deleted.
    fn room_exists(&self, rt: &tokio::runtime::Runtime, room_id: &str) -> bool {
        let url = format!("{}/rooms/{room_id}/blobs/{}", self.url, "0".repeat(64));
        let status = rt
            .block_on(async move {
                reqwest::Client::new()
                    .get(url)
                    .header("Authorization", "Bearer existence-probe")
                    .send()
                    .await
            })
            .expect("probe relay")
            .status()
            .as_u16();
        match status {
            401 => true,
            404 => false,
            other => panic!("unexpected relay probe status {other} for room {room_id}"),
        }
    }
}

impl Drop for EphemeralRelay {
    fn drop(&mut self) {
        if let Some(tx) = self.stop.take() {
            let _ = tx.send(());
        }
        if let Some(handle) = self._thread.take() {
            let _ = handle.join();
        }
    }
}

#[gpui_kit::test]
fn home_hub_lifecycle_badges_reset_and_zero_topbar_shift(cx: &mut TestAppContext) {
    use cboard_desktop_gpui::model::ConnState;

    let temp = tempfile::tempdir().unwrap();
    let prefs_path = temp.path().join(GPUI_PREFS_FILE);
    let cfg = LaunchConfig {
        prefs_path: Some(prefs_path.clone()),
        ..LaunchConfig::default()
    };

    cx.update(|cx| {
        gpui_kit::init(cx);
        register_keybindings(cx);
    });

    let mut app_entity = None;
    let window = cx.open_window(size(px(1280.0), px(820.0)), |window, cx| {
        let view = cx.new(|cx| CboardApp::new(cfg, false, window, cx));
        app_entity = Some(view.clone());
        Root::new(view, window, cx)
    });
    let app = app_entity.unwrap();

    let p_priv = "019a4000-0000-7000-8000-000000000101".to_owned();
    let p_pub = "019a4000-0000-7000-8000-000000000102".to_owned();
    let p_shared = "019a4000-0000-7000-8000-000000000103".to_owned();
    let p_arch = "019a4000-0000-7000-8000-000000000104".to_owned();

    let projects = vec![
        project_from_json(json!({
            "id": p_priv,
            "title": "Design Alpha",
            "visibility": "private",
            "owner_id": "u-local",
            "archived": false,
            "updated_at": "2026-04-15T09:30:45.123Z",
            "page_count": 2,
            "note_count": 1,
            "graph_node_count": 4,
            "synced": true
        })),
        project_from_json(json!({
            "id": p_pub,
            "title": "Public Spec",
            "visibility": "public",
            "owner_id": "u-local",
            "archived": false,
            "updated_at": null,
            "page_count": 0,
            "note_count": 0,
            "graph_node_count": 0,
            "synced": false
        })),
        project_from_json(json!({
            "id": p_shared,
            "title": "Team Shared",
            "visibility": "private",
            "owner_id": "u-other",
            "archived": false,
            "page_count": 1,
            "note_count": 0,
            "graph_node_count": 2,
            "synced": true
        })),
        project_from_json(json!({
            "id": p_arch,
            "title": "Archived Old",
            "visibility": "private",
            "owner_id": "u-local",
            "archived": true
        })),
    ];

    cx.update_window(window.into(), |_, _, cx| {
        app.update(cx, |a, cx| {
            a.set_session_principal_for_test("u-local");
            a.seed_for_test(projects, None, None, cx);
        });
    })
    .unwrap();

    step(cx, window, |window, cx| {
        window.render_frame(cx);
        // Scope count badges & card metrics/badges
        for label in ["All", "Owned", "Shared", "Public", "Archived"] {
            assert!(
                window.try_find(format!("scope-count-{label}")).is_some(),
                "missing scope-count-{label}"
            );
        }
        assert!(window
            .try_find(format!("project-counts-{p_priv}"))
            .is_some());
        assert!(window
            .try_find(format!("project-activity-{p_priv}"))
            .is_some());
        assert!(window
            .try_find(format!("project-synced-{p_priv}"))
            .is_some());
        assert!(
            window.try_find(format!("project-synced-{p_pub}")).is_none(),
            "unsynced project must not show Synced badge"
        );
        assert!(window.try_find("join-project-btn").is_some());

        // Capture Home top-bar X origins first to enforce zero horizontal shift across ALL surfaces.
        let home_xs = top_bar_xs(window);

        // Search filter
        window.click("home-search", cx);
        window.input("Public", cx);
        window.render_frame(cx);
        assert!(window.try_find(format!("project-card-{p_pub}")).is_some());
        assert!(window.try_find(format!("project-card-{p_priv}")).is_none());
        window.press("ctrl-a", cx);
        window.press("backspace", cx);
        window.render_frame(cx);

        // Open p_priv -> persists last_active_project
        window.click(format!("project-card-{p_priv}"), cx);
        window.render_frame(cx);
        assert_eq!(app.read(cx).current_surface(), Surface::Canvas);
        assert_eq!(app.read(cx).active_project_id(), Some(p_priv.as_str()));
        assert_eq!(
            load_prefs(&prefs_path).last_active_project.as_deref(),
            Some(p_priv.as_str())
        );
        assert_top_bar_at(window, &home_xs, "Home -> Canvas");

        for (tab, surface) in [
            ("nav-tab-Notebooks", Surface::Notebooks),
            ("nav-tab-Documents", Surface::Documents),
            ("nav-tab-Graph", Surface::Graph),
            ("settings-btn", Surface::Settings),
        ] {
            window.click(tab, cx);
            window.render_frame(cx);
            assert_eq!(app.read(cx).current_surface(), surface);
            assert_top_bar_at(window, &home_xs, tab);
        }

        // Open Share on Canvas, then navigate to Home -> clears active_project_id, share, panes,
        // reconciles conn, and preserves prefs.last_active_project.
        window.click("nav-tab-Canvas", cx);
        window.render_frame(cx);
        window.click("share-btn", cx);
        window.render_frame(cx);
        assert!(app.read(cx).share_state().is_some());
        window.click("brand-home-btn", cx);
        window.render_frame(cx);
        assert_eq!(app.read(cx).current_surface(), Surface::Home);
        assert_eq!(app.read(cx).active_project_id(), None);
        assert!(app.read(cx).share_state().is_none());
        assert_eq!(app.read(cx).active_page_id(), None);
        assert!(app.read(cx).scene().is_none());
        assert_eq!(app.read(cx).conn_state(), ConnState::Offline);
        assert_top_bar_at(window, &home_xs, "return to Home");
        assert_eq!(
            load_prefs(&prefs_path).last_active_project.as_deref(),
            Some(p_priv.as_str()),
            "navigating to Home must preserve prefs.last_active_project"
        );
        assert!(
            window
                .try_find(format!("project-last-opened-{p_priv}"))
                .is_some(),
            "Last opened badge must show on Home for prefs.last_active_project"
        );

        // Archiving last_active_project from Home (while active_project_id is None) MUST clear it in prefs.
        window.click(format!("project-settings-{p_priv}"), cx);
        window.click("project-settings-archive-btn", cx);
        window.click("modal-confirm-btn", cx);
        window.render_frame(cx);
        assert_eq!(
            load_prefs(&prefs_path).last_active_project,
            None,
            "archiving last_active_project from Home must clear gpui-prefs.json"
        );

        // Restore -> open -> return Home -> archive -> delete from Home clears last_active_project too.
        window.click("scope-Archived", cx);
        window.click(format!("project-settings-{p_priv}"), cx);
        window.click("project-settings-restore-btn", cx);
        window.click("scope-All", cx);
        window.click(format!("project-card-{p_priv}"), cx);
        window.click("brand-home-btn", cx);
        assert_eq!(
            load_prefs(&prefs_path).last_active_project.as_deref(),
            Some(p_priv.as_str())
        );
        window.click(format!("project-settings-{p_priv}"), cx);
        window.click("project-settings-archive-btn", cx);
        window.click("modal-confirm-btn", cx);
        window.click("scope-Archived", cx);
        window.click(format!("project-settings-{p_priv}"), cx);
        window.click("project-settings-delete-btn", cx);
        window.click("modal-input", cx);
        window.input("Design Alpha", cx);
        window.click("modal-confirm-btn", cx);
        assert_eq!(load_prefs(&prefs_path).last_active_project, None);

        // Create and rename lifecycle still works alongside the hub controls.
        window.click("new-project-btn", cx);
        window.click("modal-input", cx);
        window.input("Hub Created", cx);
        window.click("modal-confirm-btn", cx);
        let new_id = app
            .read(cx)
            .projects()
            .iter()
            .find(|p| p.title == "Hub Created")
            .unwrap()
            .id
            .clone();
        window.click("brand-home-btn", cx);
        window.click(format!("project-settings-{new_id}"), cx);
        window.click("modal-input", cx);
        window.press("ctrl-a", cx);
        window.input("Hub Renamed", cx);
        window.click("project-settings-rename-btn", cx);
        assert!(app
            .read(cx)
            .projects()
            .iter()
            .any(|p| p.id == new_id && p.title == "Hub Renamed"));
    });
}

#[gpui_kit::test]
fn relay_share_modal_lifecycle_and_shortcut_isolation(cx: &mut TestAppContext) {
    let (window, app, project_id) = mount_test_app(cx);
    seed_canvas(cx, window, &app, &project_id);
    app.update(cx, |a, _| a.set_session_principal_for_test("u-local"));

    step(cx, window, |window, cx| {
        window.render_frame(cx);
        window.click("layer-toggle-frame-hero", cx);
        window.render_frame(cx);
        window.click("layer-row-rect-card", cx);
    });

    step(cx, window, |window, cx| {
        window.render_frame(cx);
        assert_eq!(app.read(cx).selected_layer_id(), Some("rect-card"));
        let before_bounds = app
            .read(cx)
            .scene()
            .unwrap()
            .get("rect-card")
            .unwrap()
            .world
            .unwrap();
        let left_open_before = app.read(cx).sidebar_state().left_open;

        window.click("share-btn", cx);
        window.render_frame(cx);
        assert!(window.try_find("share-dialog").is_some());
        assert!(window.try_find("share-planned").is_some());
        assert!(window.try_find("share-relay-url").is_some());
        assert!(window.try_find("share-relay-create").is_some());

        // HTTP visibility read-only toggle works inside the same modal.
        let pub_before = app.read(cx).share_state().unwrap().public;
        window.click("share-visibility-toggle", cx);
        window.render_frame(cx);
        assert_ne!(app.read(cx).share_state().unwrap().public, pub_before);

        // There is no web page to link to.
        assert!(window.try_find("share-copy-link").is_none());

        // Empty relay URL validation -> error state while keeping modal open.
        window.click("share-relay-url", cx);
        window.press("ctrl-a", cx);
        window.press("backspace", cx);
        window.click("share-relay-create", cx);
        window.render_frame(cx);
        assert!(app.read(cx).share_state().unwrap().relay_error.is_some());
        assert!(window.try_find("share-relay-error").is_some());
        assert!(window.try_find("share-dialog").is_some());

        // Invalid URL scheme validation.
        window.click("share-relay-url", cx);
        window.input("ftp://not-a-relay", cx);
        window.click("share-relay-create", cx);
        window.render_frame(cx);
        assert!(app.read(cx).share_state().unwrap().relay_error.is_some());

        // Typing Backspace, arrows, Ctrl+Z, Ctrl+\ inside `share-relay-url` must leave Canvas untouched.
        window.click("share-relay-url", cx);
        window.press("ctrl-a", cx);
        window.input("http://127.0.0.1:19999", cx);
        window.press("left", cx);
        window.press("right", cx);
        window.press("backspace", cx);
        window.press("ctrl-z", cx);
        window.press("ctrl-\\", cx);
        window.render_frame(cx);

        assert_eq!(app.read(cx).selected_layer_id(), Some("rect-card"));
        assert_eq!(
            app.read(cx)
                .scene()
                .unwrap()
                .get("rect-card")
                .unwrap()
                .world
                .unwrap(),
            before_bounds,
            "editing share-relay-url must not move/delete selected Canvas layer"
        );
        assert_eq!(
            app.read(cx).sidebar_state().left_open,
            left_open_before,
            "Ctrl+\\ inside share-relay-url must not toggle sidebars"
        );

        // Escape closes modal.
        window.press("escape", cx);
        window.render_frame(cx);
        assert!(app.read(cx).share_state().is_none());

        // Backdrop click outside dialog also closes modal.
        window.click("share-btn", cx);
        window.render_frame(cx);
        assert!(window.try_find("share-dialog").is_some());
        gpui_kit::test::TestWindowExt::click_with_options(
            window,
            "share-backdrop",
            gpui_kit::test::ClickOptions::new().with_offset(point(px(8.0), px(8.0))),
            cx,
        );
        window.render_frame(cx);
        assert!(app.read(cx).share_state().is_none());
    });
}

#[gpui_kit::test]
fn relay_share_live_roundtrip_with_embedded_server_and_relay(cx: &mut TestAppContext) {
    use cboard_desktop_gpui::{api::ApiClient, runtime::EmbeddedServer};

    let relay_dir = tempfile::tempdir().unwrap();
    let server_dir = tempfile::tempdir().unwrap();
    let prefs_dir = tempfile::tempdir().unwrap();
    let prefs_path = prefs_dir.path().join(GPUI_PREFS_FILE);

    let relay = EphemeralRelay::start(relay_dir.path());
    let mut server = EmbeddedServer::start(server_dir.path(), Some(0)).unwrap();
    assert_ne!(server.port, 3847, "must use an ephemeral port");
    cx.executor().allow_parking();

    let api = ApiClient::new(server.base_url.clone()).unwrap();
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let project_id = rt
        .block_on(api.create_project("Relay Live Roundtrip", "private"))
        .unwrap()
        .id;

    let cfg = LaunchConfig {
        server_url: server.base_url.clone(),
        prefs_path: Some(prefs_path.clone()),
        ..LaunchConfig::default()
    };

    cx.update(|cx| {
        gpui_kit::init(cx);
        register_keybindings(cx);
    });

    let mut app_entity = None;
    let window = cx.open_window(size(px(1280.0), px(820.0)), |window, cx| {
        let view = cx.new(|cx| CboardApp::new(cfg, true, window, cx));
        app_entity = Some(view.clone());
        Root::new(view, window, cx)
    });
    let app = app_entity.unwrap();

    // Wait for project list to load from EmbeddedServer.
    wait_for_ui(cx, "projects loaded", |cx| {
        app.read(cx).projects().iter().any(|p| p.id == project_id)
    });

    // Open project on Canvas.
    step(cx, window, |window, cx| {
        window.render_frame(cx);
        window.click(format!("project-card-{project_id}"), cx);
    });
    wait_for_ui(cx, "project connected", |cx| {
        app.read(cx).active_project_id() == Some(project_id.as_str())
            && app.read(cx).conn_state() == cboard_desktop_gpui::model::ConnState::Live
    });

    // Open Share modal and wait for initial sync status (`synced == false`).
    step(cx, window, |window, cx| {
        window.render_frame(cx);
        window.click("share-btn", cx);
    });
    wait_for_ui(cx, "initial sync status loaded", |cx| {
        app.read(cx)
            .share_state()
            .and_then(|s| s.sync.as_ref())
            .is_some_and(|sync| !sync.synced)
    });

    // Create relay share link against the ephemeral in-process relay.
    let relay_url = relay.url.clone();
    step(cx, window, |window, cx| {
        window.render_frame(cx);
        window.click("share-relay-url", cx);
        window.press("ctrl-a", cx);
        window.input(&relay_url, cx);
        window.click("share-relay-create", cx);
    });
    wait_for_ui(cx, "relay share created", |cx| {
        app.read(cx).share_state().is_some_and(|s| {
            !s.relay_busy
                && s.sync
                    .as_ref()
                    .is_some_and(|sync| sync.synced && sync.invite_uri.is_some())
        })
    });

    let (room_1, invite_1) = cx.update(|cx| {
        let sync = app.read(cx).share_state().unwrap().sync.as_ref().unwrap();
        assert!(sync.updated_at.as_deref().is_some_and(|s| !s.is_empty()));
        let room = sync.room_id.clone().expect("room_id returned");
        let inv = sync.invite_uri.clone().expect("invite_uri returned");
        assert!(inv.starts_with("cboard://join?"));
        (room, inv)
    });
    assert!(relay.room_exists(&rt, &room_1));

    step(cx, window, |window, cx| {
        window.render_frame(cx);
        assert!(!app.read(cx).share_state().unwrap().invite_copied);
        window.click("share-copy-invite", cx);
        window.render_frame(cx);
        assert!(app.read(cx).share_state().unwrap().invite_copied);
    });

    // One click on either button only asks; Cancel leaves the link as it was.
    for button in ["share-relay-regenerate", "share-relay-revoke"] {
        step(cx, window, |window, cx| {
            window.click(button, cx);
            window.render_frame(cx);
            assert!(!app.read(cx).share_state().unwrap().relay_busy, "{button}");
            assert!(window.try_find("share-relay-confirm").is_some(), "{button}");
            assert!(window.try_find(button).is_none(), "{button}");
            window.click("share-relay-cancel", cx);
            window.render_frame(cx);
            assert!(window.try_find("share-relay-confirm").is_none(), "{button}");
            assert!(window.try_find(button).is_some(), "{button}");
        });
    }
    assert!(relay.room_exists(&rt, &room_1));

    // Regenerate -> mints a new room id and removes old room_1 on relay.
    step(cx, window, |window, cx| {
        window.click("share-relay-regenerate", cx);
        window.render_frame(cx);
        window.click("share-relay-confirm", cx);
    });
    wait_for_ui(cx, "relay share regenerated", |cx| {
        app.read(cx).share_state().is_some_and(|s| {
            !s.relay_busy
                && s.sync.as_ref().is_some_and(|sync| {
                    sync.synced
                        && sync.room_id.as_deref().is_some_and(|r| r != room_1)
                        && sync.invite_uri.as_deref().is_some_and(|i| i != invite_1)
                })
        })
    });
    let room_2 = cx.update(|cx| {
        app.read(cx)
            .share_state()
            .unwrap()
            .sync
            .as_ref()
            .unwrap()
            .room_id
            .clone()
            .unwrap()
    });
    assert!(!relay.room_exists(&rt, &room_1));
    assert!(relay.room_exists(&rt, &room_2));

    // Revoke -> clears sync status and removes room_2 on relay.
    step(cx, window, |window, cx| {
        window.click("share-relay-revoke", cx);
        window.render_frame(cx);
        window.click("share-relay-confirm", cx);
    });
    wait_for_ui(cx, "relay share revoked", |cx| {
        app.read(cx).share_state().is_some_and(|s| {
            !s.relay_busy
                && s.sync
                    .as_ref()
                    .is_some_and(|sync| !sync.synced && sync.invite_uri.is_none())
        })
    });
    assert!(!relay.room_exists(&rt, &room_2));

    // Returning to Home disconnects/clears active state and share while keeping last_active_project.
    step(cx, window, |window, cx| {
        window.click("brand-home-btn", cx);
        window.render_frame(cx);
        assert_eq!(app.read(cx).active_project_id(), None);
        assert!(app.read(cx).share_state().is_none());
        assert_eq!(
            app.read(cx).conn_state(),
            cboard_desktop_gpui::model::ConnState::Live
        );
        assert_eq!(
            load_prefs(&prefs_path).last_active_project.as_deref(),
            Some(project_id.as_str())
        );
    });

    server.shutdown();
}

#[gpui_kit::test]
fn join_project_modal_validation_and_offline_error(cx: &mut TestAppContext) {
    let (window, app, _project_id) = mount_test_app(cx);

    step(cx, window, |window, cx| {
        window.render_frame(cx);
        window.click("join-project-btn", cx);
        window.render_frame(cx);
        assert!(matches!(
            app.read(cx).active_modal(),
            Some(AppModal::JoinProject)
        ));
        assert!(window.try_find("modal-dialog").is_some());
        assert!(window.try_find("modal-input").is_some());
        assert_eq!(window.find("modal-confirm-btn").disabled(), Some(true));

        // Clicking confirm while input is empty must keep the modal open.
        window.click("modal-confirm-btn", cx);
        window.render_frame(cx);
        assert!(matches!(
            app.read(cx).active_modal(),
            Some(AppModal::JoinProject)
        ));

        // Submitting an invite while offline surfaces an error without closing the modal.
        window.click("modal-input", cx);
        window.input(
            "cboard://join?relay=http://127.0.0.1:1&room=r1&token=t1",
            cx,
        );
        window.render_frame(cx);
        assert_ne!(window.find("modal-confirm-btn").disabled(), Some(true));
        window.click("modal-confirm-btn", cx);
        window.render_frame(cx);
        assert!(window.try_find("modal-error").is_some());
        assert!(matches!(
            app.read(cx).active_modal(),
            Some(AppModal::JoinProject)
        ));

        window.click("modal-cancel-btn", cx);
        window.render_frame(cx);
        assert!(app.read(cx).active_modal().is_none());
    });
}

#[gpui_kit::test]
fn live_join_project_via_invite_and_partial_revoke_warning(cx: &mut TestAppContext) {
    use cboard_desktop_gpui::{api::ApiClient, runtime::EmbeddedServer};

    let relay_dir = tempfile::tempdir().unwrap();
    let server_a_dir = tempfile::tempdir().unwrap();
    let server_b_dir = tempfile::tempdir().unwrap();
    let prefs_dir = tempfile::tempdir().unwrap();
    let prefs_path = prefs_dir.path().join(GPUI_PREFS_FILE);

    let mut relay = Some(EphemeralRelay::start(relay_dir.path()));
    let mut server_a = EmbeddedServer::start(server_a_dir.path(), Some(0)).unwrap();
    let mut server_b = EmbeddedServer::start(server_b_dir.path(), Some(0)).unwrap();
    assert_ne!(server_a.port, 3847, "must use an ephemeral port");
    assert_ne!(server_b.port, 3847, "must use an ephemeral port");
    cx.executor().allow_parking();

    let api_a = ApiClient::new(server_a.base_url.clone()).unwrap();
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let relay_url = relay.as_ref().unwrap().url.clone();
    let (project_id, invite_uri) = rt.block_on(async {
        let proj = api_a
            .create_project("Shared Via Invite", "private")
            .await
            .unwrap();
        let sync = api_a
            .share_project_relay(&proj.id, &relay_url, None)
            .await
            .unwrap();
        (proj.id, sync.invite_uri.expect("invite_uri from share"))
    });

    let cfg = LaunchConfig {
        server_url: server_b.base_url.clone(),
        prefs_path: Some(prefs_path),
        ..LaunchConfig::default()
    };

    cx.update(|cx| {
        gpui_kit::init(cx);
        register_keybindings(cx);
    });

    let mut app_entity = None;
    let window = cx.open_window(size(px(1280.0), px(820.0)), |window, cx| {
        let view = cx.new(|cx| CboardApp::new(cfg, true, window, cx));
        app_entity = Some(view.clone());
        Root::new(view, window, cx)
    });
    let app = app_entity.unwrap();

    // Wait for initial empty project list load from server_b.
    wait_for_ui(cx, "server_b ready", |cx| {
        app.read(cx).conn_state() == cboard_desktop_gpui::model::ConnState::Live
    });

    // Join via invite modal on server_b.
    step(cx, window, |window, cx| {
        window.render_frame(cx);
        window.click("join-project-btn", cx);
        window.render_frame(cx);
        window.click("modal-input", cx);
        window.input(&invite_uri, cx);
        window.render_frame(cx);
        window.click("modal-confirm-btn", cx);
    });
    wait_for_ui(cx, "joined project opened", |cx| {
        app.read(cx).active_modal().is_none()
            && app.read(cx).active_project_id() == Some(project_id.as_str())
            && app.read(cx).projects().iter().any(|p| p.id == project_id)
    });

    // Open Share dialog and wait for synced status.
    step(cx, window, |window, cx| {
        window.render_frame(cx);
        window.click("share-btn", cx);
    });
    wait_for_ui(cx, "joined sync status loaded", |cx| {
        app.read(cx)
            .share_state()
            .and_then(|s| s.sync.as_ref())
            .is_some_and(|sync| sync.synced)
    });

    // Stop the relay so revoke completes locally with `remote_revoked: false, warning: Some(...)`.
    drop(relay.take());
    step(cx, window, |window, cx| {
        window.render_frame(cx);
        window.click("share-relay-revoke", cx);
        window.render_frame(cx);
        window.click("share-relay-confirm", cx);
    });
    wait_for_ui(cx, "partial revoke warning shown", |cx| {
        app.read(cx).share_state().is_some_and(|s| {
            !s.relay_busy
                && s.relay_warning.is_some()
                && s.sync.as_ref().is_some_and(|sync| !sync.synced)
        })
    });

    step(cx, window, |window, cx| {
        window.render_frame(cx);
        assert!(
            window.try_find("share-relay-warning").is_some(),
            "share-relay-warning banner must render on partial revoke"
        );
    });

    server_b.shutdown();
    server_a.shutdown();
}

#[gpui_kit::test]
fn share_prefills_project_relay_b_over_default_relay_a_and_ignores_stale_sync(
    cx: &mut TestAppContext,
) {
    use cboard_desktop_gpui::{
        api::{ApiClient, SyncInfo},
        prefs::{save_prefs, AppPrefs},
        runtime::EmbeddedServer,
    };

    let relay_b_dir = tempfile::tempdir().unwrap();
    let server_dir = tempfile::tempdir().unwrap();
    let prefs_dir = tempfile::tempdir().unwrap();
    let prefs_path = prefs_dir.path().join(GPUI_PREFS_FILE);

    let relay_b = EphemeralRelay::start(relay_b_dir.path());
    let mut server = EmbeddedServer::start(server_dir.path(), Some(0)).unwrap();
    assert_ne!(server.port, 3847, "must use an ephemeral port");
    cx.executor().allow_parking();

    // Seed prefs with relay-A as default_relay_url while project is actually shared on relay-B.
    save_prefs(
        &prefs_path,
        &AppPrefs {
            default_relay_url: Some("http://relay-a.invalid:9999".to_owned()),
            ..AppPrefs::default()
        },
    )
    .unwrap();

    let api = ApiClient::new(server.base_url.clone()).unwrap();
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let project_id = rt
        .block_on(async {
            let proj = api.create_project("Relay B Project", "private").await?;
            api.share_project_relay(&proj.id, &relay_b.url, None)
                .await?;
            Ok::<_, String>(proj.id)
        })
        .unwrap();

    let cfg = LaunchConfig {
        server_url: server.base_url.clone(),
        prefs_path: Some(prefs_path),
        ..LaunchConfig::default()
    };

    cx.update(|cx| {
        gpui_kit::init(cx);
        register_keybindings(cx);
    });

    let mut app_entity = None;
    let window = cx.open_window(size(px(1280.0), px(820.0)), |window, cx| {
        let view = cx.new(|cx| CboardApp::new(cfg, true, window, cx));
        app_entity = Some(view.clone());
        Root::new(view, window, cx)
    });
    let app = app_entity.unwrap();

    wait_for_ui(cx, "projects loaded", |cx| {
        app.read(cx).projects().iter().any(|p| p.id == project_id)
    });

    step(cx, window, |window, cx| {
        window.render_frame(cx);
        window.click(format!("project-card-{project_id}"), cx);
    });
    wait_for_ui(cx, "project connected", |cx| {
        app.read(cx).active_project_id() == Some(project_id.as_str())
    });

    step(cx, window, |window, cx| {
        window.render_frame(cx);
        window.click("share-btn", cx);
    });
    wait_for_ui(cx, "sync status loaded with relay-B", |cx| {
        app.read(cx)
            .share_state()
            .and_then(|s| s.sync.as_ref())
            .is_some_and(|sync| sync.synced)
    });

    step(cx, window, |window, cx| {
        window.render_frame(cx);
        assert_eq!(
            app.read(cx).share_relay_url_value_for_test(cx),
            relay_b.url,
            "Share dialog must prefill project's actual relay-B URL instead of default relay-A"
        );
    });

    // Inject a stale ShareSync from an older relay generation and confirm it cannot clobber st.sync or p.synced.
    let stale_gen = cx.update(|cx| app.read(cx).share_relay_gen_for_test().wrapping_sub(1));
    cx.update(|cx| {
        app.read(cx).send_share_sync_for_test(
            project_id.clone(),
            stale_gen,
            Ok(SyncInfo {
                synced: false,
                relay_url: Some("http://stale-relay.invalid:1234".to_owned()),
                ..SyncInfo::default()
            }),
        );
    });
    // Give the event loop a tick to drain the injected event.
    step(cx, window, |window, cx| {
        window.render_frame(cx);
    });
    cx.executor().run_until_parked();
    step(cx, window, |window, cx| {
        window.render_frame(cx);
        let st = app.read(cx).share_state().unwrap();
        assert!(
            st.sync.as_ref().is_some_and(|s| s.synced),
            "stale ShareSync must not overwrite st.sync"
        );
        assert_eq!(
            app.read(cx).share_relay_url_value_for_test(cx),
            relay_b.url,
            "stale ShareSync must not overwrite relay URL input"
        );
        assert!(
            app.read(cx)
                .projects()
                .iter()
                .find(|p| p.id == project_id)
                .unwrap()
                .synced,
            "stale ShareSync must not overwrite p.synced"
        );
    });

    // Confirm a relay mutation bumps share_relay_gen WITHOUT dropping in-flight
    // ShareMembers or ShareVisibility replies keyed on share_gen.
    let (dialog_gen_before, relay_gen_before) = cx.update(|cx| {
        let a = app.read(cx);
        (a.share_gen_for_test(), a.share_relay_gen_for_test())
    });
    step(cx, window, |window, cx| {
        window.click("share-relay-regenerate", cx);
        window.render_frame(cx);
        window.click("share-relay-confirm", cx);
    });
    let (dialog_gen_after, relay_gen_after) = cx.update(|cx| {
        let a = app.read(cx);
        (a.share_gen_for_test(), a.share_relay_gen_for_test())
    });
    assert_eq!(
        dialog_gen_after, dialog_gen_before,
        "relay mutation must not bump dialog share_gen"
    );
    assert_ne!(
        relay_gen_after, relay_gen_before,
        "relay mutation must bump share_relay_gen"
    );
    cx.update(|cx| {
        let a = app.read(cx);
        a.send_share_members_for_test(
            project_id.clone(),
            dialog_gen_before,
            Ok((
                Some("owner".to_owned()),
                vec![cboard_desktop_gpui::api::Member {
                    user_id: "u-inflight".to_owned(),
                    role: "editor".to_owned(),
                    email: Some("inflight@example.com".to_owned()),
                    display_name: Some("In-Flight Member".to_owned()),
                }],
            )),
        );
        a.send_share_visibility_for_test(
            project_id.clone(),
            dialog_gen_before,
            Ok("public".to_owned()),
        );
    });
    wait_for_ui(
        cx,
        "in-flight members and visibility applied across relay mutation",
        |cx| {
            app.read(cx).share_state().is_some_and(|st| {
                !st.relay_busy
                    && st.public
                    && st
                        .members
                        .as_ref()
                        .is_some_and(|ms| ms.iter().any(|m| m.user_id == "u-inflight"))
            })
        },
    );

    // A failed ShareSync refresh on the CURRENT relay generation must NOT wipe an already-known
    // synced state.
    let current_relay_gen = cx.update(|cx| app.read(cx).share_relay_gen_for_test());
    cx.update(|cx| {
        app.read(cx).send_share_sync_for_test(
            project_id.clone(),
            current_relay_gen,
            Err("transient refresh timeout".to_owned()),
        );
    });
    step(cx, window, |window, cx| {
        window.render_frame(cx);
    });
    cx.executor().run_until_parked();
    step(cx, window, |window, cx| {
        window.render_frame(cx);
        let st = app.read(cx).share_state().unwrap();
        assert!(
            st.sync
                .as_ref()
                .is_some_and(|s| s.synced && s.invite_uri.is_some()),
            "ShareSync(Err) must preserve already-known synced state and invite_uri"
        );
    });

    server.shutdown();
}

// ---- Closing the window ------------------------------------------------------------------------

/// Asks the window to close, as its X button does. True when it may close at once.
fn ask_to_close(cx: &mut TestAppContext, window: WindowHandle<Root>) -> bool {
    gpui_kit::VisualTestContext::from_window(window.into(), cx).simulate_close()
}

fn window_is_open(cx: &mut TestAppContext) -> bool {
    cx.update(|cx| !cx.windows().is_empty())
}

/// Lets timers and server replies run until `done`. Timers follow real time, so a slow server does
/// not look like one that gave no answer.
fn run_until(
    cx: &mut TestAppContext,
    what: &str,
    mut done: impl FnMut(&mut TestAppContext) -> bool,
) {
    let start = std::time::Instant::now();
    let mut last = start;
    loop {
        cx.run_until_parked();
        if done(cx) {
            return;
        }
        assert!(start.elapsed() < LIVE_WAIT, "timed out: {what}");
        std::thread::sleep(std::time::Duration::from_millis(15));
        let now = std::time::Instant::now();
        cx.executor().advance_clock(now.duration_since(last));
        last = now;
    }
}

/// Lets timers run until `done`, without waiting in real time: for tests without a server.
fn run_timers_until(
    cx: &mut TestAppContext,
    what: &str,
    mut done: impl FnMut(&mut TestAppContext) -> bool,
) {
    for _ in 0..200 {
        cx.run_until_parked();
        if done(cx) {
            return;
        }
        cx.executor()
            .advance_clock(std::time::Duration::from_millis(50));
    }
    panic!("not after ten seconds: {what}");
}

/// A notebook text box with "!" typed into it and not saved: its writes wait for an answer.
fn type_in_a_text_box(
    cx: &mut TestAppContext,
) -> (
    WindowHandle<Root>,
    Entity<cboard_desktop_gpui::notebooks_view::NotebooksView>,
) {
    let (window, app) = mount_notebooks(cx);
    step(cx, window, |window, cx| {
        open_beta(window, cx);
        window.click("nb-tool-text", cx);
        window.render_frame(cx);
        window.click("nb-block-7@1", cx);
        window.render_frame(cx);
        window.press("end", cx);
        window.input("!", cx);
    });
    let view = step(cx, window, |_, cx| {
        app.read(cx).notebooks_view().unwrap().clone()
    });
    view.update(cx, |v, _| {
        assert!(v.is_editing_block());
        v.hold_writes_for_test();
    });
    (window, view)
}

#[gpui_kit::test]
fn closing_with_nothing_unsaved_closes_at_once(cx: &mut TestAppContext) {
    let (window, _app) = mount_notebooks(cx);
    step(cx, window, open_beta);
    assert!(ask_to_close(cx, window));
}

#[gpui_kit::test]
fn closing_saves_the_text_box_being_typed_in_first(cx: &mut TestAppContext) {
    let (window, view) = type_in_a_text_box(cx);
    assert!(!ask_to_close(cx, window), "the text is not saved yet");
    view.update(cx, |v, cx| {
        assert_eq!(v.held_writes_for_test(), 1, "closing sent the text");
        v.answer_write_for_test(Ok(()), cx);
    });
    run_timers_until(cx, "the window closes", |cx| !window_is_open(cx));
    view.read_with(cx, |v, _| {
        let scene = v.server_scene_for_test();
        let block = scene.nodes.iter().find(|n| n.id == "7@1").unwrap();
        assert!(block.text.contains('!'), "got {:?}", block.text);
    });
}

#[gpui_kit::test]
fn closing_asks_when_a_save_gets_no_answer(cx: &mut TestAppContext) {
    let (window, _view) = type_in_a_text_box(cx);
    assert!(!ask_to_close(cx, window));
    cx.run_until_parked();
    assert!(!cx.has_pending_prompt(), "it waits before it asks");
    run_timers_until(cx, "the prompt", |cx| cx.has_pending_prompt());
    assert!(
        !ask_to_close(cx, window),
        "a second X does not skip the prompt"
    );

    cx.simulate_prompt_answer("Keep open");
    cx.run_until_parked();
    assert!(window_is_open(cx));

    assert!(!ask_to_close(cx, window));
    run_timers_until(cx, "the prompt again", |cx| cx.has_pending_prompt());
    cx.simulate_prompt_answer("Close anyway");
    cx.run_until_parked();
    assert!(!window_is_open(cx));
}

/// A server with one project, and the app open on it.
struct Live {
    server: cboard_desktop_gpui::runtime::EmbeddedServer,
    api: cboard_desktop_gpui::api::ApiClient,
    rt: tokio::runtime::Runtime,
    project: String,
    window: WindowHandle<Root>,
    app: Entity<CboardApp>,
    _dir: tempfile::TempDir,
}

/// `before` runs against the server before the app opens.
fn mount_live(
    cx: &mut TestAppContext,
    before: impl FnOnce(&cboard_desktop_gpui::api::ApiClient, &tokio::runtime::Runtime, &str),
) -> Live {
    use cboard_desktop_gpui::{api::ApiClient, runtime::EmbeddedServer};
    let dir = tempfile::tempdir().unwrap();
    let server = EmbeddedServer::start(dir.path(), Some(0)).unwrap();
    cx.executor().allow_parking();
    let api = ApiClient::new(server.base_url.clone()).unwrap();
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let project = rt
        .block_on(api.create_project("Live", "private"))
        .unwrap()
        .id;
    before(&api, &rt, &project);
    cx.update(|cx| {
        gpui_kit::init(cx);
        register_keybindings(cx);
    });
    let cfg = LaunchConfig {
        server_url: server.base_url.clone(),
        prefs_path: Some(dir.path().join(GPUI_PREFS_FILE)),
        initial_project: Some(project.clone()),
        initial_surface: Some(Surface::Canvas),
        ..LaunchConfig::default()
    };
    let mut app = None;
    let window = cx.open_window(size(px(1280.0), px(820.0)), |window, cx| {
        let view = cx.new(|cx| CboardApp::new(cfg, true, window, cx));
        app = Some(view.clone());
        Root::new(view, window, cx)
    });
    let app = app.unwrap();
    run_until(cx, "the project connects", |cx| {
        app.read_with(cx, |a, _| {
            a.conn_state() == cboard_desktop_gpui::model::ConnState::Live
        })
    });
    Live {
        server,
        api,
        rt,
        project,
        window,
        app,
        _dir: dir,
    }
}

#[gpui_kit::test]
fn closing_right_after_typing_in_a_document_saves_the_text(cx: &mut TestAppContext) {
    // Opening it also covers a loop: with a server, My documents used to redraw without end.
    let mut live = mount_live(cx, |api, rt, project| {
        rt.block_on(async {
            let ops = cboard_desktop_gpui::notebooks_model::create_document_ops("Doc");
            api.write_scene_ops(project, ops).await.unwrap();
            let scene = api.fetch_notes_scene(project, None).await.unwrap();
            let doc = scene.nodes.iter().find(|n| n.kind == "NotebookDoc");
            let scene = api
                .fetch_notes_scene(project, Some(&doc.unwrap().id))
                .await
                .unwrap();
            let page = scene.nodes.iter().find(|n| n.kind == "SpatialCanvas");
            let mut ops = cboard_notes::notes::add_block_ops(&page.unwrap().id, Some(0), None);
            ops[0]["text"] = json!("First");
            api.write_scene_ops(project, ops).await.unwrap();
        });
    });
    let (window, app) = (live.window, live.app.clone());
    app.update(cx, |a, cx| a.switch_surface(Surface::Documents, None, cx));
    let block = |cx: &gpui_kit::App| {
        let view = app.read(cx).user_docs_view()?.read(cx);
        let page = view.state().pages.first()?;
        page.blocks.first().map(|b| b.id.clone())
    };
    run_until(cx, "the document opens", |cx| {
        step(cx, window, |window, cx| window.render_frame(cx));
        cx.update(|cx| block(cx).is_some())
    });
    step(cx, window, |window, cx| {
        window.render_frame(cx);
        window.click(format!("doc-block-{}", block(cx).unwrap()), cx);
        window.render_frame(cx);
        window.press("end", cx);
        window.input(" and last words", cx);
    });
    assert!(!ask_to_close(cx, window), "the save delay has not passed");
    run_until(cx, "the window closes", |cx| !window_is_open(cx));
    let texts: Vec<String> = live
        .rt
        .block_on(async {
            let scene = live
                .api
                .fetch_notes_scene(&live.project, None)
                .await
                .unwrap();
            let doc = scene.nodes.iter().find(|n| n.kind == "NotebookDoc");
            live.api
                .fetch_notes_scene(&live.project, Some(&doc.unwrap().id))
                .await
                .unwrap()
        })
        .nodes
        .into_iter()
        .map(|n| n.text)
        .collect();
    assert!(
        texts.iter().any(|t| t == "First and last words"),
        "the server has {texts:?}"
    );
    live.server.shutdown();
}

#[gpui_kit::test]
fn closing_asks_when_a_save_fails(cx: &mut TestAppContext) {
    let mut live = mount_live(cx, |_, _, _| {});
    let (window, app) = (live.window, live.app.clone());
    app.update(cx, |a, cx| {
        a.switch_surface(Surface::Notebooks, None, cx);
    });
    run_until(cx, "the empty list", |cx| {
        step(cx, window, |window, cx| {
            window.render_frame(cx);
            window.try_find("nb-empty").is_some()
        })
    });
    live.server.shutdown();
    step(cx, window, |window, cx| window.click("nb-new", cx));
    assert!(!ask_to_close(cx, window));
    run_until(cx, "the prompt", |cx| cx.has_pending_prompt());
    assert!(window_is_open(cx));
}

#[gpui_kit::test]
fn a_notebook_created_from_another_surface_waits_for_the_list_to_name_it(cx: &mut TestAppContext) {
    let mut live = mount_live(cx, |api, rt, project| {
        let ops = cboard_desktop_gpui::notebooks_model::create_notebook_ops("Notebook 1");
        rt.block_on(api.write_scene_ops(project, ops)).unwrap();
    });
    let (window, app) = (live.window, live.app.clone());
    app.update(cx, |a, cx| a.create_notes(false, None, cx));
    step(cx, window, |window, cx| window.render_frame(cx));
    let titles = |cx: &mut TestAppContext| {
        app.read_with(cx, |a, cx| {
            let mut t: Vec<String> = a
                .notebooks_view()
                .map(|v| {
                    v.read(cx)
                        .state()
                        .list
                        .iter()
                        .map(|n| n.title.clone())
                        .collect()
                })
                .unwrap_or_default();
            t.sort();
            t
        })
    };
    run_until(cx, "both notebooks", |cx| titles(cx).len() == 2);
    assert_eq!(titles(cx), ["Notebook 1", "Notebook 2"]);
    live.server.shutdown();
}

fn layer_ids(app: &Entity<CboardApp>, cx: &gpui_kit::App) -> Vec<String> {
    let scene = app.read(cx).scene().unwrap().clone();
    scene.layers().iter().map(|l| l.node.id.clone()).collect()
}

fn world_of(app: &Entity<CboardApp>, cx: &gpui_kit::App, id: &str) -> Aabb {
    app.read(cx)
        .scene()
        .unwrap()
        .get(id)
        .unwrap()
        .world
        .unwrap()
}

fn select(
    cx: &mut TestAppContext,
    window: WindowHandle<Root>,
    app: &Entity<CboardApp>,
    ids: &[&str],
) {
    step(cx, window, |window, cx| {
        let ids = ids.iter().map(|s| (*s).to_owned()).collect();
        app.update(cx, |app, cx| app.select_layers(ids, false, cx));
        window.render_frame(cx);
    });
}

#[gpui_kit::test]
fn canvas_select_all_duplicate_copy_and_paste(cx: &mut TestAppContext) {
    let (window, app, project_id) = mount_test_app(cx);
    seed_canvas(cx, window, &app, &project_id);

    step(cx, window, |window, cx| {
        window.render_frame(cx);
        window.click_at("canvas-viewport", point(px(12.0), px(120.0)), cx);
    });
    let before = step(cx, window, |window, cx| {
        window.render_frame(cx);
        window.press("ctrl-a", cx);
        let before = layer_ids(&app, cx);
        assert_eq!(app.read(cx).selected_layer_ids(), before.as_slice());

        // A frame and its child both selected: the child goes with the frame, once.
        window.press("ctrl-d", cx);
        window.render_frame(cx);
        let after = layer_ids(&app, cx);
        assert_eq!(after.len(), before.len() * 2);
        let copies = app.read(cx).selected_layer_ids().to_vec();
        assert_eq!(copies.len(), 1);
        assert!(!before.contains(&copies[0]));
        assert_eq!(
            world_of(&app, cx, &copies[0]),
            Aabb::from_xywh(56.0, 56.0, 420.0, 280.0)
        );
        let scene = app.read(cx).scene().unwrap().clone();
        let children = scene.descendants(&copies[0]);
        assert_eq!(children.len(), 3);
        let shapes: Vec<_> = after
            .iter()
            .filter(|id| children.contains(id))
            .map(|id| scene.get(id).unwrap().node.clone())
            .collect();
        for (copy, original) in shapes.iter().zip(&before[1..]) {
            let original = &scene.get(original).unwrap().node;
            for (key, value) in original.meta.as_object().unwrap() {
                assert_eq!(copy.meta.get(key), Some(value), "{key}");
            }
            assert_eq!(copy.text, original.text);
        }
        before
    });

    step(cx, window, |window, cx| {
        // One undo step removes exactly the copies.
        window.press("ctrl-z", cx);
        window.render_frame(cx);
        assert_eq!(layer_ids(&app, cx), before);
        assert!(!app.read(cx).can_undo());
    });

    select(cx, window, &app, &["rect-card", "ellipse-badge"]);
    step(cx, window, |window, cx| {
        window.press("cmd-c", cx);
        // The originals change after the copy: the paste is what was copied.
        window.press("shift-right", cx);
        window.press("delete", cx);
        window.render_frame(cx);
        assert_eq!(layer_ids(&app, cx).len(), 2);

        window.press("ctrl-v", cx);
        window.render_frame(cx);
        let first = app.read(cx).selected_layer_ids().to_vec();
        assert_eq!(first.len(), 2);
        // The frame has not moved, so the copies stay inside it.
        let scene = app.read(cx).scene().unwrap().clone();
        assert!(first
            .iter()
            .all(|id| scene.get(id).unwrap().parent() == "frame-hero"));
        assert_eq!(
            world_of(&app, cx, &first[0]),
            Aabb::from_xywh(80.0, 80.0, 180.0, 110.0)
        );
        assert_eq!(
            world_of(&app, cx, &first[1]),
            Aabb::from_xywh(296.0, 88.0, 80.0, 80.0)
        );

        window.press("cmd-v", cx);
        window.render_frame(cx);
        let second = app.read(cx).selected_layer_ids().to_vec();
        assert_eq!(
            world_of(&app, cx, &second[0]),
            Aabb::from_xywh(96.0, 96.0, 180.0, 110.0)
        );
        assert_eq!(layer_ids(&app, cx).len(), 6);

        window.press("ctrl-z", cx);
        window.render_frame(cx);
        assert_eq!(layer_ids(&app, cx).len(), 4);
    });
}

#[gpui_kit::test]
fn canvas_copy_keys_stay_with_text_fields_and_paste_stays_in_its_project(cx: &mut TestAppContext) {
    let (window, app, project_id) = mount_test_app(cx);
    seed_canvas(cx, window, &app, &project_id);
    select(cx, window, &app, &["rect-card"]);
    step(cx, window, |window, cx| {
        window.press("ctrl-c", cx);
        window.render_frame(cx);
        window.click("inspector-w", cx);
    });
    step(cx, window, |window, cx| {
        let before = layer_ids(&app, cx);
        for key in ["ctrl-a", "ctrl-c", "ctrl-v", "ctrl-d"] {
            window.press(key, cx);
        }
        window.render_frame(cx);
        assert_eq!(layer_ids(&app, cx), before);
        assert_eq!(app.read(cx).selected_layer_ids(), ["rect-card"]);
        window.press("escape", cx);
        window.press("ctrl-k", cx);
        window.render_frame(cx);
        assert!(app.read(cx).is_palette_open());
        for key in ["ctrl-a", "ctrl-v", "ctrl-d"] {
            window.press(key, cx);
        }
        window.render_frame(cx);
        assert_eq!(layer_ids(&app, cx), before);
        assert_eq!(app.read(cx).selected_layer_ids(), ["rect-card"]);
    });

    // Another project of the same session: nothing is pasted.
    seed_canvas(cx, window, &app, "019a4000-0000-7000-8000-0000000000aa");
    step(cx, window, |window, cx| {
        window.press("escape", cx);
        window.render_frame(cx);
        window.click_at("canvas-viewport", point(px(12.0), px(120.0)), cx);
    });
    step(cx, window, |window, cx| {
        window.render_frame(cx);
        let before = layer_ids(&app, cx);
        window.press("ctrl-v", cx);
        window.render_frame(cx);
        assert_eq!(layer_ids(&app, cx), before);
        assert!(!app.read(cx).can_undo());
    });
}

/// The page of a live project as the server has it: `(parent title, kind, title, text, meta)`.
fn saved_layers(
    live: &Live,
    page: &str,
) -> Vec<(String, String, String, String, serde_json::Value)> {
    let scene = live
        .rt
        .block_on(live.api.fetch_scene(&live.project, Some(page)))
        .unwrap();
    let title_of = |id: &Option<String>| {
        let parent = scene.nodes.iter().find(|n| Some(&n.id) == id.as_ref());
        parent.map(|n| n.title.clone()).unwrap_or_default()
    };
    scene
        .nodes
        .iter()
        .filter(|n| n.id != page)
        .map(|n| {
            (
                title_of(&n.parent),
                n.kind.clone(),
                n.title.clone(),
                n.text.clone(),
                n.meta.clone(),
            )
        })
        .collect()
}

#[gpui_kit::test]
fn the_server_takes_a_duplicated_frame_whole_and_undo_removes_it(cx: &mut TestAppContext) {
    let page = std::cell::RefCell::new(String::new());
    let mut live = mount_live(cx, |api, rt, project| {
        rt.block_on(async {
            let ops = cboard_desktop_gpui::scene::create_page_ops("Page");
            let reply = api.write_scene_ops(project, ops).await.unwrap();
            let id = cboard_desktop_gpui::scene::created_page_id(&reply).unwrap();
            let ops = json!([
                {"op": "create", "kind": "Frame", "parent": id, "client_id": "f",
                 "meta": {"title": "Hero", "x": 40.0, "y": 40.0, "w": 400.0, "h": 280.0, "fill": "#ffffff"}},
                {"op": "create", "kind": "VectorPath", "parent": "$f", "client_id": "r",
                 "meta": {"title": "Card", "shape": "rect", "x": 20.0, "y": 20.0, "w": 120.0, "h": 80.0, "fill": "#2563eb"}},
                {"op": "create", "kind": "TextNode", "parent": "$f", "client_id": "t",
                 "meta": {"x": 20.0, "y": 120.0, "w": 160.0, "h": 24.0}, "text": "Trail map"},
            ]);
            api.write_scene_ops(project, ops).await.unwrap();
            *page.borrow_mut() = id;
        });
    });
    let page = page.into_inner();
    let (window, app) = (live.window, live.app.clone());
    let layers = |cx: &mut TestAppContext| {
        app.read_with(cx, |a, _| a.scene().map_or(0, |s| s.layers().len()))
    };
    run_until(cx, "the page opens", |cx| {
        step(cx, window, |window, cx| window.render_frame(cx));
        layers(cx) == 3
    });
    let before = saved_layers(&live, &page);
    assert_eq!(before.len(), 3);

    step(cx, window, |window, cx| {
        window.click_at("canvas-viewport", point(px(12.0), px(120.0)), cx);
        window.render_frame(cx);
        window.press("ctrl-a", cx);
        window.press("ctrl-d", cx);
    });
    run_until(cx, "the copies are saved", |cx| {
        layers(cx) == 6 && saved_layers(&live, &page).len() == 6
    });
    let mut after = saved_layers(&live, &page);
    assert_eq!(after.len(), 6);
    for layer in &before {
        let at = after.iter().position(|l| l == layer).expect("an original");
        after.remove(at);
    }
    // What is left are the copies: the same layers, the frame 16 px further.
    let mut expected = before.clone();
    for layer in expected.iter_mut().filter(|l| l.1 == "Frame") {
        layer.4["x"] = json!(56.0);
        layer.4["y"] = json!(56.0);
    }
    let sorted = |mut l: Vec<(String, String, String, String, serde_json::Value)>| {
        l.sort_by(|a, b| a.1.cmp(&b.1));
        l
    };
    assert_eq!(sorted(after), sorted(expected));

    step(cx, window, |window, cx| window.press("ctrl-z", cx));
    run_until(cx, "the copies are gone", |cx| {
        layers(cx) == 3 && saved_layers(&live, &page).len() == 3
    });
    assert_eq!(saved_layers(&live, &page), before);
    live.server.shutdown();
}

/// The window point at the middle of `id`, a little up and left so no handle is under it.
fn point_on(
    window: &gpui_kit::Window,
    app: &Entity<CboardApp>,
    cx: &gpui_kit::App,
    id: &str,
) -> gpui_kit::Point<gpui_kit::Pixels> {
    let b = world_of(app, cx, id);
    let middle = Point::new((b.min.x + b.max.x) / 2.0, (b.min.y + b.max.y) / 2.0);
    let at = world_to_window_pt(window, app, cx, middle);
    let origin = window.find("canvas-viewport").bounds().origin;
    point(at.x - origin.x, at.y - origin.y)
}

#[gpui_kit::test]
fn canvas_group_and_ungroup_by_keyboard_are_one_undo_step_each(cx: &mut TestAppContext) {
    let (window, app, project_id) = mount_test_app(cx);
    seed_canvas(cx, window, &app, &project_id);
    select(cx, window, &app, &["rect-card", "ellipse-badge"]);
    step(cx, window, |window, cx| {
        let before = layer_ids(&app, cx);
        let boxes: Vec<_> = before.iter().map(|id| world_of(&app, cx, id)).collect();
        let places = |cx: &gpui_kit::App| -> Vec<_> {
            before.iter().map(|id| world_of(&app, cx, id)).collect()
        };

        window.press("ctrl-g", cx);
        window.render_frame(cx);
        assert_eq!(layer_ids(&app, cx).len(), before.len() + 1);
        let group = app.read(cx).selected_layer_ids().to_vec();
        assert_eq!(group.len(), 1);
        let scene = app.read(cx).scene().unwrap().clone();
        assert_eq!(scene.get(&group[0]).unwrap().node.kind, "Group");
        assert_eq!(scene.get(&group[0]).unwrap().parent(), "frame-hero");
        assert_eq!(places(cx), boxes);

        window.press("ctrl-shift-g", cx);
        window.render_frame(cx);
        assert_eq!(layer_ids(&app, cx), before);
        assert_eq!(
            app.read(cx).selected_layer_ids(),
            ["rect-card", "ellipse-badge"]
        );
        assert_eq!(places(cx), boxes);

        window.press("ctrl-z", cx);
        window.render_frame(cx);
        assert_eq!(layer_ids(&app, cx).len(), before.len() + 1);
        window.press("ctrl-z", cx);
        window.render_frame(cx);
        assert_eq!(layer_ids(&app, cx), before);
        assert!(!app.read(cx).can_undo());
    });
    select(cx, window, &app, &["rect-card", "ellipse-badge"]);
    step(cx, window, |window, cx| {
        let before = layer_ids(&app, cx);
        window.press("cmd-g", cx);
        window.render_frame(cx);
        assert_eq!(layer_ids(&app, cx).len(), before.len() + 1);
        window.press("cmd-shift-g", cx);
        window.render_frame(cx);
        assert_eq!(layer_ids(&app, cx), before);
    });
}

#[gpui_kit::test]
fn canvas_group_keys_stay_with_text_fields_and_the_palette_groups(cx: &mut TestAppContext) {
    let (window, app, project_id) = mount_test_app(cx);
    seed_canvas(cx, window, &app, &project_id);
    select(cx, window, &app, &["rect-card"]);
    step(cx, window, |window, cx| {
        window.click("inspector-w", cx);
    });
    step(cx, window, |window, cx| {
        let before = layer_ids(&app, cx);
        for key in ["ctrl-g", "ctrl-shift-g"] {
            window.press(key, cx);
        }
        window.render_frame(cx);
        assert_eq!(layer_ids(&app, cx), before);
        window.press("escape", cx);
    });
    select(cx, window, &app, &["rect-card"]);
    // Enter reaches the palette after the step it is pressed in.
    for (typed, layers) in [("Group selection", 5), ("Ungroup", 4)] {
        step(cx, window, |window, cx| {
            window.press("ctrl-k", cx);
            window.render_frame(cx);
            window.input(typed, cx);
            window.render_frame(cx);
            window.press("enter", cx);
        });
        step(cx, window, |window, cx| {
            window.render_frame(cx);
            assert_eq!(layer_ids(&app, cx).len(), layers, "{typed}");
        });
    }
    step(cx, window, |_, cx| {
        assert_eq!(app.read(cx).selected_layer_ids(), ["rect-card"]);
    });
}

#[gpui_kit::test]
fn a_click_takes_the_group_and_a_double_click_goes_in(cx: &mut TestAppContext) {
    let (window, app, project_id) = mount_test_app(cx);
    seed_canvas(cx, window, &app, &project_id);
    select(cx, window, &app, &["rect-card", "ellipse-badge"]);
    let group = step(cx, window, |window, cx| {
        window.press("ctrl-g", cx);
        window.render_frame(cx);
        app.read(cx).selected_layer_ids()[0].clone()
    });
    select(cx, window, &app, &[]);

    let click = |cx: &mut TestAppContext, id: &str, clicks: usize| {
        let at = step(cx, window, |window, cx| point_on(window, &app, cx, id));
        let vp = app.read_with(cx, |a, _| a.viewport().clone());
        step(cx, window, |window, cx| {
            let origin = window.find("canvas-viewport").bounds().origin;
            let at = point(origin.x + at.x, origin.y + at.y);
            vp.update(cx, |vp, cx| {
                vp.on_mouse_down(
                    MouseButton::Left,
                    at,
                    Modifiers::default(),
                    clicks,
                    window,
                    cx,
                );
                vp.handle_mouse_up(MouseButton::Left, at, Modifiers::default(), cx);
            });
        });
        cx.run_until_parked();
        app.read_with(cx, |a, _| a.selected_layer_ids().to_vec())
    };
    assert_eq!(click(cx, "rect-card", 1), std::slice::from_ref(&group));
    assert_eq!(click(cx, "rect-card", 2), ["rect-card"]);
    assert_eq!(click(cx, "ellipse-badge", 1), ["ellipse-badge"], "inside");

    // The inspector moves a group with what is in it.
    select(cx, window, &app, &[group.as_str()]);
    let card = step(cx, window, |window, cx| {
        window.render_frame(cx);
        let card = world_of(&app, cx, "rect-card");
        window.click("inspector-x", cx);
        window.press("ctrl-a", cx);
        window.input("100", cx);
        window.press("enter", cx);
        card
    });
    step(cx, window, |window, cx| {
        window.render_frame(cx);
        let moved = world_of(&app, cx, "rect-card");
        // The group started at 24 in the frame.
        assert_eq!(moved.min.x, card.min.x + 76.0);
        assert_eq!(moved.min.y, card.min.y);
    });

    // Deleting what a group holds takes the group too, in one step.
    step(cx, window, |window, cx| {
        window.press("escape", cx);
        window.render_frame(cx);
        window.click_at("canvas-viewport", point(px(12.0), px(120.0)), cx);
    });
    select(cx, window, &app, &["rect-card", "ellipse-badge"]);
    step(cx, window, |window, cx| {
        window.press("delete", cx);
        window.render_frame(cx);
        assert_eq!(layer_ids(&app, cx), ["frame-hero", "text-title"]);
        window.press("ctrl-z", cx);
        window.render_frame(cx);
        assert_eq!(layer_ids(&app, cx).len(), 5);
    });
}

#[gpui_kit::test]
fn the_server_takes_a_group_and_an_ungroup_and_each_undoes_in_one_step(cx: &mut TestAppContext) {
    let page = std::cell::RefCell::new(String::new());
    let mut live = mount_live(cx, |api, rt, project| {
        rt.block_on(async {
            let ops = cboard_desktop_gpui::scene::create_page_ops("Page");
            let reply = api.write_scene_ops(project, ops).await.unwrap();
            let id = cboard_desktop_gpui::scene::created_page_id(&reply).unwrap();
            let ops = json!([
                {"op": "create", "kind": "Frame", "parent": id, "client_id": "f",
                 "meta": {"title": "Hero", "x": 40.0, "y": 40.0, "w": 400.0, "h": 280.0}},
                {"op": "create", "kind": "VectorPath", "parent": "$f",
                 "meta": {"title": "Card", "shape": "rect", "x": 20.0, "y": 20.0, "w": 120.0, "h": 80.0}},
                {"op": "create", "kind": "VectorPath", "parent": id,
                 "meta": {"title": "Loose", "shape": "rect", "x": 500.0, "y": 60.0, "w": 50.0, "h": 50.0}},
            ]);
            api.write_scene_ops(project, ops).await.unwrap();
            *page.borrow_mut() = id;
        });
    });
    let page = page.into_inner();
    let (window, app) = (live.window, live.app.clone());
    let layers = |cx: &mut TestAppContext| {
        app.read_with(cx, |a, _| a.scene().map_or(0, |s| s.layers().len()))
    };
    run_until(cx, "the page opens", |cx| {
        step(cx, window, |window, cx| window.render_frame(cx));
        layers(cx) == 3
    });
    // The page lists layers by parent and place, so this also compares the order.
    let before = saved_layers(&live, &page);
    let idle = |cx: &mut TestAppContext| {
        app.read_with(cx, |a, _| !a.status_pill_label().contains("queued"))
    };
    let settle = |cx: &mut TestAppContext, what: &str, live: &Live, count: usize| {
        run_until(cx, what, |cx| {
            idle(cx) && layers(cx) == count && saved_layers(live, &page).len() == count
        });
    };

    step(cx, window, |window, cx| {
        window.click_at("canvas-viewport", point(px(12.0), px(120.0)), cx);
        window.render_frame(cx);
        window.press("ctrl-a", cx);
        window.press("ctrl-g", cx);
    });
    settle(cx, "the group is saved", &live, 4);
    let grouped = saved_layers(&live, &page);
    let group = grouped.iter().find(|l| l.1 == "Group").unwrap();
    for (key, value) in [("x", 40.0), ("y", 40.0), ("w", 510.0), ("h", 280.0)] {
        assert_eq!(group.4[key], json!(value), "{key}");
    }

    step(cx, window, |window, cx| window.press("ctrl-z", cx));
    settle(cx, "the group is undone", &live, 3);
    assert_eq!(saved_layers(&live, &page), before);
    step(cx, window, |window, cx| window.press("ctrl-y", cx));
    settle(cx, "the group is redone", &live, 4);
    assert_eq!(saved_layers(&live, &page), grouped);

    step(cx, window, |window, cx| {
        let scene = app.read(cx).scene().unwrap().clone();
        let group = scene.layers().iter().find(|l| l.node.kind == "Group");
        let group = group.unwrap().node.id.clone();
        app.update(cx, |a, cx| a.select_layers(vec![group], false, cx));
        window.render_frame(cx);
        window.press("ctrl-shift-g", cx);
    });
    settle(cx, "the ungroup is saved", &live, 3);
    assert_eq!(saved_layers(&live, &page), before);
    step(cx, window, |window, cx| window.press("ctrl-z", cx));
    settle(cx, "the ungroup is undone", &live, 4);
    assert_eq!(saved_layers(&live, &page), grouped);
    live.server.shutdown();
}

// ---- Export ------------------------------------------------------------------------------

/// Answers the open save dialog with `choice` and lets the file be written.
fn answer_save_dialog(cx: &mut TestAppContext, choice: Option<std::path::PathBuf>) {
    cx.run_until_parked();
    assert!(cx.did_prompt_for_new_path(), "no save dialog was opened");
    cx.simulate_new_path_selection(|_| choice);
    cx.run_until_parked();
}

fn choose_export(cx: &mut TestAppContext, window: WindowHandle<Root>, id: &'static str) {
    step(cx, window, |window, cx| {
        window.render_frame(cx);
        window.click("doc-export", cx);
        window.render_frame(cx);
        window.click(id, cx);
    });
}

#[gpui_kit::test]
fn a_document_is_exported_with_the_text_still_being_typed(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("out.md");
    let (window, _app, view) = open_spec_document(cx);
    step(cx, window, |window, cx| {
        window.click("doc-block-7@1", cx);
        window.render_frame(cx);
        window.press("end", cx);
        window.input(" today", cx);
    });
    choose_export(cx, window, "doc-export-md");
    answer_save_dialog(cx, Some(path.clone()));
    assert_eq!(
        std::fs::read_to_string(&path).unwrap(),
        "# Goals\n\nShip it today\n"
    );
    cx.update(|cx| assert_eq!(view.read(cx).last_error(), None));
}

#[gpui_kit::test]
fn the_suggested_name_is_the_title_as_typed(cx: &mut TestAppContext) {
    use cboard_notes::export::ExportFormat;
    let (window, _app, view) = open_spec_document(cx);
    cx.update(|cx| {
        assert_eq!(
            view.read(cx).export_file_name(ExportFormat::Markdown, cx),
            "Spec.md"
        )
    });
    step(cx, window, |window, cx| {
        window.click("nb-header-title", cx);
        window.render_frame(cx);
        window.render_frame(cx);
        window.press("ctrl-a", cx);
        window.input("Q3: plan?", cx);
    });
    cx.update(|cx| {
        assert_eq!(
            view.read(cx).export_file_name(ExportFormat::Docx, cx),
            "Q3 plan.docx"
        )
    });
}

#[gpui_kit::test]
fn the_palette_exports_the_document_from_another_tab(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("out.docx");
    let (window, app, _view) = open_spec_document(cx);
    step(cx, window, |window, cx| {
        window.click("nav-tab-Canvas", cx);
        window.render_frame(cx);
        app.update(cx, |app, cx| app.open_palette(window, cx));
        window.render_frame(cx);
        window.input("export word", cx);
        window.press("enter", cx);
    });
    // The key's effect runs once the step above ends; the view is created by the next frame.
    step(cx, window, |window, cx| {
        window.render_frame(cx);
        window.render_frame(cx);
        assert_eq!(app.read(cx).current_surface(), Surface::Documents);
    });
    answer_save_dialog(cx, Some(path.clone()));
    let bytes = std::fs::read(&path).unwrap();
    assert!(bytes.starts_with(b"PK"), "not a zip file");
}

#[gpui_kit::test]
fn export_works_in_a_read_only_project_and_a_cancelled_dialog_writes_nothing(
    cx: &mut TestAppContext,
) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("out.md");
    let (window, _app, view) = open_spec_document(cx);
    cx.update(|cx| view.update(cx, |v, cx| v.set_editable(false, cx)));
    choose_export(cx, window, "doc-export-md");
    answer_save_dialog(cx, None);
    assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 0);
    cx.update(|cx| assert_eq!(view.read(cx).last_error(), None));

    choose_export(cx, window, "doc-export-md");
    answer_save_dialog(cx, Some(path.clone()));
    assert_eq!(
        std::fs::read_to_string(&path).unwrap(),
        "# Goals\n\nShip it\n"
    );
}

#[gpui_kit::test]
fn a_failed_export_says_why(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let taken = dir.path().join("taken.md");
    std::fs::create_dir(&taken).unwrap();
    let (window, _app, view) = open_spec_document(cx);
    choose_export(cx, window, "doc-export-md");
    answer_save_dialog(cx, Some(taken));
    step(cx, window, |window, cx| {
        window.render_frame(cx);
        assert!(window.try_find("nb-notice").is_some());
    });
    cx.update(|cx| {
        let error = view.read(cx).last_error().expect("a reason");
        assert!(error.starts_with("Could not export taken.md: "), "{error}");
    });
}

#[gpui_kit::test]
fn a_document_that_did_not_load_in_full_is_not_exported_in_part(cx: &mut TestAppContext) {
    let (window, app, project_id) = mount_test_app(cx);
    seed_canvas(cx, window, &app, &project_id);
    let mut scene = documents_scene();
    scene.truncated = true;
    cx.update(|cx| app.update(cx, |app, cx| app.seed_notebooks_for_test(scene, cx)));
    step(cx, window, |window, cx| {
        window.click("nav-tab-Documents", cx);
        window.render_frame(cx);
        window.click("docs-tab-mine", cx);
        window.render_frame(cx);
        window.render_frame(cx);
    });
    choose_export(cx, window, "doc-export-md");
    cx.run_until_parked();
    assert!(!cx.did_prompt_for_new_path());
    cx.update(|cx| {
        let view = app.read(cx).user_docs_view().unwrap().read(cx);
        assert_eq!(
            view.last_error().as_deref(),
            Some("Could not export: the document is too large to load in full")
        );
    });
}

fn click_export(
    cx: &mut TestAppContext,
    window: WindowHandle<Root>,
    button: &'static str,
    choice: &'static str,
) {
    step(cx, window, |window, cx| {
        window.render_frame(cx);
        window.click(button, cx);
    });
    step(cx, window, |window, cx| {
        window.render_frame(cx);
        window.click(choice, cx);
    });
}

fn files_in(dir: &std::path::Path) -> Vec<String> {
    let mut names: Vec<String> = std::fs::read_dir(dir)
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    names
}

fn mount_canvas(cx: &mut TestAppContext) -> (WindowHandle<Root>, Entity<CboardApp>) {
    let (window, app, project_id) = mount_test_app(cx);
    seed_canvas(cx, window, &app, &project_id);
    (window, app)
}

#[gpui_kit::test]
fn the_canvas_page_and_one_selected_frame_are_exported(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let (window, _app) = mount_canvas(cx);
    // The name typed has no extension: it gets the one of the format.
    click_export(cx, window, "canvas-export", "canvas-export-svg");
    answer_save_dialog(cx, Some(dir.path().join("page")));
    let svg = std::fs::read_to_string(dir.path().join("page.svg")).unwrap();
    assert!(
        svg.contains(">Native GPU</text>") && svg.contains(">Hero Frame</text>"),
        "{svg}"
    );

    step(cx, window, |window, cx| {
        window.render_frame(cx);
        window.click("layer-row-frame-hero", cx);
    });
    step(cx, window, |_, cx| {
        assert_eq!(_app.read(cx).selected_layer_id(), Some("frame-hero"));
    });
    click_export(cx, window, "canvas-export", "canvas-export-svg");
    answer_save_dialog(cx, Some(dir.path().join("frame.svg")));
    let svg = std::fs::read_to_string(dir.path().join("frame.svg")).unwrap();
    assert!(
        svg.contains(r#"width="420" height="280" viewBox="40 40 420 280""#),
        "{svg}"
    );
    assert!(!svg.contains("Hero Frame"), "its own title is outside it");
    assert_eq!(files_in(dir.path()), ["frame.svg", "page.svg"]);
}

#[gpui_kit::test]
fn a_file_the_dialog_did_not_ask_about_is_left_alone(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("page.png"), "mine").unwrap();
    let (window, _app) = mount_canvas(cx);
    click_export(cx, window, "canvas-export", "canvas-export-png");
    answer_save_dialog(cx, Some(dir.path().join("page")));
    assert_eq!(
        std::fs::read_to_string(dir.path().join("page.png")).unwrap(),
        "mine"
    );
    step(cx, window, |window, cx| {
        window.render_frame(cx);
        assert!(window.try_find("canvas-notice").is_some());
    });

    // Chosen by its full name, the dialog asked: it is replaced.
    click_export(cx, window, "canvas-export", "canvas-export-png");
    answer_save_dialog(cx, Some(dir.path().join("page.png")));
    let png = std::fs::read(dir.path().join("page.png")).unwrap();
    assert!(png.starts_with(b"\x89PNG"));
    step(cx, window, |window, cx| {
        window.render_frame(cx);
        assert!(window.try_find("canvas-notice").is_none());
    });
}

#[gpui_kit::test]
fn a_read_only_canvas_exports_the_text_still_in_the_editor(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let (window, app) = mount_canvas(cx);
    let vp = step(cx, window, |window, cx| {
        window.render_frame(cx);
        let vp = app.read(cx).viewport().clone();
        vp.update(cx, |v, cx| {
            v.request_inline_text_edit("text-title".into(), cx)
        });
        vp
    });
    step(cx, window, |window, cx| {
        window.render_frame(cx);
        window.render_frame(cx);
        window.press("ctrl-a", cx);
        window.input("Still typing", cx);
    });
    cx.update(|cx| vp.update(cx, |v, cx| v.set_editable(false, cx)));
    click_export(cx, window, "canvas-export", "canvas-export-svg");
    answer_save_dialog(cx, Some(dir.path().join("a.svg")));
    let svg = std::fs::read_to_string(dir.path().join("a.svg")).unwrap();
    assert!(svg.contains(">Still typing</text>"), "{svg}");
}

#[gpui_kit::test]
fn the_palette_exports_the_canvas_from_another_tab(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let (window, app) = mount_canvas(cx);
    step(cx, window, |window, cx| {
        window.render_frame(cx);
        window.click("nav-tab-Notebooks", cx);
        window.render_frame(cx);
        app.update(cx, |app, cx| app.open_palette(window, cx));
        window.render_frame(cx);
        window.input("export canvas pdf", cx);
        window.press("enter", cx);
    });
    step(cx, window, |window, cx| {
        window.render_frame(cx);
        window.render_frame(cx);
        assert_eq!(app.read(cx).current_surface(), Surface::Canvas);
    });
    answer_save_dialog(cx, Some(dir.path().join("c.pdf")));
    let pdf = std::fs::read(dir.path().join("c.pdf")).unwrap();
    assert!(pdf.starts_with(b"%PDF"));
}

#[gpui_kit::test]
fn a_notebook_is_exported_as_pdf_and_its_open_page_as_png(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let (window, app) = mount_notebooks(cx);
    step(cx, window, |window, cx| {
        window.render_frame(cx);
        window.click("nav-tab-Notebooks", cx);
        window.render_frame(cx);
        window.click("nb-row-2@1", cx);
    });
    step(cx, window, |window, cx| window.render_frame(cx));
    click_export(cx, window, "doc-export", "nb-export-pdf");
    answer_save_dialog(cx, Some(dir.path().join("beta")));
    let pdf = std::fs::read(dir.path().join("beta.pdf")).unwrap();
    assert!(pdf.starts_with(b"%PDF"));
    let pages = String::from_utf8_lossy(&pdf);
    assert!(pages.contains("/Count 2"), "both pages, in one file");

    click_export(cx, window, "doc-export", "nb-export-png");
    answer_save_dialog(cx, Some(dir.path().join("p.png")));
    let png = std::fs::read(dir.path().join("p.png")).unwrap();
    // The IHDR width and height: the page at 2x.
    assert_eq!(&png[16..24], [0, 0, 6, 0x60, 0, 0, 8, 0x40]);
    cx.update(|cx| {
        let view = app.read(cx).notebooks_view().unwrap().read(cx);
        assert_eq!(view.last_error(), None);
    });
}

#[gpui_kit::test]
fn a_notebook_export_has_the_box_still_being_typed_and_works_from_the_palette(
    cx: &mut TestAppContext,
) {
    let dir = tempfile::tempdir().unwrap();
    let (window, app) = mount_notebooks(cx);
    step(cx, window, |window, cx| {
        window.render_frame(cx);
        window.click("nav-tab-Notebooks", cx);
        window.render_frame(cx);
        window.click("nb-row-2@1", cx);
    });
    step(cx, window, |window, cx| {
        window.render_frame(cx);
        window.click("nb-tool-text", cx);
        window.render_frame(cx);
        window.click("nb-block-7@1", cx);
        window.render_frame(cx);
        window.press("ctrl-a", cx);
        window.input("unsaved words", cx);
    });
    let sheets = cx.update(|cx| {
        let view = app.read(cx).notebooks_view().unwrap().clone();
        view.read(cx).export_pages(cx)
    });
    assert_eq!(sheets.len(), 2);
    assert!(sheets[0]
        .blocks
        .iter()
        .any(|b| b.spans[0].text == "unsaved words"));

    step(cx, window, |window, cx| {
        window.render_frame(cx);
        window.click("nav-tab-Canvas", cx);
        window.render_frame(cx);
        app.update(cx, |app, cx| app.open_palette(window, cx));
        window.render_frame(cx);
        window.input("export notebook pdf", cx);
        window.press("enter", cx);
    });
    step(cx, window, |window, cx| {
        window.render_frame(cx);
        window.render_frame(cx);
        assert_eq!(app.read(cx).current_surface(), Surface::Notebooks);
    });
    answer_save_dialog(cx, Some(dir.path().join("n.pdf")));
    assert!(std::fs::read(dir.path().join("n.pdf"))
        .unwrap()
        .starts_with(b"%PDF"));
}

#[gpui_kit::test]
fn settings_relay_card_button_opens_the_share_dialog(cx: &mut TestAppContext) {
    let (window, app) = mount_notebooks(cx);
    step(cx, window, |window, cx| {
        window.click("settings-btn", cx);
        window.render_frame(cx);
        window.click("settings-nav-Remote / Relay", cx);
        window.render_frame(cx);
        window.click("settings-relay-share", cx);
        window.render_frame(cx);
        assert!(app.read(cx).share_state().is_some());
        assert!(window.try_find("share-dialog").is_some());
    });
}

#[gpui_kit::test]
fn settings_has_a_button_that_opens_the_log_folder(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let config = LaunchConfig {
        data_dir: Some(dir.path().to_path_buf()),
        ..LaunchConfig::default()
    };
    let (window, _app) = mount_notebooks_with(cx, config);
    step(cx, window, |window, cx| {
        window.click("settings-btn", cx);
        window.render_frame(cx);
        window.click("settings-open-logs", cx);
    });
    assert!(dir.path().join("logs").is_dir());
    let url = cx.opened_url().expect("folder opened");
    assert!(
        url.starts_with("file://") && url.ends_with("/logs/"),
        "{url}"
    );
}

/// Settings, with a status of the database copies from the embedded server.
fn settings_with_copies(
    cx: &mut TestAppContext,
    copies: &CopyStatus,
    dir: &std::path::Path,
) -> (WindowHandle<Root>, Entity<CboardApp>) {
    let config = LaunchConfig {
        data_dir: Some(dir.to_path_buf()),
        copies: Some(copies.clone()),
        ..LaunchConfig::default()
    };
    let (window, app) = mount_notebooks_with(cx, config);
    step(cx, window, |window, cx| {
        window.click("settings-btn", cx);
    });
    (window, app)
}

#[gpui_kit::test]
fn settings_shows_the_last_database_copy_and_opens_its_folder(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let copies = CopyStatus::default();
    copies.copied(Timestamp::from_unix_ms(1_768_046_400_000));
    let (window, _app) = settings_with_copies(cx, &copies, dir.path());
    step(cx, window, |window, cx| {
        window.render_frame(cx);
        assert!(window.try_find("settings-copies-last").is_some());
        assert!(window.try_find("settings-copies-error").is_none());
        window.click("settings-open-copies", cx);
    });
    assert!(dir.path().join("backups").is_dir());
    let url = cx.opened_url().expect("folder opened");
    assert!(url.ends_with("/backups/"), "{url}");
}

#[gpui_kit::test]
fn a_failed_database_copy_is_shown_in_settings_and_told_once(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let copies = CopyStatus::default();
    let (window, app) = settings_with_copies(cx, &copies, dir.path());
    let told = |cx: &mut TestAppContext| {
        cx.executor()
            .advance_clock(std::time::Duration::from_secs(10));
        cx.run_until_parked();
        cx.update(|cx| {
            app.read(cx)
                .toasts()
                .iter()
                .filter(|t| t.message.contains("not enough free space"))
                .count()
        })
    };
    copies.failed("not enough free space".into());
    assert_eq!(told(cx), 1);
    step(cx, window, |window, cx| {
        window.render_frame(cx);
        assert!(window.try_find("settings-copies-error").is_some());
        assert!(window.try_find("settings-copies-last").is_none());
    });
    // The next hour fails too.
    copies.failed("not enough free space".into());
    assert_eq!(told(cx), 0);
}

#[test]
fn the_database_copies_line_says_when_or_why_not() {
    let at = Some(Timestamp::from_unix_ms(1_768_046_400_000));
    assert_eq!(copies_line(at, None), "Last copy: 2026-01-10 12:00 UTC.");
    assert_eq!(
        copies_line(None, None),
        "No copy yet. The first is made a minute after start."
    );
    assert_eq!(
        copies_line(at, Some("not enough free space")),
        "The last copy failed: not enough free space"
    );
}

/// Opens `place` the way a link or a result in another tab does, and lets the views settle.
fn open_destination(
    cx: &mut TestAppContext,
    window: WindowHandle<Root>,
    app: &Entity<CboardApp>,
    to: Destination,
) {
    step(cx, window, |_, cx| {
        app.update(cx, |app, cx| app.open_destination(to, cx))
    });
    for _ in 0..4 {
        step(cx, window, |window, cx| window.render_frame(cx));
    }
}

fn note(document: bool, id: &str, page: Option<&str>, block: Option<&str>) -> Destination {
    Destination::Notes {
        document,
        id: id.into(),
        page: page.map(str::to_owned),
        block: block.map(str::to_owned),
    }
}

#[gpui_kit::test]
fn a_place_in_a_notebook_opens_its_page_and_text_box(cx: &mut TestAppContext) {
    let (window, app) = mount_notebooks(cx);
    open_destination(cx, window, &app, note(false, "2@1", Some("6@1"), None));
    step(cx, window, |_, cx| {
        assert_eq!(app.read(cx).current_surface(), Surface::Notebooks);
        let open = (Some("2@1".into()), Some("6@1".into()));
        assert_eq!(notebook_state(&app, cx), open);
        let view = app.read(cx).notebooks_view().unwrap().read(cx);
        assert!(view.scroll_top() > 500.0, "{}", view.scroll_top());
    });
    // The tab is open now: a text box names its page by itself.
    open_destination(cx, window, &app, note(false, "2@1", None, Some("7@1")));
    step(cx, window, |_, cx| {
        assert_eq!(notebook_state(&app, cx).1.as_deref(), Some("5@1"));
        let view = app.read(cx).notebooks_view().unwrap().read(cx);
        assert!(view.scroll_top() < 100.0, "{}", view.scroll_top());
    });
    // One that is gone says so and leaves the tab usable.
    open_destination(cx, window, &app, note(false, "99@1", None, None));
    step(cx, window, |window, cx| {
        assert!(window.try_find("nb-notice").is_some());
        assert_eq!(notebook_state(&app, cx).0.as_deref(), Some("1@1"));
    });
}

#[gpui_kit::test]
fn a_place_in_a_document_scrolls_to_its_text(cx: &mut TestAppContext) {
    let (window, app, project_id) = mount_test_app_with_config(cx, LaunchConfig::default());
    seed_canvas(cx, window, &app, &project_id);
    let mut scene = documents_scene();
    for i in 0..80 {
        scene.nodes.push(
            serde_json::from_value(json!({"id": format!("{}@2", i), "kind": "RichBlock",
                "parent": "5@1", "position": i + 2, "text": format!("Line {i}"),
                "meta": {"block": "paragraph"}}))
            .unwrap(),
        );
    }
    step(cx, window, |_, cx| {
        app.update(cx, |app, cx| app.seed_notebooks_for_test(scene, cx))
    });
    open_destination(
        cx,
        window,
        &app,
        note(true, "3@1", Some("5@1"), Some("70@2")),
    );
    step(cx, window, |window, cx| {
        assert_eq!(app.read(cx).current_surface(), Surface::Documents);
        assert!(app.read(cx).docs_mine());
        let top = f32::from(window.find("doc-block-70@2").bounds().top());
        assert!((0.0..600.0).contains(&top), "{top}");
    });
}

#[gpui_kit::test]
fn a_place_on_the_canvas_selects_its_layer(cx: &mut TestAppContext) {
    let (window, app) = mount_canvas(cx);
    step(cx, window, |window, cx| window.click("nav-tab-Graph", cx));
    let place = |page: &str, layer: &str| Destination::Canvas {
        page: page.into(),
        layer: Some(layer.into()),
    };
    open_destination(cx, window, &app, place("page-1", "rect-card"));
    step(cx, window, |_, cx| {
        let app = app.read(cx);
        assert_eq!(app.current_surface(), Surface::Canvas);
        assert_eq!(app.selected_layer_id(), Some("rect-card"));
    });
    open_destination(cx, window, &app, place("page-1", "deleted"));
    step(cx, window, |_, cx| {
        let toasts = app.read(cx).toasts();
        assert_eq!(toasts[0].message, "That layer is no longer here.");
        let id = toasts[0].id;
        app.update(cx, |a, cx| a.dismiss_toast(id, cx));
    });
    open_destination(cx, window, &app, place("gone", "x"));
    step(cx, window, |_, cx| {
        assert_eq!(app.read(cx).selected_layer_id(), Some("rect-card"));
        let toasts = app.read(cx).toasts();
        assert_eq!(toasts[0].message, "That page is no longer here.");
    });
}

#[gpui_kit::test]
fn leaving_my_documents_for_the_pages_from_agents_stops_its_editor(cx: &mut TestAppContext) {
    let (window, app, _) = open_spec_document(cx);
    step(cx, window, |window, cx| {
        window.click("doc-block-7@1", cx);
        window.render_frame(cx);
        assert!(app
            .read(cx)
            .user_docs_view()
            .unwrap()
            .read(cx)
            .is_editing_block());
        window.click("docs-tab-agents", cx);
    });
    step(cx, window, |window, cx| {
        window.render_frame(cx);
        window.press("ctrl-k", cx);
    });
    step(cx, window, |window, cx| {
        window.render_frame(cx);
        assert!(app.read(cx).is_palette_open());
        assert!(app.read(cx).user_docs_view().is_none());
    });
}
