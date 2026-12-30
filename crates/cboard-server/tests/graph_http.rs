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
use serde_json::json;

use common::world::*;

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

#[path = "../../cboard-storage/src/graph/test_seed.rs"]
mod test_seed;

/// A project seeded by direct inserts with \`nodes\` claims and \`edges\` edges (#312 skeleton reads).
async fn seeded_world(nodes: usize, edges: usize) -> World {
    let w = World::new().await;
    let actor = w.app.user.clone();
    let rows: Vec<test_seed::SeedRow> = (0..nodes)
        .map(|i| test_seed::SeedRow {
            id: test_seed::seed_id(0x312, i),
            ty: "claim".into(),
            title: format!("claim {i}"),
            aliases: vec![],
            lifecycle: "active".into(),
            body: "b".repeat(2048),
            properties: None,
            namespace: None,
        })
        .collect();
    let links: Vec<test_seed::SeedEdge> = (0..edges)
        .map(|i| {
            (
                test_seed::seed_id(0xe, i),
                rows[i % nodes].id.clone(),
                rows[(i + 1) % nodes].id.clone(),
                "supports".to_owned(),
            )
        })
        .collect();
    w.app
        .db
        .write(|conn| {
            test_seed::seed_rows(conn, &w.p, &actor, &rows)?;
            test_seed::seed_edges(conn, &w.p, &actor, &links)
        })
        .unwrap();
    w
}

#[tokio::test]
async fn graph_http_skeleton_reads_page_lean_nodes_and_edges() {
    let mut w = seeded_world(1100, 1100).await;
    let p = w.p.clone();
    let r = w
        .app
        .get(&format!(
            "/v1/graph/projects/{p}/query?fields=skeleton&limit=1000"
        ))
        .await;
    assert_eq!(r.status, 200);
    let page = r.json();
    assert_eq!(page["nodes"].as_array().unwrap().len(), 1000);
    assert_eq!(page["edges"].as_array().unwrap().len(), 0);
    let node = page["nodes"][0].as_object().unwrap();
    assert!(node.get("body").is_none() && node.get("properties").is_none());
    assert!(node.get("title").is_some() && node.get("namespace").is_some());
    // The order of the names does not matter.
    let swapped = w
        .app
        .get(&format!(
            "/v1/graph/projects/{p}/query?limit=1000&fields=skeleton"
        ))
        .await
        .json();
    assert_eq!(swapped["nodes"], page["nodes"]);
    // Defaults: 500 skeleton nodes, 1000 skeleton edges.
    let nodes = w
        .app
        .get(&format!("/v1/graph/projects/{p}/query?fields=skeleton"))
        .await
        .json();
    assert_eq!(nodes["nodes"].as_array().unwrap().len(), 500);
    let edges = w
        .app
        .get(&format!("/v1/graph/projects/{p}/edges?fields=skeleton"))
        .await
        .json();
    assert_eq!(edges["edges"].as_array().unwrap().len(), 1000);
    assert_eq!(edges["truncated"], true);
    let keys: Vec<&String> = edges["edges"][0].as_object().unwrap().keys().collect();
    assert_eq!(keys.len(), 5, "skeleton edge keys: {keys:?}");
    let all = w
        .app
        .get(&format!(
            "/v1/graph/projects/{p}/edges?fields=skeleton&limit=5000"
        ))
        .await;
    assert_eq!(all.status, 200);
    assert_eq!(all.json()["edges"].as_array().unwrap().len(), 1100);
    // Refusals.
    for bad in [
        "query?fields=bogus",
        "edges?fields=bogus",
        "query?limit=1000",
        "query?fields=skeleton&limit=2001",
        "edges?fields=skeleton&limit=5001",
        "query?fields=skeleton&incident_edges=true",
    ] {
        let r = w.app.get(&format!("/v1/graph/projects/{p}/{bad}")).await;
        assert_eq!(r.status, 400, "{bad}");
    }
    let r = w
        .app
        .get(&format!("/v1/graph/projects/{p}/query?fields=bogus"))
        .await;
    assert_eq!(r.json()["error"]["code"], "INVALID_QUERY");
}

#[tokio::test]
async fn graph_http_reads_legacy_inline_and_pointer_docs_nodes_alike() {
    let mut w = World::new().await;
    let p = w.p.clone();
    let token = w.rw.clone();
    let prov = json!([{"kind": "url", "ref": "https://example.com/docs"}]);
    let body = json!({
        "contributionId": "pointer-fallback",
        "nodes": [
            {"type": "source", "title": "Legacy guide", "body": "Full legacy body. ".repeat(40),
             "properties": {"path": "docs/legacy.md"}, "provenance": prov},
            {"type": "source", "title": "Pointer guide", "body": "Short excerpt.",
             "properties": {"path": "docs/pointer.md", "pointer": "repo", "contentSha256": "a".repeat(64)},
             "provenance": prov}
        ]
    });
    let r = graph_post(
        &mut w.app,
        &format!("/v1/graph/projects/{p}/contributions"),
        &token,
        &body,
    )
    .await;
    assert_eq!(r.status, 200, "{}", r.json());
    let page = w
        .app
        .get(&format!("/v1/graph/projects/{p}/query?types=source"))
        .await
        .json();
    let nodes = page["nodes"].as_array().unwrap();
    assert_eq!(nodes.len(), 2);
    for n in nodes {
        assert!(!n["body"].as_str().unwrap().is_empty());
        let one = w
            .app
            .get(&format!(
                "/v1/graph/projects/{p}/nodes/{}",
                n["id"].as_str().unwrap()
            ))
            .await
            .json();
        assert_eq!(one["node"]["body"], n["body"]);
        assert_eq!(one["node"]["properties"], n["properties"]);
    }
    let pointer = nodes
        .iter()
        .find(|n| n["title"] == "Pointer guide")
        .unwrap();
    assert_eq!(pointer["properties"]["pointer"], "repo");
    let legacy = nodes.iter().find(|n| n["title"] == "Legacy guide").unwrap();
    assert!(legacy["properties"].get("pointer").is_none());
}

#[tokio::test]
async fn graph_http_edges_by_layer_leave_out_edges_to_other_layers() {
    let mut w = World::loaded().await;
    let p = w.p.clone();
    let nodes = w
        .app
        .get(&format!("/v1/graph/projects/{p}/query?limit=300"))
        .await
        .json();
    let research: std::collections::HashSet<&str> = nodes["nodes"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|n| n["layer"] == "research")
        .filter_map(|n| n["id"].as_str())
        .collect();
    let all = w
        .app
        .get(&format!("/v1/graph/projects/{p}/edges"))
        .await
        .json();
    let all = all["edges"].as_array().unwrap();
    let want: Vec<&serde_json::Value> = all
        .iter()
        .filter(|e| {
            ["from", "to"]
                .iter()
                .all(|k| research.contains(e[k].as_str().unwrap()))
        })
        .map(|e| &e["id"])
        .collect();
    assert!(want.len() < all.len(), "the fixtures link across layers");
    let page = w
        .app
        .get(&format!("/v1/graph/projects/{p}/edges?layers=research"))
        .await
        .json();
    let got: Vec<&serde_json::Value> = page["edges"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| &e["id"])
        .collect();
    assert_eq!(got, want);
}

#[tokio::test]
async fn graph_http_query_filters_by_lifecycle() {
    let mut w = seeded_world(3, 0).await;
    let p = w.p.clone();
    for (list, count) in [
        ("active", 3),
        ("superseded,merged", 0),
        ("superseded,active", 3),
    ] {
        let url = format!("/v1/graph/projects/{p}/query?lifecycles={list}");
        let r = w.app.get(&url).await;
        assert_eq!(r.status, 200, "{list}");
        assert_eq!(r.json()["nodes"].as_array().unwrap().len(), count, "{list}");
    }
    let long = vec!["active"; 11].join(",");
    let url = format!("/v1/graph/projects/{p}/query?lifecycles={long}");
    assert_eq!(w.app.get(&url).await.status, 400);
}
