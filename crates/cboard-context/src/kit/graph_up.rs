//! Connects agents to the cboard graph: `cboard graph up|status|down|headers|export`
//! (`export` is in `graph_export`).
//! Port of `scripts/graph-up.js`. Nothing is started here (the local server is the cboard desktop
//! app or `cboard serve`, managed elsewhere); this only checks the connection, or prints the MCP
//! auth headers for Claude Code's `headersHelper`.
//!
//!   up / --up (default)  check the connection
//!   status / --status    check only
//!   headers / --headers  print MCP auth headers JSON
//!   down / --down        no-op

use std::path::Path;
use std::time::Duration;

use super::check::{connect_check, CheckOptions};
use super::config::{graph_target, locate_root};
use super::graph_export::run_export;
use super::headers::headers_result;
use super::mcp::http_client;
use super::util::dotenv_env;

fn log(message: &str) {
    eprintln!("cboard graph: {message}");
}

async fn healthy(api: &str) -> bool {
    http_client()
        .get(format!("{api}/healthz"))
        .timeout(Duration::from_millis(1500))
        .send()
        .await
        .is_ok_and(|r| r.status().is_success())
}

/// Returns the exit code of `mode` (`--up`, `--status`, `--headers` or `--down`, dashes optional).
pub async fn graph_mode(mode: &str, root: &Path) -> i32 {
    let mode = mode.trim_start_matches("--");
    let env = dotenv_env(root);
    let env = &*env;
    if mode == "down" {
        log("no managed server running");
        return 0;
    }
    let target = match graph_target(env, root) {
        Ok(target) => target,
        Err(e) => {
            log(&format!("FAILED: {e}"));
            return 1;
        }
    };
    // The hosted graph: nothing to start and no dev PAT to issue; tokens come from that server.
    if target.hosted {
        if mode == "headers" {
            // No network call here: Claude Code waits on this helper, and the service may be asleep.
            let result = headers_result(env, root, None);
            if let Some(out) = result.stdout {
                println!("{out}");
            }
            if let Some(err) = result.stderr {
                log(&err);
            }
            return result.code;
        }
        let result = connect_check(env, root, &CheckOptions::default()).await;
        log(&result.message);
        return result.code;
    }
    if mode == "headers" {
        println!("{{}}");
        return 0;
    }
    if healthy(&target.api).await {
        log(&format!("CONNECTED ({}/mcp)", target.api));
        return 0;
    }
    log(&format!(
        "DOWN ({}); start the cboard desktop app or run `cboard serve`",
        target.api
    ));
    1
}

/// `cboard graph <up|status|down|headers|export>`.
pub async fn run_graph(argv: &[String]) -> i32 {
    if argv.first().is_some_and(|a| a == "export") {
        return run_export(&argv[1..]).await;
    }
    let root = locate_root(&std::env::current_dir().unwrap_or_default());
    graph_mode(argv.first().map_or("--up", String::as_str), &root).await
}
