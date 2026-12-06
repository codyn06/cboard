//! Access policy: a plain Rust equivalent of the live Cedar policy set in
//! `packages/access/src/policy.ts` (7 permit + 3 forbid rules; forbid wins).
//! Verified against every row of the 1a truth table.

use crate::error::CoreError;
use std::str::FromStr;

macro_rules! string_enum {
    ($(#[$m:meta])* $name:ident, $kind:literal, { $($var:ident => $s:literal),+ $(,)? }) => {
        $(#[$m])*
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
        pub enum $name { $($var),+ }
        impl $name {
            pub fn as_str(self) -> &'static str {
                match self { $(Self::$var => $s),+ }
            }
        }
        impl FromStr for $name {
            type Err = CoreError;
            fn from_str(s: &str) -> Result<Self, CoreError> {
                match s {
                    $($s => Ok(Self::$var),)+
                    _ => Err(CoreError::UnknownVariant { kind: $kind, value: s.to_owned() }),
                }
            }
        }
    };
}

string_enum!(
    /// Who is calling.
    PrincipalKind, "principal kind",
    { Anonymous => "anonymous", Human => "human", Agent => "agent" }
);
string_enum!(
    Action, "action",
    {
        GraphRead => "graph.read",
        GraphContribute => "graph.contribute",
        GraphPublish => "graph.publish",
        BoardRead => "board.read",
        BoardWrite => "board.write",
        JournalRead => "journal.read",
        JournalWrite => "journal.write",
    }
);
string_enum!(
    /// Access token scope.
    Scope, "scope",
    {
        GraphRead => "graph:read",
        GraphContribute => "graph:contribute",
        GraphContext => "graph:context",
        BoardRead => "board:read",
        BoardWrite => "board:write",
    }
);
string_enum!(
    /// Project membership role.
    Role, "role",
    { Owner => "owner", Admin => "admin", Editor => "editor", Viewer => "viewer" }
);
string_enum!(
    /// Which board/journal surface a resource belongs to.
    Surface, "surface",
    { Human => "human", Ai => "ai" }
);

#[derive(Debug, Clone, Copy)]
pub struct PolicyInput<'a> {
    pub kind: PrincipalKind,
    pub action: Action,
    /// Project is public.
    pub public: bool,
    pub member: bool,
    pub writer: bool,
    pub scopes: &'a [Scope],
    /// `None` behaves like Cedar's empty surface string: matches neither "human" nor "ai".
    pub surface: Option<Surface>,
}

/// True when the action is allowed.
pub fn decide(i: &PolicyInput<'_>) -> bool {
    use Action::*;
    use PrincipalKind::*;
    let has = |s: Scope| i.scopes.contains(&s);
    let (member, writer, public) = (i.member, i.writer, i.public);
    let agent = i.kind == Agent;
    let surface = i.surface;
    let (permit, forbid) = match i.action {
        GraphRead => (
            match i.kind {
                Anonymous => public,
                Human => member || public,
                Agent => public || (member && has(Scope::GraphRead)),
            },
            false,
        ),
        GraphContribute => (
            agent && writer && member && (has(Scope::GraphContribute) || has(Scope::GraphContext)),
            !agent,
        ),
        GraphPublish => (
            member && writer && (i.kind == Human || (agent && has(Scope::GraphContribute))),
            false,
        ),
        BoardRead => (
            match i.kind {
                Anonymous => public,
                Human => member || public,
                Agent => public || (member && has(Scope::BoardRead)),
            },
            false,
        ),
        BoardWrite => (
            agent && member && writer && has(Scope::BoardWrite) && surface == Some(Surface::Ai),
            !agent || surface != Some(Surface::Ai),
        ),
        JournalRead => (
            match i.kind {
                Anonymous => false,
                Human => member,
                Agent => member && (has(Scope::GraphRead) || has(Scope::BoardRead)),
            },
            false,
        ),
        JournalWrite => (
            (i.kind == Human && writer && surface == Some(Surface::Human))
                || (agent
                    && member
                    && writer
                    && has(Scope::GraphContribute)
                    && surface == Some(Surface::Ai)),
            (i.kind == Human && surface != Some(Surface::Human))
                || (agent && surface != Some(Surface::Ai))
                || i.kind == Anonymous,
        ),
    };
    permit && !forbid
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::Value;

    #[test]
    fn matches_every_row_of_the_cedar_truth_table() {
        let t: Value =
            serde_json::from_str(include_str!("../tests/fixtures/truth-table.json")).unwrap();
        let rows = t["rows"].as_array().unwrap();
        assert_eq!(rows.len() as u64, t["row_count"].as_u64().unwrap());
        assert!(rows.len() > 10_000);
        for r in rows {
            let scopes: Vec<Scope> = r[5]
                .as_str()
                .unwrap()
                .split(',')
                .filter(|s| !s.is_empty())
                .map(|s| s.parse().unwrap())
                .collect();
            let input = PolicyInput {
                kind: r[0].as_str().unwrap().parse().unwrap(),
                action: r[1].as_str().unwrap().parse().unwrap(),
                public: r[2].as_bool().unwrap(),
                member: r[3].as_bool().unwrap(),
                writer: r[4].as_bool().unwrap(),
                scopes: &scopes,
                surface: Some(r[6].as_str().unwrap().parse().unwrap()),
            };
            assert_eq!(decide(&input), r[7].as_bool().unwrap(), "{r}");
        }
    }

    #[test]
    fn enums_round_trip() {
        for s in ["graph.read", "journal.write", "board.write"] {
            assert_eq!(s.parse::<Action>().unwrap().as_str(), s);
        }
        assert!("nope".parse::<Role>().is_err());
    }
}
