//! HTTP, WebSocket and MCP server (tickets 3a-4b). Ticket 3a: session, CSRF, projects, journal,
//! tokens, account and static web serving. Later tickets add routes in `routes` and the `/mcp`
//! and `/ws` prefixes in `app::respond`.

pub mod app;
pub mod csrf;
pub mod errors;
pub mod routes;
pub mod session;
pub mod static_files;
pub mod ws;

pub use app::{
    build_app, build_app_with_state, ensure_local_user, serve, ServerConfig, StartupError,
};
