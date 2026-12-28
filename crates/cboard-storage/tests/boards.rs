//! Board storage (ticket 3c): the human ops batch (accept, stale, duplicate, tie bump, per-element
//! rejects), the guards for agents, files and the quota.

use cboard_core::{
    board::{wire_element, Mode, WireElement, MAX_ELEMENT_BYTES},
    error::DbCode,
    ids::Id,
    seams::SystemIdGen,
    time::Timestamp,
};
use cboard_storage::{
    boards::{self, ApplyResult, FileWrite},
    migrate::migrate,
    projects, users, Db, DbError,
};
use serde_json::{json, Value};

const NOW: i64 = 1_800_000_000_000;

fn now() -> Timestamp {
    Timestamp::from_unix_ms(NOW)
}

struct W {
    db: Db,
    _dir: tempfile::TempDir,
    owner: String,
    human: String,
    ai: String,
    project: String,
}

fn world() -> W {
    let dir = tempfile::tempdir().unwrap();
    let db = Db::open(dir.path().join("b.db")).unwrap();
    migrate(&db).unwrap();
    let owner = Id::new_v7().to_string();
    db.write(|c| users::create(c, now(), &owner, None, Some("Owner")))
        .unwrap();
    let project = projects::create(&db, &SystemIdGen, now(), &owner, "Boards", "private").unwrap()
        ["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let conn = db.reader().unwrap();
    let board = |s: &str| -> String {
        conn.query_row(
            "SELECT id FROM whiteboards WHERE project_id=?1 AND surface=?2",
            (&project, s),
            |r| r.get(0),
        )
        .unwrap()
    };
    let (human, ai) = (board("human"), board("ai"));
    drop(conn);
    W {
        db,
        _dir: dir,
        owner,
        human,
        ai,
        project,
    }
}

fn el(id: &str, version: i64, nonce: i64, extra: Value) -> WireElement {
    let mut v = json!({"id": id, "type": "rectangle", "version": version, "versionNonce": nonce,
                       "index": "a0", "isDeleted": false});
    for (k, x) in extra.as_object().unwrap() {
        v[k] = x.clone();
    }
    wire_element(&v).unwrap()
}

fn apply(w: &W, board: &str, elements: &[WireElement]) -> Value {
    match w
        .db
        .write(|c| boards::apply_ops(c, now(), board, &w.owner, "op", elements))
        .unwrap()
    {
        ApplyResult::Applied { ack, .. } => ack,
        ApplyResult::Refused { mode } => panic!("refused: {mode:?}"),
    }
}

#[test]
fn boards_ops_accept_stale_duplicate_and_tie() {
    let w = world();
    let ack = apply(
        &w,
        &w.human,
        &[el("a", 1, 7, json!({})), el("b", 1, 7, json!({}))],
    );
    assert_eq!(ack["seq"], 2);
    assert_eq!(
        ack["accepted"],
        json!([{"id": "a", "version": 1}, {"id": "b", "version": 1}])
    );
    // Same version, higher nonce, same kind: stale with the stored copy.
    let ack = apply(&w, &w.human, &[el("a", 1, 9, json!({}))]);
    assert_eq!(ack["rejected"][0]["reason"], "stale");
    assert_eq!(ack["rejected"][0]["current"]["versionNonce"], 7);
    // An identical resend is a duplicate: accepted, nothing written.
    let ack = apply(&w, &w.human, &[el("a", 1, 7, json!({}))]);
    assert_eq!(
        (ack["seq"].clone(), ack["accepted"].clone()),
        (json!(2), json!([{"id": "a", "version": 1}]))
    );
    // Lower nonce wins a same-kind tie and is stored one version up.
    let ack = apply(&w, &w.human, &[el("a", 1, 3, json!({"x": 5}))]);
    assert_eq!(ack["accepted"][0]["version"], 2);
    assert_eq!(ack["accepted"][0]["element"]["x"], 5);
    assert_eq!(ack["seq"], 3);
    let conn = w.db.reader().unwrap();
    let snap = boards::snapshot(&conn, &w.human, Some(2)).unwrap();
    assert_eq!(snap.elements.len(), 1);
    assert_eq!(
        snap.meta["a"],
        json!({"authorKind": "human", "lastEditorKind": "human", "seq": 3})
    );
    let full = boards::snapshot(&conn, &w.human, Some(99)).unwrap();
    assert_eq!(
        full.elements.len(),
        2,
        "lastSeq ahead of the board: full scene"
    );
    let log: i64 = conn
        .query_row("SELECT count(*) FROM whiteboard_element_log", [], |r| {
            r.get(0)
        })
        .unwrap();
    assert_eq!(log, 3);
}

#[test]
fn boards_ops_reject_unstorable_elements_one_by_one() {
    let w = world();
    // Fills the element to exactly the frame limit: its tie bump (9 -> 10) is one byte too many
    // for the data CHECK, so that element is rejected too_large while its batch commits.
    let base = el("big", 9, 5, json!({"pad": ""}));
    let len = Value::Object(base.data.clone()).to_string().len();
    let big = el(
        "big",
        9,
        5,
        json!({"pad": "x".repeat(MAX_ELEMENT_BYTES - len)}),
    );
    assert_eq!(
        Value::Object(big.data.clone()).to_string().len(),
        MAX_ELEMENT_BYTES
    );
    apply(&w, &w.human, std::slice::from_ref(&big));
    let tie = el(
        "big",
        9,
        1,
        json!({"pad": "x".repeat(MAX_ELEMENT_BYTES - len)}),
    );
    let ack = apply(
        &w,
        &w.human,
        &[
            tie,
            el("ok", 1, 1, json!({})),
            el("nul", 1, 1, json!({"text": "a\u{0}"})),
        ],
    );
    assert_eq!(ack["rejected"][0]["reason"], "too_large");
    assert_eq!(ack["rejected"][0]["current"]["version"], 9);
    assert_eq!(ack["accepted"], json!([{"id": "ok", "version": 1}]));
    assert_eq!(
        ack["rejected"][1],
        json!({"id": "nul", "reason": "invalid", "current": null})
    );
    assert_eq!(ack["seq"], 2, "the failed write gave its seq back");
}

#[test]
fn boards_ops_refused_without_edit() {
    let w = world();
    let viewer = Id::new_v7().to_string();
    w.db.write(|c| {
        users::create(c, now(), &viewer, None, None)?;
        c.execute(
            "INSERT INTO project_members(project_id, user_id, role) VALUES (?1, ?2, 'viewer')",
            (&w.project, &viewer),
        )?;
        Ok::<_, DbError>(())
    })
    .unwrap();
    let r =
        w.db.write(|c| {
            boards::apply_ops(
                c,
                now(),
                &w.human,
                &viewer,
                "op",
                &[el("a", 1, 1, json!({}))],
            )
        })
        .unwrap();
    assert!(matches!(
        r,
        ApplyResult::Refused {
            mode: Some(Mode::Read)
        }
    ));
    let stranger = Id::new_v7().to_string();
    let r =
        w.db.write(|c| {
            boards::apply_ops(
                c,
                now(),
                &w.human,
                &stranger,
                "op",
                &[el("a", 1, 1, json!({}))],
            )
        })
        .unwrap();
    assert!(matches!(r, ApplyResult::Refused { mode: None }));
    let conn = w.db.reader().unwrap();
    assert_eq!(boards::board_access(&conn, "nope", None).unwrap(), None);
    let upper = boards::board_access(&conn, &w.human.to_ascii_uppercase(), Some(&w.owner)).unwrap();
    assert_eq!(upper.unwrap().mode, Some(Mode::Edit));
}

/// An element as sync writes it for an agent.
fn agent_write(w: &W, board: &str, id: &str, version: i64) -> Result<usize, DbError> {
    w.db.write(|c| {
        let seq: i64 = c.query_row(
            "UPDATE whiteboard_seq SET seq = seq + 1 WHERE board_id = ?1 RETURNING seq",
            [board],
            |r| r.get(0),
        )?;
        Ok(c.execute(
            "INSERT INTO whiteboard_elements
               (board_id, element_id, version, version_nonce, \"index\", data,
                author_kind, author_id, last_editor_kind, last_editor_id, seq)
             VALUES (?1, ?2, ?3, 1, 'a1', '{\"type\":\"text\"}', 'agent', 'a', 'agent', 'a', ?4)
             ON CONFLICT (board_id, element_id) DO UPDATE SET
               version = excluded.version, last_editor_kind = 'agent', last_editor_id = 'a',
               seq = excluded.seq",
            (board, id, version, seq),
        )?)
    })
}

#[test]
fn boards_agent_guards() {
    let w = world();
    let refused = |r: Result<usize, DbError>| match r.unwrap_err() {
        DbError::Coded { code, message } => (code, message),
        e => panic!("{e}"),
    };
    // Agents cannot write human boards.
    assert_eq!(
        refused(agent_write(&w, &w.human, "x", 1)).0,
        DbCode::Forbidden
    );
    agent_write(&w, &w.ai, "ag", 1).unwrap();
    assert_eq!(
        refused(agent_write(&w, &w.ai, "ag", 1)),
        (DbCode::Conflict, "element version must increase".into())
    );
    agent_write(&w, &w.ai, "ag", 2).unwrap();
    // A human-created element on the AI board is off limits for agents.
    apply(&w, &w.ai, &[el("h", 1, 1, json!({}))]);
    assert_eq!(
        refused(agent_write(&w, &w.ai, "h", 2)),
        (
            DbCode::Forbidden,
            "agents cannot modify a human-created element".into()
        )
    );
    // A human beats the agent on an exact tie: stored one version up, the agent stays the author.
    let ack = apply(&w, &w.ai, &[el("ag", 2, 99, json!({}))]);
    assert_eq!(ack["accepted"][0]["version"], 3);
    let snap = boards::snapshot(&w.db.reader().unwrap(), &w.ai, None).unwrap();
    assert_eq!(snap.meta["ag"]["authorKind"], "agent");
    assert_eq!(snap.meta["ag"]["lastEditorKind"], "human");
}

#[test]
fn boards_files_are_idempotent_and_quota_bound() {
    let w = world();
    let put = |board: &str, sha: &str, data: &[u8]| {
        w.db.write(|c| boards::write_file(c, now(), board, sha, "image/png", data, &w.owner))
    };
    let sha = "a".repeat(64);
    assert_eq!(
        put(&w.human, &sha, b"abc").unwrap(),
        FileWrite::Stored {
            existed: false,
            mime: "image/png".into(),
            byte_size: 3
        }
    );
    assert!(matches!(
        put(&w.human, &sha, b"abc").unwrap(),
        FileWrite::Stored { existed: true, .. }
    ));
    let conn = w.db.reader().unwrap();
    assert_eq!(
        boards::read_file(&conn, &w.human, &sha)
            .unwrap()
            .unwrap()
            .data,
        b"abc"
    );
    for i in 0..9 {
        put(&w.ai, &format!("{i:064x}"), &vec![0u8; 5 * 1024 * 1024]).unwrap();
    }
    // 9 * 5 MiB + 3 bytes stored: another 5 MiB passes the 50 MiB quota.
    assert_eq!(
        put(&w.human, &"b".repeat(64), &vec![1u8; 5 * 1024 * 1024]).unwrap(),
        FileWrite::Quota
    );
    assert!(matches!(
        put(&w.human, &"c".repeat(64), &vec![1u8; 1024]).unwrap(),
        FileWrite::Stored { existed: false, .. }
    ));
    let boards = boards::list_boards(&conn, &w.project).unwrap();
    assert_eq!(
        boards.iter().map(|b| b.name.as_str()).collect::<Vec<_>>(),
        ["Human board", "AI board"]
    );
}
