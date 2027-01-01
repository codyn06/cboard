//! cboard command line: `serve`, `db`, `project export|import`, relay `sync share|join|status`, the repository-context
//! commands (`sync`, `docs sync`, `issues sync`, `connect`, `brief`, `headers`), the agent
//! commands (`init`, `setup`, `mcp`) and `--version`.
//! This is the only crate in the workspace that reads environment variables, resolves OS
//! directories, or opens a browser.

mod config;
mod import;
mod init;
mod mcp_stdio;
mod migrate;
mod project;
mod restore;
mod serve;
mod sync;

use config::{parse_args, Command, ContextCommand, USAGE};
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
        Ok(Command::DbCopies(cfg)) => restore::list(cfg),
        Ok(Command::DbRestore(cfg)) => restore::run(cfg),
        Ok(Command::Project(cfg)) => project::run(cfg),
        Ok(Command::SyncShare(cfg)) => sync::run_share(cfg).await,
        Ok(Command::SyncJoin(cfg)) => sync::run_join(cfg).await,
        Ok(Command::SyncStatus(cfg)) => sync::run_status(cfg),
        Ok(Command::Serve(cfg)) => serve::run(cfg).await,
        Ok(Command::Mcp(cfg)) => mcp_stdio::run(cfg).await,
        Ok(Command::Init(cfg)) => {
            let cwd = std::env::current_dir().unwrap_or_default();
            return ExitCode::from(u8::try_from(init::run_in(&cwd, &cfg).await).unwrap_or(1));
        }
        Ok(Command::Context(cmd, argv)) => {
            // These commands print their own errors and pick their exit codes (as the JS did).
            let code = match cmd {
                ContextCommand::Code => cboard_context::cli::run_sync(&argv).await,
                ContextCommand::Docs => cboard_context::docs::run_docs_sync(&argv).await,
                ContextCommand::Issues => cboard_context::issues::run_issues_sync(&argv).await,
                ContextCommand::Connect => cboard_context::kit::run_connect(&argv).await,
                ContextCommand::Check => cboard_context::kit::check::run_check(&argv).await,
                ContextCommand::Brief => cboard_context::kit::brief::run_brief(&argv).await,
                ContextCommand::Pack => cboard_context::kit::run_pack(&argv).await,
                ContextCommand::Headers => cboard_context::kit::headers::run_headers(&argv).await,
                ContextCommand::Graph => cboard_context::kit::graph_up::run_graph(&argv).await,
                ContextCommand::Clean => cboard_context::kit::clean::run_clean(&argv).await,
                ContextCommand::Setup => cboard_context::kit::setup::run_setup(&argv).await,
            };
            return ExitCode::from(u8::try_from(code).unwrap_or(1));
        }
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
