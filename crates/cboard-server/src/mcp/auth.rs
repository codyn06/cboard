//! Who calls `/mcp`: a bearer token (`cbp_...`) or nobody. Tokenless callers get the public read
//! tools; the protected ones answer 401 `invalid_token` before any dispatch (mcp/index.ts:406-416).

use crate::{
    app::{blocking, AppState},
    errors::{rest_access_error, ApiResult},
    routes::graph::authorization,
};
use axum::http::HeaderMap;
use cboard_storage::access::{self, Principal};
use serde_json::Value;
use std::sync::Arc;

/// Tools that need a valid token: a tokenless call gets 401 with a Bearer challenge.
pub const PROTECTED_TOOLS: [&str; 8] = [
    "whoami",
    "submit_contribution",
    "get_contribution_status",
    "create_ai_board",
    "apply_ai_board_ops",
    // Journals are members-only, so a tokenless call can never succeed.
    "list_journal_entries",
    "add_journal_entry",
    "update_journal_entry",
];

/// True when any message of the body (one message or a batch) calls a protected tool.
pub fn calls_protected_tool(body: &Value) -> bool {
    let messages: &[Value] = match body {
        Value::Array(a) => a,
        one => std::slice::from_ref(one),
    };
    messages.iter().any(|m| {
        m["method"] == "tools/call"
            && m["params"]["name"]
                .as_str()
                .is_some_and(|n| PROTECTED_TOOLS.contains(&n))
    })
}

/// The principal of the request. Absent header: anonymous. `project` is the `/mcp/p/<id>` URL's
/// project: a token of another project is refused with 403.
pub async fn resolve(
    st: &Arc<AppState>,
    headers: &HeaderMap,
    project: Option<String>,
) -> ApiResult<Principal> {
    let Some(header) = authorization(headers)? else {
        return Ok(Principal::Anonymous);
    };
    blocking(st, move |st| {
        st.read(|conn| {
            access::authenticate(conn, st.now(), Some(&header), project.as_deref())
                .map_err(rest_access_error)
        })
    })
    .await
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn call(name: &str) -> Value {
        json!({"jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": {"name": name}})
    }

    #[test]
    fn mcp_graph_protected_tool_set() {
        for t in PROTECTED_TOOLS {
            assert!(calls_protected_tool(&call(t)), "{t}");
        }
        for t in ["query_graph", "list_projects", "graph_guide", "render_view"] {
            assert!(!calls_protected_tool(&call(t)), "{t}");
        }
        assert!(calls_protected_tool(&json!([call("ping"), call("whoami")])));
        assert!(!calls_protected_tool(&json!({"method": "ping"})));
        assert!(!calls_protected_tool(&json!("whoami")));
    }
}
