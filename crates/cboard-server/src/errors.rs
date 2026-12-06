//! The API error envelope `{"error":{"code","message"}}` and the mapping from storage errors, as
//! packages/api (mapDbError, mapLifecycleError, journalError) and the global CB451 backstop did.

use axum::{
    body::Body,
    http::{header, HeaderName, HeaderValue, Response, StatusCode},
};
use cboard_core::error::DbCode;
use cboard_storage::{access::AccessError, graph::GraphError, DbError};
use serde_json::{json, Value};

#[derive(Debug)]
pub struct ApiError {
    pub status: u16,
    pub code: &'static str,
    pub message: String,
    /// Graph `503 TIMEOUT`: the client may repeat the request.
    pub retryable: bool,
}

pub type ApiResult<T> = Result<T, ApiError>;

impl ApiError {
    pub fn new(status: u16, code: &'static str, message: impl Into<String>) -> Self {
        Self {
            status,
            code,
            message: message.into(),
            retryable: false,
        }
    }

    pub fn bad_request(message: impl Into<String>) -> Self {
        Self::new(400, "BAD_REQUEST", message)
    }

    pub fn not_found(message: impl Into<String>) -> Self {
        Self::new(404, "NOT_FOUND", message)
    }

    pub fn unauthenticated() -> Self {
        Self::new(401, "UNAUTHENTICATED", "a valid session is required")
    }

    pub fn method_not_allowed() -> Self {
        Self::new(405, "METHOD_NOT_ALLOWED", "method not allowed")
    }

    pub fn unsupported_media_type() -> Self {
        Self::new(
            415,
            "UNSUPPORTED_MEDIA_TYPE",
            "content-type must be application/json",
        )
    }

    pub fn too_large(limit: usize) -> Self {
        Self::new(413, "BODY_TOO_LARGE", format!("body exceeds {limit} bytes"))
    }

    /// Never echoes internal error text: it can carry paths or request data. The cause goes to stderr.
    pub fn internal(cause: impl std::fmt::Display) -> Self {
        eprintln!("cboard: internal error: {cause}");
        Self::new(500, "INTERNAL", "internal error")
    }

    pub fn into_response(self) -> Response<Body> {
        let mut extra = Vec::new();
        if self.status == 413 {
            extra.push((header::CONNECTION, "close".to_owned()));
        }
        let mut error = json!({"code": self.code, "message": self.message});
        if self.retryable {
            error["retryable"] = true.into();
        }
        json_response(self.status, &json!({ "error": error }), &extra)
    }
}

/// A JSON response with the headers every REST reply carries.
pub fn json_response(status: u16, body: &Value, extra: &[(HeaderName, String)]) -> Response<Body> {
    let mut res = Response::new(Body::from(body.to_string()));
    *res.status_mut() = StatusCode::from_u16(status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
    let h = res.headers_mut();
    h.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    h.insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    h.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("application/json; charset=utf-8"),
    );
    for (k, v) in extra {
        if let Ok(v) = HeaderValue::from_str(v) {
            h.append(k.clone(), v);
        }
    }
    res
}

/// Backstop for the archived guard (CB451): any write can race an archive.
fn archived() -> ApiError {
    ApiError::new(409, "PROJECT_ARCHIVED", "project is archived")
}

/// Create: `mapDbError` (migration 011).
pub fn map_create(e: DbError) -> ApiError {
    match e {
        DbError::Coded {
            code: DbCode::Forbidden,
            ..
        } => ApiError::new(403, "FORBIDDEN", "not allowed"),
        DbError::Coded {
            code: DbCode::BadInput,
            ..
        } => ApiError::bad_request("invalid project request"),
        DbError::Coded {
            code: DbCode::Conflict,
            ..
        } => ApiError::new(
            409,
            "CONFLICT",
            format!(
                "you can own at most {} projects",
                cboard_storage::projects::MAX_OWNED_PROJECTS
            ),
        ),
        other => map_other(other),
    }
}

/// Lifecycle, settings and display name: `mapLifecycleError` (migrations 013, 022).
pub fn map_lifecycle(e: DbError) -> ApiError {
    match e {
        DbError::Coded {
            code: DbCode::Forbidden,
            ..
        } => ApiError::new(403, "FORBIDDEN", "not allowed"),
        DbError::Coded {
            code: DbCode::NotFound,
            ..
        } => ApiError::not_found("not found"),
        DbError::Coded {
            code: DbCode::BadInput,
            message,
        } => ApiError::bad_request(message),
        DbError::Coded {
            code: DbCode::Conflict,
            message,
        } => ApiError::new(409, "CONFLICT", message),
        other => map_other(other),
    }
}

/// Token issue: `mapDbError` (migration 010).
pub fn map_token_issue(e: DbError) -> ApiError {
    match e {
        DbError::Coded {
            code: DbCode::Forbidden,
            ..
        } => ApiError::new(403, "FORBIDDEN", "not allowed for your role"),
        DbError::Coded {
            code: DbCode::BadInput,
            ..
        } => ApiError::bad_request("invalid token request"),
        DbError::Coded {
            code: DbCode::Conflict,
            ..
        } => ApiError::new(409, "CONFLICT", "too many active tokens"),
        other => map_other(other),
    }
}

/// Token list: only members may list.
pub fn map_token_list(e: DbError) -> ApiError {
    match e {
        DbError::Coded {
            code: DbCode::Forbidden,
            ..
        } => ApiError::new(403, "FORBIDDEN", "not a member of this project"),
        other => map_other(other),
    }
}

/// Anything not mapped by the caller: archived backstop or an internal error.
pub fn map_other(e: DbError) -> ApiError {
    match e {
        DbError::Coded {
            code: DbCode::ProjectArchived,
            ..
        } => archived(),
        other => ApiError::internal(other),
    }
}

/// `journalError`: access errors keep their status; the code is the message of a 400.
pub fn map_access(e: AccessError) -> ApiError {
    match e {
        AccessError::Denied {
            status: 400, code, ..
        } => ApiError::bad_request(code),
        AccessError::Denied { status: 401, .. } => ApiError::unauthenticated(),
        AccessError::Denied { status: 403, .. } => ApiError::new(403, "FORBIDDEN", "not allowed"),
        AccessError::Denied { status: 409, .. } => archived(),
        AccessError::Denied { .. } => ApiError::not_found("not found"),
        AccessError::Db(e) => map_other(e),
    }
}

/// Graph REST rows of R5 (`errorData` of packages/mcp): the rule's own status, code and message
/// reach the client; only the archived guard (CB451) and an internal error are database mapped.
pub fn rest_graph_error(e: GraphError) -> ApiError {
    match e {
        GraphError::Api {
            status: 503,
            code: "TIMEOUT",
            message,
        } => ApiError {
            retryable: true,
            ..ApiError::new(503, "TIMEOUT", message)
        },
        GraphError::Api {
            status,
            code,
            message,
        } => ApiError::new(status, code, message),
        GraphError::Db(e) => rest_db_error(e),
    }
}

/// Graph REST access rows of R5: `invalid_token`, `not_found`, `forbidden`, `PROJECT_ARCHIVED`.
pub fn rest_access_error(e: AccessError) -> ApiError {
    match e {
        AccessError::Denied {
            status,
            code,
            message,
        } => ApiError::new(status, code, message),
        AccessError::Db(e) => rest_db_error(e),
    }
}

fn rest_db_error(e: DbError) -> ApiError {
    match e {
        DbError::Coded {
            code: DbCode::ProjectArchived,
            ..
        } => ApiError::new(409, "PROJECT_ARCHIVED", "PROJECT_ARCHIVED"),
        other => {
            eprintln!("cboard: internal error: {other}");
            ApiError::new(500, "INTERNAL", "Internal error.")
        }
    }
}

pub fn map_graph(e: GraphError) -> ApiError {
    match e {
        GraphError::Api { status, code, .. } => map_access(AccessError::new(status, code)),
        GraphError::Db(e) => map_other(e),
    }
}

impl From<DbError> for ApiError {
    fn from(e: DbError) -> Self {
        map_other(e)
    }
}

impl From<rusqlite::Error> for ApiError {
    fn from(e: rusqlite::Error) -> Self {
        map_other(e.into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn coded(code: DbCode) -> DbError {
        DbError::coded(code, "text")
    }

    /// R5, graph and access rows: (status, code) of each rule reaches the client unchanged.
    #[test]
    fn graph_http_error_mapping_rows_graph_and_access() {
        let rows: &[(u16, &'static str)] = &[
            (401, "invalid_token"),
            (404, "not_found"),
            (404, "NOT_FOUND"),
            (403, "forbidden"),
            (403, "FORBIDDEN"),
            (400, "invalid_cursor"),
            (400, "invalid_since"),
            (400, "invalid_search"),
            (400, "invalid_id"),
            (400, "invalid_direction"),
            (400, "invalid_bound"),
            (400, "invalid_view"),
            (400, "invalid_expiration"),
            (400, "INVALID_REQUEST"),
            (409, "stale_cursor"),
            (409, "PROJECT_ARCHIVED"),
            (413, "node_too_large"),
            (413, "edge_too_large"),
            (503, "RETRY"),
            (500, "revision_range"),
            (500, "INVALID_STATE"),
            (500, "INVALID_PATH"),
        ];
        for &(status, code) in rows {
            let g = rest_graph_error(GraphError::api(status, code, "m"));
            assert_eq!((g.status, g.code, g.message.as_str()), (status, code, "m"));
            assert!(!g.retryable, "{code}");
            let a = rest_access_error(AccessError::with_message(status, code, "m"));
            assert_eq!((a.status, a.code, a.message.as_str()), (status, code, "m"));
        }
    }

    #[test]
    fn graph_http_error_mapping_rows_timeout_is_retryable() {
        let t = rest_graph_error(GraphError::api(503, "TIMEOUT", "slow"));
        assert_eq!((t.status, t.code, t.retryable), (503, "TIMEOUT", true));
        let body = t.into_response();
        assert_eq!(body.status(), 503);
    }

    /// R5, SQLSTATE rows: CB451 is the archived backstop (409 PROJECT_ARCHIVED) everywhere; the other
    /// codes map per route (create, lifecycle, token) and are 500 INTERNAL where no route maps them.
    #[test]
    fn graph_http_error_mapping_rows_database() {
        for (code, create, lifecycle) in [
            (DbCode::BadInput, (400, "BAD_REQUEST"), (400, "BAD_REQUEST")),
            (DbCode::Forbidden, (403, "FORBIDDEN"), (403, "FORBIDDEN")),
            (DbCode::NotFound, (500, "INTERNAL"), (404, "NOT_FOUND")),
            (DbCode::Conflict, (409, "CONFLICT"), (409, "CONFLICT")),
            (
                DbCode::ProjectArchived,
                (409, "PROJECT_ARCHIVED"),
                (409, "PROJECT_ARCHIVED"),
            ),
        ] {
            let c = map_create(coded(code));
            assert_eq!((c.status, c.code), create, "create {code:?}");
            let l = map_lifecycle(coded(code));
            assert_eq!((l.status, l.code), lifecycle, "lifecycle {code:?}");
            let r = rest_graph_error(GraphError::Db(coded(code)));
            if code == DbCode::ProjectArchived {
                assert_eq!((r.status, r.code), (409, "PROJECT_ARCHIVED"));
                let r = rest_access_error(AccessError::Db(coded(code)));
                assert_eq!((r.status, r.code), (409, "PROJECT_ARCHIVED"));
            } else {
                assert_eq!(
                    (r.status, r.code, r.message.as_str()),
                    (500, "INTERNAL", "Internal error.")
                );
            }
        }
    }

    /// R5, HttpError codes seen in the session API, and the 500 envelope that hides internals.
    #[test]
    fn graph_http_error_mapping_rows_http_error_codes() {
        for (e, status, code) in [
            (ApiError::method_not_allowed(), 405, "METHOD_NOT_ALLOWED"),
            (
                ApiError::new(403, "CROSS_SITE_REJECTED", "x"),
                403,
                "CROSS_SITE_REJECTED",
            ),
            (ApiError::new(400, "BAD_JSON", "x"), 400, "BAD_JSON"),
            (ApiError::too_large(10), 413, "BODY_TOO_LARGE"),
            (ApiError::unauthenticated(), 401, "UNAUTHENTICATED"),
            (ApiError::not_found("n"), 404, "NOT_FOUND"),
            (ApiError::bad_request("b"), 400, "BAD_REQUEST"),
        ] {
            assert_eq!((e.status, e.code), (status, code));
        }
        let internal = ApiError::internal("secret path C:/x");
        assert_eq!(
            (internal.status, internal.code, internal.message.as_str()),
            (500, "INTERNAL", "internal error")
        );
    }
}
