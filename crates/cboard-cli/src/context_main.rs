//! `cboard-context sync [flags]`: the old `@codyn06/cboard` second binary, kept as an alias of
//! `cboard sync`.

use std::process::ExitCode;

#[tokio::main]
async fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if matches!(args.first().map(String::as_str), Some("--version" | "-V")) {
        println!("cboard-context {}", env!("CARGO_PKG_VERSION"));
        return ExitCode::SUCCESS;
    }
    if args.first().map(String::as_str) != Some("sync") {
        eprintln!(
            "Usage: cboard-context sync --repo PATH [--project UUID --server URL --token-env CBOARD_PAT]"
        );
        return ExitCode::FAILURE;
    }
    let code = cboard_context::cli::run_sync(&args[1..]).await;
    ExitCode::from(u8::try_from(code).unwrap_or(1))
}
