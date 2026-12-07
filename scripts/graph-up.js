/* global process, console, fetch, AbortSignal */
// Connects agents to the cboard graph. By default that is the hosted graph (#33 cutover): this
// script only checks the hosted PAT (.local/cboard-hosted.pat first, then $CBOARD_PAT) and never starts
// anything. With CBOARD_GRAPH_URL=http://127.0.0.1:3847 it checks the local cboard server.
//   node scripts/graph-up.js            bring up / check status (npm run graph:up)
//   node scripts/graph-up.js --headers  print MCP auth headers JSON (Claude Code headersHelper)
//   node scripts/graph-up.js --status   check only
//   node scripts/graph-up.js --down     no-op (local server is managed by cboard desktop / CLI)
// Secrets stay in ignored files (.env, .local/*.pat); only headers mode prints the PAT.
import { connectCheck } from "./cboard-kit/connect-check.js";
import { headersResult } from "./cboard-kit/headers.js";
import { graphTarget } from "./graph-target.js";
import { existsSync } from "node:fs";
import { dirname, resolve } from "node:path";
import { fileURLToPath } from "node:url";
import { loadEnvFile } from "node:process";

const root = resolve(dirname(fileURLToPath(import.meta.url)), "..");
process.chdir(root);
const mode = process.argv[2] ?? "--up";
const log = (msg) => console.error(`cboard graph: ${msg}`);

if (existsSync(".env")) loadEnvFile(".env");
const target = graphTarget(process.env, root);
const { api } = target;

async function healthy() {
  try {
    return (await fetch(`${api}/healthz`, { signal: AbortSignal.timeout(1500) })).ok;
  } catch {
    return false;
  }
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
    log("no managed server running");
    return;
  }
  if (target.hosted) return hosted();
  if (mode === "--headers") {
    console.log("{}");
    return;
  }
  if (await healthy()) {
    log(`CONNECTED (${api}/mcp)`);
    return;
  }
  log(`DOWN (${api}); start the cboard desktop app or run \`cboard serve\``);
  process.exitCode = 1;
}

main().catch((error) => {
  log(`FAILED: ${error instanceof Error ? error.message : String(error)}`);
  process.exitCode = 1;
});
