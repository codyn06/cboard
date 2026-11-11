/* global process, console, URL, Buffer */
// Graph cutover (#33, decision 01a1b7a2): replays the local graph contributions made after the
// hosted copy (#32, revision 382) onto the hosted graph through submit_contribution, then checks
// that the two graphs match.
//   node scripts/hosted/replay-graph.js --target <https base url> --token-file <path>
//     [--project <id>] [--after 382] [--dry-run | --check-only] [--resume]
// Needs: CBOARD_PG_OWNER_URL (local database, read only; from .env when unset) and the local
// graph API running with its PAT (npm run graph:up) for the comparison. The target token needs
// graph:read, graph:contribute and graph:context. Prints ids and counts only, never content or
// tokens. A re-run with the same token returns the stored receipts instead of applying again.
import { existsSync, readFileSync } from "node:fs";
import { parseArgs } from "node:util";
import pg from "pg";
import { resolve } from "node:path";
import { McpError, mcpCall } from "../graph-mcp.js";
import { readConfigFile } from "../cboard-kit/config.js";
import { assertUuid } from "./copy-project-lib.js";
import {
  buildPayload,
  compareGraphs,
  loadContributions,
  readGraph,
  replay,
} from "./replay-graph-lib.js";

// The cboard project this repository is connected to (.cboard.json).
const CBOARD_PROJECT = readConfigFile(resolve(import.meta.dirname, "..", ".."))?.projectId;
const log = (msg) => console.log(`replay-graph: ${msg}`);

function readToken(path) {
  const token = readFileSync(path, "utf8").trim();
  if (!/^cbp_[A-Za-z0-9_-]{43}$/.test(token)) throw new Error(`${path} does not hold a cboard PAT`);
  return token;
}

async function main() {
  const { values } = parseArgs({
    options: {
      target: { type: "string" },
      "token-file": { type: "string" },
      project: { type: "string", default: CBOARD_PROJECT },
      after: { type: "string", default: "382" },
      "dry-run": { type: "boolean", default: false },
      "check-only": { type: "boolean", default: false },
      resume: { type: "boolean", default: false },
      "allow-insecure-target": { type: "boolean", default: false },
    },
  });
  if (!values.project) throw new Error("--project is required (or set projectId in .cboard.json)");
  const projectId = assertUuid(values.project, "--project");
  const after = Number(values.after);
  if (!Number.isSafeInteger(after) || after < 0) throw new Error("--after must be a revision");
  if (!values.target) throw new Error("--target is required");
  const target = new URL(values.target).origin;
  if (!target.startsWith("https://") && !values["allow-insecure-target"])
    throw new Error("--target must use https");
  if (!values["token-file"]) throw new Error("--token-file is required");
  const targetToken = readToken(values["token-file"]);

  if (!process.env.CBOARD_PG_OWNER_URL && existsSync(".env")) process.loadEnvFile(".env");
  const sourceUrl = process.env.CBOARD_PG_OWNER_URL;
  if (!sourceUrl) throw new Error("CBOARD_PG_OWNER_URL (local database) is required");
  const localApi = `http://127.0.0.1:${process.env.CBOARD_API_PORT ?? "5394"}`;
  if (target === localApi) throw new Error("target is the local graph");
  const localToken = process.env.CBOARD_PAT ?? readFileSync(".local/cboard.pat", "utf8").trim();

  // The free hosted instance sometimes fails a call under load (a failed request, a gateway page
  // instead of JSON). Every call here is safe to repeat: reads change nothing, and a contribution
  // that was applied returns its stored receipt instead of applying again. A large code-sync
  // contribution can take minutes, hence the long timeout.
  const onTarget = async (name, args) => {
    for (let attempt = 1; ; attempt++) {
      try {
        return await mcpCall({ api: target, token: targetToken, name, args, timeoutMs: 300_000 });
      } catch (error) {
        if (attempt >= 3 || (error instanceof McpError && error.kind === "unauthorized"))
          throw error;
        log(`${name}: attempt ${String(attempt)} failed (${String(error.message)}); retrying`);
      }
    }
  };
  const onLocal = (name, args) =>
    mcpCall({ api: localApi, token: localToken, name, args, timeoutMs: 30_000 });
  const head = async (call) =>
    (await call("graph_changed_since", { project_id: projectId, revision: after, limit: 1 })).data
      .head;

  const source = new pg.Client({ connectionString: sourceUrl });
  await source.connect();
  let contributions;
  try {
    await source.query("BEGIN TRANSACTION ISOLATION LEVEL REPEATABLE READ READ ONLY");
    contributions = await loadContributions(source, projectId, after);
    await source.query("COMMIT");
  } finally {
    await source.end();
  }
  const localHead = await head(onLocal);
  const expectedHead = contributions.at(-1)?.revision ?? after;
  if (localHead !== expectedHead)
    throw new Error(`local head ${String(localHead)} is not the loaded ${String(expectedHead)}`);
  const count = (key, created) =>
    contributions.reduce(
      (n, c) => n + c[key].filter((r) => (r.revision === 1) === created).length,
      0,
    );
  log(
    `${String(contributions.length)} local contributions after ${String(after)}: ` +
      `${String(count("nodes", true))} new nodes, ${String(count("nodes", false))} node revisions, ` +
      `${String(count("edges", true))} new edges, ${String(count("edges", false))} edge revisions`,
  );

  if (values["dry-run"]) {
    // Builds every payload with placeholder ids for the nodes the replay would create.
    const map = new Map();
    for (const c of contributions) {
      const { payload, createdNodes, createdEdges } = buildPayload(c, map);
      const size = Buffer.byteLength(JSON.stringify(payload));
      if (size > 200_000) throw new Error(`${c.id}: payload is ${String(size)} bytes`);
      for (const id of [...createdNodes, ...createdEdges]) map.set(id, id);
    }
    log(`dry run: all payloads built; target head is ${String(await head(onTarget))}`);
    return;
  }

  let started = Date.now();
  const before = await head(onTarget);
  const checkOnly = values["check-only"];
  if (!checkOnly && !values.resume && before !== after)
    throw new Error(
      `target head is ${String(before)}, expected ${String(after)}; use --resume to continue an earlier run`,
    );
  // Check only reads the stored receipts (never applies); a run re-submits, and contributions
  // already applied return their stored receipts.
  const { map } = await replay(
    contributions,
    async (payload) =>
      (checkOnly
        ? await onTarget("get_contribution_status", {
            project_id: projectId,
            contribution_id: payload.contributionId,
          })
        : await onTarget("submit_contribution", { project_id: projectId, contribution: payload })
      ).data,
    {
      onProgress: (done, total) => {
        log(`${String(done)}/${String(total)} contributions (${String(Date.now() - started)} ms)`);
        started = Date.now();
      },
    },
  );
  const targetHead = await head(onTarget);
  if (targetHead !== after + contributions.length)
    throw new Error(
      `target head is ${String(targetHead)}, expected ${String(after + contributions.length)}`,
    );

  log("comparing the full graphs");
  const [local, hosted] = await Promise.all([
    readGraph(onLocal, projectId),
    readGraph(onTarget, projectId),
  ]);
  if ((await head(onLocal)) !== localHead)
    throw new Error("the local graph changed during the run");
  const problems = compareGraphs(local, hosted, map);
  log(
    `local ${String(local.nodes.length)} nodes / ${String(local.edges.length)} edges; ` +
      `target ${String(hosted.nodes.length)} nodes / ${String(hosted.edges.length)} edges`,
  );
  if (problems.length) {
    for (const p of problems.slice(0, 20)) log(p);
    throw new Error(`${String(problems.length)} differences`);
  }
  log(`match: ${String(map.size)} ids remapped; target head ${String(targetHead)}`);
}

main().catch((error) => {
  console.error(`replay-graph: ${error instanceof Error ? error.message : String(error)}`);
  process.exitCode = 1;
});
