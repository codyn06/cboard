//! Rules for the older whiteboards: limits, element validation, the per-element accept rule and the
//! permission mode, plus the socket close codes the scene socket uses. Elements are kept as JSON
//! objects: the sync fields are checked, every other field is preserved untouched.

use serde_json::{Map, Value};

/// Serialized element JSON; equals the whiteboard_elements.data CHECK.
pub const MAX_ELEMENT_BYTES: usize = 262_144;
pub const MAX_ELEMENT_ID_LENGTH: usize = 128;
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
    fn element_shape() {
        let long_id = el(json!({"id": "x".repeat(MAX_ELEMENT_ID_LENGTH + 1)}));
        assert_eq!(wire_element(&long_id), None);
        assert_eq!(wire_element(&el(json!({"version": 0}))), None);
        let e = wire_element(&el(json!({"version": 1.0, "custom": {"a": [1]}}))).unwrap();
        assert_eq!(e.version, 1);
        assert_eq!(e.data["custom"], json!({"a": [1]}));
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
