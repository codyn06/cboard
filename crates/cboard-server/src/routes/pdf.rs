//! PDF import and page images (#285). `POST /v1/projects/:id/pdf` stores the file in
//! `project_assets` and adds `PdfDocument`/`PdfPage` nodes in one scene batch;
//! `GET /v1/projects/:id/pdf/:asset/page/:n?scale=` returns a page as PNG. Both follow the scene
//! routes' rules: membership to read, a writer role on the human surface to import. Without the
//! `pdf` feature both answer 501.

use crate::{
    app::{Call, Reply},
    errors::{ApiError, ApiResult},
};

#[cfg(not(feature = "pdf"))]
fn unsupported() -> ApiError {
    ApiError::new(
        501,
        "PDF_UNSUPPORTED",
        "this server was built without PDF support (cboard-server feature `pdf`)",
    )
}

#[cfg(not(feature = "pdf"))]
pub async fn import(_call: &mut Call, _project: &str) -> ApiResult<Reply> {
    Err(unsupported())
}

#[cfg(not(feature = "pdf"))]
pub async fn page(_call: &mut Call, _project: &str, _asset: &str, _n: &str) -> ApiResult<Reply> {
    Err(unsupported())
}

#[cfg(feature = "pdf")]
pub use imp::{import, page};

#[cfg(feature = "pdf")]
mod imp {
    use super::*;
    use crate::{
        app::blocking,
        pdf::{self, PdfError, MAX_IMPORT_PAGES, MAX_UPLOAD},
        routes::{scene::scene_error, uuid_segment},
    };
    use axum::http::header;
    use cboard_core::{
        policy::{Action, Surface},
        scene::{valid_node_id, SceneOp},
    };
    use cboard_storage::access::{self, Principal};
    use cboard_sync::scene_store::Origin;
    use rusqlite::OptionalExtension;
    use serde_json::{json, Value};
    use sha2::{Digest, Sha256};
    use std::sync::Arc;

    fn pdf_error(e: PdfError) -> ApiError {
        match e {
            PdfError::Invalid(m) => ApiError::new(422, "PDF_INVALID", m),
            PdfError::TooLarge(m) => ApiError::new(422, "PDF_TOO_LARGE", m),
            PdfError::Busy => {
                let mut e = ApiError::new(503, "PDF_BUSY", "the PDF renderer is busy; try again");
                e.retryable = true;
                e
            }
            PdfError::Slow => {
                let mut e = ApiError::new(503, "PDF_SLOW", "this PDF takes too long to draw");
                e.retryable = true;
                e
            }
        }
    }

    async fn authorize(
        st: &Arc<crate::app::AppState>,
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

    fn r2(v: f64) -> f64 {
        (v * 100.0).round() / 100.0
    }

    /// `notebook=<scene node id>` (else a new notebook is created) and `title=` (at most 200 chars).
    fn import_query(raw: Option<&str>) -> ApiResult<(Option<String>, String)> {
        let (mut notebook, mut title) = (None, String::from("PDF"));
        for (k, v) in form_urlencoded::parse(raw.unwrap_or("").as_bytes()) {
            match k.as_ref() {
                "notebook" if valid_node_id(&v) => notebook = Some(v.into_owned()),
                "notebook" => {
                    return Err(ApiError::bad_request("notebook must be a scene node id"))
                }
                "title" if !v.trim().is_empty() && v.chars().count() <= 200 => {
                    title = v.trim().to_owned();
                }
                "title" => return Err(ApiError::bad_request("title must be 1-200 characters")),
                other => {
                    return Err(ApiError::bad_request(format!(
                        "unknown query parameter {other}"
                    )))
                }
            }
        }
        Ok((notebook, title))
    }

    fn is_pdf(call: &Call) -> bool {
        call.headers
            .get(header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .and_then(|t| t.split(';').next())
            .is_some_and(|t| t.trim().eq_ignore_ascii_case("application/pdf"))
    }

    /// The scene batch of one import: an optional new notebook, the document, then its pages in
    /// order (world px). `$nb`/`$pdf` refer to nodes created earlier in the batch.
    pub(crate) fn import_ops(
        notebook: Option<&str>,
        title: &str,
        asset: &str,
        sizes: &[(f64, f64)],
    ) -> Vec<Value> {
        let mut ops = Vec::with_capacity(sizes.len() + 2);
        let parent = match notebook {
            Some(nb) => nb.to_owned(),
            None => {
                ops.push(
                    json!({"op": "create", "kind": "NotebookDoc", "client_id": "nb",
                    "meta": {"title": title, "format": "notebook"}}),
                );
                "$nb".to_owned()
            }
        };
        ops.push(
            json!({"op": "create", "kind": "PdfDocument", "parent": parent, "client_id": "pdf",
            "meta": {"asset": asset, "page_count": sizes.len(), "title": title}}),
        );
        for (i, (w, h)) in sizes.iter().enumerate() {
            ops.push(json!({"op": "create", "kind": "PdfPage", "parent": "$pdf",
                "meta": {"index": i, "w": r2(pdf::pt_to_px(*w)), "h": r2(pdf::pt_to_px(*h))}}));
        }
        ops
    }

    pub async fn import(call: &mut Call, project: &str) -> ApiResult<Reply> {
        let project = uuid_segment(project, "project id")?;
        let (notebook, title) = import_query(call.query.as_deref())?;
        let st = Arc::clone(&call.st);
        let id = authorize(
            &st,
            call.actor(),
            project,
            Action::JournalWrite,
            Some(Surface::Human),
        )
        .await?;
        if !is_pdf(call) {
            return Err(ApiError::new(
                415,
                "UNSUPPORTED_MEDIA_TYPE",
                "content-type must be application/pdf",
            ));
        }
        let data = Arc::new(call.raw_body(MAX_UPLOAD).await?.to_vec());
        if !data.starts_with(b"%PDF-") {
            return Err(pdf_error(PdfError::Invalid(
                "not a PDF (no %PDF- header)".into(),
            )));
        }
        let doc = {
            let data = Arc::clone(&data);
            st.pdf
                .run(None, move || pdf::parse(data).map(Arc::new))
                .await
                .map_err(pdf_error)?
        };
        if doc.sizes.len() > MAX_IMPORT_PAGES {
            return Err(ApiError::new(
                422,
                "PDF_TOO_MANY_PAGES",
                format!(
                    "the PDF has {} pages; one import takes at most {MAX_IMPORT_PAGES}",
                    doc.sizes.len()
                ),
            ));
        }
        let sha = format!("{:x}", Sha256::digest(&data[..]));
        {
            let (id, sha, data, actor) = (id.clone(), sha.clone(), Arc::clone(&data), call.actor());
            blocking(&st, move |st| {
                st.db
                    .write(|conn| {
                        conn.execute(
                            "INSERT OR IGNORE INTO project_assets
                               (project_id, sha256, mime, asset_kind, byte_size, data, created_by, author_kind)
                             VALUES (?1, ?2, 'application/pdf', 'pdf', ?3, ?4, ?5, 'human')",
                            rusqlite::params![id, sha, data.len() as i64, &data[..], actor],
                        )
                    })
                    .map_err(ApiError::internal)
            })
            .await?;
        }
        let ops: Vec<SceneOp> = serde_json::from_value(Value::Array(import_ops(
            notebook.as_deref(),
            &title,
            &sha,
            &doc.sizes,
        )))
        .map_err(ApiError::internal)?;
        let out = st
            .scene
            .write_ops(&id, &ops, Origin::Local)
            .await
            .map_err(scene_error)?;
        st.scene_committed(&id);
        let page_count = doc.sizes.len();
        st.pdf.keep_doc(&sha, doc);
        let node = |client: &str| {
            out.created
                .iter()
                .find(|c| c.client_id.as_deref() == Some(client))
                .map(|c| c.node_id.clone())
        };
        let pages: Vec<&str> = out
            .created
            .iter()
            .filter(|c| c.client_id.is_none())
            .map(|c| c.node_id.as_str())
            .collect();
        Ok(Reply::created(json!({
            "asset": sha,
            "page_count": page_count,
            "notebook": notebook.or_else(|| node("nb")),
            "document": node("pdf"),
            "pages": pages,
        })))
    }

    fn render_query(raw: Option<&str>) -> ApiResult<f64> {
        let mut scale = 1.0;
        for (k, v) in form_urlencoded::parse(raw.unwrap_or("").as_bytes()) {
            match k.as_ref() {
                "scale" => {
                    scale = v
                        .parse::<f64>()
                        .ok()
                        .filter(|s| s.is_finite() && *s > 0.0)
                        .ok_or_else(|| ApiError::bad_request("scale must be a positive number"))?;
                }
                other => {
                    return Err(ApiError::bad_request(format!(
                        "unknown query parameter {other}"
                    )))
                }
            }
        }
        Ok(scale)
    }

    pub async fn page(call: &mut Call, project: &str, asset: &str, n: &str) -> ApiResult<Reply> {
        let project = uuid_segment(project, "project id")?;
        if asset.len() != 64
            || !asset
                .bytes()
                .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
        {
            return Err(ApiError::bad_request("asset must be a sha256 hex id"));
        }
        let index: u32 = n
            .parse()
            .map_err(|_| ApiError::bad_request("page must be a page index"))?;
        let scale = render_query(call.query.as_deref())?;
        let st = Arc::clone(&call.st);
        let id = authorize(&st, call.actor(), project, Action::JournalRead, None).await?;
        let asset = asset.to_owned();
        let doc = match st.pdf.doc(&asset) {
            Some(d) => {
                // The cache is shared by projects: the asset must belong to this one.
                let (id, a) = (id.clone(), asset.clone());
                let found = blocking(&st, move |st| {
                    st.read(|conn| {
                        conn.query_row(
                            "SELECT 1 FROM project_assets WHERE project_id = ?1 AND sha256 = ?2 AND asset_kind = 'pdf'",
                            [&id, &a],
                            |_| Ok(()),
                        )
                        .optional()
                        .map_err(ApiError::internal)
                    })
                })
                .await?;
                found.ok_or_else(|| ApiError::not_found("no such PDF"))?;
                d
            }
            None => {
                let (id, a) = (id.clone(), asset.clone());
                let data: Vec<u8> = blocking(&st, move |st| {
                    st.read(|conn| {
                        conn.query_row(
                            "SELECT data FROM project_assets WHERE project_id = ?1 AND sha256 = ?2 AND asset_kind = 'pdf'",
                            [&id, &a],
                            |r| r.get(0),
                        )
                        .optional()
                        .map_err(ApiError::internal)
                    })
                })
                .await?
                .ok_or_else(|| ApiError::not_found("no such PDF"))?;
                let data = Arc::new(data);
                let doc = st
                    .pdf
                    .run(Some(&asset), move || pdf::parse(data).map(Arc::new))
                    .await
                    .map_err(pdf_error)?;
                st.pdf.keep_doc(&asset, Arc::clone(&doc));
                doc
            }
        };
        let Some(&(w, h)) = doc.sizes.get(index as usize) else {
            return Err(ApiError::not_found("no such page"));
        };
        let bucket = pdf::scale_bucket(scale, pdf::pt_to_px(w), pdf::pt_to_px(h));
        let png = match st.pdf.cached_page(&asset, index, bucket) {
            Some(p) => p,
            None => st
                .pdf
                .render(&asset, doc, index, bucket)
                .await
                .map_err(pdf_error)?,
        };
        Ok(Reply::bytes("image/png", png.as_ref().clone()).with_header(
            header::CACHE_CONTROL,
            // Content-addressed (asset hash, page, scale): never changes.
            "private, max-age=31536000, immutable",
        ))
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn import_batch_shape() {
            let ops = import_ops(None, "Doc", "ab", &[(612.0, 792.0), (100.0, 50.5)]);
            assert_eq!(ops.len(), 4);
            assert_eq!(ops[0]["kind"], "NotebookDoc");
            assert_eq!(
                ops[0]["meta"]["format"], "notebook",
                "an imported PDF is a Notebook (#316)"
            );
            assert_eq!(ops[1]["parent"], "$nb");
            assert_eq!(ops[1]["meta"]["page_count"], 2);
            assert_eq!(ops[2]["meta"], json!({"index": 0, "w": 816.0, "h": 1056.0}));
            assert_eq!(ops[3]["meta"]["h"], 67.33);
            let ops = import_ops(Some("1@2"), "Doc", "ab", &[(612.0, 792.0)]);
            assert_eq!((ops.len(), &ops[0]["parent"]), (2, &json!("1@2")));
            let parsed: Vec<SceneOp> = serde_json::from_value(Value::Array(ops)).unwrap();
            assert_eq!(parsed.len(), 2);
        }

        #[test]
        fn queries() {
            assert_eq!(import_query(None).unwrap(), (None, "PDF".into()));
            assert_eq!(
                import_query(Some("notebook=3@4&title=Paper.pdf")).unwrap(),
                (Some("3@4".into()), "Paper.pdf".into())
            );
            for bad in ["notebook=x", "title=", "x=1"] {
                assert!(import_query(Some(bad)).is_err(), "{bad}");
            }
            assert_eq!(render_query(Some("scale=2")).unwrap(), 2.0);
            for bad in ["scale=0", "scale=-1", "scale=NaN", "scale=a", "s=1"] {
                assert!(render_query(Some(bad)).is_err(), "{bad}");
            }
        }
    }
}
