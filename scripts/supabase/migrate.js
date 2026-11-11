/* global process, console */
// Runs the cboard migrations on Supabase through the Supavisor pooler as cboard_migrator
// (session mode, TLS verified against SUPABASE_CA_CERT), then applies the Data API lockdown to
// the cboard database and runs the grant check there (any finding, warnings included, fails).
//   needs: .local/supabase-roles.json, SUPABASE_PROJECT_REF, SUPABASE_POOLER_HOST,
//          SUPABASE_CA_CERT [, SUPABASE_POOLER_PORT], and `npm run build` (tsc -b) first.
//   --dry-run  validates the inputs and builds the URLs; writes no file and does not connect.
// URLs with passwords go to .local/ files only; stdout/stderr show masked URLs.
// CI uses migrate-ci.js (environment only, no .local/ files).
import { buildUrls, loadSecrets, localPath, maskUrl, writeSecretFile } from "./lib.js";
import { migrateWithUrl, runCli } from "./run-migration.js";

await runCli("supabase:migrate", async () => {
  const urls = buildUrls(process.env, loadSecrets());
  console.log(`migrator URL: ${maskUrl(urls.migrator)}`);
  console.log(`runtime URL:  ${maskUrl(urls.runtime)}`);
  if (process.argv.includes("--dry-run")) {
    console.log("dry run: URLs are valid; nothing written, nothing connected");
    return;
  }
  const migratorFile = localPath("supabase-migrator-url.txt");
  const runtimeFile = localPath("supabase-runtime-url.txt");
  writeSecretFile(migratorFile, `${urls.migrator}\n`);
  writeSecretFile(runtimeFile, `${urls.runtime}\n`);
  console.log(
    `migrator URL written to ${migratorFile}  (local use; CI takes SUPABASE_MIGRATOR_PASSWORD)`,
  );
  console.log(`runtime URL written to ${runtimeFile}  [Render env]`);
  if (urls.readonly) {
    const readonlyFile = localPath("supabase-readonly-url.txt");
    writeSecretFile(readonlyFile, `${urls.readonly}\n`);
    console.log(`read-only URL written to ${readonlyFile}  (local checks only)`);
  }
  await migrateWithUrl(urls.migrator);
});
