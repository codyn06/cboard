//! cboard command line: `serve`, `db migrate`, and `--version`.
//! This is the only crate in the workspace that reads environment variables, resolves OS
//! directories, or opens a browser.

mod config;
mod import;
mod migrate;
mod serve;
mod sync;

use config::{parse_args, Command, USAGE};
use std::process::ExitCode;

#[tokio::main]
async fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let result = match parse_args(&args) {
        Ok(Command::Version) => {
            println!("cboard {}", env!("CARGO_PKG_VERSION"));
            Ok(())
        }
        Ok(Command::Help) => {
            println!("{USAGE}");
            Ok(())
        }
        Ok(Command::DbMigrate(cfg)) => migrate::run(cfg),
        Ok(Command::DbImport(cfg)) => import::run(cfg),
        Ok(Command::SyncShare(cfg)) => sync::run_share(cfg).await,
        Ok(Command::SyncJoin(cfg)) => sync::run_join(cfg).await,
        Ok(Command::SyncStatus(cfg)) => sync::run_status(cfg),
        Ok(Command::Serve(cfg)) => serve::run(cfg).await,
        Err(e) => Err(format!("{e}\n{USAGE}")),
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("cboard: {e}");
            ExitCode::FAILURE
        }
    }
}
