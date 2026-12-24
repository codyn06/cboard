//! The pure half of the #317 shell: which view the URL names, the Home project list and its
//! filters, the theme, the command palette's ranking and how an HTTP or socket failure maps to an
//! error screen. The DOM side lives in the wasm32-only `shell_web`; everything here is native-tested.

use crate::icons::Icon;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::net::{IpAddr, Ipv4Addr};

/// localStorage key of the colour theme, shared with the main app (`apps/web/src/lib/theme.ts`).
pub const THEME_KEY: &str = "cboard.theme";
/// localStorage key of the recently opened project ids (a JSON array, newest first).
pub const RECENT_KEY: &str = "cboard.recent-projects";
/// localStorage key of per-surface sidebar collapsed state.
pub const PANELS_KEY: &str = "cboard.panels";
const RECENT_CAP: usize = 8;

/// What the main area shows (design Frames 2, 3, 4, 6, 8, 11).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum View {
    Home,
    Canvas,
    Notebooks,
    Documents,
    Graph,
    Settings,
}

impl View {
    pub fn as_str(self) -> &'static str {
        match self {
            View::Home => "home",
            View::Canvas => "canvas",
            View::Notebooks => "notebooks",
            View::Documents => "documents",
            View::Graph => "graph",
            View::Settings => "settings",
        }
    }

    pub fn parse(s: &str) -> Option<View> {
        [
            View::Home,
            View::Canvas,
            View::Notebooks,
            View::Documents,
            View::Graph,
            View::Settings,
        ]
        .into_iter()
        .find(|v| v.as_str() == s)
    }

    /// The view a URL query names: `?view=`, else the older `?notes` flag, else Canvas.
    pub fn from_search(search: &str) -> View {
        param(search, "view")
            .and_then(View::parse)
            .or_else(|| param(search, "notes").map(|_| View::Notebooks))
            .unwrap_or(View::Canvas)
    }

    /// Canvas draws on the shared scene canvas; the notes views share one shell.
    pub fn is_notes(self) -> bool {
        matches!(self, View::Notebooks | View::Documents)
    }

    /// Home and Settings need no open project and are what an error screen links back to.
    pub fn is_hub(self) -> bool {
        matches!(self, View::Home | View::Settings)
    }

    /// Surfaces with a collapsible left sidebar (Pages/Layers, Notebooks, Documents).
    pub fn has_left_panel(self) -> bool {
        matches!(self, View::Canvas | View::Notebooks | View::Documents)
    }

    /// Surfaces with a collapsible right sidebar (Inspector on Canvas, Outline on Documents, Node Inspector on Graph).
    pub fn has_right_panel(self) -> bool {
        matches!(self, View::Canvas | View::Documents | View::Graph)
    }
}

/// Persisted collapsed state of the left and right sidebars per surface.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PanelPrefs {
    #[serde(default)]
    pub canvas_left: bool,
    #[serde(default)]
    pub canvas_right: bool,
    #[serde(default)]
    pub notebooks_left: bool,
    #[serde(default)]
    pub documents_left: bool,
    #[serde(default)]
    pub documents_right: bool,
    #[serde(default)]
    pub graph_right: bool,
}

impl PanelPrefs {
    pub fn parse(raw: Option<&str>) -> Self {
        raw.and_then(|s| serde_json::from_str(s).ok())
            .unwrap_or_default()
    }

    pub fn to_json(&self) -> String {
        serde_json::to_string(self).unwrap_or_default()
    }

    pub fn left_collapsed(&self, v: View) -> bool {
        match v {
            View::Canvas => self.canvas_left,
            View::Notebooks => self.notebooks_left,
            View::Documents => self.documents_left,
            View::Graph | View::Home | View::Settings => false,
        }
    }

    pub fn right_collapsed(&self, v: View) -> bool {
        match v {
            View::Canvas => self.canvas_right,
            View::Documents => self.documents_right,
            View::Graph => self.graph_right,
            View::Notebooks | View::Home | View::Settings => false,
        }
    }

    pub fn toggle_left(&mut self, v: View) {
        match v {
            View::Canvas => self.canvas_left = !self.canvas_left,
            View::Notebooks => self.notebooks_left = !self.notebooks_left,
            View::Documents => self.documents_left = !self.documents_left,
            View::Graph | View::Home | View::Settings => {}
        }
    }

    pub fn toggle_right(&mut self, v: View) {
        match v {
            View::Canvas => self.canvas_right = !self.canvas_right,
            View::Documents => self.documents_right = !self.documents_right,
            View::Graph => self.graph_right = !self.graph_right,
            View::Notebooks | View::Home | View::Settings => {}
        }
    }

    /// `Ctrl+\` / `Cmd+\`: if any sidebar on `v` is expanded, collapse all of them; else expand all.
    pub fn toggle_both(&mut self, v: View) {
        let any_open = (v.has_left_panel() && !self.left_collapsed(v))
            || (v.has_right_panel() && !self.right_collapsed(v));
        let collapse = any_open;
        match v {
            View::Canvas => {
                self.canvas_left = collapse;
                self.canvas_right = collapse;
            }
            View::Notebooks => {
                self.notebooks_left = collapse;
            }
            View::Documents => {
                self.documents_left = collapse;
                self.documents_right = collapse;
            }
            View::Graph => {
                self.graph_right = collapse;
            }
            View::Home | View::Settings => {}
        }
    }
}

/// Combines the transient status string and the connection pill label into a single calm readout.
/// Suppresses redundant states (`Ready`, `Loading…`, `Read only`) and raw errors while a fault
/// recovery screen is active.
pub fn status_pill_text<'a>(conn_label: &'a str, status: &'a str, fault_active: bool) -> &'a str {
    if fault_active {
        return conn_label;
    }
    let s = status.trim();
    let redundant = s.is_empty()
        || matches!(
            s,
            "Ready"
                | "Loading…"
                | "Connecting…"
                | "Read only"
                | "Disconnected. Reconnecting…"
                | "Live updates are unavailable."
        )
        || s.starts_with("Disconnected (")
        || s.starts_with("The server closed the connection");
    if redundant {
        conn_label
    } else {
        s
    }
}

/// Whether the top-bar breadcrumb (`› Project`) should be shown.
pub fn show_breadcrumb(title: &str, fault_active: bool) -> bool {
    !title.trim().is_empty() && !fault_active
}

/// Whether the top-bar Share button should be shown and enabled.
pub fn show_share(project: &str, fault_active: bool) -> bool {
    !project.is_empty() && !fault_active
}

/// Whether the address already names `v` with a `view` key, whatever the order of its keys:
/// `?view=canvas&project=x` needs no rewrite to `?project=x&view=canvas` (a rewrite adds history).
pub fn names_view(search: &str, v: View) -> bool {
    param(search, "view").is_some() && View::from_search(search) == v
}

/// The value of `key` in a `?a=b&c` query (empty for a bare key).
fn param<'a>(search: &'a str, key: &str) -> Option<&'a str> {
    search
        .trim_start_matches('?')
        .split('&')
        .filter(|p| !p.is_empty())
        .find_map(|p| match p.split_once('=') {
            Some((k, v)) => (k == key).then_some(v),
            None => (p == key).then_some(""),
        })
}

/// The query for `view`, keeping every other parameter (the project) as it was. The retired
/// `notes` flag is dropped so it cannot fight the `view` value.
pub fn with_view(search: &str, view: View) -> String {
    let mut parts: Vec<&str> = search
        .trim_start_matches('?')
        .split('&')
        .filter(|p| !p.is_empty() && param(p, "view").is_none() && param(p, "notes").is_none())
        .collect();
    let v = format!("view={}", view.as_str());
    parts.push(&v);
    format!("?{}", parts.join("&"))
}

/// The URL that opens project `id` on Canvas.
pub fn open_url(id: &str) -> String {
    format!("?project={id}&view=canvas")
}

/// A canonical 8-4-4-4-12 hex id, the only form the server accepts in a path.
pub fn is_uuid(s: &str) -> bool {
    s.len() == 36
        && s.char_indices().all(|(i, c)| match i {
            8 | 13 | 18 | 23 => c == '-',
            _ => c.is_ascii_hexdigit(),
        })
}

/// Whether `host` (a `location.host`, port allowed) is this computer. Loopback visits are signed in
/// automatically; anything else is a LAN or remote visit (owner decision, 2026-12-14).
pub fn is_loopback_host(host: &str) -> bool {
    let name = if let Some(rest) = host.strip_prefix('[') {
        rest.split(']').next().unwrap_or("")
    } else if host.matches(':').count() == 1 {
        host.split(':').next().unwrap_or("")
    } else {
        host
    };
    name.eq_ignore_ascii_case("localhost")
        || name.parse::<Ipv4Addr>().is_ok_and(|a| a.is_loopback())
        || name.parse::<IpAddr>().is_ok_and(|a| a.is_loopback())
}

// ---- Projects (Home) --------------------------------------------------------------------------

/// One row of `GET /v1/graph/projects`.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct ProjectEntry {
    pub id: String,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub visibility: String,
    #[serde(default)]
    pub owner_id: String,
    #[serde(default)]
    pub archived: bool,
}

impl ProjectEntry {
    pub fn is_public(&self) -> bool {
        self.visibility == "public"
    }

    /// The name to show: a project without a title is still openable.
    pub fn name(&self) -> &str {
        if self.title.trim().is_empty() {
            "Untitled project"
        } else {
            &self.title
        }
    }
}

/// The list the server returned; a row that does not parse is skipped, not fatal.
pub fn parse_projects(v: &Value) -> Vec<ProjectEntry> {
    v["projects"]
        .as_array()
        .map(|rows| {
            rows.iter()
                .filter_map(|r| serde_json::from_value(r.clone()).ok())
                .collect()
        })
        .unwrap_or_default()
}

/// The actions a project card's menu offers, as `(action, danger)`. Only the owner changes a
/// project; the server refuses to rename an archived one and deletes only an archived one.
pub fn card_actions(owner: bool, archived: bool) -> Vec<(&'static str, bool)> {
    let mut v = vec![("open", false)];
    if owner {
        if archived {
            v.extend([("restore", false), ("delete", true)]);
        } else {
            v.extend([("rename", false), ("archive", false)]);
        }
    }
    v
}

/// Whether the Delete dialog's button is on: the project's exact name was typed.
pub fn delete_enabled(list: &[ProjectEntry], id: &str, typed: &str) -> bool {
    list.iter().any(|p| p.id == id && p.title == typed)
}

/// The palette row after one arrow key, wrapping at both ends.
pub fn step(sel: usize, n: usize, down: bool) -> usize {
    match (n, down) {
        (0, _) => 0,
        (_, true) => (sel + 1) % n,
        (_, false) => (sel + n - 1) % n,
    }
}

/// Whether the Share popover lets this person change the project's visibility.
pub fn can_set_visibility(owner: bool, known: bool, archived: bool) -> bool {
    owner && known && !archived
}

/// Home's sidebar and filter chips.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Scope {
    All,
    Owned,
    Shared,
    Public,
    Recent,
    Archived,
}

impl Scope {
    /// The key a chip or sidebar item carries in the page (`data-scope`).
    pub fn as_str(self) -> &'static str {
        match self {
            Scope::All => "all",
            Scope::Owned => "owned",
            Scope::Shared => "shared",
            Scope::Public => "public",
            Scope::Recent => "recent",
            Scope::Archived => "archived",
        }
    }

    /// The scope named by `key`; anything unknown lists everything.
    pub fn parse(key: &str) -> Scope {
        [
            Scope::Owned,
            Scope::Shared,
            Scope::Public,
            Scope::Recent,
            Scope::Archived,
        ]
        .into_iter()
        .find(|s| s.as_str() == key)
        .unwrap_or(Scope::All)
    }

    /// The four chips of the project header; Recent and Archived live in the sidebar.
    pub const CHIPS: [(Scope, &'static str); 4] = [
        (Scope::All, "All"),
        (Scope::Owned, "Owned"),
        (Scope::Shared, "Shared"),
        (Scope::Public, "Public"),
    ];
}

/// The projects Home lists: `query` matches the title (case-insensitive); archived projects show only
/// under Archived; Recent follows `recent` (newest first) and drops ids that no longer exist.
pub fn visible_projects<'a>(
    list: &'a [ProjectEntry],
    query: &str,
    scope: Scope,
    me: &str,
    recent: &[String],
) -> Vec<&'a ProjectEntry> {
    let q = query.trim().to_lowercase();
    let hit = |p: &&ProjectEntry| q.is_empty() || p.name().to_lowercase().contains(&q);
    let owned = |p: &ProjectEntry| !me.is_empty() && p.owner_id == me;
    if scope == Scope::Recent {
        return recent
            .iter()
            .filter_map(|id| list.iter().find(|p| &p.id == id))
            .filter(|p| !p.archived)
            .filter(hit)
            .collect();
    }
    list.iter()
        .filter(|p| p.archived == (scope == Scope::Archived))
        .filter(|p| match scope {
            Scope::Owned => owned(p),
            Scope::Shared => !owned(p),
            Scope::Public => p.is_public(),
            _ => true,
        })
        .filter(hit)
        .collect()
}

/// `raw` (the stored JSON array) as ids; anything else is an empty history.
pub fn parse_recent(raw: Option<&str>) -> Vec<String> {
    raw.and_then(|r| serde_json::from_str::<Vec<String>>(r).ok())
        .unwrap_or_default()
        .into_iter()
        .filter(|id| is_uuid(id))
        .collect()
}

/// Moves `id` to the front, once, keeping the eight newest.
pub fn push_recent(list: &mut Vec<String>, id: &str) {
    list.retain(|x| x != id);
    list.insert(0, id.to_owned());
    list.truncate(RECENT_CAP);
}

// ---- Theme ------------------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Theme {
    Light,
    Dark,
}

impl Theme {
    /// The stored choice if it is `light` or `dark`, else the system's, the rule of `theme-init.js`.
    pub fn resolve(stored: Option<&str>, system_dark: bool) -> Theme {
        match stored {
            Some("dark") => Theme::Dark,
            Some("light") => Theme::Light,
            _ if system_dark => Theme::Dark,
            _ => Theme::Light,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Theme::Light => "light",
            Theme::Dark => "dark",
        }
    }

    /// Whether the stored value leaves the choice to the system (nothing, or anything but a theme).
    pub fn follows_system(stored: Option<&str>) -> bool {
        !matches!(stored, Some("light" | "dark"))
    }

    pub fn other(self) -> Theme {
        match self {
            Theme::Light => Theme::Dark,
            Theme::Dark => Theme::Light,
        }
    }
}

// ---- Command palette --------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Group {
    Actions,
    GoTo,
}

impl Group {
    pub fn title(self) -> &'static str {
        match self {
            Group::Actions => "Actions",
            Group::GoTo => "Go to",
        }
    }
}

/// One palette row; `id` is what the DOM side runs when it is chosen.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Command {
    pub id: String,
    pub label: String,
    pub group: Group,
    pub icon: Icon,
}

/// How well `label` matches `query` (lower is better): a prefix, a word start, any substring, then
/// letters in order. `None` when it does not match at all; an empty query matches everything.
pub fn rank(query: &str, label: &str) -> Option<u32> {
    let q = query.trim().to_lowercase();
    if q.is_empty() {
        return Some(0);
    }
    let l = label.to_lowercase();
    if l.starts_with(&q) {
        return Some(1);
    }
    if let Some(at) = l.find(&q) {
        let word_start = l[..at].chars().last().is_none_or(|c| !c.is_alphanumeric());
        return Some(if word_start { 2 } else { 10 + at as u32 });
    }
    let mut rest = l.chars();
    q.chars().all(|c| rest.any(|x| x == c)).then_some(1000)
}

/// Indexes into `all` for `query`: Actions before Go to, then best match first, then as listed.
pub fn filter_commands(all: &[Command], query: &str) -> Vec<usize> {
    let mut hits: Vec<(Group, u32, usize)> = all
        .iter()
        .enumerate()
        .filter_map(|(i, c)| rank(query, &c.label).map(|r| (c.group, r, i)))
        .collect();
    hits.sort();
    hits.into_iter().map(|(_, _, i)| i).collect()
}

// ---- Faults (error screens) -------------------------------------------------------------------

/// Why the shell cannot show its project, as an error screen names it (design Frame 9).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Fault {
    /// Nothing is open yet: the view is Home, not an error.
    NoProject,
    /// 404, or a socket closed 4404: no such project (or none this session may see).
    NotFound,
    /// 403, or a socket closed 4403.
    Forbidden,
    /// 401, or a socket closed 4401.
    Unauthenticated,
    /// The server could not be reached at all.
    Offline,
    Failed,
}

impl Fault {
    pub fn from_status(code: u16) -> Fault {
        match code {
            401 => Fault::Unauthenticated,
            403 => Fault::Forbidden,
            404 => Fault::NotFound,
            _ => Fault::Failed,
        }
    }

    /// The scene socket's terminal close codes; any other close is retried.
    pub fn from_close(code: u16) -> Option<Fault> {
        match code {
            4401 => Some(Fault::Unauthenticated),
            4403 => Some(Fault::Forbidden),
            4404 => Some(Fault::NotFound),
            _ => None,
        }
    }

    /// Whether the socket should stop reconnecting: retrying cannot fix a missing project or a
    /// refusal. A 4401 still retries, since the server mints a session again.
    pub fn stops_retry(self) -> bool {
        matches!(self, Fault::NotFound | Fault::Forbidden)
    }

    /// The Login / Pairing screen is only for a LAN or remote visit with no session. A loopback
    /// visit never sees it. A 403 is a refusal for this project (a revoked role, a wrong origin),
    /// so it keeps the shell and its way back to Home.
    pub fn needs_pairing(self, loopback: bool) -> bool {
        !loopback && self == Fault::Unauthenticated
    }
}

/// `s` as HTML text: every place a server or user string enters `inner_html` goes through this.
pub fn esc(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&#39;")
}

/// `s` with its first letter in upper case (a role name for display).
pub fn cap(s: &str) -> String {
    let mut c = s.chars();
    c.next()
        .map(|f| f.to_uppercase().chain(c).collect())
        .unwrap_or_default()
}

/// The status code an API error string starts with (`fetch_json` returns "404 {body}").
pub fn status_of(err: &str) -> Option<u16> {
    let head = err.get(..3)?;
    head.chars()
        .all(|c| c.is_ascii_digit())
        .then(|| head.parse().ok())
        .flatten()
}

/// The fault for a failed API call: a status maps as above; a network failure (the browser's
/// `TypeError`, which `fetch_json` shows as `{}` or "Failed to fetch") is Offline; anything else (a reply
/// that is not JSON) is a plain failure.
pub fn fault_of(err: &str) -> Fault {
    match status_of(err) {
        Some(code) => Fault::from_status(code),
        None if err.trim() == "{}"
            || err.contains("Failed to fetch")
            || err.contains("NetworkError") =>
        {
            Fault::Offline
        }
        None => Fault::Failed,
    }
}

/// Whether a write was refused because the session or its CSRF token was replaced (a session
/// expires after 8 hours, and the next read starts another). Nothing was written.
pub fn session_expired(err: &str) -> bool {
    match status_of(err) {
        Some(401) => true,
        Some(403) => err.contains("CSRF_REJECTED"),
        _ => false,
    }
}

/// What a failed write says about the edits it carried.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WriteFailure {
    /// Turned away before it ran (signed out, no rights now, rate limited): send it again.
    NotWritten,
    /// No answer, an unreadable one, or a 5xx: it may have been written. Check before resending.
    Unknown,
    /// The server refused the edit itself: sending it again cannot help.
    Refused,
}

pub fn write_failure(err: &str) -> WriteFailure {
    match status_of(err) {
        Some(401 | 403 | 429) => WriteFailure::NotWritten,
        None | Some(408 | 500..=599) => WriteFailure::Unknown,
        Some(_) => WriteFailure::Refused,
    }
}

/// The wait before retry `attempt` (from 0) of a failed write: 1 s, doubling, at most 30 s.
pub fn retry_ms(attempt: u32) -> i32 {
    (1000 << attempt.min(5)).min(30_000)
}

/// The Change and Unbind buttons of the workspace card. `can_change` is false on a remote visit
/// and until the bound path is known.
pub fn workspace_buttons(can_change: bool, bound: bool) -> String {
    let off = |on: bool| if on { "" } else { " disabled" };
    format!(
        "<button data-act=\"ws-change\"{}>Change…</button>\
         <button data-act=\"ws-unbind\"{}>Unbind</button>",
        off(can_change),
        off(can_change && bound)
    )
}

/// A readable message from an API error string, `{"error":{"message"}}` after the status.
pub fn api_message(err: &str) -> String {
    // A failure with no status (a network error, an unreadable body) has no prefix to drop.
    let body = if status_of(err).is_some() {
        err.get(3..).unwrap_or(err)
    } else {
        err
    }
    .trim();
    serde_json::from_str::<Value>(body)
        .ok()
        .and_then(|v| v["error"]["message"].as_str().map(str::to_owned))
        .unwrap_or_else(|| {
            if body.is_empty() || body.starts_with('{') || body.starts_with('<') {
                "The request failed.".to_owned()
            } else {
                body.chars().take(200).collect()
            }
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const A: &str = "019a4000-0000-7000-8000-000000000011";
    const B: &str = "019a4000-0000-7000-8000-000000000022";

    fn entry(id: &str, title: &str, owner: &str, vis: &str, archived: bool) -> ProjectEntry {
        ProjectEntry {
            id: id.into(),
            title: title.into(),
            visibility: vis.into(),
            owner_id: owner.into(),
            archived,
        }
    }

    #[test]
    fn the_url_names_the_view_and_keeps_the_project() {
        assert_eq!(View::from_search(""), View::Canvas);
        assert_eq!(
            View::from_search("?project=x&view=settings"),
            View::Settings
        );
        assert_eq!(
            View::from_search("?notes"),
            View::Notebooks,
            "the older flag"
        );
        assert_eq!(
            View::from_search("?notes&view=home"),
            View::Home,
            "view wins"
        );
        assert_eq!(View::from_search("?view=bogus"), View::Canvas);
        assert_eq!(with_view("", View::Home), "?view=home");
        assert_eq!(
            with_view("?project=x&view=canvas&notes", View::Documents),
            "?project=x&view=documents"
        );
        assert_eq!(open_url(A), format!("?project={A}&view=canvas"));
    }

    #[test]
    fn only_a_canonical_uuid_is_an_id() {
        assert!(is_uuid(A));
        assert!(!is_uuid("not-a-uuid") && !is_uuid("") && !is_uuid(&A.replace('-', "x")));
    }

    #[test]
    fn html_text_is_escaped_in_every_position() {
        assert_eq!(
            esc(r#"<img src=x onerror="a('b')">&"#),
            "&lt;img src=x onerror=&quot;a(&#39;b&#39;)&quot;&gt;&amp;"
        );
        assert_eq!(
            esc("&amp;"),
            "&amp;amp;",
            "ampersands first, so nothing is escaped twice"
        );
        assert_eq!(esc("plain"), "plain");
    }

    #[test]
    fn the_card_menu_follows_ownership_and_archive_state() {
        let acts = |o, a| {
            card_actions(o, a)
                .into_iter()
                .map(|(x, _)| x)
                .collect::<Vec<_>>()
        };
        assert_eq!(acts(false, false), ["open"]);
        assert_eq!(acts(false, true), ["open"]);
        assert_eq!(acts(true, false), ["open", "rename", "archive"]);
        assert_eq!(
            acts(true, true),
            ["open", "restore", "delete"],
            "no rename while archived; delete only once archived"
        );
        assert!(card_actions(true, true).contains(&("delete", true)));
    }

    #[test]
    fn delete_needs_the_exact_name() {
        let list = vec![entry(A, "Field research", "me", "private", true)];
        assert!(delete_enabled(&list, A, "Field research"));
        assert!(!delete_enabled(&list, A, "field research"));
        assert!(!delete_enabled(&list, A, "Field research "));
        assert!(!delete_enabled(&list, B, "Field research"));
    }

    #[test]
    fn palette_arrows_wrap() {
        assert_eq!(step(0, 3, true), 1);
        assert_eq!(step(2, 3, true), 0);
        assert_eq!(step(0, 3, false), 2);
        assert_eq!(step(0, 0, true), 0);
    }

    #[test]
    fn only_a_known_live_project_owner_changes_visibility() {
        assert!(can_set_visibility(true, true, false));
        assert!(!can_set_visibility(false, true, false));
        assert!(!can_set_visibility(true, false, false));
        assert!(!can_set_visibility(true, true, true));
    }

    #[test]
    fn roles_are_capitalised() {
        assert_eq!(cap("owner"), "Owner");
        assert_eq!(cap(""), "");
        assert_eq!(cap("éditor"), "Éditor");
    }

    #[test]
    fn scopes_round_trip_and_unknown_lists_everything() {
        for s in [
            Scope::All,
            Scope::Owned,
            Scope::Shared,
            Scope::Public,
            Scope::Recent,
            Scope::Archived,
        ] {
            assert_eq!(Scope::parse(s.as_str()), s);
        }
        assert_eq!(Scope::parse("nope"), Scope::All);
    }

    #[test]
    fn the_theme_follows_the_system_unless_one_was_chosen() {
        assert!(Theme::follows_system(None));
        assert!(Theme::follows_system(Some("system")));
        assert!(!Theme::follows_system(Some("dark")));
        assert!(!Theme::follows_system(Some("light")));
    }

    #[test]
    fn a_view_key_in_any_order_needs_no_rewrite() {
        assert!(names_view("?view=canvas&project=x", View::Canvas));
        assert!(names_view("?project=x&view=home", View::Home));
        assert!(!names_view("?project=x", View::Canvas), "no key yet");
        assert!(
            !names_view("?notes", View::Notebooks),
            "the older flag is rewritten"
        );
        assert!(!names_view("?view=home", View::Canvas));
    }

    #[test]
    fn loopback_is_this_computer_only() {
        for h in [
            "127.0.0.1:3847",
            "localhost:3847",
            "localhost",
            "[::1]:3847",
            "127.0.0.2",
        ] {
            assert!(is_loopback_host(h), "{h}");
        }
        for h in [
            "192.168.1.24:3847",
            "cboard.example.com",
            "10.0.0.5",
            "",
            "[2001:db8::1]:80",
        ] {
            assert!(!is_loopback_host(h), "{h}");
        }
    }

    #[test]
    fn home_filters_by_scope_and_search() {
        let list = vec![
            entry(A, "cboard", "me", "private", false),
            entry(B, "Field research", "you", "public", false),
            entry("c", "Scratch", "me", "private", true),
        ];
        let ids = |s, q| -> Vec<String> {
            visible_projects(&list, q, s, "me", &[B.into(), "gone".into(), "c".into()])
                .iter()
                .map(|p| p.id.clone())
                .collect()
        };
        assert_eq!(ids(Scope::All, ""), [A, B], "archived stays out of All");
        assert_eq!(ids(Scope::Owned, ""), [A]);
        assert_eq!(ids(Scope::Shared, ""), [B]);
        assert_eq!(ids(Scope::Public, ""), [B]);
        assert_eq!(ids(Scope::Archived, ""), ["c"]);
        assert_eq!(
            ids(Scope::Recent, ""),
            [B],
            "history order, unknown and archived dropped"
        );
        assert_eq!(ids(Scope::All, " FIELD "), [B]);
        assert!(ids(Scope::All, "zzz").is_empty());
        assert_eq!(
            visible_projects(&list, "", Scope::Owned, "", &[]).len(),
            0,
            "nobody is the owner before the session is known"
        );
    }

    #[test]
    fn a_bad_project_row_is_skipped() {
        let v =
            json!({"projects": [{"id": A, "title": "t", "archived": true}, 7, {"title": "no id"}]});
        let list = parse_projects(&v);
        assert_eq!(list.len(), 1);
        assert!(list[0].archived && list[0].visibility.is_empty());
        assert!(parse_projects(&json!({})).is_empty());
        assert_eq!(entry(A, "  ", "", "", false).name(), "Untitled project");
    }

    #[test]
    fn recent_history_is_deduped_capped_and_validated() {
        let mut r = parse_recent(Some(&format!("[\"{A}\",\"junk\"]")));
        assert_eq!(r, [A]);
        push_recent(&mut r, B);
        push_recent(&mut r, A);
        assert_eq!(r, [A, B]);
        for i in 0..20 {
            push_recent(&mut r, &format!("019a4000-0000-7000-8000-{i:012}"));
        }
        assert_eq!(r.len(), 8);
        assert!(parse_recent(Some("{")).is_empty() && parse_recent(None).is_empty());
    }

    #[test]
    fn the_stored_theme_beats_the_system() {
        assert_eq!(Theme::resolve(Some("light"), true), Theme::Light);
        assert_eq!(Theme::resolve(Some("dark"), false), Theme::Dark);
        assert_eq!(Theme::resolve(None, true), Theme::Dark);
        assert_eq!(Theme::resolve(Some("system"), false), Theme::Light);
        assert_eq!(Theme::Dark.other(), Theme::Light);
        assert_eq!(Theme::Light.as_str(), "light");
    }

    fn cmd(id: &str, label: &str, group: Group) -> Command {
        Command {
            id: id.into(),
            label: label.into(),
            group,
            icon: Icon::Canvas,
        }
    }

    #[test]
    fn rank_prefers_prefix_then_word_then_substring_then_letters() {
        assert_eq!(rank("", "anything"), Some(0));
        assert_eq!(rank("new c", "New canvas page"), Some(1));
        assert_eq!(rank("page", "New canvas page"), Some(2));
        assert_eq!(rank("anv", "New canvas page"), Some(10 + 5));
        assert_eq!(rank("ncp", "New canvas page"), Some(1000));
        assert_eq!(rank("xyz", "New canvas page"), None);
        assert_eq!(rank("NEW", "new notebook"), Some(1), "case-insensitive");
    }

    #[test]
    fn actions_list_before_go_to_and_best_match_first() {
        let all = [
            cmd("a", "Canvas · Design", Group::GoTo),
            cmd("b", "New canvas page", Group::Actions),
            cmd("c", "Open canvas settings", Group::Actions),
            cmd("d", "Notebooks", Group::GoTo),
        ];
        assert_eq!(
            filter_commands(&all, "canvas"),
            [1, 2, 0],
            "Actions first, ties as listed"
        );
        assert_eq!(
            filter_commands(&all, "cs"),
            [1, 2, 0],
            "letters in order; Notebooks has no c"
        );
        assert_eq!(
            filter_commands(&all, ""),
            [1, 2, 0, 3],
            "listed order inside a group"
        );
        assert!(filter_commands(&all, "zzz").is_empty());
    }

    #[test]
    fn statuses_and_close_codes_map_to_faults() {
        assert_eq!(Fault::from_status(404), Fault::NotFound);
        assert_eq!(Fault::from_status(401), Fault::Unauthenticated);
        assert_eq!(Fault::from_status(403), Fault::Forbidden);
        assert_eq!(Fault::from_status(500), Fault::Failed);
        assert_eq!(Fault::from_close(4404), Some(Fault::NotFound));
        assert_eq!(Fault::from_close(4403), Some(Fault::Forbidden));
        assert_eq!(Fault::from_close(4401), Some(Fault::Unauthenticated));
        assert_eq!(Fault::from_close(1006), None, "a dropped socket is retried");
        assert!(Fault::NotFound.stops_retry() && Fault::Forbidden.stops_retry());
        assert!(!Fault::Unauthenticated.stops_retry() && !Fault::Failed.stops_retry());
        assert_eq!(fault_of("404 {\"error\":{}}"), Fault::NotFound);
        assert_eq!(fault_of("TypeError: Failed to fetch"), Fault::Offline);
        assert_eq!(
            fault_of("{}"),
            Fault::Offline,
            "a TypeError stringifies to {{}}"
        );
        assert_eq!(fault_of("expected value at line 1"), Fault::Failed);
        assert_eq!(status_of("40"), None);
    }

    #[test]
    fn the_pairing_screen_never_shows_on_loopback() {
        assert!(!Fault::Unauthenticated.needs_pairing(true), "on loopback");
        assert!(
            Fault::Unauthenticated.needs_pairing(false),
            "on a LAN visit"
        );
        for f in [
            Fault::Forbidden,
            Fault::NotFound,
            Fault::Offline,
            Fault::Failed,
            Fault::NoProject,
        ] {
            assert!(!f.needs_pairing(false), "{f:?}");
        }
    }

    #[test]
    fn only_a_replaced_session_asks_for_a_fresh_token() {
        assert!(session_expired(
            r#"401 {"error":{"code":"UNAUTHENTICATED"}}"#
        ));
        assert!(session_expired(r#"403 {"error":{"code":"CSRF_REJECTED"}}"#));
        assert!(!session_expired(r#"403 {"error":{"code":"FORBIDDEN"}}"#));
        assert!(!session_expired("500 CSRF_REJECTED"));
        assert!(!session_expired("Failed to fetch"));
    }

    #[test]
    fn only_a_definite_refusal_gives_up_a_write() {
        for e in ["401 {}", "403 {}", "429 {}"] {
            assert_eq!(write_failure(e), WriteFailure::NotWritten, "{e}");
        }
        for e in ["{}", "Failed to fetch", "500 {}", "503 x", "expected value"] {
            assert_eq!(write_failure(e), WriteFailure::Unknown, "{e}");
        }
        for e in ["400 {}", "404 {}", "413 {}"] {
            assert_eq!(write_failure(e), WriteFailure::Refused, "{e}");
        }
    }

    #[test]
    fn retries_back_off_to_a_cap() {
        let waits: Vec<i32> = [0, 1, 4, 5, 6, u32::MAX].map(retry_ms).into();
        assert_eq!(waits, [1000, 2000, 16_000, 30_000, 30_000, 30_000]);
    }

    #[test]
    fn unbind_needs_a_bound_path_that_may_change() {
        let unbind = |can, bound| {
            let html = workspace_buttons(can, bound);
            let (_, b) = html.split_once("ws-unbind").expect("an Unbind button");
            !b.contains("disabled")
        };
        assert!(unbind(true, true));
        assert!(!unbind(true, false), "nothing is bound");
        assert!(!unbind(false, true), "a remote visit");
        assert!(!workspace_buttons(true, false).contains("ws-change\" disabled"));
    }

    #[test]
    fn api_errors_read_as_sentences() {
        assert_eq!(
            api_message("400 {\"error\":{\"code\":\"BAD_REQUEST\",\"message\":\"title must be 1 to 200 characters\"}}"),
            "title must be 1 to 200 characters"
        );
        assert_eq!(api_message("502 bad gateway"), "bad gateway");
        assert_eq!(
            api_message("expected value at line 1 column 1"),
            "expected value at line 1 column 1",
            "no status, nothing to drop"
        );
        assert_eq!(api_message("browser error"), "browser error");
        assert_eq!(api_message("500 {}"), "The request failed.");
        assert_eq!(
            api_message("502 <html><body>Bad gateway</body></html>"),
            "The request failed.",
            "an HTML error page is not a message"
        );
        let long = format!("500 {}", "x".repeat(900));
        assert_eq!(api_message(&long).chars().count(), 200);
    }

    #[test]
    fn panel_prefs_round_trip_and_toggle_both() {
        let mut p = PanelPrefs::parse(None);
        assert!(!p.left_collapsed(View::Canvas) && !p.right_collapsed(View::Canvas));
        p.toggle_left(View::Canvas);
        assert!(p.left_collapsed(View::Canvas) && !p.right_collapsed(View::Canvas));
        // One sidebar still open -> toggle_both collapses both.
        p.toggle_both(View::Canvas);
        assert!(p.left_collapsed(View::Canvas) && p.right_collapsed(View::Canvas));
        // Both collapsed -> toggle_both expands both.
        p.toggle_both(View::Canvas);
        assert!(!p.left_collapsed(View::Canvas) && !p.right_collapsed(View::Canvas));
        p.toggle_right(View::Documents);
        p.toggle_left(View::Notebooks);
        p.toggle_right(View::Graph);
        let parsed = PanelPrefs::parse(Some(&p.to_json()));
        assert_eq!(parsed, p);
        assert!(parsed.right_collapsed(View::Graph));
        p.toggle_both(View::Graph);
        assert!(!p.right_collapsed(View::Graph));
        p.toggle_both(View::Graph);
        assert!(p.right_collapsed(View::Graph));
        assert_eq!(PanelPrefs::parse(Some("{bad")), PanelPrefs::default());
        assert_eq!(View::from_search("?project=x&view=graph"), View::Graph);
        assert_eq!(
            with_view("?project=x", View::Graph),
            "?project=x&view=graph"
        );
        assert!(View::Graph.has_right_panel());
        assert!(!View::Graph.has_left_panel());
    }

    #[test]
    fn topbar_status_breadcrumb_and_share_suppress_redundancy_and_faults() {
        assert_eq!(status_pill_text("Live", "Ready", false), "Live");
        assert_eq!(
            status_pill_text("Connecting", "Loading…", false),
            "Connecting"
        );
        assert_eq!(status_pill_text("Live", "Saving…", false), "Saving…");
        assert_eq!(
            status_pill_text("Offline", "Could not load the scene: 404 {}", true),
            "Offline"
        );
        assert!(!show_breadcrumb("", false));
        assert!(!show_breadcrumb("My project", true));
        assert!(show_breadcrumb("My project", false));
        assert!(!show_share("", false));
        assert!(!show_share(A, true));
        assert!(show_share(A, false));
    }
}
