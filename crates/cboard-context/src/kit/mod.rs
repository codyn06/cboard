//! Connect kit: connect, check, brief, headers, device login.
//! Port of `scripts/cboard-connect.js and scripts/cboard-kit/`.
//!
//! `connect` writes the repository files (config, MCP entry, hooks, AGENTS.md block, skill) and runs
//! the browser login; hooks and the MCP header helper run this binary, not a copied JS kit.

pub mod brief;
pub mod check;
pub mod config;
pub mod connect;
pub mod device;
pub mod drift;
pub mod graph_up;
pub mod headers;
pub mod init;
mod json_edit;
pub mod mcp;
pub mod pack;
pub mod references;
pub mod setup;
pub mod util;
pub mod wait;

pub use brief::run_brief;
pub use check::run_check;
pub use connect::run_connect;
pub use graph_up::run_graph;
pub use headers::run_headers;
pub use pack::run_pack;

/// The agent skill the connect kit installs (`scripts/cboard-kit/skill/SKILL.md`).
pub const SKILL_MD: &str = include_str!("skill/SKILL.md");
