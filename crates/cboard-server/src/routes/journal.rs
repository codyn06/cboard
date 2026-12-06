//! Project journals (session only; people write the human journal).

use super::{json_object, uuid_segment};
use crate::{
    app::{blocking, parse_json, Call, Reply},
    errors::{map_access, ApiError, ApiResult},
};
use cboard_core::text::js_trim;
use cboard_storage::{
    access::Principal,
    journal::{self, Query},
};
use serde_json::{json, Map, Value};

/// A journal entry body is at most 20,000 characters; this leaves room for JSON escaping.
const BODY_MAX: usize = 256 * 1024;

/// JavaScript `Number(raw)` for the `limit` query value (NaN when it is not a number).
fn js_number(raw: &str) -> f64 {
    let t = js_trim(raw);
    if t.is_empty() {
        return 0.0;
    }
    if t.bytes()
        .all(|b| b.is_ascii_digit() || matches!(b, b'+' | b'-' | b'.' | b'e' | b'E'))
    {
        t.parse().unwrap_or(f64::NAN)
    } else {
        f64::NAN
    }
}

/// `journal`, `kind`, `since`, `limit`, `cursor`; anything else is a 400. Duplicates: the first wins.
fn parse_query(raw: Option<&str>) -> ApiResult<Query> {
    let mut q = Query::default();
    let mut seen: Vec<String> = Vec::new();
    for (name, value) in form_urlencoded::parse(raw.unwrap_or("").as_bytes()) {
        let name = name.into_owned();
        if !["journal", "kind", "since", "limit", "cursor"].contains(&name.as_str()) {
            return Err(ApiError::bad_request(format!(
                "unknown query parameter {name}"
            )));
        }
        if seen.contains(&name) {
            continue;
        }
        let value = value.into_owned();
        match name.as_str() {
            "journal" => q.journal = Some(value),
            "kind" => q.kind = Some(value),
            "since" => q.since = Some(value),
            "cursor" => q.cursor = Some(value),
            _ => q.limit = Some(js_number(&value)),
        }
        seen.push(name);
    }
    Ok(q)
}

fn human(call: &Call) -> Principal {
    Principal::Human { id: call.actor() }
}

pub async fn list(call: &mut Call, project: &str) -> ApiResult<Reply> {
    let project = uuid_segment(project, "project id")?;
    let query = parse_query(call.query.as_deref())?;
    let principal = human(call);
    let body = blocking(&call.st, move |st| {
        st.read(|conn| {
            journal::list(conn, st.now(), &principal, &project, &query).map_err(map_access)
        })
    })
    .await?;
    Ok(Reply::ok(body))
}

pub async fn create(call: &mut Call, project: &str) -> ApiResult<Reply> {
    let project = uuid_segment(project, "project id")?;
    let input = Value::Object(json_object(call.json_body(BODY_MAX).await?)?);
    let principal = human(call);
    let notify_pid = project.clone();
    let entry = blocking(&call.st, move |st| {
        journal::create(
            &st.db,
            st.ids.as_ref(),
            st.now(),
            &principal,
            &project,
            &input,
        )
        .map_err(map_access)
    })
    .await?;
    call.st.sync.notify_local_change(&notify_pid);
    Ok(Reply::created(entry))
}

/// `PATCH`: only `title`, `body_md` and `tags` are read from the body.
pub async fn update(call: &mut Call, project: &str, entry: &str) -> ApiResult<Reply> {
    let project = uuid_segment(project, "project id")?;
    let body = json_object(call.json_body(BODY_MAX).await?)?;
    let mut patch = Map::new();
    for key in ["title", "body_md", "tags"] {
        if let Some(v) = body.get(key) {
            patch.insert(key.to_owned(), v.clone());
        }
    }
    let notify_pid = project.clone();
    let (principal, entry) = (human(call), entry.to_owned());
    let updated = blocking(&call.st, move |st| {
        journal::update(
            &st.db,
            st.now(),
            &principal,
            &project,
            &entry,
            &Value::Object(patch),
        )
        .map_err(map_access)
    })
    .await?;
    call.st.sync.notify_local_change(&notify_pid);
    Ok(Reply::ok(updated))
}

pub async fn remove(call: &mut Call, project: &str, entry: &str) -> ApiResult<Reply> {
    let project = uuid_segment(project, "project id")?;
    let notify_pid = project.clone();
    let (principal, entry) = (human(call), entry.to_owned());
    blocking(&call.st, move |st| {
        journal::remove(&st.db, st.now(), &principal, &project, &entry).map_err(map_access)
    })
    .await?;
    call.st.sync.notify_local_change(&notify_pid);
    Ok(Reply::ok(json!({"ok": true})))
}

/// `POST .../done`: an empty body flips a plan's state; `{"done": true|false}` sets it.
pub async fn done(call: &mut Call, project: &str, entry: &str) -> ApiResult<Reply> {
    let project = uuid_segment(project, "project id")?;
    let raw = call.raw_body(BODY_MAX).await?;
    if !raw.is_empty() && !call.is_json() {
        return Err(ApiError::unsupported_media_type());
    }
    let done = if raw.is_empty() {
        None
    } else {
        json_object(parse_json(&raw)?)?.remove("done")
    };
    let notify_pid = project.clone();
    let (principal, entry) = (human(call), entry.to_owned());
    let updated = blocking(&call.st, move |st| {
        journal::set_done(
            &st.db,
            st.now(),
            &principal,
            &project,
            &entry,
            done.as_ref(),
        )
        .map_err(map_access)
    })
    .await?;
    call.st.sync.notify_local_change(&notify_pid);
    Ok(Reply::ok(updated))
}
