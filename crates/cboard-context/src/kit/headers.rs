//! Claude Code `headersHelper` for the cboard MCP server (.mcp.json): prints the auth header JSON.
//! Port of `scripts/cboard-kit/headers.js`. Makes no network call. Exits 1 with a fix hint on
//! stderr when there is no token.

use std::path::Path;

use super::config::{
    locate_root, read_reference_token, read_token, resolve_config, token_fix, Env,
};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HeadersResult {
    pub code: i32,
    pub stdout: Option<String>,
    pub stderr: Option<String>,
}

fn bearer_json(token: &str) -> String {
    // serde_json escapes the token like JSON.stringify would.
    format!(
        "{{\"Authorization\":{}}}",
        serde_json::Value::String(format!("Bearer {token}"))
    )
}

fn error(message: String) -> HeadersResult {
    HeadersResult {
        code: 1,
        stdout: None,
        stderr: Some(message),
    }
}

pub fn headers_result(env: Env<'_>, cwd: &Path, reference_name: Option<&str>) -> HeadersResult {
    let config = match resolve_config(env, &locate_root(cwd), true) {
        Ok(config) => config,
        Err(e) => return error(format!("cboard: {e}")),
    };
    if let Some(name) = reference_name.filter(|n| !n.is_empty()) {
        // A reference sends its own token only; it never falls back to the main token or $CBOARD_PAT.
        let Some(reference) = config.references.iter().find(|r| r.name == name) else {
            return error(format!("cboard: no reference named {name}"));
        };
        let token = read_reference_token(reference);
        if token.expose().is_empty() {
            return error(format!(
                "cboard: no token for reference {name}; save a graph:read token to {}",
                reference.token_file_rel
            ));
        }
        return HeadersResult {
            code: 0,
            stdout: Some(bearer_json(token.expose())),
            stderr: None,
        };
    }
    let token = read_token(&config, env);
    if token.expose().is_empty() {
        return error(format!("cboard: no token; {}", token_fix(&config)));
    }
    HeadersResult {
        code: 0,
        stdout: Some(bearer_json(token.expose())),
        stderr: None,
    }
}

/// `cboard headers [reference]`: prints the header JSON (the one deliberate place a token is printed).
pub async fn run_headers(argv: &[String]) -> i32 {
    let cwd = std::env::current_dir().unwrap_or_default();
    let result = headers_result(
        &super::config::process_env,
        &cwd,
        argv.first().map(String::as_str),
    );
    if let Some(out) = result.stdout {
        println!("{out}");
    }
    if let Some(err) = result.stderr {
        eprintln!("{err}");
    }
    result.code
}
