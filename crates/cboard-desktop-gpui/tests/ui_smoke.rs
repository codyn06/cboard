use cboard_canvas::{Aabb, Point};
use cboard_desktop_gpui::{
    modal_view::AppModal,
    model::{ProjectEntry, Surface},
    prefs::{load_prefs, ThemePreference, GPUI_PREFS_FILE},
    scene::{CanvasTool, DesignPage, SceneNode, SceneResponse},
    shell_view::{register_keybindings, CboardApp, LaunchConfig},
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

        // Click project card on Home -> navigates to Canvas. Sidebar toggles sit on the inner edge
        // of their rails, below the top bar, so they never move the breadcrumb or right controls.
        window.click(format!("project-card-{project_id}"), cx);
        assert_eq!(app.read(cx).current_surface(), Surface::Canvas);
        window.render_frame(cx);
        let topbar_ids = [
            "brand-home-btn",
            "nav-tab-Canvas",
            "nav-tab-Graph",
            "palette-trigger",
            "settings-btn",
            "theme-toggle-btn",
        ];
        let topbar_x: Vec<_> = topbar_ids
            .iter()
            .map(|id| window.find(*id).bounds().origin.x)
            .collect();
        let topbar_bottom = window.find("nav-tab-Canvas").bounds().bottom();
        let left_toggle = window.find("toggle-left-sidebar-btn").bounds();
        let right_toggle = window.find("toggle-right-sidebar-btn").bounds();
        assert!(left_toggle.origin.y >= topbar_bottom);
        assert!(right_toggle.origin.y >= topbar_bottom);
        assert!(left_toggle.right() <= window.find("resize-left-rail").bounds().left());
        assert!(right_toggle.left() >= window.find("resize-right-rail").bounds().right());

        // Switch across Notebooks (none), Documents (left only), Graph (right only), Settings (none), Home (none)
        window.click("nav-tab-Notebooks", cx);
        assert_eq!(app.read(cx).current_surface(), Surface::Notebooks);
        window.render_frame(cx);
        assert!(window.try_find("toggle-left-sidebar-btn").is_none());
        assert!(window.try_find("toggle-right-sidebar-btn").is_none());

        let assert_topbar_stable = |window: &mut gpui_kit::Window| {
            for (id, x) in topbar_ids.iter().zip(&topbar_x) {
                assert_eq!(window.find(*id).bounds().origin.x, *x, "{id} shifted");
            }
        };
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

        // Remote/Relay Connect button stays aligned inside its section card bounds
        let relay_card = window.find("settings-sec-relay").bounds();
        let relay_btn = window.find("relay-connect-disabled").bounds();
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
    let (window, app, project_id) = mount_test_app(cx);
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(app.read(cx).current_surface(), Surface::Home);
        window.click("home-search", cx);
        window.input("Native!", cx);
        assert_eq!(window.find("home-search").value(), Some("Native!"));

        // Navigating to Canvas unmounts home-search and restores root focus so shortcuts still fire.
        window.click(format!("project-card-{project_id}"), cx);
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

        // Remote/Relay Connect button stays aligned inside its section card bounds
        let relay_card = window.find("settings-sec-relay").bounds();
        let relay_btn = window.find("relay-connect-disabled").bounds();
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
