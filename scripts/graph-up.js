/* global process, console, setTimeout, fetch, AbortSignal */
// Connects agents to the cboard graph. By default that is the hosted graph (#33 cutover): this
// script only checks the hosted PAT (.local/cboard-hosted.pat first, then $CBOARD_PAT) and never starts
// anything. With CBOARD_GRAPH_URL=http://127.0.0.1:5394 it ensures the local graph
// (PostgreSQL -> API -> /mcp) is running and the dev PAT works. Idempotent and safe to run
// concurrently.
//   node scripts/graph-up.js            bring up, print status (npm run graph:up)
//   node scripts/graph-up.js --headers  bring up, print MCP auth headers JSON (Claude Code headersHelper)
//   node scripts/graph-up.js --status   check only, never start anything
//   node scripts/graph-up.js --down     stop the API server this script started
// Secrets stay in ignored files (.env, .local/*.pat); only headers mode prints the PAT.
import { execFileSync, spawn } from "node:child_process";
import { ensureSnapshotPage, snapshotPageStale } from "./snapshot-page.js";
import { McpError, mcpCall } from "./graph-mcp.js";
import { connectCheck } from "./cboard-kit/connect-check.js";
import { readConfigFile } from "./cboard-kit/config.js";
import { headersResult } from "./cboard-kit/headers.js";
import { graphTarget } from "./graph-target.js";
import {
  closeSync,
  existsSync,
  mkdirSync,
  openSync,
  readFileSync,
  rmSync,
  statSync,
  writeFileSync,
} from "node:fs";
import { dirname, join, resolve } from "node:path";
import { fileURLToPath } from "node:url";
import { loadEnvFile } from "node:process";

const root = resolve(dirname(fileURLToPath(import.meta.url)), "..");
process.chdir(root);
const mode = process.argv[2] ?? "--up";
const log = (msg) => console.error(`cboard graph: ${msg}`);
const local = join(root, ".local");
const pidFile = join(local, "graph-server.pid");
const lockFile = join(local, "graph-up.lock");
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));

if (existsSync(".env")) loadEnvFile(".env");
const target = graphTarget(process.env, root);
const { api, patFile } = target;
if (!target.hosted && !existsSync(".env")) {
  log("missing .env; run `npm start` once (it creates the local database and .env)");
  process.exit(1);
}

async function healthy() {
  try {
    return (await fetch(`${api}/healthz`, { signal: AbortSignal.timeout(1500) })).ok;
  } catch {
    return false;
  }
}

function readPat() {
  const fromFile = existsSync(patFile) ? readFileSync(patFile, "utf8").trim() : "";
  return fromFile || process.env.CBOARD_PAT?.trim() || "";
}

// Returns "ok" | "archived" | "missing" | "unauthorized" | "error"; never reports content.
// "archived"/"missing" only when .cboard.json names a project that is archived / not listed. The hosted service may need
// up to a minute to wake from idle.
async function checkPat(token) {
  try {
    const listed = await mcpCall({
      api,
      token,
      name: "list_projects",
      timeoutMs: target.hosted ? 75_000 : 5000,
    });
    const projectId = readConfigFile(root)?.projectId;
    if (typeof projectId !== "string" || !Array.isArray(listed?.data)) return "ok";
    const project = listed.data.find((p) => p.id === projectId);
    return project ? (project.archived === true ? "archived" : "ok") : "missing";
  } catch (error) {
    return error instanceof McpError ? error.kind : "error";
  }
}

function statusLine(state) {
  if (state === "ok") return `CONNECTED (${api}/mcp)`;
  if (state === "archived") return `CONNECTED (archived, read-only) (${api}/mcp)`;
  if (state === "missing") return "project not found or deleted";
  return `API up but PAT ${state}; run: npm run graph:up`;
}

function pgBin(name) {
  const dir = process.env.CBOARD_PG_BIN ?? "C:/Program Files/PostgreSQL/17/bin";
  return join(dir, process.platform === "win32" ? `${name}.exe` : name);
}

// Starts the repo-local cluster created by the local setup (.local/dev-db.json), if present and stopped.
function ensureLocalPostgres() {
  const meta = join(local, "dev-db.json");
  if (!existsSync(meta)) return;
  const { port: pgPort, data } = JSON.parse(readFileSync(meta, "utf8"));
  try {
    execFileSync(pgBin("pg_ctl"), ["-D", data, "status"], { stdio: "ignore" });
  } catch {
    log(`starting local PostgreSQL on ${pgPort}`);
    execFileSync(
      pgBin("pg_ctl"),
      [
        "-D",
        data,
        "-l",
        join(local, "postgres.log"),
        "-o",
        `-h 127.0.0.1 -p ${pgPort}`,
        "-w",
        "start",
      ],
      { stdio: "ignore", windowsHide: true },
    );
  }
}

const node = (args, opts = {}) =>
  execFileSync(process.execPath, args, { encoding: "utf8", windowsHide: true, ...opts });

async function startServer() {
  ensureLocalPostgres();
  if (mode !== "--headers" || !existsSync("apps/server/dist/main.js")) {
    log("building server");
    node(["node_modules/typescript/bin/tsc", "-b", "apps/server"], { stdio: "ignore" });
  }
  if (snapshotPageStale()) {
    log("building board snapshot page");
    ensureSnapshotPage({ quiet: true });
  }
  node(["packages/postgres/dist/cli.js"], { stdio: "ignore" });
  const out = openSync(join(local, "graph-server.log"), "a");
  const child = spawn(process.execPath, ["--env-file=.env", "apps/server/dist/main.js"], {
    detached: true,
    stdio: ["ignore", out, out],
    windowsHide: true,
  });
  writeFileSync(pidFile, String(child.pid));
  child.unref();
  closeSync(out);
  for (let i = 0; i < 40; i++) {
    if (await healthy()) return;
    await sleep(250);
  }
  throw new Error(`API did not become healthy; see .local/graph-server.log`);
}

// Single starter across concurrent callers (SessionStart hook + headersHelper).
async function ensureServer() {
  if (await healthy()) return;
  mkdirSync(local, { recursive: true });
  const tryLock = () => {
    try {
      return openSync(lockFile, "wx");
    } catch {
      return undefined;
    }
  };
  let fd = tryLock();
  if (fd === undefined) {
    // A lock older than 90 s was left by a run that died; take it over rather than wait on it.
    let stale;
    try {
      stale = Date.now() - statSync(lockFile).mtimeMs > 90_000;
    } catch {
      stale = true; // released between our open and stat
    }
    if (stale) {
      rmSync(lockFile, { force: true });
      fd = tryLock();
    }
  }
  if (fd === undefined) {
    for (let i = 0; i < 120; i++) {
      if (await healthy()) return;
      await sleep(250);
    }
    throw new Error("another graph-up run did not finish starting the API");
  }
  try {
    if (!(await healthy())) await startServer();
  } finally {
    closeSync(fd);
    rmSync(lockFile, { force: true });
  }
}

// Dev-only: reissue a PAT through dev:seed when the stored one is missing/expired/revoked.
function reseed() {
  const fromFile = existsSync(patFile) ? readFileSync(patFile, "utf8").trim() : "";
  if (!fromFile && process.env.CBOARD_PAT)
    throw new Error("CBOARD_PAT is set but rejected; replace it");
  log("stored PAT rejected; issuing a new dev PAT via dev:seed");
  const output = node(["scripts/dev-seed.js"]);
  const token = output.match(/cbp_[A-Za-z0-9_-]{43}/)?.[0];
  if (!token) throw new Error("dev:seed produced no PAT");
  writeFileSync(patFile, token, { mode: 0o600 });
  return token;
}

// The hosted graph: nothing to start and no dev PAT to issue; tokens come from the web app.
// The portable kit does the work, so a connected repository and this one behave the same.
function hosted() {
  if (mode === "--headers") {
    // No network call here: Claude Code waits on this helper, and the service may be asleep.
    const result = headersResult(process.env, root, import.meta.url);
    if (result.stdout) console.log(result.stdout);
    if (result.stderr) log(result.stderr);
    process.exitCode = result.code;
    return;
  }
  return connectCheck(process.env, root).then((result) => {
    log(result.message);
    process.exitCode = result.code;
  });
}

async function main() {
  if (mode === "--down") {
    if (!existsSync(pidFile)) return log("no server started by graph-up");
    try {
      process.kill(Number(readFileSync(pidFile, "utf8")));
      log("API stopped");
    } catch {
      log("server already stopped");
    }
    rmSync(pidFile, { force: true });
    return;
  }
  if (target.hosted) return hosted();
  if (mode === "--status") {
    if (!(await healthy())) {
      log(`DOWN (${api}); run: npm run graph:up`);
      process.exitCode = 1;
      return;
    }
    const state = await checkPat(readPat());
    log(statusLine(state));
    if (state !== "ok" && state !== "archived") process.exitCode = 1;
    return;
  }
  await ensureServer();
  let token = readPat();
  let state = await checkPat(token);
  if (state === "unauthorized") {
    token = reseed();
    state = await checkPat(token);
  }
  if (state === "missing") log(statusLine(state));
  else if (state !== "ok" && state !== "archived")
    throw new Error(`MCP check failed (${state}); see .local/graph-server.log`);
  if (mode === "--headers") console.log(JSON.stringify({ Authorization: `Bearer ${token}` }));
  else if (state !== "missing") log(statusLine(state));
}

main().catch((error) => {
  log(`FAILED: ${error instanceof Error ? error.message : String(error)}`);
  process.exitCode = 1;
});
