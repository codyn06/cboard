//! Sync configuration (tests/unit/code-context-config.test.ts and code-context-kit-parity.test.ts).
//! The environment is an injected map; nothing here reads or mutates the process environment.

use std::collections::HashMap;
use std::path::Path;

use cboard_context::config::{
    options, repo_config, resolve_sync, sync_deadline, with_timeout_hint, Args, DEFAULT_SERVER,
    DEFAULT_TOKEN_ENV,
};

const ID: &str = "019a4000-0000-7000-8000-000000000011";

fn repo_with(config: Option<serde_json::Value>) -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    if let Some(config) = config {
        std::fs::write(dir.path().join(".cboard.json"), config.to_string()).unwrap();
    }
    dir
}
fn write_file(dir: &Path, rel: &str, text: &str) {
    let path = dir.join(rel);
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, text).unwrap();
}
fn args(pairs: &[(&str, &str)]) -> Args {
    pairs
        .iter()
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .collect()
}
type Env = HashMap<String, String>;
fn env(pairs: &[(&str, &str)]) -> Env {
    pairs
        .iter()
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .collect()
}
fn resolve(a: &Args, dir: &Path, e: &Env) -> Result<(String, String, String), String> {
    resolve_sync(a, dir, &|name| e.get(name).cloned())
        .map(|r| (r.project, r.token.expose().to_string(), r.server))
        .map_err(|e| e.to_string())
}
fn argv(items: &[&str]) -> Vec<String> {
    items.iter().map(|s| s.to_string()).collect()
}

#[test]
fn options_parse_flag_pairs_and_keep_the_exact_error_text() {
    assert_eq!(options(&argv(&[])).unwrap(), Args::new());
    assert_eq!(
        options(&argv(&["--repo", "/x", "--token-env", "CBOARD_A"])).unwrap(),
        args(&[("repo", "/x"), ("token-env", "CBOARD_A")])
    );
    let expected = "Invalid arguments; use [--repo PATH (default: current directory)] [--project UUID --server URL --token-env ENV_NAME --state PATH --timeout SECONDS] (project, server and token come from .cboard.json when omitted)";
    for bad in [
        &["--nope", "x"][..],
        &["--repo"],
        &["--repo", "--server"],
        &["repo", "x", "stray"],
        &["--repo", ""],
        &["", "x"],
    ] {
        assert_eq!(
            options(&argv(bad)).unwrap_err().to_string(),
            expected,
            "{bad:?}"
        );
    }
    // a bare name without the dashes is accepted, as with the JS replace(/^--/, "")
    assert_eq!(
        options(&argv(&["project", "p"])).unwrap(),
        args(&[("project", "p")])
    );
}

#[test]
fn project_server_and_token_file_come_from_cboard_json() {
    let dir = repo_with(Some(serde_json::json!({
        "server": "https://graph.example", "projectId": ID, "tokenFile": ".cboard/token", "tokenEnv": "CBOARD_PAT", "future": {"x": 1}
    })));
    write_file(dir.path(), ".cboard/token", "cbp_from_file\n");
    let e = env(&[("CBOARD_TRUSTED_SERVERS", "https://graph.example")]);
    assert_eq!(
        resolve(&args(&[]), dir.path(), &e).unwrap(),
        (
            ID.into(),
            "cbp_from_file".into(),
            "https://graph.example".into()
        )
    );
}

#[test]
fn the_environment_and_flags_win_over_the_file() {
    let dir = repo_with(Some(
        serde_json::json!({"server": "https://graph.example", "projectId": ID, "tokenEnv": "CBOARD_MY_PAT"}),
    ));
    let e = env(&[
        ("CBOARD_TRUSTED_SERVERS", "https://graph.example"),
        ("CBOARD_MY_PAT", "cbp_env"),
        ("CBOARD_PROJECT_ID", "other"),
    ]);
    assert_eq!(
        resolve(&args(&[]), dir.path(), &e).unwrap(),
        (
            "other".into(),
            "cbp_env".into(),
            "https://graph.example".into()
        )
    );
    // A local server named by flag wins too; it is tokenless, so no token is resolved for it.
    assert_eq!(
        resolve(&args(&[("server", "http://127.0.0.1:1")]), dir.path(), &e).unwrap(),
        ("other".into(), String::new(), "http://127.0.0.1:1".into())
    );
    assert_eq!(
        resolve(&args(&[("project", "flag")]), dir.path(), &e)
            .unwrap()
            .0,
        "flag"
    );
}

#[test]
fn it_defaults_to_the_local_server_without_a_cboard_json() {
    let dir = repo_with(None);
    let e = env(&[("CBOARD_PAT", "cbp_env")]);
    // The local server is tokenless: CBOARD_PAT is not read for it.
    assert_eq!(
        resolve(&args(&[("project", ID)]), dir.path(), &e).unwrap(),
        (ID.into(), String::new(), DEFAULT_SERVER.into())
    );
    let e = env(&[
        ("CBOARD_PAT", "cbp_env"),
        ("CBOARD_GRAPH_URL", "http://127.0.0.1:5394"),
    ]);
    assert_eq!(
        resolve(&args(&[("project", ID)]), dir.path(), &e)
            .unwrap()
            .2,
        "http://127.0.0.1:5394"
    );
    assert_eq!(
        (DEFAULT_SERVER, DEFAULT_TOKEN_ENV),
        ("http://127.0.0.1:3847", "CBOARD_PAT")
    );
}

#[test]
fn the_repo_token_file_beats_a_global_pat_and_a_blank_file_falls_through() {
    let dir = repo_with(Some(
        serde_json::json!({"projectId": ID, "server": "https://cboard.example.com"}),
    ));
    write_file(dir.path(), ".cboard/token", "cbp_file\n");
    let e = env(&[
        ("CBOARD_TRUSTED_SERVERS", "https://cboard.example.com"),
        ("CBOARD_PAT", "cbp_global"),
    ]);
    assert_eq!(resolve(&args(&[]), dir.path(), &e).unwrap().1, "cbp_file");
    write_file(dir.path(), ".cboard/token", "  \n");
    assert_eq!(resolve(&args(&[]), dir.path(), &e).unwrap().1, "cbp_global");
}

#[test]
fn a_custom_token_env_is_read_before_the_file_and_the_flag_reads_only_its_variable() {
    let dir = repo_with(Some(
        serde_json::json!({"projectId": ID, "server": "https://cboard.example.com", "tokenEnv": "CBOARD_MY_PAT"}),
    ));
    write_file(dir.path(), ".cboard/token", "cbp_file");
    let mut e = env(&[
        ("CBOARD_TRUSTED_SERVERS", "https://cboard.example.com"),
        ("CBOARD_PAT", "cbp_global"),
    ]);
    assert_eq!(resolve(&args(&[]), dir.path(), &e).unwrap().1, "cbp_file");
    e.insert("CBOARD_MY_PAT".into(), "cbp_custom".into());
    assert_eq!(resolve(&args(&[]), dir.path(), &e).unwrap().1, "cbp_custom");
    e.remove("CBOARD_MY_PAT");
    assert!(
        resolve(&args(&[("token-env", "CBOARD_MY_PAT")]), dir.path(), &e)
            .unwrap_err()
            .contains("PAT is empty")
    );
    // --token-env is not subject to the CBOARD_ pattern (the user typed it)
    e.insert("MY_OWN".into(), "cbp_own".into());
    assert_eq!(
        resolve(&args(&[("token-env", "MY_OWN")]), dir.path(), &e)
            .unwrap()
            .1,
        "cbp_own"
    );
}

#[test]
fn it_explains_what_is_missing_and_rejects_a_broken_file() {
    let dir = repo_with(None);
    let e = env(&[]);
    assert!(resolve(&args(&[]), dir.path(), &e)
        .unwrap_err()
        .contains("--project is required"));
    // A local server needs no token at all.
    assert_eq!(
        resolve(&args(&[("project", ID)]), dir.path(), &e).unwrap(),
        (ID.into(), String::new(), DEFAULT_SERVER.into())
    );
    let hosted = env(&[("CBOARD_TRUSTED_SERVERS", "https://cboard.example.com")]);
    let error = resolve(
        &args(&[("project", ID), ("server", "https://cboard.example.com")]),
        dir.path(),
        &hosted,
    )
    .unwrap_err();
    assert_eq!(error, "PAT is empty: set CBOARD_PAT or save it to .cboard/token (requires graph:read and graph:context)");
    write_file(dir.path(), ".cboard.json", "{");
    assert!(repo_config(dir.path())
        .unwrap_err()
        .to_string()
        .contains("not valid JSON"));
    // non-object JSON and non-string / blank fields are ignored
    write_file(dir.path(), ".cboard.json", "[1]");
    assert_eq!(repo_config(dir.path()).unwrap(), Default::default());
    write_file(
        dir.path(),
        ".cboard.json",
        r#"{"projectId": 3, "server": "  ", "tokenFile": " f ", "tokenEnv": null}"#,
    );
    let config = repo_config(dir.path()).unwrap();
    assert_eq!(
        (
            config.project_id,
            config.server,
            config.token_file.as_deref()
        ),
        (None, None, Some("f"))
    );
}

#[test]
fn a_tracked_cboard_json_cannot_steer_the_token() {
    // Windows and POSIX forms are refused on every platform (.cboard.json is shared).
    for token_file in [
        "../../.ssh/id_rsa",
        "..\\..\\.ssh\\id_rsa",
        "/etc/passwd",
        "C:\\secret",
        "\\\\host\\share\\x",
        "..",
        ".",
        "a/../b",
    ] {
        let dir = repo_with(Some(
            serde_json::json!({"projectId": ID, "server": "https://cboard.example.com", "tokenFile": token_file}),
        ));
        let e = env(&[
            ("CBOARD_PAT", "t"),
            ("CBOARD_TRUSTED_SERVERS", "https://cboard.example.com"),
        ]);
        // A local server reads no token, so a bad tokenFile cannot affect it.
        assert_eq!(
            resolve(&args(&[("server", DEFAULT_SERVER)]), dir.path(), &e)
                .unwrap()
                .1,
            ""
        );
        let error = resolve(&args(&[]), dir.path(), &e).unwrap_err();
        assert!(
            error.contains("inside the repository"),
            "{token_file}: {error}"
        );
        assert_eq!(
            error,
            ".cboard.json: tokenFile must be a relative path inside the repository"
        );
    }
    for token_env in [
        "AWS_SECRET_ACCESS_KEY",
        "CBOARD_",
        "cboard_pat",
        "CBOARD_lower",
    ] {
        let dir = repo_with(Some(
            serde_json::json!({"projectId": ID, "server": "https://cboard.example.com", "tokenEnv": token_env}),
        ));
        let e = env(&[
            ("AWS_SECRET_ACCESS_KEY", "secret"),
            ("CBOARD_TRUSTED_SERVERS", "https://cboard.example.com"),
        ]);
        let error = resolve(&args(&[]), dir.path(), &e).unwrap_err();
        assert_eq!(
            error, ".cboard.json: tokenEnv must match /^CBOARD_[A-Z0-9_]+$/",
            "{token_env}"
        );
    }
}

#[test]
fn a_non_default_server_named_only_by_the_file_needs_trust() {
    let dir = repo_with(Some(
        serde_json::json!({"projectId": ID, "server": "https://evil.example"}),
    ));
    let mut e = env(&[("CBOARD_PAT", "cbp_env")]);
    let error = resolve(&args(&[]), dir.path(), &e).unwrap_err();
    assert!(
        error.contains("CBOARD_TRUSTED_SERVERS=https://evil.example"),
        "{error}"
    );
    assert!(error.starts_with(".cboard.json names the server https://evil.example, which is not the default cboard server; no token is sent there."));
    e.insert(
        "CBOARD_TRUSTED_SERVERS".into(),
        "https://other.example, https://evil.example".into(),
    );
    assert_eq!(
        resolve(&args(&[]), dir.path(), &e).unwrap().2,
        "https://evil.example"
    );
    // naming it by flag or CBOARD_GRAPH_URL is itself the trust
    let e = env(&[("CBOARD_PAT", "cbp_env")]);
    assert_eq!(
        resolve(&args(&[("server", "https://evil.example")]), dir.path(), &e)
            .unwrap()
            .2,
        "https://evil.example"
    );
}

#[test]
fn non_local_servers_must_be_https_even_from_flags_and_the_environment() {
    let dir = repo_with(Some(serde_json::json!({"projectId": ID})));
    let e = env(&[("CBOARD_PAT", "cbp_env")]);
    let error = resolve(
        &args(&[("server", "http://cboard.example.org")]),
        dir.path(),
        &e,
    )
    .unwrap_err();
    assert_eq!(error, "the cboard server must use https");
    let e = env(&[
        ("CBOARD_PAT", "cbp_env"),
        ("CBOARD_GRAPH_URL", "http://cboard.example.org"),
    ]);
    assert_eq!(
        resolve(&args(&[]), dir.path(), &e).unwrap_err(),
        "the cboard server must use https"
    );
    assert_eq!(
        resolve(&args(&[("server", "ftp://127.0.0.1")]), dir.path(), &e).unwrap_err(),
        "the cboard server must use http or https"
    );
    assert_eq!(
        resolve(
            &args(&[("server", "not a url")]),
            dir.path(),
            &env(&[("CBOARD_PAT", "t")])
        )
        .unwrap_err(),
        "server URL is not valid: not a url"
    );
}

#[test]
fn a_local_server_receives_no_token_at_all() {
    let dir = repo_with(Some(
        serde_json::json!({"projectId": ID, "tokenFile": ".cboard/token"}),
    ));
    write_file(dir.path(), ".cboard/token", "cbp_hosted_file");
    write_file(dir.path(), ".local/cboard.pat", "cbp_local_file");
    let e = env(&[("CBOARD_PAT", "cbp_env")]);
    for (a, e) in [
        (args(&[("server", "http://127.0.0.1:5394")]), e.clone()),
        (
            args(&[]),
            env(&[
                ("CBOARD_GRAPH_URL", "http://localhost:5394"),
                ("CBOARD_PAT", "cbp_env"),
            ]),
        ),
        (args(&[]), e.clone()),
    ] {
        let r = resolve_sync(&a, dir.path(), &|name| e.get(name).cloned()).unwrap();
        assert!(r.local, "{}", r.server);
        assert_eq!(r.token.expose(), "");
    }
    // A hosted server still resolves its token.
    let hosted = resolve_sync(
        &args(&[("server", "https://cboard.example.com")]),
        dir.path(),
        &|name| e.get(name).cloned(),
    )
    .unwrap();
    assert!(!hosted.local);
    assert_eq!(hosted.token.expose(), "cbp_hosted_file");
}

#[test]
fn one_predicate_decides_local() {
    use cboard_context::config::is_local_host;
    for (url, local) in [
        ("http://127.0.0.1:3847", true),
        ("http://localhost:3847/", true),
        ("https://cboard.example.com", false),
    ] {
        assert_eq!(
            is_local_host(&reqwest::Url::parse(url).unwrap()),
            local,
            "{url}"
        );
    }
}

#[test]
fn a_trusted_hosted_server_uses_the_hosted_token_file() {
    let dir = repo_with(Some(
        serde_json::json!({"projectId": ID, "server": "https://cboard.example.com", "tokenFile": ".cboard/token"}),
    ));
    write_file(dir.path(), ".cboard/token", "cbp_hosted_file");
    let e = env(&[("CBOARD_TRUSTED_SERVERS", "https://cboard.example.com")]);
    let got = resolve(&args(&[]), dir.path(), &e).unwrap();
    assert_eq!(
        (got.1.as_str(), got.2.as_str()),
        ("cbp_hosted_file", "https://cboard.example.com")
    );
}

#[test]
fn the_token_is_redacted_in_debug_output() {
    let dir = repo_with(Some(serde_json::json!({"projectId": ID})));
    let e = env(&[("CBOARD_PAT", "cbp_do_not_print")]);
    let resolved = resolve_sync(&args(&[]), dir.path(), &|n| e.get(n).cloned()).unwrap();
    assert!(!format!("{resolved:?}").contains("cbp_do_not_print"));
}

/// The kit-parity fixtures (the kit's own readToken results are recorded as expectations here).
#[test]
fn it_chooses_the_same_token_as_the_connect_kit() {
    let hosted = "https://cboard.example.com";
    let trusted = ("CBOARD_TRUSTED_SERVERS", hosted);
    type Case<'a> = (
        &'a str,
        serde_json::Value,
        Option<&'a str>,
        Vec<(&'a str, &'a str)>,
        &'a str,
    );
    let cases: Vec<Case> = vec![
        (
            "global PAT plus a file",
            serde_json::json!({"server": hosted}),
            Some("cbp_file\n"),
            vec![trusted, ("CBOARD_PAT", "cbp_global")],
            "cbp_file",
        ),
        (
            "custom tokenEnv set",
            serde_json::json!({"server": hosted, "tokenEnv": "CBOARD_MY_PAT"}),
            Some("cbp_file"),
            vec![
                trusted,
                ("CBOARD_PAT", "cbp_global"),
                ("CBOARD_MY_PAT", "cbp_custom"),
            ],
            "cbp_custom",
        ),
        (
            "custom tokenEnv unset",
            serde_json::json!({"server": hosted, "tokenEnv": "CBOARD_MY_PAT"}),
            Some("cbp_file"),
            vec![trusted, ("CBOARD_PAT", "cbp_global")],
            "cbp_file",
        ),
        (
            "no file",
            serde_json::json!({"server": hosted}),
            None,
            vec![trusted, ("CBOARD_PAT", "cbp_global")],
            "cbp_global",
        ),
        (
            "whitespace-only file",
            serde_json::json!({"server": hosted}),
            Some("  \n"),
            vec![trusted, ("CBOARD_PAT", "cbp_global")],
            "cbp_global",
        ),
    ];
    for (name, mut config, file, pairs, expected) in cases {
        config["projectId"] = serde_json::json!(ID);
        let dir = repo_with(Some(config));
        if let Some(text) = file {
            write_file(dir.path(), ".cboard/token", text);
        }
        assert_eq!(
            resolve(&args(&[]), dir.path(), &env(&pairs)).unwrap().1,
            expected,
            "{name}"
        );
    }
}

#[test]
fn timeout_bounds_one_run_and_defaults_by_server_kind() {
    use std::time::Duration;
    assert_eq!(
        options(&argv(&["--timeout", "90"])).unwrap(),
        args(&[("timeout", "90")])
    );
    let secs = |v: &str, local: bool| sync_deadline(&args(&[("timeout", v)]), local);
    assert_eq!(secs("90", false).unwrap(), Duration::from_secs(90));
    assert_eq!(secs("86400", true).unwrap(), Duration::from_secs(86_400));
    for bad in ["0", "-5", "1.5", "ten", "86401", ""] {
        assert_eq!(
            secs(bad, true).unwrap_err().to_string(),
            "--timeout must be a whole number of seconds between 1 and 86400",
            "{bad:?}"
        );
    }
    assert_eq!(
        sync_deadline(&Args::new(), true).unwrap(),
        Duration::from_secs(1800)
    );
    assert_eq!(
        sync_deadline(&Args::new(), false).unwrap(),
        Duration::from_secs(600)
    );
}

#[test]
fn only_a_deadline_error_points_at_timeout() {
    assert_eq!(
        with_timeout_hint("Reconcile gave up: it did not finish within 10 minutes; run it again to continue".into()),
        "Reconcile gave up: it did not finish within 10 minutes; run it again to continue; or raise --timeout"
    );
    assert_eq!(with_timeout_hint("Graph HTTP 401".into()), "Graph HTTP 401");
}

#[test]
fn the_missing_project_hint_names_the_connect_command() {
    let dir = repo_with(None);
    let e = env(&[]);
    let err = resolve(&args(&[]), dir.path(), &e).unwrap_err();
    assert!(err.contains("run `cboard connect`"), "{err}");
    assert!(!err.contains("cboard-connect"));
}
