/* global process, console, setTimeout, fetch, AbortSignal */
// Ensures the local cboard graph (PostgreSQL -> API -> /mcp) is running and the
// agent PAT works. Idempotent and safe to run concurrently.
//   node scripts/graph-up.js            bring up, print status (npm run graph:up)
//   node scripts/graph-up.js --headers  bring up, print MCP auth headers JSON (Claude Code headersHelper)
//   node scripts/graph-up.js --status   check only, never start anything
//   node scripts/graph-up.js --down     stop the API server this script started
// Secrets stay in ignored files (.env, .local/cboard.pat); only headers mode prints the PAT.
import { execFileSync, spawn } from "node:child_process";
import { ensureSnapshotPage, snapshotPageStale } from "./snapshot-page.js";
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
const patFile = join(local, "cboard.pat");
const pidFile = join(local, "graph-server.pid");
const lockFile = join(local, "graph-up.lock");
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));

if (!existsSync(".env")) {
  log("missing .env; follow README 'Local setup' (copy .env.example, migrate, dev:seed)");
  process.exit(1);
}
loadEnvFile(".env");
const port = process.env.CBOARD_API_PORT ?? "5394";
const api = `http://127.0.0.1:${port}`;

async function healthy() {
  try {
    return (await fetch(`${api}/healthz`, { signal: AbortSignal.timeout(1500) })).ok;
  } catch {
    return false;
  }
}

function readPat() {
  if (process.env.CBOARD_PAT) return process.env.CBOARD_PAT.trim();
  return existsSync(patFile) ? readFileSync(patFile, "utf8").trim() : "";
}

// Returns "ok" | "unauthorized" | "error"; reports the project count, never content.
async function checkPat(token) {
  if (!token) return "unauthorized";
  try {
    const res = await fetch(`${api}/mcp`, {
      method: "POST",
      signal: AbortSignal.timeout(5000),
      headers: {
        authorization: `Bearer ${token}`,
        "content-type": "application/json",
        accept: "application/json, text/event-stream",
      },
      body: JSON.stringify({
        jsonrpc: "2.0",
        id: 1,
        method: "tools/call",
        params: { name: "list_projects", arguments: {} },
      }),
    });
    if (res.status === 401 || res.status === 403) return "unauthorized";
    const text = await res.text();
    return res.ok && !/"isError"\s*:\s*true/.test(text) ? "ok" : "error";
  } catch {
    return "error";
  }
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
  let fd;
  try {
    fd = openSync(lockFile, "wx");
  } catch {
    if (Date.now() - statSync(lockFile).mtimeMs > 90_000) rmSync(lockFile, { force: true });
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
  if (process.env.CBOARD_PAT) throw new Error("CBOARD_PAT is set but rejected; replace it");
  log("stored PAT rejected; issuing a new dev PAT via dev:seed");
  const output = node(["scripts/dev-seed.js"]);
  const token = output.match(/cbp_[A-Za-z0-9_-]{43}/)?.[0];
  if (!token) throw new Error("dev:seed produced no PAT");
  writeFileSync(patFile, token, { mode: 0o600 });
  return token;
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
  if (mode === "--status") {
    if (!(await healthy())) {
      log(`DOWN (${api}); run: npm run graph:up`);
      process.exitCode = 1;
      return;
    }
    const state = await checkPat(readPat());
    log(
      state === "ok" ? `CONNECTED (${api}/mcp)` : `API up but PAT ${state}; run: npm run graph:up`,
    );
    if (state !== "ok") process.exitCode = 1;
    return;
  }
  await ensureServer();
  let token = readPat();
  let state = await checkPat(token);
  if (state === "unauthorized") {
    token = reseed();
    state = await checkPat(token);
  }
  if (state !== "ok") throw new Error(`MCP check failed (${state}); see .local/graph-server.log`);
  if (mode === "--headers") console.log(JSON.stringify({ Authorization: `Bearer ${token}` }));
  else log(`CONNECTED (${api}/mcp)`);
}

main().catch((error) => {
  log(`FAILED: ${error instanceof Error ? error.message : String(error)}`);
  process.exitCode = 1;
});
