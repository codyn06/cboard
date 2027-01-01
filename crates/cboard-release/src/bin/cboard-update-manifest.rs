//! For `release.yml`: writes a release's `update.json`, and checks it once signed the way the app
//! will.
//!
//!   cboard-update-manifest create <dir> <version>
//!   cboard-update-manifest check <dir> <version> [public-key]

use std::{path::Path, process::ExitCode};

use cboard_release::update::{check_release, write_manifest, PUBLIC_KEY};

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    let done = match args[..] {
        ["create", dir, version] => write_manifest(Path::new(dir), version),
        ["check", dir, version] => check_release(Path::new(dir), version, PUBLIC_KEY),
        ["check", dir, version, key] => check_release(Path::new(dir), version, key),
        _ => Err("usage: cboard-update-manifest create|check <dir> <version> [public-key]".into()),
    };
    match done {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("cboard-update-manifest: {e}");
            ExitCode::FAILURE
        }
    }
}
