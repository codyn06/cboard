//! Personal access tokens: list, issue (secret shown once) and revoke. Session only: a bearer
//! token never reaches these routes, so a token cannot issue more tokens.

use super::{str_field, uuid_segment, SMALL_BODY};
use crate::{
    app::{blocking, Call, Reply},
    errors::{map_token_issue, map_token_list, ApiError, ApiResult},
};
use cboard_core::text::{js_trim, utf16_len};
use cboard_storage::tokens;
use serde_json::{json, Value};

const SCOPES: [&str; 5] = [
    "graph:read",
    "graph:contribute",
    "graph:context",
    "board:read",
    "board:write",
];
const DEFAULT_DAYS: i64 = 30;

pub async fn list(call: &mut Call, project: &str) -> ApiResult<Reply> {
    let project = uuid_segment(project, "project id")?;
    let actor = call.actor();
    let body = blocking(&call.st, move |st| {
        st.read(|conn| tokens::list(conn, st.now(), &actor, &project).map_err(map_token_list))
    })
    .await?;
    Ok(Reply::ok(body))
}

/// `{label, scopes, days?}` as `parseTokenRequest` validated it.
fn parse_request(body: &Value) -> ApiResult<(String, Vec<String>, i64)> {
    let label = js_trim(str_field(body, "label"));
    if !(1..=100).contains(&utf16_len(label)) {
        return Err(ApiError::bad_request("label must be 1 to 100 characters"));
    }
    let scopes: Vec<String> = body
        .get("scopes")
        .and_then(Value::as_array)
        .filter(|a| !a.is_empty())
        .and_then(|a| a.iter().map(|s| s.as_str().map(str::to_owned)).collect())
        .filter(|s: &Vec<String>| {
            let mut seen = std::collections::HashSet::new();
            s.iter()
                .all(|x| SCOPES.contains(&x.as_str()) && seen.insert(x.clone()))
        })
        .ok_or_else(|| {
            ApiError::bad_request(format!(
                "scopes must be distinct values of {}",
                SCOPES.join(", ")
            ))
        })?;
    // `record.days ?? 30`: absent or null means the default; JSON `7.0` is an integer in JavaScript.
    let days = match body.get("days") {
        None | Some(Value::Null) => DEFAULT_DAYS,
        Some(Value::Number(n)) => n
            .as_f64()
            .filter(|d| d.fract() == 0.0 && (1.0..=90.0).contains(d))
            .map(|d| d as i64)
            .ok_or_else(days_error)?,
        Some(_) => return Err(days_error()),
    };
    Ok((label.to_owned(), scopes, days))
}

fn days_error() -> ApiError {
    ApiError::bad_request("days must be 1..90")
}

pub async fn issue(call: &mut Call, project: &str) -> ApiResult<Reply> {
    let project = uuid_segment(project, "project id")?;
    let body = call.json_body(SMALL_BODY).await?;
    let (label, scopes, days) = parse_request(&body)?;
    let actor = call.actor();
    let issued = blocking(&call.st, move |st| {
        tokens::issue(
            &st.db,
            st.ids.as_ref(),
            st.now(),
            &actor,
            &project,
            &label,
            &scopes,
            days,
        )
        .map_err(map_token_issue)
    })
    .await?;
    Ok(Reply::created(issued))
}

pub async fn revoke(call: &mut Call, project: &str, token: &str) -> ApiResult<Reply> {
    let project = uuid_segment(project, "project id")?;
    let token = uuid_segment(token, "token id")?;
    let actor = call.actor();
    let revoked = blocking(&call.st, move |st| {
        tokens::revoke(&st.db, st.now(), &actor, &project, &token).map_err(ApiError::from)
    })
    .await?;
    if !revoked {
        return Err(ApiError::not_found("no active token"));
    }
    Ok(Reply::ok(json!({"ok": true})))
}
