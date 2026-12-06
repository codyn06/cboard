//! Timestamps stored as TEXT `YYYY-MM-DDTHH:MM:SS.mmmZ` (UTC, millisecond precision), compared
//! lexicographically.

use crate::error::CoreError;
use std::fmt;
use time::{format_description::FormatItem, macros::format_description, PrimitiveDateTime};

const FMT: &[FormatItem<'static>] =
    format_description!("[year]-[month]-[day]T[hour]:[minute]:[second].[subsecond digits:3]Z");

/// Milliseconds since the Unix epoch.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Timestamp(i64);

impl Timestamp {
    pub fn from_unix_ms(ms: i64) -> Self {
        Self(ms)
    }

    pub fn unix_ms(self) -> i64 {
        self.0
    }

    /// Strict parse of exactly the stored format.
    pub fn parse(s: &str) -> Result<Self, CoreError> {
        let bad = || CoreError::InvalidTimestamp(s.to_owned());
        if s.len() != 24 {
            return Err(bad());
        }
        let dt = PrimitiveDateTime::parse(s, FMT).map_err(|_| bad())?;
        let ns = dt.assume_utc().unix_timestamp_nanos();
        Ok(Self((ns / 1_000_000) as i64))
    }
}

impl fmt::Display for Timestamp {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let dt = time::OffsetDateTime::from_unix_timestamp_nanos(i128::from(self.0) * 1_000_000)
            .map_err(|_| fmt::Error)?;
        let s = dt.format(FMT).map_err(|_| fmt::Error)?;
        f.write_str(&s)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats_known_values() {
        assert_eq!(
            Timestamp::from_unix_ms(0).to_string(),
            "1970-01-01T00:00:00.000Z"
        );
        assert_eq!(
            Timestamp::from_unix_ms(1_700_000_000_123).to_string(),
            "2023-11-14T22:13:20.123Z"
        );
    }

    #[test]
    fn round_trips() {
        for ms in [0, 1, 999, 1_700_000_000_123, 4_102_444_800_999] {
            let t = Timestamp::from_unix_ms(ms);
            assert_eq!(Timestamp::parse(&t.to_string()).unwrap(), t);
        }
    }

    #[test]
    fn text_order_matches_time_order() {
        let a = Timestamp::from_unix_ms(1_000).to_string();
        let b = Timestamp::from_unix_ms(1_001).to_string();
        assert!(a < b);
    }

    #[test]
    fn rejects_other_shapes() {
        for s in [
            "2023-11-14T22:13:20Z",
            "2023-11-14 22:13:20.123Z",
            "2023-11-14T22:13:20.123+00:00",
            "2023-13-14T22:13:20.123Z",
            "",
        ] {
            assert!(Timestamp::parse(s).is_err(), "{s}");
        }
    }
}
