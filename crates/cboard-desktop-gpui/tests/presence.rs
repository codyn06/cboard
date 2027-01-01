//! Presence in a shared project: who is shown, what is sent, and following someone's view.

use cboard_canvas::{Camera, Point};
use cboard_core::presence::{CursorState, Ephemeral, SelectionState, ViewState};
use cboard_desktop_gpui::{
    api::ApiClient,
    model::{ProjectEntry, Surface},
    prefs::ThemePreference,
    presence::{identities, EXPIRE_AFTER, HEARTBEAT, TICK},
    runtime::EmbeddedServer,
    scene::{create_page_ops, DesignPage, SceneNode, SceneResponse},
    shell_view::{register_keybindings, CboardApp, LaunchConfig},
};
use gpui_kit::{
    base::Root, point, px, size, test::TestWindowExt, AppContext as _, Entity, MouseButton,
    MouseMoveEvent, ScrollDelta, TestAppContext, WindowHandle,
};
use serde_json::json;
use std::time::Duration;

const PROJECT: &str = "019a4000-0000-7000-8000-000000000099";
const PEER: u64 = 4242;

struct Ui {
    window: WindowHandle<Root>,
    app: Entity<CboardApp>,
}

fn scene() -> SceneResponse {
    let page = |id: &str, title: &str| DesignPage {
        id: id.into(),
        title: title.into(),
    };
    SceneResponse {
        nodes: vec![SceneNode {
            id: "box".into(),
            kind: "Frame".into(),
            parent: Some("page-1".into()),
            position: 0,
            title: "Box".into(),
            text: String::new(),
            meta: json!({"x": 40.0, "y": 40.0, "w": 200.0, "h": 100.0}),
        }],
        truncated: false,
        canvases: vec!["page-1".into(), "page-2".into()],
        designs: vec!["page-1".into(), "page-2".into()],
        design_pages: vec![page("page-1", "One"), page("page-2", "Two")],
        styles: Default::default(),
        revision: None,
    }
}

/// The app with a canvas open, no server, in a project that is shared or not.
fn open(cx: &mut TestAppContext, synced: bool) -> Ui {
    cx.update(|cx| {
        gpui_kit::init(cx);
        register_keybindings(cx);
    });
    let mut app = None;
    let window = cx.open_window(size(px(1280.0), px(820.0)), |window, cx| {
        let view = cx.new(|cx| CboardApp::new(LaunchConfig::default(), false, window, cx));
        app = Some(view.clone());
        Root::new(view, window, cx)
    });
    let ui = Ui {
        window,
        app: app.unwrap(),
    };
    let project = ProjectEntry {
        id: PROJECT.into(),
        title: "Demo".into(),
        visibility: "private".into(),
        owner_id: "u-local".into(),
        synced,
        ..ProjectEntry::default()
    };
    ui.app.update(cx, |a, cx| {
        a.seed_for_test(vec![project], Some(PROJECT.into()), Some(scene()), cx)
    });
    frame(cx, &ui);
    ui
}

fn frame(cx: &mut TestAppContext, ui: &Ui) {
    cx.update_window(ui.window.into(), |_, window, cx| window.render_frame(cx))
        .unwrap();
    cx.run_until_parked();
}

fn pass(cx: &mut TestAppContext, ui: &Ui, time: Duration) {
    // In steps, so that every tick on the way runs.
    let mut left = time;
    while !left.is_zero() {
        let step = left.min(TICK);
        cx.executor().advance_clock(step);
        cx.run_until_parked();
        left -= step;
    }
    frame(cx, ui);
}

fn shows(cx: &mut TestAppContext, ui: &Ui, id: impl Into<String>) -> bool {
    let id: String = id.into();
    cx.update_window(ui.window.into(), |_, window, cx| {
        window.render_frame(cx);
        window.try_find(id).is_some()
    })
    .unwrap()
}

fn click(cx: &mut TestAppContext, ui: &Ui, id: impl Into<String>) {
    let id: String = id.into();
    cx.update_window(ui.window.into(), |_, window, cx| {
        window.render_frame(cx);
        window.click(id, cx);
    })
    .unwrap();
    cx.run_until_parked();
}

fn receive(cx: &mut TestAppContext, ui: &Ui, msg: Ephemeral) {
    ui.app.update(cx, |a, cx| a.receive_presence(msg, cx));
    cx.run_until_parked();
}

fn view(peer: u64, page: &str, x: f32, y: f32, zoom: f32) -> Ephemeral {
    Ephemeral::View(ViewState {
        peer,
        page_id: page.into(),
        x,
        y,
        zoom,
        following: 0,
    })
}

fn cursor(peer: u64, x: f32, y: f32) -> Ephemeral {
    Ephemeral::Cursor(CursorState {
        peer,
        x,
        y,
        node_id: None,
    })
}

fn sent(cx: &mut TestAppContext, ui: &Ui) -> Vec<Ephemeral> {
    ui.app.update(cx, |a, _| a.presence_sent_for_test())
}

fn camera(cx: &mut TestAppContext, ui: &Ui) -> Camera {
    cx.read(|cx| ui.app.read(cx).camera())
}

fn following(cx: &mut TestAppContext, ui: &Ui) -> Option<String> {
    cx.read(|cx| ui.app.read(cx).presence_following())
}

fn page(cx: &mut TestAppContext, ui: &Ui) -> Option<String> {
    cx.read(|cx| ui.app.read(cx).active_page_id().map(str::to_owned))
}

/// The scene point in the middle of the canvas.
fn center(cx: &mut TestAppContext, ui: &Ui) -> (f64, f64) {
    let bounds = cx
        .update_window(ui.window.into(), |_, window, cx| {
            window.render_frame(cx);
            window.find("canvas-viewport").bounds()
        })
        .unwrap();
    let mid = camera(cx, ui).screen_to_world(Point::new(
        f64::from(f32::from(bounds.size.width)) / 2.0,
        f64::from(f32::from(bounds.size.height)) / 2.0,
    ));
    (mid.x, mid.y)
}

fn chip(peer: u64) -> String {
    format!("presence-person-{peer}")
}

#[gpui_kit::test]
fn alone_shows_nothing_and_others_appear_by_name_until_they_go_quiet(cx: &mut TestAppContext) {
    let ui = open(cx, true);
    pass(cx, &ui, TICK * 2);
    assert!(!shows(cx, &ui, "presence-bar"), "alone");

    receive(cx, &ui, view(PEER, "page-1", 0.0, 0.0, 1.0));
    assert!(shows(cx, &ui, "presence-bar"));
    assert!(shows(cx, &ui, chip(PEER)));
    let people = cx.read(|cx| ui.app.read(cx).presence_people());
    assert_eq!(people.len(), 1);
    assert!(people[0].1.name.starts_with("Anonymous "));

    pass(cx, &ui, EXPIRE_AFTER + TICK);
    assert!(!shows(cx, &ui, "presence-bar"), "gone quiet");
}

#[gpui_kit::test]
fn nothing_is_sent_or_shown_for_a_project_that_is_not_shared(cx: &mut TestAppContext) {
    let ui = open(cx, false);
    receive(cx, &ui, view(PEER, "page-1", 0.0, 0.0, 1.0));
    pass(cx, &ui, HEARTBEAT * 2);
    assert_eq!(sent(cx, &ui), []);
    assert!(!shows(cx, &ui, "presence-bar"));
}

#[gpui_kit::test]
fn the_view_cursor_and_selection_are_sent_when_they_change(cx: &mut TestAppContext) {
    let ui = open(cx, true);
    pass(cx, &ui, TICK * 2);
    let first = sent(cx, &ui);
    assert!(
        matches!(&first[..], [Ephemeral::View(v)] if v.page_id == "page-1"),
        "{first:?}"
    );
    pass(cx, &ui, TICK * 4);
    assert_eq!(sent(cx, &ui), [], "still");

    let bounds = cx
        .update_window(ui.window.into(), |_, window, cx| {
            window.render_frame(cx);
            window.find("canvas-viewport").bounds()
        })
        .unwrap();
    // Many moves inside one tick go out as one.
    cx.update_window(ui.window.into(), |_, window, cx| {
        for dx in 0..10 {
            window.dispatch_event(
                gpui_kit::PlatformInput::MouseMove(MouseMoveEvent {
                    position: bounds.origin + point(px(100.0 + dx as f32), px(80.0)),
                    pressed_button: None,
                    modifiers: Default::default(),
                }),
                cx,
            );
        }
    })
    .unwrap();
    pass(cx, &ui, TICK);
    let moved = sent(cx, &ui);
    let cam = camera(cx, &ui);
    let world = cam.screen_to_world(Point::new(109.0, 80.0));
    match &moved[..] {
        [Ephemeral::Cursor(c)] => {
            assert!((f64::from(c.x) - world.x).abs() < 0.01, "{c:?}");
            assert!((f64::from(c.y) - world.y).abs() < 0.01, "{c:?}");
        }
        other => panic!("one cursor expected: {other:?}"),
    }

    ui.app
        .update(cx, |a, cx| a.select_layer(Some("box".into()), cx));
    pass(cx, &ui, TICK);
    assert!(matches!(
        &sent(cx, &ui)[..],
        [Ephemeral::Selection(s)] if s.node_ids == ["box"]
    ));
}

#[gpui_kit::test]
fn a_newcomer_is_told_who_is_here(cx: &mut TestAppContext) {
    let ui = open(cx, true);
    pass(cx, &ui, TICK * 2);
    sent(cx, &ui);
    receive(cx, &ui, view(PEER, "page-1", 0.0, 0.0, 1.0));
    pass(cx, &ui, TICK);
    assert!(matches!(&sent(cx, &ui)[..], [Ephemeral::View(_)]));
}

#[gpui_kit::test]
fn cursors_and_selections_show_on_the_page_both_have_open(cx: &mut TestAppContext) {
    let ui = open(cx, true);
    let cursor_id = format!("presence-cursor-{PEER}");
    let selection_id = format!("presence-selection-{PEER}");
    receive(cx, &ui, view(PEER, "page-1", 0.0, 0.0, 1.0));
    receive(cx, &ui, cursor(PEER, 60.0, 70.0));
    receive(
        cx,
        &ui,
        Ephemeral::Selection(SelectionState {
            peer: PEER,
            node_ids: vec!["box".into(), "no-such-node".into()],
        }),
    );
    pass(cx, &ui, TICK);
    let cam = camera(cx, &ui);
    let at = cam.world_to_screen(Point::new(60.0, 70.0));
    let (viewport, mark) = cx
        .update_window(ui.window.into(), |_, window, cx| {
            window.render_frame(cx);
            (
                window.find("canvas-viewport").bounds(),
                window.find(cursor_id.clone()).bounds(),
            )
        })
        .unwrap();
    let off = mark.origin - viewport.origin;
    assert!((f64::from(f32::from(off.x)) - at.x).abs() < 1.0, "{off:?}");
    assert!((f64::from(f32::from(off.y)) - at.y).abs() < 1.0, "{off:?}");
    assert!(shows(cx, &ui, selection_id.clone()));

    receive(cx, &ui, view(PEER, "page-2", 0.0, 0.0, 1.0));
    pass(cx, &ui, TICK);
    assert!(!shows(cx, &ui, cursor_id), "on another page");
    assert!(!shows(cx, &ui, selection_id));
}

#[gpui_kit::test]
fn ten_people_moving_do_not_repaint_the_scene(cx: &mut TestAppContext) {
    let ui = open(cx, true);
    // A page with enough on it that painting it again would show.
    let mut big = scene();
    for i in 0..500 {
        let mut node = big.nodes[0].clone();
        node.id = format!("node-{i}");
        node.meta = json!({"x": (i % 25) * 30, "y": (i / 25) * 30, "w": 24, "h": 24});
        big.nodes.push(node);
    }
    ui.app.update(cx, |a, cx| {
        let projects = a.projects().to_vec();
        a.seed_for_test(projects, Some(PROJECT.into()), Some(big), cx)
    });
    frame(cx, &ui);
    for peer in 1..=10 {
        receive(cx, &ui, view(peer, "page-1", 0.0, 0.0, 1.0));
        receive(cx, &ui, cursor(peer, 0.0, 0.0));
    }
    pass(cx, &ui, TICK * 4);
    let paints =
        |cx: &mut TestAppContext| cx.read(|cx| ui.app.read(cx).viewport().read(cx).paints());
    let before = paints(cx);
    assert!(before > 0);
    let start = std::time::Instant::now();
    const ROUNDS: u32 = 50;
    for round in 0..ROUNDS {
        for peer in 1..=10 {
            receive(cx, &ui, cursor(peer, round as f32, peer as f32 * 20.0));
        }
        cx.executor().advance_clock(TICK);
        cx.run_until_parked();
    }
    let cursors = start.elapsed() / (ROUNDS * 10);
    assert!(cx.read(|cx| ui.app.read(cx).presence_people().len()) == 10);
    assert_eq!(paints(cx), before, "the scene was painted again");

    let vp = cx.read(|cx| ui.app.read(cx).viewport().clone());
    let start = std::time::Instant::now();
    for _ in 0..ROUNDS {
        vp.update(cx, |_, cx| cx.notify());
        cx.run_until_parked();
    }
    let painting = start.elapsed() / ROUNDS;
    assert!(paints(cx) > before, "the comparison must paint the scene");
    println!("redraw for a remote cursor: {cursors:?}; redraw that paints the scene: {painting:?}");
}

#[gpui_kit::test]
fn following_takes_their_page_and_view_and_says_whom(cx: &mut TestAppContext) {
    let ui = open(cx, true);
    receive(cx, &ui, view(PEER, "page-1", 500.0, -300.0, 2.0));
    click(cx, &ui, chip(PEER));
    pass(cx, &ui, TICK);
    assert_eq!(
        following(cx, &ui),
        Some(identities(&[PEER])[&PEER].name.clone())
    );
    assert!(shows(cx, &ui, "presence-following"));
    assert!((camera(cx, &ui).zoom() - 2.0).abs() < 1e-6);
    let mid = center(cx, &ui);
    assert!(
        (mid.0 - 500.0).abs() < 0.01 && (mid.1 + 300.0).abs() < 0.01,
        "{mid:?}"
    );

    receive(cx, &ui, view(PEER, "page-2", 10.0, 20.0, 0.5));
    pass(cx, &ui, TICK);
    assert_eq!(page(cx, &ui).as_deref(), Some("page-2"));
    assert!((camera(cx, &ui).zoom() - 0.5).abs() < 1e-6);
    assert!(following(cx, &ui).is_some(), "their page change keeps it");
}

/// Follows [`PEER`] on page 1.
fn follow(cx: &mut TestAppContext) -> Ui {
    let ui = open(cx, true);
    receive(cx, &ui, view(PEER, "page-1", 500.0, 0.0, 2.0));
    click(cx, &ui, chip(PEER));
    pass(cx, &ui, TICK);
    assert!(following(cx, &ui).is_some());
    ui
}

fn assert_stopped(cx: &mut TestAppContext, ui: &Ui) {
    pass(cx, ui, TICK);
    assert_eq!(following(cx, ui), None);
    assert!(!shows(cx, ui, "presence-following"));
}

#[gpui_kit::test]
fn zooming_stops_following(cx: &mut TestAppContext) {
    let ui = follow(cx);
    cx.update_window(ui.window.into(), |_, window, cx| {
        window.scroll("canvas-viewport", ScrollDelta::Lines(point(0.0, 1.0)), cx);
    })
    .unwrap();
    assert_stopped(cx, &ui);
    assert!(camera(cx, &ui).zoom() > 2.0, "my zoom stands");
}

#[gpui_kit::test]
fn panning_stops_following(cx: &mut TestAppContext) {
    let ui = follow(cx);
    let bounds = cx
        .update_window(ui.window.into(), |_, window, cx| {
            window.render_frame(cx);
            window.find("canvas-viewport").bounds()
        })
        .unwrap();
    let from = bounds.origin + point(px(200.0), px(200.0));
    let vp = cx.read(|cx| ui.app.read(cx).viewport().clone());
    cx.update_window(ui.window.into(), |_, window, cx| {
        vp.update(cx, |vp, cx| {
            vp.on_mouse_down(MouseButton::Middle, from, Default::default(), 1, window, cx);
            vp.handle_mouse_move(
                &MouseMoveEvent {
                    position: from + point(px(30.0), px(0.0)),
                    pressed_button: Some(MouseButton::Middle),
                    modifiers: Default::default(),
                },
                cx,
            );
        });
    })
    .unwrap();
    assert_stopped(cx, &ui);
}

#[gpui_kit::test]
fn changing_page_stops_following(cx: &mut TestAppContext) {
    let ui = follow(cx);
    ui.app
        .update(cx, |a, cx| a.switch_page_from_rail("page-2".into(), cx));
    assert_stopped(cx, &ui);
    assert_eq!(page(cx, &ui).as_deref(), Some("page-2"));
}

#[gpui_kit::test]
fn leaving_the_canvas_stops_following(cx: &mut TestAppContext) {
    let ui = follow(cx);
    ui.app
        .update(cx, |a, cx| a.switch_surface(Surface::Settings, None, cx));
    assert_stopped(cx, &ui);
}

#[gpui_kit::test]
fn escape_stops_following_before_anything_else(cx: &mut TestAppContext) {
    let ui = follow(cx);
    ui.app
        .update(cx, |a, cx| a.select_layer(Some("box".into()), cx));
    frame(cx, &ui);
    cx.update_window(ui.window.into(), |_, window, cx| window.press("escape", cx))
        .unwrap();
    assert_stopped(cx, &ui);
    let selected = cx.read(|cx| ui.app.read(cx).selected_layer_id().map(str::to_owned));
    assert_eq!(selected.as_deref(), Some("box"));
}

/// `peer` on page 1, following `whom`.
fn follower(peer: u64, whom: u64) -> Ephemeral {
    match view(peer, "page-1", 500.0, 0.0, 2.0) {
        Ephemeral::View(v) => Ephemeral::View(ViewState {
            following: whom,
            ..v
        }),
        other => other,
    }
}

fn my_view(cx: &mut TestAppContext, ui: &Ui) -> ViewState {
    let mut views = sent(cx, ui).into_iter().filter_map(|m| match m {
        Ephemeral::View(v) => Some(v),
        _ => None,
    });
    views.next_back().expect("a view was sent")
}

#[gpui_kit::test]
fn the_last_to_follow_goes_on_when_people_follow_in_a_circle(cx: &mut TestAppContext) {
    let ui = follow(cx);
    let mine = my_view(cx, &ui);
    assert_eq!(mine.following, PEER);
    // They follow me back, so I stop.
    receive(cx, &ui, follower(PEER, mine.peer));
    assert_stopped(cx, &ui);
    assert_eq!(my_view(cx, &ui).following, 0);
    // What is known of them is old news when I follow them again: they stop, not I.
    click(cx, &ui, chip(PEER));
    pass(cx, &ui, TICK);
    receive(cx, &ui, follower(PEER, mine.peer));
    assert!(following(cx, &ui).is_some());

    // Through someone else.
    receive(cx, &ui, follower(PEER, PEER + 1));
    receive(cx, &ui, follower(PEER + 1, 0));
    assert!(following(cx, &ui).is_some());
    receive(cx, &ui, follower(PEER + 1, mine.peer));
    assert_stopped(cx, &ui);
}

#[gpui_kit::test]
fn a_circle_of_others_does_not_concern_me(cx: &mut TestAppContext) {
    let ui = follow(cx);
    receive(cx, &ui, follower(PEER, PEER + 1));
    receive(cx, &ui, follower(PEER + 1, PEER));
    pass(cx, &ui, TICK);
    assert!(following(cx, &ui).is_some());
}

#[gpui_kit::test]
fn the_stop_button_and_the_person_leaving_end_following(cx: &mut TestAppContext) {
    let ui = follow(cx);
    click(cx, &ui, "presence-stop-follow");
    assert_stopped(cx, &ui);
    click(cx, &ui, chip(PEER));
    assert!(following(cx, &ui).is_some());
    pass(cx, &ui, EXPIRE_AFTER + TICK);
    assert_stopped(cx, &ui);
}

#[gpui_kit::test]
fn chips_and_cursors_draw_in_the_light_theme_too(cx: &mut TestAppContext) {
    let ui = open(cx, true);
    ui.app.update(cx, |a, cx| {
        a.set_theme_preference(ThemePreference::Light, None, cx)
    });
    receive(cx, &ui, view(PEER, "page-1", 0.0, 0.0, 1.0));
    receive(cx, &ui, cursor(PEER, 1.0, 1.0));
    pass(cx, &ui, TICK);
    assert!(shows(cx, &ui, chip(PEER)));
    assert!(shows(cx, &ui, format!("presence-cursor-{PEER}")));
}

fn start_relay(dir: &std::path::Path) -> (tokio::runtime::Runtime, String) {
    let router = cboard_relay::build_router(cboard_relay::RelayConfig {
        db_path: dir.join("relay.db"),
        admin_key: None,
    })
    .unwrap();
    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .unwrap();
    let listener = rt
        .block_on(tokio::net::TcpListener::bind("127.0.0.1:0"))
        .unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    rt.spawn(async move {
        let _ = cboard_relay::serve(listener, router, std::future::pending::<()>()).await;
    });
    (rt, url)
}

/// Lets the network and the presence ticks run until `done`.
fn until(cx: &mut TestAppContext, what: &str, mut done: impl FnMut(&gpui_kit::App) -> bool) {
    let deadline = std::time::Instant::now() + Duration::from_secs(30);
    loop {
        cx.executor().advance_clock(TICK);
        cx.run_until_parked();
        if cx.update(|cx| done(cx)) {
            return;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "timed out waiting for: {what}"
        );
        // Real time for the sockets; the clock the app waits on is advanced above.
        std::thread::sleep(Duration::from_millis(15));
    }
}

fn open_live(cx: &mut TestAppContext, server: &EmbeddedServer, prefs: &std::path::Path) -> Ui {
    let config = LaunchConfig {
        server_url: server.base_url.clone(),
        prefs_path: Some(prefs.to_path_buf()),
        ..LaunchConfig::default()
    };
    let mut app = None;
    let window = cx.open_window(size(px(1280.0), px(820.0)), |window, cx| {
        let view = cx.new(|cx| CboardApp::new(config, true, window, cx));
        app = Some(view.clone());
        Root::new(view, window, cx)
    });
    Ui {
        window,
        app: app.unwrap(),
    }
}

#[gpui_kit::test]
fn two_apps_see_and_follow_each_other_through_a_relay(cx: &mut TestAppContext) {
    let dirs = tempfile::tempdir().unwrap();
    let (_relay, relay_url) = start_relay(dirs.path());
    let mut server_a = EmbeddedServer::start(&dirs.path().join("a"), Some(0)).unwrap();
    let mut server_b = EmbeddedServer::start(&dirs.path().join("b"), Some(0)).unwrap();
    assert_ne!(server_a.port, 3847);
    assert_ne!(server_b.port, 3847);
    cx.executor().allow_parking();

    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let project = rt.block_on(async {
        let api_a = ApiClient::new(server_a.base_url.clone()).unwrap();
        let project = api_a.create_project("Together", "private").await.unwrap();
        api_a
            .write_scene_ops(&project.id, create_page_ops("Design 1"))
            .await
            .unwrap();
        let share = api_a
            .share_project_relay(&project.id, &relay_url, None)
            .await
            .unwrap();
        let api_b = ApiClient::new(server_b.base_url.clone()).unwrap();
        api_b
            .join_project_relay(&share.invite_uri.unwrap())
            .await
            .unwrap();
        project.id
    });

    cx.update(|cx| {
        gpui_kit::init(cx);
        register_keybindings(cx);
    });
    let a = open_live(cx, &server_a, &dirs.path().join("a.json"));
    let b = open_live(cx, &server_b, &dirs.path().join("b.json"));
    for ui in [&a, &b] {
        until(cx, "project listed", |cx| {
            ui.app
                .read(cx)
                .projects()
                .iter()
                .any(|p| p.id == project && p.synced)
        });
        ui.app
            .update(cx, |app, cx| app.open_project(project.clone(), None, cx));
        until(cx, "page loaded", |cx| {
            ui.app.read(cx).active_page_id().is_some()
        });
    }
    until(cx, "each sees the other", |cx| {
        a.app.read(cx).presence_people().len() == 1 && b.app.read(cx).presence_people().len() == 1
    });

    let (peer, them) = cx.read(|cx| b.app.read(cx).presence_people().remove(0));
    assert!(them.name.starts_with("Anonymous "));
    assert!(shows(cx, &b, "presence-bar"));

    // A's cursor reaches B.
    cx.update_window(a.window.into(), |_, window, cx| {
        window.render_frame(cx);
        window.hover("canvas-viewport", cx);
    })
    .unwrap();
    until(cx, "B draws A's cursor", |cx| {
        b.app.read(cx).presence_cursor_for_test(peer).is_some()
    });

    // B follows A, then A zooms.
    click(cx, &b, chip(peer));
    assert_eq!(following(cx, &b), Some(them.name));
    let vp = cx.read(|cx| a.app.read(cx).viewport().clone());
    vp.update(cx, |vp, cx| vp.zoom_by_step(true, cx));
    let wanted = camera(cx, &a).zoom();
    until(cx, "B zooms with A", |cx| {
        (b.app.read(cx).camera().zoom() - wanted).abs() < 1e-3
    });

    // A closes the project; B stops seeing and following them.
    a.app
        .update(cx, |app, cx| app.switch_surface(Surface::Home, None, cx));
    until(cx, "A gone", |cx| {
        b.app.read(cx).presence_people().is_empty()
    });
    assert_eq!(following(cx, &b), None);

    server_b.shutdown();
    server_a.shutdown();
}

/// Where `peer`'s cursor was drawn, relative to the canvas, in the last frame the app drew itself.
fn drawn_at(cx: &mut TestAppContext, ui: &Ui, peer: u64) -> (f32, f32) {
    cx.update_window(ui.window.into(), |_, window, _| {
        let origin = window.find("canvas-viewport").bounds().origin;
        let off = window
            .find(format!("presence-cursor-{peer}"))
            .bounds()
            .origin
            - origin;
        (f32::from(off.x), f32::from(off.y))
    })
    .unwrap()
}

#[gpui_kit::test]
fn a_cursor_glides_to_its_new_place_and_stays_on_the_scene_when_i_zoom(cx: &mut TestAppContext) {
    let ui = open(cx, true);
    receive(cx, &ui, view(PEER, "page-1", 0.0, 0.0, 1.0));
    receive(cx, &ui, cursor(PEER, 100.0, 100.0));
    pass(cx, &ui, TICK);
    let from = drawn_at(cx, &ui, PEER);

    receive(cx, &ui, cursor(PEER, 300.0, 100.0));
    let zoom = camera(cx, &ui).zoom() as f32;
    let to = from.0 + 200.0 * zoom;
    cx.executor().advance_clock(Duration::from_millis(32));
    cx.run_until_parked();
    let mid = drawn_at(cx, &ui, PEER).0;
    assert!(mid > from.0 + 1.0 && mid < to - 1.0, "{from:?} {mid} {to}");
    pass(cx, &ui, TICK * 4);
    assert!((drawn_at(cx, &ui, PEER).0 - to).abs() < 1.0);

    let vp = cx.read(|cx| ui.app.read(cx).viewport().clone());
    vp.update(cx, |vp, cx| vp.zoom_by_step(true, cx));
    cx.run_until_parked();
    let at = camera(cx, &ui).world_to_screen(Point::new(300.0, 100.0));
    let drawn = drawn_at(cx, &ui, PEER);
    assert!((f64::from(drawn.0) - at.x).abs() < 1.0, "{drawn:?} {at:?}");
    assert!((f64::from(drawn.1) - at.y).abs() < 1.0, "{drawn:?} {at:?}");
}

#[gpui_kit::test]
fn a_crowd_is_shown_as_a_few_people_and_a_count(cx: &mut TestAppContext) {
    let ui = open(cx, true);
    for peer in 1..=40 {
        receive(cx, &ui, view(peer, "page-1", 0.0, 0.0, 1.0));
    }
    frame(cx, &ui);
    assert!(shows(cx, &ui, chip(8)));
    assert!(!shows(cx, &ui, chip(9)));
    assert_eq!(cx.read(|cx| ui.app.read(cx).presence_people().len()), 32);
}

#[gpui_kit::test]
fn a_page_change_waits_until_a_drag_ends(cx: &mut TestAppContext) {
    let ui = follow(cx);
    let vp = cx.read(|cx| ui.app.read(cx).viewport().clone());
    cx.update_window(ui.window.into(), |_, window, cx| {
        window.render_frame(cx);
        let from = window.find("canvas-viewport").bounds().origin + point(px(300.0), px(300.0));
        vp.update(cx, |vp, cx| {
            vp.on_mouse_down(MouseButton::Left, from, Default::default(), 1, window, cx);
            vp.handle_mouse_move(
                &MouseMoveEvent {
                    position: from + point(px(40.0), px(40.0)),
                    pressed_button: Some(MouseButton::Left),
                    modifiers: Default::default(),
                },
                cx,
            );
        });
    })
    .unwrap();
    assert!(cx.read(|cx| vp.read(cx).is_dragging()));
    receive(cx, &ui, view(PEER, "page-2", 10.0, 20.0, 0.5));
    pass(cx, &ui, TICK);
    assert_eq!(page(cx, &ui).as_deref(), Some("page-1"));
    assert!(cx.read(|cx| vp.read(cx).is_dragging()));

    vp.update(cx, |vp, cx| vp.cancel_drag(cx));
    receive(cx, &ui, view(PEER, "page-2", 10.0, 20.0, 0.5));
    pass(cx, &ui, TICK);
    assert_eq!(page(cx, &ui).as_deref(), Some("page-2"));
}
