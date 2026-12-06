//! Signed-cookie sessions (packages/api/src/session.ts). Stateless: the cookie carries the claims,
//! an HMAC proves this server minted it, and the CSRF token is an HMAC of the session id.
//! Local mode has one principal, so a cookie only proves "a browser this server has met".

use base64::{engine::general_purpose::URL_SAFE_NO_PAD as B64, Engine};
use cboard_core::ids::Id;
use hmac::{Hmac, Mac};
use serde_json::{json, Value};
use sha2::Sha256;

pub const COOKIE_NAME: &str = "cboard_session";
pub const CSRF_HEADER: &str = "x-cboard-csrf";
pub const DEFAULT_TTL_SECS: i64 = 8 * 60 * 60;
pub const MAX_TTL_SECS: i64 = 24 * 60 * 60;
pub const MIN_KEY_BYTES: usize = 32;
const CLOCK_SKEW_SECS: i64 = 30;
const VERSION: &str = "v1";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Claims {
    pub session_id: String,
    pub principal_id: String,
    pub issued_at: i64,
    pub expires_at: i64,
}

pub struct Minted {
    pub claims: Claims,
    pub cookie_value: String,
}

pub struct SessionKey(Vec<u8>);

impl SessionKey {
    /// Refuses short keys so a weak secret fails at startup.
    pub fn new(bytes: Vec<u8>) -> Result<Self, String> {
        if bytes.len() < MIN_KEY_BYTES {
            return Err(format!(
                "session key must be at least {MIN_KEY_BYTES} bytes"
            ));
        }
        Ok(Self(bytes))
    }

    fn mac(&self, purpose: &str, data: &str) -> Hmac<Sha256> {
        let mut mac = Hmac::<Sha256>::new_from_slice(&self.0).expect("HMAC takes any key length");
        mac.update(format!("cboard-{purpose}-{VERSION}.").as_bytes());
        mac.update(data.as_bytes());
        mac
    }

    /// A new session for the principal, valid for `ttl_secs` (1..=24 h) from `now_s`.
    pub fn mint(&self, principal_id: &str, now_s: i64, ttl_secs: i64) -> Result<Minted, String> {
        if !(1..=MAX_TTL_SECS).contains(&ttl_secs) {
            return Err(format!("session ttl must be 1..{MAX_TTL_SECS} seconds"));
        }
        let mut raw = [0u8; 16];
        getrandom::fill(&mut raw).map_err(|e| format!("no system randomness: {e}"))?;
        let claims = Claims {
            session_id: raw.iter().map(|b| format!("{b:02x}")).collect(),
            principal_id: principal_id.to_owned(),
            issued_at: now_s,
            expires_at: now_s + ttl_secs,
        };
        let payload = B64.encode(
            json!({
                "session_id": claims.session_id,
                "principal_id": claims.principal_id,
                "issued_at": claims.issued_at,
                "expires_at": claims.expires_at,
            })
            .to_string(),
        );
        let mac = B64.encode(self.mac("session", &payload).finalize().into_bytes());
        Ok(Minted {
            cookie_value: format!("{VERSION}.{payload}.{mac}"),
            claims,
        })
    }

    pub fn csrf_token(&self, session_id: &str) -> String {
        B64.encode(self.mac("csrf", session_id).finalize().into_bytes())
    }

    /// Checks the signature (constant time), shape and expiry; anything else is `None`.
    pub fn verify(&self, cookie: &str, now_s: i64) -> Option<Claims> {
        let mut parts = cookie.split('.');
        let (version, payload, mac) = (parts.next()?, parts.next()?, parts.next()?);
        if version != VERSION || parts.next().is_some() {
            return None;
        }
        self.mac("session", payload)
            .verify_slice(&B64.decode(mac).ok()?)
            .ok()?;
        let v: Value = serde_json::from_slice(&B64.decode(payload).ok()?).ok()?;
        let session_id = v.get("session_id")?.as_str().filter(|s| !s.is_empty())?;
        let principal_id = v.get("principal_id")?.as_str()?;
        Id::parse_rfc4122(principal_id).ok()?;
        let (issued, expires) = (
            v.get("issued_at")?.as_i64()?,
            v.get("expires_at")?.as_i64()?,
        );
        if expires <= now_s || issued > now_s + CLOCK_SKEW_SECS || expires - issued > MAX_TTL_SECS {
            return None;
        }
        Some(Claims {
            session_id: session_id.to_owned(),
            principal_id: principal_id.to_owned(),
            issued_at: issued,
            expires_at: expires,
        })
    }

    pub fn csrf_matches(&self, session_id: &str, presented: Option<&str>) -> bool {
        presented
            .is_some_and(|p| constant_time_eq(self.csrf_token(session_id).as_bytes(), p.as_bytes()))
    }
}

fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    a.len() == b.len() && a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

pub fn set_cookie(minted: &Minted, now_s: i64, secure: bool) -> String {
    let max_age = (minted.claims.expires_at - now_s).max(0);
    let mut c = format!(
        "{COOKIE_NAME}={}; Path=/; Max-Age={max_age}; HttpOnly; SameSite=Strict",
        minted.cookie_value
    );
    if secure {
        c.push_str("; Secure");
    }
    c
}

pub fn clear_cookie(secure: bool) -> String {
    let mut c = format!("{COOKIE_NAME}=; Path=/; Max-Age=0; HttpOnly; SameSite=Strict");
    if secure {
        c.push_str("; Secure");
    }
    c
}

/// One cookie by name; a duplicated name counts as absent (ambiguous), as in the Node server.
pub fn read_cookie(header: &str, name: &str) -> Option<String> {
    let mut found = None;
    for part in header.split(';') {
        let Some((k, v)) = part.split_once('=') else {
            continue;
        };
        if k.trim() != name {
            continue;
        }
        if found.is_some() {
            return None;
        }
        found = Some(v.trim().to_owned());
    }
    found
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key() -> SessionKey {
        SessionKey::new(vec![7u8; 32]).unwrap()
    }
    fn pid() -> String {
        Id::new_v7().to_string()
    }

    #[test]
    fn round_trip_and_tamper() {
        let (k, p) = (key(), pid());
        let m = k.mint(&p, 1000, 60).unwrap();
        let c = k.verify(&m.cookie_value, 1010).unwrap();
        assert_eq!((c.principal_id.as_str(), c.expires_at), (p.as_str(), 1060));
        assert_eq!(c.session_id.len(), 32);
        assert!(k.verify(&m.cookie_value, 1060).is_none(), "expired");
        assert!(
            k.verify(&m.cookie_value, 900).is_none(),
            "issued in the future"
        );
        let bad = format!("{}x", m.cookie_value);
        assert!(k.verify(&bad, 1010).is_none());
        let other = SessionKey::new(vec![8u8; 32]).unwrap();
        assert!(
            other.verify(&m.cookie_value, 1010).is_none(),
            "different key"
        );
        assert!(k.verify("garbage", 1010).is_none());
    }

    #[test]
    fn csrf_is_bound_to_the_session() {
        let k = key();
        let t = k.csrf_token("abc");
        assert!(k.csrf_matches("abc", Some(&t)));
        assert!(!k.csrf_matches("abd", Some(&t)));
        assert!(!k.csrf_matches("abc", None));
    }

    #[test]
    fn ttl_and_key_limits() {
        assert!(SessionKey::new(vec![0; 31]).is_err());
        assert!(key().mint(&pid(), 0, 0).is_err());
        assert!(key().mint(&pid(), 0, MAX_TTL_SECS + 1).is_err());
    }

    #[test]
    fn cookie_reading() {
        assert_eq!(
            read_cookie("a=1; cboard_session=xyz", COOKIE_NAME).as_deref(),
            Some("xyz")
        );
        assert_eq!(
            read_cookie("cboard_session=1; cboard_session=2", COOKIE_NAME),
            None
        );
        assert_eq!(read_cookie("other=1", COOKIE_NAME), None);
    }
}
