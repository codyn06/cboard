//! Error taxonomy. Database triggers raise messages with a stable `CBnnn:` prefix; storage parses
//! them into [`DbCode`] (schema.sql header, spec section 3 "Error mapping").

use thiserror::Error;

/// Stable code prefix of a database `RAISE` message.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DbCode {
    /// Bad input (`CB400`).
    BadInput,
    /// Forbidden (`CB403`).
    Forbidden,
    /// Not found (`CB404`).
    NotFound,
    /// Conflict (`CB409`).
    Conflict,
    /// Quota exceeded (`CB413`).
    Quota,
    /// Project archived (`CB451`).
    ProjectArchived,
    /// Internal invariant broken: append-only row touched, head skipped a revision (`CB500`).
    Internal,
}

impl DbCode {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::BadInput => "CB400",
            Self::Forbidden => "CB403",
            Self::NotFound => "CB404",
            Self::Conflict => "CB409",
            Self::Quota => "CB413",
            Self::ProjectArchived => "CB451",
            Self::Internal => "CB500",
        }
    }

    /// Finds `CBnnn:` at the start of `message` (optionally after SQLite's
    /// `CHECK constraint failed: `) and returns the code with the text after the colon.
    pub fn parse_message(message: &str) -> Option<(Self, &str)> {
        let m = message
            .strip_prefix("CHECK constraint failed: ")
            .unwrap_or(message);
        let (head, rest) = m.split_once(':')?;
        let code = match head {
            "CB400" => Self::BadInput,
            "CB403" => Self::Forbidden,
            "CB404" => Self::NotFound,
            "CB409" => Self::Conflict,
            "CB413" => Self::Quota,
            "CB451" => Self::ProjectArchived,
            "CB500" => Self::Internal,
            _ => return None,
        };
        Some((code, rest))
    }
}

/// Errors from pure core logic.
#[derive(Debug, Error, PartialEq, Eq)]
pub enum CoreError {
    #[error("invalid id: {0}")]
    InvalidId(String),
    #[error("invalid timestamp: {0}")]
    InvalidTimestamp(String),
    #[error("invalid fractional index: {0}")]
    InvalidFracIndex(String),
    #[error("unknown {kind}: {value}")]
    UnknownVariant { kind: &'static str, value: String },
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_prefixes() {
        assert_eq!(
            DbCode::parse_message("CB451:project archived"),
            Some((DbCode::ProjectArchived, "project archived"))
        );
        assert_eq!(
            DbCode::parse_message("CHECK constraint failed: CB400:too_large"),
            Some((DbCode::BadInput, "too_large"))
        );
        assert_eq!(DbCode::parse_message("CB999:x"), None);
        assert_eq!(DbCode::parse_message("no prefix"), None);
    }
}
