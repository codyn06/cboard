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
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    },
    time::Duration,
};
use tokio::{sync::Notify, time::Instant};

const FIRST_RETRY: Duration = Duration::from_secs(5);
const MAX_RETRY: Duration = Duration::from_secs(300);

#[derive(Default)]
struct Signal {
    wake: Notify,
    retry_now: AtomicBool,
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
            // Bounds a stalled transfer without limiting how long a large file may take.
            http: reqwest::Client::builder()
                .connect_timeout(Duration::from_secs(10))
                .read_timeout(Duration::from_secs(60))
                .build()
                .unwrap_or_default(),
            room,
            on_stored,
            settled: HashSet::new(),
            later: HashMap::new(),
        };
        let seen = Arc::clone(&signal);
        let task = tokio::spawn(async move {
            loop {
                match worker.later.values().map(|l| l.at).min() {
                    Some(at) => tokio::select! {
                        () = seen.wake.notified() => {}
                        () = tokio::time::sleep_until(at) => {}
                    },
                    None => seen.wake.notified().await,
                }
                if seen.retry_now.swap(false, Ordering::AcqRel) {
                    worker.later.clear();
                }
                worker.pass().await;
            }
        });
        Self { signal, task }
    }

    /// The scene changed: it may use other files now.
    pub(crate) fn scene_changed(&self) {
        self.signal.wake.notify_one();
    }

    /// The relay is reachable again or has a new file: failed transfers are worth another try.
    pub(crate) fn relay_changed(&self) {
        self.signal.retry_now.store(true, Ordering::Release);
        self.signal.wake.notify_one();
    }
}

struct Later {
    at: Instant,
    wait: Duration,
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
    later: HashMap<String, Later>,
}

impl Worker {
    async fn pass(&mut self) {
        let used = match self.used_files().await {
            Ok(used) => used,
            Err(e) => {
                eprintln!(
                    "cboard-sync: cannot list the files of project {}: {e}",
                    self.room.project_id
                );
                return;
            }
        };
        self.later.retain(|hash, _| used.contains_key(hash));
        let mut stored = false;
        for (hash, here) in used {
            if self.settled.contains(&hash)
                || self.later.get(&hash).is_some_and(|l| l.at > Instant::now())
            {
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
                    self.settled.insert(hash.clone());
                    self.later.remove(&hash);
                }
                Err(_) => {
                    let wait = self
                        .later
                        .get(&hash)
                        .map_or(FIRST_RETRY, |l| (l.wait * 2).min(MAX_RETRY));
                    let at = Instant::now() + wait;
                    self.later.insert(hash, Later { at, wait });
                }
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
                eprintln!(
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
        let Some((mime, kind)) = file_type(&data) else {
            return Ok(false);
        };
        if format!("{:x}", Sha256::digest(&data)) != hash {
            return Err(SyncError::Protocol(format!("file {hash} arrived damaged")));
        }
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
