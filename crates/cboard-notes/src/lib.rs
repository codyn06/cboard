//! Notes and scene-read logic shared by the clients: the scene response rows ([`model`]) and the
//! notebook, page, block and stroke rules ([`notes`]). Plain Rust with no DOM or browser
//! dependency, so the GPUI app and the wasm32 `/next` shell read one scene the same way.

pub mod model;
pub mod notes;
