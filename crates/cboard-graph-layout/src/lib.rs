//! Pure-Rust logic for the read-only Knowledge Graph surface (#318, decision
//! `01a276ae-3ec7-7746-83c0-75c613a84cb9`): 6-group kind taxonomy, filtering, provenance parsing,
//! Barnes-Hut force-directed layout, neighborhood focus, and zoom-dependent label visibility.
//! Nothing here draws; the desktop app's `graph_view` does.

use cboard_canvas::{Aabb, Point};
use cboard_core::repo_path;
use serde::Deserialize;
use serde_json::Value;
use std::collections::{HashMap, HashSet};

/// Hard client cap for loaded skeleton nodes so large repositories (~6,700+ nodes) stay
/// responsive without locking the browser thread.
pub const MAX_LOADED_NODES: usize = 1500;
/// Hard client cap for loaded skeleton edges.
pub const MAX_LOADED_EDGES: usize = 10_000;
/// Simulation settles and stops requesting animation frames once `alpha` drops below this.
pub const ALPHA_MIN: f64 = 0.008;
/// Per-tick cooling factor (~125 ticks from 1.0 to 0.008, ~2s at 60fps).
pub const ALPHA_DECAY: f64 = 0.962;

/// Six kind groups from owner decision `01a276ae…cb9` (Frame 11).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum KindGroup {
    Decision,
    Task,
    Status,
    Spec,
    Doc,
    Issue,
}

impl KindGroup {
    pub const ALL: [KindGroup; 6] = [
        KindGroup::Decision,
        KindGroup::Task,
        KindGroup::Status,
        KindGroup::Spec,
        KindGroup::Doc,
        KindGroup::Issue,
    ];

    pub const fn index(self) -> usize {
        match self {
            KindGroup::Decision => 0,
            KindGroup::Task => 1,
            KindGroup::Status => 2,
            KindGroup::Spec => 3,
            KindGroup::Doc => 4,
            KindGroup::Issue => 5,
        }
    }

    pub const fn label(self) -> &'static str {
        match self {
            KindGroup::Decision => "decision",
            KindGroup::Task => "task",
            KindGroup::Status => "status",
            KindGroup::Spec => "spec",
            KindGroup::Doc => "doc",
            KindGroup::Issue => "issue",
        }
    }

    /// Maps any of the 24 graph registry node types into one of the 6 display groups.
    pub fn from_node_type(node_type: &str) -> Self {
        match node_type {
            "decision" | "question" => KindGroup::Decision,
            "task" | "plan" | "milestone" => KindGroup::Task,
            "status_update" | "handoff_note" => KindGroup::Status,
            "open_issue" | "risk" => KindGroup::Issue,
            "document_page" | "source" | "excerpt" | "repository" | "module" | "file"
            | "symbol" | "dependency" | "config" => KindGroup::Doc,
            // requirement, acceptance_criterion, claim, hypothesis, idea, board_interpretation, etc.
            _ => KindGroup::Spec,
        }
    }

    /// Fill colour for graph circles in light or dark mode (Frame 11 palette).
    pub const fn color(self, dark: bool) -> &'static str {
        match (self, dark) {
            (KindGroup::Decision, false) => "#2563eb",
            (KindGroup::Decision, true) => "#60a5fa",
            (KindGroup::Task, false) => "#16a34a",
            (KindGroup::Task, true) => "#4ade80",
            (KindGroup::Status, false) => "#64748b",
            (KindGroup::Status, true) => "#94a3b8",
            (KindGroup::Spec, false) => "#7c3aed",
            (KindGroup::Spec, true) => "#a78bfa",
            (KindGroup::Doc, false) => "#0891b2",
            (KindGroup::Doc, true) => "#22d3ee",
            (KindGroup::Issue, false) => "#ea580c",
            (KindGroup::Issue, true) => "#fb923c",
        }
    }

    /// Soft pill `(background, foreground)` colours for inspector kind badges.
    pub const fn badge_colors(self, dark: bool) -> (&'static str, &'static str) {
        match (self, dark) {
            (KindGroup::Decision, false) => ("#dbeafe", "#1d4ed8"),
            (KindGroup::Decision, true) => ("#1e3a5f", "#93c5fd"),
            (KindGroup::Task, false) => ("#dcfce7", "#15803d"),
            (KindGroup::Task, true) => ("#143524", "#4ade80"),
            (KindGroup::Status, false) => ("#f1f5f9", "#475569"),
            (KindGroup::Status, true) => ("#1e293b", "#cbd5e1"),
            (KindGroup::Spec, false) => ("#ede9fe", "#6d28d9"),
            (KindGroup::Spec, true) => ("#2e1f4d", "#c4b5fd"),
            (KindGroup::Doc, false) => ("#cffafe", "#0e7490"),
            (KindGroup::Doc, true) => ("#133844", "#67e8f9"),
            (KindGroup::Issue, false) => ("#ffedd5", "#c2410c"),
            (KindGroup::Issue, true) => ("#432110", "#fdba74"),
        }
    }
}

/// One node row returned by `GET /v1/graph/projects/:p/query?fields=skeleton`.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GraphSkeletonNode {
    pub id: String,
    #[serde(rename = "type")]
    pub node_type: String,
    #[serde(default)]
    pub layer: String,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub status: Option<String>,
    #[serde(default)]
    pub lifecycle: String,
    #[serde(default)]
    pub derivation: String,
    #[serde(default)]
    pub revision: i64,
    #[serde(default)]
    pub graph_revision: i64,
    #[serde(default)]
    pub namespace: String,
}

impl GraphSkeletonNode {
    pub fn kind_group(&self) -> KindGroup {
        KindGroup::from_node_type(&self.node_type)
    }

    pub fn display_title(&self) -> &str {
        let t = self.title.trim();
        if t.is_empty() {
            &self.id
        } else {
            t
        }
    }
}

/// One edge row returned by `GET /v1/graph/projects/:p/edges?fields=skeleton`.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GraphSkeletonEdge {
    pub id: String,
    pub from: String,
    pub to: String,
    #[serde(rename = "type")]
    pub edge_type: String,
    #[serde(default)]
    pub lifecycle: String,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GraphSkeletonPage {
    #[serde(default)]
    pub nodes: Vec<GraphSkeletonNode>,
    #[serde(default)]
    pub revision: i64,
    #[serde(default)]
    pub truncated: bool,
    #[serde(default)]
    pub next_cursor: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GraphEdgesPage {
    #[serde(default)]
    pub edges: Vec<GraphSkeletonEdge>,
    #[serde(default)]
    pub revision: i64,
    #[serde(default)]
    pub truncated: bool,
    #[serde(default)]
    pub next_cursor: Option<String>,
}

/// Provenance entry on a full graph node (`GET /v1/graph/projects/:p/nodes/:id`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ProvenanceItem {
    Repo {
        repo: String,
        commit: String,
        path: String,
        start_line: i64,
        end_line: i64,
    },
    Url {
        url: String,
    },
    Excerpt {
        node_ref: String,
    },
    Node {
        node_ref: String,
    },
    Contribution {
        id: String,
    },
    BoardElement {
        board_id: String,
        element_id: String,
        version: i64,
    },
}

impl ProvenanceItem {
    pub fn parse(v: &Value) -> Option<Self> {
        match v.get("kind").and_then(Value::as_str)? {
            "repo" => Some(ProvenanceItem::Repo {
                repo: v["repo"].as_str().unwrap_or_default().to_owned(),
                commit: v["commit"].as_str().unwrap_or_default().to_owned(),
                path: v["path"].as_str().unwrap_or_default().to_owned(),
                start_line: v["startLine"].as_i64().unwrap_or(0),
                end_line: v["endLine"].as_i64().unwrap_or(0),
            }),
            "url" => Some(ProvenanceItem::Url {
                url: v["ref"].as_str().unwrap_or_default().to_owned(),
            }),
            "excerpt" => Some(ProvenanceItem::Excerpt {
                node_ref: v["ref"].as_str().unwrap_or_default().to_owned(),
            }),
            "node" => Some(ProvenanceItem::Node {
                node_ref: v["ref"].as_str().unwrap_or_default().to_owned(),
            }),
            "contribution" => Some(ProvenanceItem::Contribution {
                id: v["ref"].as_str().unwrap_or_default().to_owned(),
            }),
            "board_element" => Some(ProvenanceItem::BoardElement {
                board_id: v["boardId"].as_str().unwrap_or_default().to_owned(),
                element_id: v["elementId"].as_str().unwrap_or_default().to_owned(),
                version: v["version"].as_i64().unwrap_or(0),
            }),
            _ => None,
        }
    }

    /// Returns the workspace doc path when this provenance points to a servable `.md` under
    /// `docs/` or `.cboard/runs/`.
    pub fn workspace_doc_path(&self) -> Option<&str> {
        match self {
            ProvenanceItem::Repo { path, .. } if repo_path::parse(path).is_ok() => Some(path),
            _ => None,
        }
    }
}

/// Only `http://` and `https://` URLs with no whitespace/control characters may be rendered as links.
pub fn is_safe_http_url(raw: &str) -> bool {
    let s = raw.trim();
    (s.starts_with("http://") || s.starts_with("https://"))
        && !s.chars().any(|c| c.is_control() || c.is_whitespace())
}

/// Shortens a 40-char commit SHA to 7 characters when valid hex.
pub fn short_sha(commit: &str) -> &str {
    let c = commit.trim();
    if c.len() >= 7 && c.bytes().all(|b| b.is_ascii_hexdigit()) {
        &c[..7]
    } else {
        c
    }
}

/// Human-friendly label for an external URL provenance link.
pub fn url_label(raw: &str) -> String {
    let s = raw.trim();
    if let Some((_, rest)) = s.split_once("github.com/") {
        let parts: Vec<&str> = rest.split('/').collect();
        if parts.len() >= 4 && parts[2] == "issues" {
            return format!("GitHub #{}", parts[3]);
        }
        if parts.len() >= 4 && parts[2] == "pull" {
            return format!("PR #{}", parts[3]);
        }
    }
    s.strip_prefix("https://")
        .or_else(|| s.strip_prefix("http://"))
        .unwrap_or(s)
        .to_owned()
}

/// Full edge record returned inside `GET /v1/graph/projects/:p/nodes/:id`.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GraphDetailEdge {
    pub id: String,
    pub from: String,
    pub to: String,
    #[serde(rename = "type")]
    pub edge_type: String,
    #[serde(default)]
    pub lifecycle: String,
    #[serde(default)]
    pub derivation: String,
}

/// Full node detail parsed from `GET /v1/graph/projects/:p/nodes/:id`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GraphNodeDetail {
    pub id: String,
    pub node_type: String,
    pub layer: String,
    pub title: String,
    pub body: String,
    pub status: Option<String>,
    pub lifecycle: String,
    pub derivation: String,
    pub revision: i64,
    pub graph_revision: i64,
    pub contribution_id: String,
    pub created_at: String,
    pub merged_into: Option<String>,
    pub reason: Option<String>,
    pub provenance: Vec<ProvenanceItem>,
    pub edges: Vec<GraphDetailEdge>,
    pub truncated_edges: bool,
}

impl GraphNodeDetail {
    pub fn parse(v: &Value) -> Option<Self> {
        let n = v.get("node")?;
        let id = n["id"].as_str()?.to_owned();
        let provenance = n["provenance"]
            .as_array()
            .map(|arr| arr.iter().filter_map(ProvenanceItem::parse).collect())
            .unwrap_or_default();
        let edges: Vec<GraphDetailEdge> = v["edges"]
            .as_array()
            .map(|arr| {
                arr.iter()
                    .filter_map(|e| serde_json::from_value(e.clone()).ok())
                    .collect()
            })
            .unwrap_or_default();
        Some(Self {
            id,
            node_type: n["type"].as_str().unwrap_or_default().to_owned(),
            layer: n["layer"].as_str().unwrap_or_default().to_owned(),
            title: n["title"].as_str().unwrap_or_default().to_owned(),
            body: n["body"].as_str().unwrap_or_default().to_owned(),
            status: n["status"].as_str().map(str::to_owned),
            lifecycle: n["lifecycle"].as_str().unwrap_or("active").to_owned(),
            derivation: n["derivation"].as_str().unwrap_or("extracted").to_owned(),
            revision: n["revision"].as_i64().unwrap_or(1),
            graph_revision: n["graphRevision"].as_i64().unwrap_or(0),
            contribution_id: n["contributionId"].as_str().unwrap_or_default().to_owned(),
            created_at: n["createdAt"].as_str().unwrap_or_default().to_owned(),
            merged_into: n["mergedInto"].as_str().map(str::to_owned),
            reason: n["reason"].as_str().map(str::to_owned),
            provenance,
            edges,
            truncated_edges: v["truncated"].as_bool().unwrap_or(false),
        })
    }

    pub fn kind_group(&self) -> KindGroup {
        KindGroup::from_node_type(&self.node_type)
    }

    /// First workspace-servable `.md` path in provenance, if any (`docs/` or `.cboard/runs/`).
    pub fn primary_workspace_doc(&self) -> Option<&str> {
        self.provenance
            .iter()
            .find_map(ProvenanceItem::workspace_doc_path)
    }

    /// `(supersedes_ids, superseded_by_ids)` derived from incident `supersedes` edges.
    pub fn supersede_links(&self) -> (Vec<&str>, Vec<&str>) {
        let mut supersedes = Vec::new();
        let mut superseded_by = Vec::new();
        for e in &self.edges {
            if e.edge_type != "supersedes" {
                continue;
            }
            if e.from == self.id && e.to != self.id {
                supersedes.push(e.to.as_str());
            } else if e.to == self.id && e.from != self.id {
                superseded_by.push(e.from.as_str());
            }
        }
        (supersedes, superseded_by)
    }
}

/// Coarse status bucket filter in the Graph settings drawer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StatusBucket {
    All,
    OpenActive,
    DecidedDone,
    BlockedRisk,
}

impl StatusBucket {
    pub fn as_str(self) -> &'static str {
        match self {
            StatusBucket::All => "all",
            StatusBucket::OpenActive => "open",
            StatusBucket::DecidedDone => "done",
            StatusBucket::BlockedRisk => "blocked",
        }
    }

    pub fn parse(s: &str) -> Self {
        match s {
            "open" => StatusBucket::OpenActive,
            "done" => StatusBucket::DecidedDone,
            "blocked" => StatusBucket::BlockedRisk,
            _ => StatusBucket::All,
        }
    }

    pub fn matches(self, status: Option<&str>) -> bool {
        if self == StatusBucket::All {
            return true;
        }
        let s = status.unwrap_or("");
        match self {
            StatusBucket::All => true,
            StatusBucket::OpenActive => {
                s.is_empty()
                    || matches!(
                        s,
                        "open" | "todo" | "doing" | "planned" | "active" | "proposed"
                    )
            }
            StatusBucket::DecidedDone => {
                matches!(
                    s,
                    "decided"
                        | "accepted"
                        | "done"
                        | "met"
                        | "answered"
                        | "resolved"
                        | "implemented"
                        | "supported"
                        | "recorded"
                        | "closed"
                        | "mitigated"
                )
            }
            StatusBucket::BlockedRisk => {
                matches!(
                    s,
                    "disputed" | "refuted" | "failed" | "rejected" | "retracted"
                )
            }
        }
    }
}

/// Interactive state of the floating Graph settings drawer (Filters, Groups, Display).
#[derive(Debug, Clone, PartialEq)]
pub struct GraphFilters {
    pub search: String,
    pub hide_superseded: bool,
    pub hide_archived: bool,
    pub include_code: bool,
    pub status_bucket: StatusBucket,
    pub kinds: [bool; 6],
    pub show_arrows: bool,
    pub label_threshold: f64,
    pub node_size_scale: f64,
}

impl Default for GraphFilters {
    fn default() -> Self {
        Self {
            search: String::new(),
            hide_superseded: true,
            hide_archived: true,
            include_code: false,
            status_bucket: StatusBucket::All,
            kinds: [true; 6],
            show_arrows: false,
            label_threshold: 0.60,
            node_size_scale: 1.0,
        }
    }
}

impl GraphFilters {
    /// Whether the server read needs `include_inactive=true`.
    pub fn needs_inactive(&self) -> bool {
        !self.hide_superseded || !self.hide_archived
    }

    pub fn reset_filters(&mut self) {
        self.search.clear();
        self.hide_superseded = true;
        self.hide_archived = true;
        self.status_bucket = StatusBucket::All;
        self.kinds = [true; 6];
    }
}

pub fn is_superseded_node(n: &GraphSkeletonNode) -> bool {
    n.lifecycle == "superseded" || n.status.as_deref() == Some("superseded")
}

pub fn is_archived_node(n: &GraphSkeletonNode) -> bool {
    matches!(n.lifecycle.as_str(), "withdrawn" | "merged_into")
        || matches!(
            n.status.as_deref(),
            Some("dropped" | "moot" | "wontfix" | "rejected" | "retracted")
        )
}

/// Filters `nodes` and `edges` according to `filters`.
///
/// Returns `(visible_nodes, visible_edges, kind_counts, search_matches)`.
/// `kind_counts` counts nodes passing search, status, and superseded/archived filters across all 6
/// groups (before applying the kind-toggle mask), so toggled-off pills still display their counts.
pub fn filter_graph(
    nodes: &[GraphSkeletonNode],
    edges: &[GraphSkeletonEdge],
    filters: &GraphFilters,
) -> (
    Vec<GraphSkeletonNode>,
    Vec<GraphSkeletonEdge>,
    [usize; 6],
    HashSet<String>,
) {
    let q = filters.search.trim().to_ascii_lowercase();
    let mut kind_counts = [0usize; 6];
    let mut visible_nodes = Vec::new();
    let mut visible_ids = HashSet::new();
    let mut search_matches = HashSet::new();

    for n in nodes {
        if filters.hide_superseded && is_superseded_node(n) {
            continue;
        }
        if filters.hide_archived && is_archived_node(n) {
            continue;
        }
        if !filters.status_bucket.matches(n.status.as_deref()) {
            continue;
        }
        let matches_q = q.is_empty()
            || n.title.to_ascii_lowercase().contains(&q)
            || n.node_type.to_ascii_lowercase().contains(&q)
            || n.status
                .as_deref()
                .is_some_and(|s| s.to_ascii_lowercase().contains(&q))
            || n.id.to_ascii_lowercase().contains(&q);
        if !matches_q {
            continue;
        }
        let group = n.kind_group();
        kind_counts[group.index()] += 1;
        if !filters.kinds[group.index()] {
            continue;
        }
        if !q.is_empty() {
            search_matches.insert(n.id.clone());
        }
        visible_ids.insert(n.id.clone());
        visible_nodes.push(n.clone());
    }

    let visible_edges: Vec<GraphSkeletonEdge> = edges
        .iter()
        .filter(|e| {
            let edge_visible = match e.lifecycle.as_str() {
                "" | "active" => true,
                "superseded" => !filters.hide_superseded,
                "withdrawn" | "merged_into" => !filters.hide_archived,
                _ => true,
            };
            edge_visible
                && e.from != e.to
                && visible_ids.contains(&e.from)
                && visible_ids.contains(&e.to)
        })
        .cloned()
        .collect();

    (visible_nodes, visible_edges, kind_counts, search_matches)
}

/// Circle radius in world pixels for a node of `degree` scaled by `scale`.
pub fn node_radius(degree: usize, scale: f64) -> f64 {
    let s = if scale.is_finite() {
        scale.clamp(0.4, 5.0)
    } else {
        1.0
    };
    (4.5 + (degree as f64).sqrt() * 2.6).clamp(4.5, 22.0) * s
}

/// Forces & positions for the Obsidian-style force-directed layout.
#[derive(Debug, Clone)]
pub struct ForceLayout {
    pub ids: Vec<String>,
    pub pos: Vec<Point>,
    pub vel: Vec<Point>,
    pub degrees: Vec<usize>,
    pub groups: Vec<KindGroup>,
    pub edges: Vec<(usize, usize)>,
    pub adj: Vec<Vec<usize>>,
    pub alpha: f64,
    node_scale: f64,
    saved: HashMap<String, Point>,
}

impl Default for ForceLayout {
    fn default() -> Self {
        Self {
            ids: Vec::new(),
            pos: Vec::new(),
            vel: Vec::new(),
            degrees: Vec::new(),
            groups: Vec::new(),
            edges: Vec::new(),
            adj: Vec::new(),
            alpha: 0.0,
            node_scale: 1.0,
            saved: HashMap::new(),
        }
    }
}

impl ForceLayout {
    pub fn len(&self) -> usize {
        self.ids.len()
    }

    pub fn is_empty(&self) -> bool {
        self.ids.is_empty()
    }

    pub fn is_active(&self) -> bool {
        self.alpha >= ALPHA_MIN && !self.ids.is_empty()
    }

    pub fn index_of(&self, id: &str) -> Option<usize> {
        self.ids.iter().position(|x| x == id)
    }

    /// Rebuilds index arrays for `nodes` and `edges` while preserving existing coordinates.
    pub fn sync(&mut self, nodes: &[GraphSkeletonNode], edges: &[GraphSkeletonEdge]) {
        self.resync(nodes, edges, &HashSet::new());
    }

    /// [`Self::sync`] for a layout whose `unsettled` nodes still sit on their seeds: their
    /// positions are not worth keeping. Returns the indices of the nodes without a kept position.
    pub fn resync(
        &mut self,
        nodes: &[GraphSkeletonNode],
        edges: &[GraphSkeletonEdge],
        unsettled: &HashSet<String>,
    ) -> HashSet<usize> {
        for (id, p) in self.ids.iter().zip(&self.pos) {
            self.saved.insert(id.clone(), *p);
        }
        for id in unsettled {
            self.saved.remove(id);
        }

        let n = nodes.len();
        let mut id_to_idx = HashMap::with_capacity(n);
        let mut ids = Vec::with_capacity(n);
        let mut groups = Vec::with_capacity(n);
        for (i, node) in nodes.iter().enumerate() {
            id_to_idx.insert(node.id.as_str(), i);
            ids.push(node.id.clone());
            groups.push(node.kind_group());
        }

        let mut edge_pairs = Vec::new();
        let mut degrees = vec![0usize; n];
        let mut adj = vec![Vec::new(); n];
        for e in edges {
            if let (Some(&a), Some(&b)) =
                (id_to_idx.get(e.from.as_str()), id_to_idx.get(e.to.as_str()))
            {
                if a != b {
                    edge_pairs.push((a, b));
                    degrees[a] += 1;
                    degrees[b] += 1;
                    adj[a].push(b);
                    adj[b].push(a);
                }
            }
        }

        let mut pos = Vec::with_capacity(n);
        let mut reused = 0usize;
        let golden = std::f64::consts::PI * (3.0 - 5.0_f64.sqrt());
        for (i, id) in ids.iter().enumerate() {
            if let Some(&p) = self.saved.get(id) {
                pos.push(p);
                reused += 1;
            } else {
                // Cluster initial seeds gently by kind group around a deterministic spiral so
                // components settle quickly with fewer crossings.
                let group_angle = (groups[i].index() as f64) * std::f64::consts::TAU / 6.0;
                let seed_r = 70.0 + (n as f64).sqrt() * 14.0;
                let local_r = 22.0 + ((i + 1) as f64).sqrt() * 16.0;
                let theta = (i as f64) * golden;
                let cx = group_angle.cos() * seed_r + theta.cos() * local_r;
                let cy = group_angle.sin() * seed_r + theta.sin() * local_r;
                pos.push(Point::new(cx, cy));
            }
        }

        // If a newly added node has an already-placed neighbor, nudge it close to that neighbor.
        for i in 0..n {
            if !self.saved.contains_key(&ids[i]) {
                if let Some(&nb) = adj[i].iter().find(|&&j| self.saved.contains_key(&ids[j])) {
                    let angle = (i as f64) * golden;
                    pos[i] = Point::new(
                        pos[nb].x + angle.cos() * 56.0,
                        pos[nb].y + angle.sin() * 56.0,
                    );
                }
            }
        }

        let fresh = (0..n)
            .filter(|&i| !self.saved.contains_key(&ids[i]))
            .collect();

        self.ids = ids;
        self.pos = pos;
        self.vel = vec![Point::new(0.0, 0.0); n];
        self.degrees = degrees;
        self.groups = groups;
        self.edges = edge_pairs;
        self.adj = adj;
        self.alpha = if n == 0 || reused == n {
            0.0
        } else if reused * 2 >= n {
            0.35
        } else {
            1.0
        };
        fresh
    }

    pub fn reheat(&mut self, min_alpha: f64) {
        if !self.ids.is_empty() {
            self.alpha = self.alpha.max(min_alpha);
        }
    }

    pub fn set_node_scale(&mut self, scale: f64) {
        self.node_scale = if scale.is_finite() {
            scale.clamp(0.4, 5.0)
        } else {
            1.0
        };
    }

    pub fn node_scale(&self) -> f64 {
        self.node_scale
    }

    pub fn set_position(&mut self, idx: usize, p: Point) {
        if idx < self.pos.len() && p.x.is_finite() && p.y.is_finite() {
            self.pos[idx] = p;
            self.vel[idx] = Point::new(0.0, 0.0);
            self.saved.insert(self.ids[idx].clone(), p);
        }
    }

    /// Pushes only directly overlapping nodes apart using a spatial-hash grid
    /// (`min_dist = r_a(scale) + r_b(scale) + pad`), leaving pairs already
    /// separated by `>= min_dist` untouched so global cluster spacing stays compact.
    pub fn resolve_collisions(&mut self, pinned: Option<usize>, iterations: usize, strength: f64) {
        self.collide(pinned, &[], iterations, strength);
    }

    /// Nodes marked in `frozen` (empty: none) and the `pinned` one are never pushed.
    fn collide(
        &mut self,
        pinned: Option<usize>,
        frozen: &[bool],
        iterations: usize,
        strength: f64,
    ) {
        let fixed = |i: usize| pinned == Some(i) || frozen.get(i) == Some(&true);
        const COLLISION_PAD: f64 = 3.0;
        let n = self.pos.len();
        if n <= 1 || iterations == 0 {
            return;
        }
        let s = if strength.is_finite() {
            strength.clamp(0.1, 1.0)
        } else {
            1.0
        };
        let radii: Vec<f64> = self
            .degrees
            .iter()
            .map(|&d| node_radius(d, self.node_scale))
            .collect();
        let max_r = radii.iter().copied().fold(0.0_f64, f64::max);
        let cell = (2.0 * max_r + COLLISION_PAD).max(24.0);
        let mut grid: HashMap<(i64, i64), Vec<usize>> = HashMap::with_capacity(n);

        for _ in 0..iterations {
            grid.clear();
            for (i, p) in self.pos.iter().enumerate() {
                if p.x.is_finite() && p.y.is_finite() {
                    let gx = (p.x / cell).floor() as i64;
                    let gy = (p.y / cell).floor() as i64;
                    grid.entry((gx, gy)).or_default().push(i);
                }
            }
            for i in 0..n {
                let pi = self.pos[i];
                if !pi.x.is_finite() || !pi.y.is_finite() {
                    continue;
                }
                let gx = (pi.x / cell).floor() as i64;
                let gy = (pi.y / cell).floor() as i64;
                for ox in -1..=1 {
                    for oy in -1..=1 {
                        let Some(bucket) = grid.get(&(gx + ox, gy + oy)) else {
                            continue;
                        };
                        for &j in bucket {
                            if j <= i || (fixed(i) && fixed(j)) {
                                continue;
                            }
                            let dx = self.pos[j].x - self.pos[i].x;
                            let dy = self.pos[j].y - self.pos[i].y;
                            let min_dist = radii[i] + radii[j] + COLLISION_PAD;
                            let dist2 = dx * dx + dy * dy;
                            if dist2 < min_dist * min_dist {
                                let (ux, uy, dist) = if dist2 < 1e-6 {
                                    let angle = ((i * 7 + j * 13) as f64) + 0.37;
                                    (angle.cos(), angle.sin(), 0.0)
                                } else {
                                    let d = dist2.sqrt();
                                    (dx / d, dy / d, d)
                                };
                                let overlap = (min_dist - dist) * s;
                                if fixed(i) {
                                    self.pos[j].x += ux * overlap;
                                    self.pos[j].y += uy * overlap;
                                } else if fixed(j) {
                                    self.pos[i].x -= ux * overlap;
                                    self.pos[i].y -= uy * overlap;
                                } else {
                                    let half = 0.5 * overlap;
                                    self.pos[i].x -= ux * half;
                                    self.pos[i].y -= uy * half;
                                    self.pos[j].x += ux * half;
                                    self.pos[j].y += uy * half;
                                }
                            }
                        }
                    }
                }
            }
        }
    }

    /// Runs a two-pass warm convergence and final overlap-only collision pass so
    /// newly loaded graphs open organized without inflating global cluster spacing.
    pub fn converge_full(&mut self) {
        self.converge_full_until(&|| false);
    }

    /// [`Self::converge_full`] that gives up between ticks once `stop` says so.
    pub fn converge_full_until(&mut self, stop: &dyn Fn() -> bool) {
        if self.ids.is_empty() {
            return;
        }
        let n = self.pos.len();
        self.alpha = 1.0;
        self.warm_start_until(if n > 250 { 130 } else { 150 }, stop);
        self.reheat(0.85);
        self.warm_start_until(if n > 250 { 110 } else { 140 }, stop);
        if stop() {
            return;
        }
        self.resolve_collisions(None, 4, 1.0);
        self.alpha = 0.0;
        for (id, p) in self.ids.iter().zip(&self.pos) {
            self.saved.insert(id.clone(), *p);
        }
    }

    /// Runs `ticks` synchronous ticks (used for initial warm start or reduced motion).
    pub fn warm_start(&mut self, ticks: usize) {
        self.warm_start_until(ticks, &|| false);
    }

    /// [`Self::warm_start`] that gives up between ticks once `stop` says so.
    pub fn warm_start_until(&mut self, ticks: usize, stop: &dyn Fn() -> bool) {
        for _ in 0..ticks {
            if stop() || !self.step(None) {
                break;
            }
        }
    }

    /// Settles the `movable` (new) nodes and their direct neighbours; every other node keeps its
    /// exact position, so adding a few nodes does not rearrange the graph.
    pub fn settle_new(&mut self, movable: &HashSet<usize>, ticks: usize) {
        self.settle_new_until(movable, ticks, &|| false);
    }

    /// The nodes [`Self::settle_new`] may move.
    pub fn settle_set(&self, movable: &HashSet<usize>) -> HashSet<usize> {
        movable.iter().flat_map(|&i| self.neighborhood(i)).collect()
    }

    /// [`Self::settle_new`] that gives up between ticks once `stop` says so.
    pub fn settle_new_until(
        &mut self,
        movable: &HashSet<usize>,
        ticks: usize,
        stop: &dyn Fn() -> bool,
    ) {
        let moving = self.settle_set(movable);
        let frozen: Vec<bool> = (0..self.pos.len()).map(|i| !moving.contains(&i)).collect();
        self.alpha = self.alpha.max(0.35);
        for _ in 0..ticks {
            if stop() || !self.advance(None, &frozen) {
                break;
            }
        }
        if stop() {
            return;
        }
        self.collide(None, &frozen, 4, 1.0);
        self.alpha = 0.0;
        for (id, p) in self.ids.iter().zip(&self.pos) {
            self.saved.insert(id.clone(), *p);
        }
    }

    /// Advances one force tick. Returns `true` if `alpha` remains above `ALPHA_MIN`.
    pub fn step(&mut self, pinned: Option<usize>) -> bool {
        self.advance(pinned, &[])
    }

    fn advance(&mut self, pinned: Option<usize>, frozen: &[bool]) -> bool {
        let n = self.pos.len();
        if n == 0 || self.alpha < ALPHA_MIN {
            self.alpha = 0.0;
            return false;
        }
        let mut forces = vec![Point::new(0.0, 0.0); n];
        // Global forces stay pinned to baseline 1.0x spacing regardless of node_scale.
        let repulse_strength = -320.0 * self.alpha;

        // 1. Barnes-Hut O(N log N) pairwise repulsion.
        if n > 1 {
            let tree = QuadTree::build(&self.pos);
            for (i, f) in forces.iter_mut().enumerate() {
                if frozen.get(i) == Some(&true) {
                    continue;
                }
                let (fx, fy) = tree.force(self.pos[i], i, repulse_strength);
                f.x += fx;
                f.y += fy;
            }
        }

        // 2. Edge springs (pull connected nodes to ~84px rest distance).
        let spring_k = 0.14 * self.alpha;
        let rest_len = 84.0;
        for &(a, b) in &self.edges {
            let dx = self.pos[b].x - self.pos[a].x;
            let dy = self.pos[b].y - self.pos[a].y;
            let dist = dx.hypot(dy).max(1.0);
            let disp = (dist - rest_len) * spring_k;
            let fx = (dx / dist) * disp;
            let fy = (dy / dist) * disp;
            forces[a].x += fx;
            forces[a].y += fy;
            forces[b].x -= fx;
            forces[b].y -= fy;
        }

        // 3. Gentle centering gravity so disconnected islands drift into view without collapsing.
        let gravity = 0.032 * self.alpha;
        for (i, f) in forces.iter_mut().enumerate() {
            f.x -= self.pos[i].x * gravity;
            f.y -= self.pos[i].y * gravity;
        }

        // 4. Velocity integration with damping and clamped step.
        let damping = 0.62;
        let max_step = 26.0;
        for i in 0..n {
            if pinned == Some(i) || frozen.get(i) == Some(&true) {
                self.vel[i] = Point::new(0.0, 0.0);
                continue;
            }
            let vx = (self.vel[i].x + forces[i].x) * damping;
            let vy = (self.vel[i].y + forces[i].y) * damping;
            let speed = vx.hypot(vy);
            let (vx, vy) = if speed > max_step {
                let s = max_step / speed;
                (vx * s, vy * s)
            } else {
                (vx, vy)
            };
            self.vel[i] = Point::new(vx, vy);
            self.pos[i].x += vx;
            self.pos[i].y += vy;
        }

        if n > 1 {
            self.collide(pinned, frozen, 2, 1.0);
        }

        self.alpha *= ALPHA_DECAY;
        if self.alpha < ALPHA_MIN {
            self.alpha = 0.0;
            if n > 1 {
                self.collide(pinned, frozen, 4, 1.0);
            }
            for (id, p) in self.ids.iter().zip(&self.pos) {
                self.saved.insert(id.clone(), *p);
            }
            false
        } else {
            true
        }
    }

    /// Topmost node under `world` coordinates (largest radius tested last on ties).
    pub fn hit_test(&self, world: Point, zoom: f64, scale: f64) -> Option<usize> {
        let min_hit = 9.0 / zoom.max(0.1);
        for i in (0..self.pos.len()).rev() {
            let r = node_radius(self.degrees[i], scale).max(min_hit);
            let dx = world.x - self.pos[i].x;
            let dy = world.y - self.pos[i].y;
            if dx * dx + dy * dy <= r * r {
                return Some(i);
            }
        }
        None
    }

    /// Indices of `center` and all 1-hop neighbors.
    pub fn neighborhood(&self, center: usize) -> HashSet<usize> {
        let mut set = HashSet::new();
        if center < self.adj.len() {
            set.insert(center);
            for &nb in &self.adj[center] {
                set.insert(nb);
            }
        }
        set
    }

    /// World bounding box covering all nodes and their radii.
    pub fn bounds(&self, scale: f64) -> Option<Aabb> {
        let first = self.pos.first()?;
        let r0 = node_radius(self.degrees[0], scale);
        let mut min_x = first.x - r0;
        let mut min_y = first.y - r0;
        let mut max_x = first.x + r0;
        let mut max_y = first.y + r0;
        for (i, p) in self.pos.iter().enumerate().skip(1) {
            let r = node_radius(self.degrees[i], scale);
            min_x = min_x.min(p.x - r);
            min_y = min_y.min(p.y - r);
            max_x = max_x.max(p.x + r);
            max_y = max_y.max(p.y + r);
        }
        Some(Aabb::from_corners(
            Point::new(min_x, min_y),
            Point::new(max_x, max_y),
        ))
    }

    /// Obsidian zoom-dependent label visibility rule:
    /// - Focused node, its 1-hop neighbors, and explicit search hits always show labels.
    /// - Otherwise, label visibility scales with `zoom` and `threshold` (0.0 = many labels, 1.0 = hubs only).
    pub fn should_show_label(
        &self,
        idx: usize,
        zoom: f64,
        threshold: f64,
        focused: Option<usize>,
        focus_neighbors: &HashSet<usize>,
        search_hit: bool,
    ) -> bool {
        if focused == Some(idx) || focus_neighbors.contains(&idx) || search_hit {
            return true;
        }
        if focused.is_some() {
            // While inspecting/hovering a node, keep distant labels suppressed for clarity.
            return false;
        }
        let deg = self.degrees.get(idx).copied().unwrap_or(0);
        let t = threshold.clamp(0.0, 1.0);
        if t >= 0.99 {
            return deg >= 5 && zoom >= 0.9;
        }
        if zoom < 0.28 {
            return deg >= 6 && t <= 0.75;
        }
        // Higher threshold demands either higher zoom or higher degree.
        let required_zoom = 0.25 + t * 1.15 - (deg as f64).min(12.0) * 0.055;
        zoom >= required_zoom
    }
}

/// 2D Barnes-Hut quadtree for fast $O(N \log N)$ node repulsion.
struct QuadTree {
    nodes: Vec<QuadNode>,
}

struct QuadNode {
    cx: f64,
    cy: f64,
    half: f64,
    mass: f64,
    com_x: f64,
    com_y: f64,
    leaf_idx: Option<usize>,
    children: [Option<usize>; 4],
}

impl QuadTree {
    fn build(points: &[Point]) -> Self {
        let mut min_x = f64::INFINITY;
        let mut min_y = f64::INFINITY;
        let mut max_x = f64::NEG_INFINITY;
        let mut max_y = f64::NEG_INFINITY;
        for p in points {
            min_x = min_x.min(p.x);
            min_y = min_y.min(p.y);
            max_x = max_x.max(p.x);
            max_y = max_y.max(p.y);
        }
        let cx = (min_x + max_x) * 0.5;
        let cy = (min_y + max_y) * 0.5;
        let half = ((max_x - min_x).max(max_y - min_y) * 0.5).max(16.0) + 1.0;
        let mut tree = Self {
            nodes: vec![QuadNode {
                cx,
                cy,
                half,
                mass: 0.0,
                com_x: 0.0,
                com_y: 0.0,
                leaf_idx: None,
                children: [None; 4],
            }],
        };
        for (i, &p) in points.iter().enumerate() {
            tree.insert(0, i, p, points, 0);
        }
        tree
    }

    fn quadrant(cx: f64, cy: f64, p: Point) -> usize {
        let east = usize::from(p.x >= cx);
        let south = usize::from(p.y >= cy);
        (south << 1) | east
    }

    fn insert(&mut self, node_id: usize, idx: usize, p: Point, points: &[Point], depth: usize) {
        let total = self.nodes[node_id].mass;
        let new_mass = total + 1.0;
        self.nodes[node_id].com_x = (self.nodes[node_id].com_x * total + p.x) / new_mass;
        self.nodes[node_id].com_y = (self.nodes[node_id].com_y * total + p.y) / new_mass;
        self.nodes[node_id].mass = new_mass;

        if total == 0.0 {
            self.nodes[node_id].leaf_idx = Some(idx);
            return;
        }
        // Depth cap prevents infinite recursion if two nodes occupy identical coordinates.
        if depth >= 20 {
            return;
        }
        if let Some(existing) = self.nodes[node_id].leaf_idx.take() {
            let ep = points[existing];
            self.insert_child(node_id, existing, ep, points, depth);
        }
        self.insert_child(node_id, idx, p, points, depth);
    }

    fn insert_child(
        &mut self,
        node_id: usize,
        idx: usize,
        p: Point,
        points: &[Point],
        depth: usize,
    ) {
        let cx = self.nodes[node_id].cx;
        let cy = self.nodes[node_id].cy;
        let half = self.nodes[node_id].half * 0.5;
        let q = Self::quadrant(cx, cy, p);
        let child_id = match self.nodes[node_id].children[q] {
            Some(c) => c,
            None => {
                let child_cx = if (q & 1) != 0 { cx + half } else { cx - half };
                let child_cy = if (q & 2) != 0 { cy + half } else { cy - half };
                let cid = self.nodes.len();
                self.nodes.push(QuadNode {
                    cx: child_cx,
                    cy: child_cy,
                    half,
                    mass: 0.0,
                    com_x: 0.0,
                    com_y: 0.0,
                    leaf_idx: None,
                    children: [None; 4],
                });
                self.nodes[node_id].children[q] = Some(cid);
                cid
            }
        };
        self.insert(child_id, idx, p, points, depth + 1);
    }

    fn force(&self, p: Point, skip_idx: usize, strength: f64) -> (f64, f64) {
        let mut fx = 0.0;
        let mut fy = 0.0;
        let mut stack = vec![0usize];
        let theta_sq = 0.64; // theta = 0.8
        while let Some(id) = stack.pop() {
            let n = &self.nodes[id];
            if n.mass == 0.0 || n.leaf_idx == Some(skip_idx) {
                continue;
            }
            let mut dx = n.com_x - p.x;
            let mut dy = n.com_y - p.y;
            let mut dist_sq = dx * dx + dy * dy;
            if dist_sq < 1.0 {
                // Deterministic slight nudge for overlapping nodes.
                dx = ((skip_idx % 7) as f64 - 3.0) * 0.25 + 0.1;
                dy = ((skip_idx % 5) as f64 - 2.0) * 0.25 + 0.1;
                dist_sq = dx * dx + dy * dy + 25.0;
            }
            let size = n.half * 2.0;
            let is_leaf = n.children.iter().all(Option::is_none);
            if is_leaf || (size * size) < theta_sq * dist_sq {
                let k = (strength * n.mass) / (dist_sq + 36.0);
                fx += dx * k;
                fy += dy * k;
            } else {
                for child in n.children.into_iter().flatten() {
                    stack.push(child);
                }
            }
        }
        (fx, fy)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn node(
        id: &str,
        t: &str,
        title: &str,
        status: Option<&str>,
        lifecycle: &str,
    ) -> GraphSkeletonNode {
        GraphSkeletonNode {
            id: id.into(),
            node_type: t.into(),
            layer: "planning".into(),
            title: title.into(),
            status: status.map(str::to_owned),
            lifecycle: lifecycle.into(),
            derivation: "extracted".into(),
            revision: 1,
            graph_revision: 10,
            namespace: "default".into(),
        }
    }

    fn edge(id: &str, from: &str, to: &str, t: &str) -> GraphSkeletonEdge {
        GraphSkeletonEdge {
            id: id.into(),
            from: from.into(),
            to: to.into(),
            edge_type: t.into(),
            lifecycle: "active".into(),
        }
    }

    #[test]
    fn all_registry_node_types_map_into_six_kind_groups() {
        for (node_type, expected) in [
            ("decision", KindGroup::Decision),
            ("question", KindGroup::Decision),
            ("task", KindGroup::Task),
            ("plan", KindGroup::Task),
            ("milestone", KindGroup::Task),
            ("status_update", KindGroup::Status),
            ("handoff_note", KindGroup::Status),
            ("requirement", KindGroup::Spec),
            ("acceptance_criterion", KindGroup::Spec),
            ("claim", KindGroup::Spec),
            ("hypothesis", KindGroup::Spec),
            ("idea", KindGroup::Spec),
            ("board_interpretation", KindGroup::Spec),
            ("document_page", KindGroup::Doc),
            ("source", KindGroup::Doc),
            ("excerpt", KindGroup::Doc),
            ("repository", KindGroup::Doc),
            ("module", KindGroup::Doc),
            ("file", KindGroup::Doc),
            ("symbol", KindGroup::Doc),
            ("dependency", KindGroup::Doc),
            ("config", KindGroup::Doc),
            ("open_issue", KindGroup::Issue),
            ("risk", KindGroup::Issue),
        ] {
            assert_eq!(
                KindGroup::from_node_type(node_type),
                expected,
                "{node_type}"
            );
        }
    }

    #[test]
    fn filter_graph_hides_superseded_archived_and_respects_search_and_kinds() {
        let nodes = vec![
            node(
                "n1",
                "decision",
                "Shell UX decision",
                Some("decided"),
                "active",
            ),
            node("n2", "task", "Old task", Some("superseded"), "superseded"),
            node(
                "n3",
                "open_issue",
                "Withdrawn bug",
                Some("wontfix"),
                "withdrawn",
            ),
            node(
                "n4",
                "task",
                "Implement graph view",
                Some("doing"),
                "active",
            ),
        ];
        let edges = vec![
            edge("e1", "n4", "n1", "implements"),
            edge("e2", "n2", "n1", "implements"),
        ];
        let mut f = GraphFilters::default();
        let (vn, ve, counts, matches) = filter_graph(&nodes, &edges, &f);
        assert_eq!(vn.len(), 2);
        assert_eq!(ve.len(), 1);
        assert_eq!(counts[KindGroup::Decision.index()], 1);
        assert_eq!(counts[KindGroup::Task.index()], 1);
        assert!(matches.is_empty());

        // Toggling task kind off hides n4, drops e1, but preserves kind_counts[Task] == 1.
        f.kinds[KindGroup::Task.index()] = false;
        let (vn2, ve2, counts2, _) = filter_graph(&nodes, &edges, &f);
        assert_eq!(vn2.len(), 1);
        assert_eq!(vn2[0].id, "n1");
        assert!(ve2.is_empty());
        assert_eq!(counts2[KindGroup::Task.index()], 1);

        // Showing superseded & archived brings back n2 and n3.
        f.kinds = [true; 6];
        f.hide_superseded = false;
        f.hide_archived = false;
        f.search = "graph".into();
        let (vn3, _, _, matches3) = filter_graph(&nodes, &edges, &f);
        assert_eq!(vn3.len(), 1);
        assert!(matches3.contains("n4"));
    }

    #[test]
    fn provenance_and_node_detail_parse_safely() {
        let raw = json!({
            "node": {
                "id": "019a4000-0000-7000-8000-000000000001",
                "type": "decision",
                "layer": "planning",
                "title": "Graph view",
                "body": "Body text",
                "status": "decided",
                "lifecycle": "active",
                "derivation": "extracted",
                "revision": 2,
                "graphRevision": 42,
                "contributionId": "c1",
                "createdAt": "2026-12-14T00:00:00Z",
                "provenance": [
                    {
                        "kind": "repo",
                        "repo": "https://github.com/codyn06/cboard",
                        "commit": "28a004f9795f699a0b2016f3ba435acfe22d925a",
                        "path": "docs/product-definition.md",
                        "startLine": 10,
                        "endLine": 25
                    },
                    {
                        "kind": "url",
                        "ref": "https://github.com/codyn06/cboard/issues/318"
                    }
                ]
            },
            "edges": [
                {
                    "id": "e1",
                    "from": "019a4000-0000-7000-8000-000000000001",
                    "to": "019a4000-0000-7000-8000-000000000002",
                    "type": "supersedes",
                    "lifecycle": "active",
                    "derivation": "extracted"
                }
            ],
            "truncated": false
        });
        let detail = GraphNodeDetail::parse(&raw).unwrap();
        assert_eq!(
            detail.primary_workspace_doc(),
            Some("docs/product-definition.md")
        );
        let (sup, sup_by) = detail.supersede_links();
        assert_eq!(sup, ["019a4000-0000-7000-8000-000000000002"]);
        assert!(sup_by.is_empty());
        assert_eq!(
            short_sha("28a004f9795f699a0b2016f3ba435acfe22d925a"),
            "28a004f"
        );
        assert_eq!(
            url_label("https://github.com/codyn06/cboard/issues/318"),
            "GitHub #318"
        );
        assert!(is_safe_http_url("https://github.com/codyn06/cboard"));
        assert!(!is_safe_http_url("javascript:alert(1)"));
        assert!(!is_safe_http_url("data:text/html,<script>"));
    }

    fn tree_layout() -> ForceLayout {
        let mut nodes = Vec::new();
        let mut edges = Vec::new();
        for i in 0..40 {
            nodes.push(node(
                &format!("n{i}"),
                if i % 2 == 0 { "decision" } else { "task" },
                &format!("Node {i}"),
                None,
                "active",
            ));
            if i > 0 {
                edges.push(edge(
                    &format!("e{i}"),
                    &format!("n{i}"),
                    &format!("n{}", i / 3),
                    "implements",
                ));
            }
        }
        let mut layout = ForceLayout::default();
        layout.sync(&nodes, &edges);
        layout
    }

    #[test]
    fn force_layout_is_deterministic_for_identical_inputs() {
        let mut first = tree_layout();
        let mut second = tree_layout();
        first.warm_start(200);
        second.warm_start(200);
        assert_eq!(first.pos, second.pos);
    }

    #[test]
    fn a_stopped_converge_returns_early() {
        let mut layout = tree_layout();
        let seeds = layout.pos.clone();
        layout.converge_full_until(&|| true);
        assert_eq!(layout.pos, seeds);
    }

    #[test]
    fn settle_new_leaves_far_nodes_untouched() {
        let mut layout = tree_layout();
        layout.converge_full();
        let n = layout.len();
        let before = layout.pos.clone();
        // Drop the newest node onto another one so collisions have work to do.
        let new = n - 1;
        layout.pos[new] = layout.pos[0];
        layout.settle_new(&HashSet::from([new]), 180);
        let near = layout.neighborhood(new);
        assert!(near.len() < n, "the fixture needs a far node");
        for i in (0..n).filter(|i| !near.contains(i)) {
            assert_eq!(layout.pos[i], before[i], "node {i} moved");
        }
        assert_ne!(layout.pos[new], before[0], "the new node settled");
        assert!(!layout.is_active());
    }

    #[test]
    fn pinned_node_stays_fixed_while_neighbors_move() {
        let mut layout = tree_layout();
        let anchor = Point::new(300.0, -120.0);
        layout.set_position(1, anchor);
        let neighbor = layout.pos[0];
        for _ in 0..20 {
            assert!(layout.step(Some(1)));
            assert_eq!(layout.pos[1], anchor);
        }
        assert_ne!(layout.pos[0], neighbor);
    }

    #[test]
    fn force_layout_converges_without_nan_and_supports_hit_test_and_neighborhood() {
        let mut layout = tree_layout();
        assert_eq!(layout.len(), 40);
        assert!(layout.is_active());
        layout.warm_start(200);
        assert!(!layout.is_active(), "alpha should settle below ALPHA_MIN");
        let settled = layout.pos.clone();
        assert!(!layout.step(None));
        assert_eq!(layout.pos, settled);
        for p in &layout.pos {
            assert!(p.x.is_finite() && p.y.is_finite());
        }
        let hit = layout.hit_test(layout.pos[0], 1.0, 1.0);
        assert!(hit.is_some());
        let hood = layout.neighborhood(0);
        assert!(hood.contains(&0));
        assert!(hood.len() > 1);
        assert!(layout.bounds(1.0).is_some());
    }

    #[test]
    fn label_visibility_respects_focus_and_threshold() {
        let nodes = vec![
            node("hub", "decision", "Hub", None, "active"),
            node("leaf", "task", "Leaf", None, "active"),
        ];
        let edges = vec![edge("e1", "leaf", "hub", "implements")];
        let mut layout = ForceLayout::default();
        layout.sync(&nodes, &edges);
        layout.degrees[0] = 10;
        let hood = layout.neighborhood(0);
        // Zoomed way out with no focus: hub shows at low threshold, leaf does not.
        assert!(layout.should_show_label(0, 0.7, 0.6, None, &HashSet::new(), false));
        assert!(!layout.should_show_label(1, 0.3, 0.6, None, &HashSet::new(), false));
        // Focused node & neighbor always show.
        assert!(layout.should_show_label(1, 0.1, 1.0, Some(0), &hood, false));
        // Search hit always shows.
        assert!(layout.should_show_label(1, 0.1, 1.0, None, &HashSet::new(), true));
    }

    #[test]
    fn filter_graph_handles_edge_lifecycle_independently_and_drops_self_loops() {
        let nodes = vec![
            node("a", "decision", "A", None, "active"),
            node("b", "task", "B", None, "active"),
        ];
        let mut sup_edge = edge("e-sup", "a", "b", "supersedes");
        sup_edge.lifecycle = "superseded".into();
        let mut arch_edge = edge("e-arch", "b", "a", "mentions");
        arch_edge.lifecycle = "withdrawn".into();
        let self_loop = edge("e-self", "a", "a", "mentions");
        let edges = vec![sup_edge, arch_edge, self_loop];

        let mut filters = GraphFilters::default();
        let (_, ve, _, _) = filter_graph(&nodes, &edges, &filters);
        assert!(ve.is_empty());

        filters.hide_superseded = false;
        let (_, ve, _, _) = filter_graph(&nodes, &edges, &filters);
        assert_eq!(ve.len(), 1);
        assert_eq!(ve[0].id, "e-sup");

        filters.hide_superseded = true;
        filters.hide_archived = false;
        let (_, ve, _, _) = filter_graph(&nodes, &edges, &filters);
        assert_eq!(ve.len(), 1);
        assert_eq!(ve[0].id, "e-arch");
    }

    #[test]
    fn dense_cluster_has_no_node_overlap_at_2x_scale() {
        let mut nodes = vec![node("hub", "decision", "Hub", None, "active")];
        let mut edges = Vec::new();
        for i in 0..15 {
            let id = format!("spoke-{i}");
            nodes.push(node(&id, "task", &id, None, "doing"));
            edges.push(edge(&format!("e-{i}"), &id, "hub", "implements"));
        }
        let mut layout = ForceLayout::default();
        layout.sync(&nodes, &edges);
        layout.set_node_scale(4.0);
        layout.converge_full();

        for i in 0..layout.pos.len() {
            assert!(layout.pos[i].x.is_finite() && layout.pos[i].y.is_finite());
            for j in (i + 1)..layout.pos.len() {
                let dx = layout.pos[j].x - layout.pos[i].x;
                let dy = layout.pos[j].y - layout.pos[i].y;
                let dist = dx.hypot(dy);
                let min_r =
                    node_radius(layout.degrees[i], 4.0) + node_radius(layout.degrees[j], 4.0);
                assert!(
                    dist >= min_r - 0.5,
                    "nodes {i} and {j} overlapped at 2.0x scale: dist={dist} < min_r={min_r}"
                );
            }
        }

        // Separated nodes with d >= min_dist remain completely untouched by collision resolution.
        let mut isolated = ForceLayout::default();
        isolated.sync(
            &[
                node("a", "decision", "A", None, "active"),
                node("b", "task", "B", None, "doing"),
            ],
            &[],
        );
        isolated.set_node_scale(4.0);
        isolated.set_position(0, Point::new(0.0, 0.0));
        isolated.set_position(1, Point::new(300.0, 0.0));
        isolated.resolve_collisions(None, 4, 1.0);
        assert_eq!(isolated.pos[0], Point::new(0.0, 0.0));
        assert_eq!(isolated.pos[1], Point::new(300.0, 0.0));
    }

    #[test]
    fn open_active_status_bucket_matches_none_status() {
        assert!(StatusBucket::OpenActive.matches(None));
        assert!(StatusBucket::OpenActive.matches(Some("open")));
        assert!(!StatusBucket::OpenActive.matches(Some("done")));
    }
}
