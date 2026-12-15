//! What the shell reads from the server, free of the DOM: the scene response rows and the hold
//! that keeps a dropped shape in place until a fetch shows it there.

use cboard_canvas::Aabb;
use serde::Deserialize;
use serde_json::Value;

/// Grid cell of the client index, in world pixels.
pub const CELL: f64 = 256.0;
/// A dropped or resized shape drawn at its new place until a fetch shows it there. Without it the
/// shape snapped back to where it started for one round trip after pointer-up (the index still
/// held the old bounds). `ops` is the exact batch sent, so the reply to that POST (and not to
/// another write in flight) settles it. `after` is the first fetch started after the write was
/// accepted; when it (or a later one) completes, the index is the truth again. A refused write
/// clears it at once.
#[derive(Debug, Clone, PartialEq)]
pub struct Settling {
    pub id: String,
    pub bounds: Aabb,
    pub ops: Value,
    pub after: Option<u64>,
}

impl Settling {
    /// Whether a completed fetch numbered `seq` ends the hold.
    pub fn done(&self, seq: u64) -> bool {
        self.after.is_some_and(|a| seq >= a)
    }

    /// Whether `ops` is the batch this hold waits for.
    pub fn matches(&self, ops: &Value) -> bool {
        self.ops == *ops
    }
}

/// Updates the hold after the reply to `ops`: an accepted write of the held batch waits for the
/// fetch numbered `next_seq`; a refused one drops the hold at once. Other batches change nothing.
pub fn settle_after_write(hold: &mut Option<Settling>, ops: &Value, ok: bool, next_seq: u64) {
    match hold {
        Some(h) if h.matches(ops) && ok => h.after = Some(next_seq),
        Some(h) if h.matches(ops) => *hold = None,
        _ => {}
    }
}

/// Scene writes in send order, one POST in flight at a time. Text edits are positional and chain
/// on the previous edit, so a later batch must never reach the server before an earlier one.
#[derive(Debug, Default)]
pub struct WriteQueue {
    waiting: std::collections::VecDeque<Value>,
    busy: bool,
}

impl WriteQueue {
    /// Queues `ops`; returns it to send now when nothing is in flight.
    pub fn push(&mut self, ops: Value) -> Option<Value> {
        if self.busy {
            self.waiting.push_back(ops);
            None
        } else {
            self.busy = true;
            Some(ops)
        }
    }

    /// The in-flight write got its reply; returns the next batch to send, if any.
    pub fn done(&mut self) -> Option<Value> {
        let next = self.waiting.pop_front();
        self.busy = next.is_some();
        next
    }
}

/// Drags smaller than this (screen pixels) count as clicks.
pub const CLICK_SLOP: f64 = 4.0;

#[derive(Debug, Clone, Deserialize)]
pub struct SceneNode {
    pub id: String,
    pub kind: String,
    #[serde(default)]
    pub parent: Option<String>,
    #[serde(default)]
    pub position: i64,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub text: String,
    #[serde(default)]
    pub meta: Value,
    /// Text rows only: the Loro rich-text delta.
    #[serde(default)]
    pub richtext: Value,
}

#[derive(Debug, Clone, Deserialize)]
pub struct SceneResponse {
    pub nodes: Vec<SceneNode>,
    #[serde(default)]
    pub truncated: bool,
    #[serde(default)]
    pub canvases: Vec<String>,
    /// Root canvases with meta `surface: "design"` (#286), first by position.
    #[serde(default)]
    pub designs: Vec<String>,
    /// The same canvases with their titles, for the Pages list (#315).
    #[serde(default)]
    pub design_pages: Vec<DesignPage>,
}

/// A design canvas as the Pages list shows it.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct DesignPage {
    pub id: String,
    #[serde(default)]
    pub title: String,
}

/// The Canvas scene socket's state as the top bar's pill shows it (#311).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Conn {
    Connecting,
    Live,
    ReadOnly,
    /// Closed; the shell retries every 2 s and stays here while retries fail.
    Reconnecting,
    /// Nothing will retry: no project, no socket, or the session could not load.
    Offline,
}

/// What happened to the Canvas socket or its setup.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConnEvent {
    /// A `ready` or `perm` frame; `edit` is `mode == "edit"`.
    Ready {
        edit: bool,
    },
    Closed,
    /// `WebSocket::new` failed; no retry is scheduled.
    SocketFailed,
    NoProject,
    InitFailed,
    /// The server answered that this project is not there or not allowed (socket closed 4404 or
    /// 4403, or an id that is no UUID): retrying cannot help.
    Refused,
}

impl Conn {
    /// The state after `ev`. Offline is final: nothing reconnects from it.
    pub fn next(self, ev: ConnEvent) -> Conn {
        match (self, ev) {
            (Conn::Offline, _) => Conn::Offline,
            (_, ConnEvent::Ready { edit: true }) => Conn::Live,
            (_, ConnEvent::Ready { edit: false }) => Conn::ReadOnly,
            (_, ConnEvent::Closed) => Conn::Reconnecting,
            (
                _,
                ConnEvent::SocketFailed
                | ConnEvent::NoProject
                | ConnEvent::InitFailed
                | ConnEvent::Refused,
            ) => Conn::Offline,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Conn::Connecting => "Connecting",
            Conn::Live => "Live",
            Conn::ReadOnly => "Read only",
            Conn::Reconnecting => "Reconnecting",
            Conn::Offline => "Offline",
        }
    }

    /// The pill's CSS state class.
    pub fn class(self) -> &'static str {
        match self {
            Conn::Connecting => "connecting",
            Conn::Live => "live",
            Conn::ReadOnly => "read-only",
            Conn::Reconnecting => "reconnecting",
            Conn::Offline => "offline",
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::design::geometry_ops;
    use serde_json::json;

    #[test]
    fn a_held_shape_waits_for_its_own_write_then_a_later_fetch() {
        let bounds = Aabb::from_xywh(400.0, 0.0, 10.0, 10.0);
        let ops = geometry_ops("1@1", &bounds).unwrap();
        let mut s = Settling {
            id: "1@1".into(),
            bounds,
            ops: ops.clone(),
            after: None,
        };
        assert!(s.matches(&ops), "the set_geometry batch it sent");
        assert!(!s.matches(&geometry_ops("1@1", &Aabb::from_xywh(0.0, 0.0, 10.0, 10.0)).unwrap()));
        assert!(!s.matches(&crate::design::delete_ops("1@1")));
        assert!(!s.done(7), "the write is not accepted yet");
        s.after = Some(8);
        assert!(
            !s.done(7),
            "a fetch started before the write may carry the old place"
        );
        assert!(s.done(8) && s.done(9));
    }

    #[test]
    fn the_write_reply_updates_only_its_own_hold() {
        let bounds = Aabb::from_xywh(0.0, 0.0, 10.0, 10.0);
        let ops = geometry_ops("n", &bounds).unwrap();
        let held = || {
            Some(Settling {
                id: "n".into(),
                bounds,
                ops: ops.clone(),
                after: None,
            })
        };
        let mut h = held();
        settle_after_write(&mut h, &ops, true, 5);
        assert_eq!(
            h.as_ref().and_then(|h| h.after),
            Some(5),
            "accepted: wait for fetch 5"
        );
        let mut h = held();
        settle_after_write(&mut h, &ops, false, 5);
        assert!(h.is_none(), "refused: drop the hold");
        let mut h = held();
        settle_after_write(&mut h, &crate::design::delete_ops("x"), false, 5);
        assert_eq!(h, held(), "another batch changes nothing");
        let mut none = None;
        settle_after_write(&mut none, &ops, true, 5);
        assert!(none.is_none());
    }

    #[test]
    fn writes_go_out_one_at_a_time_in_order() {
        let mut q = WriteQueue::default();
        let (a, b, c) = (json!([1]), json!([2]), json!([3]));
        assert_eq!(q.push(a.clone()), Some(a), "idle: send now");
        assert_eq!(q.push(b.clone()), None, "one in flight: wait");
        assert_eq!(q.push(c.clone()), None);
        assert_eq!(q.done(), Some(b));
        assert_eq!(q.done(), Some(c));
        assert_eq!(q.done(), None, "drained");
        let d = json!([4]);
        assert_eq!(q.push(d.clone()), Some(d), "idle again after draining");
        assert_eq!(q.done(), None);
    }

    #[test]
    fn designs_default_to_empty() {
        let r: SceneResponse = serde_json::from_value(serde_json::json!({"nodes": []})).unwrap();
        assert!(r.designs.is_empty() && !r.truncated);
    }

    #[test]
    fn conn_walks_start_close_retry_ready() {
        use ConnEvent::*;
        let mut c = Conn::Connecting;
        let mut seen = vec![c];
        for ev in [Closed, Closed, Closed, Ready { edit: true }] {
            c = c.next(ev);
            seen.push(c);
        }
        assert_eq!(
            seen,
            [
                Conn::Connecting,
                Conn::Reconnecting,
                Conn::Reconnecting,
                Conn::Reconnecting,
                Conn::Live
            ]
        );
        assert_eq!(c.next(Ready { edit: false }), Conn::ReadOnly);
        assert_eq!(
            Conn::ReadOnly.next(Closed).next(Ready { edit: true }),
            Conn::Live
        );
    }

    #[test]
    fn conn_offline_paths_are_final() {
        use ConnEvent::*;
        for ev in [SocketFailed, NoProject, InitFailed, Refused] {
            assert_eq!(Conn::Connecting.next(ev), Conn::Offline);
        }
        assert_eq!(
            Conn::Live.next(Refused).next(Closed),
            Conn::Offline,
            "a refusal is final: no reconnect brings it back"
        );
        assert_eq!(Conn::Reconnecting.next(SocketFailed), Conn::Offline);
        for ev in [Ready { edit: true }, Closed] {
            assert_eq!(Conn::Offline.next(ev), Conn::Offline);
        }
        let classes: Vec<_> = [
            Conn::Connecting,
            Conn::Live,
            Conn::ReadOnly,
            Conn::Reconnecting,
            Conn::Offline,
        ]
        .map(Conn::class)
        .to_vec();
        assert_eq!(
            classes,
            ["connecting", "live", "read-only", "reconnecting", "offline"]
        );
    }
}
