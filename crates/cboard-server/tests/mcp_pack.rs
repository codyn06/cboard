//! `graph_pack` and `impacted_tests` over MCP.

mod common;

use common::{mcp::*, world::*};
use serde_json::json;

#[tokio::test]
async fn graph_pack_answers_with_the_pack_shape() {
    let mut w = World::new().await;
    set_active(&mut w.app, Some(&w.p.clone())).await;
    let r = rpc(
        &mut w.app,
        None,
        call("graph_pack", json!({"target": "anything"})),
    )
    .await;
    assert_eq!(data(&r)["truncated"], false);
}
