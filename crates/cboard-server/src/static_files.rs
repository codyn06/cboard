//! Static web bundle with SPA fallback (spec section 4). Any GET/HEAD that is not an API, MCP,
//! WebSocket or health path is a file of the bundle, or `index.html` when it has no file extension.

use crate::errors::ApiError;
use axum::{
    body::Body,
    http::{header, HeaderValue, Method, Response},
};
use percent_encoding::percent_decode_str;
use std::path::{Component, Path, PathBuf};

/// Path prefixes that belong to the API surface and are never answered from the bundle.
pub const RESERVED_PREFIXES: [&str; 3] = ["/v1", "/mcp", "/ws"];

pub fn is_reserved(path: &str) -> bool {
    path == "/healthz"
        || RESERVED_PREFIXES
            .iter()
            .any(|p| path == *p || path.strip_prefix(p).is_some_and(|r| r.starts_with('/')))
}

#[derive(rust_embed::RustEmbed)]
#[folder = "../../apps/web/dist/site"]
struct EmbeddedWeb;

/// The `/next` wasm bundle (`scripts/build-next.sh`). `build.rs` creates the folder when it is
/// missing, so a build without the bundle compiles and serves the "not built" page.
#[cfg(feature = "next-ui")]
#[derive(rust_embed::RustEmbed)]
#[folder = "../cboard-web/dist"]
struct EmbeddedNext;

type EmbeddedGet = fn(&str) -> Option<rust_embed::EmbeddedFile>;

pub enum WebRoot {
    Dir(PathBuf),
    Embedded(EmbeddedGet),
}

impl std::fmt::Debug for WebRoot {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Dir(d) => f.debug_tuple("Dir").field(d).finish(),
            Self::Embedded(_) => f.write_str("Embedded"),
        }
    }
}

/// What answers `/next` and `/next/*`.
#[derive(Debug)]
pub enum NextUi {
    Root(WebRoot),
    /// The bundle has no `index.html` (built without `scripts/build-next.sh`).
    NotBuilt,
    /// The server was compiled without the `next-ui` feature.
    Disabled,
}

/// Marker the release smoke test looks for to fail a binary that shipped without the bundle.
pub const NEXT_NOT_BUILT_MARKER: &str = "cboard-next-not-built";

/// The `/next` redirect target, keeping the query (for example `?project=`). A query that is not
/// a valid header value falls back to the bare `/next/`.
fn next_location(query: Option<&str>) -> HeaderValue {
    match query.filter(|q| !q.is_empty()) {
        Some(q) => HeaderValue::from_str(&format!("/next/?{q}"))
            .unwrap_or_else(|_| HeaderValue::from_static("/next/")),
        None => HeaderValue::from_static("/next/"),
    }
}

impl NextUi {
    /// `dir` overrides the compiled-in bundle; a directory without `index.html` is "not built".
    pub fn open(dir: Option<PathBuf>) -> Result<Self, String> {
        if let Some(dir) = dir {
            let dir = dir.canonicalize().map_err(|e| {
                format!(
                    "/next bundle directory {} is not usable ({e})",
                    dir.display()
                )
            })?;
            return Ok(if dir.join("index.html").is_file() {
                Self::Root(WebRoot::Dir(dir))
            } else {
                Self::NotBuilt
            });
        }
        Ok(Self::embedded())
    }

    #[cfg(feature = "next-ui")]
    fn embedded() -> Self {
        match EmbeddedNext::get("index.html") {
            Some(f) if !f.data.is_empty() => Self::Root(WebRoot::Embedded(EmbeddedNext::get)),
            _ => Self::NotBuilt,
        }
    }

    #[cfg(not(feature = "next-ui"))]
    fn embedded() -> Self {
        Self::Disabled
    }

    /// Serves `url_path` (which starts with `/next`). The bool is true for `index.html`.
    pub async fn serve(
        &self,
        method: &Method,
        url_path: &str,
        query: Option<&str>,
    ) -> Result<(Response<Body>, bool), ApiError> {
        let rel = &url_path["/next".len()..];
        if rel.is_empty() {
            // Relative asset URLs in index.html only resolve under the trailing slash.
            let mut res = Response::new(Body::empty());
            *res.status_mut() = axum::http::StatusCode::PERMANENT_REDIRECT;
            res.headers_mut()
                .insert(header::LOCATION, next_location(query));
            return Ok((res, false));
        }
        let (status, body) = match self {
            Self::Root(root) => return root.serve(method, rel).await,
            Self::NotBuilt => (
                503,
                format!("<!doctype html><meta charset=\"utf-8\"><title>cboard /next</title><body data-{NEXT_NOT_BUILT_MARKER}><p>The /next UI was not built into this binary. Run <code>scripts/build-next.sh</code>, then rebuild.</p>"),
            ),
            Self::Disabled => (
                501,
                "<!doctype html><meta charset=\"utf-8\"><title>cboard /next</title><p>This build has no /next UI (cboard-server feature <code>next-ui</code> is off).</p>".to_owned(),
            ),
        };
        if method != Method::GET && method != Method::HEAD {
            return Err(ApiError::method_not_allowed());
        }
        let mut res = Response::new(Body::from(body));
        *res.status_mut() = axum::http::StatusCode::from_u16(status).map_err(ApiError::internal)?;
        let h = res.headers_mut();
        h.insert(
            header::CONTENT_TYPE,
            HeaderValue::from_static("text/html; charset=utf-8"),
        );
        h.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
        Ok((res, false))
    }
}

impl WebRoot {
    /// Fails clearly (not with a 500 per request) when the bundle has no `index.html`.
    pub fn open(dir: impl Into<PathBuf>) -> Result<Self, String> {
        let dir: PathBuf = dir.into();
        let dir = dir.canonicalize().map_err(|e| {
            format!(
                "web bundle directory {} is not usable ({e}); build it with `npm run build:web` or set CBOARD_WEB_DIST",
                dir.display()
            )
        })?;
        if !dir.join("index.html").is_file() {
            return Err(format!(
                "web bundle {} has no index.html; build it with `npm run build:web` or set CBOARD_WEB_DIST",
                dir.display()
            ));
        }
        Ok(Self::Dir(dir))
    }

    /// Uses the compiled-in `apps/web/dist/site` bundle. Fails clearly if `index.html` was absent
    /// when the binary was built.
    pub fn embedded() -> Result<Self, String> {
        if EmbeddedWeb::get("index.html").is_none() {
            return Err(
                "embedded web bundle has no index.html; build it with `npm run build:web` before compiling"
                    .into(),
            );
        }
        Ok(Self::Embedded(EmbeddedWeb::get))
    }

    /// The file for a URL path, or None when it is outside the bundle or not a file.
    fn resolve_dir(dir: &Path, url_path: &str) -> Option<PathBuf> {
        let rel = safe_rel_path(url_path)?;
        // Canonicalizing resolves symlinks: a link out of the bundle is refused.
        let full = dir.join(rel).canonicalize().ok()?;
        (full.starts_with(dir) && full.is_file()).then_some(full)
    }

    /// Serves one request. `index` is true when the answer is `index.html` (the caller mints the
    /// session cookie then).
    pub async fn serve(
        &self,
        method: &Method,
        url_path: &str,
    ) -> Result<(Response<Body>, bool), ApiError> {
        if method != Method::GET && method != Method::HEAD {
            return Err(ApiError::method_not_allowed());
        }
        let last = url_path.rsplit('/').next().unwrap_or("");
        let (bytes, mime, is_index) = match self {
            Self::Dir(dir) => {
                let file = match Self::resolve_dir(dir, url_path) {
                    Some(f) if !last.is_empty() => f,
                    _ if last.is_empty() || !last.contains('.') => dir.join("index.html"),
                    _ => return Err(ApiError::not_found("no such file")),
                };
                let is_index = file == dir.join("index.html");
                let mime = content_type(&file);
                let bytes = tokio::fs::read(&file).await.map_err(ApiError::internal)?;
                (bytes, mime, is_index)
            }
            Self::Embedded(get) => {
                let key = if !last.is_empty() {
                    safe_rel_key(url_path).filter(|k| get(k).is_some())
                } else {
                    None
                };
                let key = match key {
                    Some(k) => k,
                    None if last.is_empty() || !last.contains('.') => "index.html".to_owned(),
                    None => return Err(ApiError::not_found("no such file")),
                };
                let asset = get(&key).ok_or_else(|| ApiError::not_found("no such file"))?;
                let is_index = key == "index.html";
                let mime = content_type(Path::new(&key));
                (asset.data.into_owned(), mime, is_index)
            }
        };
        let mut res = Response::new(if *method == Method::HEAD {
            Body::empty()
        } else {
            Body::from(bytes.clone())
        });
        let h = res.headers_mut();
        h.insert(header::CONTENT_TYPE, HeaderValue::from_static(mime));
        h.insert(header::CONTENT_LENGTH, HeaderValue::from(bytes.len()));
        h.insert(
            header::X_CONTENT_TYPE_OPTIONS,
            HeaderValue::from_static("nosniff"),
        );
        // Vite and build-next.sh name assets by content hash; the entry page must always be
        // revalidated.
        h.insert(
            header::CACHE_CONTROL,
            HeaderValue::from_static(if url_path.starts_with("/assets/") {
                "public, max-age=31536000, immutable"
            } else {
                "no-cache"
            }),
        );
        Ok((res, is_index))
    }
}

fn safe_rel_path(url_path: &str) -> Option<PathBuf> {
    let decoded = percent_decode_str(url_path).decode_utf8().ok()?;
    if decoded.contains('\0') || decoded.contains('\\') {
        return None;
    }
    let rel = Path::new(decoded.trim_start_matches('/'));
    if rel.components().any(|c| !matches!(c, Component::Normal(_))) {
        return None;
    }
    Some(rel.to_path_buf())
}

fn safe_rel_key(url_path: &str) -> Option<String> {
    let rel = safe_rel_path(url_path)?;
    let parts: Option<Vec<&str>> = rel
        .components()
        .map(|c| match c {
            Component::Normal(s) => s.to_str(),
            _ => None,
        })
        .collect();
    let key = parts?.join("/");
    (!key.is_empty()).then_some(key)
}

fn content_type(file: &Path) -> &'static str {
    match file
        .extension()
        .and_then(|e| e.to_str())
        .map(str::to_ascii_lowercase)
        .as_deref()
    {
        Some("html") => "text/html; charset=utf-8",
        Some("js" | "mjs") => "text/javascript; charset=utf-8",
        Some("css") => "text/css; charset=utf-8",
        Some("json" | "map") => "application/json; charset=utf-8",
        Some("webmanifest") => "application/manifest+json",
        Some("svg") => "image/svg+xml",
        Some("png") => "image/png",
        Some("jpg" | "jpeg") => "image/jpeg",
        Some("gif") => "image/gif",
        Some("webp") => "image/webp",
        Some("ico") => "image/x-icon",
        Some("woff") => "font/woff",
        Some("woff2") => "font/woff2",
        Some("ttf") => "font/ttf",
        Some("wasm") => "application/wasm",
        Some("txt") => "text/plain; charset=utf-8",
        _ => "application/octet-stream",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reserved_prefixes_are_exact_segments() {
        for p in [
            "/v1",
            "/v1/x",
            "/mcp",
            "/mcp/p/1",
            "/ws/boards/1",
            "/healthz",
        ] {
            assert!(is_reserved(p), "{p}");
        }
        for p in ["/", "/v1x", "/wsx", "/assets/v1", "/projects/1"] {
            assert!(!is_reserved(p), "{p}");
        }
    }

    #[test]
    fn missing_index_is_a_clear_error() {
        let dir = tempfile::tempdir().unwrap();
        let err = WebRoot::open(dir.path()).unwrap_err();
        assert!(err.contains("no index.html"), "{err}");
        let err = WebRoot::open(dir.path().join("nope")).unwrap_err();
        assert!(err.contains("not usable"), "{err}");
    }

    #[test]
    fn next_location_keeps_a_valid_query_only() {
        assert_eq!(next_location(None), "/next/");
        assert_eq!(next_location(Some("")), "/next/");
        assert_eq!(next_location(Some("project=foo")), "/next/?project=foo");
        assert_eq!(
            next_location(Some("a\nb")),
            "/next/",
            "invalid header value"
        );
    }
}
