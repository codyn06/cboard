use crate::api::{percent_encode_component, ApiClient};
use std::collections::HashSet;
fn cursor_value(next: &str, seen: &mut HashSet<String>) -> Result<String, String> {
    if next.is_empty() || !seen.insert(next.to_owned()) {
        return Err("Graph pagination did not advance".into());
    }
    Ok(percent_encode_component(next))
}
use crate::api::ReadError;
use cboard_graph_layout::{
    GraphEdgesPage, GraphNodeDetail, GraphSkeletonEdge, GraphSkeletonNode, GraphSkeletonPage,
    MAX_LOADED_EDGES, MAX_LOADED_NODES,
};
use serde_json::Value;

#[derive(Default, Clone)]
pub(crate) struct Snapshot {
    pub nodes: Vec<GraphSkeletonNode>,
    pub edges: Vec<GraphSkeletonEdge>,
    pub revision: i64,
    pub truncated: bool,
}

impl ApiClient {
    pub(crate) async fn graph_snapshot(
        &self,
        project: &str,
        include_code: bool,
        include_inactive: bool,
        since: Option<i64>,
    ) -> Result<Option<Snapshot>, String> {
        let root = format!("/v1/graph/projects/{project}");
        if let Some(rev) = since {
            let v: Value = self
                .send_get(&format!("{root}/query?since={rev}&limit=1"))
                .await?;
            if v["revision"].as_i64() == Some(rev) {
                return Ok(None);
            }
        }
        let layer_q = if include_code {
            ""
        } else {
            "&layers=research,planning,handoff,whiteboard"
        };
        let inactive_q = if include_inactive {
            "&include_inactive=true"
        } else {
            ""
        };
        let mut data = Snapshot::default();
        let mut cursor = String::new();
        let mut seen = HashSet::new();
        loop {
            let page: GraphSkeletonPage = self
                .send_get(&format!(
                    "{root}/query?fields=skeleton&limit=2000{layer_q}{inactive_q}{cursor}"
                ))
                .await?;
            data.revision = data.revision.max(page.revision);
            data.nodes.extend(page.nodes);
            if data.nodes.len() >= MAX_LOADED_NODES {
                data.truncated = data.nodes.len() > MAX_LOADED_NODES || page.truncated;
                data.nodes.truncate(MAX_LOADED_NODES);
                break;
            }
            let Some(next) = page.next_cursor else {
                data.truncated |= page.truncated;
                break;
            };
            cursor = format!("&cursor={}", cursor_value(&next, &mut seen)?);
        }
        cursor.clear();
        seen.clear();
        let ids: HashSet<_> = data.nodes.iter().map(|n| n.id.as_str()).collect();
        loop {
            let page: GraphEdgesPage = self
                .send_get(&format!(
                    "{root}/edges?fields=skeleton&limit=5000{layer_q}{inactive_q}{cursor}"
                ))
                .await?;
            data.revision = data.revision.max(page.revision);
            data.edges.extend(
                page.edges
                    .into_iter()
                    .filter(|e| ids.contains(e.from.as_str()) && ids.contains(e.to.as_str())),
            );
            if data.edges.len() >= MAX_LOADED_EDGES {
                data.truncated |= data.edges.len() > MAX_LOADED_EDGES || page.truncated;
                data.edges.truncate(MAX_LOADED_EDGES);
                break;
            }
            let Some(next) = page.next_cursor else {
                data.truncated |= page.truncated;
                break;
            };
            cursor = format!("&cursor={}", cursor_value(&next, &mut seen)?);
        }
        Ok(Some(data))
    }
    pub(crate) async fn graph_detail(
        &self,
        project: &str,
        id: &str,
    ) -> Result<GraphNodeDetail, ReadError> {
        if !cboard_core::graph::documents::is_uuid_shape(id) {
            return Err(ReadError::invalid("Invalid graph node ID"));
        }
        let path = format!("/v1/graph/projects/{project}/nodes/{id}?include_inactive=true");
        let mut v: Value = self.get_response(&path).await?;
        let mut detail =
            GraphNodeDetail::parse(&v).ok_or_else(|| ReadError::invalid("Invalid graph detail"))?;
        let mut seen = HashSet::new();
        while let Some(next) = v["nextEdgeCursor"].as_str() {
            if detail.edges.len() >= MAX_LOADED_EDGES {
                break;
            }
            let next = cursor_value(next, &mut seen).map_err(ReadError::invalid)?;
            v = self
                .get_response(&format!("{path}&edge_cursor={next}"))
                .await?;
            let more = GraphNodeDetail::parse(&v)
                .ok_or_else(|| ReadError::invalid("Invalid edge page"))?;
            detail.edges.extend(more.edges);
            detail.truncated_edges = more.truncated_edges;
        }
        if detail.edges.len() > MAX_LOADED_EDGES || v["nextEdgeCursor"].is_string() {
            detail.edges.truncate(MAX_LOADED_EDGES);
            detail.truncated_edges = true;
        }
        Ok(detail)
    }
}
