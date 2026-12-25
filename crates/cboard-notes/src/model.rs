//! What a client reads from the server: the scene response rows.

use serde::Deserialize;
use serde_json::Value;

#[derive(Debug, Clone, Deserialize)]
pub struct SceneNode {
    pub id: String,
    pub kind: String,
    #[serde(default)]
    pub parent: Option<String>,
    #[serde(default)]
    pub position: i64,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub text: String,
    #[serde(default)]
    pub meta: Value,
    /// Text rows only: the Loro rich-text delta.
    #[serde(default)]
    pub richtext: Value,
}

#[derive(Debug, Clone, Deserialize)]
pub struct SceneResponse {
    pub nodes: Vec<SceneNode>,
    #[serde(default)]
    pub truncated: bool,
    #[serde(default)]
    pub canvases: Vec<String>,
    /// Root canvases with meta `surface: "design"` (#286), first by position.
    #[serde(default)]
    pub designs: Vec<String>,
    /// The same canvases with their titles, for the Pages list (#315).
    #[serde(default)]
    pub design_pages: Vec<DesignPage>,
}

/// A design canvas as the Pages list shows it.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct DesignPage {
    pub id: String,
    #[serde(default)]
    pub title: String,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn designs_default_to_empty() {
        let r: SceneResponse = serde_json::from_value(serde_json::json!({"nodes": []})).unwrap();
        assert!(r.designs.is_empty() && !r.truncated);
    }
}
