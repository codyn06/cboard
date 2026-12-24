//! `cboard init`: binds the repository to a local project. Finds the project by title (or
//! `--project`), creates it when there is none, and writes `.cboard.json`. The project is created
//! through the running local server when there is one, and straight in the database otherwise.

use crate::{config::InitConfig, migrate::DB_FILE, serve};
use cboard_context::kit::{
    config::{is_uuid, DEFAULT_SERVER},
    init::{
        bind_repository, create_project_http, existing_binding, infer_title, install_sync_hook,
        is_local_server, list_projects_http, repo_root,
    },
    mcp::local_healthy,
};
use cboard_core::seams::{Clock, SystemClock, SystemIdGen};
use cboard_storage::{projects, Db};
use std::{path::Path, time::Duration};

fn log(message: &str) {
    println!("cboard init: {message}");
}

/// `cboard init` in `cwd`; the exit code.
pub async fn run_in(cwd: &Path, cfg: &InitConfig) -> i32 {
    match init(cwd, cfg).await {
        Ok(()) => 0,
        Err(e) => {
            eprintln!("cboard init: {e}");
            2
        }
    }
}

async fn init(cwd: &Path, cfg: &InitConfig) -> Result<(), String> {
    let root = repo_root(cwd);
    if let Some((project, server)) = existing_binding(&root) {
        if let Some(asked) = cfg.project.as_deref() {
            if !asked.eq_ignore_ascii_case(&project) {
                return Err(format!(
                    "{} is already bound to project {project}; edit .cboard.json to rebind it",
                    root.display()
                ));
            }
        }
        if cfg.sync_hook {
            let hook = install_sync_hook(&root)?;
            log(&format!(
                "{} post-commit sync hook at {}",
                if hook.changed { "installed" } else { "kept" },
                hook.path.display()
            ));
            return Ok(());
        }
        log(&format!(
            "{} is already bound to project {project} (server {server}); nothing to do",
            root.display()
        ));
        return Ok(());
    }
    if let Some(p) = cfg.project.as_deref() {
        if !is_uuid(p) {
            return Err(format!("--project must be a project UUID (got \"{p}\")"));
        }
    }
    // A repository that names a server without a project keeps it, if it is a local one.
    let server = cboard_context::kit::config::read_config_file(&root)
        .ok()
        .flatten()
        .and_then(|c| c.get("server").and_then(|s| s.as_str().map(str::to_string)))
        .unwrap_or_else(|| DEFAULT_SERVER.to_string());
    if !is_local_server(&server) {
        return Err(format!(
            "{server} is not a local server: use `cboard connect --project <uuid>` for a hosted project"
        ));
    }
    let title = cfg.name.clone().unwrap_or_else(|| infer_title(&root));
    // Never mix HTTP and SQLite: explicit --data-dir always operates strictly on that database;
    // otherwise use the running server for both lookup and create, or the local database when offline.
    let use_server =
        !cfg.explicit_data_dir && local_healthy(&server, Duration::from_millis(500)).await;
    let project = if use_server {
        let projects = list_projects_http(&server).await?;
        match cfg.project.as_deref() {
            Some(id) => {
                let id_lower = id.to_ascii_lowercase();
                if !projects.iter().any(|p| p.id == id_lower) {
                    return Err(format!("project {id} is not on {server}"));
                }
                id_lower
            }
            None => {
                let trimmed = title.trim();
                let matches: Vec<&str> = projects
                    .iter()
                    .filter(|p| p.title.eq_ignore_ascii_case(trimmed))
                    .map(|p| p.id.as_str())
                    .collect();
                match matches.len() {
                    0 => {
                        let id = create_project_http(&server, &title).await?;
                        log(&format!("created project \"{title}\" ({id}) on {server}"));
                        id
                    }
                    1 => {
                        let id = matches[0].to_owned();
                        log(&format!("using the existing project \"{title}\" ({id})"));
                        id
                    }
                    _ => {
                        return Err(format!(
                            "ambiguous project title \"{trimmed}\"; matching IDs: {}. Pass one by UUID.",
                            matches.join(", ")
                        ));
                    }
                }
            }
        }
    } else {
        std::fs::create_dir_all(&cfg.data_dir)
            .map_err(|e| format!("cannot create {}: {e}", cfg.data_dir.display()))?;
        let db = Db::open(cfg.data_dir.join(DB_FILE)).map_err(|e| e.to_string())?;
        cboard_server::migrate_all(&db).map_err(|e| e.to_string())?;
        let now = SystemClock.now();
        let user =
            cboard_server::ensure_local_user(&db, &SystemIdGen, now).map_err(|e| e.to_string())?;
        match cfg.project.as_deref() {
            Some(id) => {
                if !serve::project_exists(&db, &user, id)? {
                    return Err(format!("project {id} is not in this database"));
                }
                id.to_ascii_lowercase()
            }
            None => match serve::find_by_title(&db, &user, &title)? {
                Some(id) => {
                    log(&format!("using the existing project \"{title}\" ({id})"));
                    id
                }
                None => {
                    let created =
                        projects::create(&db, &SystemIdGen, now, &user, &title, "private")
                            .map_err(|e| e.to_string())?;
                    let id = created["id"]
                        .as_str()
                        .unwrap_or_default()
                        .to_ascii_lowercase();
                    log(&format!(
                        "created project \"{title}\" ({id}) in {}",
                        cfg.data_dir.display()
                    ));
                    id
                }
            },
        }
    };
    let bound = bind_repository(&root, &server, &project)?;
    log(&format!(
        "wrote {} (project {project})",
        bound.config_file.display()
    ));
    for rel in &bound.ignored {
        log(&format!("added {rel} to .gitignore"));
    }
    if cfg.sync_hook {
        let hook = install_sync_hook(&root)?;
        log(&format!(
            "{} post-commit sync hook at {}",
            if hook.changed { "installed" } else { "kept" },
            hook.path.display()
        ));
    }
    log("global agent setup, once per machine: cboard setup");
    Ok(())
}
