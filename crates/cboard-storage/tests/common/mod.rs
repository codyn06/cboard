#![allow(dead_code)]
//! Test helpers: an in-memory migrated database with one project.

use cboard_core::{error::DbCode, ids::Id, seams::IdGen, time::Timestamp};
use cboard_storage::{
    access::{Agent, Principal},
    graph::contributions::{submit_contribution, Contributor},
    migrate::migrate,
    projects, users, Db, DbError,
};
use serde_json::{json, Value};
use std::sync::atomic::{AtomicI64, Ordering};

pub const T0: i64 = 1_800_000_000_000;

pub struct Fixture {
    pub db: Db,
    pub project: String,
    pub actor: String,
    clock: AtomicI64,
    ids: SeqIds,
}

/// Deterministic, strictly increasing ids (UUIDv7 with a counter) so id order is creation order.
pub struct SeqIds(pub AtomicI64);

impl IdGen for SeqIds {
    fn new_id(&self) -> Id {
        let n = self.0.fetch_add(1, Ordering::SeqCst);
        Id::from_parts(T0 as u64 + n as u64, [7; 10])
    }
}

impl Fixture {
    pub fn new() -> Self {
        let db = Db::open_in_memory().unwrap();
        migrate(&db).unwrap();
        let (project, actor) = (Id::new_v7().to_string(), Id::new_v7().to_string());
        db.writer()
            .execute(
                "INSERT INTO projects(id,title,visibility,owner_id) VALUES(?1,'P','private',?2)",
                (&project, &actor),
            )
            .unwrap();
        Self {
            db,
            project,
            actor,
            clock: AtomicI64::new(T0),
            ids: SeqIds(AtomicI64::new(1)),
        }
    }

    /// A new clock value, one second after the previous one.
    pub fn tick(&self) -> Timestamp {
        Timestamp::from_unix_ms(self.clock.fetch_add(1000, Ordering::SeqCst))
    }

    pub fn last(&self) -> Timestamp {
        Timestamp::from_unix_ms(self.clock.load(Ordering::SeqCst))
    }
}

pub fn prov() -> Value {
    json!([{"kind": "url", "ref": "https://example.org/x"}])
}

/// A claim-like node input.
pub fn node(ty: &str, title: &str, body: &str) -> Value {
    json!({"type": ty, "title": title, "body": body, "provenance": prov()})
}

impl Fixture {
    pub fn submit_as(
        &self,
        actor: &str,
        scopes: &[&str],
        can_publish: bool,
        body: &Value,
    ) -> Value {
        let scopes: Vec<String> = scopes.iter().map(|s| (*s).to_owned()).collect();
        let who = Contributor {
            project_id: &self.project,
            actor_id: actor,
            scopes: &scopes,
            can_publish,
        };
        submit_contribution(&self.db, self.tick(), &self.ids, &who, body).unwrap()
    }

    /// Submit as the fixture's agent with full scopes and the publish right.
    pub fn submit(&self, body: &Value) -> Value {
        self.submit_as(
            &self.actor.clone(),
            &["graph:contribute", "graph:context"],
            true,
            body,
        )
    }

    /// Submit and require it to be applied; returns the receipt.
    pub fn apply(&self, body: &Value) -> Value {
        let r = self.submit(body);
        assert_eq!(r["status"], "applied", "{r}");
        r
    }

    pub fn count(&self, sql: &str) -> i64 {
        self.db.writer().query_row(sql, [], |r| r.get(0)).unwrap()
    }
}

/// A migrated in-memory database with one local user and a deterministic clock and id source.
pub struct Local {
    pub db: Db,
    pub ids: SeqIds,
    pub user: String,
    clock: AtomicI64,
}

impl Local {
    pub fn new() -> Self {
        let db = Db::open_in_memory().unwrap();
        migrate(&db).unwrap();
        let ids = SeqIds(AtomicI64::new(1));
        let user = ids.new_id().to_string();
        users::create(
            &db.writer(),
            Timestamp::from_unix_ms(T0),
            &user,
            None,
            Some("You"),
        )
        .unwrap();
        Self {
            db,
            ids,
            user,
            clock: AtomicI64::new(T0 + 1000),
        }
    }

    /// A new clock value, one second after the previous one.
    pub fn tick(&self) -> Timestamp {
        Timestamp::from_unix_ms(self.clock.fetch_add(1000, Ordering::SeqCst))
    }

    /// The clock value of the last `tick`.
    pub fn now(&self) -> Timestamp {
        Timestamp::from_unix_ms(self.clock.load(Ordering::SeqCst) - 1000)
    }

    pub fn new_user(&self) -> String {
        let id = self.ids.new_id().to_string();
        users::create(&self.db.writer(), self.tick(), &id, None, None).unwrap();
        id
    }

    pub fn project_for(&self, owner: &str, title: &str, visibility: &str) -> String {
        let p =
            projects::create(&self.db, &self.ids, self.tick(), owner, title, visibility).unwrap();
        p["id"].as_str().unwrap().to_owned()
    }

    pub fn project(&self, title: &str) -> String {
        self.project_for(&self.user.clone(), title, "private")
    }

    pub fn add_member(&self, project: &str, user: &str, role: &str) {
        self.db
            .writer()
            .execute(
                "INSERT INTO project_members(project_id,user_id,role) VALUES(?1,?2,?3)",
                (project, user, role),
            )
            .unwrap();
    }

    pub fn human(&self) -> Principal {
        Principal::Human {
            id: self.user.clone(),
        }
    }

    /// An agent token written straight into the tables (any role/scope mix; `tokens::issue` refuses some).
    pub fn agent(&self, project: &str, user: &str, scopes: &[&str]) -> Principal {
        let n = self.ids.new_id().to_string();
        let (client, grant, token) = (
            n.clone(),
            self.ids.new_id().to_string(),
            self.ids.new_id().to_string(),
        );
        let conn = self.db.writer();
        conn.execute(
            "INSERT INTO agent_clients(id,user_id,label) VALUES(?1,?2,'t')",
            (&client, user),
        )
        .unwrap();
        conn.execute(
            "INSERT INTO agent_grants(id,client_id,project_id,user_id,scopes) VALUES(?1,?2,?3,?4,?5)",
            (&grant, &client, project, user, serde_json::json!(scopes).to_string()),
        )
        .unwrap();
        conn.execute(
            "INSERT INTO access_tokens(id,grant_id,token_hash,expires_at) VALUES(?1,?2,?3,'2099-01-01T00:00:00.000Z')",
            (&token, &grant, cboard_storage::access::hash_token(&token)),
        )
        .unwrap();
        Principal::Agent(Agent {
            id: client,
            user_id: user.to_owned(),
            token_id: token,
            grant_id: grant,
            scopes: scopes.iter().map(|s| s.parse().unwrap()).collect(),
        })
    }

    pub fn count(&self, sql: &str) -> i64 {
        self.db.writer().query_row(sql, [], |r| r.get(0)).unwrap()
    }

    /// A fresh id that exists nowhere.
    pub fn ids_str(&self) -> String {
        self.ids.new_id().to_string()
    }
}

/// The `CBnnn` code and message of a typed database error.
pub fn coded<T: std::fmt::Debug>(r: Result<T, DbError>) -> (DbCode, String) {
    match r {
        Err(DbError::Coded { code, message }) => (code, message),
        other => panic!("expected a coded error, got {other:?}"),
    }
}
