//! Embedded in-process `cboard-server` lifecycle and OS data/config directory resolution.
//!
//! This is the only module in `cboard-desktop-gpui` that touches `cboard-server` /
//! `cboard-storage`; all GPUI views communicate with the server strictly over local HTTP/WS.

use cboard_core::seams::{Clock, IdGen, SystemClock, SystemIdGen};
use cboard_server::{build_app, ensure_local_user, migrate_all, serve, ServerConfig};
use cboard_storage::Db;
pub use cboard_storage::{
    restore::{Damaged, Restored},
    DbError,
};
use std::{
    io::Write,
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};
use tokio::sync::oneshot;

use cboard_storage::copies::DailyCopies;
pub use cboard_storage::copies::{self, CopyStatus};

pub const DEFAULT_MCP_PORT: u16 = 3847;
const DB_FILE: &str = "cboard.db";
const SESSION_KEY_FILE: &str = "session.key";
const SERVER_SHUTDOWN_TIMEOUT: Duration = Duration::from_millis(1500);

/// Resolves the OS data directory using the same convention as `cboard-cli`.
pub fn resolve_data_dir() -> PathBuf {
    resolve_data_dir_with_env(|k| std::env::var(k).ok().filter(|v| !v.is_empty()))
}

pub fn resolve_data_dir_with_env(env: impl Fn(&str) -> Option<String>) -> PathBuf {
    if let Some(v) = env("CBOARD_DATA_DIR") {
        return PathBuf::from(v);
    }
    data_dir_for(Os::current(), &env)
}

/// Resolves the OS config directory for `gpui-prefs.json`.
pub fn resolve_config_dir() -> PathBuf {
    resolve_config_dir_with_env(|k| std::env::var(k).ok().filter(|v| !v.is_empty()))
}

pub fn resolve_config_dir_with_env(env: impl Fn(&str) -> Option<String>) -> PathBuf {
    config_dir_for(Os::current(), &env)
}

/// Whose rules say where the folders are.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Os {
    Windows,
    /// macOS and iOS.
    Apple,
    /// Linux and the rest.
    Other,
}

impl Os {
    fn of(name: &str) -> Self {
        match name {
            "windows" => Self::Windows,
            "macos" | "ios" => Self::Apple,
            _ => Self::Other,
        }
    }

    fn current() -> Self {
        Self::of(std::env::consts::OS)
    }
}

fn application_support(home: String) -> PathBuf {
    PathBuf::from(home)
        .join("Library")
        .join("Application Support")
        .join("cboard")
}

fn config_dir_for(os: Os, env: &impl Fn(&str) -> Option<String>) -> PathBuf {
    let dir = match os {
        Os::Windows => env("APPDATA")
            .or_else(|| env("LOCALAPPDATA"))
            .map(|app_data| PathBuf::from(app_data).join("cboard"))
            .or_else(|| env("USERPROFILE").map(|home| PathBuf::from(home).join(".cboard"))),
        Os::Apple => env("HOME").map(application_support),
        Os::Other => env("XDG_CONFIG_HOME")
            .map(|xdg| PathBuf::from(xdg).join("cboard"))
            .or_else(|| env("HOME").map(|home| PathBuf::from(home).join(".config").join("cboard"))),
    };
    dir.unwrap_or_else(|| PathBuf::from("cboard-config"))
}

fn data_dir_for(os: Os, env: &impl Fn(&str) -> Option<String>) -> PathBuf {
    let dir = match os {
        Os::Windows => env("LOCALAPPDATA")
            .or_else(|| env("APPDATA"))
            .map(|app_data| PathBuf::from(app_data).join("cboard"))
            .or_else(|| env("USERPROFILE").map(|home| PathBuf::from(home).join(".cboard"))),
        Os::Apple => env("HOME").map(application_support),
        Os::Other => env("XDG_DATA_HOME")
            .map(|xdg| PathBuf::from(xdg).join("cboard"))
            .or_else(|| {
                let home = PathBuf::from(env("HOME")?);
                Some(home.join(".local").join("share").join("cboard"))
            }),
    };
    dir.unwrap_or_else(|| PathBuf::from("cboard-data"))
}

/// Loads or creates the persistent 32-byte session signing key in `dir/session.key`.
/// On Unix, the key file is created with mode `0600`.
pub fn session_key(dir: &Path) -> Result<Vec<u8>, String> {
    let path = dir.join(SESSION_KEY_FILE);
    if let Ok(hex) = std::fs::read_to_string(&path) {
        let trimmed = hex.trim();
        if trimmed.len() >= 64 && trimmed.len() % 2 == 0 {
            let bytes: Option<Vec<u8>> = (0..trimmed.len() / 2)
                .map(|i| u8::from_str_radix(&trimmed[2 * i..2 * i + 2], 16).ok())
                .collect();
            if let Some(b) = bytes.filter(|b| b.len() >= 32) {
                return Ok(b);
            }
        }
    }
    let mut bytes = [0u8; 32];
    getrandom::fill(&mut bytes).map_err(|e| format!("no system randomness: {e}"))?;
    let hex: String = bytes.iter().map(|b| format!("{b:02x}")).collect();
    write_secret_file(&path, hex.as_bytes())
        .map_err(|e| format!("cannot write {}: {e}", path.display()))?;
    Ok(bytes.to_vec())
}

pub(crate) fn write_secret_file(path: &Path, contents: &[u8]) -> std::io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
        let mut f = std::fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .mode(0o600)
            .open(path)?;
        f.write_all(contents)?;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600))?;
        Ok(())
    }
    #[cfg(not(unix))]
    {
        let mut f = std::fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .open(path)?;
        f.write_all(contents)
    }
}

/// Long enough for the app that asked to end.
const RESTORE_WAIT: Duration = Duration::from_secs(20);

/// Restores a copy of the database in `data_dir`, before a server runs on it.
pub fn restore_copy(data_dir: &Path, name: &str, damaged: Damaged) -> Result<Restored, DbError> {
    cboard_storage::restore::restore(
        &data_dir.join(DB_FILE),
        name,
        &copies::Env::system(),
        RESTORE_WAIT,
        damaged,
    )
}

/// The newest copy, when the database in `data_dir` is damaged.
pub fn copy_for_damaged(data_dir: &Path) -> Option<copies::CopyInfo> {
    let path = data_dir.join(DB_FILE);
    let newest = copies::copies_of(&path).into_iter().next()?;
    let why = cboard_storage::restore::damage(&path)?;
    cboard_core::log_error!("cboard: the database is damaged: {why}");
    Some(newest)
}

/// The database whose copies the app lists.
pub fn database_path(data_dir: &Path) -> PathBuf {
    data_dir.join(DB_FILE)
}

/// Binds a loopback listener. When `explicit_port` is `None`, tries `DEFAULT_MCP_PORT` (3847)
/// first and falls back to an OS-assigned ephemeral port (`0`) if busy. When `Some(port)`,
/// binds that exact port (`0` for ephemeral).
pub async fn bind_loopback_listener(
    explicit_port: Option<u16>,
) -> Result<(tokio::net::TcpListener, u16), String> {
    let listener = match explicit_port {
        Some(port) => tokio::net::TcpListener::bind(("127.0.0.1", port))
            .await
            .map_err(|e| format!("cannot bind 127.0.0.1:{port}: {e}"))?,
        None => match tokio::net::TcpListener::bind(("127.0.0.1", DEFAULT_MCP_PORT)).await {
            Ok(l) => l,
            Err(_) => tokio::net::TcpListener::bind(("127.0.0.1", 0))
                .await
                .map_err(|e| format!("cannot bind loopback port: {e}"))?,
        },
    };
    let port = listener
        .local_addr()
        .map_err(|e| format!("cannot read bound address: {e}"))?
        .port();
    Ok((listener, port))
}

pub struct EmbeddedServer {
    pub base_url: String,
    pub mcp_url: String,
    pub port: u16,
    pub data_dir: PathBuf,
    pub copies: CopyStatus,
    daily_copies: Option<DailyCopies>,
    shutdown_tx: Option<oneshot::Sender<()>>,
    runtime: Option<tokio::runtime::Runtime>,
}

impl EmbeddedServer {
    /// Initializes SQLite, runs migrations, ensures the local user and session key, binds the
    /// loopback listener, and spawns the embedded Axum server on a background Tokio runtime.
    pub fn start(data_dir: &Path, explicit_port: Option<u16>) -> Result<Self, String> {
        Self::start_on_own_thread(data_dir, explicit_port, true)
    }

    /// For tests: [`Self::start`] with no start-up import and no relay sync.
    pub fn start_without_background(
        data_dir: &Path,
        explicit_port: Option<u16>,
    ) -> Result<Self, String> {
        Self::start_on_own_thread(data_dir, explicit_port, false)
    }

    /// Leaves a current Tokio runtime for another thread.
    fn start_on_own_thread(
        data_dir: &Path,
        explicit_port: Option<u16>,
        background: bool,
    ) -> Result<Self, String> {
        if tokio::runtime::Handle::try_current().is_ok() {
            let dir = data_dir.to_path_buf();
            return std::thread::spawn(move || Self::start_inner(&dir, explicit_port, background))
                .join()
                .map_err(|_| "embedded server startup thread panicked".to_owned())?;
        }
        Self::start_inner(data_dir, explicit_port, background)
    }

    fn start_inner(
        data_dir: &Path,
        explicit_port: Option<u16>,
        background: bool,
    ) -> Result<Self, String> {
        std::fs::create_dir_all(data_dir)
            .map_err(|e| format!("cannot create {}: {e}", data_dir.display()))?;
        let db = Db::open(data_dir.join(DB_FILE)).map_err(|e| e.to_string())?;
        migrate_all(&db).map_err(|e| e.to_string())?;
        let user = ensure_local_user(&db, &SystemIdGen as &dyn IdGen, SystemClock.now())
            .map_err(|e| e.to_string())?;
        let key = session_key(data_dir)?;

        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .thread_name("cboard-gpui-server")
            .build()
            .map_err(|e| format!("cannot start async server runtime: {e}"))?;

        let (listener, actual_port) = runtime.block_on(bind_loopback_listener(explicit_port))?;

        let mut server_cfg = ServerConfig::new(Arc::new(db), key, user);
        server_cfg.allowed_origins = ServerConfig::loopback_origins(actual_port);
        server_cfg.start_background = background;
        let _rt_guard = runtime.enter();
        let app = build_app(server_cfg).map_err(|e| e.to_string())?;
        drop(_rt_guard);

        let (shutdown_tx, shutdown_rx) = oneshot::channel::<()>();
        runtime.spawn(async move {
            let shutdown = async move {
                let _ = shutdown_rx.await;
            };
            if let Err(e) = serve(listener, app, shutdown).await {
                cboard_core::log_error!("cboard-desktop-gpui: embedded server error: {e}");
            }
        });

        let copies = CopyStatus::default();
        let daily_copies = copies::start_daily(data_dir.join(DB_FILE), copies.clone());

        Ok(Self {
            base_url: format!("http://127.0.0.1:{actual_port}"),
            mcp_url: format!("http://127.0.0.1:{actual_port}/mcp"),
            port: actual_port,
            data_dir: data_dir.to_path_buf(),
            copies,
            daily_copies: Some(daily_copies),
            shutdown_tx: Some(shutdown_tx),
            runtime: Some(runtime),
        })
    }

    /// Deterministically shuts down the embedded server and waits up to `SERVER_SHUTDOWN_TIMEOUT`
    /// so the bound loopback port is released cleanly before process exit or restart.
    pub fn shutdown(&mut self) {
        // Stops the checks; a copy in progress is not waited for.
        self.daily_copies = None;
        if let Some(tx) = self.shutdown_tx.take() {
            let _ = tx.send(());
        }
        if let Some(rt) = self.runtime.take() {
            if tokio::runtime::Handle::try_current().is_ok() {
                let _ = std::thread::spawn(move || {
                    rt.shutdown_timeout(SERVER_SHUTDOWN_TIMEOUT);
                })
                .join();
            } else {
                rt.shutdown_timeout(SERVER_SHUTDOWN_TIMEOUT);
            }
        }
    }
}

impl Drop for EmbeddedServer {
    fn drop(&mut self) {
        self.shutdown();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::api::ApiClient;

    #[test]
    fn resolves_data_and_config_dirs_matching_cli_convention() {
        let with_override = |k: &str| (k == "CBOARD_DATA_DIR").then(|| "/custom/cboard".to_owned());
        assert_eq!(
            resolve_data_dir_with_env(with_override),
            PathBuf::from("/custom/cboard")
        );

        let os_env = |k: &str| match k {
            "LOCALAPPDATA" => Some("C:\\Users\\test\\AppData\\Local".into()),
            "APPDATA" => Some("C:\\Users\\test\\AppData\\Roaming".into()),
            "XDG_DATA_HOME" => Some("/home/test/.local/share".into()),
            "XDG_CONFIG_HOME" => Some("/home/test/.config".into()),
            "HOME" => Some("/home/test".into()),
            _ => None,
        };
        assert!(resolve_data_dir_with_env(os_env).ends_with("cboard"));
        assert!(resolve_config_dir_with_env(os_env).ends_with("cboard"));
    }

    fn home_and_xdg(k: &str) -> Option<String> {
        match k {
            "HOME" => Some("/home/test".into()),
            "XDG_DATA_HOME" => Some("/xdg/data".into()),
            "XDG_CONFIG_HOME" => Some("/xdg/config".into()),
            _ => None,
        }
    }

    #[test]
    fn each_system_has_its_folder_rules() {
        assert_eq!(Os::of("windows"), Os::Windows);
        assert_eq!(Os::of("macos"), Os::Apple);
        assert_eq!(Os::of("ios"), Os::Apple);
        for other in ["linux", "freebsd", "android"] {
            assert_eq!(Os::of(other), Os::Other);
        }
    }

    #[test]
    fn an_apple_system_keeps_both_folders_in_application_support() {
        let dir = PathBuf::from("/home/test")
            .join("Library")
            .join("Application Support")
            .join("cboard");
        assert_eq!(data_dir_for(Os::Apple, &home_and_xdg), dir);
        assert_eq!(config_dir_for(Os::Apple, &home_and_xdg), dir);
    }

    #[test]
    fn other_systems_follow_xdg_and_then_home() {
        let data = data_dir_for(Os::Other, &home_and_xdg);
        assert_eq!(data, PathBuf::from("/xdg/data").join("cboard"));
        let config = config_dir_for(Os::Other, &home_and_xdg);
        assert_eq!(config, PathBuf::from("/xdg/config").join("cboard"));
        let home = |k: &str| (k == "HOME").then(|| "/home/test".to_owned());
        let data = PathBuf::from("/home/test/.local/share/cboard");
        assert_eq!(data_dir_for(Os::Other, &home), data);
        let config = PathBuf::from("/home/test/.config/cboard");
        assert_eq!(config_dir_for(Os::Other, &home), config);
    }

    #[test]
    fn windows_keeps_data_local_and_config_roaming() {
        let env = |k: &str| match k {
            "LOCALAPPDATA" => Some("local".into()),
            "APPDATA" => Some("roaming".into()),
            "USERPROFILE" => Some("me".into()),
            _ => None,
        };
        let local = PathBuf::from("local").join("cboard");
        let roaming = PathBuf::from("roaming").join("cboard");
        assert_eq!(data_dir_for(Os::Windows, &env), local);
        assert_eq!(config_dir_for(Os::Windows, &env), roaming);
        let profile = |k: &str| (k == "USERPROFILE").then(|| "me".to_owned());
        let dir = PathBuf::from("me").join(".cboard");
        assert_eq!(data_dir_for(Os::Windows, &profile), dir);
        assert_eq!(config_dir_for(Os::Windows, &profile), dir);
    }

    #[test]
    fn a_system_that_says_nothing_gets_a_folder_here() {
        for os in [Os::Windows, Os::Apple, Os::Other] {
            assert_eq!(data_dir_for(os, &|_| None), PathBuf::from("cboard-data"));
            assert_eq!(
                config_dir_for(os, &|_| None),
                PathBuf::from("cboard-config")
            );
        }
    }

    #[test]
    fn embedded_server_reports_the_copy_already_there_and_makes_none_at_start() {
        let dir = tempfile::tempdir().unwrap();
        let backups = dir.path().join("backups");
        std::fs::create_dir(&backups).unwrap();
        std::fs::write(backups.join("cboard-2026-01-10T12-00-00.000Z-daily.db"), "").unwrap();
        let server = EmbeddedServer::start(dir.path(), Some(0)).unwrap();
        assert_eq!(
            server.copies.last_copy().map(|t| t.to_string()).as_deref(),
            Some("2026-01-10T12:00:00.000Z")
        );
        let made = std::fs::read_dir(&backups)
            .unwrap()
            .filter(|e| e.as_ref().unwrap().path().extension() == Some("db".as_ref()))
            .count();
        assert_eq!(made, 1);
    }

    #[test]
    fn embedded_server_serves_http_and_releases_port_on_shutdown() {
        let dir = tempfile::tempdir().unwrap();
        let mut server = EmbeddedServer::start(dir.path(), Some(0)).unwrap();
        let port = server.port;
        assert_ne!(port, 0);

        let client = ApiClient::new(server.base_url.clone()).unwrap();
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        rt.block_on(async {
            assert!(client.fetch_health().await.unwrap());
            let sess = client.fetch_session().await.unwrap();
            assert!(!sess.principal_id.is_empty());
            assert!(!sess.csrf_token.is_empty());
            let created = client
                .create_project("Runtime Test", "private")
                .await
                .unwrap();
            assert_eq!(created.title, "Runtime Test");
            let list = client.fetch_projects().await.unwrap();
            assert!(list.iter().any(|p| p.id == created.id));
        });
        drop(client);

        server.shutdown();

        // Port must be cleanly released and immediately rebindable.
        let mut restarted = EmbeddedServer::start(dir.path(), Some(port)).unwrap();
        assert_eq!(restarted.port, port);
        restarted.shutdown();
    }

    #[tokio::test]
    async fn a_server_without_background_work_serves_and_adds_no_boards() {
        let dir = tempfile::tempdir().unwrap();
        let mut server = EmbeddedServer::start_without_background(dir.path(), Some(0)).unwrap();
        let client = ApiClient::new(server.base_url.clone()).unwrap();
        let made = client.create_project("Quiet", "private").await.unwrap();
        server.shutdown();

        // The import would run at this start, with a project to find.
        let server = EmbeddedServer::start_without_background(dir.path(), Some(0)).unwrap();
        let client = ApiClient::new(server.base_url.clone()).unwrap();
        assert!(client.fetch_health().await.unwrap());
        let scene = client.fetch_scene(&made.id, None).await.unwrap();
        assert!(scene.nodes.is_empty());
    }

    #[test]
    fn live_embedded_server_scene_ops_and_undo_round_trip() {
        use crate::scene::{
            create_node_ops, create_page_ops, created_nodes_from_reply, created_page_id,
            text_edit_ops, CanvasTool, DesignScene,
        };
        use cboard_canvas::Aabb;
        use cboard_core::undo::UndoHistory;

        let dir = tempfile::tempdir().unwrap();
        let mut server = EmbeddedServer::start(dir.path(), Some(0)).unwrap();
        let client = ApiClient::new(server.base_url.clone()).unwrap();
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();

        rt.block_on(async {
            let proj = client
                .create_project("Live Undo RoundTrip", "private")
                .await
                .unwrap();
            let page_reply = client
                .write_scene_ops(&proj.id, create_page_ops("Design 1"))
                .await
                .unwrap();
            let page_id = created_page_id(&page_reply).unwrap();

            let resp = client.fetch_scene(&proj.id, Some(&page_id)).await.unwrap();
            let mut scene = DesignScene::new(&resp, &page_id);
            let mut history = UndoHistory::new();

            // Create text node over live HTTP and capture/record undo
            let create_ops = create_node_ops(
                CanvasTool::Text,
                &page_id,
                &Aabb::from_xywh(80.0, 90.0, 200.0, 40.0),
                "txt-1",
            )
            .unwrap();
            let pending = history.capture(&scene, &create_ops).unwrap();
            let reply = client
                .write_scene_ops(&proj.id, serde_json::to_value(&create_ops).unwrap())
                .await
                .unwrap();
            let created = created_nodes_from_reply(&reply);
            assert_eq!(created.len(), 1);
            let node_id = created[0].node_id.clone();
            history.record(pending, &created).unwrap();
            scene = scene.apply_ops(&create_ops, &created);

            // Edit text over live HTTP
            let edit_ops = text_edit_ops(&node_id, "Text", "Live Native").unwrap();
            let p_edit = history.capture(&scene, &edit_ops).unwrap();
            let edit_reply = client
                .write_scene_ops(&proj.id, serde_json::to_value(&edit_ops).unwrap())
                .await
                .unwrap();
            history
                .record(p_edit, &created_nodes_from_reply(&edit_reply))
                .unwrap();
            scene = scene.apply_ops(&edit_ops, &[]);

            let fetched = client.fetch_scene(&proj.id, Some(&page_id)).await.unwrap();
            let server_scene = DesignScene::new(&fetched, &page_id);
            assert_eq!(server_scene.get(&node_id).unwrap().node.text, "Live Native");

            // Undo text edit over live HTTP
            let undo_replay = history.undo(&scene).unwrap().unwrap();
            let undo_reply = client
                .write_scene_ops(&proj.id, serde_json::to_value(&undo_replay.ops).unwrap())
                .await
                .unwrap();
            let undo_created = created_nodes_from_reply(&undo_reply);
            history.resolve(&undo_replay, &undo_created);

            let fetched_after_undo = client.fetch_scene(&proj.id, Some(&page_id)).await.unwrap();
            let server_after_undo = DesignScene::new(&fetched_after_undo, &page_id);
            assert_eq!(server_after_undo.get(&node_id).unwrap().node.text, "Text");
        });

        drop(client);
        server.shutdown();
    }
}
