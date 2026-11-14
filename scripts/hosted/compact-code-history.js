/* global process, console */
// Code history compaction (ADR 0003). Default is a read-only dry run: plain SELECTs, so a
// read-only role works. --execute calls cboard_compact_code_history as the migration owner and
// is owner-run maintenance only; never run it against production without the reviewed go-ahead.
//   node scripts/hosted/compact-code-history.js [--dry-run] [--project <id>] [--url-file <path>]
//     [--statement-timeout <ms>]   default 300000, 0 = none; applied with SET LOCAL inside the
//                                  report's READ ONLY REPEATABLE READ transaction
//   node scripts/hosted/compact-code-history.js --execute --project <id> --actor <owner user id>
//     [--url-file <path>]
// The database URL comes from CBOARD_COMPACT_URL or --url-file (first line); it is never printed.
// Prints JSON: counts, bytes estimates and dependency checks, no row content.
import { readFileSync } from "node:fs";
import { parseArgs } from "node:util";
import pg from "pg";
import { assertUuid } from "./copy-project-lib.js";
import { dryRunReport } from "./compact-code-history-lib.js";

async function main() {
  const { values } = parseArgs({
    options: {
      "dry-run": { type: "boolean", default: false },
      execute: { type: "boolean", default: false },
      project: { type: "string" },
      actor: { type: "string" },
      "url-file": { type: "string" },
      "statement-timeout": { type: "string", default: "300000" },
    },
  });
  if (values.execute && values["dry-run"]) throw new Error("--execute and --dry-run conflict");
  const url = values["url-file"]
    ? readFileSync(values["url-file"], "utf8").split(/\r?\n/)[0]?.trim()
    : process.env.CBOARD_COMPACT_URL;
  if (!url) throw new Error("set CBOARD_COMPACT_URL or pass --url-file");
  const project = values.project ? assertUuid(values.project, "--project") : undefined;
  const timeout = Number(values["statement-timeout"]);
  if (!Number.isInteger(timeout) || timeout < 0)
    throw new Error("--statement-timeout must be a non-negative integer (ms)");
  const pool = new pg.Pool({ connectionString: url, max: 1 });
  try {
    if (!values.execute) {
      const client = await pool.connect();
      try {
        const report = await dryRunReport(client, project ? [project] : undefined, {
          statementTimeoutMs: timeout,
        });
        console.log(JSON.stringify(report, null, 2));
      } finally {
        client.release();
      }
      return;
    }
    if (!project || !values.actor) throw new Error("--execute needs --project and --actor");
    const actor = assertUuid(values.actor, "--actor");
    const { rows } = await pool.query(
      "SELECT cboard_compact_code_history($1::uuid, $2::uuid, false) AS r",
      [actor, project],
    );
    console.log(JSON.stringify(rows[0].r, null, 2));
  } finally {
    await pool.end();
  }
}

main().catch((error) => {
  // Messages never carry the URL; pg errors do not include the password.
  console.error(`compact-code-history: ${error instanceof Error ? error.message : String(error)}`);
  process.exitCode = 1;
});
