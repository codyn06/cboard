//! The replies of recent scene writes that carried an `Idempotency-Key`, so a client that lost an
//! answer can send the write again without storing it twice.
//!
//! Kept in memory only: after a restart, a repeated write is a new one.

use cboard_core::time::Timestamp;
use serde_json::Value;
use std::sync::{Arc, Mutex};

const MAX_REPLIES: usize = 256;
const KEEP_MS: i64 = 15 * 60 * 1000;

/// Whose write it is: a key means nothing to another project or caller.
#[derive(Clone, PartialEq, Eq)]
pub struct Key {
    pub project: String,
    pub caller: String,
    pub key: String,
}

pub struct Stored {
    pub at: Timestamp,
    /// SHA-256 of the operations.
    pub ops: [u8; 32],
    pub reply: Value,
}

/// Locked while the write runs. Empty when nothing was stored under the key.
type Slot = Arc<tokio::sync::Mutex<Option<Stored>>>;

#[derive(Default)]
pub struct Replies(Mutex<Vec<(Key, Slot)>>);

impl Replies {
    /// The slot of `key`. A slot that a request still holds is never dropped, or a repeat would run
    /// beside the write it repeats.
    pub fn slot(&self, key: Key, now: Timestamp) -> Slot {
        let mut all = self.0.lock().unwrap_or_else(|p| p.into_inner());
        all.retain_mut(|(_, slot)| match Arc::get_mut(slot) {
            Some(idle) => idle
                .get_mut()
                .as_ref()
                .is_some_and(|s| now.unix_ms() - s.at.unix_ms() < KEEP_MS),
            None => true,
        });
        if let Some((_, slot)) = all.iter().find(|(k, _)| *k == key) {
            return Arc::clone(slot);
        }
        while all.len() >= MAX_REPLIES {
            let Some(oldest) = all.iter().position(|(_, s)| Arc::strong_count(s) == 1) else {
                break;
            };
            all.remove(oldest);
        }
        let slot = Slot::default();
        all.push((key, Arc::clone(&slot)));
        slot
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(project: &str, caller: &str, key: usize) -> Key {
        Key {
            project: project.into(),
            caller: caller.into(),
            key: key.to_string(),
        }
    }

    fn at(ms: i64) -> Timestamp {
        Timestamp::from_unix_ms(ms)
    }

    fn remember(replies: &Replies, key: Key, ms: i64) {
        *replies.slot(key, at(ms)).try_lock().unwrap() = Some(Stored {
            at: at(ms),
            ops: [0; 32],
            reply: Value::Null,
        });
    }

    fn known(replies: &Replies, key: Key, ms: i64) -> bool {
        let slot = replies.slot(key, at(ms));
        let known = slot.try_lock().unwrap().is_some();
        known
    }

    #[test]
    fn a_key_belongs_to_one_project_and_one_caller() {
        let replies = Replies::default();
        remember(&replies, key("p", "a", 1), 0);
        assert!(known(&replies, key("p", "a", 1), 0));
        assert!(!known(&replies, key("p", "b", 1), 0));
        assert!(!known(&replies, key("q", "a", 1), 0));
    }

    #[test]
    fn replies_are_dropped_by_age_and_by_number() {
        let replies = Replies::default();
        remember(&replies, key("p", "a", 0), 0);
        assert!(known(&replies, key("p", "a", 0), KEEP_MS - 1));
        assert!(!known(&replies, key("p", "a", 0), KEEP_MS));

        let running = replies.slot(key("p", "a", 0), at(0));
        for i in 1..=MAX_REPLIES + 10 {
            remember(&replies, key("p", "a", i), 0);
        }
        assert_eq!(replies.0.lock().unwrap().len(), MAX_REPLIES);
        assert!(known(&replies, key("p", "a", MAX_REPLIES + 10), 0));
        assert!(!known(&replies, key("p", "a", 1), 0), "the oldest went");
        let same = replies.slot(key("p", "a", 0), at(0));
        assert!(Arc::ptr_eq(&running, &same), "a running write stays");
    }
}
