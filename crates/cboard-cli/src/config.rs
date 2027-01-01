//! CLI argument parsing, environment variable reading, and OS default data-dir resolution.
//! `cboard-cli` is the only crate in the workspace that reads environment variables or resolves
//! OS directories.

use std::path::PathBuf;

pub const DEFAULT_HOST: &str = "127.0.0.1";
/// The same port the desktop app prefers, so `.cboard.json` and `.mcp.json` match either server.
pub const DEFAULT_PORT: u16 = 3847;

pub const USAGE: &str = "usage:
  cboard serve [--data-dir PATH] [--port N] [--host 127.0.0.1] [--project ID_OR_NAME] [--workspace PATH]
  cboard db migrate [--data-dir PATH]
  cboard db import <FILE> [--data-dir PATH]
  cboard db copies [--data-dir PATH]
  cboard db restore <NAME> [--yes] [--data-dir PATH]
                        replace the whole database with one of its copies; asks first
  cboard project export <ID_OR_NAME> [--out FILE] [--data-dir PATH]
  cboard project import <FILE> [--data-dir PATH]
                        one project as a .cboard file; an existing file is never replaced
  cboard sync [--repo PATH] [--project UUID] [--server URL] [--token-env NAME] [--state PATH] [--timeout SECONDS]
                        sync this repository's code layer to the cboard graph
  cboard docs sync [--repo PATH] [--project UUID] [--server URL] [--token-env NAME]
  cboard issues sync [--state all|open] [--limit N] [--link-code on|off] [--repo PATH] ...
  cboard connect [--project UUID] [--server URL] [--goal TEXT] ...   (cboard connect --help)
  cboard init [--name TITLE] [--project UUID] [--data-dir PATH] [--sync-hook]
                        bind this repository to a local project (writes .cboard.json only;
                        explicit --data-dir uses that database directly without contacting a server;
                        --sync-hook also installs a background git post-commit sync hook)
  cboard setup [--dry-run]
                        once per machine: global `cboard mcp` server and cboard-graph skill for
                        Claude Code, Antigravity and Codex, plus SessionStart brief hook for
                        Claude Code and Antigravity only (Codex hooks are untouched; Codex
                        startup orientation relies on ~/.codex/AGENTS.md calling whoami /
                        query_graph when .cboard.json is present). Claude Desktop gets the MCP
                        server only and uses the project open in the cboard app
  cboard mcp [--data-dir PATH]
                        stdio MCP server for the repository's project (proxies to the running
                        server; a local project falls back to the database when none runs;
                        explicit --data-dir stays strictly in-process and never proxies)
  cboard check | headers [REFERENCE]
  cboard brief [--format claude|plain] [--wait]
  cboard pack <target> [--budget N] [--format markdown|json]
                        print the graph context pack for a file, symbol or node
  cboard graph up|status|down
  cboard graph export [--out FILE] [--layers A,B] [--lifecycles A,B] [--skeleton]
                        write the graph as JSON (active nodes unless --lifecycles names others;
                        --skeleton leaves out bodies and sources)
  cboard clean [--check NAME] [--format text|json]
                        count what the graph checks found, or list one check (changes nothing)
  cboard sync share <PROJECT_ID> --relay <URL> [--admin-key KEY] [--data-dir PATH]
  cboard sync join <INVITE_URI> [--data-dir PATH]
  cboard sync status [--data-dir PATH]
  cboard --version

options:
  --data-dir PATH       database and session key directory (env CBOARD_DATA_DIR, else OS default)
  --port N              listen port (default 3847, as the desktop app)
  --host HOST           loopback bind host (default 127.0.0.1; non-loopback refused)
  --project ID_OR_NAME  pin the active open project for MCP clients at startup
  --workspace PATH      bind that project's Workspace Docs to this git checkout (needs --project)
  -V, --version         print version and exit
  -h, --help            print help and exit";

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Command {
    Serve(ServeConfig),
    DbMigrate(MigrateConfig),
    DbImport(ImportConfig),
    DbCopies(MigrateConfig),
    DbRestore(RestoreConfig),
    Project(crate::project::ProjectConfig),
    SyncShare(SyncShareConfig),
    SyncJoin(SyncJoinConfig),
    SyncStatus(SyncStatusConfig),
    Mcp(McpConfig),
    Init(InitConfig),
    /// A repository-context command (`cboard-context` crate); argv excludes the command words.
    Context(ContextCommand, Vec<String>),
    Version,
    Help,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ContextCommand {
    /// Bare `cboard sync [flags]`: the code-layer sync.
    Code,
    /// `cboard docs sync`.
    Docs,
    /// `cboard issues sync`.
    Issues,
    /// `cboard connect`: connect this repository to a cboard project.
    Connect,
    /// `cboard check`: is this repository connected to its graph.
    Check,
    /// `cboard brief`: the session-start graph brief.
    Brief,
    /// `cboard pack <target>`: a `graph_pack` snapshot.
    Pack,
    /// `cboard headers`: the MCP headers helper.
    Headers,
    /// `cboard graph up|status|down|export`.
    Graph,
    /// `cboard clean`: what the graph checks found (read only).
    Clean,
    /// `cboard setup`: the once-per-machine agent configuration.
    Setup,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct McpConfig {
    /// Where `cboard.db` lives, for the offline fallback (or isolated in-process mode).
    pub data_dir: PathBuf,
    /// True when `--data-dir` was passed explicitly on the CLI (never proxy over HTTP).
    pub explicit_data_dir: bool,
    /// Optional override for the offline-to-online `/healthz` probe cooldown (tests/internal).
    pub health_cooldown: Option<std::time::Duration>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InitConfig {
    pub name: Option<String>,
    pub project: Option<String>,
    pub data_dir: PathBuf,
    /// True when `--data-dir` was passed explicitly on the CLI (never contact a running server).
    pub explicit_data_dir: bool,
    pub sync_hook: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ServeConfig {
    pub data_dir: PathBuf,
    pub host: String,
    pub port: u16,
    pub project: Option<String>,
    /// `--workspace`: repository root bound to `project` at startup.
    pub workspace: Option<PathBuf>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MigrateConfig {
    pub data_dir: PathBuf,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RestoreConfig {
    /// The copy's file name, as `db copies` lists it.
    pub name: String,
    pub yes: bool,
    pub data_dir: PathBuf,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImportConfig {
    pub input_path: PathBuf,
    pub data_dir: PathBuf,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SyncShareConfig {
    pub project_id: String,
    pub relay_url: String,
    pub admin_key: Option<String>,
    pub data_dir: PathBuf,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SyncJoinConfig {
    pub invite_uri: String,
    pub data_dir: PathBuf,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SyncStatusConfig {
    pub data_dir: PathBuf,
}

/// Parses CLI arguments using the current process environment.
pub fn parse_args(args: &[String]) -> Result<Command, String> {
    parse_args_with_env(args, |k| std::env::var(k).ok().filter(|v| !v.is_empty()))
}

/// Parses CLI arguments with an injected environment lookup (for deterministic unit tests).
pub fn parse_args_with_env(
    args: &[String],
    env: impl Fn(&str) -> Option<String>,
) -> Result<Command, String> {
    let Some(first) = args.first().map(String::as_str) else {
        return Err("missing command".into());
    };
    match first {
        "-V" | "--version" => {
            if args.len() > 1 {
                return Err(format!("unexpected argument {}", args[1]));
            }
            Ok(Command::Version)
        }
        "-h" | "--help" => Ok(Command::Help),
        "serve" => parse_serve(&args[1..], &env),
        "mcp" => parse_data_dir_only(&args[1..], &env).map(|(data_dir, explicit_data_dir)| {
            let health_cooldown = env("CBOARD_MCP_HEALTH_COOLDOWN_MS")
                .and_then(|v| v.parse::<u64>().ok())
                .map(std::time::Duration::from_millis);
            Command::Mcp(McpConfig {
                data_dir,
                explicit_data_dir,
                health_cooldown,
            })
        }),
        "init" => parse_init(&args[1..], &env),
        "setup" => Ok(Command::Context(ContextCommand::Setup, args[1..].to_vec())),
        "db" => parse_db(&args[1..], &env),
        "project" => crate::project::parse(&args[1..], &env),
        "sync" => parse_sync(&args[1..], &env),
        "connect" => Ok(Command::Context(
            ContextCommand::Connect,
            args[1..].to_vec(),
        )),
        "check" => Ok(Command::Context(ContextCommand::Check, args[1..].to_vec())),
        "brief" => Ok(Command::Context(ContextCommand::Brief, args[1..].to_vec())),
        "pack" => Ok(Command::Context(ContextCommand::Pack, args[1..].to_vec())),
        "headers" => Ok(Command::Context(
            ContextCommand::Headers,
            args[1..].to_vec(),
        )),
        "graph" => Ok(Command::Context(ContextCommand::Graph, args[1..].to_vec())),
        "clean" => Ok(Command::Context(ContextCommand::Clean, args[1..].to_vec())),
        "docs" | "issues" => {
            let ctx = if first == "docs" {
                ContextCommand::Docs
            } else {
                ContextCommand::Issues
            };
            match args.get(1).map(String::as_str) {
                Some("sync") => Ok(Command::Context(ctx, args[2..].to_vec())),
                _ => Err(format!("usage: cboard {first} sync [flags]")),
            }
        }
        other => Err(format!("unknown command {other}")),
    }
}

fn parse_serve(args: &[String], env: &impl Fn(&str) -> Option<String>) -> Result<Command, String> {
    let mut data_dir_flag: Option<PathBuf> = None;
    let mut host = DEFAULT_HOST.to_owned();
    let mut port = DEFAULT_PORT;
    let mut project: Option<String> = None;
    let mut workspace: Option<PathBuf> = None;

    let mut i = 0;
    while i < args.len() {
        let arg = args[i].as_str();
        if arg == "-h" || arg == "--help" {
            return Ok(Command::Help);
        }
        let (flag, inline_val) = split_flag(arg);
        let next_val = |idx: &mut usize| -> Result<String, String> {
            if let Some(v) = inline_val {
                if v.is_empty() {
                    return Err(format!("{flag} needs a value"));
                }
                return Ok(v.to_owned());
            }
            *idx += 1;
            args.get(*idx)
                .cloned()
                .ok_or_else(|| format!("{flag} needs a value"))
        };
        match flag {
            "--data-dir" => {
                let v = next_val(&mut i)?;
                data_dir_flag = Some(PathBuf::from(v));
            }
            "--host" => {
                host = next_val(&mut i)?;
            }
            "--port" => {
                let v = next_val(&mut i)?;
                port = v.parse::<u16>().map_err(|_| format!("bad port {v}"))?;
            }
            "--open" | "--web-dir" | "--web-dist" => return Err(web_ui_removed(flag)),
            "--project" => {
                let v = next_val(&mut i)?;
                if v.trim().is_empty() {
                    return Err("--project needs a value".into());
                }
                project = Some(v);
            }
            "--workspace" => {
                let v = next_val(&mut i)?;
                if v.trim().is_empty() {
                    return Err("--workspace needs a value".into());
                }
                workspace = Some(PathBuf::from(v));
            }
            _ => return Err(format!("unknown option {arg}")),
        }
        i += 1;
    }
    if workspace.is_some() && project.is_none() {
        return Err("--workspace requires --project".into());
    }
    let host = normalize_loopback_host(&host)?;

    Ok(Command::Serve(ServeConfig {
        data_dir: resolve_data_dir(data_dir_flag, env),
        host,
        port,
        project,
        workspace,
    }))
}

/// Scripts from before 0.4.0 may still pass these flags.
fn web_ui_removed(flag: &str) -> String {
    format!("{flag} was removed in cboard 0.4.0 with the web app; use the cboard desktop app")
}

/// Validates and normalizes a loopback bind host (`localhost`, `127.0.0.0/8`, or `::1`/`[::1]`)
/// into a form accepted by `TcpListener::bind` (trimmed, without IPv6 brackets).
pub fn normalize_loopback_host(host: &str) -> Result<String, String> {
    let h = host.trim();
    if h.eq_ignore_ascii_case("localhost") {
        return Ok("localhost".to_owned());
    }
    let bare = h
        .strip_prefix('[')
        .and_then(|s| s.strip_suffix(']'))
        .unwrap_or(h);
    if let Ok(ip) = bare.parse::<std::net::IpAddr>() {
        if ip.is_loopback() {
            return Ok(ip.to_string());
        }
    }
    Err(format!(
        "refusing to bind non-loopback host {host}: local cboard has no network authentication; use a loopback host (127.0.0.1, localhost, or ::1)"
    ))
}

/// `cboard mcp` takes only `--data-dir`. Returns `(resolved_dir, explicit_flag)`.
pub(crate) fn parse_data_dir_only(
    args: &[String],
    env: &impl Fn(&str) -> Option<String>,
) -> Result<(PathBuf, bool), String> {
    let mut data_dir_flag: Option<PathBuf> = None;
    let mut i = 0;
    while i < args.len() {
        let (flag, inline_val) = split_flag(&args[i]);
        match flag {
            "--data-dir" => {
                data_dir_flag = Some(PathBuf::from(flag_value(args, &mut i, flag, inline_val)?));
            }
            _ => return Err(format!("unknown option {}", args[i])),
        }
        i += 1;
    }
    let explicit = data_dir_flag.is_some();
    Ok((resolve_data_dir(data_dir_flag, env), explicit))
}

fn flag_value(
    args: &[String],
    i: &mut usize,
    flag: &str,
    inline_val: Option<&str>,
) -> Result<String, String> {
    match inline_val {
        Some("") => Err(format!("{flag} needs a value")),
        Some(v) => Ok(v.to_owned()),
        None => {
            *i += 1;
            args.get(*i)
                .filter(|v| !v.trim().is_empty())
                .cloned()
                .ok_or_else(|| format!("{flag} needs a value"))
        }
    }
}

fn parse_init(args: &[String], env: &impl Fn(&str) -> Option<String>) -> Result<Command, String> {
    let (mut name, mut project, mut data_dir_flag) = (None, None, None);
    let mut sync_hook = false;
    let mut i = 0;
    while i < args.len() {
        let (flag, inline_val) = split_flag(&args[i]);
        match flag {
            "-h" | "--help" => return Ok(Command::Help),
            "--name" => name = Some(flag_value(args, &mut i, flag, inline_val)?),
            "--project" => project = Some(flag_value(args, &mut i, flag, inline_val)?),
            "--data-dir" => {
                data_dir_flag = Some(PathBuf::from(flag_value(args, &mut i, flag, inline_val)?));
            }
            "--sync-hook" if inline_val.is_none() => sync_hook = true,
            _ => return Err(format!("unknown option {}", args[i])),
        }
        i += 1;
    }
    let explicit_data_dir = data_dir_flag.is_some();
    Ok(Command::Init(InitConfig {
        name,
        project,
        data_dir: resolve_data_dir(data_dir_flag, env),
        explicit_data_dir,
        sync_hook,
    }))
}

fn parse_db(args: &[String], env: &impl Fn(&str) -> Option<String>) -> Result<Command, String> {
    let Some(sub) = args.first().map(String::as_str) else {
        return Err(
            "missing db subcommand (expected `migrate`, `import`, `copies` or `restore`)".into(),
        );
    };
    if sub == "-h" || sub == "--help" {
        return Ok(Command::Help);
    }
    match sub {
        "migrate" => parse_db_migrate(&args[1..], env),
        "import" => parse_db_import(&args[1..], env),
        "copies" => parse_data_dir_only(&args[1..], env)
            .map(|(data_dir, _)| Command::DbCopies(MigrateConfig { data_dir })),
        "restore" => parse_db_restore(&args[1..], env),
        _ => Err(format!("unknown db subcommand {sub}")),
    }
}

fn parse_db_migrate(
    args: &[String],
    env: &impl Fn(&str) -> Option<String>,
) -> Result<Command, String> {
    let mut data_dir_flag: Option<PathBuf> = None;
    let mut i = 0;
    while i < args.len() {
        let arg = args[i].as_str();
        if arg == "-h" || arg == "--help" {
            return Ok(Command::Help);
        }
        let (flag, inline_val) = split_flag(arg);
        match flag {
            "--data-dir" => {
                let val = if let Some(v) = inline_val {
                    if v.is_empty() {
                        return Err(format!("{flag} needs a value"));
                    }
                    v.to_owned()
                } else {
                    i += 1;
                    args.get(i)
                        .cloned()
                        .ok_or_else(|| format!("{flag} needs a value"))?
                };
                data_dir_flag = Some(PathBuf::from(val));
            }
            _ => return Err(format!("unknown option {arg}")),
        }
        i += 1;
    }

    Ok(Command::DbMigrate(MigrateConfig {
        data_dir: resolve_data_dir(data_dir_flag, env),
    }))
}

fn parse_db_restore(
    args: &[String],
    env: &impl Fn(&str) -> Option<String>,
) -> Result<Command, String> {
    let (mut name, mut yes, mut data_dir_flag) = (None, false, None);
    let mut i = 0;
    while i < args.len() {
        let (flag, inline_val) = split_flag(&args[i]);
        match flag {
            "-h" | "--help" => return Ok(Command::Help),
            "--yes" if inline_val.is_none() => yes = true,
            "--data-dir" => {
                data_dir_flag = Some(PathBuf::from(flag_value(args, &mut i, flag, inline_val)?));
            }
            other if other.starts_with('-') => return Err(format!("unknown option {other}")),
            _ if name.is_none() => name = Some(args[i].clone()),
            _ => return Err(format!("unexpected argument {}", args[i])),
        }
        i += 1;
    }
    let name = name.ok_or("db restore requires the name of a copy (see `cboard db copies`)")?;
    Ok(Command::DbRestore(RestoreConfig {
        name,
        yes,
        data_dir: resolve_data_dir(data_dir_flag, env),
    }))
}

fn parse_db_import(
    args: &[String],
    env: &impl Fn(&str) -> Option<String>,
) -> Result<Command, String> {
    let mut input_path: Option<PathBuf> = None;
    let mut data_dir_flag: Option<PathBuf> = None;
    let mut i = 0;
    while i < args.len() {
        let arg = args[i].as_str();
        if arg == "-h" || arg == "--help" {
            return Ok(Command::Help);
        }
        let (flag, inline_val) = split_flag(arg);
        match flag {
            "--data-dir" => {
                let val = if let Some(v) = inline_val {
                    if v.is_empty() {
                        return Err(format!("{flag} needs a value"));
                    }
                    v.to_owned()
                } else {
                    i += 1;
                    args.get(i)
                        .cloned()
                        .ok_or_else(|| format!("{flag} needs a value"))?
                };
                data_dir_flag = Some(PathBuf::from(val));
            }
            other if other.starts_with('-') => return Err(format!("unknown option {arg}")),
            _ => {
                if input_path.is_some() {
                    return Err(format!("unexpected argument {arg}"));
                }
                input_path = Some(PathBuf::from(arg));
            }
        }
        i += 1;
    }

    let input_path =
        input_path.ok_or_else(|| "db import requires an input file path".to_owned())?;
    Ok(Command::DbImport(ImportConfig {
        input_path,
        data_dir: resolve_data_dir(data_dir_flag, env),
    }))
}

fn parse_sync(args: &[String], env: &impl Fn(&str) -> Option<String>) -> Result<Command, String> {
    // `sync share|join|status` is the relay; anything else (no word, or flags) is the code sync.
    match args.first().map(String::as_str) {
        Some("share") => parse_sync_share(&args[1..], env),
        Some("join") => parse_sync_join(&args[1..], env),
        Some("status") => parse_sync_status(&args[1..], env),
        _ => Ok(Command::Context(ContextCommand::Code, args.to_vec())),
    }
}

fn parse_sync_share(
    args: &[String],
    env: &impl Fn(&str) -> Option<String>,
) -> Result<Command, String> {
    let mut project_id: Option<String> = None;
    let mut relay_url: Option<String> = None;
    let mut admin_key: Option<String> = None;
    let mut data_dir_flag: Option<PathBuf> = None;
    let mut i = 0;
    while i < args.len() {
        let arg = args[i].as_str();
        if arg == "-h" || arg == "--help" {
            return Ok(Command::Help);
        }
        let (flag, inline_val) = split_flag(arg);
        let next_val = |idx: &mut usize| -> Result<String, String> {
            if let Some(v) = inline_val {
                if v.is_empty() {
                    return Err(format!("{flag} needs a value"));
                }
                return Ok(v.to_owned());
            }
            *idx += 1;
            args.get(*idx)
                .cloned()
                .ok_or_else(|| format!("{flag} needs a value"))
        };
        match flag {
            "--relay" => relay_url = Some(next_val(&mut i)?),
            "--admin-key" => admin_key = Some(next_val(&mut i)?),
            "--data-dir" => data_dir_flag = Some(PathBuf::from(next_val(&mut i)?)),
            other if other.starts_with('-') => return Err(format!("unknown option {arg}")),
            _ => {
                if project_id.is_some() {
                    return Err(format!("unexpected argument {arg}"));
                }
                project_id = Some(arg.to_owned());
            }
        }
        i += 1;
    }
    let project_id = project_id.ok_or_else(|| "sync share requires a <project-id>".to_owned())?;
    let relay_url = relay_url.ok_or_else(|| "sync share requires --relay <url>".to_owned())?;
    Ok(Command::SyncShare(SyncShareConfig {
        project_id,
        relay_url,
        admin_key,
        data_dir: resolve_data_dir(data_dir_flag, env),
    }))
}

fn parse_sync_join(
    args: &[String],
    env: &impl Fn(&str) -> Option<String>,
) -> Result<Command, String> {
    let mut invite_uri: Option<String> = None;
    let mut data_dir_flag: Option<PathBuf> = None;
    let mut i = 0;
    while i < args.len() {
        let arg = args[i].as_str();
        if arg == "-h" || arg == "--help" {
            return Ok(Command::Help);
        }
        let (flag, inline_val) = split_flag(arg);
        match flag {
            "--data-dir" => {
                let val = if let Some(v) = inline_val {
                    if v.is_empty() {
                        return Err(format!("{flag} needs a value"));
                    }
                    v.to_owned()
                } else {
                    i += 1;
                    args.get(i)
                        .cloned()
                        .ok_or_else(|| format!("{flag} needs a value"))?
                };
                data_dir_flag = Some(PathBuf::from(val));
            }
            other if other.starts_with('-') => return Err(format!("unknown option {arg}")),
            _ => {
                if invite_uri.is_some() {
                    return Err(format!("unexpected argument {arg}"));
                }
                invite_uri = Some(arg.to_owned());
            }
        }
        i += 1;
    }
    let invite_uri = invite_uri.ok_or_else(|| "sync join requires an <invite-uri>".to_owned())?;
    Ok(Command::SyncJoin(SyncJoinConfig {
        invite_uri,
        data_dir: resolve_data_dir(data_dir_flag, env),
    }))
}

fn parse_sync_status(
    args: &[String],
    env: &impl Fn(&str) -> Option<String>,
) -> Result<Command, String> {
    let mut data_dir_flag: Option<PathBuf> = None;
    let mut i = 0;
    while i < args.len() {
        let arg = args[i].as_str();
        if arg == "-h" || arg == "--help" {
            return Ok(Command::Help);
        }
        let (flag, inline_val) = split_flag(arg);
        match flag {
            "--data-dir" => {
                let val = if let Some(v) = inline_val {
                    if v.is_empty() {
                        return Err(format!("{flag} needs a value"));
                    }
                    v.to_owned()
                } else {
                    i += 1;
                    args.get(i)
                        .cloned()
                        .ok_or_else(|| format!("{flag} needs a value"))?
                };
                data_dir_flag = Some(PathBuf::from(val));
            }
            _ => return Err(format!("unknown option {arg}")),
        }
        i += 1;
    }
    Ok(Command::SyncStatus(SyncStatusConfig {
        data_dir: resolve_data_dir(data_dir_flag, env),
    }))
}

fn split_flag(arg: &str) -> (&str, Option<&str>) {
    match arg.split_once('=') {
        Some((k, v)) if k.starts_with("--") => (k, Some(v)),
        _ => (arg, None),
    }
}

/// Resolves the data directory: `--data-dir` flag, else `CBOARD_DATA_DIR`, else OS default.
pub fn resolve_data_dir(flag: Option<PathBuf>, env: &impl Fn(&str) -> Option<String>) -> PathBuf {
    if let Some(p) = flag.filter(|p| !p.as_os_str().is_empty()) {
        return p;
    }
    if let Some(v) = env("CBOARD_DATA_DIR") {
        return PathBuf::from(v);
    }
    os_default_data_dir(env)
}

fn os_default_data_dir(env: &impl Fn(&str) -> Option<String>) -> PathBuf {
    #[cfg(target_os = "windows")]
    {
        if let Some(local) = env("LOCALAPPDATA") {
            return PathBuf::from(local).join("cboard");
        }
        if let Some(roaming) = env("APPDATA") {
            return PathBuf::from(roaming).join("cboard");
        }
        if let Some(profile) = env("USERPROFILE") {
            return PathBuf::from(profile).join(".cboard");
        }
        PathBuf::from("cboard-data")
    }
    #[cfg(target_os = "macos")]
    {
        if let Some(home) = env("HOME") {
            return PathBuf::from(home)
                .join("Library")
                .join("Application Support")
                .join("cboard");
        }
        PathBuf::from("cboard-data")
    }
    #[cfg(not(any(target_os = "windows", target_os = "macos")))]
    {
        if let Some(xdg) = env("XDG_DATA_HOME") {
            return PathBuf::from(xdg).join("cboard");
        }
        if let Some(home) = env("HOME") {
            return PathBuf::from(home)
                .join(".local")
                .join("share")
                .join("cboard");
        }
        PathBuf::from("cboard-data")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn vec_s(items: &[&str]) -> Vec<String> {
        items.iter().map(|s| (*s).to_owned()).collect()
    }

    #[test]
    fn parses_version_and_help() {
        let none = |_: &str| None;
        assert_eq!(
            parse_args_with_env(&vec_s(&["--version"]), none).unwrap(),
            Command::Version
        );
        assert_eq!(
            parse_args_with_env(&vec_s(&["-V"]), none).unwrap(),
            Command::Version
        );
        assert_eq!(
            parse_args_with_env(&vec_s(&["--help"]), none).unwrap(),
            Command::Help
        );
    }

    #[test]
    fn serve_flag_precedence_over_env_and_os_default() {
        let env = |k: &str| match k {
            "CBOARD_DATA_DIR" => Some("/env/data".into()),
            _ => None,
        };
        let cmd = parse_args_with_env(
            &vec_s(&[
                "serve",
                "--data-dir",
                "/flag/data",
                "--port=8080",
                "--host",
                "::1",
            ]),
            env,
        )
        .unwrap();
        assert_eq!(
            cmd,
            Command::Serve(ServeConfig {
                data_dir: PathBuf::from("/flag/data"),
                host: "::1".into(),
                port: 8080,
                project: None,
                workspace: None,
            })
        );
    }

    #[test]
    fn serve_names_the_removed_web_flags() {
        for args in [
            &["serve", "--open"][..],
            &["serve", "--web-dir", "/web"],
            &["serve", "--web-dir=/web"],
            &["serve", "--web-dist", "/web"],
            &["serve", "--port", "0", "--open"],
        ] {
            let err = parse_args_with_env(&vec_s(args), |_| None).unwrap_err();
            assert!(
                err.contains("was removed in cboard 0.4.0") && err.contains("desktop app"),
                "{args:?}: {err}"
            );
        }
        for flag in ["--open", "--web-dir", "--web-dist"] {
            assert!(!USAGE.contains(flag), "{flag} is still in the help text");
        }
    }

    #[test]
    fn serve_refuses_non_loopback_hosts_and_accepts_loopback() {
        let none = |_: &str| None;
        for (raw, want) in [
            ("127.0.0.1", "127.0.0.1"),
            (" 127.0.0.2 ", "127.0.0.2"),
            ("localhost", "localhost"),
            ("LOCALHOST", "localhost"),
            ("::1", "::1"),
            ("[::1]", "::1"),
        ] {
            let Command::Serve(cfg) = parse_args_with_env(&vec_s(&["serve", "--host", raw]), none)
                .unwrap_or_else(|e| panic!("expected loopback host {raw:?} to be accepted: {e}"))
            else {
                panic!("expected serve");
            };
            assert_eq!(cfg.host, want, "normalized host for {raw:?}");
        }
        for bad in ["0.0.0.0", "::", "[::]", "192.168.1.5", "example.com", ""] {
            let err = parse_args_with_env(&vec_s(&["serve", "--host", bad]), none).unwrap_err();
            assert!(
                err.to_ascii_lowercase().contains("loopback") || err.contains("needs a value"),
                "unexpected error for {bad:?}: {err}"
            );
        }
    }

    #[test]
    fn serve_parses_project_flag() {
        let none = |_: &str| None;
        let Command::Serve(cfg) =
            parse_args_with_env(&vec_s(&["serve", "--project", "My Project"]), none).unwrap()
        else {
            panic!("expected serve");
        };
        assert_eq!(cfg.project.as_deref(), Some("My Project"));

        let Command::Serve(cfg) = parse_args_with_env(
            &vec_s(&["serve", "--project=019a0000-0000-7000-8000-000000000001"]),
            none,
        )
        .unwrap() else {
            panic!("expected serve");
        };
        assert_eq!(
            cfg.project.as_deref(),
            Some("019a0000-0000-7000-8000-000000000001")
        );

        assert!(parse_args_with_env(&vec_s(&["serve", "--project"]), none).is_err());
        assert!(parse_args_with_env(&vec_s(&["serve", "--project="]), none).is_err());
        assert!(parse_args_with_env(&vec_s(&["serve", "--project", "   "]), none).is_err());
    }

    #[test]
    fn serve_parses_workspace_flag_and_requires_project() {
        let none = |_: &str| None;
        let Command::Serve(cfg) = parse_args_with_env(
            &vec_s(&["serve", "--project", "P", "--workspace", "/repo"]),
            none,
        )
        .unwrap() else {
            panic!("expected serve");
        };
        assert_eq!(cfg.workspace, Some(PathBuf::from("/repo")));
        let err =
            parse_args_with_env(&vec_s(&["serve", "--workspace", "/repo"]), none).unwrap_err();
        assert!(err.contains("--workspace requires --project"), "{err}");
        assert!(
            parse_args_with_env(&vec_s(&["serve", "--project", "P", "--workspace"]), none).is_err()
        );
        assert!(
            parse_args_with_env(&vec_s(&["serve", "--project", "P", "--workspace="]), none)
                .is_err()
        );
    }

    #[test]
    fn serve_falls_back_to_env_then_os_default() {
        let with_env = |k: &str| match k {
            "CBOARD_DATA_DIR" => Some("/env/data".into()),
            _ => None,
        };
        let Command::Serve(cfg) = parse_args_with_env(&vec_s(&["serve"]), with_env).unwrap() else {
            panic!("expected serve");
        };
        assert_eq!(cfg.data_dir, PathBuf::from("/env/data"));
        assert_eq!(cfg.host, DEFAULT_HOST);
        assert_eq!(cfg.port, DEFAULT_PORT);

        let os_env = |k: &str| match k {
            "LOCALAPPDATA" => Some("C:\\Users\\test\\AppData\\Local".into()),
            "XDG_DATA_HOME" => Some("/home/test/.local/share".into()),
            "HOME" => Some("/home/test".into()),
            _ => None,
        };
        let Command::Serve(cfg) = parse_args_with_env(&vec_s(&["serve"]), os_env).unwrap() else {
            panic!("expected serve");
        };
        assert!(cfg.data_dir.ends_with("cboard"));
    }

    #[test]
    fn db_migrate_parses_data_dir() {
        let env = |k: &str| (k == "CBOARD_DATA_DIR").then(|| "/from/env".to_owned());
        assert_eq!(
            parse_args_with_env(&vec_s(&["db", "migrate"]), env).unwrap(),
            Command::DbMigrate(MigrateConfig {
                data_dir: PathBuf::from("/from/env"),
            })
        );
        assert_eq!(
            parse_args_with_env(&vec_s(&["db", "migrate", "--data-dir=/from/flag"]), env).unwrap(),
            Command::DbMigrate(MigrateConfig {
                data_dir: PathBuf::from("/from/flag"),
            })
        );
    }

    #[test]
    fn db_import_parses_file_and_data_dir() {
        let env = |k: &str| (k == "CBOARD_DATA_DIR").then(|| "/from/env".to_owned());
        assert_eq!(
            parse_args_with_env(&vec_s(&["db", "import", "export.json"]), env).unwrap(),
            Command::DbImport(ImportConfig {
                input_path: PathBuf::from("export.json"),
                data_dir: PathBuf::from("/from/env"),
            })
        );
        assert_eq!(
            parse_args_with_env(
                &vec_s(&["db", "import", "--data-dir", "/custom", "export.json"]),
                env
            )
            .unwrap(),
            Command::DbImport(ImportConfig {
                input_path: PathBuf::from("export.json"),
                data_dir: PathBuf::from("/custom"),
            })
        );
        assert!(parse_args_with_env(&vec_s(&["db", "import"]), env).is_err());
    }

    #[test]
    fn sync_subcommands_parse_cleanly() {
        let env = |k: &str| (k == "CBOARD_DATA_DIR").then(|| "/from/env".to_owned());
        assert_eq!(
            parse_args_with_env(
                &vec_s(&[
                    "sync",
                    "share",
                    "proj-1",
                    "--relay",
                    "https://relay.example.com",
                    "--admin-key=secret"
                ]),
                env
            )
            .unwrap(),
            Command::SyncShare(SyncShareConfig {
                project_id: "proj-1".into(),
                relay_url: "https://relay.example.com".into(),
                admin_key: Some("secret".into()),
                data_dir: PathBuf::from("/from/env"),
            })
        );
        assert_eq!(
            parse_args_with_env(
                &vec_s(&[
                    "sync",
                    "join",
                    "cboard://join?relay=http://127.0.0.1:4100&room=r&token=t",
                    "--data-dir=/d"
                ]),
                env
            )
            .unwrap(),
            Command::SyncJoin(SyncJoinConfig {
                invite_uri: "cboard://join?relay=http://127.0.0.1:4100&room=r&token=t".into(),
                data_dir: PathBuf::from("/d"),
            })
        );
        assert_eq!(
            parse_args_with_env(&vec_s(&["sync", "status"]), env).unwrap(),
            Command::SyncStatus(SyncStatusConfig {
                data_dir: PathBuf::from("/from/env"),
            })
        );
        assert!(parse_args_with_env(&vec_s(&["sync", "share", "proj-1"]), env).is_err());
        assert!(parse_args_with_env(&vec_s(&["sync", "join"]), env).is_err());
    }

    #[test]
    fn rejects_bad_port_and_unknown_options() {
        let none = |_: &str| None;
        assert!(parse_args_with_env(&vec_s(&["serve", "--port", "abc"]), none).is_err());
        assert!(parse_args_with_env(&vec_s(&["serve", "--nope"]), none).is_err());
        assert!(parse_args_with_env(&vec_s(&["db", "drop"]), none).is_err());
    }

    #[test]
    fn sync_routes_relay_words_and_code_sync_flags() {
        let env = |_: &str| None;
        let a = |s: &[&str]| s.iter().map(|x| x.to_string()).collect::<Vec<_>>();
        assert_eq!(
            parse_args_with_env(&a(&["sync"]), env).unwrap(),
            Command::Context(ContextCommand::Code, vec![])
        );
        assert_eq!(
            parse_args_with_env(&a(&["sync", "--repo", "x", "--state", "s"]), env).unwrap(),
            Command::Context(ContextCommand::Code, a(&["--repo", "x", "--state", "s"]))
        );
        assert_eq!(
            parse_args_with_env(&a(&["sync", "--help"]), env).unwrap(),
            Command::Context(ContextCommand::Code, a(&["--help"]))
        );
        assert!(matches!(
            parse_args_with_env(&a(&["sync", "share", "p", "--relay", "ws://r"]), env).unwrap(),
            Command::SyncShare(_)
        ));
        assert!(matches!(
            parse_args_with_env(&a(&["sync", "join", "cboard://x"]), env).unwrap(),
            Command::SyncJoin(_)
        ));
        assert!(matches!(
            parse_args_with_env(&a(&["sync", "status"]), env).unwrap(),
            Command::SyncStatus(_)
        ));
        assert_eq!(
            parse_args_with_env(&a(&["docs", "sync", "--repo", "x"]), env).unwrap(),
            Command::Context(ContextCommand::Docs, a(&["--repo", "x"]))
        );
        assert_eq!(
            parse_args_with_env(&a(&["issues", "sync"]), env).unwrap(),
            Command::Context(ContextCommand::Issues, vec![])
        );
        assert!(parse_args_with_env(&a(&["issues"]), env).is_err());
        assert_eq!(
            parse_args_with_env(&a(&["graph", "status"]), env).unwrap(),
            Command::Context(ContextCommand::Graph, a(&["status"]))
        );
        assert_eq!(
            parse_args_with_env(&a(&["clean", "--check", "orphans"]), env).unwrap(),
            Command::Context(ContextCommand::Clean, a(&["--check", "orphans"]))
        );
        assert_eq!(
            parse_args_with_env(&a(&["connect", "--help"]), env).unwrap(),
            Command::Context(ContextCommand::Connect, a(&["--help"]))
        );
        assert_eq!(
            parse_args_with_env(&a(&["check", "--quiet"]), env).unwrap(),
            Command::Context(ContextCommand::Check, a(&["--quiet"]))
        );
    }
}
