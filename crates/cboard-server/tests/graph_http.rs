//! `/v1/graph/*` REST routes (ticket 3b). The golden graph fixtures are replayed in capture order
//! against the real router: first the contributions, then every read, then the publish gate and the
//! public-project flow. Fixtures of roles a single-user server cannot have (viewer, editor) are not
//! replayed; hand-written tests cover authentication order, limits and the closed route set.

mod common;
use axum::{
    body::Body,
    http::{header, Request},
};
use common::*;
use serde_json::{json, Value};

const ALL_SCOPES: [&str; 5] = [
    "graph:read",
    "graph:contribute",
    "graph:context",
    "board:read",
    "board:write",
];

fn source() -> Value {
    json!([{"kind": "url", "ref": "https://example.org/golden"}])
}

async fn create(app: &mut TestApp, body: Value) -> String {
    let r = app.post("/v1/projects", body).await;
    assert_eq!(r.status, 201, "{}", String::from_utf8_lossy(&r.body));
    r.json()["id"].as_str().unwrap().to_owned()
}

async fn issue(app: &mut TestApp, project: &str, scopes: &[&str], days: u32) -> String {
    let body = json!({"label": "golden", "scopes": scopes, "days": days});
    let r = app
        .post(&format!("/v1/projects/{project}/tokens"), body)
        .await;
    assert_eq!(r.status, 201, "{}", String::from_utf8_lossy(&r.body));
    r.json()["token"].as_str().unwrap().to_owned()
}

/// A request without the session: a bearer token (or none), any body, optionally with a declared length.
async fn graph_send(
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

async fn graph_post(app: &mut TestApp, path: &str, token: &str, body: &Value) -> Resp {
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

struct World {
    app: TestApp,
    p: String,
    public: String,
    rw: String,
    ro: String,
    pubtok: String,
    /// Node ids of the first contribution: question, claim one, claim two, decision, requirement.
    nodes: Vec<String>,
}

impl World {
    async fn new() -> Self {
        let mut app = TestApp::new();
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
    async fn play_as(&mut self, name: &str, token: &str) -> Resp {
        self.app.bearer = Some(token.to_owned());
        let r = self.app.play(name).await;
        self.app.check_resolved(name, &r);
        r
    }

    async fn play(&mut self, name: &str) -> Resp {
        let t = self.rw.clone();
        self.play_as(name, &t).await
    }

    /// Binds the placeholders of a receipt's `nodeIds`/`edgeIds` to the real ids; a replayed
    /// receipt must repeat the ids it bound before.
    fn bind_receipt(&mut self, name: &str, r: &Resp) {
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

    async fn contribute(&mut self, name: &str) -> Resp {
        let r = self.play(name).await;
        if r.status == 200 {
            self.bind_receipt(name, &r);
        }
        r
    }

    /// Every contribution fixture in capture order (graph/contribute-*), plus the two requests the
    /// capture made without recording them (the merge candidate and the public project's claims).
    async fn loaded() -> Self {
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
    async fn public_claims(&mut self) {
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

#[tokio::test]
async fn graph_http_routes_auth_and_the_closed_set() {
    let mut w = World::new().await;
    w.play("graph/whoami").await;
    w.play("graph/whoami-anonymous").await;
    w.play("graph/whoami-cookie").await;
    let bogus = format!("cbp_{}", "x".repeat(43));
    let r = w.play_as("graph/whoami-bad-token", &bogus).await;
    assert_eq!(
        r.header("www-authenticate"),
        Some("Bearer realm=\"cboard\"")
    );
    w.play("graph/projects-token").await;
    let r = w.play("graph/projects-anonymous").await;
    assert_eq!(
        r.json()["projects"].as_array().unwrap().len(),
        1,
        "public only"
    );
    w.play("graph/project").await;
    w.play("graph/project-anonymous-private").await;
    w.play("graph/project-public-anonymous").await;
    let t = w.pubtok.clone();
    w.play_as("graph/project-other-token", &t).await;
    w.play("graph/project-bad-uuid").await;
    for name in [
        "graph/unknown-subroute",
        "graph/unknown-subroute-changes",
        "graph/unknown-top-route",
        "graph/delete-method",
        "graph/put-method",
    ] {
        w.play(name).await;
    }
    // owner_id of an owned project is the session principal.
    let r = w.app.get("/v1/graph/projects").await;
    let session = w.app.get("/v1/session").await.json();
    let mine = r.json()["projects"]
        .as_array()
        .unwrap()
        .iter()
        .find(|p| p["id"] == w.p.as_str())
        .unwrap()
        .clone();
    assert_eq!(mine["owner_id"], session["principal_id"]);
}

#[tokio::test]
async fn graph_http_contributions_replay_the_fixtures() {
    let w = World::loaded().await;
    // The receipt of a replay is the first receipt: one revision, the same ids.
    let rev: i64 = w
        .app
        .db
        .writer()
        .query_row(
            "SELECT revision FROM graph_sequences WHERE project_id=?1",
            [&w.p],
            |r| r.get(0),
        )
        .unwrap();
    assert!(
        rev > 5,
        "applied contributions advanced the graph revision: {rev}"
    );
    let applied: i64 = w
        .app
        .db
        .writer()
        .query_row(
            "SELECT count(*) FROM graph_contributions WHERE project_id=?1 AND id='golden-basic'",
            [&w.p],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(applied, 1, "the replay stored nothing new");
}

#[tokio::test]
async fn graph_http_reads_replay_the_fixtures() {
    let mut w = World::loaded().await;
    for name in [
        "graph/query-all",
        "graph/query-text",
        "graph/query-text-phrase",
        "graph/query-text-exclude",
        "graph/query-text-short",
        "graph/query-text-stem",
        "graph/query-text-typo",
        "graph/query-types",
        "graph/query-layers",
        "graph/query-statuses",
        "graph/query-limit-cursor",
        "graph/query-traverse",
        "graph/query-traverse-relations",
        "graph/query-since",
        "graph/query-include-inactive",
        "graph/query-invalid",
        "graph/query-invalid-depth",
        "graph/query-bad-cursor",
        "graph/query-anonymous-public",
        "graph/query-cookie-read",
        "graph/node",
        "graph/node-inactive",
        "graph/node-missing",
        "graph/node-bad-id",
        "graph/edges",
        "graph/edges-limit",
        "graph/edges-namespace",
        "graph/edges-layers-since",
        "graph/edges-include-inactive",
        "graph/documents-tree",
        "graph/documents-page-missing",
        "graph/documents-export",
        "graph/documents-export-missing",
        "graph/view-prd",
        "graph/view-plan",
        "graph/view-research",
        "graph/view-handoff",
        "graph/view-invalid",
    ] {
        w.play(name).await;
    }
    // The page id of the tree is the id the contribution fixture bound.
    let tree = w
        .app
        .get(&format!("/v1/graph/projects/{}/documents", w.p))
        .await
        .json();
    let prd = tree["documents"]
        .as_array()
        .unwrap()
        .iter()
        .find(|d| d["slug"] == "prd")
        .unwrap();
    let uncited = prd["pages"]
        .as_array()
        .unwrap()
        .iter()
        .find(|p| p["title"] == "Uncited page")
        .unwrap();
    assert_eq!(
        w.app.ids.get("uuid#34").map(String::as_str),
        uncited["id"].as_str(),
        "documents-page names the page the contribution created"
    );
    w.play("graph/documents-page").await;
    // The publish gate (session API), then the public project's flow. Anonymous fixtures above
    // started new sessions, so ask for the current CSRF token first.
    w.app.login().await;
    for name in [
        "node-visibility-publish",
        "node-visibility-unpublish",
        "node-visibility-invalid",
        "node-visibility-missing-node",
    ] {
        let r = w.app.play(name).await;
        w.app.check_resolved(name, &r);
    }
    w.public_claims().await;
    w.play("graph/public-query-anonymous").await;
    w.play("graph/public-edges-anonymous").await;
    let t = w.pubtok.clone();
    w.play_as("graph/public-query-member", &t).await;
    // Only the published claim reaches an anonymous reader; the hidden one is not found.
    w.app.cookie = None;
    let anon = w
        .app
        .get(&format!("/v1/graph/projects/{}/query?text=claim", w.public))
        .await;
    let titles: Vec<String> = anon.json()["nodes"]
        .as_array()
        .unwrap()
        .iter()
        .map(|n| n["title"].as_str().unwrap().to_owned())
        .collect();
    assert_eq!(titles, ["Public project claim"]);
    w.app.cookie = None;
    let member = graph_send(
        &mut w.app,
        "GET",
        &format!("/v1/graph/projects/{}/query?text=hidden", w.public),
        Some(&t),
        None,
        vec![],
        false,
    )
    .await;
    let hidden = member.json()["nodes"][0]["id"].as_str().unwrap().to_owned();
    w.app.bind("uuid#43", &hidden);
    w.play("graph/public-node-hidden-anonymous").await;
    w.app.cookie = None;
    let r = w
        .app
        .get(&format!(
            "/v1/graph/projects/{}/query?include_inactive=true",
            w.public
        ))
        .await;
    assert_eq!(
        (r.status, r.error().0.as_str()),
        (403, "forbidden"),
        "anonymous"
    );
}

#[tokio::test]
async fn graph_http_ids_and_documents_match_what_was_written() {
    let mut w = World::loaded().await;
    let (p, q, c1) = (w.p.clone(), w.nodes[0].clone(), w.nodes[1].clone());
    let r = w.play("graph/node").await;
    assert_eq!(r.json()["node"]["id"], c1.as_str());
    let r = w.play("graph/query-traverse").await;
    assert!(r.json()["nodes"]
        .as_array()
        .unwrap()
        .iter()
        .any(|n| n["id"] == q.as_str()));
    let r = w
        .app
        .get(&format!("/v1/graph/projects/{p}/documents/prd/export"))
        .await;
    assert_eq!(
        r.header("content-type"),
        Some("text/markdown; charset=utf-8")
    );
    assert_eq!(r.header("cache-control"), Some("no-store"));
    assert!(String::from_utf8_lossy(&r.body).starts_with("# PRD\n"));
    let r = w.app.get(&format!("/v1/graph/projects/{p}/query")).await;
    assert_eq!(
        r.header("content-type"),
        Some("application/json; charset=utf-8")
    );
    assert_eq!(r.header("cache-control"), Some("no-store"));
    assert_eq!(r.header("x-content-type-options"), Some("nosniff"));
}

#[tokio::test]
async fn graph_http_paging_has_no_loops_or_skips() {
    let mut w = World::loaded().await;
    let p = w.p.clone();
    let all: Vec<String> = w
        .app
        .get(&format!("/v1/graph/projects/{p}/query?limit=300"))
        .await
        .json()["nodes"]
        .as_array()
        .unwrap()
        .iter()
        .map(|n| n["id"].as_str().unwrap().to_owned())
        .collect();
    assert!(all.len() > 4);
    let mut seen: Vec<String> = Vec::new();
    let mut cursor: Option<String> = None;
    for _ in 0..50 {
        let url = match &cursor {
            Some(c) => format!("/v1/graph/projects/{p}/query?limit=2&cursor={c}"),
            None => format!("/v1/graph/projects/{p}/query?limit=2"),
        };
        let page = w.app.get(&url).await.json();
        seen.extend(
            page["nodes"]
                .as_array()
                .unwrap()
                .iter()
                .map(|n| n["id"].as_str().unwrap().to_owned()),
        );
        match page["nextCursor"].as_str() {
            Some(c) if page["truncated"] == true => cursor = Some(c.to_owned()),
            _ => break,
        }
    }
    let mut a = all.clone();
    let mut b = seen.clone();
    a.sort();
    b.sort();
    assert_eq!(a, b, "every node exactly once");
    let mut ids: Vec<String> = Vec::new();
    let mut cursor: Option<String> = None;
    for _ in 0..50 {
        let url = match &cursor {
            Some(c) => format!("/v1/graph/projects/{p}/edges?limit=2&cursor={c}"),
            None => format!("/v1/graph/projects/{p}/edges?limit=2"),
        };
        let page = w.app.get(&url).await.json();
        ids.extend(
            page["edges"]
                .as_array()
                .unwrap()
                .iter()
                .map(|n| n["id"].as_str().unwrap().to_owned()),
        );
        match page["nextCursor"].as_str() {
            Some(c) if page["truncated"] == true => cursor = Some(c.to_owned()),
            _ => break,
        }
    }
    let total = w
        .app
        .get(&format!("/v1/graph/projects/{p}/edges"))
        .await
        .json()["edges"]
        .as_array()
        .unwrap()
        .len();
    let unique: std::collections::HashSet<_> = ids.iter().collect();
    assert_eq!(
        (ids.len(), unique.len()),
        (total, total),
        "every edge exactly once"
    );
}

#[tokio::test]
async fn graph_http_contribution_post_checks_in_order() {
    let mut w = World::new().await;
    let path = format!("/v1/graph/projects/{}/contributions", w.p);
    let rw = w.rw.clone();
    let json_ct = Some("application/json");
    // 200000 bytes still reach the parser (invalid JSON), 200001 do not; with and without a declared length.
    for declare in [true, false] {
        let r = graph_send(
            &mut w.app,
            "POST",
            &path,
            Some(&rw),
            json_ct,
            vec![b'x'; 200_000],
            declare,
        )
        .await;
        assert_eq!(
            (r.status, r.error().0.as_str()),
            (400, "INVALID_JSON"),
            "declare {declare}"
        );
        let r = graph_send(
            &mut w.app,
            "POST",
            &path,
            Some(&rw),
            json_ct,
            vec![b'x'; 200_001],
            declare,
        )
        .await;
        assert_eq!(
            (r.status, r.error().0.as_str()),
            (413, "SIZE_LIMIT"),
            "declare {declare}"
        );
    }
    // The content type is checked before size and JSON; `application/json; charset=utf-8` passes.
    let r = graph_send(
        &mut w.app,
        "POST",
        &path,
        Some(&rw),
        Some("text/plain"),
        vec![b'x'; 200_001],
        true,
    )
    .await;
    assert_eq!((r.status, r.error().0.as_str()), (415, "CONTENT_TYPE"));
    let r = graph_send(
        &mut w.app,
        "POST",
        &path,
        Some(&rw),
        None,
        b"{}".to_vec(),
        true,
    )
    .await;
    assert_eq!(r.status, 415, "no content type");
    let ok = json!({"contributionId": "ct", "nodes": [{"type": "claim", "title": "T", "body": "b", "provenance": source()}]});
    let r = graph_send(
        &mut w.app,
        "POST",
        &path,
        Some(&rw),
        Some("application/json; charset=utf-8"),
        ok.to_string().into_bytes(),
        true,
    )
    .await;
    assert_eq!(
        (r.status, r.json()["status"].as_str()),
        (200, Some("applied")),
        "{}",
        String::from_utf8_lossy(&r.body)
    );
    // A bad token is refused before the body is looked at; an anonymous caller after the JSON parse.
    let bogus = format!("cbp_{}", "z".repeat(43));
    let r = graph_send(
        &mut w.app,
        "POST",
        &path,
        Some(&bogus),
        Some("text/plain"),
        b"{}".to_vec(),
        true,
    )
    .await;
    assert_eq!((r.status, r.error().0.as_str()), (401, "invalid_token"));
    let r = graph_send(
        &mut w.app,
        "POST",
        &path,
        None,
        json_ct,
        b"{oops".to_vec(),
        true,
    )
    .await;
    assert_eq!((r.status, r.error().0.as_str()), (400, "INVALID_JSON"));
    let r = graph_send(
        &mut w.app,
        "POST",
        &path,
        None,
        json_ct,
        ok.to_string().into_bytes(),
        true,
    )
    .await;
    assert_eq!(
        (r.status, r.error().0.as_str()),
        (404, "not_found"),
        "private project, anonymous"
    );
    // Not an object: a receipt that was returned, not an HTTP error.
    let r = graph_send(
        &mut w.app,
        "POST",
        &path,
        Some(&rw),
        json_ct,
        b"[1]".to_vec(),
        true,
    )
    .await;
    assert_eq!(
        (r.status, r.json()["status"].as_str()),
        (200, Some("returned"))
    );
    // A read-only token cannot contribute (visible but not allowed).
    let ro = w.ro.clone();
    let r = graph_post(&mut w.app, &path, &ro, &ok).await;
    assert_eq!((r.status, r.error().0.as_str()), (403, "forbidden"));
}

#[tokio::test]
async fn graph_http_archived_projects_read_but_do_not_write() {
    let mut w = World::new().await;
    let (p, rw) = (w.p.clone(), w.rw.clone());
    let r = w
        .app
        .post(&format!("/v1/projects/{p}/archive"), json!({}))
        .await;
    assert_eq!(r.status, 200);
    let path = format!("/v1/graph/projects/{p}/contributions");
    let r = graph_post(
        &mut w.app,
        &path,
        &rw,
        &json!({"contributionId": "late", "nodes": []}),
    )
    .await;
    assert_eq!((r.status, r.error().0.as_str()), (409, "PROJECT_ARCHIVED"));
    let r = w.app.get(&format!("/v1/graph/projects/{p}/query")).await;
    assert_eq!(r.status, 200);
}

#[tokio::test]
async fn graph_http_identity_comes_from_bearer_then_cookie_then_nobody() {
    let mut w = World::new().await;
    let (p, rw) = (w.p.clone(), w.rw.clone());
    // A cookie reads the owner's projects; the same request after the cookie is dropped is anonymous
    // (the public project only) and starts a session.
    let both = w.app.get("/v1/graph/projects").await.json()["projects"]
        .as_array()
        .unwrap()
        .len();
    assert_eq!(both, 2);
    w.app.cookie = None;
    let r = w.app.get("/v1/graph/projects").await;
    assert_eq!(r.json()["projects"].as_array().unwrap().len(), 1);
    assert!(
        r.set_cookies()
            .iter()
            .any(|c| c.starts_with("cboard_session=")),
        "{:?}",
        r.set_cookies()
    );
    assert!(w.app.cookie.is_some());
    let r = w.app.get("/v1/graph/projects").await;
    assert_eq!(
        r.json()["projects"].as_array().unwrap().len(),
        2,
        "the new session"
    );
    assert!(
        r.set_cookies().is_empty(),
        "a valid session is not replaced"
    );
    // A bearer wins over a cookie; a bad bearer is 401 although the cookie is good.
    let mut req = w.app.request("GET", "/v1/graph/whoami", None);
    req.headers_mut().insert(
        header::AUTHORIZATION,
        format!("Bearer {rw}").parse().unwrap(),
    );
    let r = w.app.send(req).await;
    assert_eq!(r.json()["project"]["id"], p.as_str());
    let mut req = w.app.request("GET", "/v1/graph/projects", None);
    req.headers_mut()
        .insert(header::AUTHORIZATION, "Bearer nope".parse().unwrap());
    let r = w.app.send(req).await;
    assert_eq!((r.status, r.error().0.as_str()), (401, "invalid_token"));
    // Two Authorization headers are refused.
    let mut req = w.app.request("GET", "/v1/graph/whoami", None);
    req.headers_mut().append(
        header::AUTHORIZATION,
        format!("Bearer {rw}").parse().unwrap(),
    );
    req.headers_mut().append(
        header::AUTHORIZATION,
        format!("Bearer {rw}").parse().unwrap(),
    );
    let r = w.app.send(req).await;
    assert_eq!(r.status, 401);
    // The token's own project is all it lists; an expired one is refused.
    let r = graph_send(
        &mut w.app,
        "GET",
        "/v1/graph/projects",
        Some(&rw),
        None,
        vec![],
        false,
    )
    .await;
    let ids: Vec<String> = r.json()["projects"]
        .as_array()
        .unwrap()
        .iter()
        .map(|p| p["id"].as_str().unwrap().to_owned())
        .collect();
    assert_eq!(ids, std::slice::from_ref(&p));
    w.app.advance_secs(31 * 86_400);
    let r = graph_send(
        &mut w.app,
        "GET",
        "/v1/graph/whoami",
        Some(&rw),
        None,
        vec![],
        false,
    )
    .await;
    assert_eq!((r.status, r.error().0.as_str()), (401, "invalid_token"));
}

#[tokio::test]
async fn graph_http_host_and_origin_guard() {
    let mut w = World::new().await;
    let p = w.p.clone();
    let path = format!("/v1/graph/projects/{p}");
    for (host, origin, ok) in [
        (Some("127.0.0.1:5393"), None, true),
        (Some("localhost:5393"), Some("http://localhost:5393"), true),
        (Some("[::1]:5393"), None, true),
        (Some("evil.example"), None, false),
        (None, None, false),
        (Some("127.0.0.1:5393"), Some("http://evil.example"), false),
    ] {
        let mut b = Request::builder().method("GET").uri(&path);
        if let Some(h) = host {
            b = b.header(header::HOST, h);
        }
        if let Some(o) = origin {
            b = b.header(header::ORIGIN, o);
        }
        let r = w.app.send(b.body(Body::empty()).unwrap()).await;
        if ok {
            assert_ne!(r.status, 403, "{host:?} {origin:?}");
        } else {
            assert_eq!(r.status, 403, "{host:?} {origin:?}");
            assert_eq!(r.json()["error"]["code"], -32000);
            assert_eq!(r.json()["jsonrpc"], "2.0");
            assert!(
                r.set_cookies().is_empty(),
                "a refused request starts no session"
            );
        }
    }
}

#[tokio::test]
async fn graph_http_only_the_closed_route_set_exists() {
    let mut w = World::new().await;
    let p = w.p.clone();
    let rw = w.rw.clone();
    let missing = |r: &Resp, status: u16, code: &str, message: &str| {
        assert_eq!(
            (r.status, r.error().0, r.error().1),
            (status, code.to_owned(), message.to_owned())
        );
    };
    // `/v1/graph` without the slash is not a graph route: the session API's 404.
    let r = w.app.get("/v1/graph").await;
    missing(&r, 404, "NOT_FOUND", "no such route");
    let r = w.app.get("/v1/graph/").await;
    missing(&r, 404, "NOT_FOUND", "Not found.");
    let r = w.app.get("/v1/graph/whoami/extra").await;
    missing(&r, 404, "NOT_FOUND", "Not found.");
    let r = w
        .app
        .get("/v1/graph/projects/00000000-0000-0000-0000-0000000000aa")
        .await;
    missing(&r, 404, "NOT_FOUND", "Not found.");
    for tail in [
        "paths",
        "changes",
        "activity",
        "health",
        "guide",
        "contributions",
        "nodes",
        "views",
        "documents/prd",
        "edges/x",
    ] {
        let r = graph_send(
            &mut w.app,
            "GET",
            &format!("/v1/graph/projects/{p}/{tail}"),
            Some(&rw),
            None,
            vec![],
            false,
        )
        .await;
        missing(&r, 404, "NOT_FOUND", "Not found.");
    }
    // Writes other than the contribution POST: 404 outside a project, 405 inside one.
    for (method, path) in [
        ("POST", "/v1/graph/projects".to_owned()),
        ("POST", "/v1/graph/whoami".to_owned()),
        ("PUT", "/v1/graph/other".to_owned()),
    ] {
        let r = graph_send(&mut w.app, method, &path, Some(&rw), None, vec![], false).await;
        missing(&r, 404, "NOT_FOUND", "Not found.");
    }
    for (method, tail) in [
        ("POST", "query"),
        ("PATCH", ""),
        ("DELETE", "nodes/x"),
        ("PUT", "contributions"),
        ("POST", "contributions/extra"),
    ] {
        let r = graph_send(
            &mut w.app,
            method,
            &format!("/v1/graph/projects/{p}/{tail}"),
            Some(&rw),
            None,
            vec![],
            false,
        )
        .await;
        missing(&r, 405, "METHOD_NOT_ALLOWED", "Read-only endpoint.");
    }
}

#[tokio::test]
async fn graph_http_query_string_is_validated_like_the_zod_schema() {
    let mut w = World::loaded().await;
    let (p, c1) = (w.p.clone(), w.nodes[1].clone());
    for bad in [
        "limit=0",
        "limit=301",
        "limit=x",
        "limit=1.5",
        "depth=3",
        "since=-1",
        "direction=up",
        "cursor=zzz",
        "node_id=zzz",
        "bogus=1",
        "text=a&since=1",
    ] {
        let r = w
            .app
            .get(&format!("/v1/graph/projects/{p}/query?{bad}"))
            .await;
        let (code, _) = r.error();
        assert_eq!(r.status, 400, "{bad}: {}", String::from_utf8_lossy(&r.body));
        // `since` with text is the storage's own refusal; every other breach is the schema's.
        assert_eq!(
            code,
            if bad == "text=a&since=1" {
                "invalid_since"
            } else {
                "INVALID_QUERY"
            },
            "{bad}"
        );
    }
    let r = w
        .app
        .get(&format!("/v1/graph/projects/{p}/query?limit=1&limit=2"))
        .await;
    assert_eq!(
        r.json()["nodes"].as_array().unwrap().len(),
        2,
        "the last value wins"
    );
    let r = w
        .app
        .get(&format!(
            "/v1/graph/projects/{p}/query?node_id={c1}&depth=1&text="
        ))
        .await;
    assert_eq!(r.status, 200);
    // Edges and nodes: ids are checked before access, limits by the storage.
    let r = w
        .app
        .get(&format!("/v1/graph/projects/{p}/edges?limit=0"))
        .await;
    assert_eq!((r.status, r.error().0.as_str()), (400, "invalid_bound"));
    let r = w
        .app
        .get(&format!("/v1/graph/projects/{p}/edges?limit=abc"))
        .await;
    assert_eq!((r.status, r.error().0.as_str()), (400, "invalid_bound"));
    let r = w
        .app
        .get(&format!("/v1/graph/projects/{p}/edges?since=abc"))
        .await;
    assert_eq!(r.status, 400);
    // An anonymous request starts a session, so each of these drops the cookie first.
    w.app.cookie = None;
    let r = w
        .app
        .get(&format!("/v1/graph/projects/{p}/nodes/zzz"))
        .await;
    assert_eq!(
        (r.status, r.error().0.as_str()),
        (400, "invalid_id"),
        "before access is decided"
    );
    w.app.cookie = None;
    let r = w
        .app
        .get(&format!("/v1/graph/projects/{p}/nodes/{c1}"))
        .await;
    assert_eq!((r.status, r.error().0.as_str()), (404, "not_found"));
    let r = w
        .app
        .get(&format!("/v1/graph/projects/{p}/views/prd?cursor=zzz"))
        .await;
    assert_eq!(
        (r.status, r.error().0.as_str()),
        (400, "invalid_id"),
        "the owner's session"
    );
}
