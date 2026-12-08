//! Connect kit: connect, check, brief, headers, device login.
//! Port of `scripts/cboard-connect.js and scripts/cboard-kit/`.
//!
//! Module owner D1 covers everything except the connect command itself (added later as `connect`).

pub mod brief;
pub mod check;
pub mod config;
pub mod device;
pub mod drift;
pub mod graph_up;
pub mod headers;
pub mod mcp;
pub mod references;
mod util;
pub mod wait;

pub use brief::run_brief;
pub use check::run_check;
pub use graph_up::run_graph;
pub use headers::run_headers;

/// The agent skill the connect kit installs (`scripts/cboard-kit/skill/SKILL.md`).
pub const SKILL_MD: &str = include_str!("skill/SKILL.md");
