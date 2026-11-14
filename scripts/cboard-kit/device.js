/* global fetch, AbortSignal, process, setTimeout, console, Buffer, URL */
// Browser (device) login for `cboard connect`: the CLI asks the server for a code, the owner
// approves it in the browser and picks the project, and the token comes back encrypted to a key
// that never leaves this process ("cboard-device-v1": X25519 + HKDF-SHA256 + AES-256-GCM).
// Never logs or prints the token.
import { spawn } from "node:child_process";
import {
  createDecipheriv,
  createPublicKey,
  diffieHellman,
  generateKeyPairSync,
  hkdfSync,
} from "node:crypto";
import { retryWake } from "./wait.js";

const SCHEME = "cboard-device-v1";
const UNSUPPORTED =
  "this server does not support browser login; use --project <id> and a token (see docs/guides/using-cboard.md)";

export class DeviceError extends Error {
  /** @param {string} message @param {boolean} [transient] network failure or 5xx: worth retrying */
  constructor(message, transient = false) {
    super(message);
    this.name = "DeviceError";
    this.transient = transient;
  }
}

/** Decrypts `encrypted_token` (base64url of serverPub[32] | iv[12] | ciphertext | tag[16]). */
export function decryptToken(privateKey, encrypted) {
  const raw = Buffer.from(String(encrypted), "base64url");
  if (raw.length < 32 + 12 + 16 + 1) throw new DeviceError("the server sent a malformed token");
  try {
    const ephemeral = createPublicKey({
      key: { kty: "OKP", crv: "X25519", x: raw.subarray(0, 32).toString("base64url") },
      format: "jwk",
    });
    const shared = diffieHellman({ privateKey, publicKey: ephemeral });
    const key = Buffer.from(hkdfSync("sha256", shared, Buffer.alloc(0), SCHEME, 32));
    const decipher = createDecipheriv("aes-256-gcm", key, raw.subarray(32, 44));
    decipher.setAAD(Buffer.from(SCHEME));
    decipher.setAuthTag(raw.subarray(raw.length - 16));
    return Buffer.concat([
      decipher.update(raw.subarray(44, raw.length - 16)),
      decipher.final(),
    ]).toString("utf8");
  } catch {
    throw new DeviceError("could not decrypt the token the server sent");
  }
}

/** Best effort: open the URL in the default browser without a shell. Never throws. */
export function openBrowser(url) {
  try {
    const parsed = new URL(url);
    if (parsed.protocol !== "https:" && parsed.protocol !== "http:") return;
    const [command, args] =
      process.platform === "win32"
        ? ["rundll32", ["url.dll,FileProtocolHandler", parsed.href]]
        : process.platform === "darwin"
          ? ["open", [parsed.href]]
          : ["xdg-open", [parsed.href]];
    const child = spawn(command, args, { stdio: "ignore", detached: true, windowsHide: true });
    child.on("error", () => undefined);
    child.unref();
  } catch {
    // Printing the URL is the fallback.
  }
}

async function post(fetchImpl, server, path, body) {
  let res;
  try {
    res = await fetchImpl(`${server}${path}`, {
      method: "POST",
      signal: AbortSignal.timeout(30_000),
      headers: { "content-type": "application/json", accept: "application/json" },
      body: JSON.stringify(body),
    });
  } catch {
    throw new DeviceError(`could not reach ${server}`, true);
  }
  if (res.status >= 500) throw new DeviceError(`${server} answered ${String(res.status)}`, true);
  let json = null;
  try {
    json = await res.json();
  } catch {
    // Handled by status below.
  }
  const retryAfter = Number(res.headers.get("retry-after"));
  return { status: res.status, ok: res.ok, json, retryAfter: retryAfter > 0 ? retryAfter : 0 };
}

const isObject = (v) => typeof v === "object" && v !== null && !Array.isArray(v);

/**
 * Runs the device flow against `server` (an origin) and returns the token and the chosen project.
 * @param {{ server: string, fetchImpl?: typeof fetch, print?: (line: string) => void,
 *   open?: ((url: string) => void) | null, sleep?: (ms: number) => Promise<void>,
 *   now?: () => number, wakeBudgetMs?: number }} options `open: null` skips the browser.
 * @returns {Promise<{ token: string, projectId: string, scopes: string[], expiresAt: string }>}
 */
export async function deviceLogin({
  server,
  fetchImpl = fetch,
  print = console.log,
  open = openBrowser,
  sleep = (ms) => new Promise((resolve) => setTimeout(resolve, ms)),
  now = Date.now,
  wakeBudgetMs = 0,
}) {
  const { publicKey, privateKey } = generateKeyPairSync("x25519");
  const clientPublicKey = publicKey.export({ format: "jwk" }).x;
  const started = await retryWake(
    () => post(fetchImpl, server, "/v1/device/code", { client_public_key: clientPublicKey }),
    { budgetMs: wakeBudgetMs, onWake: (message) => print(`cboard: ${message}`), sleep, now },
  );
  if (started.status === 404) throw new DeviceError(UNSUPPORTED);
  if (started.status === 429) {
    throw new DeviceError("the server is rate limiting login requests; wait a minute and retry");
  }
  const grant = started.json;
  if (
    !started.ok ||
    !isObject(grant) ||
    typeof grant.device_code !== "string" ||
    typeof grant.user_code !== "string" ||
    typeof grant.verification_uri !== "string"
  ) {
    throw new DeviceError(`the server did not start a login (status ${String(started.status)})`);
  }
  const deadline = now() + (Number(grant.expires_in) > 0 ? Number(grant.expires_in) : 600) * 1000;
  // A server-given interval below the floor (0, negative, NaN) is raised to it, never obeyed.
  const MIN_INTERVAL = 1;
  const MAX_RETRY_AFTER = 300;
  const floor = (value, fallback) =>
    Math.max(MIN_INTERVAL, Number.isFinite(value) ? value : fallback);
  let interval = floor(Number(grant.interval), 5);
  const url =
    typeof grant.verification_uri_complete === "string"
      ? grant.verification_uri_complete
      : grant.verification_uri;
  print(`Open ${url}`);
  print(`and confirm the code ${grant.user_code} to connect this repository.`);
  // Only open a page on the server we are talking to; a mismatched origin is printed, never launched.
  let sameOrigin = false;
  try {
    sameOrigin = new URL(url).origin === new URL(server).origin;
  } catch {
    // an unparsable URL is not opened
  }
  if (open && sameOrigin) open(url);
  print("Waiting for approval in the browser...");

  for (;;) {
    await sleep(interval * 1000);
    if (now() >= deadline) throw new DeviceError("the login code expired; run connect again");
    let polled;
    try {
      polled = await post(fetchImpl, server, "/v1/device/token", {
        device_code: grant.device_code,
      });
    } catch (error) {
      if (error instanceof DeviceError && error.transient) continue;
      throw error;
    }
    if (polled.status === 429) {
      // Retry-After (seconds) wins over the blind back-off.
      interval = polled.retryAfter
        ? Math.max(interval, Math.min(polled.retryAfter, MAX_RETRY_AFTER))
        : interval + 5;
      continue;
    }
    const body = polled.json;
    if (polled.ok && isObject(body) && typeof body.encrypted_token === "string") {
      const token = decryptToken(privateKey, body.encrypted_token);
      if (!/^cbp_[A-Za-z0-9_-]+$/.test(token))
        throw new DeviceError("the server returned a token in an unexpected format");
      return {
        token,
        projectId: String(body.project_id),
        scopes: Array.isArray(body.scopes) ? body.scopes : [],
        expiresAt: String(body.expires_at ?? ""),
      };
    }
    const code = isObject(body) ? body.error : undefined;
    if (code === "authorization_pending") {
      if (typeof body.interval === "number" && Number.isFinite(body.interval))
        interval = floor(body.interval, interval);
    } else if (code === "slow_down") {
      interval = Number(body.interval) >= 0 ? floor(Number(body.interval), interval) : interval + 5;
      if (polled.retryAfter)
        interval = Math.max(interval, Math.min(polled.retryAfter, MAX_RETRY_AFTER));
    } else if (code === "expired_token") {
      throw new DeviceError("the login code expired; run connect again");
    } else if (code === "access_denied") {
      throw new DeviceError("the login was denied in the browser");
    } else {
      throw new DeviceError(
        `the login is no longer valid (${typeof code === "string" ? code : String(polled.status)}); run connect again`,
      );
    }
  }
}
