/* global process, console */
// CI deploy step: the same migration, Data API lockdown and grant check as migrate.js, with every
// input taken from the environment (GitHub Actions secrets). Reads and writes no .local/ files.
//   needs: SUPABASE_PROJECT_REF, SUPABASE_POOLER_HOST, SUPABASE_CA_CERT (path to the root CA),
//          SUPABASE_MIGRATOR_PASSWORD [, SUPABASE_POOLER_PORT], and `npx tsc -b` first.
//   --dry-run  validates the inputs and builds the URL; does not connect.
// Only the masked URL is printed.
import { buildCiMigratorUrl, maskUrl } from "./lib.js";
import { migrateWithUrl, runCli } from "./run-migration.js";

await runCli("supabase:migrate:ci", async () => {
  const url = buildCiMigratorUrl(process.env);
  console.log(`migrator URL: ${maskUrl(url)}`);
  if (process.argv.includes("--dry-run")) {
    console.log("dry run: inputs are valid; nothing connected");
    return;
  }
  await migrateWithUrl(url);
});
