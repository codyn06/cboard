use super::*;
use base64::engine::general_purpose::STANDARD;
use minisign::KeyPair;
use sha2::{Digest, Sha256};
use std::{
    collections::HashMap,
    io::{Cursor, Read, Write},
    net::TcpListener,
    sync::{Arc, Mutex},
};

const FILE: &str = "cboard-linux-x86_64.AppImage";
const BODY: &[u8] = b"the new cboard, pretend it is large";

/// A key pair made for one test.
struct Signer(KeyPair);

impl Signer {
    fn new() -> Self {
        Self(KeyPair::generate_unencrypted_keypair().unwrap())
    }

    /// As `plugins.updater.pubkey` holds it: the `.pub` file, in base64.
    fn public_key(&self) -> String {
        STANDARD.encode(self.0.pk.clone().to_box().unwrap().into_string())
    }

    /// As `cargo packager signer sign` writes a `.sig` file.
    fn sign(&self, bytes: &[u8]) -> String {
        let signature = minisign::sign(None, &self.0.sk, Cursor::new(bytes), None, None).unwrap();
        STANDARD.encode(signature.into_string())
    }
}

#[derive(Clone)]
struct Reply {
    status: u16,
    location: Option<String>,
    body: Vec<u8>,
    /// Leave out `content-length`, so the body ends when the connection does.
    unsized_body: bool,
    /// What `content-length` claims, when not the truth.
    claim: Option<usize>,
}

fn ok(body: impl Into<Vec<u8>>) -> Reply {
    Reply {
        status: 200,
        location: None,
        body: body.into(),
        unsized_body: false,
        claim: None,
    }
}

/// A stand-in for GitHub's release downloads.
struct Server {
    base: String,
    replies: Arc<Mutex<HashMap<String, Reply>>>,
    seen: Arc<Mutex<Vec<String>>>,
}

impl Server {
    fn start() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let replies: Arc<Mutex<HashMap<String, Reply>>> = Arc::default();
        let seen: Arc<Mutex<Vec<String>>> = Arc::default();
        let (all, asked) = (Arc::clone(&replies), Arc::clone(&seen));
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let Ok(mut stream) = stream else { break };
                let mut request = Vec::new();
                let mut buf = [0; 1024];
                while !request.windows(4).any(|w| w == b"\r\n\r\n") {
                    match stream.read(&mut buf) {
                        Ok(0) | Err(_) => break,
                        Ok(n) => request.extend_from_slice(&buf[..n]),
                    }
                }
                let request = String::from_utf8_lossy(&request).into_owned();
                let path = request.split_whitespace().nth(1).unwrap_or("").to_owned();
                asked.lock().unwrap().push(path.clone());
                let reply = all.lock().unwrap().get(&path).cloned();
                let reply = reply.unwrap_or(Reply {
                    status: 404,
                    ..ok("")
                });
                let mut head = format!("HTTP/1.1 {} X\r\nconnection: close\r\n", reply.status);
                if let Some(to) = &reply.location {
                    head.push_str(&format!("location: {to}\r\n"));
                }
                if !reply.unsized_body {
                    let length = reply.claim.unwrap_or(reply.body.len());
                    head.push_str(&format!("content-length: {length}\r\n"));
                }
                head.push_str("\r\n");
                let _ = stream.write_all(head.as_bytes());
                let _ = stream.write_all(&reply.body);
            }
        });
        Self {
            base,
            replies,
            seen,
        }
    }

    fn put(&self, path: &str, reply: Reply) {
        self.replies.lock().unwrap().insert(path.to_owned(), reply);
    }

    fn drop_path(&self, path: &str) {
        self.replies.lock().unwrap().remove(path);
    }

    fn seen(&self) -> Vec<String> {
        self.seen.lock().unwrap().clone()
    }
}

fn sha(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

fn manifest(version: &str, file: &str, size: u64, sha256: &str) -> String {
    format!(
        r#"{{"format":1,"version":"{version}","platforms":{{"linux-x86_64":{{"file":"{file}","size":{size},"sha256":"{sha256}"}}}}}}"#
    )
}

/// A release of 2.0.0, seen by an installed 1.0.0.
struct Release {
    server: Server,
    signer: Signer,
    source: Source,
    staging: tempfile::TempDir,
}

impl Release {
    fn new() -> Self {
        let server = Server::start();
        let signer = Signer::new();
        let source = Source {
            base: server.base.clone(),
            public_key: signer.public_key(),
            platform: "linux-x86_64".into(),
            installed: "1.0.0".into(),
        };
        let release = Self {
            server,
            signer,
            source,
            staging: tempfile::tempdir().unwrap(),
        };
        release.publish(&manifest("2.0.0", FILE, BODY.len() as u64, &sha(BODY)));
        release.server.put(&format!("/v2.0.0/{FILE}"), ok(BODY));
        release
    }

    /// Serves `manifest` with a good signature over it.
    fn publish(&self, manifest: &str) {
        self.server.put("/v2.0.0/update.json", ok(manifest));
        self.server.put(
            "/v2.0.0/update.json.sig",
            ok(self.signer.sign(manifest.as_bytes())),
        );
    }

    fn staging(&self) -> std::path::PathBuf {
        self.staging.path().join("updates")
    }

    fn get(&self, version: &str) -> Result<Downloaded, Error> {
        run(download(&self.source, version, &self.staging(), |_, _| {}))
    }

    /// Asserts that the download is refused for a reason that says `why`, leaving nothing behind.
    fn refused(&self, why: &str) {
        let got = self.get("2.0.0");
        let Err(Error::Failed(reason)) = &got else {
            panic!("expected a refusal about {why:?}, got {got:?}");
        };
        assert!(reason.contains(why), "{reason:?} does not say {why:?}");
        assert_eq!(files(&self.staging()), Vec::<PathBuf>::new(), "{why}");
    }

    fn file_asked(&self) -> bool {
        self.server.seen().iter().any(|p| p.ends_with(FILE))
    }
}

fn run<T>(future: impl std::future::Future<Output = T>) -> T {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
        .block_on(future)
}

fn files(dir: &Path) -> Vec<PathBuf> {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    entries
        .flatten()
        .flat_map(|e| {
            let path = e.path();
            if path.is_dir() {
                files(&path)
            } else {
                vec![path]
            }
        })
        .collect()
}

#[test]
fn a_signed_release_is_downloaded_with_progress() {
    let release = Release::new();
    let mut progress = Vec::new();
    let got = run(download(
        &release.source,
        "2.0.0",
        &release.staging(),
        |done, total| progress.push((done, total)),
    ))
    .unwrap();
    assert_eq!(std::fs::read(&got.path).unwrap(), BODY);
    assert_eq!(got.path.file_name().unwrap(), FILE);
    assert!(got.path.starts_with(release.staging()));
    assert_eq!(files(&release.staging()), std::slice::from_ref(&got.path));
    assert_eq!(
        progress.last(),
        Some(&(BODY.len() as u64, BODY.len() as u64))
    );
    assert_eq!(got.check(), Ok(()));
    assert_eq!(
        release.server.seen(),
        [
            "/v2.0.0/update.json".to_owned(),
            "/v2.0.0/update.json.sig".to_owned(),
            format!("/v2.0.0/{FILE}"),
        ]
    );
}

#[test]
fn a_file_changed_after_the_download_fails_the_last_check() {
    let release = Release::new();
    let got = release.get("2.0.0").unwrap();
    let mut other = BODY.to_vec();
    other[0] ^= 1;
    std::fs::write(&got.path, other).unwrap();
    assert!(got.check().is_err());
    std::fs::remove_file(&got.path).unwrap();
    assert!(got.check().is_err());
}

#[test]
fn old_and_partial_downloads_are_removed_and_the_folder_is_never_the_same() {
    let release = Release::new();
    std::fs::create_dir_all(release.staging().join("abandoned")).unwrap();
    std::fs::write(release.staging().join("abandoned/x.part"), "half").unwrap();
    let first = release.get("2.0.0").unwrap();
    assert_eq!(files(&release.staging()), std::slice::from_ref(&first.path));
    let second = release.get("2.0.0").unwrap();
    assert_ne!(first.path, second.path);
    assert_eq!(files(&release.staging()), [second.path]);
}

#[test]
fn a_signature_by_another_key_is_refused() {
    let release = Release::new();
    let text = manifest("2.0.0", FILE, BODY.len() as u64, &sha(BODY));
    release.server.put(
        "/v2.0.0/update.json.sig",
        ok(Signer::new().sign(text.as_bytes())),
    );
    release.refused("signature");
    assert!(!release.file_asked());
}

#[test]
fn a_manifest_changed_after_signing_is_refused_before_it_is_read() {
    let release = Release::new();
    for changed in [
        manifest("2.0.0", FILE, BODY.len() as u64, &sha(b"other")),
        "not json".to_owned(),
    ] {
        release.server.put("/v2.0.0/update.json", ok(changed));
        release.refused("signature");
    }
    release
        .server
        .put("/v2.0.0/update.json.sig", ok("not a signature"));
    release.refused("signature");
    assert!(!release.file_asked());
}

#[test]
fn a_release_without_a_signed_update_file_says_so() {
    for missing in ["/v2.0.0/update.json", "/v2.0.0/update.json.sig"] {
        let release = Release::new();
        release.server.drop_path(missing);
        assert_eq!(release.get("2.0.0"), Err(Error::NoUpdateFile), "{missing}");
        assert!(!release.file_asked());
    }
    let mut release = Release::new();
    release.source.platform = "linux-riscv64".into();
    assert_eq!(release.get("2.0.0"), Err(Error::NoUpdateFile));
}

#[test]
fn an_old_signed_manifest_cannot_be_served_as_a_newer_release() {
    let release = Release::new();
    release.publish(&manifest("1.5.0", FILE, BODY.len() as u64, &sha(BODY)));
    release.refused("1.5.0");
    assert!(!release.file_asked());
}

#[test]
fn only_a_newer_full_release_is_accepted() {
    for (installed, offered) in [
        ("2.0.0", "2.0.0"),
        ("3.0.0", "2.0.0"),
        ("1.0.0", "2.0.0-rc.1"),
        ("1.0.0", "../2.0.0"),
    ] {
        let mut release = Release::new();
        release.source.installed = installed.into();
        let got = release.get(offered);
        assert!(matches!(got, Err(Error::Failed(_))), "{offered}: {got:?}");
        assert_eq!(release.server.seen(), Vec::<String>::new(), "{offered}");
    }
}

#[test]
fn a_file_name_with_a_path_in_it_is_refused() {
    let release = Release::new();
    for name in [
        "../cboard-linux-x86_64.AppImage",
        "a/b.AppImage",
        r"a\\b.AppImage",
        "C:b.AppImage",
        ".hidden.AppImage",
        "a%2fb.AppImage",
        "http://example.invalid/b.AppImage",
        "b.msi",
        "",
    ] {
        release.publish(&manifest("2.0.0", name, BODY.len() as u64, &sha(BODY)));
        release.refused("file name");
    }
    assert!(!release.file_asked());
}

#[test]
fn a_declared_size_over_the_limit_is_refused() {
    let release = Release::new();
    for size in [MAX_SIZE + 1, u64::MAX, 0] {
        release.publish(&manifest("2.0.0", FILE, size, &sha(BODY)));
        release.refused("size");
    }
    assert!(!release.file_asked());
}

#[test]
fn a_file_that_is_not_the_signed_one_is_refused() {
    let release = Release::new();
    let path = format!("/v2.0.0/{FILE}");
    let mut other = BODY.to_vec();
    other[0] ^= 1;
    release.server.put(&path, ok(other));
    release.refused("does not match");
    release.server.put(&path, ok(&BODY[..10]));
    release.refused("incomplete");
    release.server.put(
        &path,
        Reply {
            claim: Some(BODY.len()),
            ..ok(&BODY[..10])
        },
    );
    release.refused("download");
    let long = BODY.repeat(3);
    release.server.put(&path, ok(long.clone()));
    release.refused("larger");
    release.server.put(
        &path,
        Reply {
            unsized_body: true,
            ..ok(long)
        },
    );
    release.refused("larger");
    release.server.drop_path(&path);
    release.refused("404");
}

#[test]
fn an_oversized_manifest_is_refused() {
    let release = Release::new();
    release.publish(&" ".repeat(100_000));
    release.refused("larger");
}

#[test]
fn redirects_stay_on_https() {
    let https = DOWNLOAD_BASE;
    assert!(redirect_allowed(
        https,
        "https://objects.githubusercontent.com/a"
    ));
    for next in [
        "http://objects.githubusercontent.com/a",
        "http://127.0.0.1:9/a",
        "file:///etc/passwd",
        "nonsense",
    ] {
        assert!(!redirect_allowed(https, next), "{next}");
    }
    // A test's own loopback server.
    assert!(redirect_allowed(
        "http://127.0.0.1:1",
        "http://127.0.0.1:2/a"
    ));
    assert!(!redirect_allowed(
        "http://127.0.0.1:1",
        "http://example.invalid/a"
    ));
}

#[test]
fn a_download_follows_an_allowed_redirect_and_no_other() {
    let release = Release::new();
    let path = format!("/v2.0.0/{FILE}");
    let to = |location: String| Reply {
        status: 302,
        location: Some(location),
        ..ok("")
    };
    release.server.put("/elsewhere", ok(BODY));
    release
        .server
        .put(&path, to(format!("{}/elsewhere", release.server.base)));
    assert!(release.get("2.0.0").is_ok());
    std::fs::remove_dir_all(release.staging()).unwrap();
    release
        .server
        .put(&path, to("http://example.invalid/elsewhere".into()));
    release.refused("redirect");
}

#[test]
fn a_cancelled_download_leaves_nothing_and_can_be_tried_again() {
    let release = Release::new();
    let path = format!("/v2.0.0/{FILE}");
    release.server.put(
        &path,
        Reply {
            claim: Some(BODY.len()),
            ..ok(&BODY[..10])
        },
    );
    let staging = release.staging();
    run(async {
        let (first_bytes, started) = tokio::sync::oneshot::channel();
        let mut first_bytes = Some(first_bytes);
        let going = download(&release.source, "2.0.0", &staging, |done, _| {
            if done > 0 {
                if let Some(tell) = first_bytes.take() {
                    let _ = tell.send(());
                }
            }
        });
        tokio::select! {
            biased;
            _ = started => {}
            _ = going => {}
        }
    });
    assert_eq!(files(&staging), Vec::<PathBuf>::new());
    release.server.put(&path, ok(BODY));
    assert!(release.get("2.0.0").is_ok());
}

/// The files of a release, as the workflow collects them.
fn built(dir: &Path) {
    for name in [
        "cboard-windows-x86_64.msi",
        "cboard-macos-aarch64.app.tar.gz",
        "cboard-macos-x86_64.app.tar.gz",
        "cboard-linux-x86_64.AppImage",
    ] {
        std::fs::write(dir.join(name), name).unwrap();
    }
}

#[test]
fn the_release_manifest_is_what_the_app_accepts() {
    let dir = tempfile::tempdir().unwrap();
    built(dir.path());
    write_manifest(dir.path(), "2.0.0").unwrap();
    let signer = Signer::new();
    let text = std::fs::read(dir.path().join(MANIFEST)).unwrap();
    std::fs::write(dir.path().join(SIGNATURE), signer.sign(&text)).unwrap();
    check_release(dir.path(), "2.0.0", &signer.public_key()).unwrap();

    assert!(check_release(dir.path(), "2.0.0", &Signer::new().public_key()).is_err());
    assert!(check_release(dir.path(), "2.0.1", &signer.public_key()).is_err());
    std::fs::write(dir.path().join("cboard-windows-x86_64.msi"), "changed").unwrap();
    assert!(check_release(dir.path(), "2.0.0", &signer.public_key()).is_err());

    // Each app finds its own file in it.
    let text = String::from_utf8(text).unwrap();
    for (platform, file) in [
        ("windows-x86_64", "cboard-windows-x86_64.msi"),
        ("macos-aarch64", "cboard-macos-aarch64.app.tar.gz"),
        ("macos-x86_64", "cboard-macos-x86_64.app.tar.gz"),
        ("linux-x86_64", "cboard-linux-x86_64.AppImage"),
    ] {
        let value: serde_json::Value = serde_json::from_str(&text).unwrap();
        assert_eq!(value["platforms"][platform]["file"], file);
        assert_eq!(value["platforms"][platform]["sha256"], sha(file.as_bytes()));
    }
}

#[test]
fn a_release_missing_a_platform_gets_no_manifest() {
    let dir = tempfile::tempdir().unwrap();
    built(dir.path());
    std::fs::remove_file(dir.path().join("cboard-linux-x86_64.AppImage")).unwrap();
    assert!(write_manifest(dir.path(), "2.0.0").is_err());
    assert!(!dir.path().join(MANIFEST).exists());
    built(dir.path());
    assert!(write_manifest(dir.path(), "2.0.0-rc.1").is_err());
}

#[test]
fn the_built_in_key_is_a_minisign_key() {
    let text = String::from_utf8(STANDARD.decode(PUBLIC_KEY).unwrap()).unwrap();
    minisign_verify::PublicKey::decode(&text).unwrap();
}
