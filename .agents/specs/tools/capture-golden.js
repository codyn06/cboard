/* global process, console, fetch, URL, setTimeout, clearTimeout, setInterval, clearInterval, AbortSignal, Buffer */
/**
 * Golden-response capture for the Rust port (ticket 1a).
 *
 * Starts a disposable PostgreSQL (scripts/disposable-postgres.js, read-only use), migrates it,
 * seeds it with scripts/dev-seed.js, starts the real Node server (apps/server/dist/main.js) as a
 * child process and drives a scripted scenario against it. Every request/response pair is written
 * as one normalised JSON file under <out>/<area>/<case>.json, plus INDEX.md.
 *
 * Writes ONLY under .agents/specs/. Child processes run in a throw-away cwd with an explicit,
 * minimal environment, so the repository's .env (hosted keys) is never read.
 *
 * Usage: node .agents/specs/tools/capture-golden.js --out .agents/specs/fixtures
 */
import { spawn } from "node:child_process";
import { createHash, randomBytes } from "node:crypto";
import { mkdirSync, mkdtempSync, rmSync, writeFileSync } from "node:fs";
import { request as httpRequest } from "node:http";
import net from "node:net";
import { tmpdir } from "node:os";
import path from "node:path";
import { fileURLToPath, pathToFileURL } from "node:url";
import pg from "pg";
import WebSocket from "ws";
import { generateKeyBetween, generateNKeysBetween } from "fractional-indexing";

const here = path.dirname(fileURLToPath(import.meta.url));
const repo = path.resolve(here, "..", "..", "..");
const specsRoot = path.resolve(repo, ".agents", "specs");
const { withDisposablePostgres } = await import(
  pathToFileURL(path.join(repo, "scripts", "disposable-postgres.js")).href
);
const { evaluateGraphPolicy } = await import(
  pathToFileURL(path.join(repo, "packages", "access", "dist", "index.js")).href
);

// ---------------------------------------------------------------------------------------------
// Arguments and output guard
// ---------------------------------------------------------------------------------------------
const outArgIndex = process.argv.indexOf("--out");
if (outArgIndex < 0 || !process.argv[outArgIndex + 1]) {
  console.error("usage: node capture-golden.js --out .agents/specs/fixtures");
  process.exit(2);
}
const outDir = path.resolve(process.argv[outArgIndex + 1]);
if (!outDir.startsWith(specsRoot + path.sep)) {
  console.error(`refusing to write outside ${specsRoot}`);
  process.exit(2);
}

// ---------------------------------------------------------------------------------------------
// Normalisation: ids, timestamps, tokens and session material become typed placeholders
// ---------------------------------------------------------------------------------------------
const UUID = /[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}/gi;
const ISO_TS = /^\d{4}-\d\d-\d\dT\d\d:\d\d:\d\d(\.\d+)?(Z|[+-]\d\d:\d\d)$/;
const PAT = /cbp_[A-Za-z0-9_-]{43}/g;
const idNames = new Map();
let idCounter = 0;
/** Gives a known id a readable placeholder (otherwise ids are numbered in first-seen order). */
function nameId(id, name) {
  idNames.set(String(id).toLowerCase(), `<uuid:${name}>`);
}
function idPlaceholder(id) {
  const key = id.toLowerCase();
  let name = idNames.get(key);
  if (!name) {
    idCounter += 1;
    name = `<uuid#${String(idCounter)}>`;
    idNames.set(key, name);
  }
  return name;
}
function normString(value, key) {
  if (ISO_TS.test(value)) return "<ts>";
  if (key === "session_id" || key === "sessionId") return "<session_id>";
  if (key === "csrf_token") return "<csrf>";
  const origin = webOrigin ? value.split(webOrigin).join("<web-origin>") : value;
  return origin.replace(PAT, "<token>").replace(UUID, (m) => idPlaceholder(m));
}
function normalise(value, key = "") {
  if (typeof value === "string") return normString(value, key);
  if (typeof value === "number") {
    if (key === "expires_at" || key === "issued_at") return "<epoch_s>";
    if (key === "updated" && value > 1e11) return "<epoch_ms>";
    return value;
  }
  if (Array.isArray(value)) return value.map((v) => normalise(v, key));
  if (value && typeof value === "object") {
    return Object.fromEntries(Object.entries(value).map(([k, v]) => [k, normalise(v, k)]));
  }
  return value;
}

// ---------------------------------------------------------------------------------------------
// Fixture recording
// ---------------------------------------------------------------------------------------------
const index = [];
function writeFixture(area, name, fixture) {
  const file = path.join(outDir, area, `${name}.json`);
  mkdirSync(path.dirname(file), { recursive: true });
  const normalised = normalise(fixture);
  writeFileSync(file, `${JSON.stringify(normalised, null, 2)}\n`);
  index.push({ area, name, fixture: normalised });
}
const KEEP_RESPONSE_HEADERS = [
  "content-type",
  "cache-control",
  "allow",
  "www-authenticate",
  "retry-after",
  "x-content-type-options",
  "access-control-allow-origin",
];
function cookieShape(setCookie) {
  return setCookie.map((c) => c.replace(/(cboard_session=)[^;]*/, "$1<cookie>"));
}
function describeRequestHeaders(headers) {
  const out = {};
  for (const [k, v] of Object.entries(headers ?? {})) {
    const key = k.toLowerCase();
    if (key === "authorization") out[key] = "Bearer <token>";
    else if (key === "cookie") out[key] = "cboard_session=<cookie>";
    else if (key === "x-cboard-csrf") out[key] = "<csrf>";
    else if (key === "x-cboard-dev-mint-token") out[key] = "<dev-mint-token>";
    else out[key] = v;
  }
  return out;
}

// ---------------------------------------------------------------------------------------------
// HTTP helper against the Node server
// ---------------------------------------------------------------------------------------------
let base = "";
let webOrigin = "";
let devMintToken = "";

async function send(method, urlPath, { headers = {}, body, raw } = {}) {
  const init = { method, headers: { ...headers }, redirect: "manual" };
  if (raw !== undefined) init.body = raw;
  else if (body !== undefined) {
    init.body = JSON.stringify(body);
    if (!Object.keys(init.headers).some((h) => h.toLowerCase() === "content-type")) {
      init.headers["content-type"] = "application/json";
    }
  }
  const res = await fetch(base + urlPath, { ...init, signal: AbortSignal.timeout(30000) });
  const text = await res.text();
  const contentType = res.headers.get("content-type") ?? "";
  let parsed = text;
  let bodyFormat = "text";
  if (contentType.includes("json") || /^[[{]/.test(text.trim())) {
    try {
      parsed = JSON.parse(text);
      bodyFormat = "json";
    } catch {
      /* keep text */
    }
  }
  if (text === "") {
    parsed = null;
    bodyFormat = "empty";
  }
  const respHeaders = {};
  for (const name of KEEP_RESPONSE_HEADERS) {
    const v = res.headers.get(name);
    if (v !== null) respHeaders[name] = v;
  }
  const setCookie = res.headers.getSetCookie();
  if (setCookie.length > 0) respHeaders["set-cookie"] = cookieShape(setCookie);
  return {
    status: res.status,
    headers: respHeaders,
    bodyFormat,
    body: parsed,
    rawSetCookie: setCookie,
  };
}

/** Sends a request and records it as fixtures/<area>/<name>.json. Returns the live response. */
async function record(area, name, method, urlPath, options = {}, notes = "") {
  const { headers = {}, body, raw } = options;
  const res = await send(method, urlPath, { headers, body, raw });
  writeFixture(area, name, {
    request: {
      method,
      path: urlPath,
      headers: describeRequestHeaders(headers),
      ...(body !== undefined ? { body } : {}),
      ...(raw !== undefined ? { raw_body: raw.length > 2000 ? `<${raw.length} bytes>` : raw } : {}),
    },
    response: {
      status: res.status,
      headers: res.headers,
      body_format: res.bodyFormat,
      body: res.body,
    },
    notes,
  });
  return res;
}

/** A browser-style session minted through the dev mint route (Node's only way to a session here). */
async function mintSession(principal, area, name, notes = "") {
  const res = await record(
    area,
    name,
    "POST",
    "/v1/dev/session",
    {
      headers: { "x-cboard-dev-mint-token": devMintToken, origin: webOrigin },
      body: { principal_id: principal },
    },
    notes,
  );
  if (res.status !== 201) throw new Error(`dev session failed: ${String(res.status)}`);
  const cookie = res.rawSetCookie[0].split(";")[0];
  return {
    principal,
    cookie,
    csrf: res.body.csrf_token,
    headers: { cookie, "x-cboard-csrf": res.body.csrf_token, origin: webOrigin },
  };
}

// ---------------------------------------------------------------------------------------------
// MCP helper
// ---------------------------------------------------------------------------------------------
let rpcId = 0;
const MCP_ACCEPT = "application/json, text/event-stream";
async function mcp(area, name, urlPath, message, { token, headers = {}, notes = "", raw } = {}) {
  const h = { accept: MCP_ACCEPT, "content-type": "application/json", ...headers };
  if (token) h.authorization = `Bearer ${token}`;
  return record(area, name, "POST", urlPath, raw === undefined ? { headers: h, body: message } : { headers: h, raw }, notes);
}
function rpc(method, params) {
  rpcId += 1;
  return { jsonrpc: "2.0", id: rpcId, method, ...(params === undefined ? {} : { params }) };
}
/** Tool result text is JSON in `content[0].text`; surface it as `result_json` for readers. */
async function tool(name, urlPath, toolName, args, options = {}) {
  const res = await mcp("mcp/tools", name, urlPath, rpc("tools/call", { name: toolName, arguments: args }), options);
  return res;
}
function toolJson(res) {
  const text = res.body?.result?.content?.[0]?.text;
  try {
    return JSON.parse(text).data;
  } catch {
    return undefined;
  }
}

// ---------------------------------------------------------------------------------------------
// WebSocket transcript helper
// ---------------------------------------------------------------------------------------------
function openSocket(boardId, { session, origin = webOrigin, headers = {} } = {}) {
  const url = `${base.replace("http", "ws")}/ws/boards/${boardId}`;
  const reqHeaders = { origin, ...(session ? { cookie: session.cookie } : {}), ...headers };
  const ws = new WebSocket(url, { headers: reqHeaders });
  const frames = [];
  const waiters = [];
  const state = { closed: null, error: null };
  ws.on("message", (data) => {
    const msg = JSON.parse(data.toString("utf8"));
    frames.push({ dir: "in", msg });
    for (const w of [...waiters]) w.check();
  });
  ws.on("close", (code, reason) => {
    state.closed = { code, reason: reason.toString("utf8") };
    for (const w of [...waiters]) w.check();
  });
  ws.on("error", (e) => {
    state.error = e.message;
    for (const w of [...waiters]) w.check();
  });
  const opened = new Promise((resolve) => {
    ws.once("open", () => resolve(true));
    ws.once("error", () => resolve(false));
    ws.once("close", () => resolve(false));
  });
  const api = {
    ws,
    frames,
    state,
    opened,
    send(msg) {
      frames.push({ dir: "out", msg });
      ws.send(JSON.stringify(msg));
    },
    /** Resolves with the first not-yet-consumed inbound frame matching `pred`, or null on timeout/close. */
    next(pred, timeoutMs = 5000) {
      let cursor = api.cursor ?? 0;
      return new Promise((resolve) => {
        const timer = setTimeout(() => {
          remove();
          resolve(null);
        }, timeoutMs);
        const remove = () => {
          clearTimeout(timer);
          const i = waiters.indexOf(waiter);
          if (i >= 0) waiters.splice(i, 1);
        };
        const waiter = {
          check() {
            for (; cursor < frames.length; cursor += 1) {
              const f = frames[cursor];
              if (f.dir === "in" && pred(f.msg)) {
                api.cursor = cursor + 1;
                remove();
                resolve(f.msg);
                return;
              }
            }
            if (state.closed) {
              remove();
              resolve(null);
            }
          },
        };
        waiters.push(waiter);
        waiter.check();
      });
    },
    waitClosed(timeoutMs = 8000) {
      return new Promise((resolve) => {
        if (state.closed) return resolve(state.closed);
        const timer = setTimeout(() => resolve(null), timeoutMs);
        ws.once("close", () => {
          clearTimeout(timer);
          resolve(state.closed);
        });
      });
    },
    close() {
      try {
        ws.close();
      } catch {
        /* already closed */
      }
    },
  };
  return api;
}

function saveTranscript(name, client, request, notes) {
  writeFixture("ws", name, {
    request,
    response: {
      frames: client.frames,
      close: client.state.closed,
      error: client.state.error,
    },
    notes,
  });
}

const wireElement = (id, extra = {}) => ({
  id,
  type: "rectangle",
  x: 10,
  y: 20,
  width: 100,
  height: 50,
  angle: 0,
  strokeColor: "#1e1e1e",
  backgroundColor: "transparent",
  fillStyle: "solid",
  strokeWidth: 2,
  strokeStyle: "solid",
  roughness: 1,
  opacity: 100,
  groupIds: [],
  frameId: null,
  roundness: null,
  boundElements: null,
  link: null,
  locked: false,
  seed: 1,
  version: 1,
  versionNonce: 7,
  index: "a0",
  isDeleted: false,
  updated: 1,
  ...extra,
});

// ---------------------------------------------------------------------------------------------
// Process helpers
// ---------------------------------------------------------------------------------------------
function cleanEnv(extra) {
  const env = {};
  for (const k of ["PATH", "Path", "SystemRoot", "SYSTEMROOT", "TEMP", "TMP", "HOME", "USERPROFILE"]) {
    if (process.env[k] !== undefined) env[k] = process.env[k];
  }
  return { ...env, ...extra };
}
function runNode(args, { cwd, env }) {
  return new Promise((resolve, reject) => {
    const child = spawn(process.execPath, args, { cwd, env, windowsHide: true });
    let out = "";
    let err = "";
    child.stdout.on("data", (d) => (out += d));
    child.stderr.on("data", (d) => (err += d));
    child.once("error", reject);
    child.once("exit", (code) => (code === 0 ? resolve(out) : reject(new Error(`node ${args[0]} exited ${String(code)}: ${err || out}`))));
  });
}
async function freePort() {
  return new Promise((resolve, reject) => {
    const s = net.createServer();
    s.once("error", reject);
    s.listen(0, "127.0.0.1", () => {
      const { port } = s.address();
      s.close(() => resolve(port));
    });
  });
}
function withDatabase(url, database) {
  const parsed = new URL(url);
  parsed.pathname = `/${database}`;
  return parsed.toString();
}

// ---------------------------------------------------------------------------------------------
// Scenario
// ---------------------------------------------------------------------------------------------
const SEED = {
  owner: "019a4000-0000-7000-8000-000000000001",
  editor: "019a4000-0000-7000-8000-000000000002",
  viewer: "019a4000-0000-7000-8000-000000000003",
  privateProject: "019a4000-0000-7000-8000-000000000011",
  publicProject: "019a4000-0000-7000-8000-000000000012",
};
nameId(SEED.owner, "owner");
nameId(SEED.editor, "editor");
nameId(SEED.viewer, "viewer");
nameId(SEED.privateProject, "private-project");
nameId(SEED.publicProject, "public-project");

const source = [{ kind: "url", ref: "https://example.org/golden" }];
const ALL_SCOPES = ["graph:read", "graph:contribute", "graph:context", "board:read", "board:write"];

async function scenario(urls, dbName) {
  const ownerUrl = withDatabase(urls.CBOARD_PG_OWNER_URL, dbName);
  const runtimeUrl = withDatabase(urls.CBOARD_PG_RUNTIME_URL, dbName);
  const workdir = mkdtempSync(path.join(tmpdir(), "cboard-golden-"));
  const port = await freePort();
  base = `http://127.0.0.1:${String(port)}`;
  webOrigin = base;
  devMintToken = randomBytes(24).toString("hex");
  const env = cleanEnv({
    CBOARD_PG_OWNER_URL: ownerUrl,
    CBOARD_PG_RUNTIME_URL: runtimeUrl,
    CBOARD_API_SESSION_SECRET: randomBytes(48).toString("hex"),
    CBOARD_API_DEV_MINT_TOKEN: devMintToken,
    CBOARD_API_PORT: String(port),
    CBOARD_WEB_ORIGIN: webOrigin,
    CBOARD_SNAPSHOTS: "off",
  });

  console.log("migrating");
  await runNode([path.join(repo, "packages", "postgres", "dist", "cli.js")], { cwd: workdir, env });
  console.log("seeding");
  await runNode([path.join(repo, "scripts", "dev-seed.js")], { cwd: workdir, env });

  console.log("starting node server");
  const server = spawn(process.execPath, [path.join(repo, "apps", "server", "dist", "main.js")], {
    cwd: workdir,
    env,
    windowsHide: true,
  });
  let serverLog = "";
  server.stdout.on("data", (d) => (serverLog += d));
  server.stderr.on("data", (d) => (serverLog += d));
  const ready = new Promise((resolve, reject) => {
    const timer = setTimeout(() => reject(new Error(`server did not start: ${serverLog}`)), 30000);
    const poll = setInterval(() => {
      if (serverLog.includes("cboard API")) {
        clearInterval(poll);
        clearTimeout(timer);
        resolve();
      }
    }, 100);
    server.once("exit", () => reject(new Error(`server exited: ${serverLog}`)));
  });
  const owner = new pg.Pool({ connectionString: ownerUrl, max: 2 });
  try {
    await ready;
    await run(owner);
  } finally {
    server.kill("SIGTERM");
    await new Promise((resolve) => {
      const t = setTimeout(() => {
        server.kill("SIGKILL");
        resolve();
      }, 5000);
      server.once("exit", () => {
        clearTimeout(t);
        resolve();
      });
    });
    await owner.end();
    rmSync(workdir, { recursive: true, force: true });
  }
}

async function run(ownerPool) {
  // ===== meta / session ====================================================================
  await record("meta", "healthz", "GET", "/healthz");
  await record("meta", "healthz-post", "POST", "/healthz", { headers: { origin: webOrigin } });
  await record("session", "auth-config", "GET", "/v1/auth/config", {}, "No Supabase configured: 404 (the web app then shows Share disabled).");
  await record("session", "get-session-anonymous", "GET", "/v1/session", {}, "No cookie: 401. Local-mode Rust mints a cookie instead (spec-defined, see contract.md).");
  await record("session", "dev-session-no-token", "POST", "/v1/dev/session", { headers: { origin: webOrigin }, body: { principal_id: SEED.owner } });
  await record("session", "dev-session-bad-token", "POST", "/v1/dev/session", { headers: { origin: webOrigin, "x-cboard-dev-mint-token": "wrong" }, body: { principal_id: SEED.owner } });
  await record("session", "dev-session-non-member", "POST", "/v1/dev/session", { headers: { origin: webOrigin, "x-cboard-dev-mint-token": devMintToken }, body: { principal_id: "019a4000-0000-7000-8000-0000000000ff" } });
  await record("session", "dev-session-bad-principal", "POST", "/v1/dev/session", { headers: { origin: webOrigin, "x-cboard-dev-mint-token": devMintToken }, body: { principal_id: "nope" } });
  const owner = await mintSession(SEED.owner, "session", "dev-session-owner", "Dev-minted session (CBOARD_API_DEV_MINT_TOKEN). Body: principal_id, session_id, expires_at (epoch seconds), csrf_token.");
  ownerSessionHeaders = owner.headers;
  const editor = await mintSession(SEED.editor, "session", "dev-session-editor");
  const viewer = await mintSession(SEED.viewer, "session", "dev-session-viewer");
  await record("session", "dev-session-short-ttl", "POST", "/v1/dev/session", { headers: { origin: webOrigin, "x-cboard-dev-mint-token": devMintToken }, body: { principal_id: SEED.owner, ttl_seconds: 60 } }, "ttl_seconds 1..86400.");
  await record("session", "dev-session-ttl-too-long", "POST", "/v1/dev/session", { headers: { origin: webOrigin, "x-cboard-dev-mint-token": devMintToken }, body: { principal_id: SEED.owner, ttl_seconds: 90000 } });
  await record("session", "get-session", "GET", "/v1/session", { headers: { cookie: owner.cookie } }, "email and display_name are null without Supabase auth.");
  await record("session", "get-session-garbage-cookie", "GET", "/v1/session", { headers: { cookie: "cboard_session=garbage" } });
  await record("session", "mutation-no-session", "POST", "/v1/projects", { headers: { origin: webOrigin }, body: { title: "x" } }, "No cookie on a mutation: 401 UNAUTHENTICATED.");
  await record("session", "mutation-no-csrf", "POST", "/v1/projects", { headers: { cookie: owner.cookie, origin: webOrigin }, body: { title: "x" } }, "Cookie without x-cboard-csrf: see status/code.");
  await record("session", "mutation-bad-csrf", "POST", "/v1/projects", { headers: { cookie: owner.cookie, origin: webOrigin, "x-cboard-csrf": "0".repeat(43) }, body: { title: "x" } });
  await record("session", "mutation-bad-origin", "POST", "/v1/projects", { headers: { ...owner.headers, origin: "http://evil.example" }, body: { title: "x" } }, "Origin outside the allow-list: 403 CROSS_SITE_REJECTED.");
  await record("session", "mutation-sec-fetch-cross-site", "POST", "/v1/projects", { headers: { ...owner.headers, "sec-fetch-site": "cross-site" }, body: { title: "x" } });
  await record("session", "mutation-no-origin-no-fetch-site", "POST", "/v1/projects", { headers: { cookie: owner.cookie, "x-cboard-csrf": owner.csrf }, body: { title: "no origin header" } }, "Mutation with no Origin and no Sec-Fetch-Site; see status.");
  await record("session", "mutation-wrong-content-type", "POST", "/v1/projects", { headers: { ...owner.headers, "content-type": "text/plain" }, raw: '{"title":"x"}' }, "JSON routes refuse other content types: 415 UNSUPPORTED_MEDIA_TYPE.");
  await record("session", "mutation-bad-json", "POST", "/v1/projects", { headers: { ...owner.headers, "content-type": "application/json" }, raw: "{not json" }, "400 BAD_JSON.");
  await record("session", "mutation-body-too-large", "POST", "/v1/projects", { headers: { ...owner.headers, "content-type": "application/json" }, raw: JSON.stringify({ title: "x".repeat(20000) }) }, "16384-byte cap for project create: 413 BODY_TOO_LARGE.");
  await record("session", "put-unsupported", "PUT", "/v1/projects", { headers: owner.headers, body: {} }, "405 METHOD_NOT_ALLOWED.");
  await record("session", "patch-unsupported", "PATCH", "/v1/projects", { headers: owner.headers, body: {} });
  await record("session", "delete-unsupported", "DELETE", "/v1/session", { headers: owner.headers });
  await record("session", "unknown-route", "GET", "/v1/nothing-here", { headers: { cookie: owner.cookie } });
  await record("session", "device-projects", "GET", "/v1/device/projects", { headers: { cookie: owner.cookie } }, "Dropped in Rust: 404.");
  await record("session", "oauth-grants", "GET", "/v1/oauth/grants", { headers: { cookie: owner.cookie } }, "Dropped in Rust: 404 (UI treats 404 as null).");
  await record("session", "members-list", "GET", `/v1/projects/${SEED.privateProject}/members`, { headers: { cookie: owner.cookie } }, "Node without Supabase auth answers 404. Rust shape is SPEC-DEFINED (spec 8.1 item 5).");
  const logout = await record("session", "logout", "POST", "/v1/session/logout", { headers: owner.headers }, "Clears the cookie (Max-Age=0). The server is stateless: the old cookie stays valid until expiry.");
  void logout;
  await record("session", "session-after-logout-old-cookie", "GET", "/v1/session", { headers: { cookie: owner.cookie } }, "Stateless: old cookie still valid.");

  // ===== projects ==========================================================================
  const listProjects = (name, headers, notes) => record("projects", name, "GET", "/v1/graph/projects", { headers }, notes);
  await listProjects("list-owner", { cookie: owner.cookie }, "Items: id,title,visibility,readContext,owner_id,archived.");
  await listProjects("list-viewer", { cookie: viewer.cookie });
  await listProjects("list-anonymous", {}, "Anonymous: public projects only.");
  await record("projects", "create-invalid-title", "POST", "/v1/projects", { headers: owner.headers, body: { title: "   " } });
  await record("projects", "create-invalid-visibility", "POST", "/v1/projects", { headers: owner.headers, body: { title: "v", visibility: "friends" } });
  const created = await record("projects", "create", "POST", "/v1/projects", { headers: owner.headers, body: { title: "  Golden capture  ", visibility: "private" } }, "201 {id,title,visibility}; title trimmed. Creates default Human/AI boards.");
  const P = created.body.id;
  nameId(P, "created-project");
  const created2 = await record("projects", "create-public-default", "POST", "/v1/projects", { headers: owner.headers, body: { title: "Throwaway" } }, "visibility defaults to private.");
  const T = created2.body.id; // throwaway project used for archive/delete
  nameId(T, "throwaway-project");
  await record("projects", "list-after-create", "GET", "/v1/graph/projects", { headers: { cookie: owner.cookie } });
  await record("projects", "rename", "POST", `/v1/projects/${P}/rename`, { headers: owner.headers, body: { title: " Golden capture project " } }, "200 {title}.");
  await record("projects", "rename-invalid", "POST", `/v1/projects/${P}/rename`, { headers: owner.headers, body: { title: "" } });
  await record("projects", "rename-not-found", "POST", `/v1/projects/019a4000-0000-7000-8000-0000000000aa/rename`, { headers: owner.headers, body: { title: "x" } });
  await record("projects", "rename-as-viewer", "POST", `/v1/projects/${SEED.privateProject}/rename`, { headers: viewer.headers, body: { title: "x" } });
  await record("projects", "rename-bad-uuid", "POST", `/v1/projects/not-a-uuid/rename`, { headers: owner.headers, body: { title: "x" } });
  await record("projects", "visibility-public", "POST", `/v1/projects/${P}/visibility`, { headers: owner.headers, body: { visibility: "public" } }, "200 {visibility}.");
  await record("projects", "visibility-private", "POST", `/v1/projects/${P}/visibility`, { headers: owner.headers, body: { visibility: "private" } });
  await record("projects", "visibility-invalid", "POST", `/v1/projects/${P}/visibility`, { headers: owner.headers, body: { visibility: "x" } });
  await record("projects", "display-name", "POST", "/v1/account/display-name", { headers: owner.headers, body: { display_name: "  Golden Owner " } }, "200 {display_name}.");
  await record("projects", "display-name-invalid", "POST", "/v1/account/display-name", { headers: owner.headers, body: { display_name: "" } });
  await record("projects", "session-after-display-name", "GET", "/v1/session", { headers: { cookie: owner.cookie } });
  // archive lifecycle on the throwaway project
  await record("projects", "delete-not-archived", "DELETE", `/v1/projects/${T}`, { headers: owner.headers, body: { confirmName: "Throwaway" } }, "Delete requires an archived project.");
  await record("projects", "archive-as-viewer", "POST", `/v1/projects/${SEED.privateProject}/archive`, { headers: viewer.headers });
  await record("projects", "archive", "POST", `/v1/projects/${T}/archive`, { headers: owner.headers }, "200 {ok:true}.");
  await record("projects", "list-archived", "GET", "/v1/graph/projects", { headers: { cookie: owner.cookie } }, "archived:true for the throwaway project.");
  await record("projects", "rename-archived", "POST", `/v1/projects/${T}/rename`, { headers: owner.headers, body: { title: "nope" } }, "CB409 on an archived project maps to 409 CONFLICT.");
  await record("projects", "visibility-archived", "POST", `/v1/projects/${T}/visibility`, { headers: owner.headers, body: { visibility: "public" } });
  await record("projects", "journal-create-archived", "POST", `/v1/projects/${T}/journal`, { headers: owner.headers, body: { kind: "note", title: "late" } }, "CB451 archived guard => 409 PROJECT_ARCHIVED.");
  await record("projects", "token-issue-archived", "POST", `/v1/projects/${T}/tokens`, { headers: owner.headers, body: { label: "late", scopes: ["graph:read"], days: 7 } });
  await record("projects", "restore", "POST", `/v1/projects/${T}/restore`, { headers: owner.headers });
  await record("projects", "archive-again", "POST", `/v1/projects/${T}/archive`, { headers: owner.headers });
  // keep T archived for the MCP CB451 case; delete a second throwaway
  const created3 = await record("projects", "create-for-delete", "POST", "/v1/projects", { headers: owner.headers, body: { title: "Delete me" } });
  const D = created3.body.id;
  nameId(D, "delete-project");
  await record("projects", "archive-for-delete", "POST", `/v1/projects/${D}/archive`, { headers: owner.headers });
  await record("projects", "delete-wrong-name", "DELETE", `/v1/projects/${D}`, { headers: owner.headers, body: { confirmName: "wrong" } });
  await record("projects", "delete-bad-body", "DELETE", `/v1/projects/${D}`, { headers: owner.headers, body: { nothing: true } });
  await record("projects", "delete-content-type", "DELETE", `/v1/projects/${D}`, { headers: { ...owner.headers, "content-type": "text/plain" }, raw: "x" });
  await record("projects", "delete", "DELETE", `/v1/projects/${D}`, { headers: owner.headers, body: { confirmName: "Delete me" } }, "200 {ok:true}.");
  await record("projects", "list-after-delete", "GET", "/v1/graph/projects", { headers: { cookie: owner.cookie } });
  // project limit (50 owned projects)
  for (let i = 0; i < 50; i += 1) {
    await send("POST", "/v1/projects", { headers: owner.headers, body: { title: `bulk ${String(i)}` } });
  }
  await record("projects", "create-over-limit", "POST", "/v1/projects", { headers: owner.headers, body: { title: "one too many" } }, "CB409 at 50 owned projects => 409 CONFLICT.");
  await ownerPool.query("DELETE FROM projects WHERE title LIKE 'bulk %'").catch(() => undefined);

  // ===== tokens ============================================================================
  await record("tokens", "list-empty", "GET", `/v1/projects/${P}/tokens`, { headers: { cookie: owner.cookie } }, "{your_role, tokens:[]}.");
  const rw = await record("tokens", "issue-all-scopes", "POST", `/v1/projects/${P}/tokens`, { headers: owner.headers, body: { label: "golden rw", scopes: ALL_SCOPES, days: 30 } }, "201; includes the secret `token` once; cache-control no-store.");
  const RW = rw.body.token;
  const ro = await record("tokens", "issue-read-only", "POST", `/v1/projects/${P}/tokens`, { headers: owner.headers, body: { label: "golden ro", scopes: ["graph:read"], days: 7 } });
  const RO = ro.body.token;
  const boardRead = await record("tokens", "issue-board-read", "POST", `/v1/projects/${P}/tokens`, { headers: owner.headers, body: { label: "golden board read", scopes: ["board:read"], days: 7 } });
  const BR = boardRead.body.token;
  const short = await record("tokens", "issue-default-days", "POST", `/v1/projects/${P}/tokens`, { headers: owner.headers, body: { label: "default days", scopes: ["graph:read"] } }, "days defaults when omitted.");
  const pubTok = await record("tokens", "issue-on-public-project", "POST", `/v1/projects/${SEED.publicProject}/tokens`, { headers: owner.headers, body: { label: "public rw", scopes: ["graph:read", "graph:contribute"], days: 7 } });
  const PUBTOKEN = pubTok.body.token;
  const privTok = await record("tokens", "issue-on-seed-private-project", "POST", `/v1/projects/${SEED.privateProject}/tokens`, { headers: owner.headers, body: { label: "seed rw", scopes: ALL_SCOPES, days: 30 } });
  const SEEDRW = privTok.body.token;
  await record("tokens", "issue-bad-scope", "POST", `/v1/projects/${P}/tokens`, { headers: owner.headers, body: { label: "x", scopes: ["admin"], days: 7 } });
  await record("tokens", "issue-empty-scopes", "POST", `/v1/projects/${P}/tokens`, { headers: owner.headers, body: { label: "x", scopes: [], days: 7 } });
  await record("tokens", "issue-dup-scopes", "POST", `/v1/projects/${P}/tokens`, { headers: owner.headers, body: { label: "x", scopes: ["graph:read", "graph:read"], days: 7 } });
  await record("tokens", "issue-days-91", "POST", `/v1/projects/${P}/tokens`, { headers: owner.headers, body: { label: "x", scopes: ["graph:read"], days: 91 } });
  await record("tokens", "issue-days-0", "POST", `/v1/projects/${P}/tokens`, { headers: owner.headers, body: { label: "x", scopes: ["graph:read"], days: 0 } });
  await record("tokens", "issue-label-empty", "POST", `/v1/projects/${P}/tokens`, { headers: owner.headers, body: { label: " ", scopes: ["graph:read"], days: 7 } });
  await record("tokens", "issue-as-viewer", "POST", `/v1/projects/${SEED.privateProject}/tokens`, { headers: viewer.headers, body: { label: "x", scopes: ["graph:read"], days: 7 } });
  await record("tokens", "issue-bearer-cannot-issue", "POST", `/v1/projects/${P}/tokens`, { headers: { authorization: `Bearer ${RW}`, origin: webOrigin, "content-type": "application/json" }, body: { label: "x", scopes: ["graph:read"], days: 7 } }, "Bearer tokens never reach the token routes (no session): 401.");
  const list = await record("tokens", "list", "GET", `/v1/projects/${P}/tokens`, { headers: { cookie: owner.cookie } }, "status in active|expired|revoked.");
  await record("tokens", "list-as-viewer", "GET", `/v1/projects/${SEED.privateProject}/tokens`, { headers: { cookie: viewer.cookie } });
  const revokeId = list.body.tokens.find((t) => t.label === "default days").id;
  await record("tokens", "revoke", "POST", `/v1/projects/${P}/tokens/${revokeId}/revoke`, { headers: owner.headers }, "200 {ok:true}.");
  await record("tokens", "revoke-again", "POST", `/v1/projects/${P}/tokens/${revokeId}/revoke`, { headers: owner.headers }, "404 NOT_FOUND no active token.");
  await record("tokens", "revoke-bad-id", "POST", `/v1/projects/${P}/tokens/not-a-uuid/revoke`, { headers: owner.headers });
  await record("tokens", "list-after-revoke", "GET", `/v1/projects/${P}/tokens`, { headers: { cookie: owner.cookie } });
  await record("tokens", "unknown-subroute", "GET", `/v1/projects/${P}/tokens/${revokeId}`, { headers: { cookie: owner.cookie } });
  await record("tokens", "use-revoked", "GET", "/v1/graph/whoami", { headers: { authorization: `Bearer ${short.body.token}` } }, "Revoked token: 401 invalid_token.");

  // ===== journal ===========================================================================
  await record("journal", "list-empty", "GET", `/v1/projects/${P}/journal`, { headers: { cookie: owner.cookie } });
  const j1 = await record("journal", "create-did", "POST", `/v1/projects/${P}/journal`, { headers: owner.headers, body: { kind: "did", title: "Wrote golden capture", body_md: "# Body", tags: ["a", "b"] } }, "201 entry; human journal.");
  const jPlan = await record("journal", "create-plan", "POST", `/v1/projects/${P}/journal`, { headers: owner.headers, body: { kind: "plan", title: "A plan", body_md: "- [ ] step" } });
  await record("journal", "create-invalid-kind", "POST", `/v1/projects/${P}/journal`, { headers: owner.headers, body: { kind: "poem", title: "x" } });
  await record("journal", "create-empty-title", "POST", `/v1/projects/${P}/journal`, { headers: owner.headers, body: { kind: "note", title: "" } });
  await record("journal", "create-too-many-tags", "POST", `/v1/projects/${P}/journal`, { headers: owner.headers, body: { kind: "note", title: "t", tags: Array.from({ length: 11 }, (_, i) => `t${String(i)}`) } });
  await record("journal", "create-as-viewer", "POST", `/v1/projects/${SEED.privateProject}/journal`, { headers: viewer.headers, body: { kind: "note", title: "viewer note" } });
  await record("journal", "create-no-project-access", "POST", `/v1/projects/019a4000-0000-7000-8000-0000000000aa/journal`, { headers: owner.headers, body: { kind: "note", title: "x" } });
  await record("journal", "list", "GET", `/v1/projects/${P}/journal`, { headers: { cookie: owner.cookie } }, "Newest first; next_cursor.");
  await record("journal", "list-filtered", "GET", `/v1/projects/${P}/journal?kind=plan&journal=human&limit=1`, { headers: { cookie: owner.cookie } });
  await record("journal", "list-unknown-param", "GET", `/v1/projects/${P}/journal?bogus=1`, { headers: { cookie: owner.cookie } });
  await record("journal", "list-bad-limit", "GET", `/v1/projects/${P}/journal?limit=1000`, { headers: { cookie: owner.cookie } });
  await record("journal", "list-as-anonymous", "GET", `/v1/projects/${P}/journal`, {}, "No session: 401.");
  await record("journal", "update", "PATCH", `/v1/projects/${P}/journal/${j1.body.id}`, { headers: owner.headers, body: { title: "Edited title", body_md: "edited", tags: ["z"] } });
  await record("journal", "update-not-found", "PATCH", `/v1/projects/${P}/journal/019a4000-0000-7000-8000-0000000000aa`, { headers: owner.headers, body: { title: "x" } });
  await record("journal", "done-toggle", "POST", `/v1/projects/${P}/journal/${jPlan.body.id}/done`, { headers: owner.headers }, "Empty body toggles done on plans.");
  await record("journal", "done-set-false", "POST", `/v1/projects/${P}/journal/${jPlan.body.id}/done`, { headers: owner.headers, body: { done: false } });
  await record("journal", "done-on-non-plan", "POST", `/v1/projects/${P}/journal/${j1.body.id}/done`, { headers: owner.headers });
  await record("journal", "delete", "DELETE", `/v1/projects/${P}/journal/${j1.body.id}`, { headers: owner.headers }, "200 {ok:true} (archives the entry).");
  await record("journal", "list-after-delete", "GET", `/v1/projects/${P}/journal`, { headers: { cookie: owner.cookie } });
  await record("journal", "delete-again", "DELETE", `/v1/projects/${P}/journal/${j1.body.id}`, { headers: owner.headers });
  await record("journal", "bearer-ignored", "GET", `/v1/projects/${P}/journal`, { headers: { authorization: `Bearer ${RW}` } }, "Journal REST is session-only.");

  // ===== graph (REST, closed set) ==========================================================
  const gAuth = { authorization: `Bearer ${RW}` };
  await record("graph", "whoami", "GET", "/v1/graph/whoami", { headers: gAuth });
  await record("graph", "whoami-anonymous", "GET", "/v1/graph/whoami", {});
  await record("graph", "whoami-cookie", "GET", "/v1/graph/whoami", { headers: { cookie: owner.cookie } });
  await record("graph", "whoami-bad-token", "GET", "/v1/graph/whoami", { headers: { authorization: `Bearer cbp_${"x".repeat(43)}` } });
  await record("graph", "projects-token", "GET", "/v1/graph/projects", { headers: gAuth });
  await record("graph", "projects-anonymous", "GET", "/v1/graph/projects", {});
  await record("graph", "project", "GET", `/v1/graph/projects/${P}`, { headers: gAuth }, "{project, registry:{layers,nodeTypes,relations}}.");
  await record("graph", "project-anonymous-private", "GET", `/v1/graph/projects/${P}`, {});
  await record("graph", "project-public-anonymous", "GET", `/v1/graph/projects/${SEED.publicProject}`, {});
  await record("graph", "project-other-token", "GET", `/v1/graph/projects/${SEED.publicProject}`, { headers: { authorization: `Bearer ${PUBTOKEN}` } });
  await record("graph", "project-bad-uuid", "GET", `/v1/graph/projects/zzz`, { headers: gAuth });
  await record("graph", "unknown-subroute", "GET", `/v1/graph/projects/${P}/paths`, { headers: gAuth }, "No REST routes for paths/changes/activity/health/guide/status: 404.");
  await record("graph", "unknown-subroute-changes", "GET", `/v1/graph/projects/${P}/changes`, { headers: gAuth });
  await record("graph", "unknown-top-route", "GET", `/v1/graph/other`, { headers: gAuth });
  await record("graph", "delete-method", "DELETE", `/v1/graph/projects/${P}`, { headers: gAuth }, "405 METHOD_NOT_ALLOWED Read-only endpoint.");
  await record("graph", "put-method", "PUT", `/v1/graph/projects/${P}/query`, { headers: gAuth, body: {} });

  // contributions
  const cid = (n) => `golden-${n}`;
  const c1 = await record("graph", "contribute-basic", "POST", `/v1/graph/projects/${P}/contributions`, {
    headers: gAuth,
    body: {
      contributionId: cid("basic"),
      summary: "first batch",
      nodes: [
        { ref: "q", type: "question", title: "What is the golden capture", body: "A question body", provenance: source, status: "open" },
        { ref: "c1", type: "claim", title: "Pelicans migrate along coastlines", body: "claim one", provenance: source, aliases: ["pelican migration"], properties: { n: { v: 1 } } },
        { ref: "c2", type: "claim", title: "Quartz sampling needs calibration", body: "claim two", provenance: source },
        { ref: "d", type: "decision", title: "Capture goldens from Node", body: "decided", provenance: source, status: "accepted" },
        { ref: "r", type: "requirement", title: "Rust port matches the contract", body: "req", provenance: source, public: true },
      ],
      edges: [
        { type: "answers", from: "c1", to: "q", provenance: source },
        { type: "supports", from: "c2", to: "c1", provenance: source },
        { type: "answers", from: "d", to: "q", provenance: source },
        { type: "part_of", from: "r", to: "d", provenance: source },
      ],
    },
  }, "Receipt: contributionId,status,nodeIds,edgeIds,revision,conflicts,warnings. Bearer only; cookies ignored.");
  const nodeIds = c1.body.nodeIds;
  const [QID, C1, C2, DID, RID] = nodeIds;
  await record("graph", "contribute-replay", "POST", `/v1/graph/projects/${P}/contributions`, { headers: gAuth, body: { contributionId: cid("basic"), summary: "first batch", nodes: [{ ref: "q", type: "question", title: "What is the golden capture", body: "A question body", provenance: source, status: "open" }, { ref: "c1", type: "claim", title: "Pelicans migrate along coastlines", body: "claim one", provenance: source, aliases: ["pelican migration"], properties: { n: { v: 1 } } }, { ref: "c2", type: "claim", title: "Quartz sampling needs calibration", body: "claim two", provenance: source }, { ref: "d", type: "decision", title: "Capture goldens from Node", body: "decided", provenance: source, status: "accepted" }, { ref: "r", type: "requirement", title: "Rust port matches the contract", body: "req", provenance: source, public: true }], edges: [{ type: "answers", from: "c1", to: "q", provenance: source }, { type: "supports", from: "c2", to: "c1", provenance: source }, { type: "answers", from: "d", to: "q", provenance: source }, { type: "part_of", from: "r", to: "d", provenance: source }] } }, "Same id and same content: identical receipt, no new revision.");
  await record("graph", "contribute-id-reused", "POST", `/v1/graph/projects/${P}/contributions`, { headers: gAuth, body: { contributionId: cid("basic"), summary: "changed", nodes: [] } }, "IDEMPOTENCY_KEY_REUSED conflict.");
  await record("graph", "contribute-duplicate-title", "POST", `/v1/graph/projects/${P}/contributions`, { headers: gAuth, body: { contributionId: cid("dup"), nodes: [{ type: "claim", title: "Pelicans migrate along coastlines", body: "dup", provenance: source }] } }, "Probable duplicate (similarity >= 0.88 / equal normalised title): conflict, nothing applied.");
  await record("graph", "contribute-duplicate-alias", "POST", `/v1/graph/projects/${P}/contributions`, { headers: gAuth, body: { contributionId: cid("dupalias"), nodes: [{ type: "claim", title: "A wholly different title", aliases: ["Pelican Migration"], body: "x", provenance: source }] } });
  await record("graph", "contribute-near-duplicate", "POST", `/v1/graph/projects/${P}/contributions`, { headers: gAuth, body: { contributionId: cid("neardup"), nodes: [{ type: "claim", title: "Pelicans migrate along coastline", body: "x", provenance: source }] } }, "Near-duplicate by similarity.");
  await record("graph", "contribute-orphan-warning", "POST", `/v1/graph/projects/${P}/contributions`, { headers: gAuth, body: { contributionId: cid("orphan"), nodes: [{ type: "task", title: "Lonely task node", body: "no edge", provenance: source, status: "bogus-status" }] } }, "Warnings ORPHAN_NODE and STATUS_UNKNOWN.");
  const weak = await record("graph", "contribute-weak-relation", "POST", `/v1/graph/projects/${P}/contributions`, { headers: gAuth, body: { contributionId: cid("weak"), nodes: [{ ref: "t", type: "task", title: "Weakly linked task", body: "x", provenance: source, status: "open" }], edges: [{ type: "mentions", from: "t", to: DID, provenance: source }] } }, "Warning WEAK_RELATION.");
  await record("graph", "contribute-unknown-node", "POST", `/v1/graph/projects/${P}/contributions`, { headers: gAuth, body: { contributionId: cid("unk"), edges: [{ type: "supports", from: "019a4000-0000-7000-8000-0000000000aa", to: C1, provenance: source }] } });
  await record("graph", "contribute-invalid-shape", "POST", `/v1/graph/projects/${P}/contributions`, { headers: gAuth, body: { contributionId: cid("shape"), nodes: [{ type: "nonsense", title: "x", provenance: source }] } });
  await record("graph", "contribute-unknown-field", "POST", `/v1/graph/projects/${P}/contributions`, { headers: gAuth, body: { contributionId: cid("field"), extra: true } });
  await record("graph", "contribute-read-only-token", "POST", `/v1/graph/projects/${P}/contributions`, { headers: { authorization: `Bearer ${RO}` }, body: { contributionId: cid("ro"), nodes: [] } });
  await record("graph", "contribute-anonymous", "POST", `/v1/graph/projects/${SEED.publicProject}/contributions`, { headers: {}, body: { contributionId: cid("anon"), nodes: [] } });
  await record("graph", "contribute-cookie-ignored", "POST", `/v1/graph/projects/${P}/contributions`, { headers: { cookie: owner.cookie, origin: webOrigin, "x-cboard-csrf": owner.csrf }, body: { contributionId: cid("cookie"), nodes: [] } }, "Writes ignore cookies: anonymous => 401/403.");
  await record("graph", "contribute-wrong-content-type", "POST", `/v1/graph/projects/${P}/contributions`, { headers: { ...gAuth, "content-type": "text/plain" }, raw: "{}" }, "415 CONTENT_TYPE.");
  await record("graph", "contribute-invalid-json", "POST", `/v1/graph/projects/${P}/contributions`, { headers: { ...gAuth, "content-type": "application/json" }, raw: "{oops" }, "400 INVALID_JSON.");
  await record("graph", "contribute-too-large", "POST", `/v1/graph/projects/${P}/contributions`, { headers: { ...gAuth, "content-type": "application/json" }, raw: JSON.stringify({ contributionId: cid("big"), summary: "x".repeat(210000) }) }, "> 200000 bytes: 413 SIZE_LIMIT.");
  await record("graph", "contribute-publish-as-ro-editor", "POST", `/v1/graph/projects/${P}/contributions`, { headers: gAuth, body: { contributionId: cid("pub"), nodes: [{ ref: "p", type: "claim", title: "A public-flagged claim", body: "x", provenance: source, public: true }], edges: [{ type: "supports", from: "p", to: C1, provenance: source }] } });

  // document pages
  const cite = (id) => `[[cite:${id}]]`;
  const pageBody = `Pelicans: ${cite(C1)}\n\nQuartz: ${cite(C2)}`;
  await record("graph", "contribute-document-page", "POST", `/v1/graph/projects/${P}/contributions`, { headers: gAuth, body: { contributionId: cid("page1"), nodes: [{ ref: "pg", type: "document_page", title: "Overview page", body: pageBody, properties: { document: "prd", order: 1 }, provenance: source }, { ref: "pg2", type: "document_page", title: "Second page", body: `More ${cite(C2)}`, properties: { document: "prd", order: 2 }, provenance: source }], edges: [{ type: "derived_from", from: "pg", to: C1, provenance: source }, { type: "derived_from", from: "pg", to: C2, provenance: source }, { type: "derived_from", from: "pg2", to: C2, provenance: source }] } }, "Document pages: layer documents, [[cite:<uuid>]] needs derived_from edges.");
  await record("graph", "contribute-uncited-page", "POST", `/v1/graph/projects/${P}/contributions`, { headers: gAuth, body: { contributionId: cid("page2"), nodes: [{ ref: "pgx", type: "document_page", title: "Uncited page", body: "No citations here at all", properties: { document: "prd", order: 3 }, provenance: source }], edges: [{ type: "derived_from", from: "pgx", to: C1, provenance: source }] } }, "UNCITED_PARAGRAPH warning.");
  const WID = weak.body.nodeIds[0];
  await record("graph", "contribute-revision", "POST", `/v1/graph/projects/${P}/contributions`, { headers: gAuth, body: { contributionId: cid("rev"), revisions: [{ nodeId: C2, expectedRevision: 1, body: "claim two, revised", status: "recorded", provenance: source }] } }, "Revision of an existing node (expectedRevision must equal the head). Cited document pages become stale.");
  await record("graph", "contribute-stale-revision", "POST", `/v1/graph/projects/${P}/contributions`, { headers: gAuth, body: { contributionId: cid("stale"), revisions: [{ nodeId: C2, expectedRevision: 1, title: "Stale title", provenance: source }] } }, "expectedRevision no longer the head: conflict.");
  await record("graph", "contribute-withdraw", "POST", `/v1/graph/projects/${P}/contributions`, { headers: gAuth, body: { contributionId: cid("withdraw"), revisions: [{ nodeId: WID, expectedRevision: 1, lifecycle: "withdrawn", reason: "golden withdraw", provenance: source }] } }, "lifecycle withdrawn needs a reason.");
  const dupe = await send("POST", `/v1/graph/projects/${P}/contributions`, { headers: gAuth, body: { contributionId: cid("merge-src"), nodes: [{ ref: "dupe", type: "claim", title: "Totally unrelated merge candidate xyz", body: "to merge", provenance: source }], edges: [{ type: "supports", from: "dupe", to: C1, provenance: source }] } });
  await record("graph", "contribute-merged-into", "POST", `/v1/graph/projects/${P}/contributions`, { headers: gAuth, body: { contributionId: cid("merge"), revisions: [{ nodeId: dupe.body.nodeIds[0], expectedRevision: 1, lifecycle: "merged_into", mergedInto: C1, reason: "golden merge", provenance: source }] } }, "lifecycle merged_into keeps mergedInto pointing at the surviving node.");
  await record("graph", "contribute-withdraw-no-reason", "POST", `/v1/graph/projects/${P}/contributions`, { headers: gAuth, body: { contributionId: cid("withdraw2"), revisions: [{ nodeId: C1, expectedRevision: 1, lifecycle: "withdrawn", provenance: source }] } });
  // reads
  await record("graph", "query-all", "GET", `/v1/graph/projects/${P}/query`, { headers: gAuth });
  await record("graph", "query-text", "GET", `/v1/graph/projects/${P}/query?text=pelicans`, { headers: gAuth }, "Ranked text search; order not byte-compared.");
  await record("graph", "query-text-phrase", "GET", `/v1/graph/projects/${P}/query?text=${encodeURIComponent('"quartz sampling"')}`, { headers: gAuth });
  await record("graph", "query-text-exclude", "GET", `/v1/graph/projects/${P}/query?text=${encodeURIComponent("claim -pelicans")}`, { headers: gAuth });
  await record("graph", "query-text-short", "GET", `/v1/graph/projects/${P}/query?text=qu`, { headers: gAuth }, "Short query fallback (substring).");
  await record("graph", "query-text-stem", "GET", `/v1/graph/projects/${P}/query?text=migrating`, { headers: gAuth }, "English stemming.");
  await record("graph", "query-text-typo", "GET", `/v1/graph/projects/${P}/query?text=pelcans`, { headers: gAuth }, "Trigram similarity tier.");
  await record("graph", "query-types", "GET", `/v1/graph/projects/${P}/query?types=claim,decision`, { headers: gAuth });
  await record("graph", "query-layers", "GET", `/v1/graph/projects/${P}/query?layers=planning`, { headers: gAuth });
  await record("graph", "query-statuses", "GET", `/v1/graph/projects/${P}/query?statuses=open`, { headers: gAuth });
  await record("graph", "query-limit-cursor", "GET", `/v1/graph/projects/${P}/query?limit=2`, { headers: gAuth }, "nextCursor pagination.");
  await record("graph", "query-traverse", "GET", `/v1/graph/projects/${P}/query?node_id=${QID}&depth=1&direction=in`, { headers: gAuth });
  await record("graph", "query-traverse-relations", "GET", `/v1/graph/projects/${P}/query?node_id=${QID}&depth=2&direction=both&relations=answers,supports`, { headers: gAuth });
  await record("graph", "query-since", "GET", `/v1/graph/projects/${P}/query?since=1`, { headers: gAuth });
  await record("graph", "query-include-inactive", "GET", `/v1/graph/projects/${P}/query?include_inactive=true`, { headers: gAuth });
  await record("graph", "query-invalid", "GET", `/v1/graph/projects/${P}/query?bogus=1`, { headers: gAuth }, "400 INVALID_QUERY.");
  await record("graph", "query-invalid-depth", "GET", `/v1/graph/projects/${P}/query?depth=9`, { headers: gAuth });
  await record("graph", "query-bad-cursor", "GET", `/v1/graph/projects/${P}/query?cursor=019a4000-0000-7000-8000-0000000000aa`, { headers: gAuth });
  await record("graph", "query-anonymous-public", "GET", `/v1/graph/projects/${SEED.publicProject}/query`, {});
  await record("graph", "query-cookie-read", "GET", `/v1/graph/projects/${P}/query?types=claim`, { headers: { cookie: owner.cookie } }, "Session cookie accepted for GET reads.");
  await record("graph", "node", "GET", `/v1/graph/projects/${P}/nodes/${C1}`, { headers: gAuth }, "{node, edges, ...}.");
  await record("graph", "node-inactive", "GET", `/v1/graph/projects/${P}/nodes/${WID}?include_inactive=true`, { headers: gAuth });
  await record("graph", "node-missing", "GET", `/v1/graph/projects/${P}/nodes/019a4000-0000-7000-8000-0000000000aa`, { headers: gAuth });
  await record("graph", "node-bad-id", "GET", `/v1/graph/projects/${P}/nodes/zzz`, { headers: gAuth });
  await record("graph", "edges", "GET", `/v1/graph/projects/${P}/edges`, { headers: gAuth });
  await record("graph", "edges-limit", "GET", `/v1/graph/projects/${P}/edges?limit=2`, { headers: gAuth });
  await record("graph", "edges-namespace", "GET", `/v1/graph/projects/${P}/edges?namespace=default&limit=5`, { headers: gAuth });
  await record("graph", "edges-layers-since", "GET", `/v1/graph/projects/${P}/edges?layers=research&since=0`, { headers: gAuth });
  await record("graph", "edges-include-inactive", "GET", `/v1/graph/projects/${P}/edges?include_inactive=true`, { headers: gAuth });
  await record("graph", "documents-tree", "GET", `/v1/graph/projects/${P}/documents`, { headers: gAuth });
  const tree = await send("GET", `/v1/graph/projects/${P}/documents`, { headers: gAuth });
  await record("graph", "documents-page", "GET", `/v1/graph/projects/${P}/documents/prd/pages/${toolPageId(tree.body)}`, { headers: gAuth });
  await record("graph", "documents-page-missing", "GET", `/v1/graph/projects/${P}/documents/prd/pages/019a4000-0000-7000-8000-0000000000aa`, { headers: gAuth });
  await record("graph", "documents-export", "GET", `/v1/graph/projects/${P}/documents/prd/export`, { headers: gAuth }, "Markdown text, content-type text/markdown.");
  await record("graph", "documents-export-missing", "GET", `/v1/graph/projects/${P}/documents/nope/export`, { headers: gAuth });
  await record("graph", "view-prd", "GET", `/v1/graph/projects/${P}/views/prd`, { headers: gAuth });
  await record("graph", "view-plan", "GET", `/v1/graph/projects/${P}/views/plan`, { headers: gAuth });
  await record("graph", "view-research", "GET", `/v1/graph/projects/${P}/views/research`, { headers: gAuth });
  await record("graph", "view-handoff", "GET", `/v1/graph/projects/${P}/views/handoff`, { headers: gAuth });
  await record("graph", "view-invalid", "GET", `/v1/graph/projects/${P}/views/other`, { headers: gAuth });
  // node visibility (publish gate) on the session API
  await record("graph", "node-visibility-publish", "PUT", `/v1/projects/${P}/nodes/${C2}/visibility`, { headers: owner.headers, body: { public: true } }, "Session + CSRF, JSON {public:boolean}.");
  await record("graph", "node-visibility-unpublish", "PUT", `/v1/projects/${P}/nodes/${C2}/visibility`, { headers: owner.headers, body: { public: false } });
  await record("graph", "node-visibility-invalid", "PUT", `/v1/projects/${P}/nodes/${C2}/visibility`, { headers: owner.headers, body: { public: "yes" } });
  await record("graph", "node-visibility-as-viewer", "PUT", `/v1/projects/${SEED.privateProject}/nodes/${C2}/visibility`, { headers: viewer.headers, body: { public: true } });
  await record("graph", "node-visibility-missing-node", "PUT", `/v1/projects/${P}/nodes/019a4000-0000-7000-8000-0000000000aa/visibility`, { headers: owner.headers, body: { public: true } });

  // public project anonymous read flow (published node only)
  await send("POST", `/v1/graph/projects/${SEED.publicProject}/contributions`, { headers: { authorization: `Bearer ${PUBTOKEN}` }, body: { contributionId: cid("pubproj"), nodes: [{ ref: "a", type: "claim", title: "Public project claim", body: "visible", provenance: source, public: true }, { ref: "b", type: "claim", title: "Hidden project claim", body: "hidden", provenance: source }, { ref: "c", type: "question", title: "Public question here", body: "q", provenance: source, public: true }], edges: [{ type: "answers", from: "a", to: "c", provenance: source }, { type: "supports", from: "b", to: "a", provenance: source }] } });
  await record("graph", "public-query-anonymous", "GET", `/v1/graph/projects/${SEED.publicProject}/query?text=claim`, {}, "Anonymous readers see only nodes marked public.");
  await record("graph", "public-edges-anonymous", "GET", `/v1/graph/projects/${SEED.publicProject}/edges`, {});
  await record("graph", "public-query-member", "GET", `/v1/graph/projects/${SEED.publicProject}/query?text=claim`, { headers: { authorization: `Bearer ${PUBTOKEN}` } });
  const pubDetail = await send("GET", `/v1/graph/projects/${SEED.publicProject}/query?text=hidden`, { headers: { authorization: `Bearer ${PUBTOKEN}` } });
  const hiddenId = pubDetail.body?.nodes?.[0]?.id;
  if (hiddenId) await record("graph", "public-node-hidden-anonymous", "GET", `/v1/graph/projects/${SEED.publicProject}/nodes/${hiddenId}`, {}, "Non-public node of a public project: not found for anonymous.");

  // ===== boards (HTTP) =====================================================================
  const boards = await record("boards", "list", "GET", `/v1/projects/${P}/boards`, { headers: { cookie: owner.cookie } }, "{projectId, boards:[{id,projectId,surface,name,sourceBoardIds,mode}]} (camelCase) — default Human + AI boards.");
  const HUMAN = boards.body.boards.find((b) => b.surface === "human").id;
  const AI = boards.body.boards.find((b) => b.surface === "ai").id;
  nameId(HUMAN, "human-board");
  nameId(AI, "ai-board");
  await record("boards", "list-anonymous-private", "GET", `/v1/projects/${P}/boards`, {});
  await record("boards", "list-anonymous-public", "GET", `/v1/projects/${SEED.publicProject}/boards`, {});
  await record("boards", "list-bearer-rejected", "GET", `/v1/projects/${P}/boards`, { headers: { authorization: `Bearer ${RW}` } }, "Agents never use board HTTP: 403 BROWSER_ONLY.");
  await record("boards", "list-cross-site", "GET", `/v1/projects/${P}/boards`, { headers: { cookie: owner.cookie, "sec-fetch-site": "cross-site" } }, "403 CROSS_SITE.");
  await record("boards", "list-bad-session", "GET", `/v1/projects/${P}/boards`, { headers: { cookie: "cboard_session=garbage" } }, "Invalid session cookie: 401 UNAUTHENTICATED.");
  await record("boards", "list-bad-project", "GET", `/v1/projects/zzz/boards`, { headers: { cookie: owner.cookie } });
  await record("boards", "list-method", "POST", `/v1/projects/${P}/boards`, { headers: owner.headers, body: {} });
  const fileBytes = Buffer.from("golden-file-bytes");
  const sha = createHash("sha256").update(fileBytes).digest("hex");
  await recordBinary("boards", "file-put-new", "PUT", `/v1/boards/${HUMAN}/files/${sha}`, owner.headers, fileBytes, "image/png", "201 on new, 200 when it already exists.");
  await recordBinary("boards", "file-put-existing", "PUT", `/v1/boards/${HUMAN}/files/${sha}`, owner.headers, fileBytes, "image/png");
  await recordBinary("boards", "file-put-hash-mismatch", "PUT", `/v1/boards/${HUMAN}/files/${"0".repeat(64)}`, owner.headers, fileBytes, "image/png", "400 HASH_MISMATCH.");
  await recordBinary("boards", "file-put-bad-hash", "PUT", `/v1/boards/${HUMAN}/files/not-a-hash`, owner.headers, fileBytes, "image/png", "400 BAD_HASH.");
  await recordBinary("boards", "file-put-empty", "PUT", `/v1/boards/${HUMAN}/files/${createHash("sha256").update("").digest("hex")}`, owner.headers, Buffer.alloc(0), "image/png", "400 EMPTY_BODY.");
  await recordBinary("boards", "file-put-unsupported-type", "PUT", `/v1/boards/${HUMAN}/files/${sha}`, owner.headers, fileBytes, "text/plain", "415 UNSUPPORTED_MEDIA_TYPE.");
  const seedHumanBoard = (await send("GET", `/v1/projects/${SEED.privateProject}/boards`, { headers: { cookie: viewer.cookie } })).body.boards.find((b) => b.surface === "human").id;
  await recordBinary("boards", "file-put-viewer", "PUT", `/v1/boards/${seedHumanBoard}/files/${sha}`, { cookie: viewer.cookie, "x-cboard-csrf": viewer.csrf, origin: webOrigin }, fileBytes, "image/png", "Viewer role cannot write files (READ_ONLY 403).");
  await recordBinary("boards", "file-put-non-member", "PUT", `/v1/boards/${HUMAN}/files/${sha}`, { cookie: viewer.cookie, "x-cboard-csrf": viewer.csrf, origin: webOrigin }, fileBytes, "image/png", "Not a member of the board's project: 404.");
  await recordBinary("boards", "file-put-bad-origin", "PUT", `/v1/boards/${HUMAN}/files/${sha}`, { ...owner.headers, origin: "http://evil.example" }, fileBytes, "image/png", "403 CROSS_SITE.");
  await recordBinary("boards", "file-put-no-csrf", "PUT", `/v1/boards/${HUMAN}/files/${sha}`, { cookie: owner.cookie, origin: webOrigin }, fileBytes, "image/png");
  await recordBinary("boards", "file-put-bearer", "PUT", `/v1/boards/${HUMAN}/files/${sha}`, { authorization: `Bearer ${RW}`, origin: webOrigin }, fileBytes, "image/png", "403 BROWSER_ONLY.");
  const big = Buffer.alloc(5 * 1024 * 1024 + 10, 1);
  await recordBinary("boards", "file-put-too-large", "PUT", `/v1/boards/${HUMAN}/files/${createHash("sha256").update(big).digest("hex")}`, owner.headers, big, "image/png", "> 5 MiB: 413 (see code).");
  await record("boards", "file-get", "GET", `/v1/boards/${HUMAN}/files/${sha}`, { headers: { cookie: owner.cookie } }, "Raw bytes with the stored content-type.");
  await record("boards", "file-get-missing", "GET", `/v1/boards/${HUMAN}/files/${"1".repeat(64)}`, { headers: { cookie: owner.cookie } });
  await record("boards", "file-get-anonymous-private", "GET", `/v1/boards/${HUMAN}/files/${sha}`, {});
  await record("boards", "file-get-bad-hash", "GET", `/v1/boards/${HUMAN}/files/zzz`, { headers: { cookie: owner.cookie } });
  await record("boards", "file-get-bad-board", "GET", `/v1/boards/019a4000-0000-7000-8000-0000000000aa/files/${sha}`, { headers: { cookie: owner.cookie } });

  // ===== WebSocket =========================================================================
  await captureWebSockets({ HUMAN, AI, owner, editor, viewer, ownerPool });

  // ===== MCP ===============================================================================
  await captureMcp({ P, T, RW, RO, BR, PUBTOKEN, SEEDRW, QID, C1, C2, DID, RID, HUMAN, AI, owner });

  // ===== policy truth table, similarity, frac index ========================================
  captureTruthTable();
  await captureSimilarity(ownerPool);
  captureFracIndex();
}

/** Binary-safe PUT recorder (raw bytes cannot go through the text helper). */
async function recordBinary(area, name, method, urlPath, headers, bytes, contentType, notes = "") {
  const res = await fetch(base + urlPath, {
    method,
    headers: { ...headers, "content-type": contentType },
    body: bytes.length === 0 ? undefined : bytes,
    redirect: "manual",
    signal: AbortSignal.timeout(30000),
  }).catch((e) => ({ failed: e }));
  if (res.failed) {
    writeFixture(area, name, { request: { method, path: urlPath, headers: describeRequestHeaders({ ...headers, "content-type": contentType }), raw_body: `<${String(bytes.length)} bytes>` }, response: { status: null, error: String(res.failed.message ?? res.failed) }, notes: `${notes} (connection failed)` });
    return;
  }
  const text = await res.text();
  let parsed = text;
  let bodyFormat = "text";
  try {
    parsed = JSON.parse(text);
    bodyFormat = "json";
  } catch {
    if (text === "") {
      parsed = null;
      bodyFormat = "empty";
    }
  }
  const respHeaders = {};
  for (const n of KEEP_RESPONSE_HEADERS) if (res.headers.get(n) !== null) respHeaders[n] = res.headers.get(n);
  writeFixture(area, name, {
    request: { method, path: urlPath, headers: describeRequestHeaders({ ...headers, "content-type": contentType }), raw_body: `<${String(bytes.length)} bytes>` },
    response: { status: res.status, headers: respHeaders, body_format: bodyFormat, body: parsed },
    notes,
  });
}

function toolPageId(tree) {
  const found = JSON.stringify(tree).match(/"id":"([0-9a-f-]{36})"/g) ?? [];
  const last = found[found.length - 1];
  return last ? last.slice(6, -1) : "019a4000-0000-7000-8000-0000000000aa";
}

// ---------------------------------------------------------------------------------------------
// WebSocket scenarios
// ---------------------------------------------------------------------------------------------
async function captureWebSockets({ HUMAN, AI, owner, editor, viewer, ownerPool }) {
  const privateHuman = (
    await send("GET", `/v1/projects/${SEED.privateProject}/boards`, { headers: { cookie: editor.cookie } })
  ).body.boards.find((b) => b.surface === "human").id;
  nameId(privateHuman, "seed-human-board");

  // 1. hello -> snapshot, ops -> ack, ping/pong
  {
    const c = openSocket(HUMAN, { session: owner });
    await c.opened;
    c.send({ type: "hello", protocol: 1, lastSeq: null });
    await c.next((m) => m.type === "snapshot");
    c.send({ type: "ops", clientOpId: "op-1", elements: [wireElement("el-1"), wireElement("el-2", { x: 300, index: "a1" })] });
    await c.next((m) => m.type === "ack");
    c.send({ type: "ops", clientOpId: "op-2", elements: [wireElement("el-1", { version: 1, versionNonce: 9 })] });
    await c.next((m) => m.type === "ack" && m.clientOpId === "op-2");
    c.send({ type: "ops", clientOpId: "op-3", elements: [wireElement("el-1", { version: 2, versionNonce: 11, x: 55 })] });
    await c.next((m) => m.type === "ack" && m.clientOpId === "op-3");
    c.send({ type: "ops", clientOpId: "op-4", elements: [wireElement("el-3", { type: "rectangle", id: "el-3", width: -1, version: 1 })] });
    await c.next((m) => m.type === "ack" && m.clientOpId === "op-4");
    c.send({ type: "ping" });
    await c.next((m) => m.type === "pong");
    c.close();
    await c.waitClosed();
    saveTranscript("hello-ops-ack", c, { path: `/ws/boards/${HUMAN}`, headers: { origin: "<web-origin>", cookie: "cboard_session=<cookie>" } }, "Owner session: hello->snapshot, ops->ack (accepted/stale), ping->pong. el-1 v1 again with a new nonce is a same-version conflict (stale/tie).");
  }
  // 2. reconnect with lastSeq (delta) and two clients convergence + presence
  {
    const a = openSocket(HUMAN, { session: owner });
    const b = openSocket(HUMAN, { session: editor });
    await Promise.all([a.opened, b.opened]);
    a.send({ type: "hello", protocol: 1, lastSeq: 0 });
    b.send({ type: "hello", protocol: 1, lastSeq: null });
    await a.next((m) => m.type === "snapshot");
    await b.next((m) => m.type === "snapshot");
    a.send({ type: "ops", clientOpId: "a-1", elements: [wireElement("conv-1", { x: 1 })] });
    await a.next((m) => m.type === "ack");
    await b.next((m) => m.type === "delta");
    b.send({ type: "presence", pointer: { x: 5, y: 6 }, selection: ["conv-1"], tool: "selection" });
    await a.next((m) => m.type === "presence");
    b.send({ type: "ops", clientOpId: "b-1", elements: [wireElement("conv-1", { version: 2, versionNonce: 21, x: 77 })] });
    await b.next((m) => m.type === "ack");
    await a.next((m) => m.type === "delta");
    a.close();
    b.close();
    await Promise.all([a.waitClosed(), b.waitClosed()]);
    // editor on the created project is not a member -> expect 4403; record the owner side only.
    saveTranscript("two-clients-owner-side", a, { path: `/ws/boards/${HUMAN}`, note: "client A; B (editor session) is NOT a member of this project" }, "Owner A with lastSeq=0 gets a delta-style snapshot; B is a non-member: see two-clients-nonmember-side.");
    saveTranscript("two-clients-nonmember-side", b, { path: `/ws/boards/${HUMAN}` }, "Non-member session on a private project: socket accepted then closed 4403, no snapshot.");
  }
  // convergence on the seed project where owner and editor are both members
  {
    const a = openSocket(privateHuman, { session: owner });
    const b = openSocket(privateHuman, { session: editor });
    await Promise.all([a.opened, b.opened]);
    a.send({ type: "hello", protocol: 1, lastSeq: null });
    b.send({ type: "hello", protocol: 1, lastSeq: null });
    await a.next((m) => m.type === "snapshot");
    await b.next((m) => m.type === "snapshot");
    a.send({ type: "ops", clientOpId: "a-1", elements: [wireElement("conv-a", { x: 1 })] });
    await a.next((m) => m.type === "ack");
    await b.next((m) => m.type === "delta");
    b.send({ type: "ops", clientOpId: "b-1", elements: [wireElement("conv-b", { x: 2, index: "a1" })] });
    await b.next((m) => m.type === "ack");
    await a.next((m) => m.type === "delta");
    b.send({ type: "presence", pointer: { x: 5, y: 6 }, selection: ["conv-a"], tool: "selection" });
    await a.next((m) => m.type === "presence");
    b.send({ type: "presence", pointer: null, selection: [], tool: null });
    await a.next((m) => m.type === "presence");
    a.send({ type: "ops", clientOpId: "a-2", elements: [wireElement("conv-b", { version: 1, versionNonce: 1 })] });
    await a.next((m) => m.type === "ack" && m.clientOpId === "a-2");
    a.close();
    b.close();
    await Promise.all([a.waitClosed(), b.waitClosed()]);
    saveTranscript("convergence-client-a", a, { path: `/ws/boards/${privateHuman}`, headers: { cookie: "owner session" } }, "Seed private project, owner (client A). Delta fan-out, presence relay, same-version stale reject.");
    saveTranscript("convergence-client-b", b, { path: `/ws/boards/${privateHuman}`, headers: { cookie: "editor session" } }, "Seed private project, editor (client B).");
  }
  // 3. viewer is read-only
  {
    const v = openSocket(privateHuman, { session: viewer });
    await v.opened;
    v.send({ type: "hello", protocol: 1, lastSeq: null });
    await v.next((m) => m.type === "snapshot");
    v.send({ type: "ops", clientOpId: "v-1", elements: [wireElement("viewer-el")] });
    await v.next((m) => m.type === "ack");
    v.close();
    await v.waitClosed();
    saveTranscript("viewer-read-only", v, { path: `/ws/boards/${privateHuman}` }, "Viewer: snapshot mode read; ops rejected read_only.");
  }
  // 4. anonymous on public project / private project
  {
    const publicBoards = (await send("GET", `/v1/projects/${SEED.publicProject}/boards`, {})).body.boards;
    const pubHuman = publicBoards.find((b) => b.surface === "human").id;
    nameId(pubHuman, "public-human-board");
    const anon = openSocket(pubHuman, {});
    await anon.opened;
    anon.send({ type: "hello", protocol: 1, lastSeq: null });
    await anon.next((m) => m.type === "snapshot");
    anon.send({ type: "ops", clientOpId: "anon-1", elements: [wireElement("anon-el")] });
    await anon.next((m) => m.type === "ack");
    anon.close();
    await anon.waitClosed();
    saveTranscript("anonymous-public-read", anon, { path: `/ws/boards/${pubHuman}`, headers: { cookie: "(none)" } }, "Anonymous read of a public project board: mode read, ops rejected read_only.");
    const anonPriv = openSocket(privateHuman, {});
    await anonPriv.opened;
    anonPriv.send({ type: "hello", protocol: 1, lastSeq: null });
    await anonPriv.waitClosed();
    saveTranscript("anonymous-private-denied", anonPriv, { path: `/ws/boards/${privateHuman}` }, "Anonymous on a private project: close 4401/4403.");
  }
  // 5. bad requests
  {
    const nf = openSocket("019a4000-0000-7000-8000-0000000000aa", { session: owner });
    await nf.opened;
    nf.send({ type: "hello", protocol: 1, lastSeq: null });
    await nf.waitClosed();
    saveTranscript("board-not-found", nf, { path: "/ws/boards/<missing>" }, "Close 4404.");
    const bad = openSocket(privateHuman, { session: owner });
    await bad.opened;
    bad.ws.send("not json");
    bad.frames.push({ dir: "out", msg: "not json" });
    await bad.waitClosed();
    saveTranscript("bad-frame", bad, { path: `/ws/boards/${privateHuman}` }, "Invalid JSON: close 4400.");
    const wrongProto = openSocket(privateHuman, { session: owner });
    await wrongProto.opened;
    wrongProto.send({ type: "hello", protocol: 2, lastSeq: null });
    await wrongProto.waitClosed();
    saveTranscript("wrong-protocol", wrongProto, { path: `/ws/boards/${privateHuman}` }, "protocol != 1: close 4400.");
    const twice = openSocket(privateHuman, { session: owner });
    await twice.opened;
    twice.send({ type: "hello", protocol: 1, lastSeq: null });
    await twice.next((m) => m.type === "snapshot");
    twice.send({ type: "hello", protocol: 1, lastSeq: null });
    await twice.waitClosed();
    saveTranscript("second-hello", twice, { path: `/ws/boards/${privateHuman}` }, "One hello per connection: second closes 4400.");
    const noHello = openSocket(privateHuman, { session: owner });
    await noHello.opened;
    noHello.send({ type: "ping" });
    await noHello.waitClosed(13000);
    saveTranscript("ops-before-hello", noHello, { path: `/ws/boards/${privateHuman}` }, "A frame before hello (other than hello): see close code; no hello within 10 s closes 4408.");
    const badSession = openSocket(privateHuman, { session: { cookie: "cboard_session=garbage" } });
    await badSession.opened;
    badSession.send({ type: "hello", protocol: 1, lastSeq: null });
    await badSession.waitClosed();
    saveTranscript("invalid-session", badSession, { path: `/ws/boards/${privateHuman}` }, "Invalid cookie: close 4401.");
    const crossOrigin = openSocket(privateHuman, { session: owner, origin: "http://evil.example" });
    await crossOrigin.opened;
    crossOrigin.send({ type: "hello", protocol: 1, lastSeq: null });
    await crossOrigin.waitClosed();
    saveTranscript("bad-origin", crossOrigin, { path: `/ws/boards/${privateHuman}`, headers: { origin: "http://evil.example" } }, "Origin outside the allow-list.");
    const hugeFrame = openSocket(privateHuman, { session: owner });
    await hugeFrame.opened;
    hugeFrame.send({ type: "hello", protocol: 1, lastSeq: null });
    await hugeFrame.next((m) => m.type === "snapshot");
    hugeFrame.ws.send(JSON.stringify({ type: "ping", pad: "x".repeat(1100000) }));
    hugeFrame.frames.push({ dir: "out", msg: "<ping frame padded to 1.1 MB>" });
    await hugeFrame.waitClosed();
    saveTranscript("frame-too-large", hugeFrame, { path: `/ws/boards/${privateHuman}` }, "Frame > 1 MiB: close 4413 (or ws-level 1009).");
    const elTooBig = openSocket(privateHuman, { session: owner });
    await elTooBig.opened;
    elTooBig.send({ type: "hello", protocol: 1, lastSeq: null });
    await elTooBig.next((m) => m.type === "snapshot");
    elTooBig.send({ type: "ops", clientOpId: "big", elements: [wireElement("fat", { text: "x".repeat(300000) })] });
    await elTooBig.next((m) => m.type === "ack");
    elTooBig.send({ type: "ops", clientOpId: "long-id", elements: [wireElement("i".repeat(200))] });
    await elTooBig.next((m) => m.type === "ack" || false, 2000);
    elTooBig.close();
    await elTooBig.waitClosed();
    saveTranscript("element-too-large", elTooBig, { path: `/ws/boards/${privateHuman}` }, "Element JSON > 262144 bytes: rejected too_large. An id > 128 chars is a protocol violation (close 4400).");
  }
  // 6. rate limit transcript: waves of 30 batches
  {
    const r = openSocket(privateHuman, { session: owner });
    await r.opened;
    r.send({ type: "hello", protocol: 1, lastSeq: null });
    await r.next((m) => m.type === "snapshot");
    let n = 0;
    const summary = [];
    for (let wave = 0; wave < 4; wave += 1) {
      const startFrames = r.frames.length;
      for (let i = 0; i < 30; i += 1) {
        n += 1;
        r.send({ type: "ops", clientOpId: `rl-${String(n)}`, elements: [wireElement(`rl-${String(n)}`, { x: n })] });
      }
      for (let i = 0; i < 30; i += 1) {
        const ack = await r.next((m) => m.type === "ack");
        if (!ack) break;
      }
      void startFrames;
    }
    const acks = r.frames.filter((f) => f.dir === "in" && f.msg.type === "ack").map((f) => f.msg);
    for (const a of acks) summary.push({ clientOpId: a.clientOpId, accepted: a.accepted.length, rejected: a.rejected.map((x) => x.reason) });
    r.close();
    await r.waitClosed();
    writeFixture("ws", "rate-limit-ops", {
      request: { path: `/ws/boards/${privateHuman}`, steps: "hello, then 4 waves of 30 single-element ops batches sent back to back (waiting for all 30 acks per wave)" },
      response: { ack_summary: summary, close: r.state.closed },
      notes: "Token bucket 30 batches/s, burst 60: later batches are acked with every element rejected rate_limited (current:null), nothing written.",
    });
    const pings = openSocket(privateHuman, { session: owner });
    await pings.opened;
    pings.send({ type: "hello", protocol: 1, lastSeq: null });
    await pings.next((m) => m.type === "snapshot");
    for (let i = 0; i < 400; i += 1) pings.ws.send(JSON.stringify({ type: "ping" }));
    pings.frames.push({ dir: "out", msg: "<400 ping frames sent back to back>" });
    await pings.waitClosed(6000);
    writeFixture("ws", "rate-limit-frames", {
      request: { path: `/ws/boards/${privateHuman}`, steps: "hello, then 400 ping frames back to back" },
      response: { pong_count: pings.frames.filter((f) => f.dir === "in" && f.msg.type === "pong").length, close: pings.state.closed },
      notes: "120 frames/s, burst 240 then close 4429; more than 32 pending frames also close 4429 (queue_full). The 8 MiB unsent-buffer close 1013 is spec-defined, not captured.",
    });
  }
  // 7. AI board: human edits and agent presence of provenance (agent ops come via MCP later); human cannot via ws? record snapshot of AI board
  {
    const c = openSocket(AI, { session: owner });
    await c.opened;
    c.send({ type: "hello", protocol: 1, lastSeq: null });
    await c.next((m) => m.type === "snapshot");
    c.send({ type: "ops", clientOpId: "ai-human", elements: [wireElement("ai-human-el")] });
    await c.next((m) => m.type === "ack");
    c.close();
    await c.waitClosed();
    saveTranscript("ai-board-human-edit", c, { path: `/ws/boards/${AI}` }, "Humans can edit the AI board over the socket (meta.authorKind human).");
  }
  // 8. permission change / revoke on the seed private project (editor member)
  {
    const e = openSocket(privateHuman, { session: editor });
    await e.opened;
    e.send({ type: "hello", protocol: 1, lastSeq: null });
    await e.next((m) => m.type === "snapshot");
    await ownerPool.query("UPDATE project_members SET role='viewer' WHERE project_id=$1 AND user_id=$2", [SEED.privateProject, SEED.editor]).catch((err) => e.frames.push({ dir: "note", msg: `role update failed: ${err.message}` }));
    await e.next((m) => m.type === "perm", 6000);
    e.send({ type: "ops", clientOpId: "after-demote", elements: [wireElement("demoted-el")] });
    await e.next((m) => m.type === "ack", 4000);
    await ownerPool.query("DELETE FROM project_members WHERE project_id=$1 AND user_id=$2", [SEED.privateProject, SEED.editor]).catch((err) => e.frames.push({ dir: "note", msg: `member delete failed: ${err.message}` }));
    await e.waitClosed(8000);
    saveTranscript("role-change-then-revoke", e, { path: `/ws/boards/${privateHuman}`, steps: "editor session; DB: role editor->viewer, then membership removed" }, "Role change pushes perm; ops then rejected read_only; revoked membership closes 4403 (no ack/snapshot).");
    await ownerPool.query("INSERT INTO project_members(project_id,user_id,role) VALUES($1,$2,'editor') ON CONFLICT DO NOTHING", [SEED.privateProject, SEED.editor]);
    await ownerPool.query("UPDATE project_members SET role='editor' WHERE project_id=$1 AND user_id=$2", [SEED.privateProject, SEED.editor]);
  }
  // 9. archived project degrades edit to read
  {
    const bd = (await send("GET", `/v1/projects/${SEED.privateProject}/boards`, { headers: { cookie: owner.cookie } })).body.boards;
    void bd;
    await send("POST", `/v1/projects/${SEED.privateProject}/archive`, { headers: owner.headers });
    const a = openSocket(privateHuman, { session: owner });
    await a.opened;
    a.send({ type: "hello", protocol: 1, lastSeq: null });
    await a.next((m) => m.type === "snapshot");
    a.send({ type: "ops", clientOpId: "arch-1", elements: [wireElement("arch-el")] });
    await a.next((m) => m.type === "ack");
    a.close();
    await a.waitClosed();
    saveTranscript("archived-degrades-to-read", a, { path: `/ws/boards/${privateHuman}` }, "Archived project: owner socket is read mode; ops rejected read_only.");
    await send("POST", `/v1/projects/${SEED.privateProject}/restore`, { headers: owner.headers });
  }
}

// ---------------------------------------------------------------------------------------------
// MCP scenarios
// ---------------------------------------------------------------------------------------------
async function captureMcp({ P, T, RW, RO, BR, PUBTOKEN, SEEDRW, QID, C1, C2, DID, HUMAN, AI }) {
  const url = "/mcp";
  const purl = `/mcp/p/${P}`;
  const init = await mcp("mcp/protocol", "initialize", url, rpc("initialize", { protocolVersion: "2025-06-18", capabilities: {}, clientInfo: { name: "golden", version: "1.0.0" } }), { token: RW, notes: "Full initialize result (protocolVersion, capabilities, serverInfo, instructions)." });
  const protoVersion = init.body?.result?.protocolVersion ?? "2025-06-18";
  const pv = { "mcp-protocol-version": protoVersion };
  await mcp("mcp/protocol", "initialize-old-version", url, rpc("initialize", { protocolVersion: "2024-11-05", capabilities: {}, clientInfo: { name: "golden", version: "1.0.0" } }), { token: RW, notes: "Older protocol version negotiation." });
  await mcp("mcp/protocol", "initialize-anonymous", url, rpc("initialize", { protocolVersion: "2025-06-18", capabilities: {}, clientInfo: { name: "golden", version: "1.0.0" } }), { notes: "Anonymous initialize is allowed." });
  await mcp("mcp/protocol", "initialize-project-url", purl, rpc("initialize", { protocolVersion: "2025-06-18", capabilities: {}, clientInfo: { name: "golden", version: "1.0.0" } }), { token: RW });
  await mcp("mcp/protocol", "notification-initialized", url, { jsonrpc: "2.0", method: "notifications/initialized" }, { token: RW, headers: pv, notes: "Notifications: 202 with empty body." });
  await mcp("mcp/protocol", "ping", url, rpc("ping"), { token: RW, headers: pv });
  await mcp("mcp/protocol", "tools-list", url, rpc("tools/list"), { token: RW, headers: pv, notes: "All 23 tools: name, description, inputSchema, annotations." });
  await mcp("mcp/protocol", "tools-list-anonymous", url, rpc("tools/list"), { headers: pv, notes: "Anonymous callers still see the full list." });
  await mcp("mcp/protocol", "prompts-list", url, rpc("prompts/list"), { token: RW, headers: pv });
  await mcp("mcp/protocol", "prompts-get-orient", url, rpc("prompts/get", { name: "orient", arguments: { project_id: P, topic: "pelicans" } }), { token: RW, headers: pv });
  await mcp("mcp/protocol", "prompts-get-record", url, rpc("prompts/get", { name: "record", arguments: { project_id: P, kind: "decision" } }), { token: RW, headers: pv });
  await mcp("mcp/protocol", "prompts-get-invalid", url, rpc("prompts/get", { name: "record", arguments: { project_id: P, kind: "poem" } }), { token: RW, headers: pv });
  await mcp("mcp/protocol", "prompts-get-unknown", url, rpc("prompts/get", { name: "nope", arguments: {} }), { token: RW, headers: pv });
  await mcp("mcp/protocol", "resources-list", url, rpc("resources/list"), { token: RW, headers: pv, notes: "Resources are not offered." });
  await mcp("mcp/protocol", "unknown-method", url, rpc("does/not/exist"), { token: RW, headers: pv, notes: "JSON-RPC -32601." });
  await mcp("mcp/protocol", "tools-call-unknown-tool", url, rpc("tools/call", { name: "nope", arguments: {} }), { token: RW, headers: pv });
  await mcp("mcp/protocol", "tools-call-bad-arguments", url, rpc("tools/call", { name: "get_graph_node", arguments: { project_id: "zzz" } }), { token: RW, headers: pv, notes: "Schema validation failure surface." });
  await mcp("mcp/protocol", "invalid-json-authenticated", url, null, { token: RW, headers: pv, raw: "{oops" , notes: "Authenticated invalid JSON."});
  await mcp("mcp/protocol", "invalid-json-anonymous", url, null, { headers: pv, raw: "{oops", notes: "Anonymous invalid JSON: 400 INVALID_JSON." });
  await mcp("mcp/protocol", "batch-anonymous", url, [rpc("ping"), rpc("ping")], { headers: pv, notes: "Anonymous batches: 400 BATCH_NOT_ALLOWED." });
  await mcp("mcp/protocol", "batch-authenticated", url, [rpc("ping"), rpc("ping")], { token: RW, headers: pv, notes: "Authenticated batch behaviour of the SDK transport." });
  await mcp("mcp/protocol", "not-a-jsonrpc-message", url, { hello: "world" }, { token: RW, headers: pv });
  await mcp("mcp/protocol", "missing-accept-header", url, rpc("ping"), { token: RW, headers: { accept: "application/json" }, notes: "Accept without text/event-stream." });
  await record("mcp/protocol", "get-method", "GET", url, { headers: { accept: MCP_ACCEPT, authorization: `Bearer ${RW}` } }, "GET: 405 {code:METHOD_NOT_ALLOWED}.");
  await record("mcp/protocol", "delete-method", "DELETE", url, { headers: { authorization: `Bearer ${RW}` } });
  await record("mcp/protocol", "put-method", "PUT", url, { headers: { authorization: `Bearer ${RW}` }, body: {} });
  await record("mcp/protocol", "bad-token", "POST", url, { headers: { accept: MCP_ACCEPT, "content-type": "application/json", authorization: `Bearer cbp_${"y".repeat(43)}` }, body: rpc("ping") }, "401 invalid_token.");
  await record("mcp/protocol", "malformed-authorization", "POST", url, { headers: { accept: MCP_ACCEPT, "content-type": "application/json", authorization: "Basic abc" }, body: rpc("ping") });
  await rawHostRequest("mcp/protocol", "bad-host", url, "evil.example", rpc("ping"), "Host allow-list (loopback by default).");
  await record("mcp/protocol", "bad-origin", "POST", url, { headers: { accept: MCP_ACCEPT, "content-type": "application/json", origin: "http://evil.example", authorization: `Bearer ${RW}` }, body: rpc("ping") });
  await record("mcp/protocol", "project-url-token-other-project", "POST", `/mcp/p/${SEED.publicProject}`, { headers: { accept: MCP_ACCEPT, "content-type": "application/json", authorization: `Bearer ${RW}`, ...pv }, body: rpc("tools/call", { name: "whoami", arguments: {} }) }, "A token used on another project's URL.");
  await record("mcp/protocol", "project-url-anonymous", "POST", purl, { headers: { accept: MCP_ACCEPT, "content-type": "application/json", ...pv }, body: rpc("tools/call", { name: "list_projects", arguments: {} }) }, "Project URL without credentials (OAuth off): behaves like /mcp.");
  // anonymous limits
  await record("mcp/protocol", "anonymous-body-too-large", "POST", url, { headers: { accept: MCP_ACCEPT, "content-type": "application/json" }, raw: JSON.stringify({ jsonrpc: "2.0", id: 1, method: "ping", params: { pad: "x".repeat(1100000) } }) }, "Anonymous body > 1 MiB: 413 SIZE_LIMIT.");
  await slowAnonymous();

  // --- tools -------------------------------------------------------------------------------
  const T_ = (name, tn, args, opts = {}) => tool(name, url, tn, args, { headers: pv, ...opts });
  await T_("list_projects", "list_projects", {}, { token: RW });
  await T_("list_projects-anonymous", "list_projects", {});
  await T_("whoami", "whoami", {}, { token: RW });
  await T_("whoami-anonymous", "whoami", {}, { notes: "Protected tool without a token: 401 invalid_token." });
  await T_("whoami-read-only", "whoami", {}, { token: RO });
  await T_("get_project", "get_project", { project_id: P }, { token: RW });
  await T_("get_project-anonymous-private", "get_project", { project_id: P });
  await T_("get_project-anonymous-public", "get_project", { project_id: SEED.publicProject });
  await T_("get_project-other-project", "get_project", { project_id: SEED.publicProject }, { token: RW });
  await T_("get_project-bad-uuid", "get_project", { project_id: "zzz" }, { token: RW });
  await T_("graph_guide", "graph_guide", {}, { token: RW });
  await T_("graph_guide-anonymous", "graph_guide", {});

  // graph reads
  await T_("query_graph", "query_graph", { project_id: P, text: "pelicans" }, { token: RW });
  await T_("query_graph-types", "query_graph", { project_id: P, types: ["claim"], limit: 1 }, { token: RW });
  await T_("query_graph-traverse", "query_graph", { project_id: P, node_id: QID, depth: 1, direction: "in" }, { token: RW });
  await T_("query_graph-invalid", "query_graph", { project_id: P, depth: 9 }, { token: RW });
  await T_("query_graph-anonymous-public", "query_graph", { project_id: SEED.publicProject, text: "claim" });
  await T_("query_graph-anonymous-private", "query_graph", { project_id: P, text: "pelicans" });
  await T_("get_graph_node", "get_graph_node", { project_id: P, node_id: C1 }, { token: RW });
  await T_("get_graph_node-missing", "get_graph_node", { project_id: P, node_id: "019a4000-0000-7000-8000-0000000000aa" }, { token: RW });
  await T_("query_graph_edges", "query_graph_edges", { project_id: P, limit: 3 }, { token: RW });
  await T_("graph_paths", "graph_paths", { project_id: P, from: C2, to: QID, max_depth: 3 }, { token: RW });
  await T_("graph_paths-no-path", "graph_paths", { project_id: P, from: C2, to: DID, max_depth: 1 }, { token: RW });
  await T_("graph_paths-invalid-depth", "graph_paths", { project_id: P, from: C2, to: QID, max_depth: 9 }, { token: RW });
  await T_("graph_changed_since", "graph_changed_since", { project_id: P, revision: 0, limit: 5 }, { token: RW });
  await T_("graph_changed_since-cursor", "graph_changed_since", { project_id: P, revision: 0, limit: 2 }, { token: RW });
  await T_("graph_activity", "graph_activity", { project_id: P, limit: 5 }, { token: RW });
  await T_("graph_health", "graph_health", { project_id: P }, { token: RW });
  await T_("render_view", "render_view", { project_id: P, view: "prd" }, { token: RW });
  await T_("render_view-invalid-slug", "render_view", { project_id: P, view: "Not Valid" }, { token: RW });
  await T_("render_view-raw-listing", "render_view", { project_id: P, view: "plan" }, { token: RW });

  // contributions through MCP
  const sc = await T_("submit_contribution", "submit_contribution", { project_id: P, contribution: { contributionId: "golden-mcp-1", nodes: [{ ref: "m", type: "task", title: "MCP submitted task", body: "via mcp", provenance: source, status: "open" }], edges: [{ type: "implements", from: "m", to: DID, provenance: source }] } }, { token: RW });
  const scJson = toolJson(sc);
  await T_("submit_contribution-b64", "submit_contribution", { project_id: P, contribution_b64: Buffer.from(JSON.stringify({ contributionId: "golden-mcp-2", nodes: [{ ref: "m2", type: "task", title: "MCP b64 task", body: "via b64", provenance: source, status: "open" }], edges: [{ type: "implements", from: "m2", to: DID, provenance: source }] })).toString("base64") }, { token: RW });
  await T_("submit_contribution-conflict", "submit_contribution", { project_id: P, contribution: { contributionId: "golden-mcp-3", nodes: [{ type: "task", title: "MCP submitted task", body: "dup", provenance: source }] } }, { token: RW });
  await T_("submit_contribution-read-only", "submit_contribution", { project_id: P, contribution: { contributionId: "golden-mcp-4", nodes: [] } }, { token: RO });
  await T_("submit_contribution-anonymous", "submit_contribution", { project_id: P, contribution: { contributionId: "golden-mcp-5", nodes: [] } });
  await T_("submit_contribution-neither", "submit_contribution", { project_id: P }, { token: RW });
  await T_("get_contribution_status", "get_contribution_status", { project_id: P, contribution_id: "golden-mcp-1" }, { token: RW });
  await T_("get_contribution_status-missing", "get_contribution_status", { project_id: P, contribution_id: "nope" }, { token: RW });
  void scJson;

  // journal tools
  const add = await T_("add_journal_entry", "add_journal_entry", { project_id: P, kind: "plan", title: "Agent plan", body_md: "agent body", tags: ["agent"] }, { token: RW });
  const entryId = toolJson(add)?.id;
  await T_("add_journal_entry-read-only", "add_journal_entry", { project_id: P, kind: "note", title: "x" }, { token: RO });
  await T_("add_journal_entry-invalid", "add_journal_entry", { project_id: P, kind: "poem", title: "x" }, { token: RW });
  await T_("list_journal_entries", "list_journal_entries", { project_id: P }, { token: RW });
  await T_("list_journal_entries-ai-limit", "list_journal_entries", { project_id: P, journal: "ai", limit: 1 }, { token: RW });
  await T_("list_journal_entries-limit-11", "list_journal_entries", { project_id: P, limit: 11 }, { token: RW });
  await T_("list_journal_entries-board-read", "list_journal_entries", { project_id: P }, { token: BR });
  await T_("list_journal_entries-anonymous", "list_journal_entries", { project_id: P });
  if (entryId) {
    await T_("update_journal_entry", "update_journal_entry", { project_id: P, entry_id: entryId, title: "Agent plan edited", done: true }, { token: RW });
    await T_("update_journal_entry-human-entry", "update_journal_entry", { project_id: P, entry_id: (await firstHumanEntry(P)) ?? entryId, title: "no" }, { token: RW });
  }
  await T_("update_journal_entry-missing", "update_journal_entry", { project_id: P, entry_id: "019a4000-0000-7000-8000-0000000000aa", title: "x" }, { token: RW });

  // boards through MCP
  await T_("list_boards", "list_boards", { project_id: P }, { token: RW });
  await T_("list_boards-board-read", "list_boards", { project_id: P }, { token: BR });
  await T_("list_boards-graph-only-token", "list_boards", { project_id: P }, { token: RO });
  await T_("list_boards-anonymous-public", "list_boards", { project_id: SEED.publicProject });
  await T_("read_human_board", "read_human_board", { project_id: P, board_id: HUMAN }, { token: RW });
  await T_("read_human_board-limit", "read_human_board", { project_id: P, board_id: HUMAN, limit: 1 }, { token: RW });
  await T_("read_human_board-element", "read_human_board", { project_id: P, board_id: HUMAN, element_id: "el-1" }, { token: RW });
  await T_("read_human_board-wrong-surface", "read_human_board", { project_id: P, board_id: AI }, { token: RW });
  await T_("read_human_board-board-read-token", "read_human_board", { project_id: P, board_id: HUMAN }, { token: BR });
  await T_("read_human_board-graph-only-token", "read_human_board", { project_id: P, board_id: HUMAN }, { token: RO });
  await T_("read_human_board-missing", "read_human_board", { project_id: P, board_id: "019a4000-0000-7000-8000-0000000000aa" }, { token: RW });
  await T_("read_ai_board", "read_ai_board", { project_id: P, board_id: AI }, { token: RW });
  await T_("read_human_board-anonymous-private", "read_human_board", { project_id: P, board_id: HUMAN });
  const created = await T_("create_ai_board", "create_ai_board", { project_id: P, name: "Agent board", source_board_ids: [HUMAN] }, { token: RW });
  const aiBoard = toolJson(created)?.id;
  await T_("create_ai_board-read-only", "create_ai_board", { project_id: P, name: "x" }, { token: BR });
  await T_("create_ai_board-bad-source", "create_ai_board", { project_id: P, name: "x", source_board_ids: ["019a4000-0000-7000-8000-0000000000aa"] }, { token: RW });
  await T_("create_ai_board-empty-name", "create_ai_board", { project_id: P, name: "" }, { token: RW });
  await T_("read_ai_board-created", "read_ai_board", { project_id: P, board_id: aiBoard ?? AI }, { token: RW });
  const targetBoard = aiBoard ?? AI;
  const ops = await T_("apply_ai_board_ops-create", "apply_ai_board_ops", { project_id: P, board_id: targetBoard, ops: [{ op: "create", base_version: 0, client_id: "c-1", element: { type: "rectangle", x: 10, y: 10, width: 80, height: 40 } }, { op: "create", base_version: 0, element: { type: "text", x: 20, y: 80, width: 120, height: 25, text: "hello" } }] }, { token: RW });
  const elId = toolJson(ops)?.accepted?.[0]?.id;
  if (elId) {
    await T_("apply_ai_board_ops-update", "apply_ai_board_ops", { project_id: P, board_id: targetBoard, ops: [{ op: "update", element_id: elId, base_version: 1, element: { x: 50 } }] }, { token: RW });
    await T_("apply_ai_board_ops-stale", "apply_ai_board_ops", { project_id: P, board_id: targetBoard, ops: [{ op: "update", element_id: elId, base_version: 1, element: { x: 60 } }] }, { token: RW });
    await T_("apply_ai_board_ops-delete", "apply_ai_board_ops", { project_id: P, board_id: targetBoard, ops: [{ op: "delete", element_id: elId, base_version: 2 }] }, { token: RW });
  }
  await T_("apply_ai_board_ops-human-board", "apply_ai_board_ops", { project_id: P, board_id: HUMAN, ops: [{ op: "create", base_version: 0, element: { type: "rectangle", x: 1, y: 1, width: 5, height: 5 } }] }, { token: RW }, );
  await T_("apply_ai_board_ops-invalid-element", "apply_ai_board_ops", { project_id: P, board_id: targetBoard, ops: [{ op: "create", base_version: 0, element: { type: "rectangle", width: -5 } }] }, { token: RW });
  await T_("apply_ai_board_ops-read-only", "apply_ai_board_ops", { project_id: P, board_id: targetBoard, ops: [{ op: "delete", element_id: "x", base_version: 1 }] }, { token: BR });
  await T_("apply_ai_board_ops-too-many-ops", "apply_ai_board_ops", { project_id: P, board_id: targetBoard, ops: Array.from({ length: 201 }, () => ({ op: "create", base_version: 0, element: { type: "rectangle", x: 1, y: 1, width: 1, height: 1 } })) }, { token: RW });
  await T_("render_board_snapshot", "render_board_snapshot", { project_id: P, board_id: HUMAN }, { token: RW, notes: "SNAPSHOT_UNAVAILABLE is an isError tool result inside HTTP 200 (snapshots off)." });
  await T_("render_board_snapshot-read-only-token", "render_board_snapshot", { project_id: P, board_id: HUMAN }, { token: RO });

  // archived project (CB451) through MCP
  await send("POST", `/v1/projects/${T}/restore`, { headers: ownerHeaders() });
  const tIssue = await send("POST", `/v1/projects/${T}/tokens`, { headers: ownerHeaders(), body: { label: "archived probe", scopes: ALL_SCOPES, days: 7 } });
  await send("POST", `/v1/projects/${T}/archive`, { headers: ownerHeaders() });
  const TT = tIssue.body?.token;
  if (TT) {
    await T_("archived-submit_contribution", "submit_contribution", { project_id: T, contribution: { contributionId: "archived-1", nodes: [{ type: "claim", title: "late claim", body: "x", provenance: source }] } }, { token: TT, notes: "CB451: archived project refuses writes (PROJECT_ARCHIVED)." });
    await T_("archived-add_journal_entry", "add_journal_entry", { project_id: T, kind: "note", title: "late" }, { token: TT });
    await T_("archived-create_ai_board", "create_ai_board", { project_id: T, name: "late" }, { token: TT });
    await T_("archived-query_graph", "query_graph", { project_id: T }, { token: TT, notes: "Reads still work on an archived project." });
  }
  // cross-project token
  await T_("forbidden-other-project", "query_graph", { project_id: SEED.privateProject, text: "x" }, { token: RW, notes: "Token for project A used with project B's id: 403/401." });
  await T_("seed-token-whoami", "whoami", {}, { token: SEEDRW });
  await T_("public-token-query-own", "query_graph", { project_id: SEED.publicProject, text: "claim" }, { token: PUBTOKEN });
}

let ownerSessionHeaders = null;
function ownerHeaders() {
  return ownerSessionHeaders;
}
async function firstHumanEntry(project) {
  const list = await send("GET", `/v1/projects/${project}/journal?journal=human`, { headers: { cookie: ownerSessionHeaders.cookie } });
  return list.body?.entries?.[0]?.id ?? list.body?.items?.[0]?.id;
}

/** fetch() cannot set Host; use node:http so the Host allow-list can be exercised. */
async function rawHostRequest(area, name, urlPath, host, message, notes) {
  const port = Number(new URL(base).port);
  const body = JSON.stringify(message);
  const res = await new Promise((resolve, reject) => {
    const req = httpRequest({ host: "127.0.0.1", port, path: urlPath, method: "POST", headers: { host, accept: MCP_ACCEPT, "content-type": "application/json", "content-length": Buffer.byteLength(body) } }, (r) => {
      let data = "";
      r.on("data", (d) => (data += d));
      r.on("end", () => resolve({ status: r.statusCode, data }));
    });
    req.on("error", reject);
    req.end(body);
  });
  let parsed = res.data;
  try {
    parsed = JSON.parse(res.data);
  } catch {
    /* text */
  }
  writeFixture(area, name, { request: { method: "POST", path: urlPath, headers: { host, accept: MCP_ACCEPT, "content-type": "application/json" }, body: message }, response: { status: res.status, body_format: typeof parsed === "string" ? "text" : "json", body: parsed }, notes });
}

/** Anonymous caller that opens a request and never finishes the body: read deadline 10 s => 408. */
async function slowAnonymous() {
  const port = Number(new URL(base).port);
  const result = await new Promise((resolve) => {
    const socket = net.connect(port, "127.0.0.1");
    let data = "";
    const t = setTimeout(() => {
      socket.destroy();
      resolve({ timedOut: true, data });
    }, 20000);
    socket.on("data", (d) => (data += d.toString("utf8")));
    socket.on("close", () => {
      clearTimeout(t);
      resolve({ timedOut: false, data });
    });
    socket.on("error", () => undefined);
    socket.write(`POST /mcp HTTP/1.1\r\nHost: 127.0.0.1:${String(port)}\r\naccept: ${MCP_ACCEPT}\r\ncontent-type: application/json\r\ncontent-length: 1000\r\n\r\n{"jsonrpc"`);
  });
  const [head, ...rest] = result.data.split("\r\n\r\n");
  const status = Number(/^HTTP\/1\.1 (\d+)/.exec(head ?? "")?.[1] ?? 0);
  let body = rest.join("\r\n\r\n");
  if (/transfer-encoding: chunked/i.test(head ?? "")) {
    body = body.replace(/^[0-9a-f]+\r\n/i, "").replace(/\r\n0\r\n\r\n$/, "");
  }
  try {
    body = JSON.parse(body);
  } catch {
    /* chunked or empty */
  }
  writeFixture("mcp/protocol", "anonymous-body-timeout", {
    request: { method: "POST", path: "/mcp", headers: { "content-length": "1000" }, raw_body: '<only {"jsonrpc" sent, connection then idle>' },
    response: { status: status || null, body_format: typeof body === "string" ? "text" : "json", body, client_timed_out: result.timedOut },
    notes: "Anonymous read deadline 10 s: 408 REQUEST_TIMEOUT.",
  });
}

// ---------------------------------------------------------------------------------------------
// Policy truth table, similarity pairs, fractional-index vectors
// ---------------------------------------------------------------------------------------------
function captureTruthTable() {
  const kinds = ["anonymous", "human", "agent"];
  const actions = ["graph.read", "graph.contribute", "graph.publish", "board.read", "board.write", "journal.read", "journal.write"];
  const scopeNames = ["graph:read", "graph:contribute", "graph:context", "board:read", "board:write"];
  const surfaces = ["human", "ai"];
  const rows = [];
  for (const kind of kinds) {
    for (const action of actions) {
      for (const isPublic of [false, true]) {
        for (const member of [false, true]) {
          for (const writer of [false, true]) {
            for (let mask = 0; mask < 32; mask += 1) {
              const scopes = scopeNames.filter((_, i) => (mask >> i) & 1);
              for (const surface of surfaces) {
                const allow = evaluateGraphPolicy({ kind, action, public: isPublic, member, writer, scopes, surface });
                rows.push([kind, action, isPublic, member, writer, scopes.join(","), surface, allow]);
              }
            }
          }
        }
      }
    }
  }
  const file = path.join(outDir, "policy", "truth-table.json");
  mkdirSync(path.dirname(file), { recursive: true });
  const lines = rows.map((r) => `    ${JSON.stringify(r)}`).join(",\n");
  writeFileSync(
    file,
    `{\n  "notes": "evaluateGraphPolicy (packages/access/src/policy.ts) over kind x action x public x member x writer x scopes (all 32 subsets, comma-joined) x surface. 10 rules: 7 permit + 3 forbid. Forbid wins. The Rust evaluator must reproduce every row.",\n  "columns": ["kind","action","public","member","writer","scopes","surface","allow"],\n  "row_count": ${String(rows.length)},\n  "rows": [\n${lines}\n  ]\n}\n`,
  );
  index.push({ area: "policy", name: "truth-table", fixture: { notes: `${String(rows.length)} rows`, request: { method: "-", path: "evaluateGraphPolicy" }, response: { status: "-" } } });
}

const SIMILARITY_PAIRS = [
  ["pelicans migrate along coastlines", "pelicans migrate along coastline"],
  ["pelicans migrate along coastlines", "pelicans migrate along coastlines"],
  ["pelicans migrate along coastlines", "quartz sampling needs calibration"],
  ["a", "a"],
  ["a", "b"],
  ["ab", "abc"],
  ["abc", "abd"],
  ["word", "words"],
  ["word", "sword"],
  ["cat", "cats"],
  ["hello world", "world hello"],
  ["hello world", "hello  world"],
  ["hello world", "hello-world"],
  ["hello_world", "hello world"],
  ["hello", "hallo"],
  ["graph contribution", "graph contributions"],
  ["graph contribution requirements", "graph contribution requirement"],
  ["atomic graph contribution requirements", "atomic graph contribution requirement"],
  ["implement the login page", "implement the login pages"],
  ["implement the login page", "implement the logout page"],
  ["implement the login page", "build the login page"],
  ["design token revocation", "design token revocation flow"],
  ["design token revocation", "token revocation design"],
  ["rust port parity", "rust port parity check"],
  ["rust port parity", "rust port"],
  ["fix the bug", "fix the bugs"],
  ["fix the bug", "fix a bug"],
  ["café", "cafe"],
  ["naïve approach", "naive approach"],
  ["日本語のタイトル", "日本語のタイトル"],
  ["日本語のタイトル", "日本語のタイトル２"],
  ["ünïcödé title", "unicode title"],
  ["ÄÖÜ straße", "aou strasse"],
  ["x", ""],
  ["", ""],
  ["  padded  ", "padded"],
  ["UPPER", "upper"],
  ["numbers 123 here", "numbers 124 here"],
  ["numbers 123 here", "numbers 12345 here"],
  ["a very long title that goes on and on about nothing", "a very long title that goes on and on about nothing."],
  ["a very long title that goes on and on about nothing", "a very long title that goes on and on about something"],
  ["src/main.rs", "src/main.ts"],
  ["package.json", "package-lock.json"],
  ["foo.bar.baz", "foo bar baz"],
  ["the quick brown fox", "the quick brown fax"],
  ["the quick brown fox", "a quick brown fox"],
  ["one two three four", "one two three four five"],
  ["alpha beta", "beta alpha"],
  ["status update 2026-12-06", "status update 2026-12-07"],
  ["status update", "handoff note"],
  ["duplicate detection", "duplicate detections"],
  ["duplicate detection threshold", "duplicate detection thresholds"],
  ["it's", "its"],
  ["don't stop", "dont stop"],
  ["a b c", "abc"],
  ["ab cd", "abcd"],
  ["pg_trgm", "pg trgm"],
  ["test", "tset"],
  ["identical words identical", "identical words identical"],
  ["short", "shorts"],
  ["trigram", "trigrams"],
  ["trigram similarity", "similarity trigram"],
];

async function captureSimilarity(ownerPool) {
  const rows = [];
  for (const [a, b] of SIMILARITY_PAIRS) {
    const na = a.normalize("NFKC").toLowerCase().trim().replace(/\s+/g, " ");
    const nb = b.normalize("NFKC").toLowerCase().trim().replace(/\s+/g, " ");
    const r = await ownerPool.query(
      "SELECT similarity($1,$2)::float8 AS sim, ($1 % $2) AS pct, show_trgm($1) AS trgm_a, show_trgm($2) AS trgm_b, similarity(lower(normalize($1,NFKC)),lower(normalize($2,NFKC)))::float8 AS sim_pg_norm",
      [na, nb],
    );
    const row = r.rows[0];
    rows.push({
      a: na,
      b: nb,
      raw_a: a,
      raw_b: b,
      similarity: row.sim,
      similarity_after_pg_normalize: row.sim_pg_norm,
      percent_operator_ge_0_3: row.pct,
      ge_0_88: row.sim >= 0.88,
      trigrams_a: row.trgm_a,
      trigrams_b: row.trgm_b,
    });
  }
  const guc = await ownerPool.query("SHOW pg_trgm.similarity_threshold");
  const file = path.join(outDir, "similarity", "pairs.json");
  mkdirSync(path.dirname(file), { recursive: true });
  writeFileSync(
    file,
    `${JSON.stringify(
      {
        notes:
          "pg_trgm similarity() over NFKC+lower+trim+collapsed-whitespace titles (JS side, as contributions.ts normalize()). Thresholds: PROBABLE_DUPLICATE = 0.88 (contributions.ts:62, used at :77 and :389); the `%` operator uses pg_trgm.similarity_threshold (read.ts:254-300). `trigrams_*` is show_trgm() so the Rust implementation can be compared per string.",
        similarity_threshold_guc: guc.rows[0].similarity_threshold,
        pair_count: rows.length,
        pairs: rows,
      },
      null,
      2,
    )}\n`,
  );
  index.push({ area: "similarity", name: "pairs", fixture: { notes: `${String(rows.length)} pairs`, request: { method: "-", path: "pg similarity()" }, response: { status: "-" } } });
}

function captureFracIndex() {
  const keys = [];
  const vectors = [];
  const pairs = [[null, null], ["a0", null], [null, "a0"], ["a0", "a1"], ["a0", "a2"], ["a1", "a2"], ["Zz", "a0"], ["a0V", "a1"], ["a0", "a0V"], ["az", "b00"], ["b00", "b01"]];
  for (const [lo, hi] of pairs) {
    try {
      vectors.push({ a: lo, b: hi, key: generateKeyBetween(lo, hi) });
    } catch (e) {
      vectors.push({ a: lo, b: hi, error: String(e.message) });
    }
  }
  const many = [];
  for (const [lo, hi, n] of [[null, null, 5], ["a0", null, 4], [null, "a0", 4], ["a0", "a1", 6], ["a0", "a0V", 3], ["a0", "a1", 30]]) {
    many.push({ a: lo, b: hi, n, keys: generateNKeysBetween(lo, hi, n) });
  }
  // sequential append and prepend chains
  let k = null;
  for (let i = 0; i < 40; i += 1) {
    k = generateKeyBetween(k, null);
    keys.push(k);
  }
  const prepend = [];
  let p = null;
  for (let i = 0; i < 20; i += 1) {
    p = generateKeyBetween(null, p);
    prepend.push(p);
  }
  const file = path.join(outDir, "frac-index.json");
  mkdirSync(path.dirname(file), { recursive: true });
  writeFileSync(
    file,
    `${JSON.stringify({ notes: "fractional-indexing@4.0.0 (npm) vectors: generateKeyBetween(a,b), generateNKeysBetween(a,b,n), 40 successive appends, 20 successive prepends.", between: vectors, n_keys: many, append_chain: keys, prepend_chain: prepend }, null, 2)}\n`,
  );
  index.push({ area: "frac-index", name: "frac-index", fixture: { notes: "fractional-indexing vectors", request: { method: "-", path: "generateKeyBetween" }, response: { status: "-" } } });
}

// ---------------------------------------------------------------------------------------------
// Main
// ---------------------------------------------------------------------------------------------
function writeIndex() {
  const lines = [
    "# Golden fixtures (ticket 1a)",
    "",
    "Captured from the Node server by `.agents/specs/tools/capture-golden.js` against a disposable PostgreSQL.",
    "Ids, timestamps, tokens and session material are normalised: `<uuid:name>` / `<uuid#N>` (stable within one run), `<ts>`, `<epoch_s>`, `<epoch_ms>`, `<token>`, `<csrf>`, `<session_id>`, `<cookie>`.",
    "Fixture shape: `{request:{method,path,headers,body}, response:{status,headers,body_format,body}, notes}`; WebSocket transcripts: `{request, response:{frames:[{dir,msg}],close,error}, notes}`.",
    "Result ORDER of text-search results is not asserted by the Rust tests (see spec 3); compare id sets.",
    "",
    "| Fixture | Request | Status | Notes |",
    "|---|---|---|---|",
  ];
  for (const { area, name, fixture } of index) {
    const status = fixture.response?.status ?? fixture.response?.close?.code ?? "-";
    const req = fixture.request ? `${fixture.request.method ?? "WS"} ${fixture.request.path ?? ""}` : "";
    const notes = (fixture.notes ?? "").replace(/\|/g, "\\|").replace(/\n/g, " ");
    lines.push(`| \`${area}/${name}.json\` | \`${req.replace(/\|/g, "\\|")}\` | ${String(status)} | ${notes} |`);
  }
  writeFileSync(path.join(outDir, "INDEX.md"), `${lines.join("\n")}\n`);
}

rmSync(outDir, { recursive: true, force: true });
mkdirSync(outDir, { recursive: true });
let exitCode = 0;
try {
  await withDisposablePostgres("golden", async (urls) => {
    const dbName = "cboard_golden";
    const admin = new pg.Pool({ connectionString: urls.CBOARD_PG_ADMIN_URL, max: 1 });
    try {
      await admin.query(`CREATE DATABASE ${dbName} OWNER cboard_migrator`);
      await admin.query(`REVOKE ALL ON DATABASE ${dbName} FROM PUBLIC`);
      await admin.query(`GRANT CONNECT ON DATABASE ${dbName} TO cboard_runtime`);
    } finally {
      await admin.end();
    }
    await scenario(urls, dbName);
  });
  writeIndex();
  console.log(`wrote ${String(index.length)} fixtures to ${outDir}`);
} catch (error) {
  console.error(error);
  exitCode = 1;
}
process.exit(exitCode);
