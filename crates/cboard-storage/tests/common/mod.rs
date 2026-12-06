#![allow(dead_code)]
//! Test helpers: an in-memory migrated database with one project.

use cboard_core::{ids::Id, seams::IdGen, time::Timestamp};
use cboard_storage::{
    graph::contributions::{submit_contribution, Contributor},
    migrate::migrate,
    Db,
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
