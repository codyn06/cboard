/* global process, console */
// CI deploy step: the same migration, Data API lockdown and grant check as migrate.js, with every
// input taken from the environment (GitHub Actions secrets). Reads and writes no .local/ files.
//   needs: SUPABASE_PROJECT_REF, SUPABASE_POOLER_HOST, SUPABASE_CA_CERT (path to the root CA),
//          SUPABASE_MIGRATOR_PASSWORD [, SUPABASE_POOLER_PORT], and `npx tsc -b` first.
//   --dry-run  validates the inputs and builds the URL; does not connect.
// Only the masked URL is printed.
import pg from "pg";
import { buildCiMigratorUrl, maskUrl, runSupabaseMigration } from "./lib.js";

async function main() {
  const url = buildCiMigratorUrl(process.env);
  console.log(`migrator URL: ${maskUrl(url)}`);
  if (process.argv.includes("--dry-run")) {
    console.log("dry run: inputs are valid; nothing connected");
    return;
  }
  const { migrate } = await import("../../packages/postgres/dist/index.js").catch(() => {
    throw new Error("packages/postgres/dist is missing; run `npx tsc -b` first");
  });
  const pool = new pg.Pool({ connectionString: url, max: 1 });
  pool.on("error", (error) => {
    console.error(`database connection error: ${error.message}`);
  });
  try {
    console.log(JSON.stringify(await runSupabaseMigration(pool, migrate)));
    console.log("lockdown applied; grant check passed in the cboard database");
  } finally {
    await pool.end().catch(() => undefined);
  }
}

try {
  await main();
} catch (error) {
  const message = error instanceof Error ? error.message : "unknown error";
  console.error(
    `supabase:migrate:ci failed: ${message.replace(/postgres(ql)?:\/\/\S+/g, "<url>")}`,
  );
  process.exitCode = 1;
}
