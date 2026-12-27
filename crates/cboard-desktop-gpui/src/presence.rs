//! Who else is in a shared project, and what this app tells them. No UI: time is passed in.

use cboard_core::presence::{CursorState, Ephemeral, SelectionState, ViewState};
use cboard_core::presence::{MAX_ID_BYTES, MAX_SELECTION_IDS};
use std::collections::{BTreeMap, HashMap};
use std::time::{Duration, Instant};

/// Same byte as `cboard_relay::TAG_EPHEMERAL`: the first byte of a presence frame.
pub const TAG_EPHEMERAL: u8 = 0x03;
/// How often changes are sent. At most three frames a tick, well under the socket's 120 a second.
pub const TICK: Duration = Duration::from_millis(50);
pub const HEARTBEAT: Duration = Duration::from_secs(2);
/// A peer not heard from for this long is gone.
pub const EXPIRE_AFTER: Duration = Duration::from_secs(6);
/// People tracked at once; later ones are not shown.
pub const MAX_PEERS: usize = 32;
/// Scene coordinates further out than this are not believed.
const MAX_COORD: f32 = 1e7;

/// Fill colours as `(light theme, dark theme)`. Light fills carry white text, dark ones near black.
pub const COLORS: [(u32, u32); 8] = [
    (0x1d4ed8, 0x60a5fa),
    (0xc2410c, 0xfb923c),
    (0x15803d, 0x4ade80),
    (0x7e22ce, 0xc084fc),
    (0xb91c1c, 0xf87171),
    (0x0f766e, 0x2dd4bf),
    (0xbe185d, 0xf472b6),
    (0x854d0e, 0xfacc15),
];

/// The first two letters of each are different from every other's.
pub const ANIMALS: [&str; 32] = [
    "Alpaca", "Badger", "Beaver", "Camel", "Cougar", "Dolphin", "Eagle", "Falcon", "Ferret",
    "Gecko", "Giraffe", "Heron", "Ibex", "Jaguar", "Koala", "Lemur", "Lynx", "Manatee", "Moose",
    "Narwhal", "Ocelot", "Otter", "Owl", "Panda", "Puffin", "Quokka", "Rabbit", "Seal", "Tapir",
    "Toucan", "Walrus", "Yak",
];

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Identity {
    pub name: String,
    /// Two letters of the animal, and the number when two people share it.
    pub initials: String,
    /// Index into [`COLORS`].
    pub color: usize,
}

/// Names and colours for everyone present, this app included. The result depends only on the set
/// of peer ids, so every computer in the project works out the same one.
pub fn identities(peers: &[u64]) -> HashMap<u64, Identity> {
    let mut peers = peers.to_vec();
    peers.sort_unstable();
    peers.dedup();
    let mut taken = [false; COLORS.len()];
    let mut namesakes = [0u32; ANIMALS.len()];
    peers
        .into_iter()
        .map(|peer| {
            let hash = mix(peer);
            let which = (hash % ANIMALS.len() as u64) as usize;
            let animal = ANIMALS[which];
            namesakes[which] += 1;
            let number = match namesakes[which] {
                1 => String::new(),
                n => n.to_string(),
            };
            let preferred = ((hash >> 32) % COLORS.len() as u64) as usize;
            // The next free colour, or the preferred one again when all are in use.
            let color = (0..COLORS.len())
                .map(|step| (preferred + step) % COLORS.len())
                .find(|&c| !taken[c])
                .unwrap_or(preferred);
            taken[color] = true;
            let name = if number.is_empty() {
                format!("Anonymous {animal}")
            } else {
                format!("Anonymous {animal} {number}")
            };
            let initials = format!("{}{number}", &animal[..2]);
            (
                peer,
                Identity {
                    name,
                    initials,
                    color,
                },
            )
        })
        .collect()
}

/// SplitMix64. Fixed here because every version of the app must give a peer the same name.
fn mix(x: u64) -> u64 {
    let mut z = x.wrapping_add(0x9E37_79B9_7F4A_7C15);
    z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    z ^ (z >> 31)
}

#[derive(Debug, Clone, Default)]
pub struct Peer {
    pub view: Option<ViewState>,
    pub cursor: Option<(f32, f32)>,
    pub selection: Vec<String>,
    last_seen: Option<Instant>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Applied {
    Ignored,
    /// Nothing to draw differently.
    Same,
    Changed,
    /// Someone not seen before.
    Joined,
}

#[derive(Debug)]
pub struct Roster {
    me: u64,
    peers: BTreeMap<u64, Peer>,
}

impl Roster {
    pub fn new(me: u64) -> Self {
        Self {
            me,
            peers: BTreeMap::new(),
        }
    }

    pub fn me(&self) -> u64 {
        self.me
    }

    pub fn peers(&self) -> &BTreeMap<u64, Peer> {
        &self.peers
    }

    pub fn clear(&mut self) {
        self.peers.clear();
    }

    pub fn identities(&self) -> HashMap<u64, Identity> {
        let mut ids: Vec<u64> = self.peers.keys().copied().collect();
        ids.push(self.me);
        identities(&ids)
    }

    /// Takes in a message from someone else. Their text is never shown, and their numbers are
    /// only kept when they can be drawn.
    pub fn apply(&mut self, msg: Ephemeral, now: Instant) -> Applied {
        let drawable = |v: f32| v.is_finite() && v.abs() <= MAX_COORD;
        let (peer, ok) = match &msg {
            Ephemeral::Cursor(c) => (c.peer, drawable(c.x) && drawable(c.y)),
            Ephemeral::View(v) => (
                v.peer,
                drawable(v.x) && drawable(v.y) && drawable(v.zoom) && v.zoom > 0.0,
            ),
            Ephemeral::Selection(s) => (s.peer, true),
            Ephemeral::LiveStroke(l) => (l.peer, true),
        };
        let joined = !self.peers.contains_key(&peer);
        if !ok || peer == self.me || (joined && self.peers.len() >= MAX_PEERS) {
            return Applied::Ignored;
        }
        let p = self.peers.entry(peer).or_default();
        p.last_seen = Some(now);
        let changed = match msg {
            Ephemeral::Cursor(c) => p.cursor.replace((c.x, c.y)) != Some((c.x, c.y)),
            Ephemeral::Selection(s) => {
                let changed = p.selection != s.node_ids;
                p.selection = s.node_ids;
                changed
            }
            Ephemeral::View(v) => {
                let changed = p.view.as_ref() != Some(&v);
                // A cursor left over from another page would point at nothing.
                if p.view.as_ref().is_some_and(|old| old.page_id != v.page_id) {
                    p.cursor = None;
                }
                p.view = Some(v);
                changed
            }
            Ephemeral::LiveStroke(_) => false,
        };
        match (joined, changed) {
            (true, _) => Applied::Joined,
            (false, true) => Applied::Changed,
            (false, false) => Applied::Same,
        }
    }

    /// Whether following `peer` leads back to this app, directly or through others. Everyone in
    /// such a circle would keep passing on the view of the one before.
    pub fn leads_back(&self, peer: u64) -> bool {
        let mut at = peer;
        for _ in 0..=MAX_PEERS {
            let next = self.peers.get(&at).and_then(|p| p.view.as_ref());
            match next.map_or(0, |v| v.following) {
                0 => return false,
                next if next == self.me => return true,
                next => at = next,
            }
        }
        false
    }

    /// Drops the peers gone quiet. True when any was dropped.
    pub fn expire(&mut self, now: Instant) -> bool {
        let before = self.peers.len();
        self.peers.retain(|_, p| {
            p.last_seen
                .is_some_and(|seen| now.saturating_duration_since(seen) < EXPIRE_AFTER)
        });
        self.peers.len() != before
    }
}

/// What this app is showing now.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Local {
    /// Empty when not on a canvas page.
    pub page_id: String,
    pub center: (f32, f32),
    pub zoom: f32,
    pub cursor: Option<(f32, f32)>,
    pub selection: Vec<String>,
    /// The peer this app follows, or 0.
    pub following: u64,
}

/// Remembers what was last sent, so only changes go out.
#[derive(Debug, Default)]
pub struct Outbox {
    view: Option<(ViewState, Instant)>,
    cursor: Option<(f32, f32)>,
    selection: Vec<String>,
    resend: bool,
}

impl Outbox {
    /// Send everything again at the next tick: someone new is here.
    pub fn resend(&mut self) {
        self.resend = true;
    }

    /// The messages due at this tick.
    pub fn due(&mut self, me: u64, local: &Local, now: Instant) -> Vec<Ephemeral> {
        let resend = std::mem::take(&mut self.resend);
        let mut out = Vec::new();
        let view = ViewState {
            peer: me,
            page_id: local.page_id.clone(),
            x: local.center.0,
            y: local.center.1,
            zoom: local.zoom,
            following: local.following,
        };
        let stale = self.view.as_ref().is_none_or(|(sent, at)| {
            *sent != view || now.saturating_duration_since(*at) >= HEARTBEAT
        });
        if resend || stale {
            self.view = Some((view.clone(), now));
            out.push(Ephemeral::View(view));
        }
        if let Some((x, y)) = local.cursor {
            if resend || self.cursor != local.cursor {
                self.cursor = local.cursor;
                out.push(Ephemeral::Cursor(CursorState {
                    peer: me,
                    x,
                    y,
                    node_id: None,
                }));
            }
        }
        let selection: Vec<String> = local
            .selection
            .iter()
            .filter(|id| id.len() <= MAX_ID_BYTES)
            .take(MAX_SELECTION_IDS)
            .cloned()
            .collect();
        if self.selection != selection || (resend && !selection.is_empty()) {
            self.selection = selection.clone();
            out.push(Ephemeral::Selection(SelectionState {
                peer: me,
                node_ids: selection,
            }));
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn view(peer: u64, page: &str) -> Ephemeral {
        Ephemeral::View(ViewState {
            peer,
            page_id: page.into(),
            x: 0.0,
            y: 0.0,
            zoom: 1.0,
            following: 0,
        })
    }

    fn cursor(peer: u64, x: f32) -> Ephemeral {
        Ephemeral::Cursor(CursorState {
            peer,
            x,
            y: 0.0,
            node_id: None,
        })
    }

    /// Two peer ids that hash to the same animal.
    fn namesakes() -> (u64, u64) {
        let first = identities(&[1])[&1].name.clone();
        let other = (2..10_000u64)
            .find(|&p| identities(&[p])[&p].name == first)
            .unwrap();
        (1, other)
    }

    #[test]
    fn a_name_is_the_same_on_every_computer_and_says_nothing_but_an_animal() {
        let a = identities(&[7, 8, 9]);
        let b = identities(&[9, 7, 8]);
        assert_eq!(a, b);
        for id in a.values() {
            let animal = id.name.strip_prefix("Anonymous ").unwrap();
            assert!(ANIMALS.contains(&animal), "{}", id.name);
            assert!(animal.starts_with(&id.initials));
            assert!(id.color < COLORS.len());
        }
        // Pinned: another build of the app must agree.
        let one = &identities(&[1])[&1];
        assert_eq!((one.name.as_str(), one.color), ("Anonymous Badger", 4));
    }

    #[test]
    fn namesakes_are_numbered_by_peer_id_on_every_computer() {
        let (low, high) = namesakes();
        let base = identities(&[low])[&low].name.clone();
        let both = identities(&[high, low]);
        assert_eq!(both[&low].name, base);
        assert_eq!(both[&high].name, format!("{base} 2"));
        assert!(both[&high].initials.ends_with('2'));
    }

    #[test]
    fn people_present_together_get_different_colours_while_there_are_enough() {
        let peers: Vec<u64> = (1..=COLORS.len() as u64).collect();
        let ids = identities(&peers);
        let mut colors: Vec<usize> = ids.values().map(|i| i.color).collect();
        colors.sort_unstable();
        assert_eq!(colors, (0..COLORS.len()).collect::<Vec<_>>());
    }

    #[test]
    fn initials_tell_every_animal_apart() {
        let mut two: Vec<&str> = ANIMALS.iter().map(|a| &a[..2]).collect();
        two.sort_unstable();
        two.dedup();
        assert_eq!(two.len(), ANIMALS.len());
    }

    fn luminance(rgb: u32) -> f64 {
        let lin = |shift: u32| {
            let c = f64::from((rgb >> shift) & 0xff) / 255.0;
            if c <= 0.04045 {
                c / 12.92
            } else {
                ((c + 0.055) / 1.055).powf(2.4)
            }
        };
        0.2126 * lin(16) + 0.7152 * lin(8) + 0.0722 * lin(0)
    }

    fn contrast(a: u32, b: u32) -> f64 {
        let (a, b) = (luminance(a), luminance(b));
        (a.max(b) + 0.05) / (a.min(b) + 0.05)
    }

    #[test]
    fn every_colour_is_readable_in_both_themes() {
        for (light, dark) in COLORS {
            // Text on the fill, then the fill against that theme's canvas.
            assert!(contrast(light, 0xffffff) >= 4.5, "{light:06x}");
            assert!(contrast(light, 0xf1f5f9) >= 3.0, "{light:06x}");
            assert!(contrast(dark, 0x111114) >= 4.5, "{dark:06x}");
            assert!(contrast(dark, 0x1a1a1e) >= 3.0, "{dark:06x}");
        }
    }

    #[test]
    fn peers_join_change_and_expire() {
        let start = Instant::now();
        let mut r = Roster::new(100);
        assert_eq!(r.apply(view(1, "p"), start), Applied::Joined);
        assert_eq!(r.apply(view(1, "p"), start), Applied::Same);
        assert_eq!(r.apply(cursor(1, 4.0), start), Applied::Changed);
        assert_eq!(r.peers()[&1].cursor, Some((4.0, 0.0)));

        let later = start + EXPIRE_AFTER - Duration::from_millis(1);
        assert!(!r.expire(later));
        r.apply(view(2, "p"), later);
        assert!(r.expire(start + EXPIRE_AFTER));
        assert_eq!(r.peers().keys().copied().collect::<Vec<_>>(), [2]);
    }

    #[test]
    fn what_cannot_be_drawn_is_not_kept() {
        let now = Instant::now();
        let mut r = Roster::new(100);
        assert_eq!(r.apply(view(100, "p"), now), Applied::Ignored, "my echo");
        for x in [f32::NAN, f32::INFINITY, 1e30] {
            assert_eq!(r.apply(cursor(1, x), now), Applied::Ignored, "{x}");
        }
        for zoom in [f32::NAN, 0.0, -1.0, f32::INFINITY] {
            let msg = Ephemeral::View(ViewState {
                peer: 1,
                page_id: "p".into(),
                x: 0.0,
                y: 0.0,
                zoom,
                following: 0,
            });
            assert_eq!(r.apply(msg, now), Applied::Ignored, "{zoom}");
        }
        assert!(r.peers().is_empty());
    }

    #[test]
    fn people_past_the_cap_are_not_tracked() {
        let now = Instant::now();
        let mut r = Roster::new(0);
        for peer in 1..=MAX_PEERS as u64 {
            assert_eq!(r.apply(cursor(peer, 0.0), now), Applied::Joined);
        }
        assert_eq!(r.apply(cursor(999, 0.0), now), Applied::Ignored);
        assert_eq!(r.apply(cursor(1, 5.0), now), Applied::Changed);
        assert_eq!(r.peers().len(), MAX_PEERS);
    }

    fn local() -> Local {
        Local {
            page_id: "p".into(),
            center: (1.0, 2.0),
            zoom: 1.0,
            following: 0,
            cursor: Some((3.0, 4.0)),
            selection: Vec::new(),
        }
    }

    fn kinds(msgs: &[Ephemeral]) -> Vec<&'static str> {
        msgs.iter()
            .map(|m| match m {
                Ephemeral::View(_) => "view",
                Ephemeral::Cursor(_) => "cursor",
                Ephemeral::Selection(_) => "selection",
                Ephemeral::LiveStroke(_) => "stroke",
            })
            .collect()
    }

    #[test]
    fn only_changes_are_sent_and_a_heartbeat_while_still() {
        let start = Instant::now();
        let mut out = Outbox::default();
        let mut here = local();
        assert_eq!(kinds(&out.due(9, &here, start)), ["view", "cursor"]);
        assert!(out.due(9, &here, start + TICK).is_empty(), "still");

        here.cursor = Some((5.0, 4.0));
        assert_eq!(kinds(&out.due(9, &here, start + TICK * 2)), ["cursor"]);
        here.selection = vec!["n".into()];
        assert_eq!(kinds(&out.due(9, &here, start + TICK * 3)), ["selection"]);
        here.zoom = 2.0;
        assert_eq!(kinds(&out.due(9, &here, start + TICK * 4)), ["view"]);
        let beat = start + TICK * 4 + HEARTBEAT;
        assert_eq!(kinds(&out.due(9, &here, beat)), ["view"]);

        out.resend();
        assert_eq!(
            kinds(&out.due(9, &here, beat + TICK)),
            ["view", "cursor", "selection"]
        );
    }

    #[test]
    fn a_long_selection_is_cut_to_what_one_message_holds() {
        let mut here = local();
        here.selection = (0..MAX_SELECTION_IDS + 5).map(|i| i.to_string()).collect();
        here.selection.insert(0, "x".repeat(MAX_ID_BYTES + 1));
        let msgs = Outbox::default().due(9, &here, Instant::now());
        for m in &msgs {
            m.encode().expect("every message fits the wire");
        }
        let Some(Ephemeral::Selection(s)) = msgs.last() else {
            panic!("selection expected");
        };
        assert_eq!(s.node_ids.len(), MAX_SELECTION_IDS);
    }
}
