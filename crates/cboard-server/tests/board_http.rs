//! Board HTTP (ticket 3c): the golden `boards/*` fixtures replayed against the Rust server, plus the
//! quota, archive and session-minting rules. Roles a single-user server cannot hold (viewer,
//! non-member) are set up with projects owned by another user.

mod common;

use common::{check, TestApp};
use serde_json::json;

const GOLDEN: &[u8] = b"golden-file-bytes";
const GOLDEN_SHA: &str = "b07d6ed64377780be8ad2ffde9a5ad19939302d72dfad32b22c2ee47b43fe33a";

struct World {
    app: TestApp,
    project: String,
    human: String,
    ai: String,
    /// Another user's private project: the local user is no member.
    private_board: String,
    /// Another user's project where the local user is a viewer.
    viewer_board: String,
}

impl World {
    async fn new() -> Self {
        let mut app = TestApp::new();
        app.login().await;
        let project = app.project("Golden").await;
        let (human, ai) = app.boards_of(&project);
        app.bind("created-project", &project);
        app.bind("human-board", &human);
        let other = app.other_user("Other");
        let (public, _, _) = app.project_of(&other, "Public", "public");
        app.bind("public-project", &public);
        let (_, private_board, _) = app.project_of(&other, "Private", "private");
        let (vp, viewer_board, _) = app.project_of(&other, "Viewed", "private");
        app.set_role(&vp, &app.user.clone(), Some("viewer"));
        app.bind("uuid#49", &viewer_board);
        Self {
            app,
            project,
            human,
            ai,
            private_board,
            viewer_board,
        }
    }

    /// Replays a fixture without the session cookie, keeping the jar (a GET mints a new one).
    async fn play_anonymous(&mut self, name: &str) -> common::Resp {
        let (cookie, csrf) = (self.app.cookie.take(), self.app.csrf.clone());
        let r = self.app.play(name).await;
        self.app.cookie = cookie;
        self.app.csrf = csrf;
        r
    }
}

#[tokio::test]
async fn board_http_list_replays_the_fixtures() {
    let mut w = World::new().await;
    let r = w.app.play("boards/list").await;
    check("boards/list", &r);
    let body = r.json();
    let boards = body["boards"].as_array().unwrap();
    assert_eq!(boards.len(), 2);
    assert_eq!(boards[0]["id"], w.human.as_str(), "human board first");
    assert_eq!(boards[1]["id"], w.ai.as_str());
    assert_eq!(boards[1]["surface"], "ai");
    assert_eq!(body["projectId"], w.project.as_str());

    let r = w.play_anonymous("boards/list-anonymous-public").await;
    check("boards/list-anonymous-public", &r);
    assert!(
        r.set_cookies()
            .iter()
            .any(|c| c.starts_with("cboard_session=v1.")),
        "a GET under /v1 starts the session"
    );
    let r = w.play_anonymous("boards/list-anonymous-private").await;
    check("boards/list-anonymous-private", &r);

    for name in [
        "boards/list-bad-project",
        "boards/list-cross-site",
        "boards/list-method",
    ] {
        let r = w.app.play(name).await;
        check(name, &r);
    }
    w.app.bearer = Some("cbp_anything".into());
    let r = w.app.play("boards/list-bearer-rejected").await;
    check("boards/list-bearer-rejected", &r);
    w.app.bearer = None;

    let good = w.app.cookie.replace("v1.forged.cookie".into());
    let r = w.app.play("boards/list-bad-session").await;
    check("boards/list-bad-session", &r);
    w.app.cookie = good;
    // A duplicated cookie is ambiguous: refused, never anonymous.
    let c = w.app.cookie.clone().unwrap();
    let req = axum::http::Request::builder()
        .uri(format!("/v1/projects/{}/boards", w.project))
        .header("host", common::HOST)
        .header("cookie", format!("cboard_session={c}; cboard_session={c}"))
        .body(axum::body::Body::empty())
        .unwrap();
    let r = w.app.send(req).await;
    assert_eq!(r.status, 401);
}

#[tokio::test]
async fn board_http_files_replay_the_fixtures() {
    let mut w = World::new().await;
    w.app.body_override = Some(GOLDEN.to_vec());
    let r = w.app.play("boards/file-put-new").await;
    check("boards/file-put-new", &r);
    w.app.body_override = Some(GOLDEN.to_vec());
    let r = w.app.play("boards/file-put-existing").await;
    check("boards/file-put-existing", &r);

    let r = w.app.play("boards/file-get").await;
    check("boards/file-get", &r);
    assert_eq!(r.body, GOLDEN);
    assert_eq!(r.header("content-type"), Some("image/png"));
    assert_eq!(
        r.header("cache-control"),
        Some("private, max-age=31536000, immutable")
    );
    assert_eq!(r.header("x-content-type-options"), Some("nosniff"));
    assert_eq!(
        r.header("content-security-policy"),
        Some("default-src 'none'; sandbox")
    );

    let r = w.play_anonymous("boards/file-get-anonymous-private").await;
    check("boards/file-get-anonymous-private", &r);
    for name in [
        "boards/file-get-bad-board",
        "boards/file-get-bad-hash",
        "boards/file-get-missing",
        "boards/file-put-bad-hash",
        "boards/file-put-bad-origin",
        "boards/file-put-empty",
        "boards/file-put-too-large",
        "boards/file-put-unsupported-type",
        "boards/file-put-viewer",
    ] {
        let r = w.app.play(name).await;
        check(name, &r);
    }
    w.app.body_override = Some(GOLDEN.to_vec());
    let r = w.app.play("boards/file-put-hash-mismatch").await;
    check("boards/file-put-hash-mismatch", &r);

    w.app.bearer = Some("cbp_anything".into());
    let r = w.app.play("boards/file-put-bearer").await;
    check("boards/file-put-bearer", &r);
    w.app.bearer = None;

    let csrf = w.app.csrf.take();
    let r = w.app.play("boards/file-put-no-csrf").await;
    check("boards/file-put-no-csrf", &r);
    w.app.csrf = csrf;

    w.app.body_override = Some(GOLDEN.to_vec());
    let path = format!("/v1/boards/{}/files/{GOLDEN_SHA}", w.private_board);
    let r = w.app.play_at("boards/file-put-non-member", &path).await;
    check("boards/file-put-non-member", &r);
    // The viewer can read the board but its files are its own: none stored there.
    let r = w
        .app
        .get(&format!("/v1/boards/{}/files/{GOLDEN_SHA}", w.viewer_board))
        .await;
    assert_eq!(r.status, 404);
    // An upper-case board id is the same board.
    let r = w
        .app
        .get(&format!(
            "/v1/boards/{}/files/{GOLDEN_SHA}",
            w.human.to_ascii_uppercase()
        ))
        .await;
    assert_eq!(r.status, 200);
}

async fn put(app: &mut TestApp, board: &str, bytes: &[u8]) -> common::Resp {
    use sha2::Digest;
    let sha: String = sha2::Sha256::digest(bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    let req = axum::http::Request::builder()
        .method("PUT")
        .uri(format!("/v1/boards/{board}/files/{sha}"))
        .header("host", common::HOST)
        .header(
            "cookie",
            format!("cboard_session={}", app.cookie.clone().unwrap()),
        )
        .header("x-cboard-csrf", app.csrf.clone().unwrap())
        .header("origin", common::ORIGIN)
        .header("content-type", "image/webp; charset=binary")
        .body(axum::body::Body::from(bytes.to_vec()))
        .unwrap();
    app.send(req).await
}

#[tokio::test]
async fn board_http_quota_and_archive() {
    let mut w = World::new().await;
    // Fill the 50 MiB project quota with ten 5 MiB files (storage, to keep the test fast); the AI
    // board shares the quota of its project.
    for i in 0..10u8 {
        let data = vec![i; 5 * 1024 * 1024];
        let sha = format!("{:064x}", i);
        let now = w.app.clock.0.load(std::sync::atomic::Ordering::SeqCst);
        let (board, user) = (w.human.clone(), w.app.user.clone());
        w.app
            .db
            .write(|c| {
                cboard_storage::boards::write_file(
                    c,
                    cboard_core::time::Timestamp::from_unix_ms(now),
                    &board,
                    &sha,
                    "image/png",
                    &data,
                    &user,
                )
            })
            .unwrap();
    }
    let r = put(&mut w.app, &w.ai.clone(), b"one more byte").await;
    assert_eq!(r.status, 413, "{}", String::from_utf8_lossy(&r.body));
    assert_eq!(
        r.error(),
        (
            "QUOTA_EXCEEDED".into(),
            "project upload quota exceeded".into()
        )
    );

    let mut fresh = World::new().await;
    let r = put(&mut fresh.app, &fresh.ai.clone(), b"webp bytes").await;
    assert_eq!(r.status, 201);
    assert_eq!(r.json()["mime"], "image/webp");
    let r = fresh
        .app
        .post(
            &format!("/v1/projects/{}/archive", fresh.project),
            json!({}),
        )
        .await;
    assert_eq!(r.status, 200);
    let r = put(&mut fresh.app, &fresh.human.clone(), b"after archive").await;
    assert_eq!(
        (r.status, r.error().0.as_str()),
        (403, "READ_ONLY"),
        "archived boards are read-only"
    );
    let r = fresh
        .app
        .get(&format!("/v1/projects/{}/boards", fresh.project))
        .await;
    assert_eq!(r.status, 200);
    assert!(r.json()["boards"]
        .as_array()
        .unwrap()
        .iter()
        .all(|b| b["mode"] == "read"));
}
