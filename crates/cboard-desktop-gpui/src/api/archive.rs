//! A project as a file, moved between the server and the disk a piece at a time.

use super::{percent_encode_component, ApiClient, HttpFailure, CSRF_HEADER};
use reqwest::header::{CONTENT_TYPE, COOKIE, ORIGIN};
use serde_json::Value;
use std::{fs::File, io::Write as _, path::Path, time::Duration};

/// A project of some GB takes minutes, not the 10 s of an ordinary request.
const TIMEOUT: Duration = Duration::from_secs(3600);

impl ApiClient {
    /// Writes the export of a project into `out`. For a thread that may wait.
    pub fn export_project_blocking(&self, project_id: &str, out: &mut File) -> Result<(), String> {
        let path = format!(
            "/v1/projects/{}/export",
            percent_encode_component(project_id)
        );
        let url = format!("{}{path}", self.base_url);
        let unreached = |e: reqwest::Error| format!("cannot reach {url}: {e}");
        self.blocking(async {
            self.fetch_session().await?;
            let mut req = self.http.get(&url).timeout(TIMEOUT);
            if let Some(cookie) = self.current_cookie() {
                req = req.header(COOKIE, cookie);
            }
            let mut res = req.send().await.map_err(unreached)?;
            if !res.status().is_success() {
                return Err(HttpFailure::of(res).await.message);
            }
            while let Some(part) = res.chunk().await.map_err(unreached)? {
                out.write_all(&part).map_err(|e| e.to_string())?;
            }
            Ok(())
        })
    }

    /// Sends a `.cboard` file and returns the new project's id and title. For a thread that may
    /// wait.
    pub fn import_project_blocking(&self, file: &Path) -> Result<(String, String), String> {
        let url = format!("{}/v1/projects/import", self.base_url);
        self.blocking(async {
            for attempt in 0..2 {
                let sess = self.fetch_session().await?;
                let body = tokio::fs::File::open(file)
                    .await
                    .map_err(|e| format!("cannot read the file: {e}"))?;
                let res = self
                    .http
                    .post(&url)
                    .timeout(TIMEOUT)
                    .header(ORIGIN, &self.base_url)
                    .header(COOKIE, &sess.cookie_pair)
                    .header(CSRF_HEADER, &sess.csrf_token)
                    .header(CONTENT_TYPE, "application/zip")
                    .body(reqwest::Body::from(body))
                    .send()
                    .await
                    .map_err(|e| format!("cannot reach {url}: {e}"))?;
                if res.status().is_success() {
                    let made: Value = res.json().await.map_err(|e| format!("bad reply: {e}"))?;
                    let text = |key: &str| made[key].as_str().unwrap_or_default().to_owned();
                    return Ok((text("id"), text("title")));
                }
                let failure = HttpFailure::of(res).await;
                let stale = failure.status == Some(401) || failure.code == "CSRF_REJECTED";
                if attempt == 0 && stale {
                    self.clear_auth();
                    continue;
                }
                return Err(failure.message);
            }
            Err("session refresh failed".to_owned())
        })
    }

    fn blocking<T>(
        &self,
        work: impl std::future::Future<Output = Result<T, String>>,
    ) -> Result<T, String> {
        match &self.runtime {
            Some(rt) => rt.block_on(work),
            None => Err("cboard is closing".to_owned()),
        }
    }
}
