//! Domain types for cboard: ids, timestamps, fractional indexing, access policy, errors and the
//! trait seams a future `cboard-lua` plugs into. No I/O except [`log`]: no files, processes or env.

pub mod agent_element;
pub mod board;
pub mod component;
pub mod error;
pub mod frac_index;
pub mod graph;
pub mod ids;
pub mod ink;
pub mod layout;
pub mod log;
pub mod notes;
pub mod policy;
pub mod presence;
pub mod repo_doc;
pub mod repo_path;
pub mod scene;
pub mod seams;
pub mod style;
pub mod text;
pub mod time;
pub mod ui_kit;
pub mod undo;
