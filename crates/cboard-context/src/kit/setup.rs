//! `cboard setup` (once per machine): registers `cboard mcp` as a global stdio MCP server, installs
//! the `cboard-graph` skill and adds one SessionStart hook that runs `cboard brief`, for each agent
//! found on the machine (Claude Code, Antigravity, Codex). Claude Desktop gets the MCP server only.
//! Every edit is a merge that keeps the other keys of the file, reruns change nothing, and
//! `--dry-run` shows the plan without writing.
//! Files are written as UTF-8 without a byte order mark.

use std::path::{Path, PathBuf};

use serde_json::{json, Map, Value};

use super::connect::{find_block, with_block, CODEX_END, CODEX_START};
use super::json_edit::{push_element, set_member};
use super::SKILL_MD;

pub const SETUP_HELP: &str = "Usage: cboard setup [--dry-run] [--home <dir>]

Once per machine: for each agent found (Claude Code ~/.claude, Antigravity ~/.gemini, Codex ~/.codex) it
  - registers the stdio MCP server \"cboard\" (`cboard mcp`): ~/.claude.json, ~/.gemini/config/mcp_config.json,
    ~/.codex/config.toml (a # cboard:begin / # cboard:end block),
  - installs the cboard-graph skill: ~/.claude/skills and ~/.agents/skills,
  - adds one SessionStart hook running `cboard brief` (Claude Code: ~/.claude/settings.json, Antigravity:
    ~/.gemini/config/hooks.json). Codex hooks are not touched.
Claude Desktop (when its config folder exists) gets the MCP server only, in claude_desktop_config.json,
with the full path of this `cboard` executable. It has no repository folder, so it uses the project open in
the cboard app, which must be running. Restart Claude Desktop after setup.
Everything else in those files is kept and a rerun changes nothing. --dry-run prints the plan only; back up
the files first if you want a copy. Repositories are bound separately, by `cboard init`.";

const MCP_COMMAND: &str = "cboard";
const MCP_ARGS: [&str; 1] = ["mcp"];
const BRIEF_CLAUDE: &str = "cboard brief --format claude";
const BRIEF_PLAIN: &str = "cboard brief --format plain";
const BRIEF_TIMEOUT: u64 = 60;
const SKILL_REL: [&str; 2] = ["cboard-graph", "SKILL.md"];

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SetupOptions {
    pub home: PathBuf,
    pub dry_run: bool,
    /// The running `cboard` executable, written where a bare `cboard` may not be found.
    pub exe: PathBuf,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Action {
    Create,
    Update,
    Unchanged,
}

/// One file setup writes (or would write).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Change {
    pub path: PathBuf,
    pub action: Action,
    pub note: String,
    after: String,
}

fn read_text(path: &Path) -> Result<Option<String>, String> {
    match std::fs::read(path) {
        Ok(bytes) => {
            let text = String::from_utf8(bytes).map_err(|_| {
                format!(
                    "{} is not UTF-8; fix it and rerun (nothing written)",
                    path.display()
                )
            })?;
            Ok(Some(
                text.strip_prefix('\u{feff}').unwrap_or(&text).to_string(),
            ))
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(format!("cannot read {}: {e}", path.display())),
    }
}

fn read_json(path: &Path) -> Result<(Option<String>, Map<String, Value>), String> {
    let Some(text) = read_text(path)? else {
        return Ok((None, Map::new()));
    };
    match serde_json::from_str::<Value>(&text) {
        Ok(Value::Object(map)) => Ok((Some(text), map)),
        _ if text.trim().is_empty() => Ok((Some(text), Map::new())),
        _ => Err(format!(
            "{} is not a valid JSON object; fix it and rerun (nothing written)",
            path.display()
        )),
    }
}

fn json_text(map: &Map<String, Value>) -> String {
    format!(
        "{}\n",
        serde_json::to_string_pretty(map).unwrap_or_default()
    )
}

fn change(path: PathBuf, before: Option<String>, after: String, note: &str) -> Change {
    let action = match &before {
        None => Action::Create,
        Some(b) if *b == after => Action::Unchanged,
        Some(_) => Action::Update,
    };
    Change {
        path,
        action,
        note: note.to_string(),
        after,
    }
}

/// The text to write: the existing file with `edit` applied (every other byte kept), or, when the
/// file is new or empty, `fresh` as a whole document.
fn edited(
    before: &Option<String>,
    fresh: &Map<String, Value>,
    edit: impl FnOnce(&str) -> Option<String>,
) -> String {
    before
        .as_deref()
        .filter(|t| !t.trim().is_empty())
        .and_then(edit)
        .unwrap_or_else(|| json_text(fresh))
}

/// The config folders of the Claude Desktop installs under `home`.
fn claude_desktop_dirs(home: &Path) -> Vec<PathBuf> {
    let parts: &[&str] = if cfg!(windows) {
        &["AppData", "Roaming", "Claude"]
    } else if cfg!(target_os = "macos") {
        &["Library", "Application Support", "Claude"]
    } else {
        &[".config", "Claude"]
    };
    let mut dirs = vec![parts
        .iter()
        .fold(home.to_path_buf(), |p, part| p.join(part))];
    if cfg!(windows) {
        // Windows gives the packaged (MSIX) app its own copy of `AppData/Roaming`.
        let packages = home.join("AppData").join("Local").join("Packages");
        let mut packaged: Vec<PathBuf> = std::fs::read_dir(packages)
            .into_iter()
            .flatten()
            .flatten()
            .filter(|e| e.file_name().to_string_lossy().starts_with("Claude_"))
            .map(|e| e.path().join("LocalCache").join("Roaming").join("Claude"))
            .collect();
        packaged.sort();
        dirs.extend(packaged);
    }
    dirs.retain(|d| d.is_dir());
    dirs
}

/// `mcpServers.cboard` of a JSON config set to the stdio entry that runs `command`.
fn plan_stdio_entry(path: PathBuf, command: &str) -> Result<Change, String> {
    let (before, mut doc) = read_json(&path)?;
    let desired = json!({"command": command, "args": MCP_ARGS});
    let note = "MCP server cboard (stdio: cboard mcp)";
    if doc.get("mcpServers").and_then(|s| s.get("cboard")) == Some(&desired) {
        return Ok(change(
            path,
            before.clone(),
            before.unwrap_or_default(),
            note,
        ));
    }
    if !doc.get("mcpServers").is_some_and(Value::is_object) {
        doc.insert("mcpServers".into(), json!({}));
    }
    if let Some(servers) = doc.get_mut("mcpServers").and_then(Value::as_object_mut) {
        servers.insert("cboard".into(), desired.clone());
    }
    let after = edited(&before, &doc, |t| {
        set_member(t, &["mcpServers", "cboard"], &desired)
    });
    Ok(change(path, before, after, note))
}

fn is_brief_command(command: &str) -> bool {
    command.split_whitespace().take(2).collect::<Vec<_>>() == ["cboard", "brief"]
}

/// The hook objects that run `cboard brief` anywhere in `groups`, as mutable references: both
/// Claude Code's `{matcher?, hooks: [..]}` groups and Antigravity's flat hook lists.
fn brief_hooks(groups: &mut [Value]) -> Vec<&mut Value> {
    let mut found = Vec::new();
    for group in groups {
        let nested = group.get("hooks").is_some_and(Value::is_array);
        let candidates: Vec<&mut Value> = if nested {
            group["hooks"]
                .as_array_mut()
                .into_iter()
                .flatten()
                .collect()
        } else {
            vec![group]
        };
        for hook in candidates {
            if hook["command"].as_str().is_some_and(is_brief_command) {
                found.push(hook);
            }
        }
    }
    found
}

/// Makes `groups` hold exactly one `cboard brief` hook running `command`. Returns the group it
/// appended (built by `add`) when there was none; other hooks stay as they are.
fn merge_brief_hook(
    groups: &mut Vec<Value>,
    command: &str,
    add: impl FnOnce() -> Value,
) -> Option<Value> {
    let mut seen = false;
    let mut duplicates = false;
    for hook in brief_hooks(groups) {
        if seen {
            // A second cboard brief hook would print the brief twice: mark it for removal.
            hook["command"] = Value::Null;
            duplicates = true;
        } else {
            hook["command"] = json!(command);
            seen = true;
        }
    }
    if duplicates {
        for group in groups.iter_mut() {
            if let Some(hooks) = group.get_mut("hooks").and_then(Value::as_array_mut) {
                hooks.retain(|h| !h["command"].is_null());
            }
        }
        groups.retain(|g| {
            !(g.get("hooks")
                .and_then(Value::as_array)
                .is_some_and(Vec::is_empty)
                || g.get("command").is_some_and(Value::is_null))
        });
    }
    if seen {
        return None;
    }
    let group = add();
    groups.push(group.clone());
    Some(group)
}

fn hook_object(command: &str) -> Value {
    json!({"type": "command", "command": command, "timeout": BRIEF_TIMEOUT})
}

/// Claude Code: one `cboard brief --format claude` hook in `hooks.SessionStart` of settings.json.
fn plan_claude_settings(path: PathBuf) -> Result<Change, String> {
    let (before, mut doc) = read_json(&path)?;
    let note = "SessionStart hook: cboard brief --format claude";
    let current = doc
        .get("hooks")
        .and_then(|h| h.get("SessionStart"))
        .cloned();
    let had_array = current.as_ref().is_some_and(Value::is_array);
    let mut groups = current
        .clone()
        .and_then(|v| v.as_array().cloned())
        .unwrap_or_default();
    let appended = merge_brief_hook(
        &mut groups,
        BRIEF_CLAUDE,
        || json!({"hooks": [hook_object(BRIEF_CLAUDE)]}),
    );
    let merged = Value::Array(groups);
    if current.as_ref() == Some(&merged) {
        return Ok(change(
            path,
            before.clone(),
            before.unwrap_or_default(),
            note,
        ));
    }
    if !doc.get("hooks").is_some_and(Value::is_object) {
        doc.insert("hooks".into(), json!({}));
    }
    doc["hooks"]["SessionStart"] = merged.clone();
    let after = edited(&before, &doc, |t| match (&appended, had_array) {
        (Some(group), true) => push_element(t, &["hooks", "SessionStart"], group),
        _ => set_member(t, &["hooks", "SessionStart"], &merged),
    });
    Ok(change(path, before, after, note))
}

/// Antigravity: a `cboard` group of hooks.json (the file is a table of named groups, each a table
/// of events); other groups are kept as they are.
fn plan_agy_hooks(path: PathBuf) -> Result<Change, String> {
    let (before, mut doc) = read_json(&path)?;
    let note = "SessionStart hook: cboard brief --format plain";
    let hook = hook_object(BRIEF_PLAIN);
    // A brief hook that already lives in some group is updated in place.
    let owner = doc
        .iter()
        .find(|(_, group)| {
            group
                .get("SessionStart")
                .and_then(Value::as_array)
                .is_some_and(|list| !brief_hooks(&mut list.clone()).is_empty())
        })
        .map(|(name, _)| name.clone());
    let (after, new_doc) = if let Some(name) = owner {
        let list = doc[&name]["SessionStart"]
            .as_array_mut()
            .expect("found above");
        let old = Value::Array(list.clone());
        merge_brief_hook(list, BRIEF_PLAIN, || Value::Null);
        let merged = Value::Array(list.clone());
        if old == merged {
            return Ok(change(
                path,
                before.clone(),
                before.unwrap_or_default(),
                note,
            ));
        }
        (
            edited(&before, &doc, |t| {
                set_member(t, &[name.as_str(), "SessionStart"], &merged)
            }),
            doc,
        )
    } else {
        let own_list = doc
            .get("cboard")
            .and_then(|g| g.get("SessionStart"))
            .is_some_and(Value::is_array);
        let own = doc.entry("cboard").or_insert_with(|| json!({}));
        if !own.is_object() {
            *own = json!({});
        }
        match own["SessionStart"].as_array_mut().filter(|_| own_list) {
            Some(list) => list.push(hook.clone()),
            None => own["SessionStart"] = json!([hook.clone()]),
        }
        let merged = own["SessionStart"].clone();
        (
            edited(&before, &doc, |t| {
                if own_list {
                    push_element(t, &["cboard", "SessionStart"], &hook)
                } else {
                    set_member(t, &["cboard", "SessionStart"], &merged)
                }
            }),
            doc,
        )
    };
    let _ = new_doc;
    Ok(change(path, before, after, note))
}

/// The table names a TOML header line opens (`[a.b]` and `[[a.b]]`), without quotes or spaces.
fn toml_header(line: &str) -> Option<String> {
    let t = line.trim();
    let inner = t
        .strip_prefix("[[")
        .and_then(|r| r.split("]]").next())
        .or_else(|| t.strip_prefix('[').and_then(|r| r.split(']').next()))?;
    Some(
        inner
            .chars()
            .filter(|c| !matches!(c, '"' | '\'' | ' ' | '\t'))
            .collect(),
    )
}

/// `text` without any `[mcp_servers.cboard]` table (and its sub-tables): a second one would make the
/// file invalid TOML next to ours. Any other table header or `# cboard:` marker line ends the table.
pub(super) fn strip_cboard_tables(text: &str) -> String {
    let mut out = String::new();
    let mut skipping = false;
    for line in text.split_inclusive('\n') {
        if let Some(name) = toml_header(line) {
            skipping = name == "mcp_servers.cboard" || name.starts_with("mcp_servers.cboard.");
        } else if line.starts_with("# cboard:") {
            skipping = false;
        }
        if !skipping {
            out.push_str(line);
        }
    }
    out
}

fn plan_codex_config(path: PathBuf) -> Result<Change, String> {
    let before = read_text(&path)?;
    let current = before.clone().unwrap_or_default();
    // Keep our own block where it is; strip any hand-written cboard table around it.
    let cleaned = match find_block(&current, CODEX_START, CODEX_END) {
        Some(own) => format!(
            "{}{}{}",
            strip_cboard_tables(&current[..own.start]),
            &current[own.clone()],
            strip_cboard_tables(&current[own.end..])
        ),
        None => strip_cboard_tables(&current),
    };
    let lines = [
        "[mcp_servers.cboard]".to_string(),
        format!("command = \"{MCP_COMMAND}\""),
        format!(
            "args = [{}]",
            MCP_ARGS.map(|a| format!("\"{a}\"")).join(", ")
        ),
    ];
    let after = with_block(&cleaned, CODEX_START, CODEX_END, &lines);
    Ok(change(
        path,
        before,
        after,
        "MCP server cboard (stdio: cboard mcp)",
    ))
}

fn plan_skill(dir: PathBuf) -> Result<Change, String> {
    let path = SKILL_REL.iter().fold(dir, |p, part| p.join(part));
    let before = read_text(&path)?;
    Ok(change(
        path,
        before,
        SKILL_MD.to_string(),
        "cboard-graph skill",
    ))
}

/// What setup would do for `home`, in the order it writes.
pub fn plan(home: &Path, exe: &Path) -> Result<(Vec<&'static str>, Vec<Change>), String> {
    let claude = home.join(".claude").is_dir() || home.join(".claude.json").is_file();
    let agy = home.join(".gemini").is_dir();
    let codex = home.join(".codex").is_dir();
    let mut found = Vec::new();
    let mut changes = Vec::new();
    if claude {
        found.push("Claude Code");
        changes.push(plan_stdio_entry(home.join(".claude.json"), MCP_COMMAND)?);
        changes.push(plan_skill(home.join(".claude").join("skills"))?);
        changes.push(plan_claude_settings(
            home.join(".claude").join("settings.json"),
        )?);
    }
    if agy {
        found.push("Antigravity");
        let config = home.join(".gemini").join("config");
        changes.push(plan_stdio_entry(
            config.join("mcp_config.json"),
            MCP_COMMAND,
        )?);
        changes.push(plan_agy_hooks(config.join("hooks.json"))?);
    }
    if codex {
        found.push("Codex");
        changes.push(plan_codex_config(home.join(".codex").join("config.toml"))?);
    }
    if agy || codex {
        changes.push(plan_skill(home.join(".agents").join("skills"))?);
    }
    let desktops = claude_desktop_dirs(home);
    if !desktops.is_empty() {
        found.push("Claude Desktop");
    }
    for desktop in desktops {
        // Desktop apps often start without the shell's PATH.
        changes.push(plan_stdio_entry(
            desktop.join("claude_desktop_config.json"),
            &exe.to_string_lossy(),
        )?);
    }
    Ok((found, changes))
}

fn write_atomic(path: &Path, text: &str) -> Result<(), String> {
    let fail = |e: std::io::Error| format!("cannot write {}: {e}", path.display());
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(fail)?;
    }
    let mut tmp = path.as_os_str().to_owned();
    tmp.push(".cboard-tmp");
    let tmp = PathBuf::from(tmp);
    std::fs::write(&tmp, text.as_bytes()).map_err(fail)?;
    std::fs::rename(&tmp, path).map_err(|e| {
        let _ = std::fs::remove_file(&tmp);
        fail(e)
    })
}

/// Plans, then (unless `dry_run`) writes every change that differs from what is on disk. A file that
/// cannot be read or parsed stops the run before anything is written.
pub fn run_setup_in(options: &SetupOptions) -> Result<(Vec<&'static str>, Vec<Change>), String> {
    let (found, changes) = plan(&options.home, &options.exe)?;
    if !options.dry_run {
        for c in changes.iter().filter(|c| c.action != Action::Unchanged) {
            write_atomic(&c.path, &c.after)?;
        }
    }
    Ok((found, changes))
}

fn describe(c: &Change, dry_run: bool) -> String {
    let verb = match (c.action, dry_run) {
        (Action::Unchanged, _) => "unchanged",
        (Action::Create, true) => "would create",
        (Action::Update, true) => "would update",
        (Action::Create, false) => "created",
        (Action::Update, false) => "updated",
    };
    format!("{verb:<12} {}  ({})", c.path.display(), c.note)
}

/// `cboard setup [--dry-run] [--home DIR]`.
pub async fn run_setup(argv: &[String]) -> i32 {
    let mut dry_run = false;
    let mut home: Option<PathBuf> = None;
    let mut i = 0;
    while i < argv.len() {
        match argv[i].as_str() {
            "--dry-run" => dry_run = true,
            "--home" => {
                i += 1;
                match argv.get(i) {
                    Some(h) if !h.is_empty() => home = Some(PathBuf::from(h)),
                    _ => {
                        eprintln!("cboard setup: --home needs a directory");
                        return 2;
                    }
                }
            }
            "-h" | "--help" => {
                println!("{SETUP_HELP}");
                return 0;
            }
            other => {
                eprintln!("cboard setup: unknown option {other}\n{SETUP_HELP}");
                return 2;
            }
        }
        i += 1;
    }
    let home = home.or_else(|| {
        super::config::process_env("USERPROFILE")
            .or_else(|| super::config::process_env("HOME"))
            .filter(|h| !h.is_empty())
            .map(PathBuf::from)
    });
    let Some(home) = home else {
        eprintln!("cboard setup: no home directory (set USERPROFILE or HOME, or pass --home)");
        return 2;
    };
    let exe = std::env::current_exe().unwrap_or_else(|_| PathBuf::from(MCP_COMMAND));
    match run_setup_in(&SetupOptions { home, dry_run, exe }) {
        Err(e) => {
            eprintln!("cboard setup: {e}");
            1
        }
        Ok((found, changes)) => {
            if found.is_empty() {
                println!("cboard setup: no agent found (looked for ~/.claude, ~/.gemini, ~/.codex and the Claude Desktop config folder); nothing to do");
                return 0;
            }
            println!("agents found: {}", found.join(", "));
            for c in &changes {
                println!("{}", describe(c, dry_run));
            }
            if dry_run {
                println!("dry run: nothing written");
            } else if changes.iter().any(|c| {
                c.action != Action::Unchanged && c.path.ends_with("claude_desktop_config.json")
            }) {
                println!("restart Claude Desktop to load cboard");
            }
            0
        }
    }
}
