//! Local runtime helpers for the desktop wrapper: OS data directory resolution matching
//! `cboard-cli`, persistent `session.key` management, in-process Axum server boot with
//! predictable MCP port binding, and OS default browser launch.

use cboard_core::seams::{Clock, IdGen, SystemClock, SystemIdGen};
use cboard_server::migrate_all as migrate;
use cboard_server::{build_app, ensure_local_user, serve, ServerConfig};
use cboard_storage::Db;
use serde::{Deserialize, Serialize};
use std::{
    io::Write,
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};
use tokio::sync::oneshot;

pub const DEFAULT_MCP_PORT: u16 = 3847;
pub const DESKTOP_PREFS_FILE: &str = "desktop-prefs.json";
const DB_FILE: &str = "cboard.db";
const SESSION_KEY_FILE: &str = "session.key";
const SERVER_SHUTDOWN_TIMEOUT: Duration = Duration::from_millis(1500);

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DesktopPrefs {
    #[serde(default)]
    pub unload_ui_on_close: bool,
}

/// Loads persisted desktop preferences from `path`, falling back to defaults if the file is
/// missing, unreadable, or contains invalid JSON.
pub fn load_desktop_prefs(path: &Path) -> DesktopPrefs {
    std::fs::read_to_string(path)
        .ok()
        .and_then(|raw| {
            serde_json::from_str::<DesktopPrefs>(raw.trim_start_matches('\u{feff}')).ok()
        })
        .unwrap_or_default()
}

/// Persists desktop preferences as formatted JSON at `path`.
pub fn save_desktop_prefs(path: &Path, prefs: &DesktopPrefs) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|e| format!("cannot create {}: {e}", parent.display()))?;
    }
    let json = serde_json::to_string_pretty(prefs)
        .map_err(|e| format!("cannot serialize desktop prefs: {e}"))?;
    std::fs::write(path, json).map_err(|e| format!("cannot write {}: {e}", path.display()))
}

/// Resolves the OS data directory using the same convention as `cboard-cli`.
pub fn resolve_data_dir() -> PathBuf {
    resolve_data_dir_with_env(|k| std::env::var(k).ok().filter(|v| !v.is_empty()))
}

pub fn resolve_data_dir_with_env(env: impl Fn(&str) -> Option<String>) -> PathBuf {
    if let Some(v) = env("CBOARD_DATA_DIR") {
        return PathBuf::from(v);
    }
    os_default_data_dir(&env)
}

fn os_default_data_dir(env: &impl Fn(&str) -> Option<String>) -> PathBuf {
    #[cfg(target_os = "windows")]
    {
        if let Some(local) = env("LOCALAPPDATA") {
            return PathBuf::from(local).join("cboard");
        }
        if let Some(roaming) = env("APPDATA") {
            return PathBuf::from(roaming).join("cboard");
        }
        if let Some(profile) = env("USERPROFILE") {
            return PathBuf::from(profile).join(".cboard");
        }
        PathBuf::from("cboard-data")
    }
    #[cfg(target_os = "macos")]
    {
        if let Some(home) = env("HOME") {
            return PathBuf::from(home)
                .join("Library")
                .join("Application Support")
                .join("cboard");
        }
        PathBuf::from("cboard-data")
    }
    #[cfg(not(any(target_os = "windows", target_os = "macos")))]
    {
        if let Some(xdg) = env("XDG_DATA_HOME") {
            return PathBuf::from(xdg).join("cboard");
        }
        if let Some(home) = env("HOME") {
            return PathBuf::from(home)
                .join(".local")
                .join("share")
                .join("cboard");
        }
        PathBuf::from("cboard-data")
    }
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

fn write_secret_file(path: &Path, contents: &[u8]) -> std::io::Result<()> {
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

/// Attempts to bind `127.0.0.1:preferred_port` first so local MCP clients have a stable URL;
/// falls back to an OS-assigned ephemeral port (`127.0.0.1:0`) if the preferred port is busy.
pub async fn bind_loopback_listener(
    preferred_port: u16,
) -> Result<(tokio::net::TcpListener, u16), String> {
    let listener = match tokio::net::TcpListener::bind(("127.0.0.1", preferred_port)).await {
        Ok(l) => l,
        Err(_) => tokio::net::TcpListener::bind(("127.0.0.1", 0))
            .await
            .map_err(|e| format!("cannot bind loopback port: {e}"))?,
    };
    let port = listener
        .local_addr()
        .map_err(|e| format!("cannot read bound address: {e}"))?
        .port();
    Ok((listener, port))
}

pub struct EmbeddedServer {
    pub app_url: String,
    pub mcp_url: String,
    shutdown_tx: Option<oneshot::Sender<()>>,
    runtime: Option<tokio::runtime::Runtime>,
}

impl EmbeddedServer {
    /// Initializes SQLite, runs migrations, ensures the local user and session key, binds the
    /// loopback listener, and spawns the embedded Axum server on a background Tokio runtime.
    /// Safe to call from inside an active Tokio runtime (offloads `block_on` to an OS thread).
    pub fn start(data_dir: &Path, preferred_port: u16) -> Result<Self, String> {
        if tokio::runtime::Handle::try_current().is_ok() {
            let dir = data_dir.to_path_buf();
            return std::thread::spawn(move || Self::start_inner(&dir, preferred_port))
                .join()
                .map_err(|_| "embedded server startup thread panicked".to_owned())?;
        }
        Self::start_inner(data_dir, preferred_port)
    }

    fn start_inner(data_dir: &Path, preferred_port: u16) -> Result<Self, String> {
        std::fs::create_dir_all(data_dir)
            .map_err(|e| format!("cannot create {}: {e}", data_dir.display()))?;
        let db = Db::open(data_dir.join(DB_FILE)).map_err(|e| e.to_string())?;
        migrate(&db).map_err(|e| e.to_string())?;
        let user = ensure_local_user(&db, &SystemIdGen as &dyn IdGen, SystemClock.now())
            .map_err(|e| e.to_string())?;
        let key = session_key(data_dir)?;

        let runtime = tokio::runtime::Builder::new_multi_thread()
            .enable_all()
            .thread_name("cboard-server")
            .build()
            .map_err(|e| format!("cannot start async runtime: {e}"))?;

        let (listener, actual_port) = runtime.block_on(bind_loopback_listener(preferred_port))?;

        let mut server_cfg = ServerConfig::new(Arc::new(db), key, user);
        server_cfg.allowed_origins = ServerConfig::loopback_origins(actual_port);
        server_cfg.embed_web = true;
        let _rt_guard = runtime.enter();
        let app = build_app(server_cfg).map_err(|e| e.to_string())?;
        drop(_rt_guard);

        let (shutdown_tx, shutdown_rx) = oneshot::channel::<()>();
        runtime.spawn(async move {
            let shutdown = async move {
                let _ = shutdown_rx.await;
            };
            if let Err(e) = serve(listener, app, shutdown).await {
                eprintln!("cboard-desktop: server error: {e}");
            }
        });

        Ok(Self {
            app_url: format!("http://127.0.0.1:{actual_port}/"),
            mcp_url: format!("http://127.0.0.1:{actual_port}/mcp"),
            shutdown_tx: Some(shutdown_tx),
            runtime: Some(runtime),
        })
    }

    /// Deterministically shuts down the embedded server and waits up to `SERVER_SHUTDOWN_TIMEOUT`
    /// so the bound loopback port is released before restart. Safe to call from an active Tokio
    /// runtime (offloads `Runtime::shutdown_timeout` to an OS thread to avoid nested-runtime panics).
    pub fn shutdown(&mut self) {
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

/// Opens `url` in the OS default browser without flashing a console window on Windows.
pub fn open_browser(url: &str) -> std::io::Result<()> {
    #[cfg(target_os = "windows")]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        std::process::Command::new("cmd")
            .args(["/C", "start", "", url])
            .creation_flags(CREATE_NO_WINDOW)
            .spawn()?;
        Ok(())
    }
    #[cfg(target_os = "macos")]
    {
        std::process::Command::new("open").arg(url).spawn()?;
        Ok(())
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        std::process::Command::new("xdg-open").arg(url).spawn()?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolves_data_dir_matching_cli_convention() {
        let with_override = |k: &str| (k == "CBOARD_DATA_DIR").then(|| "/custom/cboard".to_owned());
        assert_eq!(
            resolve_data_dir_with_env(with_override),
            PathBuf::from("/custom/cboard")
        );

        let os_env = |k: &str| match k {
            "LOCALAPPDATA" => Some("C:\\Users\\test\\AppData\\Local".into()),
            "XDG_DATA_HOME" => Some("/home/test/.local/share".into()),
            "HOME" => Some("/home/test".into()),
            _ => None,
        };
        assert!(resolve_data_dir_with_env(os_env).ends_with("cboard"));
    }

    #[test]
    fn session_key_is_created_and_persisted() {
        let dir = tempfile::tempdir().unwrap();
        let first = session_key(dir.path()).unwrap();
        assert_eq!(first.len(), 32);
        let second = session_key(dir.path()).unwrap();
        assert_eq!(first, second);
    }

    #[test]
    fn bind_loopback_falls_back_when_preferred_port_busy() {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        rt.block_on(async {
            let occupied = tokio::net::TcpListener::bind(("127.0.0.1", 0))
                .await
                .unwrap();
            let busy_port = occupied.local_addr().unwrap().port();

            let (_listener, fallback_port) = bind_loopback_listener(busy_port).await.unwrap();
            assert_ne!(fallback_port, busy_port);
            assert_ne!(fallback_port, 0);
        });
    }

    #[test]
    fn desktop_prefs_json_round_trip() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(DESKTOP_PREFS_FILE);
        let prefs = DesktopPrefs {
            unload_ui_on_close: true,
        };
        save_desktop_prefs(&path, &prefs).unwrap();
        assert_eq!(load_desktop_prefs(&path), prefs);

        let disabled = DesktopPrefs {
            unload_ui_on_close: false,
        };
        save_desktop_prefs(&path, &disabled).unwrap();
        assert_eq!(load_desktop_prefs(&path), disabled);
    }

    #[test]
    fn desktop_prefs_defaults_on_missing_or_corrupt_file() {
        let dir = tempfile::tempdir().unwrap();
        let missing = dir.path().join("missing.json");
        assert_eq!(load_desktop_prefs(&missing), DesktopPrefs::default());
        assert!(!load_desktop_prefs(&missing).unload_ui_on_close);

        let corrupt = dir.path().join(DESKTOP_PREFS_FILE);
        std::fs::write(&corrupt, "{ not valid json").unwrap();
        assert_eq!(load_desktop_prefs(&corrupt), DesktopPrefs::default());
    }

    #[test]
    fn embedded_server_shutdown_and_restart_from_active_tokio_runtime() {
        let dir = tempfile::tempdir().unwrap();
        let mut server = EmbeddedServer::start(dir.path(), 0).unwrap();
        let bound_port: u16 = server
            .app_url
            .trim_start_matches("http://127.0.0.1:")
            .trim_end_matches('/')
            .parse()
            .unwrap();

        let outer_rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        outer_rt.block_on(async {
            server.shutdown();
            let mut restarted = EmbeddedServer::start(dir.path(), bound_port).unwrap();
            assert_eq!(restarted.app_url, format!("http://127.0.0.1:{bound_port}/"));
            restarted.shutdown();
        });
    }
}
