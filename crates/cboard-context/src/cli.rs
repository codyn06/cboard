//! `cboard sync` (code layer): the port of `packages/code-context/src/cli.ts` `sync()`.

use crate::api::{sync_snapshot, ContextApi, ContextApiOptions, SyncInfo};
use crate::cache::FileHeadStore;
use crate::config::{options, resolve_sync, sync_deadline, with_timeout_hint};
use crate::extract::{code_config, extract, git_toplevel};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Arc;

pub const SYNC_HELP: &str = "Usage: cboard sync [--repo PATH] [--project UUID] [--server URL] [--token-env NAME] [--state PATH] [--timeout SECONDS]

Project, server and token come from .cboard.json and the repo token file when the flags are omitted.
--timeout bounds one run (default 1800 for a local server, 600 for a hosted one); a run that stops
early continues where it left off when run again.
";

/// Extracts the repository at HEAD and reconciles it with the graph. Errors are the messages the
/// JS printed; the caller prints them and exits 1.
pub async fn sync(
    argv: &[String],
    cwd: &Path,
    env: &dyn Fn(&str) -> Option<String>,
    out: &mut dyn Write,
    err: &mut dyn Write,
) -> Result<(), String> {
    let args = options(argv).map_err(|e| e.to_string())?;
    let requested = std::path::absolute(
        args.get("repo")
            .map(PathBuf::from)
            .unwrap_or_else(|| cwd.to_path_buf()),
    )
    .map_err(|e| e.to_string())?;
    let root = git_toplevel(&requested, Path::new("git"));
    let resolved = resolve_sync(&args, &root, env).map_err(|e| e.to_string())?;
    let deadline = sync_deadline(&args, resolved.local).map_err(|e| e.to_string())?;
    let heads = Arc::new(FileHeadStore::new(FileHeadStore::default_dir(env)));
    let api = ContextApi::new(
        &resolved.server,
        &resolved.project,
        resolved.token,
        ContextApiOptions {
            heads: Some(heads),
            local: resolved.local,
            deadline: Some(deadline),
            ..Default::default()
        },
    )
    .map_err(|e| e.to_string())?;
    let config = code_config(&root);
    let extracted = {
        let root = root.clone();
        tokio::task::spawn_blocking(move || extract(&root, "HEAD", &config))
            .await
            .map_err(|e| e.to_string())?
            .map_err(|e| e.to_string())?
    };
    let summary = serde_json::to_value(&extracted.summary).map_err(|e| e.to_string())?;
    let info = SyncInfo {
        project: &resolved.project,
        repo: &extracted.repo,
        commit: &extracted.commit,
        namespace: &extracted.namespace,
        summary: &summary,
    };
    let state = args.get("state").map(PathBuf::from);
    sync_snapshot(
        &api,
        &extracted.snapshot,
        &info,
        state.as_deref(),
        &root,
        out,
        err,
    )
    .await
    .map_err(|e| with_timeout_hint(e.to_string()))?;
    Ok(())
}

/// `cboard sync` entry point: exit code 0 or 1, as `cboard.ts` returned.
pub async fn run_sync(argv: &[String]) -> i32 {
    if argv.iter().any(|a| a == "--help" || a == "-h") {
        println!("{SYNC_HELP}");
        return 0;
    }
    let cwd = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
    let (mut out, mut err) = (std::io::stdout(), std::io::stderr());
    match sync(argv, &cwd, &crate::config::process_env, &mut out, &mut err).await {
        Ok(()) => 0,
        Err(message) => {
            eprintln!("{message}");
            1
        }
    }
}
