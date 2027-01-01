//! connect: files written for a repository. Port of tests/unit/cboard-connect.test.ts (the connect
//! parts) plus the repoId cases of cboard-connect-repoid.test.ts.

mod kit_support;

use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use cboard_context::kit::connect::{
    connect, finish_agents, CmdOut, ConnectDeps, ConnectOptions, ConnectResult, RefWant, ATTR_END,
    ATTR_START, BLOCK_END, BLOCK_START, SKILL_PATH,
};
use kit_support::connect::*;
use kit_support::{mcp_ok, write, Mock, Resp};
use serde_json::{json, Value};

const PROJECT: &str = "11111111-2222-7333-8444-555555555555";
const OTHER_PROJECT: &str = "99999999-2222-7333-8444-555555555555";
const SECRET: &str = "cbp_SECRETSECRETSECRETSECRETSECRETSECRETSECRET1";
const CHECK: &str = "cboard check 2>&1 || true";
const BRIEF: &str = "cboard brief || true";
const IGNORES: &str = ".local/cboard.pat\n.cboard/latest-version.json\n.cboard/brief-cache.json\n";
const URL: &str = "http://127.0.0.1:3847/mcp/p/11111111-2222-7333-8444-555555555555";
const ALL: [&str; 5] = ["gemini", "agy", "codex", "cursor", "vscode"];

fn opts() -> ConnectOptions {
    ConnectOptions {
        project: Some(PROJECT.into()),
        ..Default::default()
    }
}

fn run_with(dir: &Path, mut o: ConnectOptions, d: &ConnectDeps) -> ConnectResult {
    o.repo = Some(dir.to_path_buf());
    connect(&o, d).unwrap()
}

fn run(dir: &Path) -> ConnectResult {
    run_with(dir, opts(), &deps(&[]))
}

fn run_err(dir: &Path, mut o: ConnectOptions) -> String {
    o.repo = Some(dir.to_path_buf());
    connect(&o, &deps(&[]))
        .err()
        .expect("connect should fail")
        .message
}

fn read(dir: &Path, file: &str) -> String {
    std::fs::read_to_string(dir.join(file)).unwrap()
}

fn read_json(dir: &Path, file: &str) -> Value {
    serde_json::from_str(&read(dir, file)).unwrap()
}

fn text(r: &ConnectResult) -> String {
    r.lines.join("\n")
}

fn clients(names: &[&str]) -> ConnectOptions {
    ConnectOptions {
        clients: names.iter().map(|n| n.to_string()).collect(),
        ..opts()
    }
}

fn server(url: &str) -> ConnectOptions {
    ConnectOptions {
        server: Some(url.into()),
        ..opts()
    }
}

fn commands(settings: &Value) -> Vec<String> {
    settings["hooks"]["SessionStart"]
        .as_array()
        .unwrap()
        .iter()
        .flat_map(|g| g["hooks"].as_array().unwrap().iter())
        .map(|h| h["command"].as_str().unwrap().to_string())
        .collect()
}

#[test]
fn connects_a_fresh_repository_with_no_copied_kit() {
    let dir = git_repo();
    let result = run(dir.path());
    assert_eq!(result.code, 0);
    let config = read_json(dir.path(), ".cboard.json");
    assert_eq!(config["server"], "http://127.0.0.1:3847");
    assert_eq!(config["projectId"], PROJECT);
    assert_eq!(config["tokenFile"], ".local/cboard.pat");
    assert_eq!(config["tokenEnv"], "CBOARD_PAT");
    assert!(!dir.path().join(".cboard").exists(), "no JS kit is copied");
    assert_eq!(
        read_json(dir.path(), ".mcp.json"),
        json!({"mcpServers": {"cboard": {
            "type": "http",
            "url": "${CBOARD_GRAPH_URL:-http://127.0.0.1:3847}/mcp",
            "headersHelper": "cboard headers",
            "headers": {"X-Cboard-Project": PROJECT},
        }}})
    );
    let settings = read_json(dir.path(), ".claude/settings.json");
    assert_eq!(settings["enabledMcpjsonServers"], json!(["cboard"]));
    assert_eq!(commands(&settings), [CHECK, BRIEF]);
    assert_eq!(
        settings["hooks"]["SessionStart"][0]["hooks"][0]["timeout"],
        120
    );
    assert_eq!(
        settings["hooks"]["SessionStart"][0]["hooks"][1]["timeout"],
        60
    );
    let agents = read(dir.path(), "AGENTS.md");
    assert!(
        agents.contains(BLOCK_START)
            && agents.contains("query_graph")
            && agents.contains("submit_contribution")
    );
    assert_eq!(read(dir.path(), ".gitignore"), IGNORES);
    assert!(result.changed.contains(&".mcp.json".to_string()));
    for file in snapshot(dir.path()).values() {
        assert!(
            !file.contains("node .cboard"),
            "no file may run the old kit"
        );
    }
}

#[test]
fn hooks_and_helper_run_the_cboard_binary_and_the_sync_command_is_cboard_sync() {
    let dir = git_repo();
    let result = run(dir.path());
    let agents = read(dir.path(), "AGENTS.md");
    assert!(agents.contains("cboard sync") && agents.contains("cboard connect --goal"));
    assert!(!agents.contains("npx") && !text(&result).contains("npx"));
    assert!(text(&result).contains("Sync code nodes:\n  cboard sync"));
    for old in [
        "<cboard-checkout>",
        "tsc -b",
        "CBOARD_PAT=$(cat",
        "--repo .",
        "cboard-context",
    ] {
        assert!(!text(&result).contains(old), "{old}");
    }
    // A reference gets its own helper: cboard headers <name>.
    let with_ref = ConnectOptions {
        references: vec![RefWant {
            name: "docs".into(),
            project_id: OTHER_PROJECT.into(),
            token_file: None,
        }],
        ..opts()
    };
    run_with(dir.path(), with_ref, &deps(&[]));
    let mcp = read_json(dir.path(), ".mcp.json");
    assert_eq!(
        mcp["mcpServers"]["cboard-ref-docs"]["headersHelper"],
        "cboard headers docs"
    );
    assert_eq!(
        mcp["mcpServers"]["cboard"]["headersHelper"],
        "cboard headers"
    );
}

#[test]
fn is_idempotent_and_a_rerun_takes_project_and_server_from_the_config() {
    let dir = git_repo();
    run(dir.path());
    let first = snapshot(dir.path());
    let second = run(dir.path());
    assert!(second.changed.is_empty() && second.code == 0);
    assert_eq!(snapshot(dir.path()), first);
    let bare = run_with(dir.path(), ConnectOptions::default(), &deps(&[]));
    assert!(bare.changed.is_empty());
}

#[test]
fn keeps_other_mcp_servers_keys_and_key_order() {
    let dir = git_repo();
    write(
        dir.path(),
        ".mcp.json",
        r#"{"extra":true,"mcpServers":{"alpha":{"command":"a"},"beta":{"type":"http","url":"https://b"}}}"#,
    );
    run(dir.path());
    let mcp = read_json(dir.path(), ".mcp.json");
    let keys = |v: &Value| v.as_object().unwrap().keys().cloned().collect::<Vec<_>>();
    assert_eq!(keys(&mcp), ["extra", "mcpServers"]);
    assert_eq!(keys(&mcp["mcpServers"]), ["alpha", "beta", "cboard"]);
    assert_eq!(mcp["mcpServers"]["alpha"], json!({"command": "a"}));
    assert_eq!(
        mcp["mcpServers"]["beta"],
        json!({"type": "http", "url": "https://b"})
    );
}

#[test]
fn keeps_user_added_keys_and_edited_url_and_helper_and_reports_them() {
    let dir = git_repo();
    write(
        dir.path(),
        ".mcp.json",
        r#"{"mcpServers":{"cboard":{"type":"http","url":"https://my-proxy.example/mcp","headersHelper":"node my-helper.js","timeout":5}}}"#,
    );
    let result = run(dir.path());
    assert_eq!(
        read_json(dir.path(), ".mcp.json")["mcpServers"]["cboard"],
        json!({"type": "http", "url": "https://my-proxy.example/mcp", "headersHelper": "node my-helper.js", "timeout": 5, "headers": {"X-Cboard-Project": PROJECT}})
    );
    let warnings = result.warnings.join("\n");
    assert!(warnings.contains("kept your edited mcpServers.cboard.url"));
    assert!(warnings.contains("kept your edited mcpServers.cboard.headersHelper"));
    // --server is an explicit request to point the entry at that server.
    run_with(dir.path(), server("https://other.example"), &deps(&[]));
    let entry = read_json(dir.path(), ".mcp.json")["mcpServers"]["cboard"].clone();
    assert_eq!(
        entry["url"],
        "${CBOARD_GRAPH_URL:-https://other.example}/mcp"
    );
    // A hosted server gets no binding header; the one connect wrote for the local server goes.
    assert!(entry.get("headers").is_none(), "{entry}");
    assert_eq!(entry["headersHelper"], "node my-helper.js");
    assert_eq!(entry["timeout"], 5);
}

#[test]
fn rewrites_a_generated_url_when_the_server_changes() {
    let dir = git_repo();
    run(dir.path());
    run_with(dir.path(), server("https://other.example"), &deps(&[]));
    assert_eq!(
        read_json(dir.path(), ".mcp.json")["mcpServers"]["cboard"]["url"],
        "${CBOARD_GRAPH_URL:-https://other.example}/mcp"
    );
    assert_eq!(
        read_json(dir.path(), ".cboard.json")["server"],
        "https://other.example"
    );
}

#[test]
fn merges_settings_unrelated_hooks_and_keys_stay_ours_are_not_duplicated() {
    let dir = git_repo();
    let existing = json!({
        "permissions": {"allow": ["Bash(ls)"]},
        "enabledMcpjsonServers": ["other"],
        "hooks": {
            "SessionStart": [{"hooks": [{"type": "command", "command": "echo hi", "timeout": 5}]}],
            "Stop": [{"hooks": [{"type": "command", "command": "echo bye"}]}],
        },
    });
    write(dir.path(), ".claude/settings.json", &existing.to_string());
    run(dir.path());
    run(dir.path());
    let settings = read_json(dir.path(), ".claude/settings.json");
    assert_eq!(settings["permissions"], existing["permissions"]);
    assert_eq!(settings["hooks"]["Stop"], existing["hooks"]["Stop"]);
    assert_eq!(
        settings["enabledMcpjsonServers"],
        json!(["other", "cboard"])
    );
    assert_eq!(commands(&settings), ["echo hi", CHECK, BRIEF]);
}

#[test]
fn moves_an_old_js_kit_connection_to_the_binary_and_leaves_the_old_files() {
    let dir = git_repo();
    write(dir.path(), ".cboard.json", &json!({"projectId": PROJECT, "references": [{"name": "docs", "projectId": OTHER_PROJECT, "tokenFile": ".cboard/ref-docs.token"}]}).to_string());
    write(dir.path(), ".cboard/headers.js", "// old kit\n");
    write(dir.path(), ".cboard/brief.js", "// old kit\n");
    write(
        dir.path(),
        ".mcp.json",
        r#"{"mcpServers":{"cboard":{"type":"http","url":"${CBOARD_GRAPH_URL:-http://127.0.0.1:3847}/mcp","headersHelper":"node .cboard/headers.js"},"cboard-ref-docs":{"type":"http","url":"${CBOARD_GRAPH_URL:-http://127.0.0.1:3847}/mcp","headersHelper":"node .cboard/headers.js docs"}}}"#,
    );
    write(
        dir.path(),
        ".claude/settings.json",
        r#"{"hooks":{"SessionStart":[{"hooks":[{"type":"command","command":"node .cboard/connect-check.js 2>&1 || true","timeout":120},{"type":"command","command":"node .cboard/brief.js || true","timeout":60}]}]}}"#,
    );
    let result = run(dir.path());
    let mcp = read_json(dir.path(), ".mcp.json");
    assert_eq!(
        mcp["mcpServers"]["cboard"]["headersHelper"],
        "cboard headers"
    );
    assert_eq!(
        mcp["mcpServers"]["cboard-ref-docs"]["headersHelper"],
        "cboard headers docs"
    );
    assert_eq!(
        commands(&read_json(dir.path(), ".claude/settings.json")),
        [CHECK, BRIEF]
    );
    assert_eq!(read(dir.path(), ".cboard/headers.js"), "// old kit\n");
    assert_eq!(read(dir.path(), ".cboard/brief.js"), "// old kit\n");
    let out = text(&result);
    assert!(
        out.contains("old JS kit (headers.js, brief.js)") && out.contains("left in place"),
        "{out}"
    );
    assert!(run(dir.path()).changed.is_empty());
}

#[test]
fn replaces_the_agents_block_instead_of_duplicating_it_and_keeps_the_surrounding_text() {
    let dir = git_repo();
    write(dir.path(), "AGENTS.md", "# Mine\n\nbefore\n");
    run(dir.path());
    write(
        dir.path(),
        "AGENTS.md",
        &format!("{}\nafter text\n", read(dir.path(), "AGENTS.md")),
    );
    let other = ConnectOptions {
        server: Some("https://other.example".into()),
        project: Some(OTHER_PROJECT.into()),
        ..Default::default()
    };
    run_with(dir.path(), other, &deps(&[]));
    let agents = read(dir.path(), "AGENTS.md");
    assert_eq!(agents.matches(BLOCK_START).count(), 1);
    assert_eq!(agents.matches(BLOCK_END).count(), 1);
    assert!(agents.starts_with("# Mine\n\nbefore\n") && agents.ends_with("after text\n"));
    assert!(agents.contains(".cboard.json"));
}

#[test]
fn writes_concise_agents_rules() {
    let dir = git_repo();
    run(dir.path());
    let agents = read(dir.path(), "AGENTS.md");
    for needle in [
        "query_graph",
        "project_context",
        "graph_paths",
        "answers",
        "implements",
        "tests",
        "supports",
        "contradicts",
        "mentions",
        "supersedes",
        "git rev-parse",
        "warnings",
        "graph_guide",
        "graph_health",
        "/mcp__cboard__orient",
        "/mcp__cboard__record",
        "one `claim` per independently useful finding",
        "cboard sync",
    ] {
        assert!(agents.contains(needle), "{needle}");
    }
    assert!(agents.lines().count() < 40);
}

#[test]
fn installs_the_skill_with_a_generated_note_after_the_frontmatter_idempotently() {
    let dir = git_repo();
    assert!(run(dir.path()).changed.contains(&SKILL_PATH.to_string()));
    let skill = read(dir.path(), SKILL_PATH);
    let re = regex::Regex::new(
        r"^---\nname: cboard-graph\ndescription: .+\n---\n<!-- Generated by cboard-connect",
    )
    .unwrap();
    assert!(re.is_match(&skill));
    assert!(skill.contains("graph_health") && skill.contains("submit_contribution"));
    let first = snapshot(dir.path());
    let again = run(dir.path());
    assert!(again.changed.is_empty() && again.warnings.is_empty());
    assert_eq!(snapshot(dir.path()), first);
}

#[test]
fn no_skill_skips_it() {
    let dir = git_repo();
    run_with(
        dir.path(),
        ConnectOptions {
            no_skill: true,
            ..opts()
        },
        &deps(&[]),
    );
    assert!(!dir.path().join(SKILL_PATH).exists());
    let other = git_repo();
    assert!(text(&run(other.path())).contains(SKILL_PATH));
}

#[test]
fn refreshes_an_unmodified_generated_copy_without_a_warning() {
    use sha2::{Digest, Sha256};
    let dir = git_repo();
    run(dir.path());
    let current = read(dir.path(), SKILL_PATH);
    let marker = regex::Regex::new(
        r"(?m)^<!-- Generated by cboard-connect[^\n]*sha256:([0-9a-f]{64}) -->\n",
    )
    .unwrap();
    // An older kit: a valid marker over older content.
    let old_body = marker
        .replace(&current, "")
        .replace("graph_health", "graph_oldname");
    let hash: String = Sha256::digest(old_body.as_bytes())
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    let note = format!("<!-- Generated by cboard-connect — old. cboard-skill-sha256:{hash} -->\n");
    write(
        dir.path(),
        SKILL_PATH,
        &old_body.replacen("\n---\n", &format!("\n---\n{note}"), 1),
    );
    let result = run(dir.path());
    assert_eq!(result.changed, [SKILL_PATH]);
    assert!(result.warnings.is_empty());
    assert_eq!(read(dir.path(), SKILL_PATH), current);
}

#[test]
fn keeps_a_user_modified_skill_and_reports_it() {
    let dir = git_repo();
    run(dir.path());
    write(
        dir.path(),
        SKILL_PATH,
        &format!("{}\nmy own rule\n", read(dir.path(), SKILL_PATH)),
    );
    let result = run(dir.path());
    assert!(!result.changed.contains(&SKILL_PATH.to_string()));
    assert!(result.warnings.join("\n").contains("kept your edited"));
    assert!(read(dir.path(), SKILL_PATH).contains("my own rule"));
    let own = git_repo();
    write(own.path(), SKILL_PATH, "mine\n");
    assert!(run(own.path())
        .warnings
        .join("\n")
        .contains("kept your edited"));
    assert_eq!(read(own.path(), SKILL_PATH), "mine\n");
}

#[test]
fn adds_the_token_path_to_gitignore_once_and_keeps_existing_entries() {
    let dir = git_repo();
    write(dir.path(), ".gitignore", "node_modules/");
    run(dir.path());
    run(dir.path());
    assert_eq!(
        read(dir.path(), ".gitignore"),
        format!("node_modules/\n{IGNORES}")
    );
}

#[test]
fn does_not_touch_gitignore_when_the_token_file_is_already_ignored() {
    let dir = git_repo();
    write(dir.path(), ".gitignore", ".cboard/\n.local/\n");
    run(dir.path());
    assert_eq!(read(dir.path(), ".gitignore"), ".cboard/\n.local/\n");
}

#[test]
fn warns_when_git_tracks_the_token_file_and_fails_with_strict() {
    let dir = git_repo();
    write(dir.path(), ".local/cboard.pat", SECRET);
    git(dir.path(), &["add", "-f", ".local/cboard.pat"]);
    let result = run(dir.path());
    assert_eq!(result.code, 0);
    assert!(result
        .warnings
        .join("\n")
        .contains(".local/cboard.pat is tracked by Git"));
    let strict = run_with(
        dir.path(),
        ConnectOptions {
            strict: true,
            ..opts()
        },
        &deps(&[]),
    );
    assert_eq!(strict.code, 1);
}

#[test]
fn never_prints_or_copies_the_token() {
    let dir = git_repo();
    write(dir.path(), ".local/cboard.pat", SECRET);
    let result = run_with(dir.path(), opts(), &deps(&[("CBOARD_PAT", SECRET)]));
    let mut everything = result.lines.clone();
    everything.extend(result.warnings.clone());
    everything.extend(
        snapshot(dir.path())
            .into_iter()
            .filter(|(p, _)| p != ".local/cboard.pat")
            .map(|(_, c)| c),
    );
    let all = everything.join("\n");
    assert!(!all.contains(SECRET) && !all.contains("SECRETSECRET"));
    assert!(!text(&result).contains("No token yet"));
    std::fs::remove_file(dir.path().join(".local/cboard.pat")).unwrap();
    assert!(!text(&run(dir.path())).contains("Agent tokens"));
    let hosted = ConnectOptions {
        server: Some("https://hosted.example".into()),
        ..opts()
    };
    let none = text(&run_with(dir.path(), hosted, &deps(&[])));
    assert!(none.contains("Agent tokens"));
    assert!(none.contains("members choose graph:read, graph:contribute, graph:context"));
    assert!(none.contains("viewers are read-only (graph:read only)"));
}

#[test]
fn respects_no_hooks_and_no_agents() {
    let dir = git_repo();
    run_with(
        dir.path(),
        ConnectOptions {
            no_hooks: true,
            no_agents: true,
            no_skill: true,
            ..opts()
        },
        &deps(&[]),
    );
    assert!(!dir.path().join(".claude").exists());
    assert!(!dir.path().join("AGENTS.md").exists());
    assert!(dir.path().join(".mcp.json").exists());
}

#[test]
fn fails_clearly_without_a_project_with_a_bad_project_and_on_a_broken_mcp_json() {
    let dir = git_repo();
    assert!(run_err(dir.path(), ConnectOptions::default()).contains("--project <uuid> is required"));
    assert!(run_err(
        dir.path(),
        ConnectOptions {
            project: Some("nope".into()),
            ..Default::default()
        }
    )
    .contains("--project must be a project UUID"));
    assert!(run_err(dir.path(), server("http://example.org")).contains("https"));
    write(dir.path(), ".mcp.json", "{ broken");
    assert!(run_err(dir.path(), opts()).contains("not a valid JSON object"));
    // Nothing was written before the failure was detected.
    assert!(!dir.path().join("AGENTS.md").exists());
    assert!(!dir.path().join(".cboard.json").exists());
}

#[test]
fn rejects_unsafe_token_settings_in_an_existing_config_without_writing_anything() {
    for bad in [
        json!({"tokenFile": "../../.ssh/id_rsa"}),
        json!({"tokenFile": "/etc/passwd"}),
        json!({"tokenFile": 123}),
        json!({"tokenFile": null}),
        json!({"tokenEnv": "AWS_SECRET_ACCESS_KEY"}),
    ] {
        let dir = git_repo();
        let mut config = json!({"projectId": PROJECT});
        config
            .as_object_mut()
            .unwrap()
            .extend(bad.as_object().unwrap().clone());
        write(dir.path(), ".cboard.json", &config.to_string());
        run_err(dir.path(), ConnectOptions::default());
        assert!(
            !dir.path().join(".mcp.json").exists() && !dir.path().join(".cboard").exists(),
            "{bad}"
        );
    }
}

#[test]
fn tells_the_user_to_trust_a_non_default_server_and_not_otherwise() {
    let dir = git_repo();
    let other = run_with(dir.path(), server("https://other.example"), &deps(&[]));
    assert!(text(&other).contains("CBOARD_TRUSTED_SERVERS=https://other.example"));
    assert!(!text(&run(git_repo().path())).contains("CBOARD_TRUSTED_SERVERS"));
}

#[test]
fn keeps_crlf_line_endings_stable_and_unmixed() {
    let dir = git_repo();
    write(dir.path(), "AGENTS.md", "# Mine\r\n\r\ntext\r\n");
    write(dir.path(), ".gitignore", "node_modules/\r\n");
    run(dir.path());
    let lone_lf = regex::Regex::new(r"[^\r]\n").unwrap();
    let agents = read(dir.path(), "AGENTS.md");
    assert!(!lone_lf.is_match(&agents) && agents.contains("cboard sync"));
    assert_eq!(read(dir.path(), ".gitignore"), "node_modules/\r\n.local/cboard.pat\r\n.cboard/latest-version.json\r\n.cboard/brief-cache.json\r\n");
    assert!(run(dir.path()).changed.is_empty());
    run_with(
        dir.path(),
        ConnectOptions {
            project: Some(OTHER_PROJECT.into()),
            ..Default::default()
        },
        &deps(&[]),
    );
    let agents = read(dir.path(), "AGENTS.md");
    assert!(!lone_lf.is_match(&agents));
    assert_eq!(agents.matches(BLOCK_START).count(), 1);
}

#[test]
fn leaves_no_temporary_files_behind() {
    let dir = git_repo();
    run(dir.path());
    run_with(dir.path(), server("https://other.example"), &deps(&[]));
    assert!(snapshot(dir.path()).keys().all(|f| !f.contains(".tmp-")));
}

#[test]
fn works_outside_a_git_repository_as_a_research_folder() {
    let dir = plain_dir();
    let result = run(dir.path());
    assert_eq!(result.code, 0);
    assert_eq!(read(dir.path(), ".gitignore"), IGNORES);
    assert!(text(&result).contains("Research-only mode"));
    assert!(read(dir.path(), "AGENTS.md").contains("research-only folder"));
    assert!(!read(dir.path(), "AGENTS.md").contains("cboard sync\n"));
}

#[test]
fn drops_a_stale_sync_command_and_keeps_a_custom_one() {
    let dir = git_repo();
    run(dir.path());
    assert!(read_json(dir.path(), ".cboard.json")
        .get("syncCommand")
        .is_none());
    for stale in [
        "node <cboard-checkout>/packages/code-context/bin/cboard-context.js",
        "npx @codyn06/cboard@1.2.3",
        "npx @codyn06/cboard",
    ] {
        let mut config = read_json(dir.path(), ".cboard.json");
        config["syncCommand"] = json!(stale);
        write(dir.path(), ".cboard.json", &config.to_string());
        run(dir.path());
        assert!(
            read_json(dir.path(), ".cboard.json")
                .get("syncCommand")
                .is_none(),
            "{stale}"
        );
    }
    let mut config = read_json(dir.path(), ".cboard.json");
    config["syncCommand"] = json!("pnpm dlx @codyn06/cboard");
    write(dir.path(), ".cboard.json", &config.to_string());
    let result = run(dir.path());
    assert_eq!(
        read_json(dir.path(), ".cboard.json")["syncCommand"],
        "pnpm dlx @codyn06/cboard"
    );
    assert!(text(&result).contains("pnpm dlx @codyn06/cboard sync"));
}

#[test]
fn keeps_unknown_config_fields_and_references_can_be_added_and_removed() {
    let dir = git_repo();
    write(
        dir.path(),
        ".cboard.json",
        &json!({"projectId": PROJECT, "releaseBranch": "main", "custom": {"a": 1}}).to_string(),
    );
    let add = ConnectOptions {
        references: vec![RefWant {
            name: "docs".into(),
            project_id: OTHER_PROJECT.into(),
            token_file: None,
        }],
        ..Default::default()
    };
    let result = run_with(dir.path(), add, &deps(&[]));
    let config = read_json(dir.path(), ".cboard.json");
    assert_eq!(config["custom"], json!({"a": 1}));
    assert_eq!(config["releaseBranch"], "main");
    assert_eq!(
        config["references"],
        json!([{"name": "docs", "projectId": OTHER_PROJECT, "tokenFile": ".cboard/ref-docs.token"}])
    );
    assert!(text(&result).contains("Reference docs: no token yet"));
    assert!(read(dir.path(), ".gitignore").contains(".cboard/ref-docs.token"));
    assert_eq!(
        read_json(dir.path(), ".claude/settings.json")["enabledMcpjsonServers"],
        json!(["cboard", "cboard-ref-docs"])
    );
    assert!(read(dir.path(), "AGENTS.md").contains("Reference projects (`docs`) are READ-ONLY"));
    let remove = ConnectOptions {
        remove_references: vec!["docs".into(), "nope".into()],
        ..Default::default()
    };
    let gone = run_with(dir.path(), remove, &deps(&[]));
    assert!(read_json(dir.path(), ".cboard.json")
        .get("references")
        .is_none());
    assert!(read_json(dir.path(), ".mcp.json")["mcpServers"]
        .get("cboard-ref-docs")
        .is_none());
    assert_eq!(
        read_json(dir.path(), ".claude/settings.json")["enabledMcpjsonServers"],
        json!(["cboard"])
    );
    assert!(text(&gone).contains("Reference docs removed"));
    assert!(gone
        .warnings
        .join("\n")
        .contains("no reference named nope to remove"));
    let bad = ConnectOptions {
        references: vec![RefWant {
            name: "Bad Name".into(),
            project_id: OTHER_PROJECT.into(),
            token_file: None,
        }],
        ..Default::default()
    };
    assert!(run_err(dir.path(), bad).contains("a reference needs a name"));
}

#[test]
fn hints_at_client_without_it_and_writes_no_agent_config() {
    let dir = git_repo();
    assert!(text(&run(dir.path())).contains("rerun with --client <gemini|agy|codex|cursor|vscode>"));
    for f in [".gemini", ".codex", ".cursor", ".vscode"] {
        assert!(!dir.path().join(f).exists());
    }
}

#[test]
fn writes_a_marked_gitattributes_block_idempotently_and_leaves_other_lines_alone() {
    let dir = git_repo();
    write(dir.path(), ".gitattributes", "*.png binary\n");
    run(dir.path());
    let text = read(dir.path(), ".gitattributes");
    assert!(
        text.starts_with("*.png binary\n") && text.contains(ATTR_START) && text.contains(ATTR_END)
    );
    for rule in [
        ".cboard/** text eol=lf",
        ".mcp.json text eol=lf",
        ".cboard.json text eol=lf",
        ".claude/skills/cboard-graph/** text eol=lf",
    ] {
        assert!(text.contains(rule));
    }
    assert!(run(dir.path()).changed.is_empty());
    let edited = format!("# top\n{text}*.sh text eol=lf\n");
    write(dir.path(), ".gitattributes", &edited);
    run(dir.path());
    assert_eq!(read(dir.path(), ".gitattributes"), edited);
}

#[test]
fn creates_gitattributes_in_a_fresh_repository_and_keeps_crlf_endings() {
    let dir = git_repo();
    run(dir.path());
    assert!(!read(dir.path(), ".gitattributes").contains('\r'));
    let crlf = git_repo();
    write(crlf.path(), ".gitattributes", "*.png binary\r\n");
    run(crlf.path());
    assert!(!regex::Regex::new(r"[^\r]\n")
        .unwrap()
        .is_match(&read(crlf.path(), ".gitattributes")));
    assert!(run(crlf.path()).changed.is_empty());
}

#[test]
fn suggests_importing_agents_md_when_claude_md_lacks_it_without_editing_the_file() {
    let dir = git_repo();
    write(dir.path(), "CLAUDE.md", "# Mine\n");
    assert!(text(&run(dir.path())).contains("@AGENTS.md"));
    assert_eq!(read(dir.path(), "CLAUDE.md"), "# Mine\n");
    let ok = git_repo();
    write(ok.path(), "CLAUDE.md", "@AGENTS.md\n");
    assert!(!text(&run(ok.path())).contains("CLAUDE.md does not"));
    assert!(!text(&run(git_repo().path())).contains("CLAUDE.md does not"));
}

fn replaced(with_helper: bool) -> tempfile::TempDir {
    let dir = git_repo();
    run(dir.path());
    if with_helper {
        write(dir.path(), "scripts/graph-up.js", "// repo helper\n");
    }
    let mut mcp = read_json(dir.path(), ".mcp.json");
    mcp["mcpServers"]["cboard"]["headersHelper"] = json!("node scripts/graph-up.js --headers");
    write(dir.path(), ".mcp.json", &mcp.to_string());
    write(
        dir.path(),
        ".claude/settings.json",
        &json!({
            "enabledMcpjsonServers": ["cboard"],
            "hooks": {"SessionStart": [{"hooks": [
                {"type": "command", "command": "node scripts/graph-up.js 2>&1 || true"},
                {"type": "command", "command": "node scripts/graph-brief.js || true"},
            ]}]},
        })
        .to_string(),
    );
    dir
}

#[test]
fn a_rerun_leaves_equivalent_hooks_and_the_repos_own_helper_alone() {
    let dir = replaced(true);
    let before = [
        read(dir.path(), ".mcp.json"),
        read(dir.path(), ".claude/settings.json"),
    ];
    let result = run(dir.path());
    assert!(!result.changed.contains(&".mcp.json".to_string()));
    assert!(!result
        .changed
        .contains(&".claude/settings.json".to_string()));
    assert_eq!(
        [
            read(dir.path(), ".mcp.json"),
            read(dir.path(), ".claude/settings.json")
        ],
        before
    );
    assert!(!result.warnings.join("\n").contains("headersHelper"));
}

#[test]
fn still_rewrites_the_old_helper_command_when_scripts_graph_up_is_absent() {
    let dir = replaced(false);
    run(dir.path());
    assert_eq!(
        read_json(dir.path(), ".mcp.json")["mcpServers"]["cboard"]["headersHelper"],
        "cboard headers"
    );
}

// ---- repoId (tests/unit/cboard-connect-repoid.test.ts)

#[test]
fn stores_the_root_commit_as_repo_id_and_keeps_it_on_rerun() {
    let dir = git_repo();
    git(dir.path(), &["commit", "-q", "--allow-empty", "-m", "root"]);
    let root = git(dir.path(), &["rev-list", "--max-parents=0", "HEAD"]);
    run(dir.path());
    assert_eq!(
        read_json(dir.path(), ".cboard.json")["repoId"],
        root.as_str()
    );
    git(dir.path(), &["commit", "-q", "--allow-empty", "-m", "two"]);
    assert!(!run(dir.path())
        .changed
        .contains(&".cboard.json".to_string()));
    assert_eq!(
        read_json(dir.path(), ".cboard.json")["repoId"],
        root.as_str()
    );
}

#[test]
fn omits_repo_id_when_there_are_no_commits() {
    let dir = git_repo();
    run(dir.path());
    assert!(read_json(dir.path(), ".cboard.json")
        .get("repoId")
        .is_none());
}

// ---- --client

#[test]
fn writes_each_agents_config_for_the_per_project_url_with_no_token() {
    let dir = git_repo();
    let home = plain_dir();
    let result = run_with(
        dir.path(),
        clients(&ALL),
        &deps_home(home.path(), &[("CBOARD_PAT", SECRET)]),
    );
    assert_eq!(
        read_json(dir.path(), ".gemini/settings.json"),
        json!({"mcpServers": {"cboard": {"httpUrl": URL, "timeout": 90000}}, "context": {"fileName": ["AGENTS.md", "GEMINI.md"]}})
    );
    assert_eq!(
        read_json(dir.path(), ".cursor/mcp.json"),
        json!({"mcpServers": {"cboard": {"url": URL}}})
    );
    assert_eq!(
        read_json(dir.path(), ".vscode/mcp.json"),
        json!({"servers": {"cboard": {"type": "http", "url": URL}}})
    );
    let toml = read(dir.path(), ".codex/config.toml");
    assert!(
        toml.contains("# cboard:begin")
            && toml.contains(&format!("url = \"{URL}\""))
            && toml.contains("startup_timeout_sec = 90")
    );
    assert!(!toml.contains("bearer_token_env_var"));
    let out = text(&result);
    assert!(
        out.contains("/mcp auth cboard")
            && out.contains("codex mcp login cboard")
            && !out.contains("rerun with --client")
    );
    for content in snapshot(dir.path())
        .values()
        .chain(snapshot(home.path()).values())
    {
        assert!(!content.contains(SECRET));
    }
}

#[test]
fn merges_into_existing_client_files_keeping_other_servers_and_settings() {
    let dir = git_repo();
    write(dir.path(), ".gemini/settings.json", &json!({
        "theme": "x",
        "mcpServers": {"other": {"command": "o"}, "cboard": {"httpUrl": "https://old/mcp", "trust": true}},
        "context": {"fileName": "GEMINI.md"},
    }).to_string());
    write(dir.path(), ".codex/config.toml", "model = \"x\"\n");
    let home = plain_dir();
    let result = run_with(
        dir.path(),
        clients(&["gemini", "codex"]),
        &deps_home(home.path(), &[]),
    );
    let g = read_json(dir.path(), ".gemini/settings.json");
    assert_eq!(g["theme"], "x");
    assert_eq!(g["mcpServers"]["other"], json!({"command": "o"}));
    assert_eq!(
        g["mcpServers"]["cboard"],
        json!({"httpUrl": URL, "trust": true, "timeout": 90000})
    );
    assert_eq!(g["context"]["fileName"], json!(["GEMINI.md", "AGENTS.md"]));
    assert!(result
        .warnings
        .join("\n")
        .contains("replaced mcpServers.cboard.httpUrl"));
    assert!(read(dir.path(), ".codex/config.toml").starts_with("model = \"x\"\n"));
}

#[test]
fn client_registration_is_idempotent() {
    let dir = git_repo();
    let home = plain_dir();
    let d = deps_home(home.path(), &[]);
    run_with(dir.path(), clients(&ALL), &d);
    let before = (snapshot(dir.path()), snapshot(home.path()));
    let again = run_with(dir.path(), clients(&ALL), &d);
    assert!(again.changed.is_empty());
    assert_eq!(again.lines[0], "No files changed.");
    assert_eq!((snapshot(dir.path()), snapshot(home.path())), before);
}

#[test]
fn aborts_with_no_writes_when_a_client_file_is_broken_json() {
    let dir = git_repo();
    write(dir.path(), ".cursor/mcp.json", "{ nope");
    let err = run_err(dir.path(), clients(&["gemini", "cursor"]));
    assert!(err.contains("mcp.json"));
    assert_eq!(
        snapshot(dir.path()).into_iter().collect::<Vec<_>>(),
        [(".cursor/mcp.json".to_string(), "{ nope".to_string())]
    );
}

#[test]
fn codex_flag_is_an_alias_of_client_codex() {
    let (a, b, home) = (git_repo(), git_repo(), plain_dir());
    let d = deps_home(home.path(), &[]);
    run_with(
        a.path(),
        ConnectOptions {
            codex: true,
            ..opts()
        },
        &d,
    );
    run_with(b.path(), clients(&["codex"]), &d);
    assert_eq!(
        read(a.path(), ".codex/config.toml"),
        read(b.path(), ".codex/config.toml")
    );
}

#[test]
fn leaves_codex_config_alone_when_it_already_has_an_unmarked_cboard_table() {
    let dir = git_repo();
    let own = "[mcp_servers.cboard]\nurl = \"https://example.com/mcp\"\n";
    write(dir.path(), ".codex/config.toml", own);
    let home = plain_dir();
    let d = deps_home(home.path(), &[]);
    let result = run_with(dir.path(), clients(&["codex"]), &d);
    assert_eq!(read(dir.path(), ".codex/config.toml"), own);
    assert!(result
        .warnings
        .join("\n")
        .contains("outside the cboard markers"));
    assert!(text(&result).contains("Codex: not registered:"));
    // Our own block on a rerun is not mistaken for a hand-written table.
    let fresh = git_repo();
    run_with(fresh.path(), clients(&["codex"]), &d);
    assert!(!run_with(fresh.path(), clients(&["codex"]), &d)
        .warnings
        .join("\n")
        .contains("outside the cboard markers"));
}

fn agy_config(home: &Path) -> std::path::PathBuf {
    home.join(".gemini").join("config").join("mcp_config.json")
}

#[test]
fn agy_runs_agy_mcp_add_with_the_name_and_url_when_agy_is_on_path() {
    let dir = git_repo();
    let home = plain_dir();
    let (d, calls) = with_runner(deps_home(home.path(), &[]), |c| c == "agy", |_, _| ok(""));
    let result = run_with(dir.path(), clients(&["agy"]), &d);
    assert_eq!(
        *calls.lock().unwrap(),
        vec![vec!["agy", "mcp", "add", "cboard", URL]]
    );
    assert!(!agy_config(home.path()).exists());
    assert!(text(&result).contains("Antigravity: registered, sign in: run agy, open MCP Servers, select cboard, choose Authenticate"));
}

#[test]
fn agy_reports_a_failing_agy_mcp_add_as_not_registered() {
    let home = plain_dir();
    let (d, _) = with_runner(
        deps_home(home.path(), &[]),
        |_| true,
        |_, _| CmdOut {
            status: 3,
            stdout: String::new(),
            stderr: "boom\nmore".into(),
        },
    );
    let result = run_with(git_repo().path(), clients(&["agy"]), &d);
    assert!(text(&result).contains("Antigravity: not registered: agy mcp add cboard failed: boom"));
}

#[test]
fn agy_without_agy_on_path_merges_the_json_config_keeps_others_and_is_idempotent() {
    let (dir, home) = (git_repo(), plain_dir());
    write(
        home.path(),
        ".gemini/config/mcp_config.json",
        &json!({"mcpServers": {"other": {"serverUrl": "https://x/mcp"}}}).to_string(),
    );
    let d = deps_home(home.path(), &[]);
    run_with(dir.path(), clients(&["agy"]), &d);
    let doc: Value =
        serde_json::from_str(&std::fs::read_to_string(agy_config(home.path())).unwrap()).unwrap();
    assert_eq!(
        doc["mcpServers"]["other"],
        json!({"serverUrl": "https://x/mcp"})
    );
    assert_eq!(doc["mcpServers"]["cboard"], json!({"serverUrl": URL}));
    assert!(run_with(dir.path(), clients(&["agy"]), &d)
        .changed
        .is_empty());
}

#[test]
fn agy_names_the_entry_after_the_repo_when_cboard_belongs_to_another_project() {
    let (dir, home) = (git_repo(), plain_dir());
    write(
        home.path(),
        ".gemini/config/mcp_config.json",
        &json!({"mcpServers": {"cboard": {"serverUrl": "https://s/mcp/p/other"}}}).to_string(),
    );
    let result = run_with(dir.path(), clients(&["agy"]), &deps_home(home.path(), &[]));
    let doc: Value =
        serde_json::from_str(&std::fs::read_to_string(agy_config(home.path())).unwrap()).unwrap();
    let name = doc["mcpServers"]
        .as_object()
        .unwrap()
        .keys()
        .find(|n| n.starts_with("cboard-"))
        .unwrap()
        .clone();
    assert!(regex::Regex::new(r"^cboard-[a-z0-9-]+$")
        .unwrap()
        .is_match(&name));
    assert_eq!(
        doc["mcpServers"]["cboard"]["serverUrl"],
        "https://s/mcp/p/other"
    );
    assert_eq!(doc["mcpServers"][&name]["serverUrl"], URL);
    assert!(text(&result).contains(&format!("select {name},")));
}

#[test]
fn agy_aborts_with_no_writes_when_its_json_config_is_broken() {
    let (dir, home) = (git_repo(), plain_dir());
    write(home.path(), ".gemini/config/mcp_config.json", "{ nope");
    let mut o = clients(&["gemini", "agy"]);
    o.repo = Some(dir.path().to_path_buf());
    assert!(connect(&o, &deps_home(home.path(), &[])).is_err());
    assert!(snapshot(dir.path()).is_empty());
    assert_eq!(
        std::fs::read_to_string(agy_config(home.path())).unwrap(),
        "{ nope"
    );
}

#[test]
fn trusts_the_repository_once_in_the_global_codex_config_and_never_touches_other_content() {
    let (dir, home) = (git_repo(), plain_dir());
    let own =
        "model = \"x\"\n[mcp_servers.cboard]\nurl = \"x\"\nbearer_token_env_var = \"CBOARD_PAT\"\n";
    write(home.path(), ".codex/config.toml", own);
    let d = deps_home(home.path(), &[]);
    let result = run_with(dir.path(), clients(&["codex"]), &d);
    let path = home.path().join(".codex").join("config.toml");
    let global = std::fs::read_to_string(&path).unwrap();
    // The old global cboard table (bearer token) is removed; Codex would merge it into the project entry.
    assert!(global.starts_with("model = \"x\"\n"));
    assert!(!global.contains("bearer_token_env_var") && !global.contains("[mcp_servers.cboard]"));
    assert!(global.contains("# cboard:begin trust"));
    assert!(global.contains(&format!(
        "[projects.'{}']\ntrust_level = \"trusted\"",
        dir.path().display()
    )));
    assert!(text(&result).contains("Removed the old global [mcp_servers.cboard]"));
    run_with(dir.path(), clients(&["codex"]), &d);
    assert_eq!(std::fs::read_to_string(&path).unwrap(), global);
}

#[test]
fn removing_the_old_global_codex_table_keeps_the_array_tables_after_it() {
    let (dir, home) = (git_repo(), plain_dir());
    let skills = "[[skills.config]]\npath = \"a\"\n\n[[skills.config]]\npath = \"b\"\n";
    write(
        home.path(),
        ".codex/config.toml",
        &format!("[mcp_servers.cboard]\nurl = \"x\"\nbearer_token_env_var = \"CBOARD_PAT\"\n\n[mcp_servers.cboard.env]\nA = \"1\"\n\n{skills}"),
    );
    run_with(
        dir.path(),
        clients(&["codex"]),
        &deps_home(home.path(), &[]),
    );
    let global = std::fs::read_to_string(home.path().join(".codex/config.toml")).unwrap();
    assert!(global.starts_with(skills), "{global}");
    assert!(!global.contains("mcp_servers.cboard"), "{global}");
}

#[test]
fn creates_the_global_codex_config_when_it_is_missing() {
    let home = plain_dir();
    run_with(
        git_repo().path(),
        clients(&["codex"]),
        &deps_home(home.path(), &[]),
    );
    assert!(
        std::fs::read_to_string(home.path().join(".codex/config.toml"))
            .unwrap()
            .contains("trust_level = \"trusted\"")
    );
}

#[test]
fn does_not_touch_the_global_codex_config_when_the_repo_is_already_trusted() {
    let (dir, home) = (git_repo(), plain_dir());
    let key = serde_json::to_string(&dir.path().to_string_lossy()).unwrap();
    let trusted = format!("[projects.{key}]\ntrust_level = \"trusted\"\n");
    write(home.path(), ".codex/config.toml", &trusted);
    run_with(
        dir.path(),
        clients(&["codex"]),
        &deps_home(home.path(), &[]),
    );
    assert_eq!(
        std::fs::read_to_string(home.path().join(".codex/config.toml")).unwrap(),
        trusted
    );
}

#[test]
fn rejects_an_unknown_client_and_lists_the_valid_ones() {
    let err = run_err(git_repo().path(), clients(&["emacs"]));
    assert!(
        err.contains("emacs") && err.contains("gemini, agy, codex, cursor, vscode"),
        "{err}"
    );
}

// ---- finish_agents

/// A discovery document whose resource ends with the given path.
async fn discovery(path: &'static str) -> Mock {
    Mock::start(move |req| {
        if req
            .path
            .starts_with("/.well-known/oauth-protected-resource/")
        {
            Resp::json(200, json!({"resource": format!("https://x{path}")}))
        } else {
            // A server with sign-in refuses calls without a token.
            Resp::status(401)
        }
    })
    .await
}

async fn good_discovery() -> Mock {
    discovery("/mcp/p/11111111-2222-7333-8444-555555555555").await
}

fn at(server: &Mock, names: &[&str]) -> ConnectOptions {
    ConnectOptions {
        server: Some(server.url.clone()),
        ..clients(names)
    }
}

/// codex mcp list answers with a row for the mock's URL; login flips the auth column.
fn codex_runner(
    base: String,
    signed: Arc<AtomicBool>,
    login_works: bool,
) -> impl Fn(&str, &[String]) -> CmdOut + Send + Sync + 'static {
    move |_, args| match args.get(1).map(String::as_str) {
        Some("login") => {
            if login_works {
                signed.store(true, Ordering::SeqCst);
            }
            ok("")
        }
        Some("list") => {
            let auth = if signed.load(Ordering::SeqCst) {
                "OAuth"
            } else {
                "Not logged in"
            };
            ok(&format!(
                "Name   Url   Status   Auth\ncboard {base}/mcp/p/{PROJECT}  enabled  {auth}\n"
            ))
        }
        _ => ok(""),
    }
}

#[tokio::test]
async fn signs_codex_in_when_a_terminal_is_attached_and_it_is_not_signed_in_yet() {
    let server = good_discovery().await;
    let (dir, home) = (git_repo(), plain_dir());
    let signed = Arc::new(AtomicBool::new(false));
    let (mut d, calls) = with_runner(
        deps_home(home.path(), &[]),
        |_| false,
        codex_runner(server.url.clone(), signed, true),
    );
    d.interactive = Some(true);
    let result = run_with(dir.path(), at(&server, &["codex"]), &d);
    let done = finish_agents(result, &d, false).await;
    let log: Vec<String> = calls
        .lock()
        .unwrap()
        .iter()
        .map(|c| c[1..].join(" "))
        .collect();
    assert!(log.contains(&"mcp login cboard".to_string()), "{log:?}");
    let out = text(&done);
    assert!(
        out.contains("Codex: registered, signed in")
            && out.contains("Server: OAuth sign-in is available"),
        "{out}"
    );
}

#[tokio::test]
async fn only_prints_the_command_without_a_terminal_or_with_no_login() {
    let server = good_discovery().await;
    for (interactive, no_login) in [(false, false), (true, true)] {
        let (dir, home) = (git_repo(), plain_dir());
        let signed = Arc::new(AtomicBool::new(false));
        let (mut d, calls) = with_runner(
            deps_home(home.path(), &[]),
            |_| false,
            codex_runner(server.url.clone(), signed, true),
        );
        d.interactive = Some(interactive);
        let result = run_with(dir.path(), at(&server, &["codex"]), &d);
        let done = finish_agents(result, &d, no_login).await;
        assert!(!calls
            .lock()
            .unwrap()
            .iter()
            .any(|c| c.get(2).map(String::as_str) == Some("login")));
        let out = text(&done);
        assert!(
            out.contains("codex mcp login cboard") && out.contains("Codex: registered, sign in:"),
            "{out}"
        );
    }
}

#[tokio::test]
async fn reports_signed_in_codex_a_codex_without_cboard_and_keeps_the_agent_lines_in_place() {
    let server = good_discovery().await;
    let home = plain_dir();
    let signed = Arc::new(AtomicBool::new(true));
    let (d, _) = with_runner(
        deps_home(home.path(), &[]),
        |_| false,
        codex_runner(server.url.clone(), signed, true),
    );
    let result = run_with(git_repo().path(), at(&server, &["codex"]), &d);
    assert!(text(&finish_agents(result.clone(), &d, false).await)
        .contains("Codex: registered, signed in"));
    // A line added above the agent lines after connect() (the token line) must not shift them.
    let mut shifted = result;
    shifted.lines.insert(0, "Token: using a test token.".into());
    let shown = text(&finish_agents(shifted, &d, false).await);
    assert!(shown.contains("Agents (no token is stored in their config):"));
    assert_eq!(
        shown
            .lines()
            .filter(|l| l.starts_with("Codex: registered"))
            .count(),
        1
    );
    let (missing, _) = with_runner(
        deps_home(home.path(), &[]),
        |_| false,
        |_, _| ok("Name Url\n"),
    );
    let bad = run_with(git_repo().path(), at(&server, &["codex"]), &missing);
    assert!(text(&finish_agents(bad, &missing, false).await)
        .contains("Codex: not registered: codex mcp list does not show cboard"));
}

#[tokio::test]
async fn re_reads_the_written_files_and_checks_the_server_one_line_per_agent() {
    let server = good_discovery().await;
    let (dir, home) = (git_repo(), plain_dir());
    let d = deps_home(home.path(), &[]);
    let o = at(&server, &["gemini", "cursor", "vscode", "agy"]);
    let out = text(&finish_agents(run_with(dir.path(), o.clone(), &d), &d, false).await);
    for line in [
        "Gemini CLI: registered, sign in: in this repo run gemini, then type /mcp auth cboard",
        "Cursor: registered, sign in: open the MCP list and sign in to cboard",
        "VS Code: registered, sign in: open the MCP list and sign in to cboard",
        "Antigravity: registered, sign in: run agy, open MCP Servers, select cboard",
    ] {
        assert!(out.contains(line), "{line}\n{out}");
    }
    // A file changed after connect is caught by the re-read.
    let other = git_repo();
    let result = run_with(other.path(), o, &d);
    write(other.path(), ".cursor/mcp.json", "{}");
    let again = text(&finish_agents(result, &d, false).await);
    assert!(
        again.contains("Cursor: not registered: .cursor/mcp.json does not point cboard at"),
        "{again}"
    );
}

#[tokio::test]
async fn says_so_when_the_oauth_discovery_document_is_missing_or_the_server_is_unreachable() {
    let wrong = discovery("/mcp/p/other").await;
    let home = plain_dir();
    let d = deps_home(home.path(), &[]);
    let result = run_with(git_repo().path(), at(&wrong, &["cursor"]), &d);
    assert!(
        text(&finish_agents(result, &d, false).await).contains("Server: no OAuth sign-in found")
    );
    let down = ConnectOptions {
        server: Some("https://down.invalid".into()),
        ..clients(&["cursor"])
    };
    let result = run_with(git_repo().path(), down, &d);
    let out = text(&finish_agents(result, &d, false).await);
    assert!(
        out.contains("Server: could not check OAuth sign-in ("),
        "{out}"
    );
}

/// The desktop app and `cboard serve`: no token, no OAuth. `whoami` fails while no project is open.
#[tokio::test]
async fn a_local_server_without_sign_in_registers_agents_and_never_starts_a_login() {
    for project_open in [false, true] {
        let server = Mock::start(move |req| match req.path.as_str() {
            "/mcp" if project_open => mcp_ok(&json!({})),
            "/mcp" => Resp::status(500),
            _ => Resp::status(404),
        })
        .await;
        let (dir, home) = (git_repo(), plain_dir());
        let (mut d, calls) = with_runner(
            deps_home(home.path(), &[]),
            |_| false,
            codex_runner(server.url.clone(), Arc::new(AtomicBool::new(false)), false),
        );
        d.interactive = Some(true);
        let result = run_with(dir.path(), at(&server, &["codex", "cursor"]), &d);
        let out = text(&finish_agents(result.clone(), &d, false).await);
        assert!(
            out.contains("Codex: registered\n")
                && out.contains("Cursor: registered\n")
                && out.contains("Server: local, no sign-in needed."),
            "{out}"
        );
        // The same when it is not running, with a hint to start it.
        drop(server);
        let down = text(&finish_agents(result, &d, false).await);
        assert!(
            down.contains("Codex: registered\n") && down.contains("Start cboard"),
            "{down}"
        );
        for shown in [out, down] {
            assert!(!shown.contains("sign in"), "{shown}");
        }
        assert!(!calls
            .lock()
            .unwrap()
            .iter()
            .any(|c| c.get(2).map(String::as_str) == Some("login")));
    }
}

#[tokio::test]
async fn leaves_a_result_without_agents_untouched() {
    let d = deps(&[]);
    let result = run(git_repo().path());
    let before = result.lines.clone();
    assert_eq!(finish_agents(result, &d, false).await.lines, before);
}

#[test]
fn the_shipped_skill_and_agents_block_point_at_the_binary_not_npm() {
    let dir = git_repo();
    run(dir.path());
    for (name, text) in [
        ("SKILL.md", read(dir.path(), SKILL_PATH)),
        ("AGENTS.md", read(dir.path(), "AGENTS.md")),
        ("embedded skill", cboard_context::kit::SKILL_MD.to_string()),
    ] {
        for banned in ["npx", "npmjs", "@codyn06/cboard connect"] {
            assert!(!text.contains(banned), "{name} still mentions {banned}");
        }
    }
    assert!(cboard_context::kit::SKILL_MD.contains("`cboard connect --goal"));
}

#[test]
fn binds_the_local_entry_to_the_project_and_keeps_edited_headers() {
    let dir = git_repo();
    write(
        dir.path(),
        ".mcp.json",
        r#"{"mcpServers":{"cboard":{"type":"http","url":"${CBOARD_GRAPH_URL:-http://127.0.0.1:3847}/mcp","headers":{"X-Custom":"1"}}}}"#,
    );
    let result = run(dir.path());
    let entry = read_json(dir.path(), ".mcp.json")["mcpServers"]["cboard"].clone();
    assert_eq!(entry["headers"], json!({"X-Custom": "1"}));
    assert!(result
        .warnings
        .join("\n")
        .contains("kept your edited mcpServers.cboard.headers"));

    // An earlier binding (our header alone) is replaced, lowercase.
    write(
        dir.path(),
        ".mcp.json",
        r#"{"mcpServers":{"cboard":{"type":"http","url":"${CBOARD_GRAPH_URL:-http://127.0.0.1:3847}/mcp","headers":{"X-Cboard-Project":"019a4000-0000-7000-8000-000000000099"}}}}"#,
    );
    run(dir.path());
    let entry = read_json(dir.path(), ".mcp.json")["mcpServers"]["cboard"].clone();
    assert_eq!(entry["headers"], json!({"X-Cboard-Project": PROJECT}));
}
