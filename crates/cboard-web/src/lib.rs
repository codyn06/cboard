//! The `/next` shell: a Leptos (CSR) page around a 2D `<canvas>` that draws the project's scene
//! (thin client, Option A): reads come from `GET /v1/projects/:id/scene`, edits go to
//! `POST /v1/projects/:id/scene/ops`, and `/ws/scene/:id` says when to refetch.
//! [`model`] is plain Rust and tested natively; the browser code is wasm32-only.

pub mod design;
pub use cboard_graph_layout as graph;
pub mod icons;
pub mod model;
pub use cboard_notes::notes;
pub mod shell;
pub mod workspace_docs;

#[cfg(target_arch = "wasm32")]
mod design_web;
#[cfg(target_arch = "wasm32")]
mod graph_web;
#[cfg(target_arch = "wasm32")]
mod notes_web;
#[cfg(target_arch = "wasm32")]
mod shell_web;
#[cfg(target_arch = "wasm32")]
mod web;
