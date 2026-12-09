//! Per-project fan-out of ephemeral scene frames (presence, live strokes, asset notifications)
//! between local scene clients and the project's relay room loop. Frames are validated, never
//! persisted, and dropped for receivers that fall behind.

use crate::client::{TAG_ASSET_NOTIFY, TAG_EPHEMERAL};
use cboard_core::presence::{AssetNotify, Ephemeral};
use std::{
    collections::HashMap,
    sync::{
        atomic::{AtomicU64, Ordering},
        Arc, Mutex,
    },
};
use tokio::sync::broadcast;

/// Same cap as `cboard_relay::MAX_EPHEMERAL_BYTES` (payload bytes, tag excluded).
pub const MAX_EPHEMERAL_BYTES: usize = 64 * 1024;
/// Frames buffered per receiver; a receiver further behind loses the oldest ones.
pub const HUB_CAPACITY: usize = 256;

/// One validated frame (`[tag][payload]`) and the hub participant that published it.
#[derive(Debug, Clone)]
pub struct HubFrame {
    pub from: u64,
    pub bytes: Arc<[u8]>,
}

pub struct SceneHub {
    tx: broadcast::Sender<HubFrame>,
    next_id: AtomicU64,
}

impl SceneHub {
    fn new() -> Self {
        Self {
            tx: broadcast::channel(HUB_CAPACITY).0,
            next_id: AtomicU64::new(1),
        }
    }

    /// A fresh participant id; skip received frames whose `from` equals it to avoid echoes.
    pub fn participant_id(&self) -> u64 {
        self.next_id.fetch_add(1, Ordering::Relaxed)
    }

    pub fn subscribe(&self) -> broadcast::Receiver<HubFrame> {
        self.tx.subscribe()
    }

    /// Broadcasts `frame` when it is a well-formed ephemeral or asset-notify frame. Returns
    /// whether it was accepted; malformed or oversized frames are dropped.
    pub fn publish(&self, from: u64, frame: &[u8]) -> bool {
        if !valid_frame(frame) {
            return false;
        }
        // No receivers is not an error: nobody is listening right now.
        let _ = self.tx.send(HubFrame {
            from,
            bytes: Arc::from(frame),
        });
        true
    }
}

fn valid_frame(frame: &[u8]) -> bool {
    let Some((&tag, payload)) = frame.split_first() else {
        return false;
    };
    if payload.is_empty() || payload.len() > MAX_EPHEMERAL_BYTES {
        return false;
    }
    match tag {
        TAG_EPHEMERAL => Ephemeral::decode(payload).is_ok(),
        TAG_ASSET_NOTIFY => AssetNotify::decode(payload).is_ok(),
        _ => false,
    }
}

/// The hubs of all projects, created on first use.
#[derive(Default)]
pub struct SceneHubs {
    hubs: Mutex<HashMap<String, Arc<SceneHub>>>,
}

impl SceneHubs {
    pub fn get(&self, project: &str) -> Arc<SceneHub> {
        let mut hubs = self.hubs.lock().unwrap_or_else(|p| p.into_inner());
        Arc::clone(
            hubs.entry(project.to_ascii_lowercase())
                .or_insert_with(|| Arc::new(SceneHub::new())),
        )
    }
}
