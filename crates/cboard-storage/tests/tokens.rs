mod common;

use cboard_core::error::DbCode;
use cboard_storage::{
    access::{authenticate, hash_token, whoami, AccessError, Principal},
    tokens,
};
use common::{coded, Local};

fn s(v: &[&str]) -> Vec<String> {
    v.iter().map(|x| (*x).to_owned()).collect()
}

fn issue(
    l: &Local,
    who: &str,
    project: &str,
    label: &str,
    scopes: &[&str],
    days: i64,
) -> Result<serde_json::Value, cboard_storage::DbError> {
    tokens::issue(
        &l.db,
        &l.ids,
        l.tick(),
        who,
        project,
        label,
        &s(scopes),
        days,
    )
}

#[test]
fn tokens_issue_stores_only_the_hash_and_shows_the_secret_once() {
    let l = Local::new();
    let p = l.project("P");
    let t = issue(
        &l,
        &l.user,
        &p,
        "  ci  ",
        &["graph:read", "graph:contribute"],
        7,
    )
    .unwrap();
    let secret = t["token"].as_str().unwrap();
    assert_eq!(secret.len(), 47);
    assert!(secret.starts_with("cbp_"));
    assert_eq!(
        (t["label"].as_str(), t["scopes"].clone()),
        (
            Some("ci"),
            serde_json::json!(["graph:read", "graph:contribute"])
        )
    );
    let stored: String =
        l.db.writer()
            .query_row(
                "SELECT token_hash FROM access_tokens WHERE id=?1",
                [t["id"].as_str().unwrap()],
                |r| r.get(0),
            )
            .unwrap();
    assert_eq!(stored, hash_token(secret));
    assert_eq!(stored.len(), 64);
    // Seven days after the clock value used for the insert.
    let created = cboard_core::time::Timestamp::parse(t["created_at"].as_str().unwrap()).unwrap();
    let expires = cboard_core::time::Timestamp::parse(t["expires_at"].as_str().unwrap()).unwrap();
    assert_eq!(expires.unix_ms() - created.unix_ms(), 7 * 86_400_000);
    // The secret is nowhere in the database.
    let dump: i64 = l.count(&format!("SELECT (SELECT count(*) FROM access_tokens WHERE token_hash='{secret}') + (SELECT count(*) FROM agent_clients WHERE label='{secret}')"));
    assert_eq!(dump, 0);
    // And it authenticates.
    let who = authenticate(
        &l.db.writer(),
        l.tick(),
        Some(&format!("Bearer {secret}")),
        Some(&p),
    )
    .unwrap();
    assert!(matches!(who, Principal::Agent(a) if a.user_id == l.user));
}

#[test]
fn tokens_issue_validates_label_scopes_days_and_membership() {
    let l = Local::new();
    let p = l.project("P");
    let viewer = l.new_user();
    let stranger = l.new_user();
    l.add_member(&p, &viewer, "viewer");
    let e = |r| coded(r);
    assert_eq!(
        e(issue(&l, &l.user, &p, " ", &["graph:read"], 7)),
        (DbCode::BadInput, "label must be 1 to 100 characters".into())
    );
    assert_eq!(
        e(issue(&l, &l.user, &p, &"x".repeat(101), &["graph:read"], 7)).0,
        DbCode::BadInput
    );
    assert!(issue(&l, &l.user, &p, &"x".repeat(100), &["graph:read"], 7).is_ok());
    for bad in [
        &[][..],
        &["graph:read", "graph:read"],
        &["admin"],
        &["graph:read", "nope"],
        &["Graph:Read"],
    ] {
        assert_eq!(
            e(issue(&l, &l.user, &p, "x", bad, 7)),
            (DbCode::BadInput, "invalid scopes".into()),
            "{bad:?}"
        );
    }
    for days in [0, 91, -1] {
        assert_eq!(
            e(issue(&l, &l.user, &p, "x", &["graph:read"], days)),
            (
                DbCode::BadInput,
                "token lifetime must be 1 to 90 days".into()
            )
        );
    }
    assert!(issue(&l, &l.user, &p, "x", &["graph:read"], 1).is_ok());
    assert!(issue(&l, &l.user, &p, "x", &["graph:read"], 90).is_ok());
    assert_eq!(
        e(issue(&l, &stranger, &p, "x", &["graph:read"], 7)),
        (DbCode::Forbidden, "not a member".into())
    );
    // Viewers get read scopes only.
    assert!(issue(&l, &viewer, &p, "x", &["graph:read", "board:read"], 7).is_ok());
    for w in ["graph:contribute", "graph:context", "board:write"] {
        assert_eq!(
            e(issue(&l, &viewer, &p, "x", &["graph:read", w], 7)),
            (
                DbCode::Forbidden,
                "viewers can only have read scopes".into()
            )
        );
    }
    // Every valid scope is accepted for an owner.
    let all = [
        "graph:read",
        "graph:contribute",
        "graph:context",
        "board:read",
        "board:write",
    ];
    assert_eq!(
        issue(&l, &l.user, &p, "all", &all, 30).unwrap()["scopes"]
            .as_array()
            .unwrap()
            .len(),
        5
    );
}

#[test]
fn tokens_active_cap_is_25_and_revoked_or_expired_do_not_count() {
    let l = Local::new();
    let p = l.project("P");
    let mut ids = Vec::new();
    for i in 0..25 {
        ids.push(
            issue(&l, &l.user, &p, &format!("t{i}"), &["graph:read"], 1).unwrap()["id"]
                .as_str()
                .unwrap()
                .to_owned(),
        );
    }
    assert_eq!(
        coded(issue(&l, &l.user, &p, "26", &["graph:read"], 7)),
        (DbCode::Conflict, "too many active tokens".into())
    );
    // Another project and another member have their own allowance.
    let q = l.project("Q");
    assert!(issue(&l, &l.user, &q, "ok", &["graph:read"], 7).is_ok());
    assert!(tokens::revoke(&l.db, l.tick(), &l.user, &p, &ids[0]).unwrap());
    assert!(issue(&l, &l.user, &p, "26", &["graph:read"], 7).is_ok());
    assert_eq!(
        coded(issue(&l, &l.user, &p, "27", &["graph:read"], 7)).0,
        DbCode::Conflict
    );
    // One-day tokens expire: after two days the allowance is free again.
    for _ in 0..172_800 {
        l.tick();
    }
    assert!(issue(&l, &l.user, &p, "later", &["graph:read"], 7).is_ok());
}

#[test]
fn tokens_list_reports_status_role_and_order() {
    let l = Local::new();
    let p = l.project("P");
    issue(&l, &l.user, &p, "a", &["graph:read"], 1).unwrap();
    issue(&l, &l.user, &p, "b", &["board:read"], 30).unwrap();
    let c = issue(&l, &l.user, &p, "c", &["graph:read"], 30).unwrap();
    assert!(tokens::revoke(&l.db, l.tick(), &l.user, &p, c["id"].as_str().unwrap()).unwrap());
    let now = |extra_s: i64| {
        cboard_core::time::Timestamp::from_unix_ms(l.now().unix_ms() + extra_s * 1000)
    };
    let v = tokens::list(&l.db.writer(), now(0), &l.user, &p).unwrap();
    assert_eq!(v["your_role"], "owner");
    let rows = v["tokens"].as_array().unwrap();
    let got: Vec<_> = rows
        .iter()
        .map(|r| (r["label"].as_str().unwrap(), r["status"].as_str().unwrap()))
        .collect();
    assert_eq!(
        got,
        [("c", "revoked"), ("b", "active"), ("a", "active")],
        "newest first"
    );
    assert!(!rows[0]["revoked_at"].is_null() && rows[1]["revoked_at"].is_null());
    assert_eq!(rows[2]["scopes"], serde_json::json!(["graph:read"]));
    assert!(rows[1].get("token").is_none(), "the secret is never listed");
    let later = tokens::list(&l.db.writer(), now(2 * 86_400), &l.user, &p).unwrap();
    assert_eq!(later["tokens"][2]["status"], "expired");
    assert_eq!(later["tokens"][1]["status"], "active");
    let stranger = l.new_user();
    assert_eq!(
        coded(tokens::list(&l.db.writer(), now(0), &stranger, &p)).0,
        DbCode::Forbidden
    );
    // Members see only their own tokens.
    let viewer = l.new_user();
    l.add_member(&p, &viewer, "viewer");
    let v = tokens::list(&l.db.writer(), now(0), &viewer, &p).unwrap();
    assert_eq!(
        (
            v["your_role"].as_str(),
            v["tokens"].as_array().unwrap().len()
        ),
        (Some("viewer"), 0)
    );
}

#[test]
fn tokens_revoke_applies_to_the_next_request_and_only_to_own_active_tokens() {
    let l = Local::new();
    let p = l.project("P");
    let t = issue(&l, &l.user, &p, "x", &["graph:read"], 7).unwrap();
    let (id, header) = (
        t["id"].as_str().unwrap().to_owned(),
        format!("Bearer {}", t["token"].as_str().unwrap()),
    );
    let other = l.new_user();
    l.add_member(&p, &other, "editor");
    assert!(
        !tokens::revoke(&l.db, l.tick(), &other, &p, &id).unwrap(),
        "not the owner of the token"
    );
    let q = l.project("Q");
    assert!(
        !tokens::revoke(&l.db, l.tick(), &l.user, &q, &id).unwrap(),
        "wrong project"
    );
    assert!(authenticate(&l.db.writer(), l.tick(), Some(&header), None).is_ok());
    assert!(tokens::revoke(&l.db, l.tick(), &l.user, &p, &id.to_uppercase()).unwrap());
    assert!(
        !tokens::revoke(&l.db, l.tick(), &l.user, &p, &id).unwrap(),
        "already revoked"
    );
    let e = authenticate(&l.db.writer(), l.tick(), Some(&header), None).unwrap_err();
    assert!(
        matches!(
            e,
            AccessError::Denied {
                status: 401,
                code: "invalid_token",
                ..
            }
        ),
        "{e:?}"
    );
    assert!(
        !tokens::revoke(&l.db, l.tick(), &l.user, &p, &l.ids_str()).unwrap(),
        "unknown id"
    );
}

#[test]
fn tokens_authenticate_and_whoami_report_role_scopes_and_lifetime() {
    let l = Local::new();
    let p = l.project("Named");
    let ro = issue(&l, &l.user, &p, "ro", &["graph:read"], 30).unwrap();
    let rw = issue(&l, &l.user, &p, "rw", &["graph:read", "board:write"], 3).unwrap();
    let now = l.tick();
    let conn = l.db.writer();
    let auth = |t: &serde_json::Value, project: Option<&str>| {
        authenticate(
            &conn,
            now,
            Some(&format!("Bearer {}", t["token"].as_str().unwrap())),
            project,
        )
    };
    let ro_p = auth(&ro, Some(&p)).unwrap();
    let w = whoami(&conn, now, &ro_p).unwrap();
    assert_eq!(
        (
            w["project"]["id"].as_str(),
            w["project"]["title"].as_str(),
            w["role"].as_str()
        ),
        (Some(p.as_str()), Some("Named"), Some("owner"))
    );
    assert_eq!(
        (
            w["scopes"].clone(),
            w["readOnly"].as_bool(),
            w["daysRemaining"].as_i64()
        ),
        (serde_json::json!(["graph:read"]), Some(true), Some(29))
    );
    assert_eq!(w["expiresAt"], ro["expires_at"]);
    let w = whoami(&conn, now, &auth(&rw, None).unwrap()).unwrap();
    assert_eq!(
        (w["readOnly"].as_bool(), w["daysRemaining"].as_i64()),
        (Some(false), Some(2))
    );
    // Past expiry the token is invalid, not zero days.
    let late = cboard_core::time::Timestamp::from_unix_ms(now.unix_ms() + 4 * 86_400_000);
    assert!(matches!(
        whoami(&conn, late, &auth(&rw, None).unwrap()),
        Err(AccessError::Denied { status: 401, .. })
    ));
    // Header rules.
    assert_eq!(
        authenticate(&conn, now, None, None).unwrap(),
        Principal::Anonymous
    );
    let q = l.ids_str();
    assert!(matches!(
        auth(&ro, Some(&q)),
        Err(AccessError::Denied {
            status: 403,
            code: "forbidden",
            ..
        })
    ));
    let wrong_secret = format!("Bearer cbp_{}", "A".repeat(43));
    let double_space = format!("Bearer  {}", ro["token"].as_str().unwrap());
    for h in [
        "",
        "Bearer",
        "Bearer cbp_short",
        "Basic x",
        "bearer cbp_",
        &wrong_secret,
        &double_space,
    ] {
        let r = authenticate(&conn, now, Some(h), None);
        assert!(
            matches!(
                r,
                Err(AccessError::Denied {
                    status: 401,
                    code: "invalid_token",
                    ..
                })
            ),
            "{h:?}"
        );
    }
    // Case-insensitive scheme, as the Node regex.
    let lower = format!("bearer {}", ro["token"].as_str().unwrap());
    assert!(authenticate(&conn, now, Some(&lower), None).is_ok());
    // A token whose member was removed stops working.
    conn.execute(
        "UPDATE project_members SET removed_at='2027-01-01T00:00:00.000Z' WHERE project_id=?1",
        [&p],
    )
    .unwrap();
    assert!(auth(&ro, None).is_err());
}
