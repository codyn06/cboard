//! rust-embed (with `debug-embed`) refuses a missing folder at compile time, so the `/next` bundle
//! folder is created empty when absent; the server then serves its "not built" page. Every file is
//! a rerun trigger so a cached or incremental build picks up a new bundle.

use std::path::Path;

fn main() {
    let dist = Path::new(env!("CARGO_MANIFEST_DIR")).join("../cboard-web/dist");
    if !dist.exists() {
        std::fs::create_dir_all(&dist).expect("create crates/cboard-web/dist");
    }
    println!("cargo:rerun-if-changed={}", dist.display());
    watch(&dist);
}

fn watch(dir: &Path) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        println!("cargo:rerun-if-changed={}", path.display());
        if path.is_dir() {
            watch(&path);
        }
    }
}
