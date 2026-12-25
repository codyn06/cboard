//! Tests one reference project (a project of another cboard project read through its own token).
//! Port of `scripts/cboard-kit/references.js`. Never fails and never prints the token.
//! LEGACY hosted client (see `kit`): needs a token and the `list_projects` tool.

use serde_json::{json, Value};

use super::config::{read_reference_token, Reference};
use super::mcp::{describe_whoami, fetch_whoami, mcp_call, McpErrorKind, DEFAULT_TIMEOUT_MS};
use super::util::js_str;

/// `readOnly` is known only when the server answers `whoami`; a write-capable token makes `ok`
/// true with a warning in `message` (the reference still works, it should just not write).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReferenceCheck {
    pub name: String,
    pub ok: bool,
    pub title: Option<String>,
    pub read_only: Option<bool>,
    pub message: String,
}

fn failed(name: &str, message: String) -> ReferenceCheck {
    ReferenceCheck {
        name: name.to_string(),
        ok: false,
        title: None,
        read_only: None,
        message,
    }
}

/// `api` is the server the reference is read from (the main config's `api`).
pub async fn check_reference(
    api: &str,
    reference: &Reference,
    timeout_ms: Option<u64>,
) -> ReferenceCheck {
    let timeout = timeout_ms.unwrap_or(DEFAULT_TIMEOUT_MS);
    let (name, project_id) = (&reference.name, &reference.project_id);
    let token = read_reference_token(reference);
    if token.expose().is_empty() {
        return failed(
            name,
            format!(
                "reference {name}: token missing; create a graph:read token for project {project_id} and save it to {}",
                reference.token_file_rel
            ),
        );
    }
    let call = |tool: &'static str| mcp_call(api, &token, tool, json!({}), timeout);
    let projects = match call("list_projects").await {
        Ok(listed) => listed
            .get("data")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default(),
        Err(error) => {
            return failed(
                name,
                if error.kind == McpErrorKind::Unauthorized {
                    format!(
                        "reference {name}: token rejected; create a new graph:read token for project {project_id} and save it to {}",
                        reference.token_file_rel
                    )
                } else {
                    format!("reference {name}: graph unreachable ({api}); retry later")
                },
            )
        }
    };
    let Some(project) = projects
        .iter()
        .find(|p| p.get("id").and_then(Value::as_str) == Some(project_id))
    else {
        return failed(
            name,
            format!(
                "reference {name}: project {project_id} is not visible to this token: the project owner must add you as a member"
            ),
        );
    };
    let info = fetch_whoami(call("whoami"))
        .await
        .map(|me| describe_whoami(&me));
    let title = js_str(project.get("title"));
    if info.as_ref().is_some_and(|i| !i.read_only) {
        return ReferenceCheck {
            name: name.clone(),
            ok: true,
            read_only: Some(false),
            message: format!(
                "reference {name} (\"{title}\"): this token can write; use a graph:read token so the reference stays read-only"
            ),
            title: Some(title),
        };
    }
    ReferenceCheck {
        name: name.clone(),
        ok: true,
        read_only: info.as_ref().map(|_| true),
        message: format!(
            "reference {name} (\"{title}\"): {}",
            if info.is_some() {
                "read-only"
            } else {
                "reachable (write access not checked: older server)"
            }
        ),
        title: Some(title),
    }
}
