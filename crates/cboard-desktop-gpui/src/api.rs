use crate::{
    model::{ConnState, ProjectEntry},
    scene::SceneResponse,
};
use futures_util::StreamExt;
use reqwest::header::{COOKIE, ORIGIN, SET_COOKIE};
use serde::Deserialize;
use std::sync::{Arc, Mutex};
use tokio::sync::{mpsc, watch, Mutex as AsyncMutex};
use tokio_tungstenite::{
    connect_async,
    tungstenite::{client::IntoClientRequest, Message},
};

#[derive(Debug, Clone)]
pub struct SessionInfo {
    pub principal_id: String,
    pub display_name: String,
    pub cookie_pair: String,
}

#[derive(Debug, Clone)]
pub enum WsEvent {
    Conn(ConnState),
    SceneChanged,
}

#[derive(Debug, Deserialize)]
struct SessionResponse {
    principal_id: String,
    #[serde(default)]
    display_name: String,
}

#[derive(Debug, Deserialize)]
struct ProjectsEnvelope {
    #[serde(default)]
    projects: Vec<ProjectEntry>,
}

#[derive(Debug, Deserialize)]
struct WsFrame {
    #[serde(rename = "type")]
    kind: String,
    #[serde(default)]
    mode: String,
}

pub struct ApiClient {
    base_url: String,
    http: reqwest::Client,
    runtime: Option<tokio::runtime::Runtime>,
    cookie_pair: Arc<Mutex<Option<String>>>,
    auth_lock: Arc<AsyncMutex<()>>,
    ws_cancel: Mutex<Option<watch::Sender<bool>>>,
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
        let http = reqwest::Client::builder()
            .timeout(std::time::Duration::from_secs(10))
            .build()
            .map_err(|e| format!("failed to create HTTP client: {e}"))?;
        Ok(Self {
            base_url,
            http,
            runtime: Some(runtime),
            cookie_pair: Arc::new(Mutex::new(None)),
            auth_lock: Arc::new(AsyncMutex::new(())),
            ws_cancel: Mutex::new(None),
        })
    }

    pub fn base_url(&self) -> &str {
        &self.base_url
    }

    pub fn spawn_future<T, F>(&self, fut: F) -> Option<tokio::task::JoinHandle<T>>
    where
        F: std::future::Future<Output = T> + Send + 'static,
        T: Send + 'static,
    {
        self.runtime.as_ref().map(|rt| rt.spawn(fut))
    }

    pub async fn bootstrap_session(&self) -> Result<SessionInfo, String> {
        let _guard = self.auth_lock.lock().await;
        let (info, _) = fetch_session_cookie(&self.http, &self.base_url, &self.cookie_pair).await?;
        Ok(info)
    }

    async fn ensure_cookie(&self) -> Result<(), String> {
        if self.current_cookie().is_some() {
            return Ok(());
        }
        let _guard = self.auth_lock.lock().await;
        if self.current_cookie().is_some() {
            return Ok(());
        }
        let _ = fetch_session_cookie(&self.http, &self.base_url, &self.cookie_pair).await?;
        Ok(())
    }

    pub async fn fetch_projects(&self) -> Result<Vec<ProjectEntry>, String> {
        self.ensure_cookie().await?;
        let url = format!("{}/v1/graph/projects", self.base_url);
        let mut req = self.http.get(&url);
        if let Some(cookie) = self.current_cookie() {
            req = req.header(COOKIE, cookie);
        }
        let res = req
            .send()
            .await
            .map_err(|e| format!("cannot reach {url}: {e}"))?;
        let status = res.status();
        if !status.is_success() {
            return Err(format!("GET /v1/graph/projects returned {status}"));
        }
        let env: ProjectsEnvelope = res
            .json()
            .await
            .map_err(|e| format!("invalid /v1/graph/projects JSON: {e}"))?;
        Ok(env.projects)
    }

    pub async fn fetch_scene(
        &self,
        project_id: &str,
        root: Option<&str>,
    ) -> Result<SceneResponse, String> {
        self.ensure_cookie().await?;
        let pid = percent_encode_component(project_id);
        let url = match root {
            Some(r) => format!(
                "{}/v1/projects/{pid}/scene?root={}",
                self.base_url,
                percent_encode_component(r)
            ),
            None => format!("{}/v1/projects/{pid}/scene", self.base_url),
        };
        let mut req = self.http.get(&url);
        if let Some(cookie) = self.current_cookie() {
            req = req.header(COOKIE, cookie);
        }
        let res = req
            .send()
            .await
            .map_err(|e| format!("cannot reach {url}: {e}"))?;
        let status = res.status();
        if !status.is_success() {
            return Err(format!(
                "GET /v1/projects/{project_id}/scene returned {status}"
            ));
        }
        res.json::<SceneResponse>()
            .await
            .map_err(|e| format!("invalid scene JSON: {e}"))
    }

    pub fn subscribe_scene_ws(&self, project_id: &str) -> mpsc::UnboundedReceiver<WsEvent> {
        self.stop_scene_ws();
        let (tx, rx) = mpsc::unbounded_channel();
        let (cancel_tx, mut cancel_rx) = watch::channel(false);
        if let Ok(mut guard) = self.ws_cancel.lock() {
            *guard = Some(cancel_tx);
        }

        let base_url = self.base_url.clone();
        let project_id = project_id.to_owned();
        let cookie_store = Arc::clone(&self.cookie_pair);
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
                // Ensure a valid cboard_session cookie exists before upgrading /ws/scene/:id,
                // otherwise launching straight into `--project` races `fetch_projects` and gets 4401.
                let has_cookie = cookie_store.lock().ok().and_then(|g| g.clone()).is_some();
                if !has_cookie {
                    let _guard = auth_lock.lock().await;
                    let still_missing = cookie_store.lock().ok().and_then(|g| g.clone()).is_none();
                    if still_missing {
                        tokio::select! {
                            _ = cancel_rx.changed() => return,
                            _ = fetch_session_cookie(&http, &base_url, &cookie_store) => {}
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
                if let Some(cookie) = cookie_store.lock().ok().and_then(|g| g.clone()) {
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
                if let Ok((stream, _)) = connect_res {
                    let (_, mut read) = stream.split();
                    loop {
                        tokio::select! {
                            _ = cancel_rx.changed() => {
                                return;
                            }
                            msg = read.next() => {
                                match msg {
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
                                                "changed" => {
                                                    let _ = tx.send(WsEvent::SceneChanged);
                                                }
                                                _ => {}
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
                    if let Ok(mut guard) = cookie_store.lock() {
                        *guard = None;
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

    pub fn stop_scene_ws(&self) {
        if let Ok(mut guard) = self.ws_cancel.lock() {
            if let Some(tx) = guard.take() {
                let _ = tx.send(true);
            }
        }
    }

    fn current_cookie(&self) -> Option<String> {
        self.cookie_pair.lock().ok().and_then(|g| g.clone())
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

async fn fetch_session_cookie(
    http: &reqwest::Client,
    base_url: &str,
    cookie_store: &Arc<Mutex<Option<String>>>,
) -> Result<(SessionInfo, Option<String>), String> {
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
        .clone()
        .or_else(|| cookie_store.lock().ok().and_then(|g| g.clone()))
        .unwrap_or_default();
    if !cookie.is_empty() {
        if let Ok(mut guard) = cookie_store.lock() {
            *guard = Some(cookie.clone());
        }
    }
    Ok((
        SessionInfo {
            principal_id: body.principal_id,
            display_name: body.display_name,
            cookie_pair: cookie,
        },
        cookie_pair,
    ))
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

fn percent_encode_component(raw: &str) -> String {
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

#[cfg(test)]
mod tests {
    use super::*;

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
}
