//! Application state, request dispatch and startup. One fallback handler dispatches by hand, in
//! the order of the Node server (packages/api/src/server.ts): method gate, cross-site check,
//! route match, session, CSRF, handler. Unknown routes are 404 whatever the session.

use crate::{
    csrf::same_site,
    errors::{json_response, ApiError, ApiResult},
    routes::{self, match_route},
    session::{self, Claims, SessionKey, CSRF_HEADER},
    static_files::{is_reserved, NextUi, WebRoot},
    ws,
};
use axum::{
    body::{Body, Bytes},
    extract::State,
    http::{header, request::Parts, HeaderMap, HeaderName, HeaderValue, Method, Request, Response},
    Router,
};
use cboard_core::{
    seams::{Clock, IdGen, SystemClock, SystemIdGen},
    time::Timestamp,
};
use cboard_storage::{users, Db, DbError};
use rusqlite::Connection;
use serde_json::Value;
use std::{
    path::PathBuf,
    sync::{Arc, RwLock},
    time::Duration,
};

pub struct ServerConfig {
    pub db: Arc<Db>,
    /// At least 32 bytes; the CLI persists it in the data directory so restarts keep sessions.
    pub session_key: Vec<u8>,
    /// The single local user (see [`ensure_local_user`]); the only principal a session may carry.
    pub local_user: String,
    /// Exact `Origin` values accepted on mutating requests, for example `http://127.0.0.1:5393`.
    pub allowed_origins: Vec<String>,
    /// Optional filesystem override for the built web bundle.
    pub web_dist: Option<PathBuf>,
    /// When `web_dist` is `None`, serve the compiled-in embedded web bundle instead of API-only.
    pub embed_web: bool,
    /// Optional filesystem override for the `/next` wasm bundle (else the embedded one).
    pub next_dist: Option<PathBuf>,
    pub session_ttl_secs: i64,
    /// Add `Secure` to the session cookie (the server itself speaks plain HTTP).
    pub secure_cookies: bool,
    pub clock: Arc<dyn Clock>,
    pub ids: Arc<dyn IdGen>,
    /// Board WebSocket timers and limits.
    pub board_sync: ws::SyncOptions,
    /// How long a `/mcp` body may take to arrive (then 408).
    pub mcp_body_timeout: Duration,
    /// Optional project pinned at startup (`cboard serve --project`).
    pub initial_active_project: Option<String>,
    /// Optional repository root bound to `initial_active_project` at startup
    /// (`cboard serve --workspace`); replaces any stored binding.
    pub initial_workspace: Option<PathBuf>,
    /// Start the relay room loops and the legacy scene catch-up. A server that only answers
    /// in-process calls (`cboard mcp` without a running server) turns this off.
    pub start_background: bool,
}

impl ServerConfig {
    pub fn new(db: Arc<Db>, session_key: Vec<u8>, local_user: String) -> Self {
        Self {
            db,
            session_key,
            local_user,
            allowed_origins: Vec::new(),
            web_dist: None,
            embed_web: false,
            next_dist: None,
            session_ttl_secs: session::DEFAULT_TTL_SECS,
            secure_cookies: false,
            clock: Arc::new(SystemClock),
            ids: Arc::new(SystemIdGen),
            board_sync: ws::SyncOptions::default(),
            mcp_body_timeout: crate::mcp::transport::BODY_TIMEOUT,
            initial_active_project: None,
            initial_workspace: None,
            start_background: true,
        }
    }

    /// The default allow-list for a server on `port`: loopback by IP and by name.
    pub fn loopback_origins(port: u16) -> Vec<String> {
        vec![
            format!("http://127.0.0.1:{port}"),
            format!("http://localhost:{port}"),
        ]
    }
}

#[derive(Debug)]
pub struct StartupError(pub String);

impl std::error::Error for StartupError {}

impl std::fmt::Display for StartupError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

pub struct AppState {
    pub db: Arc<Db>,
    pub key: SessionKey,
    pub local_user: String,
    pub allowed_origins: Vec<String>,
    web: Option<WebRoot>,
    next: NextUi,
    ttl_secs: i64,
    secure: bool,
    pub clock: Arc<dyn Clock>,
    pub ids: Arc<dyn IdGen>,
    pub(crate) boards: ws::Hub,
    /// `/ws/scene/:project` sockets and their "changed" hints.
    pub(crate) scene_rooms: Arc<crate::scene_ws::Rooms>,
    /// Legacy and scene relay room loops, plus each project's ephemeral frame hub
    /// (`sync.scene_hub(project)`).
    pub sync: Arc<cboard_sync::SyncManager>,
    /// Per-project scene documents (notebook, journal, canvas, studio); see `cboard_sync::scene_store`.
    pub scene: Arc<cboard_sync::scene_store::SceneStore>,
    pub(crate) mcp_body_timeout: Duration,
    /// Currently open project in the UI (or pinned via CLI), scoped for local MCP tools.
    pub active_project_id: Arc<RwLock<Option<String>>>,
    /// PDF caches, render permits and counters (#285).
    #[cfg(feature = "pdf")]
    pub pdf: crate::pdf::PdfService,
}

/// Who a browser request is (board-sync identity.ts).
pub(crate) enum Identity {
    Anonymous,
    Human(Claims),
    /// A session cookie was presented but did not verify (forged, expired, duplicated).
    Invalid,
}

impl AppState {
    pub fn now(&self) -> Timestamp {
        self.clock.now()
    }

    fn now_s(&self) -> i64 {
        self.now().unix_ms().div_euclid(1000)
    }

    /// Claims of a valid session cookie for the local user.
    pub(crate) fn claims_from(&self, headers: &HeaderMap) -> Option<Claims> {
        let cookies: Vec<&str> = headers
            .get_all(header::COOKIE)
            .iter()
            .filter_map(|v| v.to_str().ok())
            .collect();
        let value = session::read_cookie(&cookies.join("; "), session::COOKIE_NAME)?;
        self.key
            .verify(&value, self.now_s())
            .filter(|c| c.principal_id == self.local_user)
    }

    /// The session cookie's verdict; a duplicated cookie is ambiguous and refused, never anonymous.
    pub(crate) fn identify(&self, headers: &HeaderMap) -> Identity {
        let cookies: Vec<&str> = headers
            .get_all(header::COOKIE)
            .iter()
            .filter_map(|v| v.to_str().ok())
            .collect();
        let joined = cookies.join("; ");
        let presented = joined
            .split(';')
            .any(|p| p.split('=').next().map(str::trim) == Some(session::COOKIE_NAME));
        if !presented {
            return Identity::Anonymous;
        }
        match self.claims_from(headers) {
            Some(c) => Identity::Human(c),
            None => Identity::Invalid,
        }
    }

    /// A new session and its `Set-Cookie` value.
    pub(crate) fn mint(&self) -> ApiResult<(Claims, String)> {
        let now_s = self.now_s();
        let m = self
            .key
            .mint(&self.local_user, now_s, self.ttl_secs)
            .map_err(ApiError::internal)?;
        let cookie = session::set_cookie(&m, now_s, self.secure);
        Ok((m.claims, cookie))
    }

    /// After a scene commit: the relay room loop pushes it and open `/ws/scene` sockets refetch.
    pub fn scene_committed(&self, project: &str) {
        self.sync.notify_scene_change(project);
        self.scene_rooms.changed(project);
    }

    pub fn clear_cookie(&self) -> String {
        session::clear_cookie(self.secure)
    }

    /// Runs `f` on a fresh read-only connection.
    pub fn read<T>(&self, f: impl FnOnce(&Connection) -> ApiResult<T>) -> ApiResult<T> {
        let conn = self.db.reader()?;
        f(&conn)
    }
}

/// Runs blocking storage work off the async runtime (spec section 3: `spawn_blocking`).
pub async fn blocking<T: Send + 'static>(
    st: &Arc<AppState>,
    f: impl FnOnce(&AppState) -> ApiResult<T> + Send + 'static,
) -> ApiResult<T> {
    let st = Arc::clone(st);
    tokio::task::spawn_blocking(move || f(&st))
        .await
        .map_err(ApiError::internal)?
}

pub struct Reply {
    pub status: u16,
    pub body: Value,
    pub headers: Vec<(HeaderName, String)>,
    /// A non-JSON body (content type, bytes) sent instead of `body` (PDF page PNGs).
    pub raw: Option<(&'static str, Vec<u8>)>,
}

impl Reply {
    pub fn ok(body: Value) -> Self {
        Self {
            status: 200,
            body,
            headers: Vec::new(),
            raw: None,
        }
    }

    pub fn created(body: Value) -> Self {
        Self {
            status: 201,
            ..Self::ok(body)
        }
    }

    /// A 200 with a binary body of `content_type`.
    pub fn bytes(content_type: &'static str, data: Vec<u8>) -> Self {
        Self {
            raw: Some((content_type, data)),
            ..Self::ok(Value::Null)
        }
    }

    pub fn with_header(mut self, name: HeaderName, value: &str) -> Self {
        self.headers.push((name, value.to_owned()));
        self
    }

    fn into_response(self) -> Response<Body> {
        let Some((content_type, data)) = self.raw else {
            return json_response(self.status, &self.body, &self.headers);
        };
        let mut res = Response::new(Body::from(data));
        *res.status_mut() = axum::http::StatusCode::from_u16(self.status)
            .unwrap_or(axum::http::StatusCode::INTERNAL_SERVER_ERROR);
        let h = res.headers_mut();
        h.insert(header::CONTENT_TYPE, HeaderValue::from_static(content_type));
        h.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
        h.insert(
            header::X_CONTENT_TYPE_OPTIONS,
            HeaderValue::from_static("nosniff"),
        );
        // Given headers replace the defaults (a cacheable image sets its own Cache-Control).
        for (k, v) in self.headers {
            if let Ok(v) = HeaderValue::from_str(&v) {
                h.insert(k, v);
            }
        }
        res
    }
}

/// What a handler gets: the state, the request head and (once) its body, and the session.
pub struct Call {
    pub st: Arc<AppState>,
    pub headers: HeaderMap,
    pub query: Option<String>,
    pub claims: Claims,
    /// The TCP peer, when the server was started with connect info (`serve`); `None` otherwise.
    pub peer: Option<std::net::SocketAddr>,
    body: Option<Body>,
}

impl Call {
    /// The principal: the session's user.
    pub fn actor(&self) -> String {
        self.claims.principal_id.clone()
    }

    /// `content-type: application/json`, optionally with parameters.
    pub fn is_json(&self) -> bool {
        self.headers
            .get(header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .map(str::to_ascii_lowercase)
            .and_then(|t| {
                t.strip_prefix("application/json")
                    .map(|r| r.trim_start().to_owned())
            })
            .is_some_and(|rest| rest.is_empty() || rest.starts_with(';'))
    }

    /// The whole body, refusing more than `limit` bytes (413) before buffering it.
    pub async fn raw_body(&mut self, limit: usize) -> ApiResult<Bytes> {
        let declared = self
            .headers
            .get(header::CONTENT_LENGTH)
            .and_then(|v| v.to_str().ok())
            .and_then(|v| v.parse::<usize>().ok());
        if declared.is_some_and(|n| n > limit) {
            return Err(ApiError::too_large(limit));
        }
        let body = self.body.take().unwrap_or_else(Body::empty);
        // shortcut: a transport error while reading is reported as 413 too; split them when it matters.
        axum::body::to_bytes(body, limit)
            .await
            .map_err(|_| ApiError::too_large(limit))
    }

    /// A JSON body: content type (415), size (413), syntax (400 BAD_JSON), in that order.
    pub async fn json_body(&mut self, limit: usize) -> ApiResult<Value> {
        if !self.is_json() {
            return Err(ApiError::unsupported_media_type());
        }
        parse_json(&self.raw_body(limit).await?)
    }
}

pub fn parse_json(bytes: &[u8]) -> ApiResult<Value> {
    serde_json::from_slice(bytes)
        .map_err(|_| ApiError::new(400, "BAD_JSON", "request body is not valid JSON"))
}

pub fn build_app(cfg: ServerConfig) -> Result<Router, StartupError> {
    Ok(build_app_with_state(cfg)?.0)
}

/// The router and its state (for callers outside HTTP, such as `ws::notify_board_changed`).
pub fn build_app_with_state(cfg: ServerConfig) -> Result<(Router, Arc<AppState>), StartupError> {
    let key = SessionKey::new(cfg.session_key).map_err(StartupError)?;
    if !(1..=session::MAX_TTL_SECS).contains(&cfg.session_ttl_secs) {
        return Err(StartupError(format!(
            "session ttl must be 1..{} seconds",
            session::MAX_TTL_SECS
        )));
    }
    let web = match cfg.web_dist {
        Some(dir) => Some(WebRoot::open(dir).map_err(StartupError)?),
        None if cfg.embed_web => Some(WebRoot::embedded().map_err(StartupError)?),
        None => None,
    };
    let next = NextUi::open(cfg.next_dist).map_err(StartupError)?;
    let start_background = cfg.start_background;
    let initial_active = cfg.initial_active_project.map(|s| s.to_ascii_lowercase());
    if let Some(ws) = &cfg.initial_workspace {
        bind_initial_workspace(&cfg.db, initial_active.as_deref(), ws, cfg.clock.now())?;
    }
    let state = Arc::new_cyclic(|weak: &std::sync::Weak<AppState>| {
        let weak_cb = weak.clone();
        let on_board_changed: cboard_sync::BoardChangedFn = Arc::new(move |board_id: String| {
            let weak_cb = weak_cb.clone();
            Box::pin(async move {
                if let Some(st) = weak_cb.upgrade() {
                    ws::notify_board_changed(&st, &board_id).await;
                }
            })
        });
        let scene_rooms = Arc::new(crate::scene_ws::Rooms::default());
        // Only the hint: pushing the imported update back to the relay would echo it.
        let hint_rooms = Arc::clone(&scene_rooms);
        let on_scene_changed: cboard_sync::scene_room::SceneChangedFn =
            Arc::new(move |project: &str| hint_rooms.changed(project));
        let scene = Arc::new(cboard_sync::scene_store::SceneStore::new(Arc::clone(
            &cfg.db,
        )));
        // Scene room loops sync this same SceneStore, so remote imports and local writes share
        // one lock per project.
        let sync = Arc::new(
            cboard_sync::SyncManager::new(
                Arc::clone(&cfg.db),
                cfg.local_user.clone(),
                Some(on_board_changed),
            )
            .with_scene(Arc::clone(&scene))
            .with_scene_changed(on_scene_changed),
        );
        AppState {
            db: cfg.db,
            key,
            local_user: cfg.local_user,
            allowed_origins: cfg.allowed_origins,
            web,
            next,
            ttl_secs: cfg.session_ttl_secs,
            secure: cfg.secure_cookies,
            clock: cfg.clock,
            ids: cfg.ids,
            boards: ws::Hub::new(cfg.board_sync),
            scene_rooms,
            sync,
            scene,
            mcp_body_timeout: cfg.mcp_body_timeout,
            active_project_id: Arc::new(RwLock::new(initial_active)),
            #[cfg(feature = "pdf")]
            pdf: crate::pdf::PdfService::default(),
        }
    });
    if start_background && tokio::runtime::Handle::try_current().is_ok() {
        state.sync.start_all();
        // Phase B of the scene migration: legacy rows written since the last start (the legacy
        // whiteboard and journal UI still writes them) are added to each project's scene.
        let st = Arc::clone(&state);
        tokio::spawn(async move {
            let projects: Vec<String> = {
                let conn = st.db.writer();
                let rows = conn
                    .prepare("SELECT id FROM projects")
                    .and_then(|mut s| s.query_map([], |r| r.get(0))?.collect());
                rows.unwrap_or_default()
            };
            for p in projects {
                match st.scene.catch_up_legacy(&p).await {
                    Ok(0) => {}
                    Ok(_) => st.scene_committed(&p),
                    Err(e) => eprintln!("cboard: scene catch-up for project {p} failed: {e}"),
                }
            }
        });
    }
    Ok((
        Router::new()
            .fallback(handle)
            .with_state(Arc::clone(&state)),
        state,
    ))
}

/// `--workspace`: validates the root like `PUT .../workspace` (minus the owner and loopback checks,
/// which do not apply at startup) and binds it to the pinned project, replacing any stored root.
fn bind_initial_workspace(
    db: &Db,
    project: Option<&str>,
    root: &std::path::Path,
    now: Timestamp,
) -> Result<(), StartupError> {
    let project =
        project.ok_or_else(|| StartupError("--workspace requires a pinned --project".into()))?;
    let canon = routes::workspace::validate_root(root).map_err(StartupError)?;
    db.write(|conn| {
        let exists: bool = conn.query_row(
            "SELECT EXISTS (SELECT 1 FROM projects WHERE id=?1)",
            [project],
            |r| r.get(0),
        )?;
        if !exists {
            return Ok(false);
        }
        cboard_storage::workspaces::set_root(conn, project, &canon, now)?;
        Ok(true)
    })
    .map_err(|e: DbError| StartupError(e.to_string()))?
    .then_some(())
    .ok_or_else(|| StartupError(format!("--workspace: project not found: {project}")))
}

/// Serves `app` on `listener` until `shutdown` completes.
pub async fn serve(
    listener: tokio::net::TcpListener,
    app: Router,
    shutdown: impl std::future::Future<Output = ()> + Send + 'static,
) -> std::io::Result<()> {
    // Connect info: the workspace root may only be rebound from a loopback peer.
    axum::serve(
        listener,
        app.into_make_service_with_connect_info::<std::net::SocketAddr>(),
    )
    .with_graceful_shutdown(shutdown)
    .await
}

/// The single local user (spec section 2): the first user row, created with the display name
/// "You" on first run. Returns its id.
pub fn ensure_local_user(db: &Db, ids: &dyn IdGen, now: Timestamp) -> Result<String, DbError> {
    db.write(|conn| {
        let existing: Option<String> = rusqlite::OptionalExtension::optional(conn.query_row(
            "SELECT id FROM users ORDER BY created_at, id LIMIT 1",
            [],
            |r| r.get(0),
        ))?;
        match existing {
            Some(id) => Ok(id),
            None => {
                let id = ids.new_id().to_string();
                users::create(conn, now, &id, None, Some("You"))?;
                Ok(id)
            }
        }
    })
}

async fn handle(State(st): State<Arc<AppState>>, req: Request<Body>) -> Response<Body> {
    let (parts, body) = req.into_parts();
    respond(&st, parts, body).await
}

fn under(path: &str, prefix: &str) -> bool {
    path == prefix
        || path
            .strip_prefix(prefix)
            .is_some_and(|r| r.starts_with('/'))
}

/// Top-level split: Host guard, then health, the API, WebSockets, MCP, reserved prefixes, and web.
pub async fn respond(st: &Arc<AppState>, parts: Parts, body: Body) -> Response<Body> {
    if let Some(refusal) = routes::graph::guard_host(&parts.headers, &st.allowed_origins) {
        return refusal;
    }
    let path = parts.uri.path().to_owned();
    if under(&path, "/v1") {
        return api(st, parts, body).await;
    }
    if path.starts_with(cboard_core::board::WS_PATH_PREFIX) {
        return ws::upgrade(st, parts).await;
    }
    if path.starts_with(crate::scene_ws::PATH_PREFIX) {
        return crate::scene_ws::upgrade(st, parts).await;
    }
    if crate::mcp::route(&path) {
        return crate::mcp::respond(st, &parts, body).await;
    }
    if let Some(refusal) = routes::graph::guard_origin(&parts.headers, &st.allowed_origins) {
        return refusal;
    }
    if path == "/healthz" {
        return healthz(&parts.method);
    }
    // The rest of /mcp and /ws is reserved so the SPA fallback never answers it.
    if is_reserved(&path) {
        return ApiError::not_found("no such route").into_response();
    }
    let served = if under(&path, "/next") {
        st.next.serve(&parts.method, &path, parts.uri.query()).await
    } else if let Some(web) = st.web.as_ref() {
        web.serve(&parts.method, &path).await
    } else {
        return ApiError::not_found("no such route").into_response();
    };
    match served {
        Ok((mut res, is_index)) => {
            // Spec 8.1 item 1: the first page load already carries a session.
            if is_index && st.claims_from(&parts.headers).is_none() {
                match st.mint() {
                    Ok((_, cookie)) => add_cookie(&mut res, &cookie),
                    Err(e) => return e.into_response(),
                }
            }
            res
        }
        Err(e) => e.into_response(),
    }
}

fn healthz(method: &Method) -> Response<Body> {
    let mut res = if method == Method::GET {
        let mut r = Response::new(Body::from(r#"{"ok":true}"#));
        r.headers_mut().insert(
            header::CONTENT_TYPE,
            HeaderValue::from_static("application/json"),
        );
        r
    } else {
        let mut r = Response::new(Body::empty());
        *r.status_mut() = axum::http::StatusCode::METHOD_NOT_ALLOWED;
        r.headers_mut()
            .insert(header::ALLOW, HeaderValue::from_static("GET"));
        r
    };
    res.headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    res
}

pub(crate) fn add_cookie(res: &mut Response<Body>, cookie: &str) {
    if let Ok(v) = HeaderValue::from_str(cookie) {
        res.headers_mut().append(header::SET_COOKIE, v);
    }
}

/// The Node method gate: PUT, DELETE and PATCH exist for a few route shapes only.
fn method_allowed(method: &Method, segs: &[&str]) -> bool {
    let projects = segs.first() == Some(&"v1") && segs.get(1) == Some(&"projects");
    let journal = projects && segs.get(3) == Some(&"journal");
    match *method {
        Method::GET | Method::POST => true,
        Method::PUT => {
            let visibility = segs.get(3) == Some(&"nodes")
                && segs.get(5) == Some(&"visibility")
                && segs.len() == 6;
            let workspace = segs.get(3) == Some(&"workspace")
                && (segs.len() == 4 || (segs.len() == 5 && segs.get(4) == Some(&"file")));
            projects && (visibility || workspace)
        }
        Method::DELETE => {
            (projects
                && (segs.len() == 3
                    || (segs.len() == 4 && matches!(segs.get(3), Some(&"workspace" | &"sync")))))
                || (journal && segs.len() == 5)
        }
        Method::PATCH => journal && segs.len() == 5,
        _ => false,
    }
}

async fn api(st: &Arc<AppState>, parts: Parts, body: Body) -> Response<Body> {
    // Board HTTP and the graph REST set answer before the session API, as in the Node server.
    if let Some(route) = routes::boards::board_route(parts.uri.path()) {
        return routes::boards::respond(st, &parts, body, route).await;
    }
    if parts.uri.path().starts_with("/v1/graph/") {
        return routes::graph::respond(st, &parts, body).await;
    }
    let mut minted_cookie = None;
    let mut res = match api_inner(st, &parts, body, &mut minted_cookie).await {
        Ok(reply) => reply.into_response(),
        Err(e) => e.into_response(),
    };
    if let Some(c) = minted_cookie {
        add_cookie(&mut res, &c);
    }
    res
}

async fn api_inner(
    st: &Arc<AppState>,
    parts: &Parts,
    body: Body,
    minted_cookie: &mut Option<String>,
) -> ApiResult<Reply> {
    let segs: Vec<&str> = parts
        .uri
        .path()
        .split('/')
        .filter(|s| !s.is_empty())
        .collect();
    if !method_allowed(&parts.method, &segs) {
        return Err(ApiError::method_not_allowed());
    }
    let mutating = parts.method != Method::GET;
    if !same_site(&parts.headers, mutating, &st.allowed_origins) {
        return Err(ApiError::new(
            403,
            "CROSS_SITE_REJECTED",
            "cross-site request refused",
        ));
    }
    let route = match_route(&parts.method, &segs);
    if route.is_none() && !mutating && st.claims_from(&parts.headers).is_none() {
        // Any GET under /v1 starts the session, even one that ends in 404 (spec 8.1 item 1).
        *minted_cookie = Some(st.mint()?.1);
    }
    let route = route.ok_or_else(|| ApiError::not_found("no such route"))?;
    let claims = if mutating {
        let claims = st
            .claims_from(&parts.headers)
            .ok_or_else(ApiError::unauthenticated)?;
        let presented = parts.headers.get(CSRF_HEADER).and_then(|v| v.to_str().ok());
        if !st.key.csrf_matches(&claims.session_id, presented) {
            return Err(ApiError::new(
                403,
                "CSRF_REJECTED",
                format!("missing or invalid {CSRF_HEADER} header"),
            ));
        }
        claims
    } else if let Some(claims) = st.claims_from(&parts.headers) {
        claims
    } else {
        // Local mode never answers 401 to a read: it starts the session (spec 8.1 item 1).
        let (claims, cookie) = st.mint()?;
        *minted_cookie = Some(cookie);
        claims
    };
    let mut call = Call {
        st: Arc::clone(st),
        headers: parts.headers.clone(),
        query: parts.uri.query().map(str::to_owned),
        claims,
        peer: parts
            .extensions
            .get::<axum::extract::ConnectInfo<std::net::SocketAddr>>()
            .map(|c| c.0),
        body: Some(body),
    };
    routes::dispatch(route, &mut call).await
}
