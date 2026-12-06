//! Personal access tokens (migration 010, packages/api/src/tokens.ts). The secret is
//! `cbp_` + 43 base64url characters; only its SHA-256 hex is stored, so it is shown once.

use crate::{
    access::{hash_token, member_role},
    Db, DbError,
};
use cboard_core::{
    error::DbCode,
    policy::Scope,
    seams::IdGen,
    text::{js_trim, utf16_len},
    time::Timestamp,
};
use rusqlite::Connection;
use serde_json::{json, Value};

/// At most this many active tokens per member and project.
pub const MAX_ACTIVE_TOKENS: i64 = 25;
const MS_PER_DAY: i64 = 86_400_000;
const WRITE_SCOPES: [Scope; 3] = [
    Scope::GraphContribute,
    Scope::GraphContext,
    Scope::BoardWrite,
];

fn coded(code: DbCode, message: &str) -> DbError {
    DbError::coded(code, message)
}

fn base64url(bytes: &[u8]) -> String {
    const A: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";
    let mut out = String::with_capacity(bytes.len() * 4 / 3 + 1);
    for chunk in bytes.chunks(3) {
        let n = chunk
            .iter()
            .enumerate()
            .fold(0u32, |a, (i, b)| a | (u32::from(*b) << (16 - 8 * i)));
        for i in 0..=chunk.len() {
            out.push(A[((n >> (18 - 6 * i)) & 63) as usize] as char);
        }
    }
    out
}

/// A fresh secret: `cbp_` + base64url of 32 random bytes (43 characters).
fn new_secret() -> Result<String, DbError> {
    let mut bytes = [0u8; 32];
    getrandom::fill(&mut bytes)
        .map_err(|e| DbError::Setup(format!("no system randomness: {e}")))?;
    Ok(format!("cbp_{}", base64url(&bytes)))
}

/// Issues one token for the actor in a project: a new client (the label), a new grant (the scopes)
/// and the token (`cboard_issue_token`). Returns `{token, id, label, scopes, created_at,
/// expires_at}`; `token` is the only time the secret exists outside the caller.
#[allow(clippy::too_many_arguments)]
pub fn issue(
    db: &Db,
    ids: &dyn IdGen,
    now: Timestamp,
    actor: &str,
    project: &str,
    label: &str,
    scopes: &[String],
    days: i64,
) -> Result<Value, DbError> {
    let (actor, project) = (actor.to_ascii_lowercase(), project.to_ascii_lowercase());
    let secret = new_secret()?;
    db.write(|conn| {
        let role = member_role(conn, &project, &actor)?
            .ok_or_else(|| coded(DbCode::Forbidden, "not a member"))?;
        let label = js_trim(label);
        if !(1..=100).contains(&utf16_len(label)) {
            return Err(coded(DbCode::BadInput, "label must be 1 to 100 characters"));
        }
        let parsed: Vec<Scope> = scopes.iter().filter_map(|s| s.parse().ok()).collect();
        let distinct = scopes.iter().collect::<std::collections::HashSet<_>>().len();
        if scopes.is_empty() || parsed.len() != scopes.len() || distinct != scopes.len() {
            return Err(coded(DbCode::BadInput, "invalid scopes"));
        }
        let writer = matches!(role, cboard_core::policy::Role::Owner | cboard_core::policy::Role::Admin | cboard_core::policy::Role::Editor);
        if !writer && parsed.iter().any(|s| WRITE_SCOPES.contains(s)) {
            return Err(coded(DbCode::Forbidden, "viewers can only have read scopes"));
        }
        if !(1..=90).contains(&days) {
            return Err(coded(DbCode::BadInput, "token lifetime must be 1 to 90 days"));
        }
        let active: i64 = conn.query_row(
            "SELECT count(*) FROM access_tokens t JOIN agent_grants g ON g.id=t.grant_id
              WHERE g.project_id=?1 AND g.user_id=?2 AND t.revoked_at IS NULL
                AND g.revoked_at IS NULL AND t.expires_at > ?3",
            (&project, &actor, now.to_string()),
            |r| r.get(0),
        )?;
        if active >= MAX_ACTIVE_TOKENS {
            return Err(coded(DbCode::Conflict, "too many active tokens"));
        }
        let (client, grant, token) = (ids.new_id().to_string(), ids.new_id().to_string(), ids.new_id().to_string());
        let (created_at, expires_at) = (
            now.to_string(),
            Timestamp::from_unix_ms(now.unix_ms() + days * MS_PER_DAY).to_string(),
        );
        conn.execute(
            "INSERT INTO agent_clients(id, user_id, label) VALUES (?1,?2,?3)",
            (&client, &actor, label),
        )?;
        conn.execute(
            "INSERT INTO agent_grants(id, client_id, project_id, user_id, scopes) VALUES (?1,?2,?3,?4,?5)",
            (&grant, &client, &project, &actor, json!(scopes).to_string()),
        )?;
        conn.execute(
            "INSERT INTO access_tokens(id, grant_id, token_hash, expires_at, created_at) VALUES (?1,?2,?3,?4,?5)",
            (&token, &grant, hash_token(&secret), &expires_at, &created_at),
        )?;
        Ok(json!({
            "token": secret,
            "id": token,
            "label": label,
            "scopes": scopes,
            "created_at": created_at,
            "expires_at": expires_at,
        }))
    })
}

/// The caller's role and own tokens in the project, newest first (at most 100); members only.
pub fn list(
    conn: &Connection,
    now: Timestamp,
    actor: &str,
    project: &str,
) -> Result<Value, DbError> {
    let (actor, project) = (actor.to_ascii_lowercase(), project.to_ascii_lowercase());
    let role = member_role(conn, &project, &actor)?
        .ok_or_else(|| coded(DbCode::Forbidden, "not a member of this project"))?;
    let mut st = conn.prepare(
        "SELECT t.id, c.label, g.scopes, t.created_at, t.expires_at,
                coalesce(t.revoked_at, g.revoked_at),
                CASE WHEN t.revoked_at IS NOT NULL OR g.revoked_at IS NOT NULL THEN 'revoked'
                     WHEN t.expires_at <= ?3 THEN 'expired' ELSE 'active' END
           FROM access_tokens t JOIN agent_grants g ON g.id=t.grant_id
           JOIN agent_clients c ON c.id=g.client_id
          WHERE g.project_id=?1 AND g.user_id=?2
          ORDER BY t.created_at DESC, t.id DESC LIMIT 100",
    )?;
    let tokens = st
        .query_map((&project, &actor, now.to_string()), |r| {
            let scopes: String = r.get(2)?;
            Ok(json!({
                "id": r.get::<_, String>(0)?,
                "label": r.get::<_, String>(1)?,
                "scopes": serde_json::from_str::<Value>(&scopes).unwrap_or(Value::Null),
                "created_at": r.get::<_, String>(3)?,
                "expires_at": r.get::<_, String>(4)?,
                "revoked_at": r.get::<_, Option<String>>(5)?,
                "status": r.get::<_, String>(6)?,
            }))
        })?
        .collect::<Result<Vec<_>, _>>()?;
    Ok(json!({"your_role": role.as_str(), "tokens": tokens}))
}

/// Revokes one of the actor's own active tokens (`cboard_revoke_token`); false when there is none.
/// Takes effect on the next request: tokens are looked up per request.
pub fn revoke(
    db: &Db,
    now: Timestamp,
    actor: &str,
    project: &str,
    token: &str,
) -> Result<bool, DbError> {
    db.write(|conn| {
        let changed = conn.execute(
            "UPDATE access_tokens SET revoked_at=?1
              WHERE id=?2 AND revoked_at IS NULL AND expires_at > ?1
                AND grant_id IN (SELECT id FROM agent_grants WHERE project_id=?3 AND user_id=?4)",
            (
                now.to_string(),
                token.to_ascii_lowercase(),
                project.to_ascii_lowercase(),
                actor.to_ascii_lowercase(),
            ),
        )?;
        Ok(changed > 0)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn base64url_matches_known_vectors() {
        assert_eq!(base64url(b"foobar"), "Zm9vYmFy");
        assert_eq!(base64url(b"fo"), "Zm8");
        assert_eq!(base64url(&[0xfb, 0xff]), "-_8");
        assert_eq!(base64url(&[0u8; 32]).len(), 43);
    }

    #[test]
    fn secrets_have_the_documented_shape() {
        let s = new_secret().unwrap();
        assert_eq!(s.len(), 47);
        assert!(s.starts_with("cbp_"));
        assert!(s[4..]
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-'));
        assert_ne!(s, new_secret().unwrap());
    }
}
