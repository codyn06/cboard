//! The local HTTP, WebSocket and MCP server: session, CSRF, projects, workspace, scene, relay
//! sync, the graph REST set and the `/mcp` endpoint. It serves no web pages.

pub mod app;
pub mod archive;
pub mod csrf;
pub mod errors;
pub mod mcp;
pub mod pdf;
pub mod picture;
pub mod routes;
pub mod scene_ws;
pub mod session;

pub use app::{
    build_app, build_app_with_state, ensure_local_user, serve, ServerConfig, StartupError,
};

/// Schema migrations plus the scene layer's legacy import (used by every server entrypoint).
pub use cboard_sync::scene_store::migrate_all;
