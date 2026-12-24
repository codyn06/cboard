//! Membership, bearer authentication and authorization (packages/access/src/index.ts).
//!
//! A single local user owns every project (spec section 2), but the full policy is kept: humans,
//! agents with scoped tokens and anonymous readers go through the same `authorize`.

use crate::DbError;
use cboard_core::{
    error::DbCode,
    graph::documents::is_uuid_shape,
    policy::{decide, Action, PolicyInput, PrincipalKind, Role, Scope, Surface},
    time::Timestamp,
};
use rusqlite::{Connection, OptionalExtension, ToSql};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};

/// Scopes that make a token writable (`WRITE_SCOPES`); a token without one is `readOnly`.
const WRITE_SCOPES: [Scope; 3] = [
    Scope::GraphContribute,
    Scope::GraphContext,
    Scope::BoardWrite,
];

/// Full scope set granted to the local tokenless MCP agent.
pub const ALL_SCOPES: [Scope; 5] = [
    Scope::GraphRead,
    Scope::GraphContribute,
    Scope::GraphContext,
    Scope::BoardRead,
    Scope::BoardWrite,
];

/// The Node `AccessError` (an HTTP status plus a stable code) or a typed database error.
#[derive(Debug, thiserror::Error)]
pub enum AccessError {
    #[error("{status} {code}: {message}")]
    Denied {
        status: u16,
        code: &'static str,
        message: String,
    },
    #[error(transparent)]
    Db(#[from] DbError),
}

impl AccessError {
    pub fn new(status: u16, code: &'static str) -> Self {
        Self::Denied {
            status,
            code,
            message: code.to_owned(),
        }
    }

    pub fn with_message(status: u16, code: &'static str, message: impl Into<String>) -> Self {
        Self::Denied {
            status,
            code,
            message: message.into(),
        }
    }
}

impl From<rusqlite::Error> for AccessError {
    fn from(e: rusqlite::Error) -> Self {
        Self::Db(e.into())
    }
}

/// An authenticated token: the agent client, the user it acts for, and what it may do.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Agent {
    pub id: String,
    pub user_id: String,
    pub token_id: String,
    pub grant_id: String,
    pub scopes: Vec<Scope>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Principal {
    Anonymous,
    Human {
        id: String,
    },
    Agent(Agent),
    /// Tokenless local MCP agent acting on behalf of the single local user.
    LocalAgent {
        id: String,
        user_id: String,
    },
}

impl Principal {
    pub fn kind(&self) -> PrincipalKind {
        match self {
            Self::Anonymous => PrincipalKind::Anonymous,
            Self::Human { .. } => PrincipalKind::Human,
            Self::Agent(_) | Self::LocalAgent { .. } => PrincipalKind::Agent,
        }
    }

    pub fn agent_id(&self) -> Option<&str> {
        match self {
            Self::Agent(a) => Some(&a.id),
            Self::LocalAgent { id, .. } => Some(id),
            Self::Anonymous | Self::Human { .. } => None,
        }
    }

    pub fn agent_scopes(&self) -> Option<&[Scope]> {
        match self {
            Self::Agent(a) => Some(&a.scopes),
            Self::LocalAgent { .. } => Some(&ALL_SCOPES),
            Self::Anonymous | Self::Human { .. } => None,
        }
    }
}

/// What `authorize` decided about one project for one principal.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProjectAccess {
    pub id: String,
    pub title: String,
    pub visibility: String,
    pub owner_id: String,
    pub read_context: bool,
    pub archived: bool,
}

impl ProjectAccess {
    /// The item of `GET /v1/graph/projects`.
    pub fn to_json(&self) -> Value {
        json!({
            "id": self.id,
            "title": self.title,
            "visibility": self.visibility,
            "readContext": self.read_context,
            "owner_id": self.owner_id,
            "archived": self.archived,
        })
    }

    /// The item of `GET /v1/graph/projects?include_metrics=true`.
    /// Omits `page_count`, `note_count`, and `synced` when `include_private == false`.
    pub fn to_json_with_metrics(&self, metrics: &ProjectMetrics, include_private: bool) -> Value {
        let mut obj = serde_json::Map::new();
        obj.insert("id".into(), json!(self.id));
        obj.insert("title".into(), json!(self.title));
        obj.insert("visibility".into(), json!(self.visibility));
        obj.insert("readContext".into(), json!(self.read_context));
        obj.insert("owner_id".into(), json!(self.owner_id));
        obj.insert("archived".into(), json!(self.archived));
        obj.insert("updated_at".into(), json!(metrics.updated_at));
        if include_private {
            obj.insert("page_count".into(), json!(metrics.page_count));
            obj.insert("note_count".into(), json!(metrics.note_count));
        }
        obj.insert("graph_node_count".into(), json!(metrics.graph_node_count));
        if include_private {
            obj.insert("synced".into(), json!(metrics.synced));
        }
        Value::Object(obj)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ProjectMetrics {
    pub updated_at: Option<String>,
    pub page_count: usize,
    pub note_count: usize,
    pub graph_node_count: usize,
    pub synced: bool,
}

/// Lightweight per-project counts and activity timestamp for opt-in project listings.
pub fn project_metrics(
    conn: &Connection,
    project_id: &str,
    include_private: bool,
) -> Result<ProjectMetrics, AccessError> {
    let (page_count, note_count, graph_node_count, synced, updated_at): (
        i64,
        i64,
        i64,
        bool,
        Option<String>,
    ) = if include_private {
        let page_count: i64 = conn.query_row(
            "SELECT COUNT(*) FROM scene_nodes
              WHERE project_id = ?1
                AND valid = 1
                AND kind = 'SpatialCanvas'
                AND parent_id IS NULL
                AND json_extract(meta, '$.legacy_id') IS NULL",
            [project_id],
            |r| r.get(0),
        )?;
        let note_count: i64 = conn.query_row(
            "SELECT COUNT(*) FROM scene_nodes
              WHERE project_id = ?1
                AND valid = 1
                AND kind = 'NotebookDoc'
                AND parent_id IS NULL",
            [project_id],
            |r| r.get(0),
        )?;
        let graph_node_count: i64 = conn.query_row(
            "SELECT COUNT(*) FROM graph_node_heads h
               JOIN graph_nodes n
                 ON n.project_id = h.project_id
                AND n.id = h.id
                AND n.revision = h.revision
              WHERE h.project_id = ?1
                AND n.lifecycle = 'active'",
            [project_id],
            |r| r.get(0),
        )?;
        let synced: bool = conn.query_row(
            "SELECT EXISTS (SELECT 1 FROM project_sync_rooms WHERE project_id = ?1)",
            [project_id],
            |r| r.get(0),
        )?;
        let updated_at: Option<String> = conn.query_row(
            "SELECT MAX(ts) FROM (
               SELECT MAX(updated_at) AS ts FROM project_crdt_state WHERE project_id = ?1
               UNION ALL
               SELECT MAX(created_at) AS ts FROM project_crdt_oplog WHERE project_id = ?1
               UNION ALL
               SELECT MAX(created_at) AS ts FROM graph_contributions WHERE project_id = ?1
               UNION ALL
               SELECT MAX(created_at) AS ts FROM whiteboards WHERE project_id = ?1
               UNION ALL
               SELECT MAX(updated_at) AS ts FROM journal_entries WHERE project_id = ?1
               UNION ALL
               SELECT MAX(at) AS ts FROM project_lifecycle_events WHERE project_id = ?1
               UNION ALL
               SELECT MAX(updated_at) AS ts FROM project_sync_rooms WHERE project_id = ?1
             )",
            [project_id],
            |r| r.get(0),
        )?;
        (page_count, note_count, graph_node_count, synced, updated_at)
    } else {
        let pub_pred = crate::graph::visibility::public_visible("n", "t");
        let (graph_node_count, updated_at): (i64, Option<String>) = conn.query_row(
            &format!(
                "SELECT COUNT(*), MAX(n.created_at) FROM graph_node_heads h
                   JOIN graph_nodes n
                     ON n.project_id = h.project_id
                    AND n.id = h.id
                    AND n.revision = h.revision
                   JOIN graph_node_types t
                     ON t.type = n.type
                  WHERE h.project_id = ?1
                    AND n.lifecycle = 'active'
                    AND {pub_pred}"
            ),
            [project_id],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )?;
        (0, 0, graph_node_count, false, updated_at)
    };
    Ok(ProjectMetrics {
        updated_at,
        page_count: page_count.max(0) as usize,
        note_count: note_count.max(0) as usize,
        graph_node_count: graph_node_count.max(0) as usize,
        synced,
    })
}

/// SHA-256 of the token text as lowercase hex: the only form that is stored.
pub fn hash_token(token: &str) -> String {
    use std::fmt::Write;
    Sha256::digest(token.as_bytes())
        .iter()
        .fold(String::with_capacity(64), |mut s, b| {
            let _ = write!(s, "{b:02x}");
            s
        })
}

/// `SELECT role` of an active member (`cboard_member_role`).
pub fn member_role(
    conn: &Connection,
    project: &str,
    user: &str,
) -> Result<Option<Role>, rusqlite::Error> {
    let role: Option<String> = conn
        .query_row(
            "SELECT role FROM project_members WHERE project_id=?1 AND user_id=?2 AND removed_at IS NULL",
            (project, user),
            |r| r.get(0),
        )
        .optional()?;
    Ok(role.and_then(|r| r.parse().ok()))
}

/// `cboard_assert_project_writable`: CB451 when the project is archived (the triggers are the backstop).
pub fn assert_writable(conn: &Connection, project: &str) -> Result<(), DbError> {
    let archived: bool = conn
        .query_row(
            "SELECT EXISTS (SELECT 1 FROM projects WHERE id=?1 AND archived_at IS NOT NULL)",
            [project],
            |r| r.get(0),
        )
        .map_err(DbError::from)?;
    if archived {
        return Err(DbError::coded(DbCode::ProjectArchived, "PROJECT_ARCHIVED"));
    }
    Ok(())
}

struct ActiveToken {
    agent: Agent,
    project_id: String,
    expires_at: String,
    role: String,
}

/// An unrevoked, unexpired token whose grant, client and membership are all still valid.
/// `?1` is the clock; `filter` adds conditions on `?2..`.
fn active_token(
    conn: &Connection,
    now: Timestamp,
    filter: &str,
    params: &[&dyn ToSql],
) -> Result<Option<ActiveToken>, rusqlite::Error> {
    let sql = format!(
        "SELECT c.id, g.user_id, t.id, g.id, g.scopes, g.project_id, t.expires_at, m.role
           FROM access_tokens t JOIN agent_grants g ON g.id=t.grant_id
           JOIN agent_clients c ON c.id=g.client_id AND c.user_id=g.user_id
           JOIN project_members m ON m.project_id=g.project_id AND m.user_id=g.user_id
          WHERE t.revoked_at IS NULL AND g.revoked_at IS NULL AND t.expires_at > ?1
            AND m.removed_at IS NULL {filter}"
    );
    let now = now.to_string();
    let mut all: Vec<&dyn ToSql> = vec![&now];
    all.extend_from_slice(params);
    conn.query_row(&sql, all.as_slice(), |r| {
        let scopes: String = r.get(4)?;
        let scopes: Vec<String> = serde_json::from_str(&scopes).unwrap_or_default();
        Ok(ActiveToken {
            agent: Agent {
                id: r.get(0)?,
                user_id: r.get(1)?,
                token_id: r.get(2)?,
                grant_id: r.get(3)?,
                scopes: scopes.iter().filter_map(|s| s.parse().ok()).collect(),
            },
            project_id: r.get(5)?,
            expires_at: r.get(6)?,
            role: r.get(7)?,
        })
    })
    .optional()
}

/// `Bearer cbp_<43 base64url>` (case-insensitive, as the Node regex): the token text.
fn bearer_token(header: &str) -> Option<&str> {
    header
        .get(..7)
        .filter(|p| p.eq_ignore_ascii_case("Bearer "))?;
    let token = &header[7..];
    let prefix_ok = token
        .get(..4)
        .is_some_and(|p| p.eq_ignore_ascii_case("cbp_"));
    (token.len() == 47
        && prefix_ok
        && token[4..]
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-'))
    .then_some(token)
}

/// Resolves an `Authorization` header. No header: anonymous. With `project_id` (a `/mcp/p/<id>` URL)
/// the token must belong to that project. Only personal tokens exist locally (no OAuth).
pub fn authenticate(
    conn: &Connection,
    now: Timestamp,
    authorization: Option<&str>,
    project_id: Option<&str>,
) -> Result<Principal, AccessError> {
    let Some(header) = authorization else {
        return Ok(Principal::Anonymous);
    };
    let invalid = || AccessError::new(401, "invalid_token");
    let token = bearer_token(header).ok_or_else(invalid)?;
    let hash = hash_token(token);
    let row = active_token(conn, now, "AND t.token_hash=?2", &[&hash])?.ok_or_else(invalid)?;
    if project_id.is_some_and(|p| row.project_id != p.to_ascii_lowercase()) {
        return Err(AccessError::with_message(
            403,
            "forbidden",
            "This token belongs to another project. Use the URL of its own project.",
        ));
    }
    Ok(Principal::Agent(row.agent))
}

/// Decides whether `principal` may perform `action` on the project (`AccessService.authorize`).
/// Errors: 404 not_found (outsiders and unknown ids), 403 forbidden (visible but not allowed),
/// 401 invalid_token (a token that is no longer valid), 409 PROJECT_ARCHIVED (writes to an archived
/// project, checked after the policy so outsiders still see 404).
pub fn authorize(
    conn: &Connection,
    now: Timestamp,
    principal: &Principal,
    project_id: &str,
    action: Action,
    surface: Option<Surface>,
) -> Result<ProjectAccess, AccessError> {
    let not_found = || AccessError::new(404, "not_found");
    if !is_uuid_shape(project_id) {
        return Err(not_found());
    }
    let project_id = project_id.to_ascii_lowercase();
    let mut scopes: Vec<Scope> = Vec::new();
    let mut user_id: Option<String> = match principal {
        Principal::Human { id } => Some(id.clone()),
        Principal::LocalAgent { user_id, .. } => {
            scopes = ALL_SCOPES.to_vec();
            Some(user_id.clone())
        }
        _ => None,
    };
    if let Principal::Agent(a) = principal {
        let ids = [&a.id, &a.user_id, &a.token_id, &a.grant_id];
        if !ids.iter().all(|i| is_uuid_shape(i)) {
            return Err(AccessError::new(401, "invalid_token"));
        }
        let grant = active_token(
            conn,
            now,
            "AND t.id=?2 AND g.id=?3 AND c.id=?4 AND g.user_id=?5",
            &[&a.token_id, &a.grant_id, &a.id, &a.user_id],
        )?
        .ok_or_else(|| AccessError::new(401, "invalid_token"))?;
        // A token for another project carries no rights here: only an anonymous reader's rights on
        // a public project (no membership, no scopes).
        if grant.project_id == project_id {
            scopes = grant.agent.scopes;
            user_id = Some(grant.agent.user_id);
        }
    }
    let user_id = match user_id {
        Some(u) if !is_uuid_shape(&u) => return Err(not_found()),
        Some(u) => Some(u.to_ascii_lowercase()),
        None => None,
    };
    let (title, visibility, owner_id, archived_at, role): (String, String, String, Option<String>, Option<String>) =
        conn.query_row(
            "SELECT p.title, p.visibility, p.owner_id, p.archived_at, m.role FROM projects p
               LEFT JOIN project_members m ON m.project_id=p.id AND m.user_id=?2 AND m.removed_at IS NULL
              WHERE p.id=?1",
            (&project_id, &user_id),
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)),
        )
        .optional()?
        .ok_or_else(not_found)?;
    let member = role.is_some();
    let writer = matches!(role.as_deref(), Some("owner" | "admin" | "editor"));
    let public = visibility == "public";
    let kind = principal.kind();
    let allowed = decide(&PolicyInput {
        kind,
        action,
        public,
        member,
        writer,
        scopes: &scopes,
        surface,
    });
    if !allowed {
        let read = match action {
            Action::BoardRead | Action::BoardWrite => Action::BoardRead,
            Action::JournalRead | Action::JournalWrite => Action::JournalRead,
            _ => Action::GraphRead,
        };
        let visible = decide(&PolicyInput {
            kind,
            action: read,
            public,
            member,
            writer: false,
            scopes: &scopes,
            surface: None,
        });
        return Err(if visible {
            AccessError::new(403, "forbidden")
        } else {
            not_found()
        });
    }
    let is_write = matches!(
        action,
        Action::GraphContribute | Action::GraphPublish | Action::BoardWrite | Action::JournalWrite
    );
    if archived_at.is_some() && is_write {
        return Err(AccessError::new(409, "PROJECT_ARCHIVED"));
    }
    Ok(ProjectAccess {
        id: project_id,
        title,
        visibility,
        owner_id,
        read_context: member
            && (kind == PrincipalKind::Human
                || (kind == PrincipalKind::Agent && scopes.contains(&Scope::GraphRead))),
        archived: archived_at.is_some(),
    })
}

/// What the calling token is: its project, role, scopes and lifetime. A valid token is enough.
pub fn whoami(
    conn: &Connection,
    now: Timestamp,
    principal: &Principal,
) -> Result<Value, AccessError> {
    let invalid = || AccessError::new(401, "invalid_token");
    let Principal::Agent(a) = principal else {
        return Err(invalid());
    };
    if !is_uuid_shape(&a.token_id) {
        return Err(invalid());
    }
    let row = active_token(conn, now, "AND t.id=?2", &[&a.token_id])?.ok_or_else(invalid)?;
    let title: String = conn.query_row(
        "SELECT title FROM projects WHERE id=?1",
        [&row.project_id],
        |r| r.get(0),
    )?;
    let ms_left = Timestamp::parse(&row.expires_at).map_or(0, |t| t.unix_ms() - now.unix_ms());
    let scopes = &row.agent.scopes;
    Ok(json!({
        "project": {"id": row.project_id, "title": title},
        "role": row.role,
        "scopes": scopes.iter().map(|s| s.as_str()).collect::<Vec<_>>(),
        "expiresAt": row.expires_at,
        "daysRemaining": (ms_left / 86_400_000).max(0),
        "readOnly": !scopes.iter().any(|s| WRITE_SCOPES.contains(s)),
    }))
}

/// Projects the principal can read: a token sees its own project, everyone else every project
/// they may read (members' and public ones). Order is by project id.
pub fn list_projects(
    conn: &Connection,
    now: Timestamp,
    principal: &Principal,
) -> Result<Vec<ProjectAccess>, AccessError> {
    let ids: Vec<String> = match principal {
        Principal::Agent(a) => conn
            .prepare("SELECT project_id FROM agent_grants WHERE id=?1")?
            .query_map([&a.grant_id], |r| r.get(0))?
            .collect::<Result<_, _>>()?,
        _ => conn
            .prepare("SELECT id FROM projects ORDER BY id")?
            .query_map([], |r| r.get(0))?
            .collect::<Result<_, _>>()?,
    };
    let mut out = Vec::new();
    for id in ids {
        match authorize(conn, now, principal, &id, Action::GraphRead, None) {
            Ok(p) => out.push(p),
            Err(AccessError::Denied { status: 404, .. }) => {}
            Err(e) => return Err(e),
        }
    }
    Ok(out)
}
