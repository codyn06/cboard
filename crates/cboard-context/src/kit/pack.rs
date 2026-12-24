//! `cboard pack <target>`: a deterministic snapshot of `graph_pack`, read through the configured
//! server.

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum PackFormat {
    #[default]
    Markdown,
    Json,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct PackArgs {
    pub target: String,
    /// `--budget`; None leaves the server default.
    pub budget: Option<u32>,
    pub format: PackFormat,
}

/// INV: exactly one target; `--budget` is 200..=20000; `--format` is markdown or json.
pub fn parse_pack_args(_argv: &[String]) -> Result<PackArgs, String> {
    Err("not implemented".into())
}

/// INV: the pack goes to stdout; exit 0, 1 when the server is unreachable or refuses, 2 on bad
/// arguments. Never opens a database.
pub async fn run_pack(_argv: &[String]) -> i32 {
    eprintln!("cboard pack: not implemented");
    1
}
