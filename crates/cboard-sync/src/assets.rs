//! Files that a shared scene uses (images, PDFs), kept in step with the scene's relay room.
//!
//! Scene nodes name a file by its SHA-256 in `meta.asset`; the bytes are in `project_assets`. A
//! task beside the room loop uploads the files the relay lacks, announces them, and fetches those
//! this computer lacks. A downloaded file is kept only when its bytes match the hash and are an
//! image or PDF: every room member can upload.

use crate::{
    client::{download_blob, has_blob, upload_blob, TAG_ASSET_NOTIFY},
    hub::SceneHub,
    scene_room::{SceneChangedFn, SceneRoomRecord},
    SyncError,
};
use cboard_core::presence::AssetNotify;
use cboard_storage::Db;
use rusqlite::{params, OptionalExtension};
use sha2::{Digest, Sha256};
use std::{
    collections::{HashMap, HashSet},
    sync::{Arc, Mutex, MutexGuard},
    time::Duration,
};
use tokio::{sync::Notify, time::Instant};

const FIRST_RETRY: Duration = Duration::from_secs(5);
const MAX_RETRY: Duration = Duration::from_secs(300);

/// What makes failed transfers worth another try before their time.
#[derive(Default)]
struct News {
    reconnected: bool,
    /// Files the relay just got.
    announced: HashSet<String>,
}

#[derive(Default)]
struct Signal {
    wake: Notify,
    news: Mutex<News>,
}

/// The running task; it stops when this is dropped.
pub(crate) struct AssetSync {
    signal: Arc<Signal>,
    task: tokio::task::JoinHandle<()>,
}

impl Drop for AssetSync {
    fn drop(&mut self) {
        self.task.abort();
    }
}

impl AssetSync {
    pub(crate) fn spawn(
        db: Arc<Db>,
        hub: Arc<SceneHub>,
        room: SceneRoomRecord,
        on_stored: Option<SceneChangedFn>,
    ) -> Self {
        let signal = Arc::new(Signal::default());
        let mut worker = Worker {
            db,
            hub_id: hub.participant_id(),
            hub,
            http: reqwest::Client::new(),
            room,
            on_stored,
            settled: HashSet::new(),
            retries: Retries::default(),
        };
        let seen = Arc::clone(&signal);
        let task = tokio::spawn(async move {
            loop {
                match worker.retries.next() {
                    Some(at) => tokio::select! {
                        () = seen.wake.notified() => {}
                        () = tokio::time::sleep_until(at) => {}
                    },
                    None => seen.wake.notified().await,
                }
                let news = std::mem::take(&mut *lock(&seen.news));
                worker.retries.apply(news);
                worker.pass().await;
            }
        });
        Self { signal, task }
    }

    /// The scene changed: it may use other files now.
    pub(crate) fn scene_changed(&self) {
        self.signal.wake.notify_one();
    }

    /// The relay is reachable again.
    pub(crate) fn reconnected(&self) {
        lock(&self.signal.news).reconnected = true;
        self.signal.wake.notify_one();
    }

    /// The relay has a new file.
    pub(crate) fn announced(&self, notice: &AssetNotify) {
        let mut news = lock(&self.signal.news);
        // Anyone in the room can announce; more than this is no real batch of files.
        if news.announced.len() < 1_000 {
            news.announced.insert(notice.hash_hex());
        }
        drop(news);
        self.signal.wake.notify_one();
    }
}

fn lock(news: &Mutex<News>) -> MutexGuard<'_, News> {
    news.lock().unwrap_or_else(|p| p.into_inner())
}

/// Files whose transfer failed, and when to try them again.
#[derive(Default)]
struct Retries(HashMap<String, Later>);

struct Later {
    at: Instant,
    wait: Duration,
}

impl Retries {
    fn is_due(&self, hash: &str) -> bool {
        self.0.get(hash).is_none_or(|l| l.at <= Instant::now())
    }

    fn next(&self) -> Option<Instant> {
        self.0.values().map(|l| l.at).min()
    }

    fn failed(&mut self, hash: &str) {
        let wait = self
            .0
            .get(hash)
            .map_or(FIRST_RETRY, |l| (l.wait * 2).min(MAX_RETRY));
        let at = Instant::now() + wait;
        self.0.insert(hash.to_owned(), Later { at, wait });
    }

    fn apply(&mut self, news: News) {
        if news.reconnected {
            self.0.clear();
        }
        for hash in &news.announced {
            self.0.remove(hash);
        }
    }
}

struct Worker {
    db: Arc<Db>,
    hub: Arc<SceneHub>,
    hub_id: u64,
    http: reqwest::Client,
    room: SceneRoomRecord,
    on_stored: Option<SceneChangedFn>,
    /// Files that need no more work in this run: both sides have them, or one will never take them.
    settled: HashSet<String>,
    retries: Retries,
}

impl Worker {
    async fn pass(&mut self) {
        let used = match self.used_files().await {
            Ok(used) => used,
            Err(e) => {
                cboard_core::log_error!(
                    "cboard-sync: cannot list the files of project {}: {e}",
                    self.room.project_id
                );
                return;
            }
        };
        self.retries.0.retain(|hash, _| used.contains_key(hash));
        let mut stored = false;
        for (hash, here) in used {
            if self.settled.contains(&hash) || !self.retries.is_due(&hash) {
                continue;
            }
            let done = if here {
                self.upload(&hash).await
            } else {
                let got = self.download(&hash).await;
                stored |= matches!(got, Ok(true));
                got.map(|_| ())
            };
            match done {
                Ok(()) => {
                    self.retries.0.remove(&hash);
                    self.settled.insert(hash);
                }
                Err(_) => self.retries.failed(&hash),
            }
        }
        if let (true, Some(cb)) = (stored, &self.on_stored) {
            cb(&self.room.project_id);
        }
    }

    /// Runs `f` with the database on a thread that may block.
    async fn blocking<T: Send + 'static>(
        &self,
        f: impl FnOnce(&Db) -> Result<T, SyncError> + Send + 'static,
    ) -> Result<T, SyncError> {
        let db = Arc::clone(&self.db);
        tokio::task::spawn_blocking(move || f(&db))
            .await
            .map_err(|e| SyncError::Protocol(e.to_string()))?
    }

    /// Hashes of the files the scene uses, and whether this computer has them.
    async fn used_files(&self) -> Result<HashMap<String, bool>, SyncError> {
        let project = self.room.project_id.clone();
        self.blocking(move |db| {
            let conn = db.writer();
            let mut stmt = conn.prepare_cached(
                "SELECT DISTINCT lower(json_extract(n.meta, '$.asset')) AS hash,
                        EXISTS (SELECT 1 FROM project_assets a WHERE a.project_id = ?1
                                AND a.sha256 = lower(json_extract(n.meta, '$.asset')))
                   FROM scene_nodes n
                  WHERE n.project_id = ?1 AND n.kind IN ('ImageNode', 'PdfDocument') AND n.valid = 1
                    AND length(hash) = 64 AND hash NOT GLOB '*[^0-9a-f]*'",
            )?;
            let rows = stmt.query_map([project], |r| Ok((r.get(0)?, r.get(1)?)))?;
            Ok(rows.collect::<Result<_, _>>()?)
        })
        .await
    }

    async fn upload(&self, hash: &str) -> Result<(), SyncError> {
        let r = &self.room;
        if has_blob(&self.http, &r.relay_url, &r.room_id, &r.share_token, hash).await? {
            return Ok(());
        }
        let (project, key) = (r.project_id.clone(), hash.to_owned());
        let file = self
            .blocking(move |db| {
                Ok(db
                    .writer()
                    .query_row(
                        "SELECT mime, data FROM project_assets
                         WHERE project_id = ?1 AND sha256 = ?2",
                        params![project, key],
                        |r| Ok((r.get::<_, String>(0)?, r.get::<_, Vec<u8>>(1)?)),
                    )
                    .optional()?)
            })
            .await?;
        let Some((mime, data)) = file else {
            return Ok(());
        };
        let size = data.len() as u64;
        let sent = upload_blob(
            &self.http,
            &r.relay_url,
            &r.room_id,
            &r.share_token,
            hash,
            &mime,
            data,
        )
        .await;
        match sent {
            Err(SyncError::PayloadTooLarge(e)) => {
                cboard_core::log_error!(
                    "cboard-sync: the relay has no room for a file of project {}: {e}",
                    r.project_id
                );
                return Ok(());
            }
            sent => sent?,
        }
        let mut asset_hash = [0u8; 32];
        for (i, byte) in asset_hash.iter_mut().enumerate() {
            *byte = u8::from_str_radix(&hash[2 * i..2 * i + 2], 16)
                .map_err(|e| SyncError::Protocol(e.to_string()))?;
        }
        let notice = AssetNotify {
            asset_hash,
            size,
            mime,
        };
        if let Ok(payload) = notice.encode() {
            let mut frame = vec![TAG_ASSET_NOTIFY];
            frame.extend_from_slice(&payload);
            self.hub.publish(self.hub_id, &frame);
        }
        Ok(())
    }

    /// Fetches a file; false when it came but is not one that a scene may use.
    async fn download(&self, hash: &str) -> Result<bool, SyncError> {
        let r = &self.room;
        let data =
            download_blob(&self.http, &r.relay_url, &r.room_id, &r.share_token, hash).await?;
        let Some((mime, kind)) = check(&data, hash)? else {
            return Ok(false);
        };
        let (project, hash) = (r.project_id.clone(), hash.to_owned());
        self.blocking(move |db| {
            db.write(|c| {
                c.execute(
                    "INSERT OR IGNORE INTO project_assets
                       (project_id, sha256, mime, asset_kind, byte_size, data, created_by, author_kind)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, 'relay', 'human')",
                    params![project, hash, mime, kind, data.len() as i64, data],
                )
            })?;
            Ok(true)
        })
        .await
    }
}

/// The type of a downloaded file; None when it is the right one but nothing a scene may use.
fn check(data: &[u8], hash: &str) -> Result<Option<(&'static str, &'static str)>, SyncError> {
    if format!("{:x}", Sha256::digest(data)) != hash {
        return Err(SyncError::Protocol(format!("file {hash} arrived damaged")));
    }
    Ok(file_type(data))
}

/// The type of a file by its first bytes, as (mime, asset kind).
fn file_type(data: &[u8]) -> Option<(&'static str, &'static str)> {
    Some(match data {
        [0x89, b'P', b'N', b'G', b'\r', b'\n', 0x1a, b'\n', ..] => ("image/png", "image"),
        [0xff, 0xd8, 0xff, ..] => ("image/jpeg", "image"),
        [b'G', b'I', b'F', b'8', ..] => ("image/gif", "image"),
        [b'R', b'I', b'F', b'F', _, _, _, _, b'W', b'E', b'B', b'P', ..] => ("image/webp", "image"),
        [b'%', b'P', b'D', b'F', b'-', ..] => ("application/pdf", "pdf"),
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test(start_paused = true)]
    async fn an_announced_file_is_retried_alone() {
        let mut retries = Retries::default();
        for hash in ["a", "b", "c"] {
            assert!(retries.is_due(hash));
            retries.failed(hash);
            assert!(!retries.is_due(hash));
        }
        retries.apply(News {
            reconnected: false,
            announced: HashSet::from(["b".to_owned()]),
        });
        assert_eq!(
            ["a", "b", "c"].map(|h| retries.is_due(h)),
            [false, true, false]
        );
        retries.apply(News {
            reconnected: true,
            announced: HashSet::new(),
        });
        assert_eq!(["a", "b", "c"].map(|h| retries.is_due(h)), [true; 3]);
    }

    #[tokio::test(start_paused = true)]
    async fn a_file_that_keeps_failing_is_asked_for_less_and_less() {
        let mut retries = Retries::default();
        let mut waits = Vec::new();
        for _ in 0..9 {
            retries.failed("a");
            let start = Instant::now();
            tokio::time::sleep_until(retries.next().unwrap()).await;
            assert!(retries.is_due("a"));
            waits.push(start.elapsed().as_secs());
        }
        assert_eq!(waits, [5, 10, 20, 40, 80, 160, 300, 300, 300]);
    }

    #[test]
    fn a_page_of_a_proxy_is_damage_and_not_a_file_to_give_up_on() {
        let png = b"\x89PNG\r\n\x1a\n".to_vec();
        let page = b"<html>please sign in</html>".to_vec();
        let hash = |d: &[u8]| format!("{:x}", Sha256::digest(d));
        assert!(matches!(
            check(&png, &hash(&png)),
            Ok(Some(("image/png", "image")))
        ));
        assert!(matches!(check(&page, &hash(&page)), Ok(None)));
        assert!(check(&page, &hash(&png)).is_err());
    }
}
