//! Graph wire types shared by every sync. Port of `packages/code-context/src/model.ts`; field
//! names serialize in camelCase exactly as the server expects.

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

pub type Properties = Map<String, Value>;

/// A `repo` location, or (`kind` `"url"`, as issue nodes cite) a URL held in `path` with the other
/// fields empty; the wire form of a URL location is `{"kind":"url","ref":...}`.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(from = "LocationWire", into = "LocationWire")]
pub struct Location {
    /// Always `"repo"`.
    pub kind: String,
    pub repo: String,
    pub commit: String,
    pub path: String,
    pub start_line: u64,
    pub end_line: u64,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct LocationWire {
    kind: String,
    #[serde(rename = "ref", skip_serializing_if = "Option::is_none", default)]
    reference: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    repo: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    commit: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    path: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    start_line: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    end_line: Option<u64>,
}

impl From<Location> for LocationWire {
    fn from(l: Location) -> Self {
        if l.kind == "url" {
            return Self {
                kind: l.kind,
                reference: Some(l.path),
                repo: None,
                commit: None,
                path: None,
                start_line: None,
                end_line: None,
            };
        }
        Self {
            kind: l.kind,
            reference: None,
            repo: Some(l.repo),
            commit: Some(l.commit),
            path: Some(l.path),
            start_line: Some(l.start_line),
            end_line: Some(l.end_line),
        }
    }
}

impl From<LocationWire> for Location {
    fn from(w: LocationWire) -> Self {
        let url = w.kind == "url";
        Self {
            path: if url { w.reference } else { w.path }.unwrap_or_default(),
            kind: w.kind,
            repo: w.repo.unwrap_or_default(),
            commit: w.commit.unwrap_or_default(),
            start_line: w.start_line.unwrap_or(0),
            end_line: w.end_line.unwrap_or(0),
        }
    }
}

impl Location {
    /// A URL location (issue nodes cite their issue URL, not a repository commit).
    pub fn url(reference: impl Into<String>) -> Self {
        Self {
            kind: "url".into(),
            repo: String::new(),
            commit: String::new(),
            path: reference.into(),
            start_line: 0,
            end_line: 0,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NodeInput {
    #[serde(rename = "ref", skip_serializing_if = "Option::is_none", default)]
    pub reference: Option<String>,
    /// Empty for a node written without one: the server then leaves the field out.
    #[serde(default)]
    pub client_key: String,
    pub namespace: String,
    #[serde(rename = "type")]
    pub node_type: String,
    pub title: String,
    pub body: String,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub status: Option<String>,
    pub properties: Properties,
    pub provenance: Vec<Location>,
    /// Always `"extracted"`.
    pub derivation: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EdgeInput {
    #[serde(rename = "type")]
    pub edge_type: String,
    pub from: String,
    pub to: String,
    pub provenance: Vec<Location>,
    /// `"extracted"` or `"inferred"`.
    pub derivation: String,
    pub properties: Properties,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Snapshot {
    pub nodes: Vec<NodeInput>,
    pub edges: Vec<EdgeInput>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RemoteNode {
    #[serde(flatten)]
    pub node: NodeInput,
    pub id: String,
    pub revision: i64,
    pub lifecycle: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RemoteEdge {
    #[serde(flatten)]
    pub edge: EdgeInput,
    pub id: String,
    pub revision: i64,
    pub lifecycle: String,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Revision {
    pub node_id: String,
    pub expected_revision: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub body: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub status: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub properties: Option<Properties>,
    pub provenance: Vec<Location>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub derivation: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub lifecycle: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EdgeRevision {
    pub edge_id: String,
    pub expected_revision: i64,
    pub provenance: Vec<Location>,
    pub lifecycle: String,
    pub reason: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub properties: Option<Properties>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub derivation: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Contribution {
    pub contribution_id: String,
    pub summary: String,
    pub nodes: Vec<NodeInput>,
    pub edges: Vec<EdgeInput>,
    pub revisions: Vec<Revision>,
    pub edge_revisions: Vec<EdgeRevision>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Receipt {
    /// `"applied"` or `"returned"`.
    pub status: String,
    #[serde(default)]
    pub conflicts: Vec<Value>,
    #[serde(default)]
    pub node_ids: Vec<String>,
    #[serde(default)]
    pub edge_ids: Vec<String>,
    #[serde(default)]
    pub graph_revision: i64,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct QueryResult {
    pub nodes: Vec<RemoteNode>,
    pub edges: Vec<RemoteEdge>,
    pub revision: i64,
    #[serde(default)]
    pub truncated: bool,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub next_cursor: Option<String>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn url_locations_use_the_ref_field_and_repo_ones_keep_their_shape() {
        let url = serde_json::to_string(&Location::url("https://x.example/1")).unwrap();
        assert_eq!(url, r#"{"kind":"url","ref":"https://x.example/1"}"#);
        let back: Location = serde_json::from_str(&url).unwrap();
        assert_eq!(back, Location::url("https://x.example/1"));
        let repo =
            r#"{"kind":"repo","repo":"r","commit":"c","path":"p","startLine":1,"endLine":2}"#;
        let l: Location = serde_json::from_str(repo).unwrap();
        assert_eq!(serde_json::to_string(&l).unwrap(), repo);
    }

    #[test]
    fn node_round_trips_with_server_field_names() {
        let json = r#"{"clientKey":"k","namespace":"n","type":"file","title":"t","body":"","properties":{},"provenance":[{"kind":"repo","repo":"r","commit":"c","path":"p","startLine":1,"endLine":2}],"derivation":"extracted"}"#;
        let node: NodeInput = serde_json::from_str(json).unwrap();
        assert_eq!(node.node_type, "file");
        assert_eq!(node.provenance[0].start_line, 1);
        let back: Value = serde_json::to_value(&node).unwrap();
        assert_eq!(back, serde_json::from_str::<Value>(json).unwrap());
    }
}
