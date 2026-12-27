//! Pictures in a project (#342). `POST /v1/projects/:id/images` stores a PNG, JPEG or WebP in
//! `project_assets` under its SHA-256; `GET /v1/projects/:id/images/:asset` returns it. Both follow
//! the PDF routes' rules: membership to read, a writer role on the human surface to add. The type
//! comes from the bytes, never from a header or a name.

use crate::{
    app::{blocking, AppState, Call, Reply},
    errors::{ApiError, ApiResult},
    picture::{self, Refused, MAX_PIXELS, MAX_SIDE, MAX_UPLOAD},
    routes::uuid_segment,
};
use axum::http::header;
use cboard_core::policy::{Action, Surface};
use cboard_storage::access::{self, Principal};
use rusqlite::OptionalExtension;
use serde_json::json;
use sha2::{Digest, Sha256};
use std::sync::Arc;

fn refused(why: Refused) -> ApiError {
    match why {
        Refused::Type => ApiError::new(
            415,
            "IMAGE_TYPE",
            "only PNG, JPEG and WebP pictures, not animated, can be added",
        ),
        Refused::Damaged => ApiError::new(422, "IMAGE_INVALID", "the picture is damaged"),
        Refused::TooLarge(w, h) => ApiError::new(
            422,
            "IMAGE_TOO_LARGE",
            format!(
                "the picture is {w}x{h} pixels; the limit is {MAX_SIDE} per side and {} million \
                 in all",
                MAX_PIXELS / 1_000_000
            ),
        ),
    }
}

async fn authorize(
    st: &Arc<AppState>,
    actor: String,
    project: String,
    action: Action,
    surface: Option<Surface>,
) -> ApiResult<String> {
    let principal = Principal::Human { id: actor };
    blocking(st, move |st| {
        st.read(|conn| {
            access::authorize(conn, st.now(), &principal, &project, action, surface)
                .map(|a| a.id)
                .map_err(crate::errors::map_access)
        })
    })
    .await
}

pub async fn upload(call: &mut Call, project: &str) -> ApiResult<Reply> {
    let project = uuid_segment(project, "project id")?;
    let st = Arc::clone(&call.st);
    let actor = call.actor();
    let id = authorize(
        &st,
        actor.clone(),
        project,
        Action::JournalWrite,
        Some(Surface::Human),
    )
    .await?;
    let data = call.raw_body(MAX_UPLOAD).await?;
    blocking(&st, move |st| {
        let (clean, info) = picture::prepare(&data).map_err(refused)?;
        let sha = format!("{:x}", Sha256::digest(&clean));
        st.db
            .write(|conn| {
                conn.execute(
                    "INSERT OR IGNORE INTO project_assets
                       (project_id, sha256, mime, asset_kind, byte_size, data, created_by, author_kind)
                     VALUES (?1, ?2, ?3, 'image', ?4, ?5, ?6, 'human')",
                    rusqlite::params![id, sha, info.mime, clean.len() as i64, clean, actor],
                )
            })
            .map_err(ApiError::internal)?;
        Ok(Reply::created(
            json!({"asset": sha, "mime": info.mime, "w": info.w, "h": info.h}),
        ))
    })
    .await
}

pub async fn get(call: &mut Call, project: &str, asset: &str) -> ApiResult<Reply> {
    let project = uuid_segment(project, "project id")?;
    if asset.len() != 64
        || !asset
            .bytes()
            .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
    {
        return Err(ApiError::bad_request("asset must be a sha256 hex id"));
    }
    let st = Arc::clone(&call.st);
    let id = authorize(&st, call.actor(), project, Action::JournalRead, None).await?;
    let asset = asset.to_owned();
    let data: Vec<u8> = blocking(&st, move |st| {
        st.read(|conn| {
            conn.query_row(
                "SELECT data FROM project_assets
                 WHERE project_id = ?1 AND sha256 = ?2 AND asset_kind = 'image'",
                [&id, &asset],
                |r| r.get(0),
            )
            .optional()
            .map_err(ApiError::internal)
        })
    })
    .await?
    .ok_or_else(|| ApiError::not_found("no such picture"))?;
    // Files also come from other computers, so what is served is checked here again.
    let info = picture::inspect(&data).map_err(refused)?;
    Ok(Reply::bytes(info.mime, data)
        .with_header(
            header::CACHE_CONTROL,
            // Content-addressed: never changes.
            "private, max-age=31536000, immutable",
        )
        .with_header(
            header::CONTENT_SECURITY_POLICY,
            "default-src 'none'; sandbox",
        ))
}
