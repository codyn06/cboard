use crate::presence::TAG_EPHEMERAL;
use crate::{
    model::{ConnState, ProjectEntry},
    scene::{DesignPage, SceneOpsReply, SceneResponse},
};
use cboard_core::presence::Ephemeral;
use futures_util::{SinkExt, StreamExt};
use reqwest::header::{COOKIE, ORIGIN, SET_COOKIE};
use reqwest::Method;
use serde::Deserialize;
use serde_json::{json, Value};
use std::{
    net::{IpAddr, Ipv4Addr},
    sync::{
        atomic::{AtomicUsize, Ordering},
        Arc, Mutex,
    },
};
use tokio::sync::{mpsc, watch, Mutex as AsyncMutex};
use tokio_tungstenite::{
    connect_async,
    tungstenite::{client::IntoClientRequest, Message},
};

mod archive;
#[cfg(test)]
pub(crate) mod faults;

const CSRF_HEADER: &str = "x-cboard-csrf";

#[derive(Debug, Clone)]
pub struct SessionInfo {
    pub principal_id: String,
    pub display_name: String,
    pub cookie_pair: String,
    pub csrf_token: String,
}

#[derive(Debug, Clone)]
pub enum WsEvent {
    Conn(ConnState),
    /// With the scene's number at send time, when the server gives one (#453).
    SceneChanged(Option<u64>),
    GraphChanged,
    /// Someone else's cursor, selection or view.
    Presence(Ephemeral),
}

#[derive(Debug, Deserialize)]
struct SessionResponse {
    principal_id: String,
    #[serde(default)]
    display_name: String,
    #[serde(default)]
    csrf_token: String,
}

/// The reply of `scene/pages`.
#[derive(Deserialize)]
struct PageLists {
    canvases: Vec<String>,
    designs: Vec<String>,
    design_pages: Vec<DesignPage>,
}

#[derive(Debug, Deserialize)]
struct ProjectsEnvelope {
    #[serde(default)]
    projects: Vec<ProjectEntry>,
}

#[derive(Debug, Deserialize)]
struct MembersEnvelope {
    #[serde(default)]
    your_role: Option<String>,
    #[serde(default)]
    members: Vec<Member>,
}

/// The relay sharing of a project (`GET /v1/projects/{id}/sync`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
pub struct SyncInfo {
    #[serde(default)]
    pub synced: bool,
    #[serde(default)]
    pub relay_url: Option<String>,
    #[serde(default)]
    pub invite_uri: Option<String>,
    #[serde(default)]
    pub room_id: Option<String>,
    #[serde(default)]
    pub updated_at: Option<String>,
    #[serde(default)]
    pub warning: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
pub struct RevokeReply {
    #[serde(default)]
    pub ok: bool,
    #[serde(default)]
    pub project_id: String,
    #[serde(default)]
    pub revoked: bool,
    #[serde(default)]
    pub remote_revoked: bool,
    #[serde(default)]
    pub warning: Option<String>,
}

/// One person with access to a project (`GET /v1/projects/{id}/members`).
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Member {
    #[serde(default)]
    pub user_id: String,
    #[serde(default)]
    pub role: String,
    #[serde(default)]
    pub email: Option<String>,
    #[serde(default)]
    pub display_name: Option<String>,
}

impl Member {
    /// Name to show: display name, else email, else the user id.
    pub fn label(&self) -> &str {
        [self.display_name.as_deref(), self.email.as_deref()]
            .into_iter()
            .flatten()
            .map(str::trim)
            .find(|s| !s.is_empty())
            .unwrap_or(&self.user_id)
    }
}

#[derive(Debug, Deserialize)]
struct WorkspaceEnvelope {
    #[serde(default)]
    root: Option<String>,
}

#[derive(Debug, Deserialize)]
struct CreateProjectReply {
    id: String,
    title: String,
    visibility: String,
}

#[derive(Debug, Deserialize)]
struct RenameProjectReply {
    title: String,
}

#[derive(Debug, Deserialize)]
struct WsFrame {
    #[serde(rename = "type")]
    kind: String,
    #[serde(default)]
    mode: String,
    #[serde(default)]
    revision: Option<u64>,
}

#[derive(Clone, Default)]
struct AuthState {
    cookie_pair: Option<String>,
    session: Option<SessionInfo>,
}

/// How many [`ApiClient::spawn_write`] jobs are running, and how many did not succeed.
#[derive(Default)]
struct WriteTally {
    in_flight: AtomicUsize,
    failed: AtomicUsize,
}

/// One running write. Dropped without `saved` (an error, a panic, a cancelled job) it is a failure.
struct OpenWrite {
    tally: Arc<WriteTally>,
    saved: bool,
}

impl Drop for OpenWrite {
    fn drop(&mut self) {
        if !self.saved {
            self.tally.failed.fetch_add(1, Ordering::SeqCst);
        }
        self.tally.in_flight.fetch_sub(1, Ordering::SeqCst);
    }
}

pub struct ApiClient {
    writes: Arc<WriteTally>,
    base_url: String,
    http: reqwest::Client,
    runtime: Option<tokio::runtime::Runtime>,
    auth: Arc<Mutex<AuthState>>,
    auth_lock: Arc<AsyncMutex<()>>,
    ws_cancel: Mutex<Option<watch::Sender<bool>>>,
    /// Presence frames on their way out of the open scene socket.
    ws_out: Mutex<Option<mpsc::Sender<Vec<u8>>>>,
}

impl ApiClient {
    pub fn new(base_url: impl Into<String>) -> Result<Self, String> {
        let base_url = base_url.into().trim_end_matches('/').to_owned();
        if base_url.is_empty() {
            return Err("server URL must not be empty".to_owned());
        }
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .thread_name("cboard-gpui-net")
            .build()
            .map_err(|e| format!("failed to start network runtime: {e}"))?;
        Self::on_runtime(base_url, runtime)
    }

    /// A client whose requests are never sent or answered, for tests of what the app shows
    /// meanwhile. Nothing drives its runtime, so no second thread can wake a task of the test: a
    /// refused connection does that at a random moment, and GPUI fails the test for it.
    #[cfg(any(test, feature = "test-seams"))]
    pub fn unanswered() -> Self {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .build()
            .expect("runtime");
        Self::on_runtime("http://127.0.0.1:1".to_owned(), runtime).expect("client")
    }

    fn on_runtime(base_url: String, runtime: tokio::runtime::Runtime) -> Result<Self, String> {
        let http = reqwest::Client::builder()
            .timeout(std::time::Duration::from_secs(10))
            .build()
            .map_err(|e| format!("failed to create HTTP client: {e}"))?;
        Ok(Self {
            writes: Arc::default(),
            base_url,
            http,
            runtime: Some(runtime),
            auth: Arc::new(Mutex::new(AuthState::default())),
            auth_lock: Arc::new(AsyncMutex::new(())),
            ws_cancel: Mutex::new(None),
            ws_out: Mutex::new(None),
        })
    }

    pub fn spawn_future<T, F>(&self, fut: F) -> Option<tokio::task::JoinHandle<T>>
    where
        F: std::future::Future<Output = T> + Send + 'static,
        T: Send + 'static,
    {
        self.runtime.as_ref().map(|rt| rt.spawn(fut))
    }

    /// Runs a write of the user's work. It counts as in flight from this call until it is answered,
    /// so closing the window can wait for it.
    pub fn spawn_write<T, F>(&self, fut: F) -> Option<tokio::task::JoinHandle<Result<T, String>>>
    where
        F: std::future::Future<Output = Result<T, String>> + Send + 'static,
        T: Send + 'static,
    {
        self.writes.in_flight.fetch_add(1, Ordering::SeqCst);
        let open = OpenWrite {
            tally: Arc::clone(&self.writes),
            saved: false,
        };
        self.spawn_future(async move {
            // Takes the whole guard: using only its field would leave it behind, dropped at once.
            let mut open = open;
            let result = fut.await;
            open.saved = result.is_ok();
            result
        })
    }

    pub fn writes_in_flight(&self) -> usize {
        self.writes.in_flight.load(Ordering::SeqCst)
    }

    /// Writes that failed since this client was made.
    pub fn failed_writes(&self) -> usize {
        self.writes.failed.load(Ordering::SeqCst)
    }

    pub async fn fetch_health(&self) -> Result<bool, String> {
        let url = format!("{}/healthz", self.base_url);
        let res = self
            .http
            .get(&url)
            .send()
            .await
            .map_err(|e| format!("cannot reach {url}: {e}"))?;
        Ok(res.status().is_success())
    }

    pub async fn fetch_session(&self) -> Result<SessionInfo, String> {
        if let Some(info) = self.current_session() {
            return Ok(info);
        }
        let _guard = self.auth_lock.lock().await;
        if let Some(info) = self.current_session() {
            return Ok(info);
        }
        fetch_session_cookie(&self.http, &self.base_url, &self.auth).await
    }

    fn clear_auth(&self) {
        if let Ok(mut guard) = self.auth.lock() {
            *guard = AuthState::default();
        }
    }

    fn current_cookie(&self) -> Option<String> {
        self.auth.lock().ok().and_then(|g| g.cookie_pair.clone())
    }

    fn current_session(&self) -> Option<SessionInfo> {
        self.auth.lock().ok().and_then(|g| g.session.clone())
    }

    pub(crate) async fn send_get<T: serde::de::DeserializeOwned>(
        &self,
        path: &str,
    ) -> Result<T, String> {
        self.get_response(path).await.map_err(|e| e.message)
    }

    pub(crate) async fn get_response<T: serde::de::DeserializeOwned>(
        &self,
        path: &str,
    ) -> Result<T, ReadError> {
        self.fetch_session().await.map_err(ReadError::temporary)?;
        let url = format!("{}{path}", self.base_url);
        let mut req = self.http.get(&url);
        if let Some(cookie) = self.current_cookie() {
            req = req.header(COOKIE, cookie);
        }
        let res = req
            .send()
            .await
            .map_err(|e| ReadError::temporary(format!("cannot reach {url}: {e}")))?;
        let status = res.status();
        if !status.is_success() {
            let msg = read_error_message(res, status).await;
            return Err(ReadError {
                message: format!("GET {path} failed: {msg}"),
                transient: status.is_server_error(),
            });
        }
        res.json::<T>()
            .await
            .map_err(|e| ReadError::temporary(format!("invalid {path} JSON: {e}")))
    }

    async fn send_mutating_json(
        &self,
        method: Method,
        path: &str,
        body: Option<Value>,
    ) -> Result<Value, String> {
        self.send_mutating_json_with_timeout(method, path, body, None)
            .await
    }

    async fn send_mutating_json_with_timeout(
        &self,
        method: Method,
        path: &str,
        body: Option<Value>,
        timeout: Option<std::time::Duration>,
    ) -> Result<Value, String> {
        self.send_mutating(method, path, body, timeout, None)
            .await
            .map_err(|e| e.message)
    }

    async fn send_mutating(
        &self,
        method: Method,
        path: &str,
        body: Option<Value>,
        timeout: Option<std::time::Duration>,
        key: Option<&str>,
    ) -> Result<Value, WriteError> {
        for attempt in 0..2 {
            let sess = self.fetch_session().await?;
            let url = format!("{}{path}", self.base_url);
            let mut req = self
                .http
                .request(method.clone(), &url)
                .header(ORIGIN, &self.base_url);
            if let Some(t) = timeout {
                req = req.timeout(t);
            }
            if !sess.cookie_pair.is_empty() {
                req = req.header(COOKIE, &sess.cookie_pair);
            }
            if !sess.csrf_token.is_empty() {
                req = req.header(CSRF_HEADER, &sess.csrf_token);
            }
            if let Some(key) = key {
                req = req.header("idempotency-key", key);
            }
            if let Some(ref payload) = body {
                req = req.json(payload);
            }
            let res = req
                .send()
                .await
                .map_err(|e| format!("cannot reach {url}: {e}"))?;
            let status = res.status();
            if status.is_success() {
                return res
                    .json::<Value>()
                    .await
                    .map_err(|e| format!("invalid {path} response JSON: {e}").into());
            }
            let refused = |message| WriteError {
                message,
                status: Some(status.as_u16()),
            };
            if attempt == 0 && matches!(status.as_u16(), 401 | 403) {
                let text = res.text().await.unwrap_or_default();
                let is_csrf_or_auth = status.as_u16() == 401
                    || text.contains("CSRF_REJECTED")
                    || text.contains("UNAUTHENTICATED");
                if is_csrf_or_auth {
                    self.clear_auth();
                    continue;
                }
                return Err(refused(extract_error_from_text(status, &text)));
            }
            return Err(refused(read_error_message(res, status).await));
        }
        Err("session refresh failed".to_owned().into())
    }

    pub async fn fetch_projects(&self) -> Result<Vec<ProjectEntry>, String> {
        let env: ProjectsEnvelope = self
            .send_get("/v1/graph/projects?include_metrics=true")
            .await?;
        Ok(env.projects)
    }

    pub async fn fetch_project_role(&self, project_id: &str) -> Result<Option<String>, String> {
        let pid = percent_encode_component(project_id);
        let env: MembersEnvelope = self
            .send_get(&format!("/v1/projects/{pid}/members"))
            .await?;
        Ok(env.your_role)
    }

    /// The caller's role and everyone with access.
    pub async fn fetch_members(
        &self,
        project_id: &str,
    ) -> Result<(Option<String>, Vec<Member>), String> {
        let pid = percent_encode_component(project_id);
        let env: MembersEnvelope = self
            .send_get(&format!("/v1/projects/{pid}/members"))
            .await?;
        Ok((env.your_role, env.members))
    }

    /// `GET /v1/projects/{id}/sync`: whether the project is shared through a relay.
    pub async fn fetch_sync_status(&self, project_id: &str) -> Result<SyncInfo, String> {
        let pid = percent_encode_component(project_id);
        self.send_get(&format!("/v1/projects/{pid}/sync")).await
    }

    pub async fn share_project_relay(
        &self,
        project_id: &str,
        relay_url: &str,
        admin_key: Option<&str>,
    ) -> Result<SyncInfo, String> {
        let pid = percent_encode_component(project_id);
        let mut body = serde_json::Map::new();
        body.insert("relay_url".into(), json!(relay_url.trim()));
        if let Some(key) = admin_key.map(str::trim).filter(|s| !s.is_empty()) {
            body.insert("admin_key".into(), json!(key));
        }
        let reply = self
            .send_mutating_json_with_timeout(
                Method::POST,
                &format!("/v1/projects/{pid}/sync/share"),
                Some(Value::Object(body)),
                Some(std::time::Duration::from_secs(60)),
            )
            .await?;
        serde_json::from_value(reply).map_err(|e| format!("invalid sync share reply: {e}"))
    }

    pub async fn revoke_project_relay(&self, project_id: &str) -> Result<RevokeReply, String> {
        let pid = percent_encode_component(project_id);
        let reply = self
            .send_mutating_json_with_timeout(
                Method::DELETE,
                &format!("/v1/projects/{pid}/sync"),
                None,
                Some(std::time::Duration::from_secs(15)),
            )
            .await?;
        serde_json::from_value(reply).map_err(|e| format!("invalid sync revoke reply: {e}"))
    }

    pub async fn regenerate_project_relay(
        &self,
        project_id: &str,
        relay_url: Option<&str>,
        admin_key: Option<&str>,
    ) -> Result<SyncInfo, String> {
        let pid = percent_encode_component(project_id);
        let mut body = serde_json::Map::new();
        if let Some(url) = relay_url.map(str::trim).filter(|s| !s.is_empty()) {
            body.insert("relay_url".into(), json!(url));
        }
        if let Some(key) = admin_key.map(str::trim).filter(|s| !s.is_empty()) {
            body.insert("admin_key".into(), json!(key));
        }
        let reply = self
            .send_mutating_json_with_timeout(
                Method::POST,
                &format!("/v1/projects/{pid}/sync/regenerate"),
                Some(Value::Object(body)),
                Some(std::time::Duration::from_secs(60)),
            )
            .await?;
        serde_json::from_value(reply).map_err(|e| format!("invalid sync regenerate reply: {e}"))
    }

    pub async fn join_project_relay(&self, invite_uri: &str) -> Result<String, String> {
        let reply = self
            .send_mutating_json_with_timeout(
                Method::POST,
                "/v1/sync/join",
                Some(json!({ "invite_uri": invite_uri.trim() })),
                Some(std::time::Duration::from_secs(60)),
            )
            .await?;
        reply
            .get("project_id")
            .and_then(Value::as_str)
            .map(str::to_owned)
            .ok_or_else(|| "missing project_id in sync join reply".to_owned())
    }

    /// `POST /v1/projects/{id}/visibility`; returns the stored visibility.
    pub async fn set_project_visibility(
        &self,
        project_id: &str,
        visibility: &str,
    ) -> Result<String, String> {
        let pid = percent_encode_component(project_id);
        let reply = self
            .send_mutating_json(
                Method::POST,
                &format!("/v1/projects/{pid}/visibility"),
                Some(json!({ "visibility": visibility })),
            )
            .await?;
        Ok(reply
            .get("visibility")
            .and_then(Value::as_str)
            .unwrap_or(visibility)
            .to_owned())
    }

    pub async fn set_active_project(&self, project_id: Option<&str>) -> Result<(), String> {
        let body = json!({ "project_id": project_id });
        self.send_mutating_json(Method::POST, "/v1/session/active-project", Some(body))
            .await?;
        Ok(())
    }

    pub async fn create_project(
        &self,
        title: &str,
        visibility: &str,
    ) -> Result<ProjectEntry, String> {
        let reply_val = self
            .send_mutating_json(
                Method::POST,
                "/v1/projects",
                Some(json!({ "title": title.trim(), "visibility": visibility })),
            )
            .await?;
        let created: CreateProjectReply = serde_json::from_value(reply_val)
            .map_err(|e| format!("invalid create project reply: {e}"))?;
        let owner_id = self
            .current_session()
            .map(|s| s.principal_id)
            .unwrap_or_default();
        Ok(ProjectEntry {
            id: created.id,
            title: created.title,
            visibility: created.visibility,
            owner_id,
            archived: false,
            ..ProjectEntry::default()
        })
    }

    pub async fn rename_project(&self, project_id: &str, title: &str) -> Result<String, String> {
        let pid = percent_encode_component(project_id);
        let reply_val = self
            .send_mutating_json(
                Method::POST,
                &format!("/v1/projects/{pid}/rename"),
                Some(json!({ "title": title.trim() })),
            )
            .await?;
        let reply: RenameProjectReply = serde_json::from_value(reply_val)
            .map_err(|e| format!("invalid rename project reply: {e}"))?;
        Ok(reply.title)
    }

    pub async fn archive_project(&self, project_id: &str) -> Result<(), String> {
        let pid = percent_encode_component(project_id);
        self.send_mutating_json(
            Method::POST,
            &format!("/v1/projects/{pid}/archive"),
            Some(json!({})),
        )
        .await?;
        Ok(())
    }

    pub async fn restore_project(&self, project_id: &str) -> Result<(), String> {
        let pid = percent_encode_component(project_id);
        self.send_mutating_json(
            Method::POST,
            &format!("/v1/projects/{pid}/restore"),
            Some(json!({})),
        )
        .await?;
        Ok(())
    }

    pub async fn delete_project(&self, project_id: &str, confirm_name: &str) -> Result<(), String> {
        let pid = percent_encode_component(project_id);
        self.send_mutating_json(
            Method::DELETE,
            &format!("/v1/projects/{pid}"),
            Some(json!({ "confirmName": confirm_name })),
        )
        .await?;
        Ok(())
    }

    /// Graph nodes matching `text` for the `[[` picker, as (id, title, type), through the graph
    /// query route the web notes use.
    pub(crate) async fn search_graph_nodes(
        &self,
        project: &str,
        text: &str,
    ) -> Result<Vec<(String, String, String)>, String> {
        let url = cboard_notes::notes::picker_url(&percent_encode_component(project), text);
        let reply: serde_json::Value = self.send_get(&url).await?;
        Ok(cboard_notes::notes::picker_rows(&reply))
    }

    /// How many graph nodes point at each workspace file: nodes whose repo provenance names it, or
    /// whose import key is `doc:<path>#…`. The server has no filter by path, so this reads the
    /// non-code layers page by page (bounded) through the existing query route.
    pub(crate) async fn fetch_pointer_counts(
        &self,
        project: &str,
    ) -> Result<(std::collections::HashMap<String, usize>, bool), String> {
        const PAGE: usize = 300;
        const MAX_PAGES: usize = 12;
        let mut acc = std::collections::HashMap::new();
        let mut cursor = String::new();
        // Whether the read stopped at the page limit with nodes left unread.
        let mut partial = false;
        for page in 0..MAX_PAGES {
            let reply: serde_json::Value = self
                .send_get(&format!(
                    "/v1/graph/projects/{}/query?limit={PAGE}&layers=planning,research,handoff,whiteboard{cursor}",
                    percent_encode_component(project)
                ))
                .await?;
            crate::repo_md::add_pointers(&reply, &mut acc);
            match reply["nextCursor"].as_str().filter(|c| !c.is_empty()) {
                Some(next) => {
                    partial = page + 1 == MAX_PAGES;
                    cursor = format!("&cursor={}", percent_encode_component(next));
                }
                None => break,
            }
        }
        Ok((
            acc.into_iter().map(|(k, v)| (k, v.len())).collect(),
            partial,
        ))
    }

    pub(crate) async fn fetch_workspace_docs(
        &self,
        project: &str,
    ) -> Result<crate::docs_view::Listing, ReadError> {
        let pid = percent_encode_component(project);
        self.get_response(&format!("/v1/projects/{pid}/workspace/docs"))
            .await
    }

    pub(crate) async fn fetch_workspace_file(
        &self,
        project: &str,
        path: &str,
    ) -> Result<(String, String), ReadError> {
        #[derive(Deserialize)]
        struct FileReply {
            text: String,
            #[serde(default)]
            sha256: String,
        }
        let pid = percent_encode_component(project);
        let path = percent_encode_component(path);
        let reply: FileReply = self
            .get_response(&format!("/v1/projects/{pid}/workspace/file?path={path}"))
            .await?;
        Ok((reply.text, reply.sha256))
    }

    pub async fn fetch_workspace_root(&self, project_id: &str) -> Result<Option<String>, String> {
        let pid = percent_encode_component(project_id);
        let env: WorkspaceEnvelope = self
            .send_get(&format!("/v1/projects/{pid}/workspace"))
            .await?;
        Ok(env.root)
    }

    pub async fn set_workspace_root(&self, project_id: &str, root: &str) -> Result<String, String> {
        let pid = percent_encode_component(project_id);
        let reply_val = self
            .send_mutating_json(
                Method::PUT,
                &format!("/v1/projects/{pid}/workspace"),
                Some(json!({ "root": root.trim() })),
            )
            .await?;
        let env: WorkspaceEnvelope = serde_json::from_value(reply_val)
            .map_err(|e| format!("invalid workspace reply: {e}"))?;
        env.root
            .ok_or_else(|| "server did not return workspace root".to_owned())
    }

    pub async fn clear_workspace_root(&self, project_id: &str) -> Result<(), String> {
        let pid = percent_encode_component(project_id);
        self.send_mutating_json(
            Method::DELETE,
            &format!("/v1/projects/{pid}/workspace"),
            None,
        )
        .await?;
        Ok(())
    }

    pub async fn fetch_scene(
        &self,
        project_id: &str,
        root: Option<&str>,
    ) -> Result<SceneResponse, String> {
        self.send_get(&scene_read_path(project_id, root)).await
    }

    /// What the canvas shows when a project opens: the page `wanted`, else the first design page,
    /// else the first canvas, and which one that was. `None` and no rows without a canvas.
    ///
    /// INV: never reads rows of a page or notebook that is not shown (mains and what they sit in
    /// excepted); `designs`, `canvases` and `design_pages` are always complete.
    pub async fn fetch_open_scene(
        &self,
        project_id: &str,
        wanted: Option<&str>,
    ) -> Result<(Option<String>, SceneResponse), String> {
        let pid = percent_encode_component(project_id);
        let pages: PageLists = self
            .send_get(&format!("/v1/projects/{pid}/scene/pages"))
            .await?;
        let lists = SceneResponse {
            canvases: pages.canvases,
            designs: pages.designs,
            design_pages: pages.design_pages,
            ..Default::default()
        };
        let pick = |lists: &SceneResponse| {
            wanted
                .filter(|id| lists.designs.iter().chain(&lists.canvases).any(|p| p == id))
                .map(str::to_owned)
                .or_else(|| lists.designs.first().cloned())
                .or_else(|| lists.canvases.first().cloned())
        };
        let Some(mut root) = pick(&lists) else {
            return Ok((None, lists));
        };
        let mut resp = self.fetch_scene(project_id, Some(&root)).await?;
        // The page was deleted between the two reads: pick once more from the newer lists.
        if !resp
            .designs
            .iter()
            .chain(&resp.canvases)
            .any(|p| *p == root)
        {
            let Some(next) = pick(&resp) else {
                resp.nodes.clear();
                return Ok((None, resp));
            };
            root = next;
            resp = self.fetch_scene(project_id, Some(&root)).await?;
        }
        Ok((Some(root), resp))
    }

    /// The Notebooks surface's scene read: the same endpoint as [`Self::fetch_scene`], parsed
    /// into `cboard_notes`' row type, which keeps each text row's `richtext` delta.
    pub async fn fetch_notes_scene(
        &self,
        project_id: &str,
        root: Option<&str>,
    ) -> Result<cboard_notes::model::SceneResponse, String> {
        self.send_get(&scene_read_path(project_id, root)).await
    }

    /// What the notebook list is made of, without the project's content; see
    /// `cboard_notes::notes::notebooks`.
    pub async fn fetch_notebook_list(
        &self,
        project_id: &str,
    ) -> Result<cboard_notes::model::SceneResponse, String> {
        let pid = percent_encode_component(project_id);
        self.send_get(&format!("/v1/projects/{pid}/scene/notebooks"))
            .await
    }

    pub async fn write_scene_ops(
        &self,
        project_id: &str,
        ops: Value,
    ) -> Result<SceneOpsReply, String> {
        let pid = percent_encode_component(project_id);
        let reply_val = self
            .send_mutating_json(
                Method::POST,
                &format!("/v1/projects/{pid}/scene/ops"),
                Some(ops),
            )
            .await?;
        serde_json::from_value(reply_val).map_err(|e| format!("invalid scene ops reply: {e}"))
    }

    /// Like [`Self::write_scene_ops`], but a repeat with the same `key` (a UUID) and the same `ops`
    /// is stored once. A server that was started again, or one older than the key, stores the
    /// repeat as a new write.
    pub(crate) async fn write_scene_ops_once(
        &self,
        project_id: &str,
        ops: &Value,
        key: &str,
    ) -> Result<SceneOpsReply, WriteError> {
        let pid = percent_encode_component(project_id);
        let path = format!("/v1/projects/{pid}/scene/ops");
        let reply = self
            .send_mutating(Method::POST, &path, Some(ops.clone()), None, Some(key))
            .await?;
        serde_json::from_value(reply).map_err(|e| format!("invalid scene ops reply: {e}").into())
    }

    pub fn subscribe_scene_ws(&self, project_id: &str) -> mpsc::UnboundedReceiver<WsEvent> {
        self.stop_scene_ws();
        let (tx, rx) = mpsc::unbounded_channel();
        let (cancel_tx, mut cancel_rx) = watch::channel(false);
        if let Ok(mut guard) = self.ws_cancel.lock() {
            *guard = Some(cancel_tx);
        }
        // Presence is worthless late, so little is held and the rest is dropped.
        let (out_tx, mut out_rx) = mpsc::channel::<Vec<u8>>(16);
        if let Ok(mut guard) = self.ws_out.lock() {
            *guard = Some(out_tx);
        }

        let base_url = self.base_url.clone();
        let project_id = project_id.to_owned();
        let auth_store = Arc::clone(&self.auth);
        let auth_lock = Arc::clone(&self.auth_lock);
        let http = self.http.clone();

        let Some(rt) = self.runtime.as_ref() else {
            return rx;
        };
        rt.spawn(async move {
            let mut retried_unauth = false;
            loop {
                if *cancel_rx.borrow() {
                    break;
                }
                let has_cookie = auth_store
                    .lock()
                    .ok()
                    .and_then(|g| g.cookie_pair.clone())
                    .is_some();
                if !has_cookie {
                    let _guard = auth_lock.lock().await;
                    let still_missing = auth_store
                        .lock()
                        .ok()
                        .and_then(|g| g.cookie_pair.clone())
                        .is_none();
                    if still_missing {
                        tokio::select! {
                            _ = cancel_rx.changed() => return,
                            _ = fetch_session_cookie(&http, &base_url, &auth_store) => {}
                        }
                    }
                }
                let ws_url = match ws_url_for(&base_url, &project_id) {
                    Ok(u) => u,
                    Err(_) => {
                        let _ = tx.send(WsEvent::Conn(ConnState::Offline));
                        break;
                    }
                };
                let mut req = match ws_url.into_client_request() {
                    Ok(r) => r,
                    Err(_) => {
                        let _ = tx.send(WsEvent::Conn(ConnState::Offline));
                        break;
                    }
                };
                if let Ok(origin_val) = base_url.parse() {
                    req.headers_mut().insert(ORIGIN, origin_val);
                }
                if let Some(cookie) = auth_store.lock().ok().and_then(|g| g.cookie_pair.clone()) {
                    if let Ok(val) = cookie.parse() {
                        req.headers_mut().insert(COOKIE, val);
                    }
                }

                let mut fatal = false;
                let mut refresh_cookie = false;
                let connect_res = tokio::select! {
                    _ = cancel_rx.changed() => return,
                    res = connect_async(req) => res,
                };
                if let Ok((mut stream, _)) = connect_res {
                    while out_rx.try_recv().is_ok() {}
                    loop {
                        tokio::select! {
                            _ = cancel_rx.changed() => {
                                return;
                            }
                            Some(frame) = out_rx.recv() => {
                                if stream.send(Message::Binary(frame.into())).await.is_err() {
                                    break;
                                }
                            }
                            msg = stream.next() => {
                                match msg {
                                    Some(Ok(Message::Ping(payload))) => {
                                        if stream.send(Message::Pong(payload)).await.is_err() {
                                            break;
                                        }
                                    }
                                    Some(Ok(Message::Text(text))) => {
                                        if let Ok(frame) = serde_json::from_str::<WsFrame>(&text) {
                                            match frame.kind.as_str() {
                                                "ready" | "perm" => {
                                                    retried_unauth = false;
                                                    let state = if frame.mode == "edit" {
                                                        ConnState::Live
                                                    } else {
                                                        ConnState::ReadOnly
                                                    };
                                                    let _ = tx.send(WsEvent::Conn(state));
                                                }
                                                "graph_changed" => {
                                                    let _ = tx.send(WsEvent::GraphChanged);
                                                }
                                                "changed" => {
                                                    let _ = tx.send(WsEvent::SceneChanged(frame.revision));
                                                }
                                                _ => {}
                                            }
                                        }
                                    }
                                    Some(Ok(Message::Binary(frame))) => {
                                        if let Some((&TAG_EPHEMERAL, payload)) = frame.split_first() {
                                            if let Ok(msg) = Ephemeral::decode(payload) {
                                                let _ = tx.send(WsEvent::Presence(msg));
                                            }
                                        }
                                    }
                                    Some(Ok(Message::Close(frame))) => {
                                        if let Some(cf) = frame {
                                            let code: u16 = cf.code.into();
                                            if code == 4401 && !retried_unauth {
                                                retried_unauth = true;
                                                refresh_cookie = true;
                                            } else if matches!(code, 4401 | 4403 | 4404) {
                                                fatal = true;
                                            }
                                        }
                                        break;
                                    }
                                    Some(Ok(_)) => {}
                                    Some(Err(_)) | None => break,
                                }
                            }
                        }
                    }
                }

                if refresh_cookie {
                    let _ = tx.send(WsEvent::Conn(ConnState::Reconnecting));
                    if let Ok(mut guard) = auth_store.lock() {
                        *guard = AuthState::default();
                    }
                    continue;
                }
                if fatal {
                    let _ = tx.send(WsEvent::Conn(ConnState::Offline));
                    break;
                }
                let _ = tx.send(WsEvent::Conn(ConnState::Reconnecting));
                tokio::select! {
                    _ = cancel_rx.changed() => break,
                    _ = tokio::time::sleep(std::time::Duration::from_secs(2)) => {}
                }
            }
        });

        rx
    }

    /// Sends a binary frame on the open scene socket, if it has room.
    pub fn send_scene_frame(&self, frame: Vec<u8>) {
        if let Ok(guard) = self.ws_out.lock() {
            if let Some(tx) = guard.as_ref() {
                let _ = tx.try_send(frame);
            }
        }
    }

    pub fn stop_scene_ws(&self) {
        if let Ok(mut guard) = self.ws_cancel.lock() {
            if let Some(tx) = guard.take() {
                let _ = tx.send(true);
            }
        }
    }
}

impl Drop for ApiClient {
    fn drop(&mut self) {
        self.stop_scene_ws();
        // `shutdown_background` never blocks, so dropping the last `Arc<ApiClient>`
        // from an in-flight Tokio worker thread cannot panic.
        if let Some(rt) = self.runtime.take() {
            rt.shutdown_background();
        }
    }
}

async fn read_error_message(res: reqwest::Response, status: reqwest::StatusCode) -> String {
    let text = res.text().await.unwrap_or_default();
    extract_error_from_text(status, &text)
}

fn extract_error_from_text(status: reqwest::StatusCode, text: &str) -> String {
    if let Ok(v) = serde_json::from_str::<Value>(text) {
        if let Some(msg) = v["error"]["message"].as_str() {
            if !msg.trim().is_empty() {
                return msg.to_owned();
            }
        }
        if let Some(code) = v["error"]["code"].as_str() {
            return format!("{code} ({status})");
        }
    }
    if text.trim().is_empty() {
        format!("HTTP {status}")
    } else {
        format!("HTTP {status}: {}", text.trim())
    }
}

async fn fetch_session_cookie(
    http: &reqwest::Client,
    base_url: &str,
    auth_store: &Arc<Mutex<AuthState>>,
) -> Result<SessionInfo, String> {
    let url = format!("{base_url}/v1/session");
    let res = http
        .get(&url)
        .send()
        .await
        .map_err(|e| format!("cannot reach {url}: {e}"))?;
    let status = res.status();
    let cookie_pair = extract_session_cookie(res.headers());
    if !status.is_success() {
        return Err(format!("GET /v1/session returned {status}"));
    }
    let body: SessionResponse = res
        .json()
        .await
        .map_err(|e| format!("invalid /v1/session JSON: {e}"))?;
    let cookie = cookie_pair
        .or_else(|| auth_store.lock().ok().and_then(|g| g.cookie_pair.clone()))
        .unwrap_or_default();
    let info = SessionInfo {
        principal_id: body.principal_id,
        display_name: body.display_name,
        cookie_pair: cookie.clone(),
        csrf_token: body.csrf_token,
    };
    if let Ok(mut guard) = auth_store.lock() {
        if !cookie.is_empty() {
            guard.cookie_pair = Some(cookie);
        }
        guard.session = Some(info.clone());
    }
    Ok(info)
}

fn extract_session_cookie(headers: &reqwest::header::HeaderMap) -> Option<String> {
    for val in headers.get_all(SET_COOKIE) {
        if let Ok(raw) = val.to_str() {
            let pair = raw.split(';').next().map(str::trim).unwrap_or_default();
            if pair.starts_with("cboard_session=") {
                return Some(pair.to_owned());
            }
        }
    }
    None
}

fn scene_read_path(project_id: &str, root: Option<&str>) -> String {
    let pid = percent_encode_component(project_id);
    match root {
        Some(r) => format!(
            "/v1/projects/{pid}/scene?root={}",
            percent_encode_component(r)
        ),
        None => format!("/v1/projects/{pid}/scene"),
    }
}

pub(crate) fn percent_encode_component(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for b in raw.as_bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~' | b'@') {
            out.push(*b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

pub fn ws_url_for(base_url: &str, project_id: &str) -> Result<String, String> {
    let trimmed = base_url.trim().trim_end_matches('/');
    let pid = percent_encode_component(project_id);
    if let Some(rest) = trimmed.strip_prefix("http://") {
        Ok(format!("ws://{rest}/ws/scene/{pid}"))
    } else if let Some(rest) = trimmed.strip_prefix("https://") {
        Ok(format!("wss://{rest}/ws/scene/{pid}"))
    } else {
        Err(format!("unsupported server URL scheme: {base_url}"))
    }
}

pub fn is_loopback_base_url(base_url: &str) -> bool {
    let after_scheme = base_url
        .trim()
        .strip_prefix("http://")
        .or_else(|| base_url.trim().strip_prefix("https://"))
        .unwrap_or(base_url.trim());
    let authority = after_scheme.split('/').next().unwrap_or("");
    let host = if let Some(rest) = authority.strip_prefix('[') {
        rest.split(']').next().unwrap_or("")
    } else if authority.matches(':').count() == 1 {
        authority.split(':').next().unwrap_or("")
    } else {
        authority
    };
    host.eq_ignore_ascii_case("localhost")
        || host.parse::<Ipv4Addr>().is_ok_and(|a| a.is_loopback())
        || host.parse::<IpAddr>().is_ok_and(|a| a.is_loopback())
}

/// Why a write was not confirmed.
#[derive(Debug)]
pub(crate) struct WriteError {
    pub message: String,
    /// The status of the server's answer, if one came.
    status: Option<u16>,
}

impl WriteError {
    /// Whether the server surely did not store the write. If `sent_before`, that takes an answer
    /// about the operations themselves, which are the same each time: a 403 or 404 comes before the
    /// server looks for the key.
    pub fn refused(&self, sent_before: bool) -> bool {
        match self.status {
            Some(400 | 413) => true,
            Some(408) => false,
            Some(s) => !sent_before && (400..500).contains(&s),
            None => false,
        }
    }
}

impl From<String> for WriteError {
    fn from(message: String) -> Self {
        Self {
            message,
            status: None,
        }
    }
}

#[derive(Debug)]
pub(crate) struct ReadError {
    pub message: String,
    pub transient: bool,
}
impl ReadError {
    pub fn invalid(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
            transient: false,
        }
    }

    pub fn temporary(message: String) -> Self {
        Self {
            message,
            transient: true,
        }
    }
}
pub(crate) struct AbortOnDrop(pub tokio::task::AbortHandle);
impl Drop for AbortOnDrop {
    fn drop(&mut self) {
        self.0.abort();
    }
}

/// Why a file transfer was refused: the HTTP status and the server's error code and message.
/// `status` is None when the server could not be reached.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct HttpFailure {
    pub status: Option<u16>,
    pub code: String,
    pub message: String,
}

impl HttpFailure {
    fn unreached(message: String) -> Self {
        Self {
            message,
            ..Self::default()
        }
    }

    async fn of(res: reqwest::Response) -> Self {
        let status = res.status();
        let text = res.text().await.unwrap_or_default();
        let code = serde_json::from_str::<Value>(&text)
            .ok()
            .and_then(|v| v["error"]["code"].as_str().map(str::to_owned))
            .unwrap_or_default();
        Self {
            status: Some(status.as_u16()),
            code,
            message: extract_error_from_text(status, &text),
        }
    }
}

/// A file can take longer than the 10 s of an ordinary request: the server parses or renders it.
const FILE_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(60);

/// Stored files and images: raw bytes rather than JSON.
impl ApiClient {
    /// `GET path` as bytes, such as a rendered page or an image named by its hash.
    pub async fn fetch_bytes(&self, path: &str) -> Result<Vec<u8>, HttpFailure> {
        self.fetch_session().await.map_err(HttpFailure::unreached)?;
        let url = format!("{}{path}", self.base_url);
        let mut req = self.http.get(&url).timeout(FILE_TIMEOUT);
        if let Some(cookie) = self.current_cookie() {
            req = req.header(COOKIE, cookie);
        }
        let unreached = |e| HttpFailure::unreached(format!("cannot reach {url}: {e}"));
        let res = req.send().await.map_err(unreached)?;
        if !res.status().is_success() {
            return Err(HttpFailure::of(res).await);
        }
        res.bytes().await.map(|b| b.to_vec()).map_err(unreached)
    }

    /// [`Self::fetch_bytes`] for a thread that may wait, such as an export's.
    pub fn fetch_bytes_blocking(&self, path: &str) -> Result<Vec<u8>, HttpFailure> {
        match &self.runtime {
            Some(rt) => rt.block_on(self.fetch_bytes(path)),
            None => Err(HttpFailure::unreached("cboard is closing".to_owned())),
        }
    }

    /// `POST path` with a file as the body. A stale session is renewed once.
    pub async fn upload(
        &self,
        path: &str,
        content_type: &str,
        data: Vec<u8>,
    ) -> Result<Value, HttpFailure> {
        let data = std::sync::Arc::new(data);
        for attempt in 0..2 {
            let sess = self.fetch_session().await.map_err(HttpFailure::unreached)?;
            let url = format!("{}{path}", self.base_url);
            let res = self
                .http
                .post(&url)
                .timeout(FILE_TIMEOUT)
                .header(ORIGIN, &self.base_url)
                .header(COOKIE, &sess.cookie_pair)
                .header(CSRF_HEADER, &sess.csrf_token)
                .header(reqwest::header::CONTENT_TYPE, content_type)
                .body(data.to_vec())
                .send()
                .await
                .map_err(|e| HttpFailure::unreached(format!("cannot reach {url}: {e}")))?;
            if res.status().is_success() {
                return res
                    .json()
                    .await
                    .map_err(|e| HttpFailure::unreached(format!("invalid {path} JSON: {e}")));
            }
            let failure = HttpFailure::of(res).await;
            let stale = failure.status == Some(401) || failure.code == "CSRF_REJECTED";
            if attempt == 0 && stale {
                self.clear_auth();
                continue;
            }
            return Err(failure);
        }
        Err(HttpFailure::unreached("session refresh failed".into()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_clear_refusal_means_a_write_was_not_stored() {
        let refused = |status, sent_before| {
            let message = String::new();
            WriteError { message, status }.refused(sent_before)
        };
        for status in [400, 403, 404, 409, 413] {
            assert!(refused(Some(status), false), "{status}");
            let about_the_ops = matches!(status, 400 | 413);
            assert_eq!(refused(Some(status), true), about_the_ops, "{status}");
        }
        for status in [None, Some(408), Some(500), Some(503)] {
            assert!(!refused(status, false) && !refused(status, true));
        }
    }

    #[test]
    fn converts_http_and_https_to_ws_urls() {
        assert_eq!(
            ws_url_for("http://127.0.0.1:3847/", "abc-123").unwrap(),
            "ws://127.0.0.1:3847/ws/scene/abc-123"
        );
        assert_eq!(
            ws_url_for("https://cboard.example.com", "abc-123").unwrap(),
            "wss://cboard.example.com/ws/scene/abc-123"
        );
        assert!(ws_url_for("ftp://127.0.0.1", "abc").is_err());
    }

    #[test]
    fn detects_loopback_base_urls() {
        assert!(is_loopback_base_url("http://127.0.0.1:3847"));
        assert!(is_loopback_base_url("http://localhost:5393/"));
        assert!(is_loopback_base_url("http://[::1]:3847"));
        assert!(!is_loopback_base_url("https://cboard.example.com"));
        assert!(!is_loopback_base_url("http://192.168.1.10:3847"));
    }
}
