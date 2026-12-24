//! Browser (device) login for `cboard connect`: the CLI asks the server for a code, the owner
//! approves it in the browser and picks the project, and the token comes back encrypted to a key
//! that never leaves this process (`cboard-device-v1`: X25519 + HKDF-SHA256 + AES-256-GCM).
//! Port of `scripts/cboard-kit/device.js`. Never logs or prints the token.
//! LEGACY hosted client (see `kit`): the server in this repository has no `/v1/device` routes.

use std::sync::Arc;
use std::time::Duration;

use aes_gcm::aead::{Aead, KeyInit, Payload};
use aes_gcm::{Aes256Gcm, Nonce};
use base64::Engine;
use hkdf::Hkdf;
use regex::Regex;
use serde_json::{json, Value};
use sha2::Sha256;
use x25519_dalek::{PublicKey, StaticSecret};

use super::mcp::http_client;
use super::util::{js_number, js_str};
use super::wait::{retry_wake, SleepFn, Transient, WakeOptions};
use crate::api::Token;

const SCHEME: &str = "cboard-device-v1";
const UNSUPPORTED: &str = "this server does not support browser login; use --project <id> and a token (see docs/guides/using-cboard.md)";
const REQUEST_TIMEOUT: Duration = Duration::from_secs(30);
const OPEN_TIMEOUT: Duration = Duration::from_secs(120);

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeviceError {
    pub message: String,
    /// Network failure or 5xx: worth retrying.
    pub transient: bool,
}

impl DeviceError {
    fn new(message: impl Into<String>, transient: bool) -> Self {
        Self {
            message: message.into(),
            transient,
        }
    }
    fn fatal(message: impl Into<String>) -> Self {
        Self::new(message, false)
    }
}

impl std::fmt::Display for DeviceError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for DeviceError {}

impl Transient for DeviceError {
    fn is_transient(&self) -> bool {
        self.transient
    }
}

/// Node's lenient `Buffer.from(text, "base64url")`: either alphabet, padding and junk ignored.
fn base64url_decode(text: &str) -> Vec<u8> {
    let mut clean: String = text
        .chars()
        .filter_map(|c| match c {
            'A'..='Z' | 'a'..='z' | '0'..='9' | '-' | '_' => Some(c),
            '+' => Some('-'),
            '/' => Some('_'),
            _ => None,
        })
        .collect();
    if clean.len() % 4 == 1 {
        clean.pop();
    }
    let engine = base64::engine::GeneralPurpose::new(
        &base64::alphabet::URL_SAFE,
        base64::engine::GeneralPurposeConfig::new()
            .with_decode_allow_trailing_bits(true)
            .with_decode_padding_mode(base64::engine::DecodePaddingMode::RequireNone),
    );
    engine.decode(clean).unwrap_or_default()
}

fn base64url(bytes: &[u8]) -> String {
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(bytes)
}

fn derive_key(shared: &[u8; 32]) -> Option<[u8; 32]> {
    let mut key = [0u8; 32];
    Hkdf::<Sha256>::new(Some(&[]), shared)
        .expand(SCHEME.as_bytes(), &mut key)
        .ok()?;
    Some(key)
}

/// Decrypts `encrypted` (base64url of serverPub[32] | iv[12] | ciphertext | tag[16]).
pub fn decrypt_token(secret: &StaticSecret, encrypted: &str) -> Result<String, DeviceError> {
    let raw = base64url_decode(encrypted);
    if raw.len() < 32 + 12 + 16 + 1 {
        return Err(DeviceError::fatal("the server sent a malformed token"));
    }
    let undecryptable = || DeviceError::fatal("could not decrypt the token the server sent");
    let mut server_public = [0u8; 32];
    server_public.copy_from_slice(&raw[..32]);
    let shared = secret.diffie_hellman(&PublicKey::from(server_public));
    // Node refuses an all-zero shared secret (a low-order point); so do we.
    if !shared.was_contributory() {
        return Err(undecryptable());
    }
    let key = derive_key(shared.as_bytes()).ok_or_else(undecryptable)?;
    let cipher = Aes256Gcm::new_from_slice(&key).map_err(|_| undecryptable())?;
    let plain = cipher
        .decrypt(
            Nonce::from_slice(&raw[32..44]),
            Payload {
                msg: &raw[44..],
                aad: SCHEME.as_bytes(),
            },
        )
        .map_err(|_| undecryptable())?;
    Ok(String::from_utf8_lossy(&plain).into_owned())
}

/// The server half of the scheme (also what the tests' fake server uses): encrypts `plain` to the
/// client's public key with the given ephemeral `server_secret` and `iv`.
pub fn encrypt_token(
    client_public: [u8; 32],
    server_secret: [u8; 32],
    iv: [u8; 12],
    plain: &str,
) -> Result<String, DeviceError> {
    let secret = StaticSecret::from(server_secret);
    let shared = secret.diffie_hellman(&PublicKey::from(client_public));
    let failed = || DeviceError::fatal("could not encrypt the token");
    let key = derive_key(shared.as_bytes()).ok_or_else(failed)?;
    let cipher = Aes256Gcm::new_from_slice(&key).map_err(|_| failed())?;
    let sealed = cipher
        .encrypt(
            Nonce::from_slice(&iv),
            Payload {
                msg: plain.as_bytes(),
                aad: SCHEME.as_bytes(),
            },
        )
        .map_err(|_| failed())?;
    let mut blob = PublicKey::from(&secret).as_bytes().to_vec();
    blob.extend_from_slice(&iv);
    blob.extend_from_slice(&sealed); // ciphertext | tag
    Ok(base64url(&blob))
}

/// Best effort: open the URL in the default browser without a shell. Never fails.
pub fn open_browser(url: &str) {
    let Ok(parsed) = reqwest::Url::parse(url) else {
        return;
    };
    if parsed.scheme() != "https" && parsed.scheme() != "http" {
        return;
    }
    let (program, args): (&str, Vec<&str>) = if cfg!(windows) {
        (
            "rundll32",
            vec!["url.dll,FileProtocolHandler", parsed.as_str()],
        )
    } else if cfg!(target_os = "macos") {
        ("open", vec![parsed.as_str()])
    } else {
        ("xdg-open", vec![parsed.as_str()])
    };
    let mut command = std::process::Command::new(program);
    command
        .args(args)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    }
    // Printing the URL is the fallback. The opener is not waited on, but reaped (and killed after
    // a timeout) by a helper thread.
    if let Ok(mut child) = command.spawn() {
        std::thread::spawn(move || {
            let started = std::time::Instant::now();
            while started.elapsed() < OPEN_TIMEOUT {
                if matches!(child.try_wait(), Ok(Some(_))) {
                    return;
                }
                std::thread::sleep(Duration::from_millis(200));
            }
            let _ = child.kill();
            let _ = child.wait();
        });
    }
}

struct Posted {
    status: u16,
    ok: bool,
    json: Option<Value>,
    retry_after: f64,
}

async fn post(
    client: &reqwest::Client,
    server: &str,
    path: &str,
    body: &Value,
) -> Result<Posted, DeviceError> {
    let res = client
        .post(format!("{server}{path}"))
        .timeout(REQUEST_TIMEOUT)
        .header(reqwest::header::ACCEPT, "application/json")
        .json(body)
        .send()
        .await
        .map_err(|_| DeviceError::new(format!("could not reach {server}"), true))?;
    let status = res.status();
    if status.as_u16() >= 500 {
        return Err(DeviceError::new(
            format!("{server} answered {}", status.as_u16()),
            true,
        ));
    }
    let retry_after = res
        .headers()
        .get(reqwest::header::RETRY_AFTER)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.trim().parse::<f64>().ok())
        .filter(|v| *v > 0.0)
        .unwrap_or(0.0);
    let json = res
        .bytes()
        .await
        .ok()
        .and_then(|b| serde_json::from_slice::<Value>(&b).ok());
    Ok(Posted {
        status: status.as_u16(),
        ok: status.is_success(),
        json,
        retry_after,
    })
}

pub type PrintFn = Arc<dyn Fn(&str) + Send + Sync>;
pub type OpenFn = Arc<dyn Fn(&str) + Send + Sync>;
pub type NowFn = Arc<dyn Fn() -> u64 + Send + Sync>;

/// `open: None` skips the browser. `sleep` and `now` (ms) are injectable for tests.
#[derive(Clone)]
pub struct DeviceOptions {
    /// The server origin; every request goes to `<server>/v1/device/...`.
    pub server: String,
    pub print: PrintFn,
    pub open: Option<OpenFn>,
    pub sleep: Option<SleepFn>,
    pub now: Option<NowFn>,
    pub wake_budget_ms: u64,
}

impl DeviceOptions {
    pub fn new(server: impl Into<String>) -> Self {
        Self {
            server: server.into(),
            print: Arc::new(|line| println!("{line}")),
            open: Some(Arc::new(open_browser)),
            sleep: None,
            now: None,
            wake_budget_ms: 0,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeviceLogin {
    pub token: Token,
    pub project_id: String,
    pub scopes: Vec<String>,
    pub expires_at: String,
}

fn wall_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as u64)
}

// A server-given interval below the floor (0, negative, NaN) is raised to it, never obeyed.
const MIN_INTERVAL: f64 = 1.0;
const MAX_RETRY_AFTER: f64 = 300.0;

fn floor(value: f64, fallback: f64) -> f64 {
    MIN_INTERVAL.max(if value.is_finite() { value } else { fallback })
}

/// Runs the device flow against `options.server` and returns the token and the chosen project.
pub async fn device_login(options: &DeviceOptions) -> Result<DeviceLogin, DeviceError> {
    let server = options.server.as_str();
    let now = || options.now.as_ref().map_or_else(wall_ms, |f| f()) as f64;
    let sleep = |ms: u64| async move {
        match &options.sleep {
            Some(sleep) => sleep(ms).await,
            None => tokio::time::sleep(Duration::from_millis(ms)).await,
        }
    };
    let print = &options.print;
    let mut seed = [0u8; 32];
    getrandom::fill(&mut seed).map_err(|_| DeviceError::fatal("could not generate a login key"))?;
    let secret = StaticSecret::from(seed);
    let client_public_key = base64url(PublicKey::from(&secret).as_bytes());
    let client = http_client();
    let print_wake = print.clone();
    let wake = WakeOptions {
        budget_ms: Some(options.wake_budget_ms),
        attempt_ms: None,
        on_wake: Some(Arc::new(move |m| print_wake(&format!("cboard: {m}")))),
        sleep: options.sleep.clone(),
        now: options.now.as_ref().map(|f| {
            let f = f.clone();
            Arc::new(move || f()) as Arc<dyn Fn() -> u64 + Send + Sync>
        }),
    };
    let body = json!({ "client_public_key": client_public_key });
    let started = retry_wake(|_| post(&client, server, "/v1/device/code", &body), &wake).await?;
    if started.status == 404 {
        return Err(DeviceError::fatal(UNSUPPORTED));
    }
    if started.status == 429 {
        return Err(DeviceError::fatal(
            "the server is rate limiting login requests; wait a minute and retry",
        ));
    }
    let grant = started.json.as_ref().filter(|g| g.is_object());
    let text = |key: &str| {
        grant
            .and_then(|g| g.get(key))
            .and_then(Value::as_str)
            .map(String::from)
    };
    let (Some(device_code), Some(user_code), Some(verification_uri), true) = (
        text("device_code"),
        text("user_code"),
        text("verification_uri"),
        started.ok,
    ) else {
        return Err(DeviceError::fatal(format!(
            "the server did not start a login (status {})",
            started.status
        )));
    };
    let grant = grant.cloned().unwrap_or(Value::Null);
    let expires_in = js_number(grant.get("expires_in"));
    let deadline = now() + (if expires_in > 0.0 { expires_in } else { 600.0 }) * 1000.0;
    let mut interval = floor(js_number(grant.get("interval")), 5.0);
    let url = text("verification_uri_complete").unwrap_or(verification_uri);
    print(&format!("Open {url}"));
    print(&format!(
        "and confirm the code {user_code} to connect this repository."
    ));
    // Only open a page on the server we are talking to; a mismatched origin is printed, never launched.
    let same_origin = matches!(
        (reqwest::Url::parse(&url), reqwest::Url::parse(server)),
        (Ok(a), Ok(b)) if a.origin() == b.origin()
    );
    if let (Some(open), true) = (&options.open, same_origin) {
        open(&url);
    }
    print("Waiting for approval in the browser...");

    let token_pattern = Regex::new(r"^cbp_[A-Za-z0-9_-]+$").expect("static regex");
    let poll_body = json!({ "device_code": device_code });
    loop {
        sleep((interval * 1000.0) as u64).await;
        if now() >= deadline {
            return Err(DeviceError::fatal(
                "the login code expired; run connect again",
            ));
        }
        let polled = match post(&client, server, "/v1/device/token", &poll_body).await {
            Ok(polled) => polled,
            Err(error) if error.transient => continue,
            Err(error) => return Err(error),
        };
        if polled.status == 429 {
            // Retry-After (seconds) wins over the blind back-off.
            interval = if polled.retry_after > 0.0 {
                interval.max(polled.retry_after.min(MAX_RETRY_AFTER))
            } else {
                interval + 5.0
            };
            continue;
        }
        let body = polled.json.as_ref().filter(|b| b.is_object());
        if let (true, Some(encrypted)) = (
            polled.ok,
            body.and_then(|b| b.get("encrypted_token"))
                .and_then(Value::as_str),
        ) {
            let body = body.cloned().unwrap_or(Value::Null);
            let token = decrypt_token(&secret, encrypted)?;
            if !token_pattern.is_match(&token) {
                return Err(DeviceError::fatal(
                    "the server returned a token in an unexpected format",
                ));
            }
            return Ok(DeviceLogin {
                token: Token::new(token),
                project_id: js_str(body.get("project_id")),
                scopes: body
                    .get("scopes")
                    .and_then(Value::as_array)
                    .map(|items| items.iter().map(|s| js_str(Some(s))).collect())
                    .unwrap_or_default(),
                expires_at: match body.get("expires_at") {
                    None | Some(Value::Null) => String::new(),
                    other => js_str(other),
                },
            });
        }
        let code = body.and_then(|b| b.get("error")).cloned();
        match code.as_ref().and_then(Value::as_str) {
            Some("authorization_pending") => {
                if let Some(n) = body
                    .and_then(|b| b.get("interval"))
                    .and_then(Value::as_f64)
                    .filter(|n| n.is_finite())
                {
                    interval = floor(n, interval);
                }
            }
            Some("slow_down") => {
                let given = js_number(body.and_then(|b| b.get("interval")));
                interval = if given >= 0.0 {
                    floor(given, interval)
                } else {
                    interval + 5.0
                };
                if polled.retry_after > 0.0 {
                    interval = interval.max(polled.retry_after.min(MAX_RETRY_AFTER));
                }
            }
            Some("expired_token") => {
                return Err(DeviceError::fatal(
                    "the login code expired; run connect again",
                ))
            }
            Some("access_denied") => {
                return Err(DeviceError::fatal("the login was denied in the browser"))
            }
            _ => {
                return Err(DeviceError::fatal(format!(
                    "the login is no longer valid ({}); run connect again",
                    match &code {
                        Some(Value::String(s)) => s.clone(),
                        _ => polled.status.to_string(),
                    }
                )))
            }
        }
    }
}
