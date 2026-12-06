//! Standalone `cboard-relay` binary.
//! Env:
//!   CBOARD_RELAY_BIND      (default `127.0.0.1:4100`)
//!   CBOARD_RELAY_DATA_DIR  (default `.`)
//!   CBOARD_RELAY_ADMIN_KEY (optional Bearer secret required on `POST /rooms`)

use cboard_relay::{build_router, serve, RelayConfig};
use std::{path::PathBuf, process::ExitCode};

#[tokio::main]
async fn main() -> ExitCode {
    let bind = std::env::var("CBOARD_RELAY_BIND")
        .ok()
        .filter(|v| !v.is_empty())
        .unwrap_or_else(|| "127.0.0.1:4100".to_owned());
    let data_dir = std::env::var("CBOARD_RELAY_DATA_DIR")
        .ok()
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."));
    let admin_key = std::env::var("CBOARD_RELAY_ADMIN_KEY")
        .ok()
        .filter(|v| !v.is_empty());

    let db_path = data_dir.join("cboard-relay.db");
    let app = match build_router(RelayConfig { db_path, admin_key }) {
        Ok(r) => r,
        Err(e) => {
            eprintln!("cboard-relay: startup failed: {e}");
            return ExitCode::FAILURE;
        }
    };
    let listener = match tokio::net::TcpListener::bind(&bind).await {
        Ok(l) => l,
        Err(e) => {
            eprintln!("cboard-relay: cannot bind {bind}: {e}");
            return ExitCode::FAILURE;
        }
    };
    println!("cboard-relay listening on http://{bind}");
    let shutdown = async {
        let _ = tokio::signal::ctrl_c().await;
    };
    if let Err(e) = serve(listener, app, shutdown).await {
        eprintln!("cboard-relay: server error: {e}");
        return ExitCode::FAILURE;
    }
    ExitCode::SUCCESS
}
