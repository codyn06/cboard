//! `GET /v1/projects/:id/export` streams the project as a `.cboard` file (owner only, archived or
//! not). `POST /v1/projects/import` takes such a file (`application/zip`) as a new project. Both
//! are for the person at the app: a request that carries an agent token is refused.

use crate::{
    app::{blocking, Call, Reply},
    archive::{self, ArchiveError},
    errors::{ApiError, ApiResult},
    routes::{graph::authorization, uuid_segment},
};
use axum::{
    body::{Body, Bytes},
    http::header,
};
use cboard_core::policy::Role;
use cboard_storage::access::member_role;
use futures_util::{stream, StreamExt};
use serde_json::json;
use std::{
    fs::File,
    io::{self, Read, Seek, Write},
};

const CHUNK: usize = 256 << 10;

fn archive_error(e: ArchiveError) -> ApiError {
    let message = e.to_string();
    match e {
        ArchiveError::Refused(_) => ApiError::new(422, "IMPORT_REFUSED", message),
        ArchiveError::NotExported(_) => ApiError::new(422, "EXPORT_REFUSED", message),
        ArchiveError::NewerVersion => ApiError::new(422, "IMPORT_NEWER", message),
        ArchiveError::TooManyProjects => ApiError::new(409, "CONFLICT", message),
        ArchiveError::NotFound => ApiError::not_found(message),
        ArchiveError::Internal(_) => ApiError::internal(message),
    }
}

fn people_only(call: &Call) -> ApiResult<()> {
    match authorization(&call.headers)? {
        None => Ok(()),
        Some(_) => Err(ApiError::new(
            403,
            "FORBIDDEN",
            "agent tokens cannot export or import a project",
        )),
    }
}

/// The file read a chunk at a time, off the async threads.
fn file_body(file: File) -> Body {
    Body::from_stream(stream::unfold(Some(file), |file| async move {
        let mut file = file?;
        let read = tokio::task::spawn_blocking(move || {
            let mut chunk = vec![0; CHUNK];
            let n = file.read(&mut chunk)?;
            chunk.truncate(n);
            Ok::<_, io::Error>((Bytes::from(chunk), file))
        })
        .await
        .map_err(io::Error::other)
        .and_then(|r| r);
        match read {
            Ok((chunk, _)) if chunk.is_empty() => None,
            Ok((chunk, file)) => Some((Ok(chunk), Some(file))),
            Err(e) => Some((Err(e), None)),
        }
    }))
}

pub async fn export(call: &mut Call, project: &str) -> ApiResult<Reply> {
    people_only(call)?;
    let project = uuid_segment(project, "project id")?;
    let actor = call.actor();
    let (file, length) = blocking(&call.st, move |st| {
        st.read(|conn| {
            let role = member_role(conn, &project, &actor).map_err(ApiError::from)?;
            match role {
                Some(Role::Owner) => Ok(()),
                Some(_) => Err(ApiError::new(403, "FORBIDDEN", "not allowed")),
                None => Err(ApiError::not_found("project not found")),
            }
        })?;
        // A file without a name: it goes away when the reply has been sent.
        let mut file = tempfile::tempfile().map_err(ApiError::internal)?;
        archive::export_project(&st.db, &project, st.now(), &mut file).map_err(archive_error)?;
        let length = file.stream_position().map_err(ApiError::internal)?;
        file.rewind().map_err(ApiError::internal)?;
        Ok((file, length))
    })
    .await?;
    Ok(Reply::stream("application/zip", file_body(file))
        .with_header(header::CONTENT_LENGTH, &length.to_string())
        .with_header(header::CACHE_CONTROL, "no-store")
        .with_header(
            header::CONTENT_DISPOSITION,
            "attachment; filename=\"project.cboard\"",
        ))
}

pub async fn import(call: &mut Call) -> ApiResult<Reply> {
    people_only(call)?;
    let zip = call
        .headers
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|t| t.eq_ignore_ascii_case("application/zip"));
    if !zip {
        return Err(ApiError::new(
            415,
            "UNSUPPORTED_MEDIA_TYPE",
            "content-type must be application/zip",
        ));
    }
    let mut file = tempfile::tempfile().map_err(ApiError::internal)?;
    let mut body = call.take_body().into_data_stream();
    let mut length = 0u64;
    while let Some(chunk) = body.next().await {
        let chunk = chunk.map_err(|_| ApiError::bad_request("the upload stopped"))?;
        length += chunk.len() as u64;
        if length > archive::MAX_FILE {
            return Err(ApiError::new(
                413,
                "BODY_TOO_LARGE",
                "the file is too large",
            ));
        }
        file.write_all(&chunk).map_err(ApiError::internal)?;
    }
    let actor = call.actor();
    let imported = blocking(&call.st, move |st| {
        archive::import_project(&st.db, st.ids.as_ref(), &actor, file).map_err(archive_error)
    })
    .await?;
    Ok(Reply::created(
        json!({"id": imported.id, "title": imported.title}),
    ))
}
