//! The signed update file of a release, and downloading what it names.
//!
//! A release carries `update.json` and `update.json.sig`: one signature over the version and over
//! the size and SHA-256 of each platform's file. The signature is what `cargo packager signer sign`
//! writes, checked against a key built into the app.
//!
//! INV: nothing from a release is used before the signature over the exact bytes of `update.json`
//! holds, and a downloaded file is kept only when its size and SHA-256 are the signed ones.

use std::{
    collections::BTreeMap,
    fs::File,
    io::{Read, Write},
    path::{Path, PathBuf},
    time::Duration,
};

use base64::{engine::general_purpose::STANDARD, Engine as _};
use minisign_verify::{PublicKey, Signature};
use reqwest::{redirect, StatusCode, Url};
use semver::Version;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::is_older;

/// Where releases are downloaded from. The update file never says where to fetch anything.
pub const DOWNLOAD_BASE: &str = "https://github.com/codyn06/cboard/releases/download";
/// Releases are signed with the private half of this minisign key. A fork needs its own.
pub const PUBLIC_KEY: &str = "dW50cnVzdGVkIGNvbW1lbnQ6IG1pbmlzaWduIHB1YmxpYyBrZXk6IEU1OTVCMDQ1NzY0OEM0MEUKUldRT3hFaDJSYkNWNVM5WHIyb3JVek5uMklBTjBEMUxGajk4Q1RybkhtNHpYQzdNdGJ1anZ4OXoK";
pub const MANIFEST: &str = "update.json";
pub const SIGNATURE: &str = "update.json.sig";
/// The largest file the app will download.
pub const MAX_SIZE: u64 = 512 * 1024 * 1024;

const FORMAT: u32 = 1;
const MAX_MANIFEST: u64 = 64 * 1024;
const MAX_REDIRECTS: usize = 10;
const CONNECT_TIMEOUT: Duration = Duration::from_secs(15);
/// The longest a download may stand still.
const READ_TIMEOUT: Duration = Duration::from_secs(30);

/// What a release holds for each platform, named as `release.yml` publishes it.
const FILES: [(&str, &str); 4] = [
    ("windows-x86_64", "cboard-windows-x86_64.msi"),
    ("macos-aarch64", "cboard-macos-aarch64.app.tar.gz"),
    ("macos-x86_64", "cboard-macos-x86_64.app.tar.gz"),
    ("linux-x86_64", "cboard-linux-x86_64.AppImage"),
];

/// Whose releases to read, and for which installed app.
#[derive(Debug, Clone)]
pub struct Source {
    /// Releases are at `<base>/v<version>/<file>`.
    pub base: String,
    /// The `.pub` file of the signing key, in base64.
    pub public_key: String,
    /// `<os>-<arch>`, as Rust names them.
    pub platform: String,
    pub installed: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Error {
    /// The release has no signed file for this platform.
    NoUpdateFile,
    /// Why, in words for the user.
    Failed(String),
}

fn failed(reason: impl Into<String>) -> Error {
    Error::Failed(reason.into())
}

#[derive(Serialize, Deserialize)]
struct Manifest {
    format: u32,
    version: String,
    platforms: BTreeMap<String, Asset>,
}

#[derive(Debug, Serialize, Deserialize)]
struct Asset {
    file: String,
    size: u64,
    sha256: String,
}

/// A downloaded file that matched the signed size and SHA-256.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Downloaded {
    pub path: PathBuf,
    pub size: u64,
    /// Lowercase hex.
    pub sha256: String,
}

impl Downloaded {
    /// Reads the file again. To be called right before it is used.
    pub fn check(&self) -> Result<(), String> {
        let (size, sha256) =
            digest(&self.path).map_err(|e| format!("The downloaded file cannot be read: {e}."))?;
        if size != self.size || sha256 != self.sha256 {
            return Err("The downloaded file changed after it was checked.".to_owned());
        }
        Ok(())
    }
}

fn digest(path: &Path) -> std::io::Result<(u64, String)> {
    let mut file = File::open(path)?;
    let (mut hash, mut size) = (Sha256::new(), 0u64);
    let mut buf = vec![0; 64 * 1024];
    loop {
        let n = file.read(&mut buf)?;
        if n == 0 {
            return Ok((size, hex(&hash.finalize())));
        }
        hash.update(&buf[..n]);
        size += n as u64;
    }
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn check_signature(bytes: &[u8], signature: &[u8], public_key: &str) -> Result<(), Error> {
    let text = |base64: &[u8]| {
        let bytes = STANDARD.decode(base64.trim_ascii()).ok()?;
        String::from_utf8(bytes).ok()
    };
    let verify = || {
        let key = PublicKey::decode(&text(public_key.as_bytes())?).ok()?;
        let signature = Signature::decode(&text(signature)?).ok()?;
        key.verify(bytes, &signature, false).ok()
    };
    verify().ok_or_else(|| failed("The signature of the update file is not valid."))
}

/// A bare file name of the kind `platform` installs.
fn is_file_name(name: &str, platform: &str) -> bool {
    let kind = match platform.split('-').next() {
        Some("windows") => ".msi",
        Some("macos") => ".app.tar.gz",
        _ => ".AppImage",
    };
    name.len() <= 128
        && !name.starts_with('.')
        && name.ends_with(kind)
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
}

/// The file for `source.platform`, when `manifest` is signed and is the one of release `version`.
fn read_manifest(
    manifest: &[u8],
    signature: &[u8],
    source: &Source,
    version: &str,
) -> Result<Asset, Error> {
    check_signature(manifest, signature, &source.public_key)?;
    let unreadable = || failed("The update file cannot be read by this version of cboard.");
    let mut manifest: Manifest = serde_json::from_slice(manifest).map_err(|_| unreadable())?;
    if manifest.format != FORMAT {
        return Err(unreadable());
    }
    if manifest.version != version {
        return Err(failed(format!(
            "The update file is for version {}, not {version}.",
            manifest.version
        )));
    }
    let asset = manifest
        .platforms
        .remove(&source.platform)
        .ok_or(Error::NoUpdateFile)?;
    if !is_file_name(&asset.file, &source.platform) {
        return Err(failed(
            "The update file has a file name that is not allowed.",
        ));
    }
    if asset.size == 0 || asset.size > MAX_SIZE {
        return Err(failed(
            "The update file declares a size that is not allowed.",
        ));
    }
    Ok(asset)
}

/// Whether a redirect from a release at `base` may go to `next`: HTTPS only. A `base` that is not
/// HTTPS is a test's own server, which may also send to the loopback address.
pub fn redirect_allowed(base: &str, next: &str) -> bool {
    let Ok(next) = Url::parse(next) else {
        return false;
    };
    next.scheme() == "https"
        || (!base.starts_with("https:")
            && next.scheme() == "http"
            && next.host_str() == Some("127.0.0.1"))
}

fn client(base: &str) -> Result<reqwest::Client, Error> {
    let base = base.to_owned();
    let policy = redirect::Policy::custom(move |attempt| {
        if attempt.previous().len() >= MAX_REDIRECTS {
            attempt.error("too many redirects")
        } else if !redirect_allowed(&base, attempt.url().as_str()) {
            attempt.error("a redirect that is not HTTPS")
        } else {
            attempt.follow()
        }
    });
    reqwest::Client::builder()
        .user_agent(concat!("cboard/", env!("CARGO_PKG_VERSION")))
        .redirect(policy)
        .connect_timeout(CONNECT_TIMEOUT)
        .read_timeout(READ_TIMEOUT)
        .build()
        .map_err(|e| failed(format!("Cannot start the download: {e}.")))
}

fn network(e: reqwest::Error) -> Error {
    if e.is_redirect() {
        failed("The download was sent to a redirect that is not allowed.")
    } else if e.is_timeout() {
        failed("The download stopped answering.")
    } else {
        failed("The download did not work. Check your connection.")
    }
}

/// The answer to `url`, or None for a 404.
async fn request(client: &reqwest::Client, url: &str) -> Result<Option<reqwest::Response>, Error> {
    let response = client.get(url).send().await.map_err(network)?;
    let status = response.status();
    if status == StatusCode::NOT_FOUND {
        return Ok(None);
    }
    if !status.is_success() {
        return Err(failed(format!(
            "The download failed: HTTP {}.",
            status.as_u16()
        )));
    }
    Ok(Some(response))
}

fn too_large() -> Error {
    failed("The download is larger than the update file says.")
}

async fn fetch_small(client: &reqwest::Client, url: &str) -> Result<Vec<u8>, Error> {
    let mut response = request(client, url).await?.ok_or(Error::NoUpdateFile)?;
    let mut body = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(network)? {
        if body.len() as u64 + chunk.len() as u64 > MAX_MANIFEST {
            return Err(failed("The update file is larger than allowed."));
        }
        body.extend_from_slice(&chunk);
    }
    Ok(body)
}

/// Removes every earlier download. `staging` holds nothing else.
pub fn clean(staging: &Path) {
    let Ok(entries) = std::fs::read_dir(staging) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if entry.file_type().is_ok_and(|t| t.is_dir()) {
            let _ = std::fs::remove_dir_all(path);
        } else {
            let _ = std::fs::remove_file(path);
        }
    }
}

/// A folder of its own with a name nobody can guess, removed again unless kept.
struct Attempt {
    dir: PathBuf,
    keep: bool,
}

impl Attempt {
    fn new(staging: &Path) -> Result<Self, String> {
        std::fs::create_dir_all(staging).map_err(|e| e.to_string())?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(staging, std::fs::Permissions::from_mode(0o700))
                .map_err(|e| e.to_string())?;
        }
        let mut name = [0; 16];
        getrandom::fill(&mut name).map_err(|e| e.to_string())?;
        let dir = staging.join(hex(&name));
        std::fs::create_dir(&dir).map_err(|e| e.to_string())?;
        Ok(Self { dir, keep: false })
    }
}

impl Drop for Attempt {
    fn drop(&mut self) {
        if !self.keep {
            let _ = std::fs::remove_dir_all(&self.dir);
        }
    }
}

/// Downloads release `version` into `staging`, calling `progress` with the bytes so far and the
/// total. Dropping the future cancels it. Nothing is left behind unless it succeeds.
pub async fn download(
    source: &Source,
    version: &str,
    staging: &Path,
    mut progress: impl FnMut(u64, u64),
) -> Result<Downloaded, Error> {
    let full = Version::parse(version).is_ok_and(|v| v.pre.is_empty());
    if !full || !is_older(&source.installed, version) {
        return Err(failed(format!(
            "Version {version} is not a newer release than {}.",
            source.installed
        )));
    }
    clean(staging);
    let client = client(&source.base)?;
    let release = format!("{}/v{version}", source.base);
    let manifest = fetch_small(&client, &format!("{release}/{MANIFEST}")).await?;
    let signature = fetch_small(&client, &format!("{release}/{SIGNATURE}")).await?;
    let asset = read_manifest(&manifest, &signature, source, version)?;

    let save = |e: std::io::Error| failed(format!("The download cannot be saved: {e}."));
    let mut attempt =
        Attempt::new(staging).map_err(|e| failed(format!("The download cannot be saved: {e}.")))?;
    let part = attempt.dir.join(format!("{}.part", asset.file));
    let mut file = File::options()
        .write(true)
        .create_new(true)
        .open(&part)
        .map_err(save)?;

    let mut response = request(&client, &format!("{release}/{}", asset.file))
        .await?
        .ok_or_else(|| failed("The download failed: HTTP 404."))?;
    if response.content_length().is_some_and(|n| n > asset.size) {
        return Err(too_large());
    }
    let (mut hash, mut done) = (Sha256::new(), 0u64);
    progress(done, asset.size);
    while let Some(chunk) = response.chunk().await.map_err(network)? {
        done += chunk.len() as u64;
        if done > asset.size {
            return Err(too_large());
        }
        hash.update(&chunk);
        file.write_all(&chunk).map_err(save)?;
        progress(done, asset.size);
    }
    if done != asset.size {
        return Err(failed("The download is incomplete."));
    }
    if hex(&hash.finalize()) != asset.sha256 {
        return Err(failed(
            "The downloaded file does not match the signed update file.",
        ));
    }
    file.sync_all().map_err(save)?;
    drop(file);
    let path = attempt.dir.join(&asset.file);
    std::fs::rename(&part, &path).map_err(save)?;
    attempt.keep = true;
    Ok(Downloaded {
        path,
        size: asset.size,
        sha256: asset.sha256,
    })
}

/// Writes `update.json` for the release files in `dir`. All of them have to be there.
pub fn write_manifest(dir: &Path, version: &str) -> Result<(), String> {
    if !Version::parse(version).is_ok_and(|v| v.pre.is_empty()) {
        return Err(format!("{version} is not a full release version"));
    }
    let mut platforms = BTreeMap::new();
    for (platform, file) in FILES {
        let (size, sha256) = digest(&dir.join(file)).map_err(|e| format!("{file}: {e}"))?;
        if size == 0 || size > MAX_SIZE {
            return Err(format!("{file}: {size} bytes is not an allowed size"));
        }
        let asset = Asset {
            file: file.to_owned(),
            size,
            sha256,
        };
        platforms.insert(platform.to_owned(), asset);
    }
    let manifest = Manifest {
        format: FORMAT,
        version: version.to_owned(),
        platforms,
    };
    let text = serde_json::to_string_pretty(&manifest).map_err(|e| e.to_string())?;
    std::fs::write(dir.join(MANIFEST), text + "\n").map_err(|e| e.to_string())
}

/// What an app would conclude about the release files in `dir`, so that a release is only
/// published when its update file works.
pub fn check_release(dir: &Path, version: &str, public_key: &str) -> Result<(), String> {
    let read = |name: &str| std::fs::read(dir.join(name)).map_err(|e| format!("{name}: {e}"));
    let (manifest, signature) = (read(MANIFEST)?, read(SIGNATURE)?);
    for (platform, _) in FILES {
        let source = Source {
            base: String::new(),
            public_key: public_key.to_owned(),
            platform: platform.to_owned(),
            installed: String::new(),
        };
        let asset =
            read_manifest(&manifest, &signature, &source, version).map_err(|e| match e {
                Error::NoUpdateFile => format!("no entry for {platform}"),
                Error::Failed(reason) => reason,
            })?;
        Downloaded {
            path: dir.join(&asset.file),
            size: asset.size,
            sha256: asset.sha256,
        }
        .check()
        .map_err(|e| format!("{}: {e}", asset.file))?;
    }
    Ok(())
}

#[cfg(test)]
mod tests;
