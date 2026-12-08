//! Repository context client for cboard graphs: the Rust port of `@codyn06/cboard`
//! (`packages/code-context` and `scripts/cboard-kit`). Extracts code, docs and GitHub issues
//! into graph snapshots and reconciles them with a cboard server; also hosts the connect kit
//! (`connect`, `check`, `brief`, `headers`).

pub mod adapters;
pub mod api;
pub mod cache;
pub mod cli;
pub mod config;
pub mod docs;
pub mod docs_parse;
pub mod extract;
pub mod issues;
pub mod kit;
pub mod languages;
pub mod model;
pub mod wake;
