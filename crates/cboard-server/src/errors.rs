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
}

pub type ApiResult<T> = Result<T, ApiError>;

impl ApiError {
    pub fn new(status: u16, code: &'static str, message: impl Into<String>) -> Self {
        Self {
            status,
            code,
            message: message.into(),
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
        json_response(
            self.status,
            &json!({"error": {"code": self.code, "message": self.message}}),
            &extra,
        )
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
