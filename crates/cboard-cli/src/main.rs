//! cboard command line. Ticket 3a: a minimal `serve` to run the server; 4c adds `db migrate`,
//! the data-dir rules and the rest of the commands. This is the only crate that reads the
//! environment or the file system.

use cboard_core::seams::{Clock, IdGen, SystemClock, SystemIdGen};
use cboard_server::{build_app, ensure_local_user, serve, ServerConfig};
use cboard_storage::{migrate::migrate, Db};
use std::{path::PathBuf, process::ExitCode, sync::Arc};

const USAGE: &str = "usage: cboard serve [--data-dir DIR] [--port N] [--web-dist DIR]
  --data-dir  database and session key (env CBOARD_DATA_DIR, default ./cboard-data)
  --port      listen port on 127.0.0.1 (default 5393)
  --web-dist  built web bundle (env CBOARD_WEB_DIST, default apps/web/dist/site)";

struct Args {
    data_dir: PathBuf,
    port: u16,
    web_dist: PathBuf,
}

fn parse_args(args: &[String]) -> Result<Args, String> {
    if args.first().map(String::as_str) != Some("serve") {
        return Err("unknown command".into());
    }
    let env = |k: &str| std::env::var(k).ok().filter(|v| !v.is_empty());
    let mut out = Args {
        data_dir: env("CBOARD_DATA_DIR")
            .unwrap_or_else(|| "cboard-data".into())
            .into(),
        port: 5393,
        web_dist: env("CBOARD_WEB_DIST")
            .unwrap_or_else(|| "apps/web/dist/site".into())
            .into(),
    };
    let mut it = args[1..].iter();
    while let Some(flag) = it.next() {
        let value = it.next().ok_or_else(|| format!("{flag} needs a value"))?;
        match flag.as_str() {
            "--data-dir" => out.data_dir = value.into(),
            "--web-dist" => out.web_dist = value.into(),
            "--port" => out.port = value.parse().map_err(|_| format!("bad port {value}"))?,
            _ => return Err(format!("unknown option {flag}")),
        }
    }
    Ok(out)
}

/// The session signing key lives in the data directory so a restart keeps browsers signed in.
fn session_key(dir: &std::path::Path) -> Result<Vec<u8>, String> {
    let path = dir.join("session.key");
    if let Ok(hex) = std::fs::read_to_string(&path) {
        let bytes: Vec<u8> = (0..hex.trim().len() / 2)
            .filter_map(|i| u8::from_str_radix(&hex.trim()[2 * i..2 * i + 2], 16).ok())
            .collect();
        if bytes.len() >= 32 {
            return Ok(bytes);
        }
    }
    let mut bytes = [0u8; 32];
    getrandom::fill(&mut bytes).map_err(|e| format!("no system randomness: {e}"))?;
    let hex: String = bytes.iter().map(|b| format!("{b:02x}")).collect();
    std::fs::write(&path, hex).map_err(|e| format!("cannot write {}: {e}", path.display()))?;
    Ok(bytes.to_vec())
}

async fn run(args: Args) -> Result<(), String> {
    std::fs::create_dir_all(&args.data_dir)
        .map_err(|e| format!("cannot create {}: {e}", args.data_dir.display()))?;
    let db = Db::open(args.data_dir.join("cboard.db")).map_err(|e| e.to_string())?;
    migrate(&db).map_err(|e| e.to_string())?;
    let user = ensure_local_user(&db, &SystemIdGen as &dyn IdGen, SystemClock.now())
        .map_err(|e| e.to_string())?;
    let mut cfg = ServerConfig::new(Arc::new(db), session_key(&args.data_dir)?, user);
    cfg.allowed_origins = ServerConfig::loopback_origins(args.port);
    cfg.web_dist = Some(args.web_dist);
    let app = build_app(cfg).map_err(|e| e.to_string())?;
    let listener = tokio::net::TcpListener::bind(("127.0.0.1", args.port))
        .await
        .map_err(|e| format!("cannot listen on 127.0.0.1:{}: {e}", args.port))?;
    println!("cboard listening on http://127.0.0.1:{}", args.port);
    serve(listener, app, async {
        let _ = tokio::signal::ctrl_c().await;
    })
    .await
    .map_err(|e| e.to_string())
}

#[tokio::main]
async fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let result = match parse_args(&args) {
        Ok(a) => run(a).await,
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
