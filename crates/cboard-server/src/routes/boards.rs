//! Board HTTP routes (packages/board-sync/src/http.ts): `GET /v1/projects/:id/boards`,
//! `GET|PUT /v1/boards/:id/files/:sha256`. Browser sessions only: any `Authorization` header is
//! 403 BROWSER_ONLY. Unknown or invisible resources are 401 for anonymous callers, 404 otherwise.

use crate::{
    app::{add_cookie, blocking, AppState, Identity},
    csrf::same_site,
    errors::{json_response, map_other, ApiError, ApiResult},
    session::CSRF_HEADER,
};
use axum::{
    body::Body,
    http::{header, request::Parts, HeaderValue, Method, Response},
};
use cboard_core::board::{Mode, FILE_MIME_TYPES, MAX_FILE_BYTES};
use cboard_storage::boards::{self, FileWrite};
use serde_json::json;
use sha2::{Digest, Sha256};
use std::sync::Arc;

pub(crate) enum BoardRoute {
    List(String),
    File(String, String),
}

fn decode(seg: &str) -> String {
    // An undecodable id is left empty: it is not a UUID.
    percent_encoding::percent_decode_str(seg)
        .decode_utf8()
        .map(|s| s.into_owned())
        .unwrap_or_default()
}

/// The two board route shapes; everything else is not a board route.
pub(crate) fn board_route(path: &str) -> Option<BoardRoute> {
    let parts: Vec<&str> = path.split('/').filter(|s| !s.is_empty()).collect();
    match parts.as_slice() {
        ["v1", "projects", id, "boards"] => Some(BoardRoute::List(decode(id))),
        ["v1", "boards", id, "files", sha] => Some(BoardRoute::File(decode(id), (*sha).to_owned())),
        _ => None,
    }
}

fn is_sha256(s: &str) -> bool {
    s.len() == 64
        && s.bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

fn hidden(who: &Identity) -> ApiError {
    match who {
        Identity::Human(_) => ApiError::not_found("not found"),
        _ => ApiError::new(401, "UNAUTHENTICATED", "sign in to view this board"),
    }
}

fn user_of(who: &Identity) -> Option<String> {
    match who {
        Identity::Human(c) => Some(c.principal_id.clone()),
        _ => None,
    }
}

pub(crate) async fn respond(
    st: &Arc<AppState>,
    parts: &Parts,
    body: Body,
    route: BoardRoute,
) -> Response<Body> {
    let mut res = match handle(st, parts, body, route).await {
        Ok(r) => r,
        Err(e) => e.into_response(),
    };
    // Spec 8.1 item 1: any GET under /v1 starts the session, unless refused by cross-site checks.
    if parts.method == Method::GET
        && same_site(&parts.headers, false, &st.allowed_origins)
        && st.claims_from(&parts.headers).is_none()
    {
        match st.mint() {
            Ok((_, cookie)) => add_cookie(&mut res, &cookie),
            Err(e) => return e.into_response(),
        }
    }
    res
}

async fn handle(
    st: &Arc<AppState>,
    parts: &Parts,
    body: Body,
    route: BoardRoute,
) -> ApiResult<Response<Body>> {
    let headers = &parts.headers;
    if headers.contains_key(header::AUTHORIZATION) {
        return Err(ApiError::new(
            403,
            "BROWSER_ONLY",
            "agents use the MCP board tools",
        ));
    }
    if !same_site(headers, false, &st.allowed_origins) {
        return Err(cross_site());
    }
    let who = st.identify(headers);
    if matches!(who, Identity::Invalid) {
        return Err(ApiError::new(
            401,
            "UNAUTHENTICATED",
            "invalid or expired session",
        ));
    }
    match route {
        BoardRoute::List(id) => {
            if parts.method != Method::GET {
                return Err(ApiError::new(405, "METHOD_NOT_ALLOWED", "use GET"));
            }
            if !boards::is_uuid(&id) {
                return Err(hidden(&who));
            }
            list(st, &who, id).await
        }
        BoardRoute::File(id, sha) if parts.method == Method::GET => {
            if !boards::is_uuid(&id) {
                return Err(hidden(&who));
            }
            get_file(st, &who, id, sha).await
        }
        BoardRoute::File(id, sha) if parts.method == Method::PUT => {
            put_file(st, parts, body, &who, id, sha).await
        }
        BoardRoute::File(..) => Err(ApiError::new(405, "METHOD_NOT_ALLOWED", "use GET or PUT")),
    }
}

fn cross_site() -> ApiError {
    ApiError::new(403, "CROSS_SITE", "cross-site request refused")
}

async fn list(st: &Arc<AppState>, who: &Identity, project: String) -> ApiResult<Response<Body>> {
    let user = user_of(who);
    let p = project.clone();
    let (mode, rows) = blocking(st, move |s| {
        s.read(|conn| {
            let mode = boards::project_mode(conn, &p, user.as_deref())?;
            let rows = match mode {
                Some(_) => boards::list_boards(conn, &p)?,
                None => Vec::new(),
            };
            Ok((mode, rows))
        })
    })
    .await?;
    let Some(mode) = mode else {
        return Err(hidden(who));
    };
    let boards: Vec<_> = rows
        .iter()
        .map(|b| {
            json!({
                "id": b.id,
                "projectId": project,
                "surface": b.surface.as_str(),
                "name": b.name,
                "sourceBoardIds": b.source_board_ids,
                "mode": mode.as_str(),
            })
        })
        .collect();
    Ok(json_response(
        200,
        &json!({"projectId": project, "boards": boards}),
        &[],
    ))
}

async fn get_file(
    st: &Arc<AppState>,
    who: &Identity,
    board: String,
    sha: String,
) -> ApiResult<Response<Body>> {
    let user = user_of(who);
    let (visible, file) = blocking(st, move |s| {
        s.read(|conn| {
            let access = boards::board_access(conn, &board, user.as_deref())?;
            let visible = access.is_some_and(|a| a.mode.is_some());
            let file = if visible && is_sha256(&sha) {
                boards::read_file(conn, &board, &sha)?
            } else {
                None
            };
            Ok((visible, file))
        })
    })
    .await?;
    if !visible {
        return Err(hidden(who));
    }
    let file = file.ok_or_else(|| ApiError::not_found("not found"))?;
    let mut res = Response::new(Body::from(file.data));
    let h = res.headers_mut();
    if let Ok(v) = HeaderValue::from_str(&file.mime) {
        h.insert(header::CONTENT_TYPE, v);
    }
    h.insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static("private, max-age=31536000, immutable"),
    );
    h.insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    h.insert(
        header::CONTENT_SECURITY_POLICY,
        HeaderValue::from_static("default-src 'none'; sandbox"),
    );
    Ok(res)
}

async fn put_file(
    st: &Arc<AppState>,
    parts: &Parts,
    body: Body,
    who: &Identity,
    board: String,
    sha: String,
) -> ApiResult<Response<Body>> {
    let headers = &parts.headers;
    if !same_site(headers, true, &st.allowed_origins) {
        return Err(cross_site());
    }
    let Identity::Human(claims) = who else {
        return Err(ApiError::new(
            401,
            "UNAUTHENTICATED",
            "a session is required",
        ));
    };
    let presented = headers.get(CSRF_HEADER).and_then(|v| v.to_str().ok());
    if !st.key.csrf_matches(&claims.session_id, presented) {
        return Err(ApiError::new(
            403,
            "CSRF_REJECTED",
            "missing or invalid CSRF token",
        ));
    }
    if !is_sha256(&sha) {
        return Err(ApiError::new(
            400,
            "BAD_HASH",
            "sha256 must be 64 hex digits",
        ));
    }
    let user = claims.principal_id.clone();
    let (b, u) = (board.clone(), user.clone());
    let access = blocking(st, move |s| {
        s.read(|conn| Ok(boards::board_access(conn, &b, Some(&u))?))
    })
    .await?;
    let Some(access) = access.filter(|a| a.mode.is_some()) else {
        return Err(hidden(who));
    };
    if access.mode != Some(Mode::Edit) {
        return Err(ApiError::new(403, "READ_ONLY", "edit permission required"));
    }
    let ctype = headers
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .split(';')
        .next()
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase();
    let Some(mime) = FILE_MIME_TYPES.iter().find(|m| **m == ctype) else {
        return Err(ApiError::new(
            415,
            "UNSUPPORTED_MEDIA_TYPE",
            format!("use one of {}", FILE_MIME_TYPES.join(", ")),
        ));
    };
    let too_large = || ApiError::new(413, "BODY_TOO_LARGE", "file exceeds the size limit");
    let declared = headers
        .get(header::CONTENT_LENGTH)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.parse::<usize>().ok());
    if declared.is_some_and(|n| n > MAX_FILE_BYTES) {
        return Err(too_large());
    }
    // shortcut: a transport error while reading is reported as 413 too (as 3a's raw_body).
    let data = axum::body::to_bytes(body, MAX_FILE_BYTES)
        .await
        .map_err(|_| too_large())?;
    if data.is_empty() {
        return Err(ApiError::new(400, "EMPTY_BODY", "the file is empty"));
    }
    let digest: String = Sha256::digest(&data)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    if digest != sha {
        return Err(ApiError::new(
            400,
            "HASH_MISMATCH",
            "content does not match the sha256 in the path",
        ));
    }
    let (board, s2) = (access.board_id, sha.clone());
    let b_for_pid = board.clone();
    let (written, notify_pid) = blocking(st, move |s| {
        let now = s.now();
        let res =
            s.db.write(|conn| boards::write_file(conn, now, &board, &s2, mime, &data, &user))
                .map_err(map_other)?;
        let pid: Option<String> = s
            .read(|conn| {
                Ok(rusqlite::OptionalExtension::optional(conn.query_row(
                    "SELECT project_id FROM whiteboards WHERE id = ?1",
                    [&b_for_pid],
                    |r| r.get(0),
                ))?)
            })
            .ok()
            .flatten();
        Ok((res, pid))
    })
    .await?;
    match written {
        FileWrite::Quota => Err(ApiError::new(
            413,
            "QUOTA_EXCEEDED",
            "project upload quota exceeded",
        )),
        FileWrite::Stored {
            existed,
            mime,
            byte_size,
        } => {
            if !existed {
                if let Some(pid) = notify_pid {
                    st.sync.notify_local_change(&pid);
                }
            }
            Ok(json_response(
                if existed { 200 } else { 201 },
                &json!({"sha256": sha, "mime": mime, "byteSize": byte_size, "existed": existed}),
                &[],
            ))
        }
    }
}
