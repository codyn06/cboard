#![allow(dead_code)]
//! Test harness: the real router over a temporary SQLite file, driven with `tower::oneshot`, plus
//! a replayer for the golden fixtures copied from `.agents/specs/fixtures`.

use axum::{
    body::Body,
    http::{header, HeaderMap, Method, Request},
    Router,
};
use cboard_core::{
    ids::Id,
    seams::{Clock, SystemIdGen},
    time::Timestamp,
};
use cboard_server::{app::AppState, build_app_with_state, ensure_local_user, ServerConfig};
use cboard_storage::Db;
use cboard_sync::scene_store::migrate_all as migrate;
use serde_json::{json, Value};
use std::{
    collections::HashMap,
    path::PathBuf,
    sync::{
        atomic::{AtomicI64, Ordering},
        Arc,
    },
};
use tower::ServiceExt;

pub mod mcp;
pub mod pdf;
pub mod world;

pub const ORIGIN: &str = "http://127.0.0.1:5393";
pub const HOST: &str = "127.0.0.1:5393";
pub const T0: i64 = 1_800_000_000_000;

pub struct TestClock(pub AtomicI64);

impl Clock for TestClock {
    fn now(&self) -> Timestamp {
        Timestamp::from_unix_ms(self.0.load(Ordering::SeqCst))
    }
}

pub struct Resp {
    pub status: u16,
    pub headers: HeaderMap,
    pub body: Vec<u8>,
}

impl Resp {
    pub fn json(&self) -> Value {
        serde_json::from_slice(&self.body)
            .unwrap_or_else(|e| panic!("not JSON ({e}): {}", String::from_utf8_lossy(&self.body)))
    }

    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers.get(name).and_then(|v| v.to_str().ok())
    }

    pub fn set_cookies(&self) -> Vec<String> {
        self.headers
            .get_all(header::SET_COOKIE)
            .iter()
            .map(|v| v.to_str().unwrap().to_owned())
            .collect()
    }

    pub fn error(&self) -> (String, String) {
        let j = self.json();
        (
            j["error"]["code"].as_str().unwrap_or_default().to_owned(),
            j["error"]["message"]
                .as_str()
                .unwrap_or_default()
                .to_owned(),
        )
    }
}

pub struct TestApp {
    pub router: Router,
    pub state: Option<Arc<AppState>>,
    pub db: Arc<Db>,
    pub user: String,
    pub clock: Arc<TestClock>,
    pub cookie: Option<String>,
    pub csrf: Option<String>,
    /// The token that stands for `Bearer <token>` in replayed fixtures.
    pub bearer: Option<String>,
    /// Fixture placeholders (`<uuid:name>`, `<uuid#N>`) bound to real ids.
    pub ids: HashMap<String, String>,
    /// Bytes sent instead of a fixture's `raw_body` filler by the next `play`.
    pub body_override: Option<Vec<u8>>,
    pub dir: cboard_testdir::TempDir,
}

impl TestApp {
    pub fn new() -> Self {
        Self::with_config(|_| ())
    }

    /// An app whose server config `f` adjusts (socket timers).
    pub fn with_config(f: impl FnOnce(&mut ServerConfig)) -> Self {
        let dir = cboard_testdir::tempdir().unwrap();
        let db = Db::open(dir.path().join("t.db")).unwrap();
        Self::build(dir, db, f)
    }

    /// An app over a database that is already in `dir`.
    pub fn over(dir: cboard_testdir::TempDir, db: Db) -> Self {
        Self::build(dir, db, |_| ())
    }

    fn build(dir: cboard_testdir::TempDir, db: Db, f: impl FnOnce(&mut ServerConfig)) -> Self {
        migrate(&db).unwrap();
        let clock = Arc::new(TestClock(AtomicI64::new(T0)));
        let user = ensure_local_user(&db, &SystemIdGen, clock.now()).unwrap();
        let db = Arc::new(db);
        let mut cfg = ServerConfig::new(db.clone(), vec![9u8; 32], user.clone());
        cfg.allowed_origins = vec![ORIGIN.to_owned()];
        cfg.clock = clock.clone();
        f(&mut cfg);
        let (router, state) = build_app_with_state(cfg).unwrap();
        Self {
            router,
            state: Some(state),
            db,
            user,
            clock,
            cookie: None,
            csrf: None,
            bearer: None,
            ids: HashMap::new(),
            body_override: None,
            dir,
        }
    }

    /// Serves the router on a real loopback listener (WebSockets need a real connection).
    pub async fn serve(&self) -> std::net::SocketAddr {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let router = self.router.clone();
        tokio::spawn(async move {
            axum::serve(
                listener,
                router.into_make_service_with_connect_info::<std::net::SocketAddr>(),
            )
            .await
            .unwrap();
        });
        addr
    }

    /// `request` as if it came from `peer` over TCP (what `serve` records as connect info).
    pub fn request_from(
        &self,
        method: &str,
        path: &str,
        body: Option<&Value>,
        peer: std::net::SocketAddr,
    ) -> Request<Body> {
        let mut r = self.request(method, path, body);
        r.extensions_mut().insert(axum::extract::ConnectInfo(peer));
        r
    }

    /// Another user (not the local one: no session can carry it).
    pub fn other_user(&self, name: &str) -> String {
        let id = Id::new_v7().to_string();
        self.db
            .write(|c| cboard_storage::users::create(c, self.clock.now(), &id, None, Some(name)))
            .unwrap();
        id
    }

    /// A project owned by `owner`, created in storage. Returns (project, human board, AI board).
    pub fn project_of(
        &self,
        owner: &str,
        title: &str,
        visibility: &str,
    ) -> (String, String, String) {
        let p = cboard_storage::projects::create(
            &self.db,
            &SystemIdGen,
            self.clock.now(),
            owner,
            title,
            visibility,
        )
        .unwrap()["id"]
            .as_str()
            .unwrap()
            .to_owned();
        let (h, a) = self.boards_of(&p);
        (p, h, a)
    }

    /// The default (human, AI) boards of a project.
    pub fn boards_of(&self, project: &str) -> (String, String) {
        let conn = self.db.reader().unwrap();
        let board = |s: &str| -> String {
            conn.query_row(
                "SELECT id FROM whiteboards WHERE project_id=?1 AND surface=?2",
                (project, s),
                |r| r.get(0),
            )
            .unwrap()
        };
        (board("human"), board("ai"))
    }

    /// Sets (or with `None` removes) a membership directly in the table.
    pub fn set_role(&self, project: &str, user: &str, role: Option<&str>) {
        self.db
            .write(|c| {
                match role {
                    Some(r) => c.execute(
                        "INSERT INTO project_members(project_id, user_id, role) VALUES (?1,?2,?3)
                         ON CONFLICT(project_id, user_id) DO UPDATE SET role=excluded.role, removed_at=NULL",
                        (project, user, r),
                    ),
                    None => c.execute(
                        "UPDATE project_members SET removed_at=?3 WHERE project_id=?1 AND user_id=?2",
                        (project, user, self.clock.now().to_string()),
                    ),
                }
                .map(|_| ())
            })
            .unwrap();
    }

    pub fn advance_secs(&self, s: i64) {
        self.clock.0.fetch_add(s * 1000, Ordering::SeqCst);
    }

    /// Sends a request and keeps the session cookie the server sets.
    pub async fn send(&mut self, req: Request<Body>) -> Resp {
        let res = self.router.clone().oneshot(req).await.unwrap();
        let (parts, body) = res.into_parts();
        let body = axum::body::to_bytes(body, usize::MAX)
            .await
            .unwrap()
            .to_vec();
        let resp = Resp {
            status: parts.status.as_u16(),
            headers: parts.headers,
            body,
        };
        for c in resp.set_cookies() {
            let first = c.split(';').next().unwrap();
            if let Some(v) = first.strip_prefix("cboard_session=") {
                self.cookie = (!v.is_empty() && !c.contains("Max-Age=0")).then(|| v.to_owned());
            }
        }
        resp
    }

    /// Starts a session the way the web app does and remembers its CSRF token.
    pub async fn login(&mut self) -> Value {
        let r = self.get("/v1/session").await;
        assert_eq!(r.status, 200);
        let body = r.json();
        self.csrf = body["csrf_token"].as_str().map(str::to_owned);
        body
    }

    pub fn request(&self, method: &str, path: &str, body: Option<&Value>) -> Request<Body> {
        let mut b = Request::builder()
            .method(Method::from_bytes(method.as_bytes()).unwrap())
            .uri(path)
            .header(header::HOST, HOST);
        if let Some(c) = &self.cookie {
            b = b.header(header::COOKIE, format!("cboard_session={c}"));
        }
        if method != "GET" {
            b = b.header("origin", ORIGIN);
            if let Some(t) = &self.csrf {
                b = b.header("x-cboard-csrf", t);
            }
        }
        match body {
            Some(v) => b
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(v.to_string())),
            None => b.body(Body::empty()),
        }
        .unwrap()
    }

    pub async fn get(&mut self, path: &str) -> Resp {
        let r = self.request("GET", path, None);
        self.send(r).await
    }

    pub async fn call(&mut self, method: &str, path: &str, body: Option<Value>) -> Resp {
        let r = self.request(method, path, body.as_ref());
        self.send(r).await
    }

    pub async fn post(&mut self, path: &str, body: Value) -> Resp {
        self.call("POST", path, Some(body)).await
    }

    /// Creates a project through the API and returns its id.
    pub async fn project(&mut self, title: &str) -> String {
        let r = self.post("/v1/projects", json!({"title": title})).await;
        assert_eq!(r.status, 201, "{}", String::from_utf8_lossy(&r.body));
        r.json()["id"].as_str().unwrap().to_owned()
    }

    pub fn bind(&mut self, name: &str, id: &str) {
        let key = if name.starts_with("uuid") {
            name.to_owned()
        } else {
            format!("uuid:{name}")
        };
        self.ids.insert(key, id.to_owned());
    }

    pub fn resolve(&mut self, text: &str) -> String {
        let mut out = String::new();
        let mut rest = text;
        while let Some(i) = rest.find("<uuid") {
            out.push_str(&rest[..i]);
            let end = rest[i..]
                .find('>')
                .map(|e| i + e)
                .expect("unclosed placeholder");
            let key = rest[i + 1..end].to_owned();
            let id = self
                .ids
                .entry(key)
                .or_insert_with(|| Id::new_v7().to_string())
                .clone();
            out.push_str(&id);
            rest = &rest[end + 1..];
        }
        out.push_str(rest);
        out
    }

    /// Replays the request of a fixture (path placeholders bound through `ids`, session headers
    /// taken from this app's cookie jar) and returns the response.
    pub async fn play(&mut self, name: &str) -> Resp {
        let fx = fixture(name);
        let req = &fx["request"];
        let path = self.resolve(req["path"].as_str().unwrap());
        self.play_at(name, &path).await
    }

    pub async fn play_at(&mut self, name: &str, path: &str) -> Resp {
        let fx = fixture(name);
        let req = &fx["request"];
        let mut b = Request::builder()
            .method(Method::from_bytes(req["method"].as_str().unwrap().as_bytes()).unwrap())
            .uri(path)
            .header(header::HOST, HOST);
        let mut has_ct = false;
        for (k, v) in req["headers"].as_object().into_iter().flatten() {
            let v = v.as_str().unwrap();
            let value = match (k.as_str(), v) {
                ("cookie", _) => match &self.cookie {
                    Some(c) => format!("cboard_session={c}"),
                    None => continue,
                },
                ("x-cboard-csrf", _) => match &self.csrf {
                    Some(c) => c.clone(),
                    None => continue,
                },
                ("origin", "<web-origin>") => ORIGIN.to_owned(),
                ("authorization", "Bearer <token>") => match &self.bearer {
                    Some(t) => format!("Bearer {t}"),
                    None => continue,
                },
                _ => v.to_owned(),
            };
            has_ct |= k == "content-type";
            b = b.header(k.as_str(), value);
        }
        let body = if let Some(v) = req.get("body") {
            if !has_ct {
                b = b.header(header::CONTENT_TYPE, "application/json");
            }
            // Ids in the body (a revision of a node made earlier) are bound like the path's.
            let text = self.resolve(&v.to_string());
            Body::from(text)
        } else if let Some(bytes) = self.body_override.take() {
            Body::from(bytes)
        } else if let Some(raw) = req.get("raw_body").and_then(Value::as_str) {
            // "<20012 bytes>" stands for a filler of that size.
            match raw
                .strip_prefix('<')
                .and_then(|r| r.strip_suffix(" bytes>"))
                .and_then(|n| n.parse().ok())
            {
                Some(n) => Body::from(vec![b'x'; n]),
                None => Body::from(raw.to_owned()),
            }
        } else {
            Body::empty()
        };
        let r = b.body(body).unwrap();
        self.send(r).await
    }

    /// Replays a fixture and requires status, error code/message and body shape to match it.
    pub async fn play_ok(&mut self, name: &str) -> Resp {
        let r = self.play(name).await;
        check(name, &r);
        r
    }
}

pub fn fixture(name: &str) -> Value {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures")
        .join(format!("{name}.json"));
    serde_json::from_str(
        &std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display())),
    )
    .unwrap()
}

/// Status, error code and message (or the body shape) of `resp` equal the fixture's.
pub fn check(name: &str, resp: &Resp) {
    check_response(name, &fixture(name)["response"], resp);
}

/// Replaces the placeholders inside longer strings (Markdown that names node ids) by bound ids.
/// A string that is only a placeholder stays one: the shape check accepts any id there.
fn resolve_embedded(app: &mut TestApp, v: &mut Value) {
    match v {
        Value::String(s)
            if s.contains("<uuid")
                && !(s.starts_with('<') && s.ends_with('>') && s.matches('<').count() == 1) =>
        {
            *s = app.resolve(s);
        }
        Value::Array(a) => a.iter_mut().for_each(|x| resolve_embedded(app, x)),
        Value::Object(o) => o.values_mut().for_each(|x| resolve_embedded(app, x)),
        _ => {}
    }
}

impl TestApp {
    /// `check` with ids inside strings bound, and a text body (Markdown) compared whole.
    pub fn check_resolved(&mut self, name: &str, resp: &Resp) {
        let mut want = fixture(name)["response"].clone();
        resolve_embedded(self, &mut want["body"]);
        if want["body_format"] == "text" {
            assert_eq!(
                want["body"].as_str().unwrap(),
                String::from_utf8_lossy(&resp.body),
                "{name}: text body"
            );
        }
        check_response(name, &want, resp);
    }
}

impl TestApp {
    /// Field names, JSON types and fixed strings of `got` equal the fixture body `want` (ids inside
    /// strings bound first).
    pub fn shape_check(&mut self, name: &str, want: &Value, got: &Value) {
        let mut want = want.clone();
        resolve_embedded(self, &mut want);
        let mut errs = Vec::new();
        shape(&want, got, "$", false, &mut errs);
        assert!(
            errs.is_empty(),
            "{name}: body differs from the fixture:\n{}\nactual: {got}",
            errs.join("\n")
        );
    }
}

fn check_response(name: &str, want: &Value, resp: &Resp) {
    let body = String::from_utf8_lossy(&resp.body);
    assert_eq!(
        resp.status as u64,
        want["status"].as_u64().unwrap(),
        "{name}: status; body {body}"
    );
    if want["body_format"] != "json" {
        return;
    }
    let got: Value =
        serde_json::from_slice(&resp.body).unwrap_or_else(|_| panic!("{name}: not JSON: {body}"));
    let mut errs = Vec::new();
    shape(&want["body"], &got, "$", false, &mut errs);
    assert!(
        errs.is_empty(),
        "{name}: body differs from the fixture:\n{}\nactual: {got}",
        errs.join("\n")
    );
    if want["body"].get("error").is_some() {
        assert_eq!(
            got["error"]["code"], want["body"]["error"]["code"],
            "{name}: error code"
        );
        assert_eq!(
            got["error"]["message"], want["body"]["error"]["message"],
            "{name}: error message"
        );
    }
}

/// Field names and JSON types equal (placeholders accepted for ids, timestamps, secrets). Inside
/// arrays every actual element must fit the shape of some expected element.
fn shape(want: &Value, got: &Value, path: &str, loose: bool, errs: &mut Vec<String>) {
    match (want, got) {
        // Array elements differ in state (a revoked token has a timestamp, a live one null).
        (_, Value::Null) if loose => {}
        (Value::String(w), g) if w.starts_with('<') && w.ends_with('>') => match (w.as_str(), g) {
            ("<epoch_s>" | "<epoch_ms>", Value::Number(n)) if n.is_i64() || n.is_u64() => {}
            ("<ts>", Value::String(s)) if Timestamp::parse(s).is_ok() => {}
            ("<token>", Value::String(s)) if s.starts_with("cbp_") && s.len() == 47 => {}
            ("<session_id>", Value::String(s)) if s.len() == 32 => {}
            ("<csrf>" | "<cookie>", Value::String(_)) => {}
            (p, Value::String(s)) if p.starts_with("<uuid") && s.parse::<Id>().is_ok() => {}
            _ => errs.push(format!("{path}: {g} does not fit {w}")),
        },
        (Value::Null, Value::Null | Value::String(_)) => {}
        (Value::String(w), Value::String(g)) => {
            if !loose && w != g {
                errs.push(format!("{path}: {g:?} != {w:?}"));
            }
        }
        (Value::Number(_), Value::Number(_)) | (Value::Bool(_), Value::Bool(_)) => {}
        (Value::Array(w), Value::Array(g)) => {
            // Elements differ in optional fields (a node with a status, one without): each actual
            // element must fit some expected element, and the closest one is reported when none does.
            for (i, x) in g.iter().enumerate() {
                let mut best: Option<Vec<String>> = None;
                for candidate in w {
                    let mut found = Vec::new();
                    shape(candidate, x, &format!("{path}[{i}]"), true, &mut found);
                    if found.is_empty() {
                        best = None;
                        break;
                    }
                    if best.as_ref().is_none_or(|b| found.len() < b.len()) {
                        best = Some(found);
                    }
                }
                errs.extend(best.unwrap_or_default());
            }
        }
        (Value::Object(w), Value::Object(g)) => {
            for k in w.keys().filter(|k| !g.contains_key(*k)) {
                errs.push(format!("{path}: missing field {k}"));
            }
            for k in g.keys().filter(|k| !w.contains_key(*k)) {
                errs.push(format!("{path}: unexpected field {k}"));
            }
            for (k, wv) in w {
                if let Some(gv) = g.get(k) {
                    shape(wv, gv, &format!("{path}.{k}"), loose, errs);
                }
            }
        }
        _ => errs.push(format!("{path}: {got} has another type than {want}")),
    }
}
