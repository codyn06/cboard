//! Repo-backed Workspace Docs (#312 PR 2): binding a project to a git checkout, then listing,
//! reading and editing `docs/` and `.cboard/runs/` Markdown. Temp DBs and temp repos only.

mod common;

use cboard_core::seams::{Clock, SystemIdGen};
use cboard_server::{build_app_with_state, ensure_local_user, ServerConfig};
use cboard_storage::{workspaces, Db};
use common::{Resp, TestApp, ORIGIN};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::{
    fs,
    net::SocketAddr,
    path::{Path, PathBuf},
    sync::Arc,
};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

const LO: &str = "127.0.0.1:50000";

fn peer(s: &str) -> SocketAddr {
    s.parse().unwrap()
}

fn sha(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

fn enc(s: &str) -> String {
    form_urlencoded::byte_serialize(s.as_bytes()).collect()
}

fn put_file(root: &Path, rel: &str, bytes: &[u8]) {
    let p = root.join(rel);
    fs::create_dir_all(p.parent().unwrap()).unwrap();
    fs::write(p, bytes).unwrap();
}

/// A temp git checkout (a `.git` folder is all the server checks).
fn repo() -> cboard_testdir::TempDir {
    let d = cboard_testdir::tempdir().unwrap();
    fs::create_dir(d.path().join(".git")).unwrap();
    d
}

/// Links `link` to the folder `target`: a junction on Windows (no privilege needed).
fn link_dir(target: &Path, link: &Path) -> bool {
    #[cfg(windows)]
    {
        // mklink needs backslashes: `root.join("docs/out")` keeps the forward slash.
        let win = |p: &Path| p.to_string_lossy().replace('/', "\\");
        std::process::Command::new("cmd")
            .args(["/C", "mklink", "/J"])
            .arg(win(link))
            .arg(win(target))
            .output()
            .is_ok_and(|o| o.status.success())
    }
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(target, link).is_ok()
    }
}

/// A file symlink; Windows refuses without Developer Mode or admin, and the caller then skips.
fn link_file(target: &Path, link: &Path) -> bool {
    #[cfg(windows)]
    let ok = std::os::windows::fs::symlink_file(target, link).is_ok();
    #[cfg(unix)]
    let ok = std::os::unix::fs::symlink(target, link).is_ok();
    if !ok {
        eprintln!("skipping file-symlink case: the OS refused to create a symlink");
    }
    ok
}

struct Ws {
    app: TestApp,
    project: String,
    repo: cboard_testdir::TempDir,
}

impl Ws {
    async fn new() -> Self {
        Self::with_repo(repo()).await
    }

    async fn with_repo(repo: cboard_testdir::TempDir) -> Self {
        let mut app = TestApp::new();
        app.login().await;
        let project = app.project("Workspace").await;
        let mut ws = Self { app, project, repo };
        let root = ws.repo.path().to_str().unwrap().to_owned();
        let r = ws.bind(&root, Some(LO)).await;
        assert_eq!(r.status, 200, "{}", String::from_utf8_lossy(&r.body));
        ws
    }

    fn root(&self) -> &Path {
        self.repo.path()
    }

    async fn bind(&mut self, root: &str, from: Option<&str>) -> Resp {
        let path = format!("/v1/projects/{}/workspace", self.project);
        let body = json!({ "root": root });
        let req = match from {
            Some(p) => self.app.request_from("PUT", &path, Some(&body), peer(p)),
            None => self.app.request("PUT", &path, Some(&body)),
        };
        self.app.send(req).await
    }

    async fn list(&mut self) -> Resp {
        let p = format!("/v1/projects/{}/workspace/docs", self.project);
        self.app.get(&p).await
    }

    async fn read_raw(&mut self, query: &str) -> Resp {
        let p = format!("/v1/projects/{}/workspace/file?{query}", self.project);
        self.app.get(&p).await
    }

    async fn read(&mut self, rel: &str) -> Resp {
        self.read_raw(&format!("path={}", enc(rel))).await
    }

    async fn ink(&mut self, rel: &str) -> Resp {
        let p = format!("/v1/projects/{}/workspace/file/ink", self.project);
        self.app
            .call("POST", &p, Some(json!({ "path": rel })))
            .await
    }

    async fn scene_ops(&mut self, ops: Value) -> Resp {
        let p = format!("/v1/projects/{}/scene/ops", self.project);
        self.app.post(&p, ops).await
    }

    /// Kinds of the valid scene nodes below `root`.
    async fn ink_kinds(&mut self, root: &str) -> Vec<String> {
        let p = format!("/v1/projects/{}/scene?root={}", self.project, enc(root));
        let r = self.app.get(&p).await;
        assert_eq!(r.status, 200, "{}", String::from_utf8_lossy(&r.body));
        r.json()["nodes"]
            .as_array()
            .unwrap()
            .iter()
            .map(|n| n["kind"].as_str().unwrap().to_owned())
            .collect()
    }

    async fn write(&mut self, rel: &str, text: &str, base: &str) -> Resp {
        let p = format!("/v1/projects/{}/workspace/file", self.project);
        self.app
            .call(
                "PUT",
                &p,
                Some(json!({"path": rel, "text": text, "baseSha256": base})),
            )
            .await
    }
}

fn paths(r: &Resp) -> Vec<String> {
    r.json()["entries"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| e["path"].as_str().unwrap().to_owned())
        .collect()
}

#[tokio::test]
async fn binding_is_loopback_only_owner_validated_and_reported_for_display() {
    let mut app = TestApp::new();
    app.login().await;
    let project = app.project("W").await;
    let dir = repo();
    let mut ws = Ws {
        app,
        project,
        repo: dir,
    };
    let root = ws.root().to_str().unwrap().to_owned();

    // Unbound: the root is null and the file routes answer 409.
    let r = ws
        .app
        .get(&format!("/v1/projects/{}/workspace", ws.project))
        .await;
    assert_eq!((r.status, r.json()["root"].clone()), (200, Value::Null));
    let r = ws.list().await;
    assert_eq!((r.status, r.error().0.as_str()), (409, "WORKSPACE_UNBOUND"));

    // Loopback only, and a request without a peer is refused (fails closed).
    for from in [
        None,
        Some("192.168.1.5:4000"),
        Some("[::ffff:192.168.1.5]:4000"),
    ] {
        let r = ws.bind(&root, from).await;
        assert_eq!(
            (r.status, r.error().0.as_str()),
            (403, "LOOPBACK_ONLY"),
            "{from:?}"
        );
        let path = format!("/v1/projects/{}/workspace", ws.project);
        let req = match from {
            Some(p) => ws.app.request_from("DELETE", &path, None, peer(p)),
            None => ws.app.request("DELETE", &path, None),
        };
        let r = ws.app.send(req).await;
        assert_eq!(
            (r.status, r.error().0.as_str()),
            (403, "LOOPBACK_ONLY"),
            "DELETE {from:?}"
        );
    }

    // Bind then unbind clears the root cleanly.
    assert_eq!(ws.bind(&root, Some(LO)).await.status, 200);
    let path = format!("/v1/projects/{}/workspace", ws.project);
    let r = ws
        .app
        .send(ws.app.request_from("DELETE", &path, None, peer(LO)))
        .await;
    assert_eq!((r.status, r.json()["root"].clone()), (200, Value::Null));
    let r = ws.app.get(&path).await;
    assert_eq!((r.status, r.json()["root"].clone()), (200, Value::Null));
    let r = ws.list().await;
    assert_eq!((r.status, r.error().0.as_str()), (409, "WORKSPACE_UNBOUND"));

    // Root validation.
    let plain = cboard_testdir::tempdir().unwrap();
    fs::write(plain.path().join("f.txt"), "x").unwrap();
    for bad in [
        "relative/repo".to_owned(),
        plain.path().join("missing").to_str().unwrap().to_owned(),
        plain.path().join("f.txt").to_str().unwrap().to_owned(),
        plain.path().to_str().unwrap().to_owned(),
    ] {
        let r = ws.bind(&bad, Some(LO)).await;
        assert_eq!(r.status, 400, "{bad}: {}", String::from_utf8_lossy(&r.body));
    }

    // Every loopback form works; a worktree's `.git` file counts as a checkout.
    for from in [LO, "[::1]:4000", "[::ffff:127.0.0.1]:4000"] {
        let r = ws.bind(&root, Some(from)).await;
        assert_eq!(r.status, 200, "{from}");
    }
    let worktree = cboard_testdir::tempdir().unwrap();
    fs::write(worktree.path().join(".git"), "gitdir: elsewhere").unwrap();
    let r = ws.bind(worktree.path().to_str().unwrap(), Some(LO)).await;
    assert_eq!(r.status, 200);
    let r = ws.bind(&root, Some(LO)).await;
    let shown = r.json()["root"].as_str().unwrap().to_owned();
    assert!(!shown.starts_with(r"\\?\"), "{shown}");
    let r = ws
        .app
        .get(&format!("/v1/projects/{}/workspace", ws.project))
        .await;
    assert_eq!(r.json()["root"], shown.as_str());
    assert_eq!(
        fs::canonicalize(&shown).unwrap(),
        fs::canonicalize(ws.root()).unwrap()
    );

    // Session and CSRF still guard the write.
    let csrf = ws.app.csrf.take();
    let r = ws.bind(&root, Some(LO)).await;
    assert_eq!((r.status, r.error().0.as_str()), (403, "CSRF_REJECTED"));
    ws.app.csrf = csrf;
    let cookie = ws.app.cookie.take();
    let r = ws.bind(&root, Some(LO)).await;
    assert_eq!(r.status, 401);
    ws.app.cookie = cookie;

    // A root removed after binding.
    let gone = repo();
    let gone_path = gone.path().to_str().unwrap().to_owned();
    assert_eq!(ws.bind(&gone_path, Some(LO)).await.status, 200);
    drop(gone);
    let r = ws.list().await;
    assert_eq!((r.status, r.error().0.as_str()), (409, "WORKSPACE_MISSING"));
}

#[tokio::test]
async fn real_loopback_socket_can_rebind_the_root() {
    let ws = Ws::new().await;
    let addr = ws.app.serve().await;
    let body = json!({ "root": ws.root().to_str().unwrap() }).to_string();
    let req = format!(
        "PUT /v1/projects/{}/workspace HTTP/1.1\r\nHost: {addr}\r\nOrigin: {ORIGIN}\r\n\
         Cookie: cboard_session={}\r\nx-cboard-csrf: {}\r\ncontent-type: application/json\r\n\
         content-length: {}\r\nconnection: close\r\n\r\n{body}",
        ws.project,
        ws.app.cookie.as_deref().unwrap(),
        ws.app.csrf.as_deref().unwrap(),
        body.len(),
    );
    let mut s = tokio::net::TcpStream::connect(addr).await.unwrap();
    s.write_all(req.as_bytes()).await.unwrap();
    let mut out = String::new();
    s.read_to_string(&mut out).await.unwrap();
    assert!(out.starts_with("HTTP/1.1 200"), "{out}");
}

#[tokio::test]
async fn listing_covers_both_sections_sorted_with_titles() {
    let ws_repo = repo();
    let root = ws_repo.path();
    put_file(root, "docs/b.md", b"no heading here\n");
    put_file(root, "docs/a.md", "\u{feff}# Alpha doc\r\nbody".as_bytes());
    put_file(root, "docs/sub/c.md", b"text\n# Late title\n");
    put_file(root, "docs/notes.txt", b"not markdown");
    put_file(root, "docs/UPPER.MD", b"# Upper");
    put_file(root, ".cboard/runs/egm_lite_checklist.md", b"# Run");
    put_file(root, ".cboard/runs/log.json", b"{}");
    put_file(root, "README.md", b"# outside the sections");
    let mut ws = Ws::with_repo(ws_repo).await;
    let r = ws.list().await;
    assert_eq!(r.status, 200);
    let j = r.json();
    assert_eq!(j["truncated"], false);
    assert_eq!(
        paths(&r),
        [
            "docs/UPPER.MD",
            "docs/a.md",
            "docs/b.md",
            "docs/sub/c.md",
            ".cboard/runs/egm_lite_checklist.md"
        ]
    );
    let e = j["entries"].as_array().unwrap();
    assert_eq!(e[1]["title"], "Alpha doc");
    assert_eq!(e[1]["section"], "docs");
    assert_eq!(e[2]["title"], "b.md");
    assert_eq!(e[3]["title"], "Late title");
    assert_eq!(e[4]["section"], "runs");
    assert_eq!(e[2]["size"], 16);
    assert!(e[2]["mtimeMs"].as_u64().unwrap() > 0);
}

#[tokio::test]
async fn listing_without_runs_folder_has_an_empty_runs_section() {
    let ws_repo = repo();
    put_file(ws_repo.path(), "docs/a.md", b"# A");
    let mut ws = Ws::with_repo(ws_repo).await;
    let r = ws.list().await;
    assert_eq!(paths(&r), ["docs/a.md"]);
    fs::remove_dir_all(ws.root().join("docs")).unwrap();
    let r = ws.list().await;
    assert_eq!((r.status, paths(&r).len()), (200, 0));
}

#[tokio::test]
async fn listing_cap_keeps_the_first_entries_in_sort_order() {
    let ws_repo = repo();
    for i in 0..=5000 {
        put_file(ws_repo.path(), &format!("docs/f{i:05}.md"), b"x");
    }
    put_file(ws_repo.path(), ".cboard/runs/r.md", b"x");
    let mut ws = Ws::with_repo(ws_repo).await;
    let r = ws.list().await;
    assert_eq!(r.json()["truncated"], true);
    let p = paths(&r);
    assert_eq!(p.len(), 5000);
    assert_eq!(p.first().unwrap(), "docs/f00000.md");
    assert_eq!(p.last().unwrap(), "docs/f04999.md");
    assert!(!p.iter().any(|x| x.starts_with(".cboard")));
}

#[tokio::test]
async fn read_returns_raw_hash_keeps_bom_and_refuses_bad_files() {
    let ws_repo = repo();
    let bom = "\u{feff}# T\r\nline\r\n".as_bytes().to_vec();
    put_file(ws_repo.path(), "docs/bom.md", &bom);
    put_file(ws_repo.path(), "docs/bad.md", &[0x66, 0xff, 0xfe, 0x0a]);
    put_file(ws_repo.path(), "docs/big.md", &vec![b'a'; 1024 * 1024 + 1]);
    put_file(ws_repo.path(), ".cboard/runs/r.md", b"run");
    let mut ws = Ws::with_repo(ws_repo).await;

    let r = ws.read("docs/bom.md").await;
    assert_eq!(r.status, 200);
    let j = r.json();
    assert_eq!(j["sha256"], sha(&bom));
    assert_eq!(j["text"].as_str().unwrap().as_bytes(), bom.as_slice());
    assert_eq!(j["path"], "docs/bom.md");
    assert_eq!(ws.read(".cboard/runs/r.md").await.json()["text"], "run");

    let r = ws.read("docs/bad.md").await;
    assert_eq!((r.status, r.error().0.as_str()), (422, "NOT_UTF8"));
    let r = ws.read("docs/big.md").await;
    assert_eq!((r.status, r.error().0.as_str()), (413, "FILE_TOO_LARGE"));
    assert_eq!(ws.read("docs/none.md").await.status, 404);
    assert_eq!(ws.read_raw("").await.status, 400);
}

#[tokio::test]
async fn edit_round_trips_bytes_and_detects_stale_bases() {
    let ws_repo = repo();
    put_file(ws_repo.path(), "docs/a.md", b"old\n");
    let mut ws = Ws::with_repo(ws_repo).await;
    let base = sha(b"old\n");
    let text = "\u{feff}# New\r\nline two\r\n";

    let r = ws
        .write("docs/a.md", text, &base.to_ascii_uppercase())
        .await;
    assert_eq!(r.status, 200, "{}", String::from_utf8_lossy(&r.body));
    assert_eq!(r.json()["sha256"], sha(text.as_bytes()));
    assert_eq!(
        fs::read(ws.root().join("docs/a.md")).unwrap(),
        text.as_bytes()
    );
    assert_eq!(ws.read("docs/a.md").await.json()["text"], text);

    // The old base is now stale: 409 with the current hash, file untouched.
    let r = ws.write("docs/a.md", "lost", &base).await;
    assert_eq!(r.status, 409);
    let j = r.json();
    assert_eq!(j["error"]["code"], "STALE_BASE");
    assert_eq!(j["error"]["sha256"], sha(text.as_bytes()));
    assert_eq!(
        fs::read(ws.root().join("docs/a.md")).unwrap(),
        text.as_bytes()
    );

    let cur = sha(text.as_bytes());
    assert_eq!(ws.write("docs/none.md", "x", &cur).await.status, 404);
    let r = ws
        .write("docs/a.md", &"a".repeat(1024 * 1024 + 1), &cur)
        .await;
    assert_eq!((r.status, r.error().0.as_str()), (413, "FILE_TOO_LARGE"));
    assert_eq!(ws.write("docs/a.md", "x", "abc").await.status, 400);
    let leftovers: Vec<_> = fs::read_dir(ws.root().join("docs"))
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    assert_eq!(leftovers, ["a.md"]);
}

#[tokio::test]
async fn edit_works_for_a_long_file_name() {
    let name = format!("docs/{}.md", "n".repeat(200));
    let ws_repo = repo();
    put_file(ws_repo.path(), &name, b"old");
    let mut ws = Ws::with_repo(ws_repo).await;
    let r = ws.write(&name, "new", &sha(b"old")).await;
    assert_eq!(r.status, 200, "{}", String::from_utf8_lossy(&r.body));
    assert_eq!(fs::read(ws.root().join(&name)).unwrap(), b"new");
}

#[tokio::test]
async fn edit_refuses_read_only_and_oversized_files_without_leaving_temp_files() {
    let ws_repo = repo();
    put_file(ws_repo.path(), "docs/ro.md", b"ro");
    put_file(ws_repo.path(), "docs/big.md", &vec![b'a'; 1024 * 1024 + 1]);
    let mut ws = Ws::with_repo(ws_repo).await;
    let ro = ws.root().join("docs/ro.md");
    let mut perms = fs::metadata(&ro).unwrap().permissions();
    perms.set_readonly(true);
    fs::set_permissions(&ro, perms.clone()).unwrap();

    let r = ws.write("docs/ro.md", "new", &sha(b"ro")).await;
    assert_eq!((r.status, r.error().0.as_str()), (423, "WRITE_BLOCKED"));
    assert_eq!(fs::read(&ro).unwrap(), b"ro");
    let r = ws.write("docs/big.md", "small", &sha(b"whatever")).await;
    assert_eq!((r.status, r.error().0.as_str()), (413, "FILE_TOO_LARGE"));
    let names: Vec<String> = fs::read_dir(ws.root().join("docs"))
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    assert!(!names.iter().any(|n| n.contains("cboard-tmp")), "{names:?}");

    #[allow(clippy::permissions_set_readonly_false)]
    perms.set_readonly(false);
    fs::set_permissions(&ro, perms).unwrap();
}

#[tokio::test]
async fn traversal_and_out_of_section_paths_are_refused() {
    let ws_repo = repo();
    put_file(ws_repo.path(), "docs/a.md", b"a");
    put_file(ws_repo.path(), "src/x.md", b"secret");
    let mut ws = Ws::with_repo(ws_repo).await;
    let base = sha(b"a");
    for bad in [
        "docs/../src/x.md",
        "docs\\a.md",
        "C:/x.md",
        "/docs/a.md",
        "docs/a.md:s",
        "docs/CON.md",
        "docs/con.v2.md",
        "DOCS/a.md",
        "src/x.md",
        "docs/x.txt",
        ".cboard/x.md",
        "docs/a.md.",
    ] {
        let r = ws.read(bad).await;
        assert_eq!(
            (r.status, r.error().0.as_str()),
            (400, "BAD_PATH"),
            "read {bad}"
        );
        let r = ws.write(bad, "x", &base).await;
        assert_eq!(
            (r.status, r.error().0.as_str()),
            (400, "BAD_PATH"),
            "write {bad}"
        );
    }
    // Percent-encoded dots are decoded before the check.
    let r = ws.read_raw("path=docs/%2e%2e/src/x.md").await;
    assert_eq!(r.status, 400);
    assert_eq!(fs::read(ws.root().join("src/x.md")).unwrap(), b"secret");
}

#[tokio::test]
async fn links_never_lead_out_of_a_section() {
    let ws_repo = repo();
    let root = ws_repo.path().to_path_buf();
    put_file(&root, "docs/a.md", b"a");
    put_file(&root, "src/x.md", b"secret");
    put_file(&root, ".git/x.md", b"git secret");
    let outside = cboard_testdir::tempdir().unwrap();
    put_file(outside.path(), "o.md", b"outside");
    let mut ws = Ws::with_repo(ws_repo).await;

    // A junction (or symlink) folder inside docs/ pointing outside the root.
    assert!(link_dir(outside.path(), &root.join("docs/out")));
    let r = ws.read("docs/out/o.md").await;
    assert_eq!(r.status, 400, "{}", String::from_utf8_lossy(&r.body));
    assert_eq!(paths(&ws.list().await), ["docs/a.md"]);

    // In-root folder links inside docs/ pointing at src/ and .git/ (junctions need no privilege).
    assert!(link_dir(&root.join("src"), &root.join("docs/src-link")));
    assert!(link_dir(&root.join(".git"), &root.join("docs/git-link")));
    for p in ["docs/src-link/x.md", "docs/git-link/x.md"] {
        assert_eq!(ws.read(p).await.status, 400, "{p}");
        assert_eq!(
            ws.write(p, "pwned", &sha(b"secret")).await.status,
            400,
            "{p}"
        );
    }
    assert_eq!(fs::read(root.join("src/x.md")).unwrap(), b"secret");
    assert_eq!(paths(&ws.list().await), ["docs/a.md"]);

    // File links inside docs/ pointing at other repo files.
    if link_file(&root.join("src/x.md"), &root.join("docs/to-src.md")) {
        assert_eq!(ws.read("docs/to-src.md").await.status, 400);
        let r = ws.write("docs/to-src.md", "pwned", &sha(b"secret")).await;
        assert_eq!(r.status, 400);
        assert_eq!(fs::read(root.join("src/x.md")).unwrap(), b"secret");
    }
    if link_file(&root.join(".git/x.md"), &root.join("docs/to-git.md")) {
        assert_eq!(ws.read("docs/to-git.md").await.status, 400);
    }

    // .cboard itself a junction: Active Runs is empty and its files are refused.
    let runs_elsewhere = cboard_testdir::tempdir().unwrap();
    put_file(runs_elsewhere.path(), "runs/r.md", b"r");
    assert!(link_dir(runs_elsewhere.path(), &root.join(".cboard")));
    assert!(!paths(&ws.list().await)
        .iter()
        .any(|p| p.starts_with(".cboard")));
    assert_eq!(ws.read(".cboard/runs/r.md").await.status, 400);

    // docs/ itself a junction: the section is empty and reads are refused.
    let docs_elsewhere = cboard_testdir::tempdir().unwrap();
    put_file(docs_elsewhere.path(), "d.md", b"d");
    fs::remove_dir_all(root.join("docs")).unwrap();
    assert!(link_dir(docs_elsewhere.path(), &root.join("docs")));
    assert_eq!(paths(&ws.list().await).len(), 0);
    assert_eq!(ws.read("docs/d.md").await.status, 400);
}

// --- #312 PR 3: ink anchored to repo docs ----------------------------------------------------

fn ink_ok(r: &Resp) -> (String, String, bool) {
    assert_eq!(r.status, 200, "{}", String::from_utf8_lossy(&r.body));
    let j = r.json();
    (
        j["path"].as_str().unwrap().to_owned(),
        j["nodeId"].as_str().unwrap().to_owned(),
        j["created"].as_bool().unwrap(),
    )
}

fn repo_doc_rows(app: &TestApp) -> i64 {
    app.db
        .writer()
        .query_row(
            "SELECT count(*) FROM scene_nodes WHERE kind = 'RepoDoc'",
            [],
            |r| r.get(0),
        )
        .unwrap()
}

#[tokio::test]
async fn ink_lives_in_one_scene_node_per_doc_and_never_touches_the_file() {
    let ws_repo = repo();
    let original = b"# Plan\n\nBody\n";
    put_file(ws_repo.path(), "docs/plan.md", original);
    put_file(ws_repo.path(), ".cboard/runs/egm.md", b"- [ ] step\n");
    let mut ws = Ws::with_repo(ws_repo).await;

    let (path, doc, created) = ink_ok(&ws.ink("docs/plan.md").await);
    assert_eq!((path.as_str(), created), ("docs/plan.md", true));
    let (_, again, created) = ink_ok(&ws.ink("docs/plan.md").await);
    assert_eq!((again.as_str(), created), (doc.as_str(), false));
    let (path, runs, created) = ink_ok(&ws.ink(".cboard/runs/egm.md").await);
    assert_eq!((path.as_str(), created), (".cboard/runs/egm.md", true));
    assert_ne!(runs, doc);

    // A stroke anchored to the body block, through the ordinary scene routes.
    let text = std::str::from_utf8(original).unwrap();
    let key = cboard_core::repo_doc::md_block_keys(text)[1].key.clone();
    let r = ws
        .scene_ops(json!([
            {"op": "create", "kind": "InkLayer", "parent": doc, "client_id": "l"},
            {"op": "create", "kind": "InkStroke", "parent": "$l", "meta": {
                "v": 1, "x": 5, "y": 40, "w": 2, "h": 2, "points": [0, 0, 0.5, 2, 2, 0.5],
                "stroke_width": 2, "color": "#000000", "tool": "pen",
                "anchor": key, "ax": 5, "ay": -1
            }}
        ]))
        .await;
    assert_eq!(r.status, 200, "{}", String::from_utf8_lossy(&r.body));
    assert_eq!(ws.ink_kinds(&doc).await, ["InkLayer", "InkStroke"]);
    let p = format!("/v1/projects/{}/scene?root={}", ws.project, enc(&doc));
    let nodes = ws.app.get(&p).await.json()["nodes"].clone();
    assert_eq!(nodes[1]["meta"]["anchor"], key.as_str());
    assert_eq!(fs::read(ws.root().join("docs/plan.md")).unwrap(), original);

    // Editing the file keeps the node and its ink.
    let r = ws
        .write("docs/plan.md", "# Plan\n\nBody, edited\n", &sha(original))
        .await;
    assert_eq!(r.status, 200);
    assert_eq!(ink_ok(&ws.ink("docs/plan.md").await).1, doc);
    assert_eq!(ws.ink_kinds(&doc).await, ["InkLayer", "InkStroke"]);

    // Generic ops cannot delete or move the server-managed node.
    for op in [
        json!([{"op": "delete", "node": doc}]),
        json!([{"op": "move", "node": doc, "index": 0}]),
        json!([{"op": "set_meta", "node": doc, "key": "path", "value": "docs/other.md"}]),
        json!([{"op": "create", "kind": "RepoDoc", "meta": {"path": "docs/plan.md"}}]),
    ] {
        let r = ws.scene_ops(op.clone()).await;
        assert_eq!(
            (r.status, r.error().0.as_str()),
            (400, "SERVER_MANAGED"),
            "{op}"
        );
    }

    // The scene lists the node with its path as title.
    let all = ws
        .app
        .get(&format!("/v1/projects/{}/scene", ws.project))
        .await
        .json();
    let row = all["nodes"]
        .as_array()
        .unwrap()
        .iter()
        .find(|n| n["id"] == doc.as_str())
        .unwrap()
        .clone();
    assert_eq!(
        (row["kind"].clone(), row["title"].clone()),
        (json!("RepoDoc"), json!("docs/plan.md"))
    );

    // Deleting the file: no new ink root, but the stored ink stays.
    fs::remove_file(ws.root().join("docs/plan.md")).unwrap();
    assert_eq!(ws.ink("docs/plan.md").await.status, 404);
    assert_eq!(ws.ink_kinds(&doc).await, ["InkLayer", "InkStroke"]);
    // Restoring it (a checkout) finds the same node again.
    put_file(ws.root(), "docs/plan.md", original);
    assert_eq!(
        ink_ok(&ws.ink("docs/plan.md").await),
        ("docs/plan.md".to_owned(), doc, false)
    );
}

/// `canonicalize` reports the on-disk casing on Windows, so casing variants share one ink node.
#[cfg(windows)]
#[tokio::test]
async fn ink_casing_variants_share_one_node_on_windows() {
    let ws_repo = repo();
    put_file(ws_repo.path(), "docs/plan.md", b"p");
    put_file(ws_repo.path(), "docs/Guides/Intro.md", b"i");
    let mut ws = Ws::with_repo(ws_repo).await;
    let (path, plan, _) = ink_ok(&ws.ink("docs/plan.md").await);
    assert_eq!(path, "docs/plan.md");
    for variant in ["docs/PLAN.md", "docs/Plan.MD"] {
        assert_eq!(
            ink_ok(&ws.ink(variant).await),
            ("docs/plan.md".to_owned(), plan.clone(), false),
            "{variant}"
        );
    }
    let (path, intro, created) = ink_ok(&ws.ink("docs/guides/INTRO.md").await);
    assert_eq!((path.as_str(), created), ("docs/Guides/Intro.md", true));
    assert_eq!(ink_ok(&ws.ink("docs/Guides/Intro.md").await).1, intro);
    // The section prefix itself must be lowercase.
    let r = ws.ink("DOCS/plan.md").await;
    assert_eq!((r.status, r.error().0.as_str()), (400, "BAD_PATH"));
    assert_eq!(repo_doc_rows(&ws.app), 2);
}

/// The macOS check for the accepted APFS/HFS+ risk: casing and Unicode normalization variants of
/// one file should share one ink node. A failure here is that risk being real, not a regression.
#[cfg(target_os = "macos")]
#[tokio::test]
async fn ink_casing_and_normalization_variants_share_one_node_on_macos() {
    let ws_repo = repo();
    put_file(ws_repo.path(), "docs/plan.md", b"p");
    // Precomposed (NFC) "é" on disk.
    put_file(ws_repo.path(), "docs/caf\u{e9}.md", b"c");
    let mut ws = Ws::with_repo(ws_repo).await;
    let (_, plan, _) = ink_ok(&ws.ink("docs/plan.md").await);
    assert_eq!(ink_ok(&ws.ink("docs/PLAN.md").await).1, plan);
    let (_, cafe, _) = ink_ok(&ws.ink("docs/caf\u{e9}.md").await);
    // Decomposed (NFD) "e" + combining acute.
    assert_eq!(ink_ok(&ws.ink("docs/cafe\u{301}.md").await).1, cafe);
    assert_eq!(repo_doc_rows(&ws.app), 2);
}

#[tokio::test]
async fn ink_refuses_bad_paths_missing_files_unbound_projects_and_readers() {
    let ws_repo = repo();
    let root = ws_repo.path().to_path_buf();
    put_file(&root, "docs/a.md", b"a");
    put_file(&root, "docs/notes.txt", b"t");
    put_file(&root, "src/x.md", b"secret");
    let outside = cboard_testdir::tempdir().unwrap();
    put_file(outside.path(), "o.md", b"outside");
    let mut ws = Ws::with_repo(ws_repo).await;
    assert!(link_dir(outside.path(), &root.join("docs/out")));
    let long = format!("docs/{}.md", "a".repeat(1100));
    for bad in [
        "",
        "docs/../src/x.md",
        "docs\\a.md",
        "/docs/a.md",
        "docs/CON.md",
        "DOCS/a.md",
        "src/x.md",
        "docs/notes.txt",
        ".cboard/x.md",
        "docs/out/o.md",
        long.as_str(),
    ] {
        let r = ws.ink(bad).await;
        assert_eq!(
            (r.status, r.error().0.as_str()),
            (400, "BAD_PATH"),
            "{bad:?}"
        );
    }
    assert_eq!(ws.ink("docs/missing.md").await.status, 404);
    assert_eq!(repo_doc_rows(&ws.app), 0);

    // A project with no bound root.
    let unbound = ws.app.project("Unbound").await;
    let r = ws
        .app
        .call(
            "POST",
            &format!("/v1/projects/{unbound}/workspace/file/ink"),
            Some(json!({"path": "docs/a.md"})),
        )
        .await;
    assert_eq!((r.status, r.error().0.as_str()), (409, "WORKSPACE_UNBOUND"));

    // Someone else's project bound to the same root: a viewer is refused, an editor gets ink.
    let other = ws.app.other_user("Other");
    let (theirs, _, _) = ws.app.project_of(&other, "Theirs", "private");
    let canon = fs::canonicalize(&root).unwrap();
    workspaces::set_root(
        &ws.app.db.writer(),
        &theirs,
        canon.to_str().unwrap(),
        ws.app.clock.now(),
    )
    .unwrap();
    let me = ws.app.user.clone();
    let url = format!("/v1/projects/{theirs}/workspace/file/ink");
    ws.app.set_role(&theirs, &me, Some("viewer"));
    let r = ws
        .app
        .call("POST", &url, Some(json!({"path": "docs/a.md"})))
        .await;
    assert_eq!((r.status, r.error().0.as_str()), (403, "FORBIDDEN"));
    ws.app.set_role(&theirs, &me, None);
    let r = ws
        .app
        .call("POST", &url, Some(json!({"path": "docs/a.md"})))
        .await;
    assert_eq!(r.status, 404);
    assert_eq!(repo_doc_rows(&ws.app), 0);
    ws.app.set_role(&theirs, &me, Some("editor"));
    let r = ws
        .app
        .call("POST", &url, Some(json!({"path": "docs/a.md"})))
        .await;
    assert!(ink_ok(&r).2);
}

fn startup(
    dir: &Path,
    project: Option<&str>,
    workspace: Option<PathBuf>,
) -> Result<Arc<Db>, String> {
    let db = Arc::new(Db::open(dir.join("t.db")).unwrap());
    let mut cfg = ServerConfig::new(db.clone(), vec![9u8; 32], "u".into());
    cfg.initial_active_project = project.map(str::to_owned);
    cfg.initial_workspace = workspace;
    build_app_with_state(cfg).map(|_| db).map_err(|e| e.0)
}

#[test]
fn startup_workspace_binds_replaces_and_rejects_bad_input() {
    let dir = cboard_testdir::tempdir().unwrap();
    let project = {
        let db = Db::open(dir.path().join("t.db")).unwrap();
        cboard_sync::scene_store::migrate_all(&db).unwrap();
        let now = cboard_core::seams::SystemClock.now();
        let user = ensure_local_user(&db, &SystemIdGen, now).unwrap();
        cboard_storage::projects::create(&db, &SystemIdGen, now, &user, "P", "private").unwrap()
            ["id"]
            .as_str()
            .unwrap()
            .to_owned()
    };
    let (a, b) = (repo(), repo());
    let stored = |db: &Db| workspaces::get_root(&db.reader().unwrap(), &project).unwrap();

    let db = startup(dir.path(), Some(&project), Some(a.path().to_path_buf())).unwrap();
    assert_eq!(
        stored(&db).map(PathBuf::from),
        Some(fs::canonicalize(a.path()).unwrap())
    );
    drop(db);
    // Upper-case id is normalized like --project; a new root replaces the stored one.
    let upper = project.to_ascii_uppercase();
    let db = startup(dir.path(), Some(&upper), Some(b.path().to_path_buf())).unwrap();
    assert_eq!(
        stored(&db).map(PathBuf::from),
        Some(fs::canonicalize(b.path()).unwrap())
    );
    drop(db);

    let not_git = cboard_testdir::tempdir().unwrap();
    let err = startup(
        dir.path(),
        Some(&project),
        Some(not_git.path().to_path_buf()),
    )
    .err()
    .unwrap();
    assert!(err.contains(".git"), "{err}");
    let err = startup(
        dir.path(),
        Some("019a0000-0000-7000-8000-0000000000ff"),
        Some(a.path().to_path_buf()),
    )
    .err()
    .unwrap();
    assert!(err.contains("project not found"), "{err}");
    let err = startup(dir.path(), None, Some(a.path().to_path_buf()))
        .err()
        .unwrap();
    assert!(err.contains("--project"), "{err}");
}

#[tokio::test]
async fn a_later_listing_shows_edits_renames_and_deletions() {
    let ws_repo = repo();
    let root = ws_repo.path().to_owned();
    // Old change times, so that the titles are remembered between listings.
    let put = |rel: &str, text: &str, age: u64| {
        put_file(&root, rel, text.as_bytes());
        let at = std::time::SystemTime::now() - std::time::Duration::from_secs(age);
        let f = fs::File::options()
            .write(true)
            .open(root.join(rel))
            .unwrap();
        f.set_modified(at).unwrap();
    };
    put("docs/a.md", "# One", 60);
    put("docs/b.md", "# Bee", 60);
    put("docs/c.md", "# Sea", 60);
    let mut ws = Ws::with_repo(ws_repo).await;
    let titles = |r: &Resp| -> Vec<String> {
        r.json()["entries"]
            .as_array()
            .unwrap()
            .iter()
            .map(|e| e["title"].as_str().unwrap().to_owned())
            .collect()
    };
    assert_eq!(titles(&ws.list().await), ["One", "Bee", "Sea"]);

    put("docs/a.md", "# Two", 30);
    fs::rename(root.join("docs/b.md"), root.join("docs/d.md")).unwrap();
    fs::remove_file(root.join("docs/c.md")).unwrap();
    let r = ws.list().await;
    assert_eq!(paths(&r), ["docs/a.md", "docs/d.md"]);
    assert_eq!(titles(&r), ["Two", "Bee"]);

    put("docs/b.md", "# New", 60);
    assert_eq!(titles(&ws.list().await), ["Two", "New", "Bee"]);
}
