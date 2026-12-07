//! Session, logout, display name and the members list.

use super::{str_field, uuid_segment, SMALL_BODY};
use crate::{
    app::{blocking, Call, Reply},
    errors::{map_lifecycle, ApiError, ApiResult},
};
use axum::http::header;
use cboard_core::{
    ids::Id,
    text::{js_trim, utf16_len},
};
use cboard_storage::{access::member_role, users};
use rusqlite::OptionalExtension;
use serde_json::{json, Value};

/// `GET /v1/session`: the dispatcher already minted the cookie when there was none.
pub async fn session(call: &mut Call) -> ApiResult<Reply> {
    let claims = call.claims.clone();
    let csrf = call.st.key.csrf_token(&claims.session_id);
    let user = blocking(&call.st, move |st| {
        st.read(|c| users::get(c, &claims.principal_id).map_err(ApiError::from))
    })
    .await?;
    let user = user.unwrap_or_default();
    let name = user["display_name"].as_str().unwrap_or("You").to_owned();
    Ok(Reply::ok(json!({
        "principal_id": call.claims.principal_id,
        "session_id": call.claims.session_id,
        "expires_at": call.claims.expires_at,
        "csrf_token": csrf,
        "email": user.get("email").cloned().unwrap_or_default(),
        "display_name": name,
    })))
}

/// `POST /v1/session/logout`: clears the cookie. Cosmetic locally: the next request starts a new session.
pub fn logout(call: &mut Call) -> ApiResult<Reply> {
    let mut reply = Reply::ok(json!({"ok": true}));
    reply
        .headers
        .push((header::SET_COOKIE, call.st.clear_cookie()));
    Ok(reply)
}

/// `GET /v1/session/active-project`: returns `{ "project_id": "<uuid>" | null }`.
pub fn active_project_get(call: &Call) -> ApiResult<Reply> {
    let current = call
        .st
        .active_project_id
        .read()
        .unwrap_or_else(|e| e.into_inner())
        .clone();
    Ok(Reply::ok(json!({ "project_id": current })))
}

/// `POST /v1/session/active-project`: accepts `{ "project_id": "<uuid>" | null }`.
pub async fn active_project_set(call: &mut Call) -> ApiResult<Reply> {
    let body = call.json_body(SMALL_BODY).await?;
    let Some(obj) = body.as_object() else {
        return Err(ApiError::bad_request("body must be a JSON object"));
    };
    let next = match obj.get("project_id") {
        Some(Value::Null) => None,
        Some(Value::String(s)) => {
            let parsed = Id::parse_rfc4122(s)
                .map(|id| id.to_string())
                .map_err(|_| ApiError::bad_request("project_id must be a UUID or null"))?;
            let exists = blocking(&call.st, move |st| {
                let id = parsed;
                let found = st.read(|conn| {
                    conn.query_row("SELECT 1 FROM projects WHERE id = ?1", [&id], |r| {
                        r.get::<_, i64>(0)
                    })
                    .optional()
                    .map_err(ApiError::from)
                })?;
                if found.is_none() {
                    return Err(ApiError::not_found("project not found"));
                }
                Ok(id)
            })
            .await?;
            Some(exists)
        }
        _ => return Err(ApiError::bad_request("project_id must be a UUID or null")),
    };
    let mut guard = call
        .st
        .active_project_id
        .write()
        .unwrap_or_else(|e| e.into_inner());
    *guard = next.clone();
    Ok(Reply::ok(json!({ "project_id": next })))
}

/// `POST /v1/account/display-name`
pub async fn display_name(call: &mut Call) -> ApiResult<Reply> {
    let body = call.json_body(SMALL_BODY).await?;
    let name = js_trim(str_field(&body, "display_name")).to_owned();
    if !(1..=200).contains(&utf16_len(&name)) {
        return Err(ApiError::bad_request(
            "display name must be 1 to 200 characters",
        ));
    }
    let actor = call.actor();
    let stored = blocking(&call.st, move |st| {
        users::set_display_name(&st.db, &actor, &name).map_err(map_lifecycle)
    })
    .await?;
    Ok(Reply::ok(json!({"display_name": stored})))
}

/// `GET /v1/projects/:id/members` (spec-defined, 8.1 item 5): the active members; invitations do not exist.
pub async fn members(call: &mut Call, project: &str) -> ApiResult<Reply> {
    let project = uuid_segment(project, "project id")?;
    let actor = call.actor();
    let body = blocking(&call.st, move |st| {
        st.read(|conn| {
            let role = member_role(conn, &project, &actor)?
                .ok_or_else(|| ApiError::not_found("not found"))?;
            let mut stmt = conn.prepare(
                "SELECT m.user_id, m.role, u.email, u.display_name FROM project_members m
                   JOIN users u ON u.id = m.user_id
                  WHERE m.project_id = ?1 AND m.removed_at IS NULL ORDER BY m.user_id",
            )?;
            let members = stmt
                .query_map([&project], |r| {
                    Ok(json!({
                        "user_id": r.get::<_, String>(0)?,
                        "role": r.get::<_, String>(1)?,
                        "email": r.get::<_, Option<String>>(2)?,
                        "display_name": r.get::<_, Option<String>>(3)?,
                    }))
                })?
                .collect::<Result<Vec<_>, _>>()?;
            Ok(json!({"your_role": role.as_str(), "members": members, "invitations": []}))
        })
    })
    .await?;
    Ok(Reply::ok(body))
}
