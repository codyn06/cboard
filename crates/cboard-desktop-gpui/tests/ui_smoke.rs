use cboard_desktop_gpui::{
    modal_view::AppModal,
    model::{ProjectEntry, Surface},
    prefs::{load_prefs, ThemePreference, GPUI_PREFS_FILE},
    scene::{DesignPage, SceneNode, SceneResponse},
    shell_view::{register_keybindings, CboardApp, LaunchConfig},
    theme::AppThemeMode,
};
use gpui_kit::{
    base::Root, component::theme::Theme, px, size, test::TestWindowExt, AppContext as _, Entity,
    TestAppContext, WindowHandle,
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

        // Toggle Ash Dark -> Neutral Light
        window.click("theme-toggle-btn", cx);
        assert_eq!(app.read(cx).theme_mode(), AppThemeMode::Light);
        assert!(!Theme::global(cx).is_dark());

        // Click project card on Home -> navigates to Canvas
        window.click(format!("project-card-{project_id}"), cx);
        assert_eq!(app.read(cx).current_surface(), Surface::Canvas);

        // Switch across stub surfaces, Settings, and back to Home
        window.click("nav-tab-Notebooks", cx);
        assert_eq!(app.read(cx).current_surface(), Surface::Notebooks);
        window.click("nav-tab-Documents", cx);
        assert_eq!(app.read(cx).current_surface(), Surface::Documents);
        window.click("nav-tab-Graph", cx);
        assert_eq!(app.read(cx).current_surface(), Surface::Graph);
        window.click("settings-btn", cx);
        assert_eq!(app.read(cx).current_surface(), Surface::Settings);
        window.click("brand-home-btn", cx);
        assert_eq!(app.read(cx).current_surface(), Surface::Home);
    })
    .unwrap();
}

#[gpui_kit::test]
fn canvas_sidebars_palette_zoom_and_layer_selection(cx: &mut TestAppContext) {
    let (window, app, project_id) = mount_test_app(cx);
    seed_canvas(cx, window, &app, &project_id);

    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(app.read(cx).current_surface(), Surface::Canvas);
        assert!(app.read(cx).sidebar_state().left_open);
        assert!(app.read(cx).sidebar_state().right_open);

        // Collapse and restore sidebars via topbar button (same action as Ctrl+\)
        window.click("toggle-sidebars-btn", cx);
        assert!(!app.read(cx).sidebar_state().left_open);
        assert!(!app.read(cx).sidebar_state().right_open);
        window.click("toggle-sidebars-btn", cx);
        assert!(app.read(cx).sidebar_state().left_open);
        assert!(app.read(cx).sidebar_state().right_open);

        // Select a layer from the left Layers panel and verify inspector updates
        window.click("layer-row-rect-card", cx);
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
    })
    .unwrap();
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

        // Back to Home -> click card Rename button (must NOT open Canvas)
        window.click("brand-home-btn", cx);
        assert_eq!(app.read(cx).current_surface(), Surface::Home);
        window.click(format!("project-rename-{created_id}"), cx);
        assert_eq!(app.read(cx).current_surface(), Surface::Home);
        assert!(matches!(
            app.read(cx).active_modal(),
            Some(AppModal::RenameProject { .. })
        ));
        window.click("modal-input", cx);
        window.press("ctrl-a", cx);
        window.input("Alpha Renamed", cx);
        window.click("modal-confirm-btn", cx);
        assert!(app.read(cx).active_modal().is_none());
        assert!(app
            .read(cx)
            .projects()
            .iter()
            .any(|p| p.id == created_id && p.title == "Alpha Renamed"));

        // Archive with confirmation modal, then view Archived tab and Restore
        window.click(format!("project-archive-{created_id}"), cx);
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
        window.click(format!("project-restore-{created_id}"), cx);
        assert!(
            !app.read(cx)
                .projects()
                .iter()
                .find(|p| p.id == created_id)
                .unwrap()
                .archived
        );

        // Archive again, then test typed-name guard on Delete modal
        window.click("scope-All", cx);
        window.click(format!("project-archive-{created_id}"), cx);
        window.click("modal-confirm-btn", cx);
        window.click("scope-Archived", cx);
        window.click(format!("project-delete-{created_id}"), cx);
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

    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(app.read(cx).pages().len(), 2);
        assert_eq!(app.read(cx).active_page_id(), Some("page-1"));

        // Create page via '+' in LeftRailView
        window.click("new-page-btn", cx);
        assert_eq!(app.read(cx).pages().len(), 3);
        let p3_id = app.read(cx).active_page_id().unwrap().to_owned();
        assert_ne!(p3_id, "page-1");

        // Double-click page-1 opens rename modal; Escape closes it
        window.double_click("page-page-1", cx);
        assert!(matches!(
            app.read(cx).active_modal(),
            Some(AppModal::RenamePage { .. })
        ));
        window.press("escape", cx);
        assert!(app.read(cx).active_modal().is_none());

        // Rename via row action button
        window.click("page-rename-page-1", cx);
        window.click("modal-input", cx);
        window.press("ctrl-a", cx);
        window.input("System Map", cx);
        window.click("modal-confirm-btn", cx);
        assert_eq!(app.read(cx).pages()[0].title, "System Map");

        // Delete active page (p3_id) -> falls back cleanly to sibling
        window.click(format!("page-delete-{p3_id}"), cx);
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
        window.click("page-delete-page-2", cx);
        window.click("modal-confirm-btn", cx);
        assert_eq!(app.read(cx).pages().len(), 1);

        window.click("page-delete-page-1", cx);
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
    })
    .unwrap();
}
