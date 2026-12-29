//! Route table and handlers of ticket 3a. Handlers validate input exactly where the Node server
//! did (id segments, then content type, then size, then JSON, then fields) and then call storage.

mod account;
mod archive;
pub(crate) mod graph;
mod pdf;
mod picture;
mod projects;
pub(crate) mod scene;
pub(crate) mod search;
mod sync;
pub mod workspace;

use crate::{
    app::{Call, Reply},
    errors::{ApiError, ApiResult},
};
use axum::http::Method;
use cboard_core::ids::Id;
use serde_json::{Map, Value};

/// Cap of the small JSON bodies (project create/rename/visibility, display name, tokens, node visibility).
pub(crate) const SMALL_BODY: usize = 16 * 1024;

pub enum Route<'a> {
    Session,
    Logout,
    ActiveProjectGet,
    ActiveProjectSet,
    DisplayName,
    ProjectCreate,
    ProjectExport(&'a str),
    ProjectImport,
    ProjectArchive(&'a str),
    ProjectRestore(&'a str),
    ProjectRename(&'a str),
    ProjectVisibility(&'a str),
    ProjectDelete(&'a str),
    NodeVisibility(&'a str, &'a str),
    Members(&'a str),
    SceneGet(&'a str),
    SceneOps(&'a str),
    SceneNotebooks(&'a str),
    ScenePages(&'a str),
    Search(&'a str),
    PdfImport(&'a str),
    PdfPage(&'a str, &'a str, &'a str),
    ImageUpload(&'a str),
    ImageGet(&'a str, &'a str),
    SyncStatus(&'a str),
    SyncShare(&'a str),
    SyncRevoke(&'a str),
    SyncRegenerate(&'a str),
    SyncJoin,
    WorkspaceGet(&'a str),
    WorkspaceSet(&'a str),
    WorkspaceClear(&'a str),
    WorkspaceDocs(&'a str),
    WorkspaceFileGet(&'a str),
    WorkspaceFilePut(&'a str),
    WorkspaceFileInk(&'a str),
}

/// The mounted routes. Everything else (`/v1/auth/config`, `/v1/device/*`, `/v1/oauth/*`,
/// `/v1/projects/:id/tokens*`) is not here and answers 404.
pub fn match_route<'a>(method: &Method, segs: &[&'a str]) -> Option<Route<'a>> {
    use Route::*;
    Some(match (method.as_str(), segs) {
        ("GET", ["v1", "session"]) => Session,
        ("POST", ["v1", "session", "logout"]) => Logout,
        ("GET", ["v1", "session", "active-project"]) => ActiveProjectGet,
        ("POST", ["v1", "session", "active-project"]) => ActiveProjectSet,
        ("POST", ["v1", "account", "display-name"]) => DisplayName,
        ("POST", ["v1", "projects"]) => ProjectCreate,
        ("GET", ["v1", "projects", p, "export"]) => ProjectExport(p),
        ("POST", ["v1", "projects", "import"]) => ProjectImport,
        ("DELETE", ["v1", "projects", p]) => ProjectDelete(p),
        ("POST", ["v1", "projects", p, "archive"]) => ProjectArchive(p),
        ("POST", ["v1", "projects", p, "restore"]) => ProjectRestore(p),
        ("POST", ["v1", "projects", p, "rename"]) => ProjectRename(p),
        ("POST", ["v1", "projects", p, "visibility"]) => ProjectVisibility(p),
        ("PUT", ["v1", "projects", p, "nodes", n, "visibility"]) => NodeVisibility(p, n),
        ("GET", ["v1", "projects", p, "members"]) => Members(p),
        ("GET", ["v1", "projects", p, "scene"]) => SceneGet(p),
        ("POST", ["v1", "projects", p, "scene", "ops"]) => SceneOps(p),
        ("GET", ["v1", "projects", p, "scene", "notebooks"]) => SceneNotebooks(p),
        ("GET", ["v1", "projects", p, "scene", "pages"]) => ScenePages(p),
        ("GET", ["v1", "projects", p, "search"]) => Search(p),
        ("POST", ["v1", "projects", p, "pdf"]) => PdfImport(p),
        ("GET", ["v1", "projects", p, "pdf", a, "page", n]) => PdfPage(p, a, n),
        ("POST", ["v1", "projects", p, "images"]) => ImageUpload(p),
        ("GET", ["v1", "projects", p, "images", a]) => ImageGet(p, a),
        ("GET", ["v1", "projects", p, "sync"]) => SyncStatus(p),
        ("POST", ["v1", "projects", p, "sync", "share"]) => SyncShare(p),
        ("DELETE", ["v1", "projects", p, "sync"]) => SyncRevoke(p),
        ("POST", ["v1", "projects", p, "sync", "regenerate"]) => SyncRegenerate(p),
        ("POST", ["v1", "sync", "join"]) => SyncJoin,
        ("GET", ["v1", "projects", p, "workspace"]) => WorkspaceGet(p),
        ("PUT", ["v1", "projects", p, "workspace"]) => WorkspaceSet(p),
        ("DELETE", ["v1", "projects", p, "workspace"]) => WorkspaceClear(p),
        ("GET", ["v1", "projects", p, "workspace", "docs"]) => WorkspaceDocs(p),
        ("GET", ["v1", "projects", p, "workspace", "file"]) => WorkspaceFileGet(p),
        ("PUT", ["v1", "projects", p, "workspace", "file"]) => WorkspaceFilePut(p),
        ("POST", ["v1", "projects", p, "workspace", "file", "ink"]) => WorkspaceFileInk(p),
        _ => return None,
    })
}

pub async fn dispatch(route: Route<'_>, call: &mut Call) -> ApiResult<Reply> {
    use Route::*;
    match route {
        Session => account::session(call).await,
        Logout => account::logout(call),
        ActiveProjectGet => account::active_project_get(call),
        ActiveProjectSet => account::active_project_set(call).await,
        DisplayName => account::display_name(call).await,
        ProjectCreate => projects::create(call).await,
        ProjectExport(p) => archive::export(call, p).await,
        ProjectImport => archive::import(call).await,
        ProjectArchive(p) => projects::archive(call, p).await,
        ProjectRestore(p) => projects::restore(call, p).await,
        ProjectRename(p) => projects::rename(call, p).await,
        ProjectVisibility(p) => projects::visibility(call, p).await,
        ProjectDelete(p) => projects::delete(call, p).await,
        NodeVisibility(p, n) => projects::node_visibility(call, p, n).await,
        Members(p) => account::members(call, p).await,
        SceneGet(p) => scene::get(call, p).await,
        SceneOps(p) => scene::ops(call, p).await,
        SceneNotebooks(p) => scene::notebooks(call, p).await,
        ScenePages(p) => scene::pages(call, p).await,
        Search(p) => search::get(call, p).await,
        PdfImport(p) => pdf::import(call, p).await,
        PdfPage(p, a, n) => pdf::page(call, p, a, n).await,
        ImageUpload(p) => picture::upload(call, p).await,
        ImageGet(p, a) => picture::get(call, p, a).await,
        SyncStatus(p) => sync::status(call, p).await,
        SyncShare(p) => sync::share(call, p).await,
        SyncRevoke(p) => sync::revoke(call, p).await,
        SyncRegenerate(p) => sync::regenerate(call, p).await,
        SyncJoin => sync::join(call).await,
        WorkspaceGet(p) => workspace::get_root(call, p).await,
        WorkspaceSet(p) => workspace::set_root(call, p).await,
        WorkspaceClear(p) => workspace::clear_root(call, p).await,
        WorkspaceDocs(p) => workspace::list(call, p).await,
        WorkspaceFileGet(p) => workspace::read_file(call, p).await,
        WorkspaceFilePut(p) => workspace::write_file(call, p).await,
        WorkspaceFileInk(p) => workspace::ink(call, p).await,
    }
}

/// `uuidSegment`: a path id must be a canonical RFC 4122 UUID (v4 or v7); returned in lower case.
pub(crate) fn uuid_segment(value: &str, name: &str) -> ApiResult<String> {
    Id::parse_rfc4122(value)
        .map(|id| id.to_string())
        .map_err(|_| ApiError::bad_request(format!("{name} must be a UUID")))
}

/// A string field, or `""` when absent or not a string (the Node parsers' `typeof` checks).
pub(crate) fn str_field<'v>(body: &'v Value, key: &str) -> &'v str {
    body.get(key).and_then(Value::as_str).unwrap_or("")
}

/// `jsonObject`: node-visibility and sync bodies must be objects.
pub(crate) fn json_object(v: Value) -> ApiResult<Map<String, Value>> {
    match v {
        Value::Object(m) => Ok(m),
        _ => Err(ApiError::bad_request("body must be a JSON object")),
    }
}
