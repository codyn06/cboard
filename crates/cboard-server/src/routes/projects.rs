//! Project create and lifecycle, settings, node publish gate and the project list.

use super::{json_object, str_field, uuid_segment, SMALL_BODY};
use crate::{
    app::{blocking, Call, Reply},
    errors::{map_access, map_create, map_graph, map_lifecycle, ApiError, ApiResult},
};
use cboard_core::{
    policy::Action,
    text::{js_trim, utf16_len},
};
use cboard_storage::{
    access::{authorize, Principal},
    graph::visibility::set_node_public,
    projects,
};
use serde_json::{json, Value};

/// A delete confirmation carries one project title (at most 200 characters).
const DELETE_CONFIRM_BODY: usize = 4096;

/// A trimmed project title of 1 to 200 characters.
fn title_of(body: &Value) -> ApiResult<String> {
    let title = js_trim(str_field(body, "title"));
    if !(1..=200).contains(&utf16_len(title)) {
        return Err(ApiError::bad_request("title must be 1 to 200 characters"));
    }
    Ok(title.to_owned())
}

fn visibility_of(v: Option<&Value>) -> ApiResult<String> {
    match v.and_then(Value::as_str) {
        Some(s @ ("private" | "public")) => Ok(s.to_owned()),
        _ => Err(ApiError::bad_request(
            "visibility must be private or public",
        )),
    }
}

/// `POST /v1/projects` -> 201 `{id, title, visibility}`
pub async fn create(call: &mut Call) -> ApiResult<Reply> {
    let body = call.json_body(SMALL_BODY).await?;
    let title = title_of(&body)?;
    // An absent or null visibility defaults to private (`record.visibility ?? "private"`).
    let visibility = match body.get("visibility") {
        None | Some(Value::Null) => "private".to_owned(),
        v => visibility_of(v)?,
    };
    let actor = call.actor();
    let created = blocking(&call.st, move |st| {
        projects::create(
            &st.db,
            st.ids.as_ref(),
            st.now(),
            &actor,
            &title,
            &visibility,
        )
        .map_err(map_create)
    })
    .await?;
    Ok(Reply::created(created))
}

pub async fn archive(call: &mut Call, project: &str) -> ApiResult<Reply> {
    let project = uuid_segment(project, "project id")?;
    let notify_pid = project.clone();
    let actor = call.actor();
    blocking(&call.st, move |st| {
        projects::archive(&st.db, st.ids.as_ref(), st.now(), &actor, &project)
            .map_err(map_lifecycle)
    })
    .await?;
    call.st.sync.notify_local_change(&notify_pid);
    Ok(Reply::ok(json!({"ok": true})))
}

pub async fn restore(call: &mut Call, project: &str) -> ApiResult<Reply> {
    let project = uuid_segment(project, "project id")?;
    let notify_pid = project.clone();
    let actor = call.actor();
    blocking(&call.st, move |st| {
        projects::restore(&st.db, st.ids.as_ref(), st.now(), &actor, &project)
            .map_err(map_lifecycle)
    })
    .await?;
    call.st.sync.notify_local_change(&notify_pid);
    Ok(Reply::ok(json!({"ok": true})))
}

/// `DELETE /v1/projects/:id` with `{confirmName}`; the project must be archived first.
pub async fn delete(call: &mut Call, project: &str) -> ApiResult<Reply> {
    let project = uuid_segment(project, "project id")?;
    let body = call.json_body(DELETE_CONFIRM_BODY).await?;
    let name = match body.get("confirmName").and_then(Value::as_str) {
        Some(n) if (1..=200).contains(&utf16_len(n)) => n.to_owned(),
        _ => {
            return Err(ApiError::bad_request(
                "confirmName must be the project name",
            ))
        }
    };
    let notify_pid = project.clone();
    let actor = call.actor();
    blocking(&call.st, move |st| {
        projects::delete(&st.db, st.ids.as_ref(), st.now(), &actor, &project, &name)
            .map_err(map_lifecycle)
    })
    .await?;
    call.st.sync.stop_room(&notify_pid);
    call.st.scene.forget(&notify_pid);
    {
        let mut guard = call
            .st
            .active_project_id
            .write()
            .unwrap_or_else(|e| e.into_inner());
        if guard.as_deref() == Some(notify_pid.as_str()) {
            *guard = None;
        }
    }
    Ok(Reply::ok(json!({"ok": true})))
}

pub async fn rename(call: &mut Call, project: &str) -> ApiResult<Reply> {
    let project = uuid_segment(project, "project id")?;
    let notify_pid = project.clone();
    let body = call.json_body(SMALL_BODY).await?;
    let title = title_of(&body)?;
    let actor = call.actor();
    let stored = blocking(&call.st, move |st| {
        projects::rename(&st.db, st.ids.as_ref(), st.now(), &actor, &project, &title)
            .map_err(map_lifecycle)
    })
    .await?;
    call.st.sync.notify_local_change(&notify_pid);
    Ok(Reply::ok(json!({"title": stored})))
}

pub async fn visibility(call: &mut Call, project: &str) -> ApiResult<Reply> {
    let project = uuid_segment(project, "project id")?;
    let notify_pid = project.clone();
    let body = call.json_body(SMALL_BODY).await?;
    let visibility = visibility_of(body.get("visibility"))?;
    let actor = call.actor();
    let stored = blocking(&call.st, move |st| {
        projects::set_visibility(
            &st.db,
            st.ids.as_ref(),
            st.now(),
            &actor,
            &project,
            &visibility,
        )
        .map_err(map_lifecycle)
    })
    .await?;
    call.st.sync.notify_local_change(&notify_pid);
    Ok(Reply::ok(json!({"visibility": stored})))
}

/// `PUT /v1/projects/:id/nodes/:node/visibility` with `{public: boolean}` (the publish gate).
pub async fn node_visibility(call: &mut Call, project: &str, node: &str) -> ApiResult<Reply> {
    let project = uuid_segment(project, "project id")?;
    let notify_pid = project.clone();
    let body = json_object(call.json_body(SMALL_BODY).await?)?;
    let value = body
        .get("public")
        .and_then(Value::as_bool)
        .ok_or_else(|| ApiError::bad_request("INVALID_PUBLIC"))?;
    let (actor, node) = (call.actor(), node.to_owned());
    let reply = blocking(&call.st, move |st| {
        let principal = Principal::Human { id: actor.clone() };
        st.read(|conn| {
            authorize(
                conn,
                st.now(),
                &principal,
                &project,
                Action::GraphPublish,
                None,
            )
            .map_err(map_access)
        })?;
        set_node_public(&st.db, st.now(), &project, &node, value, &actor).map_err(map_graph)
    })
    .await?;
    call.st.sync.notify_local_change(&notify_pid);
    Ok(Reply::ok(reply))
}
