/* global process, console */
// Weekly compaction of imported code history (ADR 0003), run by backup.yml after a successful
// backup as cboard_migrator through the same pooler URL as dump-ci.js. Prints a data-free JSON
// summary; exits non-zero if any project or the VACUUM failed (the others are still attempted).
//   needs: the same SUPABASE_* variables as dump-ci.js
//   --dry-run  read-only report of what would be compacted: no function call, no VACUUM.
import pg from "pg";
import { buildCiMigratorUrl, maskUrl } from "../supabase/lib.js";
import { compactAll } from "../hosted/compact-code-history-all.js";

const url = buildCiMigratorUrl(process.env);
console.log(`migrator URL: ${maskUrl(url)}`);
const pool = new pg.Pool({ connectionString: url, max: 1 });
try {
  const summary = await compactAll(pool, { dryRun: process.argv.includes("--dry-run") });
  console.log(JSON.stringify(summary, null, 2));
  if (summary.failed > 0) process.exitCode = 1;
} catch (error) {
  const text = error instanceof Error ? error.message : "unknown error";
  console.error(`backup:compact:ci failed: ${text.replace(/postgres(ql)?:\/\/\S+/g, "<url>")}`);
  process.exitCode = 1;
} finally {
  await pool.end();
}
