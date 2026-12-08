//! Node's `path.posix` helpers (`normalize`, `join`, `dirname`, `basename`), ported exactly:
//! import resolution builds repository paths with them, and the edge targets must match the JS.

/// `posix.normalize`: resolves `.` and `..`, keeps a trailing slash, `""` becomes `"."`.
pub fn normalize(path: &str) -> String {
    if path.is_empty() {
        return ".".to_string();
    }
    let absolute = path.starts_with('/');
    let trailing = path.ends_with('/');
    let mut segments: Vec<&str> = Vec::new();
    for segment in path.split('/') {
        match segment {
            "" | "." => {}
            ".." => {
                if segments.last().is_some_and(|last| *last != "..") {
                    segments.pop();
                } else if !absolute {
                    segments.push("..");
                }
            }
            other => segments.push(other),
        }
    }
    let mut result = segments.join("/");
    if result.is_empty() {
        if absolute {
            return "/".to_string();
        }
        return if trailing { "./" } else { "." }.to_string();
    }
    if trailing {
        result.push('/');
    }
    if absolute {
        format!("/{result}")
    } else {
        result
    }
}

/// `posix.join`: empty parts are dropped, the rest joined with `/` and normalized.
pub fn join(parts: &[&str]) -> String {
    let kept: Vec<&str> = parts.iter().copied().filter(|p| !p.is_empty()).collect();
    if kept.is_empty() {
        return ".".to_string();
    }
    normalize(&kept.join("/"))
}

/// `posix.dirname`.
pub fn dirname(path: &str) -> String {
    let bytes = path.as_bytes();
    if bytes.is_empty() {
        return ".".to_string();
    }
    let has_root = bytes[0] == b'/';
    let mut end: Option<usize> = None;
    let mut matched_slash = true;
    let mut i = bytes.len() - 1;
    while i >= 1 {
        if bytes[i] == b'/' {
            if !matched_slash {
                end = Some(i);
                break;
            }
        } else {
            matched_slash = false;
        }
        i -= 1;
    }
    match end {
        None => if has_root { "/" } else { "." }.to_string(),
        Some(1) if has_root => "//".to_string(),
        Some(end) => path[..end].to_string(),
    }
}

/// `posix.basename` (without a suffix).
pub fn basename(path: &str) -> &str {
    let trimmed = path.trim_end_matches('/');
    if trimmed.is_empty() {
        return "";
    }
    match trimmed.rfind('/') {
        Some(i) => &trimmed[i + 1..],
        None => trimmed,
    }
}

/// `posix.basename(path, suffix)`: the suffix is removed unless it is the whole name.
pub fn basename_without<'a>(path: &'a str, suffix: &str) -> &'a str {
    let base = basename(path);
    if base == suffix {
        return "";
    }
    base.strip_suffix(suffix).unwrap_or(base)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn matches_node_posix() {
        assert_eq!(normalize("a/./b/../c"), "a/c");
        assert_eq!(normalize("../a/../../b"), "../../b");
        assert_eq!(normalize("src/"), "src/");
        assert_eq!(normalize("./"), "./");
        assert_eq!(normalize("/../a"), "/a");
        assert_eq!(join(&[".", "/util"]), "util");
        assert_eq!(join(&[".", ""]), ".");
        assert_eq!(join(&["", "src"]), "src");
        assert_eq!(join(&["a", "../.."]), "..");
        assert_eq!(dirname("a/b/c"), "a/b");
        assert_eq!(dirname("a"), ".");
        assert_eq!(dirname("a/b/"), "a");
        assert_eq!(dirname("/a"), "/");
        assert_eq!(dirname("."), ".");
        assert_eq!(basename("a/b.rs"), "b.rs");
        assert_eq!(basename_without("a/b.rs", ".rs"), "b");
        assert_eq!(basename("a/b/"), "b");
    }
}
