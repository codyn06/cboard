//! Compact binary payloads for ephemeral presence (TAG_EPHEMERAL) and asset notifications
//! (TAG_ASSET_NOTIFY). Little-endian; first byte is a format version (1). Decoding is strict
//! (exact length, bounded strings/counts) and never panics.
//!
//! Ephemeral: `[version=1][kind][body]`; kind 1 cursor, 2 selection, 3 live stroke, 4 view.
//! An app that does not know a kind drops the frame; relays forward it without reading it.
//! Strings: u16 length prefix + UTF-8 bytes. Ids (node ids): u8 length prefix, <= 128 bytes.

use crate::ink::InkPoint;

pub const VERSION: u8 = 1;
pub const MAX_STRING_BYTES: usize = 256;
pub const MAX_ID_BYTES: usize = 128;
pub const MAX_SELECTION_IDS: usize = 256;
pub const MAX_LIVE_POINTS: usize = 512;

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum PresenceError {
    #[error("truncated payload")]
    Truncated,
    #[error("trailing bytes")]
    TrailingBytes,
    #[error("unsupported version {0}")]
    UnsupportedVersion(u8),
    #[error("unknown kind {0}")]
    UnknownKind(u8),
    #[error("invalid utf-8")]
    InvalidUtf8,
    #[error("string or id too long")]
    TooLong,
    #[error("too many items")]
    TooMany,
    #[error("invalid flag byte")]
    InvalidFlag,
}

#[derive(Debug, Clone, PartialEq)]
pub struct CursorState {
    pub peer: u64,
    pub x: f32,
    pub y: f32,
    pub node_id: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SelectionState {
    pub peer: u64,
    pub node_ids: Vec<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct LiveStrokeChunk {
    pub peer: u64,
    pub stroke_id: [u8; 16],
    pub seq: u32,
    /// Raw f32 points, at most [`MAX_LIVE_POINTS`].
    pub points: Vec<InkPoint>,
    pub done: bool,
}

/// Where a peer is looking: the canvas page, the scene point at the middle of the view, and the
/// zoom. `page_id` is empty when the peer is not on a canvas, and `following` is 0 when they
/// follow nobody.
#[derive(Debug, Clone, PartialEq)]
pub struct ViewState {
    pub peer: u64,
    pub page_id: String,
    pub x: f32,
    pub y: f32,
    pub zoom: f32,
    pub following: u64,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Ephemeral {
    Cursor(CursorState),
    Selection(SelectionState),
    LiveStroke(LiveStrokeChunk),
    View(ViewState),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AssetNotify {
    pub asset_hash: [u8; 32],
    pub size: u64,
    pub mime: String,
}

struct Writer(Vec<u8>);

impl Writer {
    fn id(&mut self, s: &str) -> Result<(), PresenceError> {
        if s.len() > MAX_ID_BYTES {
            return Err(PresenceError::TooLong);
        }
        self.0.push(s.len() as u8);
        self.0.extend_from_slice(s.as_bytes());
        Ok(())
    }
    fn string(&mut self, s: &str) -> Result<(), PresenceError> {
        if s.len() > MAX_STRING_BYTES {
            return Err(PresenceError::TooLong);
        }
        self.0.extend_from_slice(&(s.len() as u16).to_le_bytes());
        self.0.extend_from_slice(s.as_bytes());
        Ok(())
    }
}

struct Reader<'a>(&'a [u8]);

impl<'a> Reader<'a> {
    fn take(&mut self, n: usize) -> Result<&'a [u8], PresenceError> {
        if self.0.len() < n {
            return Err(PresenceError::Truncated);
        }
        let (h, t) = self.0.split_at(n);
        self.0 = t;
        Ok(h)
    }
    fn u8(&mut self) -> Result<u8, PresenceError> {
        Ok(self.take(1)?[0])
    }
    fn u16(&mut self) -> Result<u16, PresenceError> {
        let b = self.take(2)?;
        Ok(u16::from_le_bytes([b[0], b[1]]))
    }
    fn u32(&mut self) -> Result<u32, PresenceError> {
        let mut a = [0u8; 4];
        a.copy_from_slice(self.take(4)?);
        Ok(u32::from_le_bytes(a))
    }
    fn f32(&mut self) -> Result<f32, PresenceError> {
        Ok(f32::from_bits(self.u32()?))
    }
    fn u64(&mut self) -> Result<u64, PresenceError> {
        let mut a = [0u8; 8];
        a.copy_from_slice(self.take(8)?);
        Ok(u64::from_le_bytes(a))
    }
    fn text(&mut self, len: usize, max: usize) -> Result<String, PresenceError> {
        if len > max {
            return Err(PresenceError::TooLong);
        }
        std::str::from_utf8(self.take(len)?)
            .map(str::to_owned)
            .map_err(|_| PresenceError::InvalidUtf8)
    }
    fn id(&mut self) -> Result<String, PresenceError> {
        let n = usize::from(self.u8()?);
        self.text(n, MAX_ID_BYTES)
    }
    fn string(&mut self) -> Result<String, PresenceError> {
        let n = usize::from(self.u16()?);
        self.text(n, MAX_STRING_BYTES)
    }
    fn finish(self) -> Result<(), PresenceError> {
        if self.0.is_empty() {
            Ok(())
        } else {
            Err(PresenceError::TrailingBytes)
        }
    }
}

const KIND_CURSOR: u8 = 1;
const KIND_SELECTION: u8 = 2;
const KIND_LIVE_STROKE: u8 = 3;
const KIND_VIEW: u8 = 4;
const POINT_BYTES: usize = 20;

impl Ephemeral {
    pub fn encode(&self) -> Result<Vec<u8>, PresenceError> {
        let mut w = Writer(vec![VERSION]);
        match self {
            Self::Cursor(c) => {
                w.0.push(KIND_CURSOR);
                w.0.extend_from_slice(&c.peer.to_le_bytes());
                w.0.extend_from_slice(&c.x.to_le_bytes());
                w.0.extend_from_slice(&c.y.to_le_bytes());
                match &c.node_id {
                    Some(id) => {
                        w.0.push(1);
                        w.id(id)?;
                    }
                    None => w.0.push(0),
                }
            }
            Self::Selection(s) => {
                if s.node_ids.len() > MAX_SELECTION_IDS {
                    return Err(PresenceError::TooMany);
                }
                w.0.push(KIND_SELECTION);
                w.0.extend_from_slice(&s.peer.to_le_bytes());
                w.0.extend_from_slice(&(s.node_ids.len() as u16).to_le_bytes());
                for id in &s.node_ids {
                    w.id(id)?;
                }
            }
            Self::View(v) => {
                w.0.push(KIND_VIEW);
                w.0.extend_from_slice(&v.peer.to_le_bytes());
                for n in [v.x, v.y, v.zoom] {
                    w.0.extend_from_slice(&n.to_le_bytes());
                }
                w.0.extend_from_slice(&v.following.to_le_bytes());
                w.id(&v.page_id)?;
            }
            Self::LiveStroke(l) => {
                if l.points.len() > MAX_LIVE_POINTS {
                    return Err(PresenceError::TooMany);
                }
                w.0.push(KIND_LIVE_STROKE);
                w.0.extend_from_slice(&l.peer.to_le_bytes());
                w.0.extend_from_slice(&l.stroke_id);
                w.0.extend_from_slice(&l.seq.to_le_bytes());
                w.0.push(u8::from(l.done));
                w.0.extend_from_slice(&(l.points.len() as u16).to_le_bytes());
                for p in &l.points {
                    for v in [p.x, p.y, p.pressure, p.tilt_x, p.tilt_y] {
                        w.0.extend_from_slice(&v.to_le_bytes());
                    }
                }
            }
        }
        Ok(w.0)
    }

    pub fn decode(bytes: &[u8]) -> Result<Self, PresenceError> {
        let mut r = Reader(bytes);
        let v = r.u8()?;
        if v != VERSION {
            return Err(PresenceError::UnsupportedVersion(v));
        }
        let out = match r.u8()? {
            KIND_CURSOR => {
                let peer = r.u64()?;
                let x = r.f32()?;
                let y = r.f32()?;
                let node_id = match r.u8()? {
                    0 => None,
                    1 => Some(r.id()?),
                    _ => return Err(PresenceError::InvalidFlag),
                };
                Self::Cursor(CursorState {
                    peer,
                    x,
                    y,
                    node_id,
                })
            }
            KIND_SELECTION => {
                let peer = r.u64()?;
                let n = usize::from(r.u16()?);
                if n > MAX_SELECTION_IDS {
                    return Err(PresenceError::TooMany);
                }
                let mut node_ids = Vec::with_capacity(n.min(r.0.len()));
                for _ in 0..n {
                    node_ids.push(r.id()?);
                }
                Self::Selection(SelectionState { peer, node_ids })
            }
            KIND_LIVE_STROKE => {
                let peer = r.u64()?;
                let mut stroke_id = [0u8; 16];
                stroke_id.copy_from_slice(r.take(16)?);
                let seq = r.u32()?;
                let done = match r.u8()? {
                    0 => false,
                    1 => true,
                    _ => return Err(PresenceError::InvalidFlag),
                };
                let n = usize::from(r.u16()?);
                if n > MAX_LIVE_POINTS {
                    return Err(PresenceError::TooMany);
                }
                if r.0.len() < n * POINT_BYTES {
                    return Err(PresenceError::Truncated);
                }
                let mut points = Vec::with_capacity(n);
                for _ in 0..n {
                    points.push(InkPoint {
                        x: r.f32()?,
                        y: r.f32()?,
                        pressure: r.f32()?,
                        tilt_x: r.f32()?,
                        tilt_y: r.f32()?,
                    });
                }
                Self::LiveStroke(LiveStrokeChunk {
                    peer,
                    stroke_id,
                    seq,
                    points,
                    done,
                })
            }
            KIND_VIEW => {
                let peer = r.u64()?;
                let x = r.f32()?;
                let y = r.f32()?;
                let zoom = r.f32()?;
                let following = r.u64()?;
                let page_id = r.id()?;
                Self::View(ViewState {
                    peer,
                    page_id,
                    x,
                    y,
                    zoom,
                    following,
                })
            }
            k => return Err(PresenceError::UnknownKind(k)),
        };
        r.finish()?;
        Ok(out)
    }
}

impl AssetNotify {
    pub fn encode(&self) -> Result<Vec<u8>, PresenceError> {
        let mut w = Writer(vec![VERSION]);
        w.0.extend_from_slice(&self.asset_hash);
        w.0.extend_from_slice(&self.size.to_le_bytes());
        w.string(&self.mime)?;
        Ok(w.0)
    }

    pub fn decode(bytes: &[u8]) -> Result<Self, PresenceError> {
        let mut r = Reader(bytes);
        let v = r.u8()?;
        if v != VERSION {
            return Err(PresenceError::UnsupportedVersion(v));
        }
        let mut asset_hash = [0u8; 32];
        asset_hash.copy_from_slice(r.take(32)?);
        let size = r.u64()?;
        let mime = r.string()?;
        r.finish()?;
        Ok(Self {
            asset_hash,
            size,
            mime,
        })
    }

    pub fn hash_hex(&self) -> String {
        self.asset_hash.iter().map(|b| format!("{b:02x}")).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pt(i: f32) -> InkPoint {
        InkPoint {
            x: i,
            y: -i,
            pressure: 0.25,
            tilt_x: 10.0,
            tilt_y: -10.0,
        }
    }

    fn samples() -> Vec<Ephemeral> {
        vec![
            Ephemeral::Cursor(CursorState {
                peer: u64::MAX,
                x: 1.5,
                y: -2.5,
                node_id: Some("node-1".into()),
            }),
            Ephemeral::Cursor(CursorState {
                peer: 1,
                x: 0.0,
                y: 0.0,
                node_id: None,
            }),
            Ephemeral::Selection(SelectionState {
                peer: 7,
                node_ids: vec!["a".into(), "bb".into(), "".into()],
            }),
            Ephemeral::View(ViewState {
                peer: 11,
                page_id: "page-1".into(),
                x: -3.5,
                y: 8.0,
                zoom: 0.5,
                following: 12,
            }),
            Ephemeral::LiveStroke(LiveStrokeChunk {
                peer: 9,
                stroke_id: [3; 16],
                seq: 42,
                points: (0..MAX_LIVE_POINTS).map(|i| pt(i as f32)).collect(),
                done: true,
            }),
        ]
    }

    #[test]
    fn ephemeral_round_trip() {
        for e in samples() {
            let bytes = e.encode().unwrap();
            assert_eq!(Ephemeral::decode(&bytes).unwrap(), e);
        }
    }

    /// Apps in the field read these exact bytes. A new kind must not move any of them.
    #[test]
    fn cursor_and_selection_bytes_are_unchanged() {
        let cursor = Ephemeral::Cursor(CursorState {
            peer: 2,
            x: 1.0,
            y: 0.0,
            node_id: None,
        });
        assert_eq!(
            cursor.encode().unwrap(),
            [1, 1, 2, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0x80, 0x3f, 0, 0, 0, 0, 0]
        );
        let selection = Ephemeral::Selection(SelectionState {
            peer: 2,
            node_ids: vec!["a".into()],
        });
        assert_eq!(
            selection.encode().unwrap(),
            [1, 2, 2, 0, 0, 0, 0, 0, 0, 0, 1, 0, 1, b'a']
        );
    }

    #[test]
    fn asset_notify_round_trip() {
        let a = AssetNotify {
            asset_hash: [0xab; 32],
            size: 123_456_789,
            mime: "image/png".into(),
        };
        let bytes = a.encode().unwrap();
        assert_eq!(AssetNotify::decode(&bytes).unwrap(), a);
        assert_eq!(a.hash_hex(), "ab".repeat(32));
    }

    #[test]
    fn every_truncation_and_trailing_byte_is_rejected() {
        for e in samples() {
            let bytes = e.encode().unwrap();
            for n in 0..bytes.len() {
                assert!(Ephemeral::decode(&bytes[..n]).is_err(), "prefix {n}");
            }
            let mut extra = bytes.clone();
            extra.push(0);
            assert_eq!(Ephemeral::decode(&extra), Err(PresenceError::TrailingBytes));
        }
        let a = AssetNotify {
            asset_hash: [1; 32],
            size: 1,
            mime: "x/y".into(),
        }
        .encode()
        .unwrap();
        for n in 0..a.len() {
            assert!(AssetNotify::decode(&a[..n]).is_err());
        }
    }

    #[test]
    fn limits_and_bad_headers() {
        let long_id = "x".repeat(MAX_ID_BYTES + 1);
        assert_eq!(
            Ephemeral::Cursor(CursorState {
                peer: 0,
                x: 0.0,
                y: 0.0,
                node_id: Some(long_id.clone())
            })
            .encode(),
            Err(PresenceError::TooLong)
        );
        assert!(Ephemeral::Cursor(CursorState {
            peer: 0,
            x: 0.0,
            y: 0.0,
            node_id: Some("x".repeat(MAX_ID_BYTES))
        })
        .encode()
        .is_ok());
        assert_eq!(
            Ephemeral::Selection(SelectionState {
                peer: 0,
                node_ids: vec![String::new(); MAX_SELECTION_IDS + 1]
            })
            .encode(),
            Err(PresenceError::TooMany)
        );
        assert_eq!(
            Ephemeral::LiveStroke(LiveStrokeChunk {
                peer: 0,
                stroke_id: [0; 16],
                seq: 0,
                points: vec![pt(0.0); MAX_LIVE_POINTS + 1],
                done: false
            })
            .encode(),
            Err(PresenceError::TooMany)
        );
        let big_mime = AssetNotify {
            asset_hash: [0; 32],
            size: 0,
            mime: "m".repeat(MAX_STRING_BYTES + 1),
        };
        assert_eq!(big_mime.encode(), Err(PresenceError::TooLong));

        assert_eq!(Ephemeral::decode(&[]), Err(PresenceError::Truncated));
        assert_eq!(
            Ephemeral::decode(&[2, 1]),
            Err(PresenceError::UnsupportedVersion(2))
        );
        assert_eq!(
            Ephemeral::decode(&[1, 99]),
            Err(PresenceError::UnknownKind(99))
        );
        // Selection claiming 65535 ids with no data.
        let mut b = vec![1, KIND_SELECTION];
        b.extend_from_slice(&0u64.to_le_bytes());
        b.extend_from_slice(&u16::MAX.to_le_bytes());
        assert_eq!(Ephemeral::decode(&b), Err(PresenceError::TooMany));
        // Live stroke claiming 512 points with none present.
        let mut b = vec![1, KIND_LIVE_STROKE];
        b.extend_from_slice(&[0; 8 + 16 + 4]);
        b.push(0);
        b.extend_from_slice(&512u16.to_le_bytes());
        assert_eq!(Ephemeral::decode(&b), Err(PresenceError::Truncated));
        // Invalid UTF-8 mime and bad flag.
        let mut b = vec![1];
        b.extend_from_slice(&[0; 32 + 8]);
        b.extend_from_slice(&2u16.to_le_bytes());
        b.extend_from_slice(&[0xff, 0xfe]);
        assert_eq!(AssetNotify::decode(&b), Err(PresenceError::InvalidUtf8));
        let mut b = vec![1, KIND_CURSOR];
        b.extend_from_slice(&[0; 8 + 8]);
        b.push(2);
        assert_eq!(Ephemeral::decode(&b), Err(PresenceError::InvalidFlag));
        // Oversized id length on the wire.
        let mut b = vec![1, KIND_CURSOR];
        b.extend_from_slice(&[0; 8 + 8]);
        b.push(1);
        b.push(200);
        b.extend_from_slice(&[b'a'; 200]);
        assert_eq!(Ephemeral::decode(&b), Err(PresenceError::TooLong));
    }

    #[test]
    fn decode_never_panics_on_noise() {
        let mut s: u64 = 0x9E37_79B9_7F4A_7C15;
        let mut next = || {
            s = s
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            (s >> 33) as u32
        };
        for _ in 0..5000 {
            let len = (next() % 80) as usize;
            let mut buf: Vec<u8> = (0..len).map(|_| next() as u8).collect();
            if len >= 2 && next() % 2 == 0 {
                buf[0] = 1;
                buf[1] = (next() % 5) as u8;
            }
            let _ = Ephemeral::decode(&buf);
            let _ = AssetNotify::decode(&buf);
        }
    }
}
