//! Shell. Port of `adapters/bash.ts`. Every shell function is visible to whoever sources the file.

use super::{posix, ImportFiles};

/// `source x` / `. x`: next to the sourcing script, then from the repository root. Variables do not resolve.
pub fn resolve_import(source: &str, from: &str, files: &ImportFiles) -> Option<String> {
    if source.contains(['$', '\x60', '*', '?', '~']) {
        return None;
    }
    [
        posix::join(&[&posix::dirname(from), source]),
        posix::normalize(source),
    ]
    .into_iter()
    .find(|candidate| files.has(candidate))
}
