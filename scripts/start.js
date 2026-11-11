/* global process, console, fetch, AbortSignal */
// One command to run cboard locally. Development only.
//   npm start              desktop:     http://127.0.0.1:5393
//   npm run start:mobile   tablet/phone: HTTPS on this machine's Wi-Fi address (scripts/dev-lan.js)
//
// Every step is idempotent, so the same command works on a fresh clone and every day after:
//   1. npm install when node_modules is missing.
//   2. First run without .env: create a repo-local PostgreSQL cluster in .local/postgres
//      (roles cboard_migrator/cboard_runtime, database cboard) and write .env with random
//      secrets. An existing .env is never changed, so a hand-configured database keeps working.
//   3. Start the repo-local cluster if it is stopped; stop the background graph API
//      (npm run graph:up) because dev serves the same API and /mcp on port 5394.
//   4. Build, migrate, and seed the development fixtures when they are missing
//      (the agent PAT goes to the ignored .local/cboard.pat).
//   5. Run scripts/dev.js, or scripts/dev-lan.js with --mobile.
// Needs Node.js 24+ and PostgreSQL 17 binaries (CBOARD_PG_BIN, the standard Windows install, or PATH).
import { execFileSync, spawn, spawnSync } from "node:child_process";
import { randomBytes } from "node:crypto";
import { existsSync, mkdirSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import net from "node:net";
import { dirname, join, resolve } from "node:path";
import { fileURLToPath } from "node:url";
import { loadEnvFile } from "node:process";

const root = resolve(dirname(fileURLToPath(import.meta.url)), "..");
process.chdir(root);
const mobile = process.argv.includes("--mobile");
const local = join(root, ".local");
const dbMeta = join(local, "dev-db.json");
const patFile = join(local, "cboard.pat");
const ownerId = "019a4000-0000-7000-8000-000000000001";
// The reserved local dev seed project (scripts/dev-seed.js), not a connected project.
const privateProject = "019a4000-0000-7000-8000-000000000011";
const say = (msg) => console.log(`cboard start: ${msg}`);

function fail(msg) {
  console.error(`cboard start: ${msg}`);
  process.exit(1);
}

if (Number(process.versions.node.split(".")[0]) < 24) {
  fail(`Node.js 24+ is required (found ${process.versions.node})`);
}

function run(command, args, options = {}) {
  const result = spawnSync(command, args, { stdio: "inherit", windowsHide: true, ...options });
  if (result.status !== 0) fail(`${[command, ...args].join(" ")} failed`);
}
const node = (args) => run(process.execPath, args);

// 1. Dependencies.
if (!existsSync("node_modules")) {
  say("installing dependencies (npm install)");
  run("npm", ["install"], { shell: process.platform === "win32" });
}
// pg is a dependency, so import it only after npm install.
const { default: pg } = await import("pg");

function pgBin(name) {
  const exe = process.platform === "win32" ? `${name}.exe` : name;
  const dirs = [process.env.CBOARD_PG_BIN, "C:/Program Files/PostgreSQL/17/bin"].filter(Boolean);
  for (const dir of dirs) if (existsSync(join(dir, exe))) return join(dir, exe);
  return exe; // fall back to PATH
}

function pgCtl(args) {
  // Output goes to a file: a Windows postmaster can inherit pipe handles and keep us waiting.
  execFileSync(pgBin("pg_ctl"), args, { stdio: "ignore", windowsHide: true });
}

function freePort() {
  return new Promise((ok, reject) => {
    const server = net.createServer();
    server.on("error", reject);
    server.listen(0, "127.0.0.1", () => {
      const { port } = server.address();
      server.close(() => ok(port));
    });
  });
}

// 2. First run: repo-local database and .env.
async function createLocalDatabase() {
  try {
    execFileSync(pgBin("initdb"), ["--version"], { stdio: "ignore" });
  } catch {
    fail(
      "PostgreSQL 17 was not found. Install it, or set CBOARD_PG_BIN to its bin directory, " +
        "or write .env yourself from .env.example (see README).",
    );
  }
  const data = join(local, "postgres");
  if (existsSync(data)) fail(`${data} exists without .local/dev-db.json; move it aside first`);
  mkdirSync(local, { recursive: true });
  const port = await freePort();
  say(`creating a local PostgreSQL cluster in .local/postgres (port ${port})`);
  execFileSync(
    pgBin("initdb"),
    ["-D", data, "-U", "cboard_local_admin", "--auth=trust", "--no-locale", "-E", "UTF8"],
    { stdio: "ignore", windowsHide: true },
  );
  writeFileSync(dbMeta, JSON.stringify({ port, data }));
  ensureLocalPostgres();
  const admin = new pg.Client(`postgres://cboard_local_admin@127.0.0.1:${port}/postgres`);
  await admin.connect();
  try {
    await admin.query(
      "CREATE ROLE cboard_migrator LOGIN NOSUPERUSER NOCREATEDB NOCREATEROLE NOREPLICATION NOBYPASSRLS NOINHERIT",
    );
    await admin.query(
      "CREATE ROLE cboard_runtime LOGIN NOSUPERUSER NOCREATEDB NOCREATEROLE NOREPLICATION NOBYPASSRLS NOINHERIT",
    );
    await admin.query("CREATE DATABASE cboard OWNER cboard_migrator");
    await admin.query("REVOKE ALL ON DATABASE cboard FROM PUBLIC");
    await admin.query("GRANT CONNECT ON DATABASE cboard TO cboard_runtime");
  } finally {
    await admin.end();
  }
  return port;
}

function ensureLocalPostgres() {
  if (!existsSync(dbMeta)) return;
  const { port, data } = JSON.parse(readFileSync(dbMeta, "utf8"));
  try {
    pgCtl(["-D", data, "status"]);
  } catch {
    say(`starting local PostgreSQL on ${port}`);
    pgCtl([
      "-D",
      data,
      "-l",
      join(local, "postgres.log"),
      "-o",
      `-h 127.0.0.1 -p ${port}`,
      "-w",
      "start",
    ]);
  }
}

if (!existsSync(".env")) {
  const port = existsSync(dbMeta)
    ? JSON.parse(readFileSync(dbMeta, "utf8")).port
    : await createLocalDatabase();
  const values = {
    CBOARD_PG_OWNER_URL: `postgres://cboard_migrator@127.0.0.1:${port}/cboard`,
    CBOARD_PG_RUNTIME_URL: `postgres://cboard_runtime@127.0.0.1:${port}/cboard`,
    CBOARD_API_SESSION_SECRET: randomBytes(48).toString("base64url"),
    CBOARD_API_DEV_MINT_TOKEN: randomBytes(24).toString("base64url"),
  };
  const env = readFileSync(".env.example", "utf8").replace(
    /^(CBOARD_[A-Z_]+)=.*$/gm,
    (line, key) => (key in values ? `${key}=${values[key]}` : line),
  );
  writeFileSync(".env", env, { mode: 0o600 });
  say("wrote .env (random session secret and dev mint token; ignored by git)");
}
loadEnvFile(".env");
if (!process.env.CBOARD_API_DEV_MINT_TOKEN) {
  say("warning: CBOARD_API_DEV_MINT_TOKEN is empty in .env, so the sign-in screen will not work");
}

// 3. Database up; port 5394 free.
ensureLocalPostgres();
const apiPort = process.env.CBOARD_API_PORT ?? "5394";
async function apiUp() {
  try {
    return (
      await fetch(`http://127.0.0.1:${apiPort}/healthz`, { signal: AbortSignal.timeout(1500) })
    ).ok;
  } catch {
    return false;
  }
}
if (await apiUp()) {
  if (!existsSync(join(local, "graph-server.pid"))) {
    fail(
      `port ${apiPort} is already serving cboard (another npm start or npm run dev?); stop it first`,
    );
  }
  say("stopping the background graph API; dev serves the same /mcp on the same port");
  node(["scripts/graph-up.js", "--down"]);
}

// 4. Build, migrate, seed.
say("building");
// The server project references every package the migrate and seed steps import.
node(["node_modules/typescript/bin/tsc", "-b", "apps/server"]);
say("migrating");
node(["packages/postgres/dist/cli.js"]);
const owner = new pg.Client(process.env.CBOARD_PG_OWNER_URL);
await owner.connect();
const seeded = (await owner.query("SELECT 1 FROM projects WHERE id=$1", [privateProject])).rowCount;
await owner.end();
if (!seeded || !existsSync(patFile)) {
  say("seeding development users and projects");
  const out = execFileSync(process.execPath, ["scripts/dev-seed.js"], { encoding: "utf8" });
  const token = out.match(/cbp_[A-Za-z0-9_-]{43}/)?.[0];
  if (!token) fail("dev:seed produced no PAT");
  mkdirSync(local, { recursive: true });
  rmSync(patFile, { force: true });
  writeFileSync(patFile, token, { mode: 0o600 });
  say("agent PAT saved to .local/cboard.pat");
}

// 5. Run.
const webPort = process.env.CBOARD_WEB_PORT ?? "5393";
console.log(
  [
    "",
    "cboard sign-in (development):",
    mobile
      ? `  Open:            <Site (tablet/phone) address below>/?principal_id=${ownerId}`
      : `  Open:            http://127.0.0.1:${webPort}/?principal_id=${ownerId}`,
    `  Dev mint token:  ${process.env.CBOARD_API_DEV_MINT_TOKEN ?? "(not set)"}`,
    "  Other users:     principal_id ending ...0002 (editor) or ...0003 (viewer)",
    "  Stop with Ctrl+C.",
    "",
  ].join("\n"),
);
const child = spawn(process.execPath, [mobile ? "scripts/dev-lan.js" : "scripts/dev.js"], {
  stdio: "inherit",
  windowsHide: true,
});
for (const signal of ["SIGINT", "SIGTERM"]) process.once(signal, () => child.kill(signal));
child.once("exit", (code) => {
  process.exitCode = code ?? 0;
});
