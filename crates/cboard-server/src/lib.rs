//! HTTP, WebSocket and MCP server (tickets 3a-4b). Ticket 3a: session, CSRF, projects, journal,
//! tokens, account and static web serving; 3c: boards; 4a: the `/mcp` endpoint (graph tools).

pub mod app;
pub mod csrf;
pub mod errors;
pub mod mcp;
pub mod pdf;
pub mod routes;
pub mod scene_ws;
pub mod session;
pub mod static_files;
pub mod ws;

pub use app::{
    build_app, build_app_with_state, ensure_local_user, serve, ServerConfig, StartupError,
};

/// Schema migrations plus the scene layer's legacy import (used by every server entrypoint).
pub use cboard_sync::scene_store::migrate_all;
