//! `cboard serve`: initializes the data directory, runs migrations, ensures the single local user
//! and persistent session secret, starts the HTTP/WS/MCP server, and optionally opens a browser.

use crate::{config::ServeConfig, migrate::DB_FILE};
use cboard_core::seams::{Clock, IdGen, SystemClock, SystemIdGen};
use cboard_server::{build_app, ensure_local_user, serve, ServerConfig};
use cboard_storage::{
    access::{self, Principal},
    Db,
};
use cboard_sync::scene_store::migrate_all as migrate;
use std::{io::Write, path::Path, sync::Arc, time::Instant};

const SESSION_KEY_FILE: &str = "session.key";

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

fn format_url(host: &str, port: u16) -> String {
    if host.contains(':') && !host.starts_with('[') {
        format!("http://[{host}]:{port}")
    } else {
        format!("http://{host}:{port}")
    }
}

fn allowed_origins(host: &str, port: u16) -> Vec<String> {
    let mut origins = ServerConfig::loopback_origins(port);
    let url = format_url(host, port);
    if !origins.iter().any(|o| o == &url) {
        origins.push(url);
    }
    origins
}

/// Opt-in browser launch (only called when `--open` is passed).
fn open_browser(url: &str) -> std::io::Result<()> {
    #[cfg(target_os = "windows")]
    {
        std::process::Command::new("cmd")
            .args(["/C", "start", "", url])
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

async fn shutdown_signal() {
    #[cfg(unix)]
    {
        let ctrl_c = async {
            let _ = tokio::signal::ctrl_c().await;
        };
        let terminate = async {
            if let Ok(mut sig) =
                tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
            {
                sig.recv().await;
            }
        };
        tokio::select! {
            _ = ctrl_c => {},
            _ = terminate => {},
        }
    }
    #[cfg(not(unix))]
    {
        let _ = tokio::signal::ctrl_c().await;
    }
}

fn readable_projects(db: &Db, user: &str) -> Result<Vec<access::ProjectAccess>, String> {
    let principal = Principal::Human {
        id: user.to_owned(),
    };
    let conn = db.reader().map_err(|e| e.to_string())?;
    access::list_projects(&conn, SystemClock.now(), &principal).map_err(|e| e.to_string())
}

/// The one project titled `title` (case-insensitive); None when there is none, an error naming
/// the ids when several share it.
fn unique_by_title(
    projects: &[access::ProjectAccess],
    title: &str,
) -> Result<Option<String>, String> {
    let matches: Vec<_> = projects
        .iter()
        .filter(|p| p.title.eq_ignore_ascii_case(title))
        .collect();
    match matches.len() {
        0 => Ok(None),
        1 => Ok(Some(matches[0].id.clone())),
        _ => {
            let ids: Vec<&str> = matches.iter().map(|p| p.id.as_str()).collect();
            Err(format!(
                "ambiguous project title \"{title}\"; matching IDs: {}. Pass one by UUID.",
                ids.join(", ")
            ))
        }
    }
}

/// `cboard init`: the project titled `title`, if any (ambiguity is an error).
pub fn find_by_title(db: &Db, user: &str, title: &str) -> Result<Option<String>, String> {
    unique_by_title(&readable_projects(db, user)?, title.trim())
}

/// True when `id` is a project the local user can read.
pub fn project_exists(db: &Db, user: &str, id: &str) -> Result<bool, String> {
    let id = id.to_ascii_lowercase();
    Ok(readable_projects(db, user)?.iter().any(|p| p.id == id))
}

/// Resolves `--project <id-or-name>` against owned/readable projects (including archived).
pub fn resolve_project(db: &Db, user: &str, query: &str) -> Result<String, String> {
    let trimmed = query.trim();
    if trimmed.is_empty() {
        return Err("--project requires a non-empty project ID or title".into());
    }
    let projects = readable_projects(db, user)?;
    let q_lower = trimmed.to_ascii_lowercase();
    if let Some(p) = projects.iter().find(|p| p.id == q_lower) {
        return Ok(p.id.clone());
    }
    unique_by_title(&projects, trimmed)?.ok_or_else(|| format!("project not found: {trimmed}"))
}

/// CLI entrypoint for `cboard serve`.
pub async fn run(cfg: ServeConfig) -> Result<(), String> {
    let host = crate::config::normalize_loopback_host(&cfg.host)?;
    let started = Instant::now();

    std::fs::create_dir_all(&cfg.data_dir)
        .map_err(|e| format!("cannot create {}: {e}", cfg.data_dir.display()))?;
    let db = Db::open(cfg.data_dir.join(DB_FILE)).map_err(|e| e.to_string())?;
    migrate(&db).map_err(|e| e.to_string())?;
    let user = ensure_local_user(&db, &SystemIdGen as &dyn IdGen, SystemClock.now())
        .map_err(|e| e.to_string())?;
    let initial_active_project = match cfg.project.as_deref() {
        Some(q) => Some(resolve_project(&db, &user, q)?),
        None => None,
    };
    let key = session_key(&cfg.data_dir)?;

    let listener = tokio::net::TcpListener::bind((host.as_str(), cfg.port))
        .await
        .map_err(|e| bind_error(&host, cfg.port, &e))?;
    let local_addr = listener
        .local_addr()
        .map_err(|e| format!("cannot read bound address: {e}"))?;
    if !local_addr.ip().is_loopback() {
        return Err(format!(
            "refusing to bind non-loopback address {}: local cboard has no network authentication",
            local_addr.ip()
        ));
    }
    let actual_port = local_addr.port();

    let mut server_cfg = ServerConfig::new(Arc::new(db), key, user);
    server_cfg.allowed_origins = allowed_origins(&host, actual_port);
    server_cfg.web_dist = cfg.web_dir;
    server_cfg.embed_web = true;
    server_cfg.initial_active_project = initial_active_project;
    // A relative --workspace is taken from the current directory.
    server_cfg.initial_workspace = match cfg.workspace {
        Some(p) => Some(std::path::absolute(&p).map_err(|e| format!("--workspace: {e}"))?),
        None => None,
    };
    let app = build_app(server_cfg).map_err(|e| e.to_string())?;

    let url = format_url(&host, actual_port);
    let elapsed_ms = started.elapsed().as_millis();
    println!("cboard listening on {url} (ready in {elapsed_ms}ms)");
    let _ = std::io::stdout().flush();

    if cfg.open_browser {
        if let Err(e) = open_browser(&url) {
            eprintln!("cboard: could not open browser: {e}");
        }
    }

    serve(listener, app, shutdown_signal())
        .await
        .map_err(|e| e.to_string())
}

/// Why the listener could not start; a busy port is most often the desktop app.
fn bind_error(host: &str, port: u16, e: &std::io::Error) -> String {
    if e.kind() == std::io::ErrorKind::AddrInUse {
        return format!(
            "port {port} on {host} is in use (the cboard desktop app may already be running on it); stop it or pass --port N, and set server in .cboard.json to match"
        );
    }
    format!("cannot listen on {host}:{port}: {e}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_busy_port_names_the_desktop_app_and_the_override() {
        let busy = std::io::Error::from(std::io::ErrorKind::AddrInUse);
        let message = bind_error("127.0.0.1", 3847, &busy);
        assert!(
            message.contains("port 3847") && message.contains("desktop app"),
            "{message}"
        );
        assert!(message.contains("--port"), "{message}");
        let denied = std::io::Error::from(std::io::ErrorKind::PermissionDenied);
        assert!(bind_error("127.0.0.1", 80, &denied).starts_with("cannot listen on 127.0.0.1:80"));
    }

    #[tokio::test]
    async fn binding_a_taken_port_reports_it_in_use() {
        let taken = tokio::net::TcpListener::bind(("127.0.0.1", 0))
            .await
            .unwrap();
        let port = taken.local_addr().unwrap().port();
        let e = tokio::net::TcpListener::bind(("127.0.0.1", port))
            .await
            .unwrap_err();
        assert!(bind_error("127.0.0.1", port, &e).contains("is in use"));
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
    fn formats_ipv4_and_ipv6_urls() {
        assert_eq!(format_url("127.0.0.1", 5393), "http://127.0.0.1:5393");
        assert_eq!(format_url("::1", 5393), "http://[::1]:5393");
    }

    #[test]
    fn resolve_project_matches_id_title_archived_and_rejects_ambiguous() {
        let dir = tempfile::tempdir().unwrap();
        let db = Db::open(dir.path().join("t.db")).unwrap();
        migrate(&db).unwrap();
        let now = SystemClock.now();
        let user = ensure_local_user(&db, &SystemIdGen as &dyn IdGen, now).unwrap();

        let p1 =
            cboard_storage::projects::create(&db, &SystemIdGen, now, &user, "Alpha App", "private")
                .unwrap()["id"]
                .as_str()
                .unwrap()
                .to_owned();
        let p2 = cboard_storage::projects::create(
            &db,
            &SystemIdGen,
            now,
            &user,
            "Archived One",
            "private",
        )
        .unwrap()["id"]
            .as_str()
            .unwrap()
            .to_owned();
        cboard_storage::projects::archive(&db, &SystemIdGen, now, &user, &p2).unwrap();

        // Exact ID and uppercase ID match.
        assert_eq!(resolve_project(&db, &user, &p1).unwrap(), p1);
        assert_eq!(
            resolve_project(&db, &user, &p1.to_ascii_uppercase()).unwrap(),
            p1
        );
        // Case-insensitive title match.
        assert_eq!(resolve_project(&db, &user, "  alpha app ").unwrap(), p1);
        // Archived project match.
        assert_eq!(resolve_project(&db, &user, "archived one").unwrap(), p2);
        // Not found / empty.
        assert!(resolve_project(&db, &user, "").is_err());
        assert!(resolve_project(&db, &user, "nope").is_err());

        // Ambiguous title.
        let p3 =
            cboard_storage::projects::create(&db, &SystemIdGen, now, &user, "Dup Title", "private")
                .unwrap()["id"]
                .as_str()
                .unwrap()
                .to_owned();
        let p4 =
            cboard_storage::projects::create(&db, &SystemIdGen, now, &user, "dup title", "private")
                .unwrap()["id"]
                .as_str()
                .unwrap()
                .to_owned();
        let err = resolve_project(&db, &user, "Dup Title").unwrap_err();
        assert!(err.contains("ambiguous"), "{err}");
        assert!(err.contains(&p3) && err.contains(&p4), "{err}");
    }
}
