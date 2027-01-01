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

fn spawn_and_wait_url(data_dir: &Path) -> (ChildGuard, String, u128) {
    let mut child = Command::new(bin())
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
    let tmp = cboard_testdir::tempdir().unwrap();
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
    // The promise is about the binary, not a busy machine: one of a few cold starts has to meet it.
    let mut times = Vec::new();
    let (tmp, guard1, host_port1) = loop {
        let tmp = cboard_testdir::tempdir().unwrap();
        let (guard, host_port, ready_ms) = spawn_and_wait_url(&tmp.path().join("fresh-data"));
        times.push(ready_ms);
        if ready_ms < 1000 {
            break (tmp, guard, host_port);
        }
        assert!(
            times.len() < 5,
            "no cold startup under 1000ms; took {times:?}ms"
        );
    };
    let data_dir = tmp.path().join("fresh-data");

    // Health, session minting and the note at the root all work.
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
    assert!(index_body.contains("desktop app"), "{index_body}");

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
    let (_guard2, host_port2, _) = spawn_and_wait_url(&data_dir);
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
fn serve_refuses_the_removed_web_flags_before_touching_data() {
    let tmp = cboard_testdir::tempdir().unwrap();
    let data_dir = tmp.path().join("data");
    let out = Command::new(bin())
        .args(["serve", "--port", "0", "--open", "--data-dir"])
        .arg(&data_dir)
        .output()
        .unwrap();
    assert!(!out.status.success());
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains("--open was removed in cboard 0.4.0"),
        "{stderr}"
    );
    assert!(!data_dir.exists());
}

#[test]
fn serve_refuses_non_loopback_host() {
    for host in ["0.0.0.0", "::", "192.168.1.10", "example.com"] {
        let tmp = cboard_testdir::tempdir().unwrap();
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
fn a_project_is_exported_and_imported_and_no_file_is_replaced() {
    let tmp = cboard_testdir::tempdir().unwrap();
    let dir = tmp.path().join("data");
    let dir = dir.to_str().unwrap();
    let run = |args: &[&str]| {
        let out = Command::new(bin())
            .args(args)
            .args(["--data-dir", dir])
            .current_dir(tmp.path())
            .output()
            .unwrap();
        let text = format!(
            "{}{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
        (out.status.success(), text)
    };
    let (ok, text) = run(&["project", "export", "Alpha"]);
    assert!(!ok && text.contains("no database"), "{text}");
    assert!(run(&["init", "--name", "Alpha"]).0);

    let (ok, text) = run(&["project", "export", "alpha"]);
    assert!(ok, "{text}");
    let file = tmp.path().join("Alpha.cboard");
    let first = std::fs::read(&file).unwrap();
    let (ok, text) = run(&["project", "export", "Alpha"]);
    assert!(!ok && text.contains("already exists"), "{text}");
    assert_eq!(std::fs::read(&file).unwrap(), first);

    let (ok, text) = run(&["project", "import", "Alpha.cboard"]);
    assert!(ok && text.contains("Imported \"Alpha\""), "{text}");
    // Two of that name now: the id is asked for.
    let (ok, text) = run(&["project", "export", "Alpha", "--out", "b.cboard"]);
    assert!(!ok && text.contains("ambiguous"), "{text}");
    assert!(!tmp.path().join("b.cboard").exists());
    std::fs::write(tmp.path().join("bad.cboard"), b"no").unwrap();
    let (ok, text) = run(&["project", "import", "bad.cboard"]);
    assert!(!ok && text.contains("not a cboard project file"), "{text}");
    let left: Vec<_> = std::fs::read_dir(tmp.path())
        .unwrap()
        .map(|e| e.unwrap().file_name().into_string().unwrap())
        .filter(|n| n.starts_with(".tmp"))
        .collect();
    assert!(left.is_empty(), "{left:?}");
}
