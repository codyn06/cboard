//! `/v1/graph/*`: the closed REST set of packages/mcp/src/index.ts (whoami, projects, project,
//! query, nodes, edges, documents, views, POST contributions). The caller is a bearer token, or
//! the session cookie for GET reads, or anonymous (public projects only). Errors keep the graph
//! codes (`invalid_token`, `not_found`, ...), not the session API's upper-case ones.

use crate::{
    app::{add_cookie, blocking, AppState},
    errors::{json_response, rest_access_error, rest_graph_error, ApiError, ApiResult},
};
use axum::{
    body::Body,
    http::{header, request::Parts, HeaderMap, HeaderValue, Method, Response, StatusCode},
};
use cboard_core::{
    graph::{contribution::is_zod_uuid, documents::is_uuid_shape, registry::registry},
    policy::Action,
    text::utf16_len,
};
use cboard_storage::{
    access::{self, AccessError, Principal},
    graph::{
        contributions::{submit_contribution, Contributor},
        read::{split_cursor, GraphQuery, Reader, SKELETON_LIMIT},
        GraphError,
    },
};
use rusqlite::Connection;
use serde_json::{json, Value};
use std::{collections::HashMap, sync::Arc};

/// Largest contribution body (`POST .../contributions`).
const CONTRIBUTION_LIMIT: usize = 200_000;

enum Out {
    Json(Value),
    Markdown(String),
}

fn invalid_token() -> ApiError {
    ApiError::new(401, "invalid_token", "invalid_token")
}

fn not_found_route() -> ApiError {
    ApiError::not_found("Not found.")
}

fn graph_err(status: u16, code: &'static str, message: &str) -> ApiError {
    rest_graph_error(GraphError::api(status, code, message))
}

/// Answers a `/v1/graph/` request. A GET without a session cookie also starts a session
/// (spec 8.1 item 1), though that request itself is served to whoever it names.
pub async fn respond(st: &Arc<AppState>, parts: &Parts, body: Body) -> Response<Body> {
    if let Some(refusal) = guard(&parts.headers, &st.allowed_origins) {
        return refusal;
    }
    let mint = parts.method == Method::GET && st.claims_from(&parts.headers).is_none();
    let mut res = match handle(st, parts, body).await {
        Ok(Out::Json(v)) => json_response(200, &v, &[]),
        Ok(Out::Markdown(text)) => markdown_response(text),
        Err(e) => challenge_response(e),
    };
    if mint {
        if let Ok((_, cookie)) = st.mint() {
            add_cookie(&mut res, &cookie);
        }
    }
    res
}

/// An error response; a 401 carries the Bearer challenge.
pub(crate) fn challenge_response(e: ApiError) -> Response<Body> {
    let unauthenticated = e.status == 401;
    let mut res = e.into_response();
    if unauthenticated {
        res.headers_mut().insert(
            header::WWW_AUTHENTICATE,
            HeaderValue::from_static("Bearer realm=\"cboard\""),
        );
    }
    res
}

fn markdown_response(text: String) -> Response<Body> {
    let mut res = Response::new(Body::from(text));
    let h = res.headers_mut();
    h.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("text/markdown; charset=utf-8"),
    );
    h.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    h.insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    res
}

/// DNS-rebinding guard of the MCP SDK (`localhostHostValidation` + `localhostOriginValidation`):
/// the Host hostname must be a loopback name or one of the allowed origins' hostnames, and a
/// present Origin must be as well. Answers 403 with the SDK's JSON-RPC error body.
pub(crate) fn guard(headers: &HeaderMap, allowed_origins: &[String]) -> Option<Response<Body>> {
    guard_host(headers, allowed_origins).or_else(|| guard_origin(headers, allowed_origins))
}

fn allowed_hosts(allowed_origins: &[String]) -> Vec<String> {
    let mut hosts: Vec<String> = ["localhost", "127.0.0.1", "[::1]"]
        .map(str::to_owned)
        .to_vec();
    hosts.extend(allowed_origins.iter().filter_map(|o| parse_origin_host(o)));
    hosts
}

/// Validates that the request carries exactly one `Host` header whose hostname is loopback or in
/// `allowed_origins`. Called once at the top of the HTTP dispatcher to block DNS rebinding across
/// every route (API, static, WebSocket, MCP, and health).
pub(crate) fn guard_host(
    headers: &HeaderMap,
    allowed_origins: &[String],
) -> Option<Response<Body>> {
    let hosts = allowed_hosts(allowed_origins);
    let allowed = |name: &str| hosts.iter().any(|h| h == name);
    let mut all = headers.get_all(header::HOST).iter();
    let Some(first) = all.next() else {
        return Some(refuse("Missing Host header".to_owned()));
    };
    if all.next().is_some() {
        return Some(refuse("Duplicate Host header".to_owned()));
    }
    match first.to_str().ok() {
        None => Some(refuse("Invalid Host header".to_owned())),
        Some(h) => match parse_authority_host(h) {
            Some(host) if allowed(&host) => None,
            _ => Some(refuse(format!("Invalid Host: {h}"))),
        },
    }
}

/// Validates that any present `Origin` header names a loopback host or an allowed origin's host.
pub(crate) fn guard_origin(
    headers: &HeaderMap,
    allowed_origins: &[String],
) -> Option<Response<Body>> {
    let hosts = allowed_hosts(allowed_origins);
    let allowed = |name: &str| hosts.iter().any(|h| h == name);
    for raw in headers.get_all(header::ORIGIN) {
        let Ok(origin) = raw.to_str() else {
            return Some(refuse("Invalid Origin header".to_owned()));
        };
        match parse_origin_host(origin) {
            Some(h) if allowed(&h) => {}
            Some(h) => return Some(refuse(format!("Invalid Origin: {h}"))),
            None => return Some(refuse(format!("Invalid Origin: {origin}"))),
        }
    }
    None
}

/// Parses an `http(s)://<host>[:<port>]` origin strictly, rejecting paths, queries, fragments,
/// userinfo, and trailing host bytes.
fn parse_origin_host(origin: &str) -> Option<String> {
    let (scheme, authority) = origin.split_once("://")?;
    if !scheme.eq_ignore_ascii_case("http") && !scheme.eq_ignore_ascii_case("https") {
        return None;
    }
    parse_authority_host(authority)
}

/// Strictly parses `host[:port]` (RFC 9110 `Host` syntax; IPv6 keeps its brackets) and returns
/// the lower-case host. Rejects userinfo (`@`), paths (`/`), queries (`?`), fragments (`#`),
/// whitespace, invalid ports, and trailing bytes after `]`.
fn parse_authority_host(authority: &str) -> Option<String> {
    if authority.is_empty()
        || authority.chars().any(|c| {
            matches!(c, '/' | '@' | '?' | '#' | '\\') || c.is_ascii_control() || c.is_whitespace()
        })
    {
        return None;
    }
    let (host, port) = if authority.starts_with('[') {
        let end = authority.find(']')?;
        let host = &authority[..=end];
        let rest = &authority[end + 1..];
        let port = if rest.is_empty() {
            None
        } else {
            Some(rest.strip_prefix(':')?)
        };
        (host, port)
    } else if let Some((host, port)) = authority.split_once(':') {
        if host.contains('[') || host.contains(']') || port.contains(':') {
            return None;
        }
        (host, Some(port))
    } else {
        if authority.contains('[') || authority.contains(']') {
            return None;
        }
        (authority, None)
    };
    if host.is_empty() {
        return None;
    }
    if let Some(p) = port {
        if p.is_empty() || !p.bytes().all(|b| b.is_ascii_digit()) || p.parse::<u16>().is_err() {
            return None;
        }
    }
    Some(host.to_ascii_lowercase())
}

fn refuse(message: String) -> Response<Body> {
    let body = json!({"jsonrpc": "2.0", "error": {"code": -32000, "message": message}, "id": null});
    let mut res = Response::new(Body::from(body.to_string()));
    *res.status_mut() = StatusCode::FORBIDDEN;
    res.headers_mut().insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("application/json"),
    );
    res
}

/// The `Authorization` header: absent, or one value. Several (or a non-text one) is an invalid token.
pub(crate) fn authorization(headers: &HeaderMap) -> ApiResult<Option<String>> {
    let mut all = headers.get_all(header::AUTHORIZATION).iter();
    let Some(first) = all.next() else {
        return Ok(None);
    };
    if all.next().is_some() {
        return Err(invalid_token());
    }
    first
        .to_str()
        .map(|s| Some(s.to_owned()))
        .map_err(|_| invalid_token())
}

async fn handle(st: &Arc<AppState>, parts: &Parts, body: Body) -> ApiResult<Out> {
    let get = parts.method == Method::GET;
    let principal = match authorization(&parts.headers)? {
        // Browser identity is accepted for reads only; writes ignore cookies.
        None if get && st.claims_from(&parts.headers).is_some() => Principal::Human {
            id: st.local_user.clone(),
        },
        None => Principal::Anonymous,
        Some(header) => {
            blocking(st, move |st| {
                st.read(|conn| {
                    access::authenticate(conn, st.now(), Some(&header), None)
                        .map_err(rest_access_error)
                })
            })
            .await?
        }
    };
    let segs: Vec<&str> = parts
        .uri
        .path()
        .split('/')
        .filter(|s| !s.is_empty())
        .collect();
    if segs.len() == 3 && get {
        match segs[2] {
            "whoami" => {
                return read_json(st, move |st, conn| {
                    access::whoami(conn, st.now(), &principal).map_err(rest_access_error)
                })
                .await
            }
            "projects" => {
                let include_metrics =
                    form_urlencoded::parse(parts.uri.query().unwrap_or("").as_bytes())
                        .any(|(k, v)| k == "include_metrics" && v == "true");
                return read_json(st, move |st, conn| {
                    let list = access::list_projects(conn, st.now(), &principal)
                        .map_err(rest_access_error)?;
                    if !include_metrics {
                        return Ok(
                            json!({"projects": list.iter().map(|p| p.to_json()).collect::<Vec<_>>()}),
                        );
                    }
                    let mut out = Vec::with_capacity(list.len());
                    for p in &list {
                        let metrics = access::project_metrics(conn, &p.id, p.read_context)
                            .map_err(rest_access_error)?;
                        out.push(p.to_json_with_metrics(&metrics, p.read_context));
                    }
                    Ok(json!({ "projects": out }))
                })
                .await;
            }
            _ => {}
        }
    }
    let project = match (segs.get(2), segs.get(3)) {
        (Some(&"projects"), Some(id)) if is_zod_uuid(id) => id.to_ascii_lowercase(),
        _ => return Err(not_found_route()),
    };
    let rest = &segs[4..];
    if parts.method == Method::POST && rest == ["contributions"] {
        return contribute(st, &parts.headers, body, principal, project).await;
    }
    if !get {
        return Err(ApiError::new(
            405,
            "METHOD_NOT_ALLOWED",
            "Read-only endpoint.",
        ));
    }
    let params: Vec<(String, String)> =
        form_urlencoded::parse(parts.uri.query().unwrap_or("").as_bytes())
            .into_owned()
            .collect();
    // URLSearchParams.get: the first value of a name.
    let param = |name: &str| {
        params
            .iter()
            .find(|(k, _)| k == name)
            .map(|(_, v)| v.clone())
    };
    let flag = |name: &str| param(name).as_deref() == Some("true");
    match rest {
        [] => {
            read_json(st, move |st, conn| {
                let access = access::authorize(
                    conn,
                    st.now(),
                    &principal,
                    &project,
                    Action::GraphRead,
                    None,
                )
                .map_err(rest_access_error)?;
                Ok(json!({"project": access.to_json(), "registry": registry()}))
            })
            .await
        }
        ["query", ..] => {
            let query = parse_query(&params)
                .map_err(|()| graph_err(400, "INVALID_QUERY", "Invalid graph query."))?;
            read_with(st, principal, project, move |r| {
                r.query_graph(&query).map_err(rest_graph_error)
            })
            .await
        }
        ["nodes", node, ..] => {
            let (edge_cursor, inactive) = (
                param("edge_cursor").filter(|c| !c.is_empty()),
                flag("include_inactive"),
            );
            // The id checks come before the authorization, as in Node's reader.
            let node = expect_uuid(node)?;
            if let Some(c) = &edge_cursor {
                expect_uuid(c)?;
            }
            read_with(st, principal, project, move |r| {
                r.get_node(&node, edge_cursor.as_deref(), inactive)
                    .map_err(rest_graph_error)
            })
            .await
        }
        ["edges"] => {
            let skeleton = skeleton_fields(param("fields").as_deref())?;
            let limit = match param("limit") {
                None if skeleton => 1000,
                None => 200,
                Some(v) => js_int(&v).ok_or_else(invalid_bound)?,
            };
            let since = param("since")
                .map(|v| js_int(&v).ok_or_else(invalid_bound))
                .transpose()?;
            let layers: Option<Vec<String>> =
                param("layers").map(|l| l.split(',').map(str::to_owned).collect());
            let (namespace, cursor, inactive) = (
                param("namespace"),
                param("cursor"),
                flag("include_inactive"),
            );
            read_with(st, principal, project, move |r| {
                r.query_edges(
                    namespace.as_deref(),
                    cursor.as_deref(),
                    limit,
                    inactive,
                    since,
                    layers.as_deref(),
                    skeleton,
                )
                .map_err(rest_graph_error)
            })
            .await
        }
        ["changes"] => {
            let limit = match param("limit") {
                None => 20,
                Some(v) => js_int(&v).ok_or_else(invalid_bound)?,
            };
            let cursor = param("cursor");
            read_with(st, principal, project, move |r| {
                r.recent_changes(limit, cursor.as_deref())
                    .map_err(rest_graph_error)
            })
            .await
        }
        ["clean"] => {
            let limit = match param("limit") {
                None => 100,
                Some(v) => js_int(&v).ok_or_else(invalid_bound)?,
            };
            let (check, cursor) = (param("check"), param("cursor"));
            let now = st.now();
            read_with(st, principal, project, move |r| {
                match check {
                    Some(name) => r.clean_check(&name, cursor.as_deref(), limit, now),
                    None => r.clean_counts(now),
                }
                .map_err(rest_graph_error)
            })
            .await
        }
        ["documents"] => {
            read_with(st, principal, project, |r| {
                r.document_tree().map_err(rest_graph_error)
            })
            .await
        }
        ["documents", slug, "pages", page, ..] => {
            let (slug, page) = (slug.to_string(), expect_uuid(page)?);
            read_with(st, principal, project, move |r| {
                r.document_page(&slug, &page).map_err(rest_graph_error)
            })
            .await
        }
        ["documents", slug, "export"] => {
            let slug = slug.to_string();
            let text = blocking(st, move |st| {
                st.read(|conn| {
                    let reader = reader(st, conn, &principal, &project)?;
                    reader
                        .export_document(&slug)
                        .map_err(rest_graph_error)?
                        .ok_or_else(|| graph_err(404, "not_found", "Document not found."))
                })
            })
            .await?;
            Ok(Out::Markdown(text))
        }
        ["views", view, ..] => {
            if !["prd", "research", "plan", "handoff"].contains(view) {
                return Err(graph_err(400, "INVALID_ARGUMENTS", "Invalid arguments."));
            }
            let (view, cursor) = (view.to_string(), param("cursor").filter(|c| !c.is_empty()));
            read_with(st, principal, project, move |r| {
                r.render_view(&view, cursor.as_deref())
                    .map_err(rest_graph_error)
            })
            .await
        }
        _ => Err(not_found_route()),
    }
}

fn invalid_bound() -> ApiError {
    graph_err(400, "invalid_bound", "Expected integer")
}

fn expect_uuid(s: &str) -> ApiResult<String> {
    if is_uuid_shape(s) {
        Ok(s.to_ascii_lowercase())
    } else {
        Err(graph_err(400, "invalid_id", "Expected UUID"))
    }
}

async fn read_json(
    st: &Arc<AppState>,
    f: impl FnOnce(&AppState, &Connection) -> ApiResult<Value> + Send + 'static,
) -> ApiResult<Out> {
    blocking(st, move |st| st.read(|conn| f(st, conn)))
        .await
        .map(Out::Json)
}

/// `authorize(graph.read)` and a reader at the access it decided.
fn reader<'c>(
    st: &AppState,
    conn: &'c Connection,
    principal: &Principal,
    project: &str,
) -> ApiResult<Reader<'c>> {
    let access = access::authorize(conn, st.now(), principal, project, Action::GraphRead, None)
        .map_err(rest_access_error)?;
    Reader::new(conn, &access.id, access.read_context).map_err(rest_graph_error)
}

async fn read_with(
    st: &Arc<AppState>,
    principal: Principal,
    project: String,
    f: impl FnOnce(&Reader<'_>) -> ApiResult<Value> + Send + 'static,
) -> ApiResult<Out> {
    read_json(st, move |st, conn| {
        f(&reader(st, conn, &principal, &project)?)
    })
    .await
}

/// `Number(text)` as an integer: an empty string is 0; NaN, fractions and infinities are none.
fn js_int(text: &str) -> Option<i64> {
    let t = text.trim();
    let n: f64 = if t.is_empty() { 0.0 } else { t.parse().ok()? };
    (n.is_finite() && n.fract() == 0.0 && n.abs() <= 9_007_199_254_740_991.0).then_some(n as i64)
}

/// `z.object(queryFields).strict()` over the query string: a later value of a name replaces an
/// earlier one; an unknown name, a bad type or a bound breach refuses the whole query.
fn parse_query(params: &[(String, String)]) -> Result<GraphQuery, ()> {
    let last: HashMap<&str, &str> = params
        .iter()
        .map(|(k, v)| (k.as_str(), v.as_str()))
        .collect();
    let list = |v: &str, max: usize| -> Result<Vec<String>, ()> {
        let items: Vec<String> = v.split(',').map(str::to_owned).collect();
        (items.len() <= max).then_some(items).ok_or(())
    };
    let text = |v: &str, max: usize| (utf16_len(v) <= max).then(|| v.to_owned()).ok_or(());
    let int = |v: &str, min: i64, max: i64| js_int(v).filter(|n| (min..=max).contains(n)).ok_or(());
    let uuid = |v: &str| is_zod_uuid(v).then(|| v.to_ascii_lowercase()).ok_or(());
    let mut q = GraphQuery::default();
    for (&k, &v) in &last {
        match k {
            "text" => q.text = Some(text(v, 2000)?),
            "types" => q.types = Some(list(v, 30)?),
            "layers" => q.layers = Some(list(v, 5)?),
            "statuses" => q.statuses = Some(list(v, 30)?),
            "relations" => q.relations = Some(list(v, 20)?),
            "derivations" => q.derivations = Some(list(v, 3)?),
            "lifecycles" => q.lifecycles = Some(list(v, 10)?),
            "node_id" => q.node_id = Some(uuid(v)?),
            // `<uuid>` or `<rank>:<uuid>`: an opaque `nextCursor` passed back.
            "cursor" => {
                uuid(split_cursor(v).0)?;
                q.cursor = Some(v.to_ascii_lowercase());
            }
            "depth" => q.depth = Some(int(v, 0, 2)?),
            "limit" => q.limit = Some(int(v, 1, SKELETON_LIMIT)?),
            "fields" => q.skeleton = skeleton_fields(Some(v)).map_err(|_| ())?,
            "since" => q.since = Some(int(v, 0, i64::MAX)?),
            "direction" if ["in", "out", "both"].contains(&v) => q.direction = Some(v.to_owned()),
            "include_inactive" => q.include_inactive = v == "true",
            "incident_edges" => q.incident_edges = v == "true",
            "client_key" => q.client_key = Some(text(v, 1024)?),
            "namespace" => q.namespace = Some(text(v, 200)?),
            _ => return Err(()),
        }
    }
    // Checked after the loop: the names arrive in any order. Only skeleton reads go past 300, and
    // skeleton node pages carry no edges, so incident_edges cannot apply to them.
    if (!q.skeleton && q.limit.is_some_and(|l| l > 300)) || (q.skeleton && q.incident_edges) {
        return Err(());
    }
    Ok(q)
}

/// `fields=skeleton|full` (#312); any other value refuses the query.
fn skeleton_fields(value: Option<&str>) -> Result<bool, ApiError> {
    match value {
        None | Some("full") => Ok(false),
        Some("skeleton") => Ok(true),
        Some(_) => Err(graph_err(400, "INVALID_QUERY", "Invalid graph query.")),
    }
}

/// `POST .../contributions`: bearer only, `application/json` (415), at most 200000 bytes (413),
/// valid JSON (400); then access and the contribution itself. Node checks in this order too, so
/// a wrong content type is refused before anyone's rights are looked at.
async fn contribute(
    st: &Arc<AppState>,
    headers: &HeaderMap,
    body: Body,
    principal: Principal,
    project: String,
) -> ApiResult<Out> {
    let json_type = headers
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| v.starts_with("application/json"));
    if !json_type {
        return Err(graph_err(415, "CONTENT_TYPE", "Use application/json."));
    }
    let too_large = || graph_err(413, "SIZE_LIMIT", "Contribution too large.");
    let declared = headers
        .get(header::CONTENT_LENGTH)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.parse::<usize>().ok());
    if declared.is_some_and(|n| n > CONTRIBUTION_LIMIT) {
        return Err(too_large());
    }
    // shortcut: a transport error while reading is reported as 413 too (as in app::Call::raw_body).
    let bytes = axum::body::to_bytes(body, CONTRIBUTION_LIMIT)
        .await
        .map_err(|_| too_large())?;
    let raw: Value = serde_json::from_slice(&bytes)
        .map_err(|_| graph_err(400, "INVALID_JSON", "Invalid JSON."))?;
    let receipt = blocking(st, move |st| {
        submit(st, &principal, &project, &raw).map_err(|e| match e {
            SubmitFail::Access(e) => rest_access_error(e),
            SubmitFail::Graph(e) => rest_graph_error(e),
        })
    })
    .await?;
    Ok(Out::Json(receipt))
}

/// Why [`submit`] refused: authorization (access layer) or a graph rule.
pub(crate) enum SubmitFail {
    Access(AccessError),
    Graph(GraphError),
}

/// Authorizes an agent's contribution (graph.contribute, then graph.publish for the public marks)
/// and applies it. Shared by `POST .../contributions` and the MCP `submit_contribution` tool.
pub(crate) fn submit(
    st: &AppState,
    principal: &Principal,
    project: &str,
    raw: &Value,
) -> Result<Value, SubmitFail> {
    let now = st.now();
    let (actor, scopes, can_publish) = {
        let conn = st
            .db
            .reader()
            .map_err(|e| SubmitFail::Access(AccessError::Db(e)))?;
        access::authorize(
            &conn,
            now,
            principal,
            project,
            Action::GraphContribute,
            None,
        )
        .map_err(SubmitFail::Access)?;
        let (Some(actor_id), Some(agent_scopes)) = (principal.agent_id(), principal.agent_scopes())
        else {
            return Err(SubmitFail::Graph(GraphError::api(
                403,
                "FORBIDDEN",
                "Only agents contribute to the graph.",
            )));
        };
        // graph.publish: editor or higher plus the graph:contribute scope (marks nodes public).
        let can_publish =
            match access::authorize(&conn, now, principal, project, Action::GraphPublish, None) {
                Ok(_) => true,
                Err(AccessError::Denied { .. }) => false,
                Err(e) => return Err(SubmitFail::Access(e)),
            };
        let scopes: Vec<String> = agent_scopes.iter().map(|s| s.as_str().to_owned()).collect();
        (actor_id.to_owned(), scopes, can_publish)
    };
    let who = Contributor {
        project_id: project,
        actor_id: &actor,
        scopes: &scopes,
        can_publish,
    };
    let receipt =
        submit_contribution(&st.db, now, st.ids.as_ref(), &who, raw).map_err(SubmitFail::Graph)?;
    if receipt["status"].as_str() == Some("applied") {
        st.sync.notify_local_change(project);
        st.scene_rooms.graph_changed(project);
    }
    Ok(receipt)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn h(pairs: &[(&'static str, &'static str)]) -> HeaderMap {
        let mut m = HeaderMap::new();
        for (k, v) in pairs {
            m.insert(*k, HeaderValue::from_static(v));
        }
        m
    }

    #[test]
    fn graph_http_hostnames() {
        assert_eq!(
            parse_authority_host("127.0.0.1:5393").as_deref(),
            Some("127.0.0.1")
        );
        assert_eq!(
            parse_authority_host("LocalHost").as_deref(),
            Some("localhost")
        );
        assert_eq!(parse_authority_host("[::1]:80").as_deref(), Some("[::1]"));
        assert_eq!(parse_authority_host("[::1]").as_deref(), Some("[::1]"));
        for bad in [
            "",
            "[::1]evil.com",
            "evil.com@localhost",
            "localhost/evil",
            "localhost?x=1",
            "localhost#frag",
            "localhost:99999",
            "localhost:abc",
            "localhost:",
            "user@evil.example:1/x",
        ] {
            assert_eq!(parse_authority_host(bad), None, "expected None for {bad:?}");
        }
    }

    #[test]
    fn graph_http_guard_verdicts() {
        let allowed = vec!["http://lan.example:5393".to_owned()];
        let ok = |pairs: &[(&'static str, &'static str)]| guard(&h(pairs), &allowed).is_none();
        assert!(ok(&[("host", "127.0.0.1:5393")]));
        assert!(ok(&[
            ("host", "localhost:1"),
            ("origin", "http://localhost:5393")
        ]));
        assert!(ok(&[
            ("host", "lan.example:5393"),
            ("origin", "http://lan.example:5393")
        ]));
        assert!(!ok(&[]), "no Host header");
        assert!(!ok(&[("host", "evil.example")]));
        assert!(!ok(&[("host", "[::1]evil.com")]));
        assert!(!ok(&[("host", "evil.com@localhost")]));
        assert!(!ok(&[("host", "localhost/evil")]));
        assert!(!ok(&[
            ("host", "127.0.0.1"),
            ("origin", "http://evil.example")
        ]));
        assert!(!ok(&[
            ("host", "127.0.0.1"),
            ("origin", "https://evil.com?@127.0.0.1")
        ]));
        assert!(!ok(&[
            ("host", "127.0.0.1"),
            ("origin", "http://[::1]evil.com")
        ]));
        assert!(!ok(&[("host", "127.0.0.1"), ("origin", "null")]));
    }

    #[test]
    fn graph_http_js_int() {
        for (text, want) in [
            ("5", Some(5)),
            (" 7 ", Some(7)),
            ("", Some(0)),
            ("1e2", Some(100)),
            ("2.0", Some(2)),
            ("2.5", None),
            ("abc", None),
            ("inf", None),
            ("-1", Some(-1)),
        ] {
            assert_eq!(js_int(text), want, "{text:?}");
        }
    }

    fn q(pairs: &[(&str, &str)]) -> Result<GraphQuery, ()> {
        let owned: Vec<(String, String)> = pairs
            .iter()
            .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
            .collect();
        parse_query(&owned)
    }

    #[test]
    fn graph_http_query_fields() {
        let id = "019a4000-0000-7000-8000-0000000000aa";
        let ok = q(&[
            ("text", "x"),
            ("types", "claim,decision"),
            ("depth", "2"),
            ("limit", "300"),
            ("direction", "in"),
            ("include_inactive", "true"),
            ("incident_edges", "yes"),
            ("node_id", id),
        ])
        .unwrap();
        assert_eq!(ok.types.unwrap(), ["claim", "decision"]);
        assert_eq!((ok.depth, ok.limit), (Some(2), Some(300)));
        assert!(ok.include_inactive && !ok.incident_edges);
        for bad in [
            ("bogus", "1"),
            ("limit", "0"),
            ("limit", "301"),
            ("depth", "3"),
            ("since", "-1"),
            ("direction", "up"),
            ("cursor", "zzz"),
            ("node_id", "019a4000-0000-0000-0000-0000000000aa"),
            ("layers", "a,b,c,d,e,f"),
            ("derivations", "a,b,c,d"),
        ] {
            assert!(q(&[bad]).is_err(), "{bad:?}");
        }
        assert!(q(&[("text", &"x".repeat(2001))]).is_err());
        assert!(q(&[("text", &"x".repeat(2000))]).is_ok());
        assert_eq!(
            q(&[("limit", "1"), ("limit", "2")]).unwrap().limit,
            Some(2),
            "a later value wins"
        );
    }
}
