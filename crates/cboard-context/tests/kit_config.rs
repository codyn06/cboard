//! Port of the config, headers and graph-target cases of tests/unit/cboard-kit.test.ts,
//! cboard-kit-drift.test.ts (pin), cboard-references.test.ts (headers) and graph-target.test.ts.

mod kit_support;

use cboard_context::kit::config::{
    find_root, graph_target, is_git_repo, pin_sync_command, read_token, resolve_config, token_fix,
    DEFAULT_SERVER,
};
use cboard_context::kit::headers::headers_result;
use kit_support::{env, folder, repo, write, PROJECT};
use serde_json::{json, Value};

const HOSTED: &str = "https://cboard.example.com";

fn base() -> Value {
    json!({"server": DEFAULT_SERVER, "projectId": PROJECT})
}

const TRUST: (&str, &str) = ("CBOARD_TRUSTED_SERVERS", HOSTED);

fn hosted() -> Value {
    json!({"server": HOSTED, "projectId": PROJECT})
}

fn with(mut v: Value, key: &str, value: Value) -> Value {
    v[key] = value;
    v
}

fn err(config: Option<Value>, pairs: &[(&str, &str)]) -> String {
    let dir = repo(config);
    resolve_config(&env(pairs), dir.path(), false)
        .unwrap_err()
        .to_string()
}

#[test]
fn reads_server_project_and_token_location_from_the_file() {
    let dir = repo(Some(json!({
        "server": HOSTED, "projectId": PROJECT, "tokenFile": ".cboard/token", "tokenEnv": "CBOARD_MY_PAT"
    })));
    let c = resolve_config(
        &env(&[("CBOARD_TRUSTED_SERVERS", HOSTED)]),
        dir.path(),
        false,
    )
    .unwrap();
    assert!(c.configured && c.hosted);
    assert_eq!(c.api, HOSTED);
    assert_eq!(c.project_id.as_deref(), Some(PROJECT));
    assert_eq!(c.token_env, "CBOARD_MY_PAT");
    assert_eq!(c.token_file, dir.path().join(".cboard").join("token"));
    assert_eq!((c.release_branch, c.status_node_file), (None, None));

    let local = repo(Some(with(base(), "tokenEnv", json!("CBOARD_MY_PAT"))));
    let c = resolve_config(&env(&[]), local.path(), false).unwrap();
    assert!(c.configured && !c.hosted);
    assert_eq!(c.api, DEFAULT_SERVER);
    assert_eq!(c.token_file, local.path().join(".local").join("cboard.pat"));
}

#[test]
fn defaults_the_sync_command_and_ignores_a_stale_checkout_command() {
    let sync = |cmd: Option<&str>| {
        let config = cmd.map_or(base(), |c| with(base(), "syncCommand", json!(c)));
        resolve_config(&env(&[]), repo(Some(config)).path(), false)
            .unwrap()
            .sync_command
    };
    assert_eq!(sync(None), "cboard");
    assert_eq!(
        sync(Some("node <cboard-checkout>/x/cboard-context.js")),
        "cboard"
    );
    assert_eq!(sync(Some("npx @codyn06/cboard@1.2.3")), "cboard");
    assert_eq!(sync(Some("cboard")), "cboard");
}

#[test]
fn applies_optional_cboard_only_keys() {
    let dir = repo(Some(with(
        with(base(), "releaseBranch", json!("production")),
        "statusNodeFile",
        json!(".local/node"),
    )));
    let c = resolve_config(&env(&[]), dir.path(), false).unwrap();
    assert_eq!(c.release_branch.as_deref(), Some("production"));
    assert_eq!(
        c.status_node_file,
        Some(dir.path().join(".local").join("node"))
    );
}

#[test]
fn the_environment_overrides_server_and_project_and_selects_local_mode() {
    let dir = repo(Some(base()));
    let c = resolve_config(
        &env(&[
            ("CBOARD_GRAPH_URL", "https://elsewhere.example/"),
            ("CBOARD_PROJECT_ID", "p2"),
        ]),
        dir.path(),
        false,
    )
    .unwrap();
    assert_eq!(
        (c.api.as_str(), c.project_id.as_deref(), c.hosted),
        ("https://elsewhere.example", Some("p2"), true)
    );
    let c = resolve_config(
        &env(&[
            ("CBOARD_GRAPH_URL", "http://localhost:5394"),
            ("CBOARD_API_PORT", "6000"),
        ]),
        dir.path(),
        false,
    )
    .unwrap();
    assert!(!c.hosted);
    // CBOARD_API_PORT (the retired Node dev API) no longer redirects a local graph.
    assert_eq!(c.api, "http://localhost:5394");
    assert_eq!(c.token_file, dir.path().join(".local").join("cboard.pat"));
    let e = resolve_config(
        &env(&[("CBOARD_GRAPH_URL", "http://cboard.example.org")]),
        dir.path(),
        false,
    )
    .unwrap_err();
    assert!(e.to_string().contains("https"));
}

#[test]
fn falls_back_to_the_default_without_a_file_and_can_require_one() {
    let dir = repo(None);
    let c = resolve_config(&env(&[]), dir.path(), false).unwrap();
    assert!(!c.configured);
    assert_eq!(c.api, DEFAULT_SERVER);
    let e = resolve_config(&env(&[]), dir.path(), true)
        .unwrap_err()
        .to_string();
    assert!(e.contains("cboard connect"), "{e}");
}

#[test]
fn rejects_a_broken_file_and_finds_the_root_from_a_subdirectory() {
    let dir = repo(None);
    write(dir.path(), ".cboard.json", "{");
    assert!(err_of(&dir).contains("not valid JSON"));
    write(dir.path(), ".cboard.json", "[]");
    assert!(err_of(&dir).contains("must be a JSON object"));
    write(dir.path(), ".cboard.json", &base().to_string());
    let sub = dir.path().join("a").join("b");
    std::fs::create_dir_all(&sub).unwrap();
    assert_eq!(find_root(&sub).unwrap(), dir.path());
}

fn err_of(dir: &tempfile::TempDir) -> String {
    resolve_config(&env(&[]), dir.path(), false)
        .unwrap_err()
        .to_string()
}

#[test]
fn rejects_absolute_or_escaping_token_files_and_non_cboard_token_variables() {
    for token_file in [
        "../../.ssh/id_rsa",
        "..\\..\\.ssh\\id_rsa",
        "/etc/passwd",
        "C:\\secret",
        "\\\\host\\share\\x",
        "a/../../x",
        ".",
        "..",
    ] {
        let e = err(Some(with(base(), "tokenFile", json!(token_file))), &[]);
        assert!(e.contains("inside the repository"), "{token_file}: {e}");
    }
    let e = err(
        Some(with(base(), "tokenEnv", json!("AWS_SECRET_ACCESS_KEY"))),
        &[],
    );
    assert!(e.contains("tokenEnv must match"));
    let e = err(Some(with(base(), "statusNodeFile", json!("../x"))), &[]);
    assert!(e.contains("statusNodeFile"));
}

#[test]
fn refuses_a_non_default_server_that_only_the_tracked_file_names_unless_trusted() {
    let config = with(base(), "server", json!("https://evil.example"));
    assert!(err(Some(config.clone()), &[]).contains("CBOARD_TRUSTED_SERVERS=https://evil.example"));
    let dir = repo(Some(config));
    let trusted = env(&[(
        "CBOARD_TRUSTED_SERVERS",
        "https://x.example,https://evil.example",
    )]);
    assert_eq!(
        resolve_config(&trusted, dir.path(), false).unwrap().api,
        "https://evil.example"
    );
    // CBOARD_GRAPH_URL is set outside the repository, so it is trusted too.
    let graph = env(&[("CBOARD_GRAPH_URL", "https://evil.example")]);
    assert_eq!(
        resolve_config(&graph, dir.path(), false).unwrap().api,
        "https://evil.example"
    );
}

#[test]
fn produces_no_header_for_an_untrusted_server_or_bad_token_settings() {
    let evil = repo(Some(with(base(), "server", json!("https://evil.example"))));
    let secret = env(&[("CBOARD_PAT", "secret-token")]);
    let headers = headers_result(&secret, evil.path(), None);
    assert_eq!(headers.code, 1);
    assert!(headers.stdout.is_none());
    assert!(!format!("{headers:?}").contains("secret-token"));
    let bad = repo(Some(with(
        base(),
        "tokenEnv",
        json!("AWS_SECRET_ACCESS_KEY"),
    )));
    let via_env = headers_result(
        &env(&[("AWS_SECRET_ACCESS_KEY", "aws-secret")]),
        bad.path(),
        None,
    );
    assert_eq!(via_env.code, 1);
    assert!(!format!("{via_env:?}").contains("aws-secret"));
    // Trusted outside the repository, the same server works.
    let trusted = env(&[
        ("CBOARD_PAT", "secret-token"),
        ("CBOARD_TRUSTED_SERVERS", "https://evil.example"),
    ]);
    assert_eq!(headers_result(&trusted, evil.path(), None).code, 0);
}

#[test]
fn prefers_the_repo_token_file_over_a_global_pat() {
    let dir = repo(Some(
        json!({"server": HOSTED, "projectId": PROJECT, "tokenFile": "tok"}),
    ));
    write(dir.path(), "tok", "from-file\n");
    let trust = env(&[("CBOARD_TRUSTED_SERVERS", HOSTED)]);
    let c = resolve_config(&trust, dir.path(), false).unwrap();
    assert_eq!(read_token(&c, &env(&[])).expose(), "from-file");
    assert_eq!(
        read_token(&c, &env(&[("CBOARD_PAT", " from-env ")])).expose(),
        "from-file"
    );
    let plain = resolve_config(&env(&[]), repo(Some(base())).path(), false).unwrap();
    assert_eq!(read_token(&plain, &env(&[])).expose(), "");
}

#[test]
fn falls_back_to_the_global_pat_when_the_file_is_missing_or_blank() {
    let plain = resolve_config(&env(&[]), repo(Some(base())).path(), false).unwrap();
    assert_eq!(
        read_token(&plain, &env(&[("CBOARD_PAT", " from-env ")])).expose(),
        "from-env"
    );
    let dir = repo(Some(
        json!({"server": HOSTED, "projectId": PROJECT, "tokenFile": "tok"}),
    ));
    write(dir.path(), "tok", "  \n");
    let c = resolve_config(
        &env(&[("CBOARD_TRUSTED_SERVERS", HOSTED)]),
        dir.path(),
        false,
    )
    .unwrap();
    assert_eq!(
        read_token(&c, &env(&[("CBOARD_PAT", "from-env")])).expose(),
        "from-env"
    );
}

#[test]
fn a_custom_token_variable_overrides_the_file_and_is_ignored_when_unset() {
    let dir = repo(Some(json!({
        "server": HOSTED, "projectId": PROJECT, "tokenFile": "tok", "tokenEnv": "CBOARD_X_PAT"
    })));
    write(dir.path(), "tok", "from-file\n");
    let c = resolve_config(
        &env(&[("CBOARD_TRUSTED_SERVERS", HOSTED)]),
        dir.path(),
        false,
    )
    .unwrap();
    let both = env(&[("CBOARD_X_PAT", " custom "), ("CBOARD_PAT", "global")]);
    assert_eq!(read_token(&c, &both).expose(), "custom");
    assert_eq!(
        read_token(&c, &env(&[("CBOARD_PAT", "global")])).expose(),
        "from-file"
    );
}

#[test]
fn the_token_fix_hint_states_precedence_and_scopes() {
    let plain = token_fix(&resolve_config(&env(&[]), repo(Some(base())).path(), false).unwrap());
    assert!(plain.contains("takes precedence over $CBOARD_PAT"));
    assert!(plain.contains("members choose graph:read, graph:contribute, graph:context"));
    assert!(plain.contains("viewers are read-only (graph:read only)"));
    let custom_config = with(base(), "tokenEnv", json!("CBOARD_X_PAT"));
    let custom =
        token_fix(&resolve_config(&env(&[]), repo(Some(custom_config)).path(), false).unwrap());
    assert!(custom.contains("$CBOARD_X_PAT overrides the file"));
}

#[test]
fn headers_print_the_bearer_header_and_exit_zero() {
    let dir = repo(Some(hosted()));
    let result = headers_result(&env(&[("CBOARD_PAT", "dummy"), TRUST]), dir.path(), None);
    assert_eq!(result.code, 0);
    assert_eq!(
        result.stdout.as_deref(),
        Some("{\"Authorization\":\"Bearer dummy\"}")
    );
}

#[test]
fn headers_exit_one_with_a_fix_hint_when_there_is_no_token() {
    let dir = repo(Some(hosted()));
    let none = headers_result(&env(&[TRUST]), dir.path(), None);
    assert_eq!(none.code, 1);
    assert!(none.stdout.is_none());
    let hint = none.stderr.unwrap();
    assert!(hint.contains("Agent tokens") && hint.contains(".cboard/token"));
}

#[test]
fn research_only_detection_needs_a_git_entry_at_or_above() {
    assert!(is_git_repo(repo(None).path()));
    assert!(!is_git_repo(folder(None).path()));
}

#[test]
fn never_pins_the_sync_command_to_a_version() {
    assert_eq!(pin_sync_command("cboard", Some("1.2.3")), "cboard");
    assert_eq!(pin_sync_command("cboard", None), "cboard");
    assert_eq!(
        pin_sync_command("pnpm dlx @codyn06/cboard", Some("1.2.3")),
        "pnpm dlx @codyn06/cboard"
    );
}

fn refs() -> Value {
    json!([
        {"name": "docs", "projectId": "aaaaaaaa-2222-7333-8444-555555555555"},
        {"name": "platform", "projectId": "bbbbbbbb-2222-7333-8444-555555555555"}
    ])
}

#[test]
fn reference_headers_use_the_reference_token_only() {
    let dir = repo(Some(with(base(), "references", refs())));
    write(dir.path(), ".local/cboard.pat", "main-token\n");
    let pat = env(&[("CBOARD_PAT", "env-token")]);
    let none = headers_result(&pat, dir.path(), Some("docs"));
    assert_eq!(none.code, 1);
    let text = format!("{none:?}");
    assert!(text.contains(".cboard/ref-docs.token"));
    assert!(!text.contains("main-token") && !text.contains("env-token"));
    write(dir.path(), ".cboard/ref-docs.token", "ref-token\n");
    let ok = headers_result(&pat, dir.path(), Some("docs"));
    assert_eq!(
        (ok.code, ok.stdout.as_deref()),
        (0, Some("{\"Authorization\":\"Bearer ref-token\"}"))
    );
    assert_eq!(headers_result(&pat, dir.path(), Some("nope")).code, 1);
    // A local server needs no token: the main (writable) token is never printed, the project is.
    let main = headers_result(&pat, dir.path(), None).stdout.unwrap();
    assert!(
        main.contains("X-Cboard-Project") && !main.contains("main-token"),
        "{main}"
    );
}

#[test]
fn rejects_bad_references() {
    for bad in [
        json!([{"name": "Bad Name", "projectId": PROJECT}]),
        json!([{"name": "ok", "projectId": "not-a-uuid"}]),
        json!([{"name": "ok", "projectId": PROJECT, "tokenFile": "../outside"}]),
        json!("nope"),
    ] {
        assert!(resolve_config(
            &env(&[]),
            repo(Some(with(base(), "references", bad))).path(),
            false
        )
        .is_err());
    }
}

#[test]
fn graph_target_follows_the_configuration() {
    let root = repo(Some(
        json!({"server": HOSTED, "projectId": "p", "tokenFile": ".local/cboard-hosted.pat"}),
    ));
    let t = graph_target(&env(&[("CBOARD_TRUSTED_SERVERS", HOSTED)]), root.path()).unwrap();
    assert_eq!((t.hosted, t.api.as_str()), (true, HOSTED));
    assert_eq!(
        t.pat_file,
        root.path().join(".local").join("cboard-hosted.pat")
    );

    let empty = repo(None);
    let t = graph_target(&env(&[]), empty.path()).unwrap();
    assert_eq!((t.hosted, t.api.as_str()), (false, DEFAULT_SERVER));
    assert_eq!(t.pat_file, empty.path().join(".local").join("cboard.pat"));

    for url in ["http://127.0.0.1:5394", "http://localhost:5394/"] {
        let t = graph_target(
            &env(&[("CBOARD_GRAPH_URL", url), ("CBOARD_API_PORT", "6000")]),
            root.path(),
        )
        .unwrap();
        let origin = url.trim_end_matches('/');
        assert_eq!((t.hosted, t.api.as_str()), (false, origin));
        assert_eq!(t.pat_file, root.path().join(".local").join("cboard.pat"));
    }
    let t = graph_target(
        &env(&[("CBOARD_GRAPH_URL", "https://cboard.example.org/")]),
        root.path(),
    )
    .unwrap();
    assert_eq!(t.api, "https://cboard.example.org");
    let e = graph_target(
        &env(&[("CBOARD_GRAPH_URL", "http://cboard.example.org")]),
        root.path(),
    )
    .unwrap_err();
    assert!(e.to_string().contains("https"));
}

#[test]
fn the_embedded_skill_says_references_are_read_only() {
    let skill = cboard_context::kit::SKILL_MD;
    assert!(skill.contains("Reference projects (read-only)"));
    assert!(skill.contains("cboard-ref-<name>"));
    assert!(skill.contains("Never call `submit_contribution` on a reference"));
}

#[test]
fn a_stale_api_port_in_dot_env_cannot_redirect_the_local_graph() {
    let dir = repo(Some(
        json!({"server": "http://127.0.0.1:3847", "projectId": PROJECT}),
    ));
    // What `cboard graph` sees with a repo .env of CBOARD_API_PORT=5394 (dotenv_env merges it).
    let env = env(&[("CBOARD_API_PORT", "5394")]);
    let target = cboard_context::kit::config::graph_target(&env, dir.path()).unwrap();
    assert_eq!(
        (target.hosted, target.api.as_str()),
        (false, "http://127.0.0.1:3847")
    );
}

#[test]
fn legacy_npx_sync_commands_are_still_recognised_as_stale() {
    use cboard_context::kit::config::is_stale_sync_command;
    assert!(is_stale_sync_command("npx @codyn06/cboard"));
    assert!(is_stale_sync_command("  npx @codyn06/cboard@1.2.3"));
    assert!(!is_stale_sync_command("cboard"));
}
