//! Board sync wire protocol v1 (packages/board-protocol): limits, close codes, inbound frame
//! validation, the per-element accept rule and the permission mode. Elements are kept as JSON
//! objects: the sync fields are checked, every other field is preserved untouched.

use serde_json::{Map, Value};

pub const PROTOCOL_VERSION: i64 = 1;
pub const WS_PATH_PREFIX: &str = "/ws/boards/";

/// Whole frame, UTF-8 bytes.
pub const MAX_MESSAGE_BYTES: usize = 1024 * 1024;
pub const MAX_ELEMENTS_PER_OPS: usize = 200;
/// Serialized element JSON; equals the whiteboard_elements.data CHECK.
pub const MAX_ELEMENT_BYTES: usize = 262_144;
pub const MAX_ELEMENT_ID_LENGTH: usize = 128;
pub const MAX_SELECTION: usize = 2000;
pub const MAX_FILE_BYTES: usize = 5 * 1024 * 1024;
pub const PROJECT_FILE_QUOTA_BYTES: i64 = 50 * 1024 * 1024;
pub const FILE_MIME_TYPES: [&str; 4] = ["image/png", "image/jpeg", "image/webp", "image/gif"];

/// Close codes: permanent failures accept the upgrade, then close.
pub mod close {
    pub const BAD_REQUEST: u16 = 4400;
    pub const UNAUTHENTICATED: u16 = 4401;
    pub const FORBIDDEN: u16 = 4403;
    pub const BOARD_NOT_FOUND: u16 = 4404;
    pub const HELLO_TIMEOUT: u16 = 4408;
    pub const TOO_LARGE: u16 = 4413;
    pub const RATE_LIMITED: u16 = 4429;
    /// Unsent buffer over the limit: the client resyncs by lastSeq.
    pub const SLOW_CONSUMER: u16 = 1013;
    pub const INTERNAL: u16 = 1011;
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    Read,
    Edit,
}

impl Mode {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Read => "read",
            Self::Edit => "edit",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AuthorKind {
    Human,
    Agent,
}

impl AuthorKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Human => "human",
            Self::Agent => "agent",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "human" => Some(Self::Human),
            "agent" => Some(Self::Agent),
            _ => None,
        }
    }
}

/// Effective mode from membership (store.ts modeFor): owner/admin/editor edit, viewer reads,
/// non-members read public projects only; archived boards or projects degrade edit to read.
pub fn mode_for(role: Option<&str>, visibility: &str, archived: bool) -> Option<Mode> {
    let mode = match role {
        Some("owner" | "admin" | "editor") => Some(Mode::Edit),
        Some("viewer") => Some(Mode::Read),
        _ if visibility == "public" => Some(Mode::Read),
        _ => None,
    };
    match mode {
        Some(Mode::Edit) if archived => Some(Mode::Read),
        m => m,
    }
}

/// One element as sent on the wire: the sync fields plus the whole object.
#[derive(Debug, Clone, PartialEq)]
pub struct WireElement {
    pub id: String,
    pub version: i64,
    pub version_nonce: i64,
    pub index: Option<String>,
    pub is_deleted: bool,
    /// Every field as received (the sync fields included).
    pub data: Map<String, Value>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum ClientMessage {
    Hello {
        last_seq: Option<i64>,
    },
    Ops {
        client_op_id: String,
        elements: Vec<WireElement>,
    },
    Presence {
        pointer: Value,
        selection: Vec<String>,
        tool: Option<String>,
    },
    Ping,
}

/// JavaScript string length (UTF-16 code units), what zod's min/max count.
fn js_len(s: &str) -> usize {
    s.encode_utf16().count()
}

const MAX_SAFE_INTEGER: f64 = 9_007_199_254_740_991.0;

/// `z.number().int()`: a safe integer (1.0 counts, as in JavaScript).
fn safe_int(v: &Value) -> Option<i64> {
    let n = v.as_number()?;
    if let Some(i) = n.as_i64() {
        return (i.unsigned_abs() as f64 <= MAX_SAFE_INTEGER).then_some(i);
    }
    let f = n.as_f64()?;
    (f.fract() == 0.0 && f.abs() <= MAX_SAFE_INTEGER).then_some(f as i64)
}

fn bounded_str(v: &Value, min: usize, max: usize) -> Option<String> {
    let s = v.as_str()?;
    (min..=max).contains(&js_len(s)).then(|| s.to_owned())
}

/// `WireElement` (a loose object): id 1..128, type 1..64, version >= 1, versionNonce int,
/// index string <= 256 or null, isDeleted boolean.
pub fn wire_element(v: &Value) -> Option<WireElement> {
    let o = v.as_object()?;
    let id = bounded_str(o.get("id")?, 1, MAX_ELEMENT_ID_LENGTH)?;
    bounded_str(o.get("type")?, 1, 64)?;
    let version = safe_int(o.get("version")?).filter(|v| *v >= 1)?;
    let version_nonce = safe_int(o.get("versionNonce")?)?;
    let index = match o.get("index")? {
        Value::Null => None,
        v => Some(bounded_str(v, 0, 256)?),
    };
    let is_deleted = o.get("isDeleted")?.as_bool()?;
    Some(WireElement {
        id,
        version,
        version_nonce,
        index,
        is_deleted,
        data: o.clone(),
    })
}

fn parse_shape(v: &Value) -> Option<ClientMessage> {
    let o = v.as_object()?;
    Some(match o.get("type")?.as_str()? {
        "hello" => {
            if safe_int(o.get("protocol")?)? != PROTOCOL_VERSION {
                return None;
            }
            let last_seq = match o.get("lastSeq")? {
                Value::Null => None,
                v => Some(safe_int(v).filter(|s| *s >= 0)?),
            };
            ClientMessage::Hello { last_seq }
        }
        "ops" => {
            let client_op_id = bounded_str(o.get("clientOpId")?, 1, 64)?;
            let list = o.get("elements")?.as_array()?;
            if list.is_empty() {
                return None;
            }
            let elements = list.iter().map(wire_element).collect::<Option<Vec<_>>>()?;
            ClientMessage::Ops {
                client_op_id,
                elements,
            }
        }
        "presence" => {
            let pointer = match o.get("pointer")? {
                Value::Null => Value::Null,
                Value::Object(p) => {
                    let (x, y) = (p.get("x")?, p.get("y")?);
                    if !x.is_number() || !y.is_number() {
                        return None;
                    }
                    serde_json::json!({"x": x, "y": y})
                }
                _ => return None,
            };
            let sel = o.get("selection")?.as_array()?;
            if sel.len() > MAX_SELECTION {
                return None;
            }
            let selection = sel
                .iter()
                .map(|s| bounded_str(s, 0, MAX_ELEMENT_ID_LENGTH))
                .collect::<Option<Vec<_>>>()?;
            let tool = match o.get("tool")? {
                Value::Null => None,
                t => Some(bounded_str(t, 0, 64)?),
            };
            ClientMessage::Presence {
                pointer,
                selection,
                tool,
            }
        }
        "ping" => ClientMessage::Ping,
        _ => return None,
    })
}

/// Validates one inbound text frame (parseClientMessage). `Err` carries the close code:
/// 4413 for a frame, an ops batch or an element over its limit, 4400 for anything malformed.
pub fn parse_client_message(text: &str) -> Result<ClientMessage, u16> {
    if text.len() > MAX_MESSAGE_BYTES {
        return Err(close::TOO_LARGE);
    }
    let value: Value = serde_json::from_str(text).map_err(|_| close::BAD_REQUEST)?;
    if value.get("type").and_then(Value::as_str) == Some("ops") {
        if let Some(list) = value.get("elements").and_then(Value::as_array) {
            if list.len() > MAX_ELEMENTS_PER_OPS {
                return Err(close::TOO_LARGE);
            }
            if list.iter().any(|e| e.to_string().len() > MAX_ELEMENT_BYTES) {
                return Err(close::TOO_LARGE);
            }
        }
    }
    parse_shape(&value).ok_or(close::BAD_REQUEST)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AcceptDecision {
    Accept,
    Stale,
    /// An identical resend (same version and nonce): acknowledged as accepted, nothing written.
    Duplicate,
}

/// The stored side of [`decide_accept`].
#[derive(Debug, Clone, Copy)]
pub struct Stored {
    pub version: i64,
    pub version_nonce: i64,
    pub last_editor_kind: AuthorKind,
}

/// Per-element accept rule (decideAccept): no stored row or a higher version wins; on an exact
/// version tie a human write beats an agent write; same-kind ties go to the lower versionNonce.
/// An accepted tie is stored as `stored.version + 1`.
pub fn decide_accept(
    stored: Option<Stored>,
    version: i64,
    version_nonce: i64,
    kind: AuthorKind,
) -> AcceptDecision {
    let Some(s) = stored else {
        return AcceptDecision::Accept;
    };
    if version > s.version {
        return AcceptDecision::Accept;
    }
    if version < s.version {
        return AcceptDecision::Stale;
    }
    if version_nonce == s.version_nonce {
        return AcceptDecision::Duplicate;
    }
    if kind != s.last_editor_kind {
        return if kind == AuthorKind::Human {
            AcceptDecision::Accept
        } else {
            AcceptDecision::Stale
        };
    }
    if version_nonce < s.version_nonce {
        AcceptDecision::Accept
    } else {
        AcceptDecision::Stale
    }
}

const INT4_MIN: i64 = -2_147_483_648;
const INT4_MAX: i64 = 2_147_483_647;

fn unstorable_text(v: &Value, depth: usize) -> bool {
    match v {
        Value::String(s) => s.contains('\0'),
        Value::Array(a) => depth > 64 || a.iter().any(|x| unstorable_text(x, depth + 1)),
        Value::Object(o) => {
            depth > 64
                || o.iter()
                    .any(|(k, x)| k.contains('\0') || unstorable_text(x, depth + 1))
        }
        _ => false,
    }
}

/// Values the wire schema allows but the table cannot store (elementProblem): version at or above
/// INT4_MAX (an accepted tie must still be bumpable), a nonce outside int4, NUL in any text, or
/// nesting deeper than 64 levels. Lone surrogates never get this far: the JSON parser refuses them.
pub fn element_invalid(e: &WireElement) -> bool {
    e.version >= INT4_MAX
        || !(INT4_MIN..=INT4_MAX).contains(&e.version_nonce)
        || e.data
            .iter()
            .any(|(k, v)| k.contains('\0') || unstorable_text(v, 1))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn el(extra: Value) -> Value {
        let mut base = json!({"id":"a","type":"rectangle","version":1,"versionNonce":7,"index":"a0","isDeleted":false});
        for (k, v) in extra.as_object().unwrap() {
            base[k] = v.clone();
        }
        base
    }

    #[test]
    fn mode_rules() {
        assert_eq!(mode_for(Some("owner"), "private", false), Some(Mode::Edit));
        assert_eq!(mode_for(Some("editor"), "private", true), Some(Mode::Read));
        assert_eq!(mode_for(Some("viewer"), "private", false), Some(Mode::Read));
        assert_eq!(mode_for(None, "public", false), Some(Mode::Read));
        assert_eq!(mode_for(None, "private", false), None);
    }

    #[test]
    fn frames() {
        let ok = |t: &str| parse_client_message(t).unwrap();
        assert_eq!(
            ok(r#"{"type":"hello","protocol":1,"lastSeq":null}"#),
            ClientMessage::Hello { last_seq: None }
        );
        assert_eq!(ok(r#"{"type":"ping","extra":1}"#), ClientMessage::Ping);
        let bad = |t: &str| parse_client_message(t).unwrap_err();
        assert_eq!(bad("{"), close::BAD_REQUEST);
        assert_eq!(bad(r#"{"type":"hello","protocol":2,"lastSeq":null}"#), 4400);
        assert_eq!(
            bad(r#"{"type":"hello","protocol":1}"#),
            4400,
            "lastSeq required"
        );
        assert_eq!(bad(r#"{"type":"hello","protocol":1,"lastSeq":-1}"#), 4400);
        assert_eq!(
            bad(r#"{"type":"ops","clientOpId":"x","elements":[]}"#),
            4400
        );
        let long_id = el(json!({"id": "x".repeat(129)}));
        let t = json!({"type":"ops","clientOpId":"x","elements":[long_id]}).to_string();
        assert_eq!(bad(&t), 4400);
        let big = el(json!({"text": "x".repeat(MAX_ELEMENT_BYTES)}));
        let t = json!({"type":"ops","clientOpId":"x","elements":[big]}).to_string();
        assert_eq!(bad(&t), close::TOO_LARGE);
        let many: Vec<Value> = (0..201).map(|_| el(json!({}))).collect();
        let t = json!({"type":"ops","clientOpId":"x","elements":many}).to_string();
        assert_eq!(bad(&t), close::TOO_LARGE);
        assert_eq!(bad(&"x".repeat(MAX_MESSAGE_BYTES + 1)), close::TOO_LARGE);
        let t = json!({"type":"ops","clientOpId":"x","elements":[el(json!({"version":1.0,"custom":{"a":[1]}}))]});
        match ok(&t.to_string()) {
            ClientMessage::Ops { elements, .. } => {
                assert_eq!(elements[0].version, 1);
                assert_eq!(elements[0].data["custom"], json!({"a":[1]}));
            }
            m => panic!("{m:?}"),
        }
        let p =
            ok(r#"{"type":"presence","pointer":{"x":1,"y":2.5},"selection":["a"],"tool":null}"#);
        assert!(matches!(p, ClientMessage::Presence { .. }));
        assert_eq!(
            bad(r#"{"type":"presence","pointer":{"x":1},"selection":[],"tool":null}"#),
            4400
        );
    }

    #[test]
    fn accept_rule() {
        use AcceptDecision::*;
        let s = |v, n, k| {
            Some(Stored {
                version: v,
                version_nonce: n,
                last_editor_kind: k,
            })
        };
        assert_eq!(decide_accept(None, 1, 1, AuthorKind::Human), Accept);
        assert_eq!(
            decide_accept(s(2, 5, AuthorKind::Human), 3, 9, AuthorKind::Human),
            Accept
        );
        assert_eq!(
            decide_accept(s(2, 5, AuthorKind::Human), 1, 1, AuthorKind::Human),
            Stale
        );
        assert_eq!(
            decide_accept(s(2, 5, AuthorKind::Human), 2, 5, AuthorKind::Human),
            Duplicate
        );
        // Human beats agent on an exact tie; an agent never beats a human.
        assert_eq!(
            decide_accept(s(2, 1, AuthorKind::Agent), 2, 9, AuthorKind::Human),
            Accept
        );
        assert_eq!(
            decide_accept(s(2, 9, AuthorKind::Human), 2, 1, AuthorKind::Agent),
            Stale
        );
        // Same kind: the lower nonce wins.
        assert_eq!(
            decide_accept(s(1, 7, AuthorKind::Human), 1, 9, AuthorKind::Human),
            Stale
        );
        assert_eq!(
            decide_accept(s(1, 7, AuthorKind::Human), 1, 3, AuthorKind::Human),
            Accept
        );
    }

    #[test]
    fn unstorable_values() {
        let e = |v: Value| wire_element(&el(v)).unwrap();
        assert!(!element_invalid(&e(json!({}))));
        assert!(element_invalid(&e(json!({"version": INT4_MAX}))));
        assert!(element_invalid(&e(json!({"versionNonce": INT4_MAX + 1}))));
        assert!(element_invalid(&e(json!({"text": "a\u{0}b"}))));
        let mut deep = json!(1);
        for _ in 0..70 {
            deep = json!([deep]);
        }
        assert!(element_invalid(&e(json!({ "deep": deep }))));
    }
}
