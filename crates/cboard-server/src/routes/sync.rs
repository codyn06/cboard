//! Sync HTTP routes:
//! - `GET /v1/projects/:id/sync`
//! - `POST /v1/projects/:id/sync/share`
//! - `POST /v1/sync/join`

use super::{json_object, uuid_segment, SMALL_BODY};
use crate::{
    app::{blocking, parse_json, Call, Reply},
    errors::{ApiError, ApiResult},
};
use cboard_sync::{get_project_sync, SyncError};
use serde_json::json;

fn map_sync_error(e: SyncError) -> ApiError {
    match e {
        SyncError::NotFound(msg) => ApiError::not_found(msg),
        SyncError::InvalidInvite(msg) => ApiError::bad_request(msg),
        SyncError::Conflict(msg) => ApiError::new(409, "CONFLICT", msg),
        SyncError::PayloadTooLarge(msg) => ApiError::new(413, "PAYLOAD_TOO_LARGE", msg),
        other => ApiError::new(502, "SYNC_ERROR", other.to_string()),
    }
}

pub async fn status(call: &mut Call, project: &str) -> ApiResult<Reply> {
    let project_id = uuid_segment(project, "project id")?;
    let pid = project_id.clone();
    let (exists, record) = blocking(&call.st, move |st| {
        let exists: bool = st.read(|conn| {
            Ok(conn.query_row(
                "SELECT EXISTS (SELECT 1 FROM projects WHERE id = ?1)",
                [&pid],
                |r| r.get(0),
            )?)
        })?;
        let record = if exists {
            get_project_sync(&st.db, &pid)
                .map_err(|e| ApiError::new(500, "INTERNAL", e.to_string()))?
        } else {
            None
        };
        Ok((exists, record))
    })
    .await?;
    if !exists {
        return Err(ApiError::not_found("project not found"));
    }
    match record {
        Some(r) => {
            let mut payload = json!({
                "synced": true,
                "project_id": r.project_id,
                "room_id": r.room_id,
                "relay_url": r.relay_url,
                "invite_uri": r.invite_uri(),
                "updated_at": r.updated_at,
            });
            if let Some(err) = call.st.sync.last_error(&project_id) {
                payload["sync_error"] = json!(err);
            }
            Ok(Reply::ok(payload))
        }
        None => Ok(Reply::ok(json!({
            "synced": false,
            "project_id": project_id,
        }))),
    }
}

pub async fn share(call: &mut Call, project: &str) -> ApiResult<Reply> {
    let project_id = uuid_segment(project, "project id")?;
    let body = call.json_body(SMALL_BODY).await?;
    let obj = json_object(body)?;
    let relay_url = obj
        .get("relay_url")
        .and_then(serde_json::Value::as_str)
        .unwrap_or("")
        .trim();
    if relay_url.is_empty() {
        return Err(ApiError::bad_request("relay_url is required"));
    }
    let admin_key = obj
        .get("admin_key")
        .and_then(serde_json::Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty());

    let invite = call
        .st
        .sync
        .share(&project_id, relay_url, admin_key)
        .await
        .map_err(map_sync_error)?;
    let pid = project_id.clone();
    let updated_at = blocking(&call.st, move |st| {
        let rec = get_project_sync(&st.db, &pid)
            .map_err(|e| ApiError::new(500, "INTERNAL", e.to_string()))?;
        Ok(rec.map(|r| r.updated_at))
    })
    .await?;
    Ok(Reply::ok(json!({
        "synced": true,
        "project_id": project_id,
        "room_id": invite.room_id,
        "relay_url": invite.relay_url,
        "invite_uri": invite.format(),
        "updated_at": updated_at,
    })))
}

pub async fn revoke(call: &mut Call, project: &str) -> ApiResult<Reply> {
    let project_id = uuid_segment(project, "project id")?;
    let outcome = call
        .st
        .sync
        .revoke(&project_id)
        .await
        .map_err(map_sync_error)?;
    Ok(Reply::ok(json!({
        "ok": true,
        "project_id": project_id,
        "revoked": outcome.revoked,
        "remote_revoked": outcome.remote_revoked,
        "warning": outcome.warning,
    })))
}

fn optional_trimmed_string<'a>(
    obj: &'a serde_json::Map<String, serde_json::Value>,
    key: &str,
) -> ApiResult<Option<&'a str>> {
    match obj.get(key) {
        None | Some(serde_json::Value::Null) => Ok(None),
        Some(serde_json::Value::String(s)) => {
            let t = s.trim();
            Ok((!t.is_empty()).then_some(t))
        }
        Some(_) => Err(ApiError::bad_request(format!("{key} must be a string"))),
    }
}

pub async fn regenerate(call: &mut Call, project: &str) -> ApiResult<Reply> {
    let project_id = uuid_segment(project, "project id")?;
    let raw = call.raw_body(SMALL_BODY).await?;
    if !raw.is_empty() && !call.is_json() {
        return Err(ApiError::unsupported_media_type());
    }
    let obj = if raw.is_empty() {
        serde_json::Map::new()
    } else {
        json_object(parse_json(&raw)?)?
    };
    let relay_url = optional_trimmed_string(&obj, "relay_url")?;
    let admin_key = optional_trimmed_string(&obj, "admin_key")?;

    let outcome = call
        .st
        .sync
        .regenerate(&project_id, relay_url, admin_key)
        .await
        .map_err(map_sync_error)?;
    Ok(Reply::ok(json!({
        "synced": true,
        "project_id": project_id,
        "room_id": outcome.invite.room_id,
        "relay_url": outcome.invite.relay_url,
        "invite_uri": outcome.invite.format(),
        "updated_at": outcome.updated_at,
        "old_revoked": outcome.old_revoked,
        "warning": outcome.warning,
    })))
}

pub async fn join(call: &mut Call) -> ApiResult<Reply> {
    let body = call.json_body(SMALL_BODY).await?;
    let obj = json_object(body)?;
    let invite_uri = obj
        .get("invite_uri")
        .and_then(serde_json::Value::as_str)
        .unwrap_or("")
        .trim();
    if invite_uri.is_empty() {
        return Err(ApiError::bad_request("invite_uri is required"));
    }
    let project_id = call
        .st
        .sync
        .join(invite_uri)
        .await
        .map_err(map_sync_error)?;
    Ok(Reply::ok(json!({ "project_id": project_id })))
}
