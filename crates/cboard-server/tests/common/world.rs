//! The graph scenario of the golden capture, shared by the REST and MCP tests: a project with every
//! contribution fixture applied, a public project, and tokens of different scopes.

use super::*;
use axum::{
    body::Body,
    http::{header, Request},
};
use serde_json::{json, Value};

pub const ALL_SCOPES: [&str; 5] = [
    "graph:read",
    "graph:contribute",
    "graph:context",
    "board:read",
    "board:write",
];

pub fn source() -> Value {
    json!([{"kind": "url", "ref": "https://example.org/golden"}])
}

pub async fn create(app: &mut TestApp, body: Value) -> String {
    let r = app.post("/v1/projects", body).await;
    assert_eq!(r.status, 201, "{}", String::from_utf8_lossy(&r.body));
    r.json()["id"].as_str().unwrap().to_owned()
}

pub async fn issue(app: &mut TestApp, project: &str, scopes: &[&str], days: u32) -> String {
    let scopes: Vec<String> = scopes.iter().map(|s| (*s).to_owned()).collect();
    let issued = cboard_storage::tokens::issue(
        &app.db,
        &cboard_core::seams::SystemIdGen,
        app.clock.now(),
        &app.user,
        project,
        "golden",
        &scopes,
        i64::from(days),
    )
    .unwrap();
    issued["token"].as_str().unwrap().to_owned()
}

/// A request without the session: a bearer token (or none), any body, optionally with a declared length.
pub async fn graph_send(
    app: &mut TestApp,
    method: &str,
    path: &str,
    token: Option<&str>,
    content_type: Option<&str>,
    body: Vec<u8>,
    declare_length: bool,
) -> Resp {
    let mut b = Request::builder()
        .method(method)
        .uri(path)
        .header(header::HOST, HOST);
    if let Some(t) = token {
        b = b.header(header::AUTHORIZATION, format!("Bearer {t}"));
    }
    if let Some(ct) = content_type {
        b = b.header(header::CONTENT_TYPE, ct);
    }
    if declare_length {
        b = b.header(header::CONTENT_LENGTH, body.len());
    }
    app.send(b.body(Body::from(body)).unwrap()).await
}

pub async fn graph_post(app: &mut TestApp, path: &str, token: &str, body: &Value) -> Resp {
    graph_send(
        app,
        "POST",
        path,
        Some(token),
        Some("application/json"),
        body.to_string().into_bytes(),
        true,
    )
    .await
}

pub struct World {
    pub app: TestApp,
    pub p: String,
    pub public: String,
    pub rw: String,
    pub ro: String,
    pub pubtok: String,
    /// Node ids of the first contribution: question, claim one, claim two, decision, requirement.
    pub nodes: Vec<String>,
}

impl World {
    pub async fn new() -> Self {
        // The start-up catch-up would add default boards to the scene while a test counts its rows.
        let mut app = TestApp::with_config(|c| c.start_background = false);
        app.login().await;
        let owner = app.user.clone();
        app.bind("owner", &owner);
        let p = create(&mut app, json!({"title": "Golden capture project"})).await;
        let public = create(
            &mut app,
            json!({"title": "cboard dev public", "visibility": "public"}),
        )
        .await;
        app.bind("created-project", &p);
        app.bind("public-project", &public);
        let rw = issue(&mut app, &p, &ALL_SCOPES, 30).await;
        let ro = issue(&mut app, &p, &["graph:read"], 7).await;
        let pubtok = issue(&mut app, &public, &["graph:read", "graph:contribute"], 7).await;
        Self {
            app,
            p,
            public,
            rw,
            ro,
            pubtok,
            nodes: Vec::new(),
        }
    }

    /// Replays a fixture with the token that stands for `Bearer <token>` and checks it.
    pub async fn play_as(&mut self, name: &str, token: &str) -> Resp {
        self.app.bearer = Some(token.to_owned());
        let r = self.app.play(name).await;
        self.app.check_resolved(name, &r);
        r
    }

    pub async fn play(&mut self, name: &str) -> Resp {
        let t = self.rw.clone();
        self.play_as(name, &t).await
    }

    /// Binds the placeholders of a receipt's `nodeIds`/`edgeIds` to the real ids; a replayed
    /// receipt must repeat the ids it bound before.
    pub fn bind_receipt(&mut self, name: &str, r: &Resp) {
        let want = fixture(name)["response"]["body"].clone();
        let got = r.json();
        for key in ["nodeIds", "edgeIds"] {
            let (Some(w), Some(g)) = (want[key].as_array(), got[key].as_array()) else {
                continue;
            };
            assert_eq!(w.len(), g.len(), "{name}: {key} length");
            for (w, g) in w.iter().zip(g) {
                let (w, g) = (w.as_str().unwrap(), g.as_str().unwrap());
                let placeholder = w.trim_start_matches('<').trim_end_matches('>');
                match self.app.ids.get(placeholder) {
                    Some(bound) => assert_eq!(bound, g, "{name}: {key} {w} changed"),
                    None => self.app.bind(placeholder, g),
                }
            }
        }
    }

    pub async fn contribute(&mut self, name: &str) -> Resp {
        let r = self.play(name).await;
        if r.status == 200 {
            self.bind_receipt(name, &r);
        }
        r
    }

    /// Every contribution fixture in capture order (graph/contribute-*), plus the two requests the
    /// capture made without recording them (the merge candidate and the public project's claims).
    pub async fn loaded() -> Self {
        let mut w = Self::new().await;
        let basic = w.contribute("graph/contribute-basic").await;
        w.nodes = basic.json()["nodeIds"]
            .as_array()
            .unwrap()
            .iter()
            .map(|v| v.as_str().unwrap().to_owned())
            .collect();
        for name in [
            "graph/contribute-replay",
            "graph/contribute-id-reused",
            "graph/contribute-duplicate-title",
            "graph/contribute-duplicate-alias",
            "graph/contribute-near-duplicate",
            "graph/contribute-orphan-warning",
            "graph/contribute-weak-relation",
            "graph/contribute-unknown-node",
            "graph/contribute-invalid-shape",
            "graph/contribute-unknown-field",
        ] {
            w.contribute(name).await;
            w.app.advance_secs(1);
        }
        let ro = w.ro.clone();
        w.play_as("graph/contribute-read-only-token", &ro).await;
        for name in [
            "graph/contribute-anonymous",
            "graph/contribute-cookie-ignored",
            "graph/contribute-wrong-content-type",
            "graph/contribute-invalid-json",
            "graph/contribute-too-large",
            "graph/contribute-publish-as-ro-editor",
            "graph/contribute-document-page",
            "graph/contribute-uncited-page",
            "graph/contribute-revision",
            "graph/contribute-stale-revision",
            "graph/contribute-withdraw",
        ] {
            w.contribute(name).await;
            w.app.advance_secs(1);
        }
        let merge_src = json!({
            "contributionId": "golden-merge-src",
            "nodes": [{"ref": "dupe", "type": "claim", "title": "Totally unrelated merge candidate xyz",
                       "body": "to merge", "provenance": source()}],
            "edges": [{"type": "supports", "from": "dupe", "to": w.nodes[1], "provenance": source()}],
        });
        let path = format!("/v1/graph/projects/{}/contributions", w.p);
        let rw = w.rw.clone();
        let r = graph_post(&mut w.app, &path, &rw, &merge_src).await;
        assert_eq!(
            r.json()["status"],
            "applied",
            "{}",
            String::from_utf8_lossy(&r.body)
        );
        let target = fixture("graph/contribute-merged-into")["request"]["body"]["revisions"][0]
            ["nodeId"]
            .as_str()
            .unwrap()
            .trim_matches(|c| c == '<' || c == '>')
            .to_owned();
        let merge_node = r.json()["nodeIds"][0].as_str().unwrap().to_owned();
        w.app.bind(&target, &merge_node);
        for name in [
            "graph/contribute-merged-into",
            "graph/contribute-withdraw-no-reason",
        ] {
            w.contribute(name).await;
            w.app.advance_secs(1);
        }
        w
    }

    /// The public project's claims (a published one, a hidden one, a published question).
    pub async fn public_claims(&mut self) {
        let body = json!({
            "contributionId": "golden-pubproj",
            "nodes": [
                {"ref": "a", "type": "claim", "title": "Public project claim", "body": "visible",
                 "provenance": source(), "public": true},
                {"ref": "b", "type": "claim", "title": "Hidden project claim", "body": "hidden",
                 "provenance": source()},
                {"ref": "c", "type": "question", "title": "Public question here", "body": "q",
                 "provenance": source(), "public": true},
            ],
            "edges": [
                {"type": "answers", "from": "a", "to": "c", "provenance": source()},
                {"type": "supports", "from": "b", "to": "a", "provenance": source()},
            ],
        });
        let path = format!("/v1/graph/projects/{}/contributions", self.public);
        let t = self.pubtok.clone();
        let r = graph_post(&mut self.app, &path, &t, &body).await;
        assert_eq!(
            r.json()["status"],
            "applied",
            "{}",
            String::from_utf8_lossy(&r.body)
        );
    }
}
