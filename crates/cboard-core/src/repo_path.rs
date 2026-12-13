//! Syntactic confinement of repo-backed workspace doc paths (#312): a relative, `/`-separated path
//! under `docs/` (Workspace Docs) or `.cboard/runs/` (Active Runs) naming a `.md` file, with no
//! traversal, Windows device names or stream syntax. The server adds the on-disk checks (links,
//! canonical containment); the scene layer uses this alone to judge `RepoDoc` paths from peers.

/// Longest accepted path, in bytes.
pub const PATH_MAX: usize = 1024;

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)]
pub enum Section {
    Docs,
    Runs,
}

impl Section {
    pub fn name(self) -> &'static str {
        match self {
            Section::Docs => "docs",
            Section::Runs => "runs",
        }
    }

    /// The folder segments of the section under the root.
    pub fn segments(self) -> &'static [&'static str] {
        match self {
            Section::Docs => &["docs"],
            Section::Runs => &[".cboard", "runs"],
        }
    }

    pub fn prefix(self) -> &'static str {
        match self {
            Section::Docs => "docs/",
            Section::Runs => ".cboard/runs/",
        }
    }
}

/// A file-name segment Windows would treat as a device: the part before the first `.`, any case.
fn is_device_name(seg: &str) -> bool {
    // Win32 drops trailing spaces before the extension: `con .md` is the device too.
    let stem = seg
        .split('.')
        .next()
        .unwrap_or("")
        .trim_end_matches(' ')
        .to_ascii_uppercase();
    if matches!(
        stem.as_str(),
        "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$"
    ) {
        return true;
    }
    match (stem.get(..3), stem.get(3..)) {
        (Some("COM" | "LPT"), Some(n)) => {
            let mut chars = n.chars();
            matches!(
                (chars.next(), chars.next()),
                (Some('0'..='9' | '¹' | '²' | '³'), None)
            )
        }
        _ => false,
    }
}

/// Checks one path and splits it into its section and the segments under the section. The error
/// is a message for people.
pub fn parse(path: &str) -> Result<(Section, Vec<&str>), &'static str> {
    if path.is_empty() {
        return Err("path is required");
    }
    if path.len() > PATH_MAX {
        return Err("path is too long");
    }
    let segs: Vec<&str> = path.split('/').collect();
    for seg in &segs {
        if seg.is_empty() || *seg == "." || *seg == ".." {
            return Err("path segments must be non-empty names");
        }
        if seg.contains(['\\', ':', '\0']) || seg.chars().any(char::is_control) {
            return Err("path contains a forbidden character");
        }
        if seg.ends_with(['.', ' ']) {
            return Err("path segments may not end with a dot or space");
        }
        if is_device_name(seg) {
            return Err("path names a reserved device");
        }
    }
    let (section, rest) = match segs.as_slice() {
        ["docs", rest @ ..] => (Section::Docs, rest),
        [".cboard", "runs", rest @ ..] => (Section::Runs, rest),
        _ => return Err("path must be under docs/ or .cboard/runs/"),
    };
    let Some(last) = rest.last() else {
        return Err("path must name a file");
    };
    let lower = last.to_ascii_lowercase();
    if !lower.ends_with(".md") || lower.len() <= 3 {
        return Err("only .md files are served");
    }
    Ok((section, rest.to_vec()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn device_names_match_the_stem_in_any_case() {
        for n in [
            "CON.md",
            "con.v2.md",
            "Nul.md",
            "aux",
            "COM1.md",
            "lpt9.md",
            "COM¹.md",
            "conin$.md",
        ] {
            assert!(is_device_name(n), "{n}");
        }
        for n in ["console.md", "COM10.md", "comx.md", "readme.md", "LPT.md"] {
            assert!(!is_device_name(n), "{n}");
        }
    }

    #[test]
    fn paths_are_confined_to_the_two_sections() {
        assert_eq!(parse("docs/a.md").unwrap().0, Section::Docs);
        assert_eq!(parse(".cboard/runs/x/y.MD").unwrap().0, Section::Runs);
        assert_eq!(parse("docs/sub/a.md").unwrap().1, ["sub", "a.md"]);
        for bad in [
            "",
            "/docs/a.md",
            "docs//a.md",
            "docs/../src/a.md",
            "docs/./a.md",
            "docs\\a.md",
            "C:/a.md",
            "docs/a.md:s",
            "docs/CON.md",
            "docs/con.v2.md",
            "docs/a.md.",
            "docs/a.md ",
            "DOCS/a.md",
            ".cboard/RUNS/a.md",
            ".cboard/a.md",
            "src/a.md",
            "docs/a.txt",
            "docs/.md",
            "docs",
            "docs/sub/",
        ] {
            assert!(parse(bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn paths_are_capped_in_bytes() {
        let at_cap = format!("docs/{}.md", "a".repeat(PATH_MAX - 8));
        assert_eq!(at_cap.len(), PATH_MAX);
        assert!(parse(&at_cap).is_ok());
        let over = format!("docs/{}.md", "a".repeat(PATH_MAX - 7));
        assert_eq!(parse(&over).unwrap_err(), "path is too long");
    }
}
