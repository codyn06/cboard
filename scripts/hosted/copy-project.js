/* global process, console, URL */
// One-time copy of a local cboard project to the hosted database (#32). Ids are preserved; the
// project's local human users are remapped to --owner; local agent grants, tokens, invitations
// and other members are not copied. Re-running against an identical copy does nothing; a target
// that differs is reported and left unchanged.
//   node scripts/hosted/copy-project.js --project <id> --owner <user id>
//     [--target-url-file <path>] [--dry-run | --verify-only] [--allow-insecure-target]
// Needs: CBOARD_PG_OWNER_URL (source, local migrator; read from .env when unset), and the target
// migrator URL in CBOARD_TARGET_URL or --target-url-file (sslmode=verify-full + sslrootcert),
// and `npx tsc -b` for the graph check. Prints counts only; never URLs or row content.
import { existsSync, readFileSync } from "node:fs";
import { parseArgs } from "node:util";
import pg from "pg";
import { assertTlsUrl, maskUrl } from "../supabase/lib.js";
import { runCli } from "../supabase/run-migration.js";
import { assertUuid, copyProject, verifyCopy } from "./copy-project-lib.js";

function sameDatabase(a, b) {
  const x = new URL(a);
  const y = new URL(b);
  return x.hostname === y.hostname && x.port === y.port && x.pathname === y.pathname;
}

async function graphCheck(url, projectId, ownerId) {
  let graph, access;
  try {
    graph = await import("@cboard/graph");
    access = await import("@cboard/access");
  } catch {
    throw new Error("packages are not built: run `npx tsc -b` first");
  }
  const pool = new pg.Pool({ connectionString: url, max: 1 });
  try {
    const reader = new graph.GraphReader(pool, new access.AccessService(pool));
    const result = await reader.queryGraph({ kind: "human", id: ownerId }, projectId, {
      types: ["status_update"],
      limit: 5,
    });
    if (result.nodes.length === 0) throw new Error("graph check: no status node in the target");
    return result;
  } finally {
    await pool.end();
  }
}

async function main() {
  const { values } = parseArgs({
    options: {
      project: { type: "string" },
      owner: { type: "string" },
      "target-url-file": { type: "string" },
      "dry-run": { type: "boolean", default: false },
      "verify-only": { type: "boolean", default: false },
      "allow-insecure-target": { type: "boolean", default: false },
    },
  });
  const projectId = assertUuid(values.project, "--project");
  const ownerId = assertUuid(values.owner, "--owner");
  if (!process.env.CBOARD_PG_OWNER_URL && existsSync(".env")) process.loadEnvFile(".env");
  const sourceUrl = process.env.CBOARD_PG_OWNER_URL;
  if (!sourceUrl) throw new Error("CBOARD_PG_OWNER_URL (source migrator) is required");
  const file = values["target-url-file"];
  const targetUrl = file ? readFileSync(file, "utf8").trim() : process.env.CBOARD_TARGET_URL;
  if (!targetUrl) throw new Error("CBOARD_TARGET_URL or --target-url-file is required");
  if (!values["allow-insecure-target"]) assertTlsUrl(targetUrl);
  if (sameDatabase(sourceUrl, targetUrl))
    throw new Error("source and target are the same database");
  console.log(`target: ${maskUrl(targetUrl)}`);

  const source = new pg.Client({ connectionString: sourceUrl });
  const target = new pg.Client({ connectionString: targetUrl });
  await source.connect();
  try {
    await target.connect();
    try {
      if (values["verify-only"]) {
        const problems = await verifyCopy({ source, target, projectId, ownerId });
        if (problems.length > 0) throw new Error(`verification failed: ${problems.join("; ")}`);
      } else {
        const result = await copyProject({
          source,
          target,
          projectId,
          ownerId,
          dryRun: values["dry-run"],
        });
        console.log(`outcome: ${result.outcome}`);
        console.log(`local users remapped to the owner: ${result.droppedUsers.length}`);
        for (const [name, { rows }] of Object.entries(result.summary)) {
          console.log(`  ${name}: ${rows}`);
        }
        if (result.outcome === "would-copy") return;
        const problems = await verifyCopy({ source, target, projectId, ownerId });
        if (problems.length > 0) throw new Error(`verification failed: ${problems.join("; ")}`);
      }
    } finally {
      await target.end();
    }
  } finally {
    await source.end();
  }
  const graph = await graphCheck(targetUrl, projectId, ownerId);
  console.log(`verified: counts and digests match; graph revision ${graph.revision}`);
}

await runCli("copy-project", main);
