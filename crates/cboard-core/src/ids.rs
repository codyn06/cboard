//! UUIDv7 identifiers, stored and emitted as lowercase hyphenated text.

use crate::error::CoreError;
use std::{fmt, str::FromStr};
use uuid::Uuid;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Id(Uuid);

impl Id {
    pub fn new_v7() -> Self {
        Self(Uuid::now_v7())
    }

    /// Builds an id from a millisecond timestamp and 10 random bytes (deterministic in tests).
    pub fn from_parts(unix_ms: u64, rand: [u8; 10]) -> Self {
        let ms = unix_ms.to_be_bytes();
        let mut b = [0u8; 16];
        b[..6].copy_from_slice(&ms[2..]);
        b[6] = 0x70 | (rand[0] & 0x0f);
        b[7] = rand[1];
        b[8] = 0x80 | (rand[2] & 0x3f);
        b[9..].copy_from_slice(&rand[3..10]);
        Self(Uuid::from_bytes(b))
    }

    pub fn as_uuid(&self) -> &Uuid {
        &self.0
    }

    /// Milliseconds since the Unix epoch encoded in the id.
    pub fn unix_ms(&self) -> u64 {
        let b = self.0.as_bytes();
        u64::from_be_bytes([0, 0, b[0], b[1], b[2], b[3], b[4], b[5]])
    }

    /// Accepts canonical hyphenated RFC 4122 UUIDs (v4 or v7, any case). Used where imported
    /// Postgres IDs (e.g. Supabase `users.id` or `gen_random_uuid()` rows) may be UUIDv4.
    pub fn parse_rfc4122(s: &str) -> Result<Self, CoreError> {
        let bad = || CoreError::InvalidId(s.to_owned());
        if s.len() != 36 {
            return Err(bad());
        }
        let u = Uuid::parse_str(s).map_err(|_| bad())?;
        if !matches!(u.get_version_num(), 4 | 7) || u.get_variant() != uuid::Variant::RFC4122 {
            return Err(bad());
        }
        Ok(Self(u))
    }
}

impl fmt::Display for Id {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.0.hyphenated())
    }
}

impl FromStr for Id {
    type Err = CoreError;

    /// Accepts upper or lower case hyphenated UUIDs; rejects anything that is not version 7
    /// with the RFC 4122 variant.
    fn from_str(s: &str) -> Result<Self, Self::Err> {
        let bad = || CoreError::InvalidId(s.to_owned());
        if s.len() != 36 {
            return Err(bad());
        }
        let u = Uuid::parse_str(s).map_err(|_| bad())?;
        if u.get_version_num() != 7 || u.get_variant() != uuid::Variant::RFC4122 {
            return Err(bad());
        }
        Ok(Self(u))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trip_and_lowercase() {
        let id = Id::new_v7();
        let s = id.to_string();
        assert_eq!(s, s.to_lowercase());
        assert_eq!(s.parse::<Id>().unwrap(), id);
        assert_eq!(s.to_uppercase().parse::<Id>().unwrap(), id);
    }

    #[test]
    fn rejects_non_v7() {
        assert!("550e8400-e29b-41d4-a716-446655440000"
            .parse::<Id>()
            .is_err()); // v4
        assert!("not-a-uuid".parse::<Id>().is_err());
        assert!("0190f3c0a1b27cc0a1b2c3d4e5f60718".parse::<Id>().is_err()); // no hyphens
    }

    #[test]
    fn from_parts_is_valid_v7_with_timestamp() {
        let id = Id::from_parts(1_700_000_000_123, [0xff; 10]);
        assert_eq!(id.unix_ms(), 1_700_000_000_123);
        assert_eq!(id.to_string().parse::<Id>().unwrap(), id);
    }

    #[test]
    fn new_ids_sort_by_time() {
        let a = Id::from_parts(1, [0; 10]);
        let b = Id::from_parts(2, [0; 10]);
        assert!(a < b);
    }

    #[test]
    fn parse_rfc4122_accepts_v4_and_v7() {
        let v4 = Id::parse_rfc4122("550E8400-E29B-41D4-A716-446655440000").unwrap();
        assert_eq!(v4.to_string(), "550e8400-e29b-41d4-a716-446655440000");
        let v7 = Id::new_v7();
        assert_eq!(Id::parse_rfc4122(&v7.to_string()).unwrap(), v7);
        assert!(Id::parse_rfc4122("not-a-uuid").is_err());
    }
}
