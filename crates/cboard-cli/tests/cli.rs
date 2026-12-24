//! End-to-end tests for the `cboard` CLI binary (`--version`, `db migrate`, `serve`,
//! `CBOARD_DATA_DIR`, persistent session secret, and < 1s cold startup).

use std::{
    io::{BufRead, BufReader, Read, Write},
    net::TcpStream,
    path::Path,
    process::{Child, Command, Stdio},
    time::Duration,
};

fn bin() -> &'static str {
    env!("CARGO_BIN_EXE_cboard")
}

struct ChildGuard(Child);

impl Drop for ChildGuard {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn make_web_dir(dir: &Path) {
    std::fs::create_dir_all(dir).unwrap();
    std::fs::write(
        dir.join("index.html"),
        "<!doctype html><html><body>cboard</body></html>",
    )
    .unwrap();
}

/// Minimal HTTP/1.1 GET over loopback TCP so tests need no extra HTTP client dependency.
fn http_get(host_port: &str, path: &str, cookie: Option<&str>) -> (u16, String, String) {
    let mut stream = TcpStream::connect(host_port).expect("connect to server");
    stream
        .set_read_timeout(Some(Duration::from_secs(5)))
        .unwrap();
    let mut req = format!("GET {path} HTTP/1.1\r\nHost: {host_port}\r\nConnection: close\r\n");
    if let Some(c) = cookie {
        req.push_str(&format!("Cookie: {c}\r\n"));
    }
    req.push_str("\r\n");
    stream.write_all(req.as_bytes()).unwrap();

    let mut raw = String::new();
    stream.read_to_string(&mut raw).unwrap();
    let (head, body) = raw.split_once("\r\n\r\n").expect("valid HTTP response");
    let status: u16 = head
        .lines()
        .next()
        .and_then(|l| l.split_whitespace().nth(1))
        .and_then(|s| s.parse().ok())
        .expect("HTTP status code");
    (status, head.to_owned(), body.to_owned())
}

fn extract_session_cookie(headers: &str) -> Option<String> {
    headers.lines().find_map(|line| {
        let (name, val) = line.split_once(':')?;
        if !name.eq_ignore_ascii_case("set-cookie") {
            return None;
        }
        let pair = val.trim().split(';').next()?.trim();
        pair.starts_with("cboard_session=").then(|| pair.to_owned())
    })
}

fn spawn_and_wait_url(data_dir: &Path, web_dir: &Path) -> (ChildGuard, String, u128) {
    let mut child = Command::new(bin())
        .args([
            "serve",
            "--data-dir",
            data_dir.to_str().unwrap(),
            "--host",
            "127.0.0.1",
            "--port",
            "0",
            "--web-dir",
            web_dir.to_str().unwrap(),
        ])
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn cboard serve");

    let stdout = child.stdout.take().expect("stdout piped");
    let mut reader = BufReader::new(stdout);
    let mut line = String::new();
    reader.read_line(&mut line).expect("read startup line");

    let prefix = "cboard listening on http://";
    let rest = line
        .strip_prefix(prefix)
        .unwrap_or_else(|| panic!("unexpected startup line: {line:?}"));
    let host_port = rest
        .split_whitespace()
        .next()
        .expect("host:port in startup line")
        .to_owned();
    let ready_ms: u128 = line
        .split("(ready in ")
        .nth(1)
        .and_then(|s| {
            s.strip_suffix("ms)\n")
                .or_else(|| s.strip_suffix("ms)\r\n"))
        })
        .and_then(|s| s.parse().ok())
        .unwrap_or_else(|| panic!("missing ready time in startup line: {line:?}"));

    (ChildGuard(child), host_port, ready_ms)
}

#[test]
fn version_flag_prints_package_version() {
    let out = Command::new(bin()).arg("--version").output().unwrap();
    assert!(out.status.success(), "{:?}", out);
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert_eq!(
        stdout.trim(),
        format!("cboard {}", env!("CARGO_PKG_VERSION"))
    );
}

#[test]
fn db_migrate_is_idempotent_and_respects_env() {
    let tmp = tempfile::tempdir().unwrap();
    let data_dir = tmp.path().join("nested").join("data");

    // First run with --data-dir creates dir and applies migration 1.
    let first = Command::new(bin())
        .args(["db", "migrate", "--data-dir", data_dir.to_str().unwrap()])
        .output()
        .unwrap();
    assert!(
        first.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&first.stderr)
    );
    let out1 = String::from_utf8_lossy(&first.stdout);
    assert!(out1.contains("applied migrations: 1"), "stdout: {out1}");
    assert!(data_dir.join("cboard.db").is_file());

    // Second run via CBOARD_DATA_DIR is a no-op.
    let second = Command::new(bin())
        .args(["db", "migrate"])
        .env("CBOARD_DATA_DIR", &data_dir)
        .output()
        .unwrap();
    assert!(
        second.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&second.stderr)
    );
    let out2 = String::from_utf8_lossy(&second.stdout);
    assert!(out2.contains("0 migrations applied"), "stdout: {out2}");
}

#[test]
fn serve_cold_start_under_one_second_and_persists_session_secret() {
    let tmp = tempfile::tempdir().unwrap();
    let data_dir = tmp.path().join("fresh-data");
    let web_dir = tmp.path().join("web");
    make_web_dir(&web_dir);

    let (guard1, host_port1, ready_ms) = spawn_and_wait_url(&data_dir, &web_dir);
    assert!(
        ready_ms < 1000,
        "cold startup took {ready_ms}ms, expected < 1000ms"
    );

    // Health, session minting, and static index all work.
    let (status, _, body) = http_get(&host_port1, "/healthz", None);
    assert_eq!(status, 200);
    assert_eq!(body, r#"{"ok":true}"#);

    let (status, headers, session_body1) = http_get(&host_port1, "/v1/session", None);
    assert_eq!(status, 200);
    assert!(
        session_body1.contains(r#""display_name":"You""#),
        "{session_body1}"
    );
    let cookie = extract_session_cookie(&headers).expect("cboard_session cookie minted");

    let (status, _, index_body) = http_get(&host_port1, "/", Some(&cookie));
    assert_eq!(status, 200);
    assert!(index_body.contains("cboard"));

    // Key file persisted on disk.
    let key_path = data_dir.join("session.key");
    let key1 = std::fs::read_to_string(&key_path).unwrap();
    assert_eq!(key1.trim().len(), 64);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(&key_path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600, "session.key should be 0600, got {:o}", mode);
    }

    drop(guard1);

    // Restart with the same data dir: key is unchanged and previous cookie still validates.
    let (_guard2, host_port2, _) = spawn_and_wait_url(&data_dir, &web_dir);
    let key2 = std::fs::read_to_string(&key_path).unwrap();
    assert_eq!(key1, key2);

    let (status, headers2, session_body2) = http_get(&host_port2, "/v1/session", Some(&cookie));
    assert_eq!(status, 200);
    assert!(
        extract_session_cookie(&headers2).is_none(),
        "valid cookie after restart should not mint a new session"
    );
    assert_eq!(session_body1, session_body2);
}

#[test]
fn serve_uses_embedded_web_bundle_by_default_from_any_cwd() {
    let tmp = tempfile::tempdir().unwrap();
    let data_dir = tmp.path().join("standalone-data");

    let mut child = Command::new(bin())
        .current_dir(tmp.path())
        .env_remove("CBOARD_WEB_DIST")
        .args([
            "serve",
            "--data-dir",
            data_dir.to_str().unwrap(),
            "--host",
            "127.0.0.1",
            "--port",
            "0",
        ])
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn cboard serve with embedded web bundle");

    let stdout = child.stdout.take().expect("stdout piped");
    let mut reader = BufReader::new(stdout);
    let mut line = String::new();
    reader.read_line(&mut line).expect("read startup line");
    let _guard = ChildGuard(child);

    let host_port = line
        .strip_prefix("cboard listening on http://")
        .unwrap_or_else(|| panic!("unexpected startup line: {line:?}"))
        .split_whitespace()
        .next()
        .expect("host:port in startup line")
        .to_owned();

    let (status, _, health_body) = http_get(&host_port, "/healthz", None);
    assert_eq!(status, 200);
    assert_eq!(health_body, r#"{"ok":true}"#);

    let (status, headers, index_body) = http_get(&host_port, "/", None);
    assert_eq!(status, 200);
    assert!(
        headers
            .to_ascii_lowercase()
            .contains("content-type: text/html; charset=utf-8"),
        "headers: {headers}"
    );
    assert!(
        index_body.to_ascii_lowercase().contains("<!doctype html>"),
        "expected embedded index.html"
    );
}

#[test]
fn serve_fails_clearly_when_web_dir_missing() {
    let tmp = tempfile::tempdir().unwrap();
    let data_dir = tmp.path().join("data");
    let missing_web = tmp.path().join("does-not-exist");

    let out = Command::new(bin())
        .args([
            "serve",
            "--data-dir",
            data_dir.to_str().unwrap(),
            "--port",
            "0",
            "--web-dir",
            missing_web.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert!(!out.status.success());
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains("CBOARD_WEB_DIST") || stderr.contains("index.html"),
        "stderr: {stderr}"
    );
}

#[test]
fn serve_refuses_non_loopback_host() {
    for host in ["0.0.0.0", "::", "192.168.1.10", "example.com"] {
        let tmp = tempfile::tempdir().unwrap();
        let data_dir = tmp.path().join("data");
        let out = Command::new(bin())
            .args([
                "serve",
                "--host",
                host,
                "--port",
                "0",
                "--data-dir",
                data_dir.to_str().unwrap(),
            ])
            .output()
            .unwrap();
        assert!(
            !out.status.success(),
            "host {host} should have been refused"
        );
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(
            stderr.to_ascii_lowercase().contains("loopback"),
            "stderr for {host}: {stderr}"
        );
        assert!(
            !data_dir.join("cboard.db").exists(),
            "refused host {host} must not open or create cboard.db"
        );
    }
}

#[test]
fn context_binary_prints_its_version() {
    for flag in ["--version", "-V"] {
        let out = Command::new(env!("CARGO_BIN_EXE_cboard-context"))
            .arg(flag)
            .output()
            .unwrap();
        assert!(out.status.success(), "{flag}");
        assert_eq!(
            String::from_utf8_lossy(&out.stdout).trim(),
            format!("cboard-context {}", env!("CARGO_PKG_VERSION"))
        );
    }
}
